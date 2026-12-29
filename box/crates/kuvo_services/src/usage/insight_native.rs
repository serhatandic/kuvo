//! The agents' own usage logs followed into the index.
use super::*;

impl Service {
    pub fn follow_native(
        &self,
        hub: kuvo_os::watch::WatchHub,
        limits: super::super::limits::Service,
    ) -> tokio::task::JoinHandle<()> {
        let service = self.clone();
        tokio::spawn(async move {
            let (send, mut changes) = tokio::sync::mpsc::channel(32);
            let registry =
                tokio::spawn(native_index::follow_roots(service.home.clone(), hub, send));
            struct Stop(tokio::task::JoinHandle<()>);
            impl Drop for Stop {
                fn drop(&mut self) {
                    self.0.abort();
                }
            }
            let _registry = Stop(registry);
            let mut pending = BTreeSet::new();
            let mut scanned = BTreeSet::new();
            while let Some(change) = changes.recv().await {
                match &change {
                    native_index::Change::Roster(roots) => {
                        scanned.retain(|root| roots.contains(root));
                        pending = roots
                            .iter()
                            .filter(|root| !scanned.contains(*root))
                            .cloned()
                            .collect();
                        if !pending.is_empty() {
                            service.native_ready.store(false, std::sync::atomic::Ordering::Release);
                        }
                    }
                    native_index::Change::Scan(root) | native_index::Change::Removed(root) => {
                        pending.remove(root);
                        scanned.insert(root.clone());
                    }
                    _ => {}
                }
                let worker = service.clone();
                let limits = limits.clone();
                let result = tokio::task::spawn_blocking(move || {
                    worker
                        .fold_native(change, &limits)
                        .map_err(|e| e.to_string())
                })
                .await;
                if !matches!(result, Ok(Ok(()))) {
                    eprintln!("Couldn't fold native usage: {result:?}");
                }
                if pending.is_empty()
                    && !service
                        .native_ready
                        .swap(true, std::sync::atomic::Ordering::AcqRel)
                {
                    service.changed_index();
                }
            }
        })
    }
    pub(super) fn fold_native(
        &self,
        change: native_index::Change,
        limits: &super::super::limits::Service,
    ) -> Result<()> {
        let now = kuvo_store::now_ms();
        let mut affected;
        let mut changed = false;
        let whole = matches!(change, native_index::Change::Scan(_));
        match change {
            native_index::Change::Roster(roots) => {
                let _gate = self.hold();
                let mut db = self.open()?;
                let before = db.total_changes();
                affected =
                    native_index::reconcile_roots(&mut db, &roots, self.machine_identity(), now)?;
                changed = db.total_changes() != before;
                let wanted = roots
                    .iter()
                    .map(|root| (root.provider.clone(), native_index::scan_key(root)))
                    .collect::<BTreeSet<_>>();
                self.account_scans
                    .lock()
                    .expect("usage account scans")
                    .retain(|source, _| {
                        !source.1.starts_with("native/") || wanted.contains(source)
                    });
            }
            native_index::Change::Removed(root) => {
                let _gate = self.hold();
                let mut db = self.open()?;
                let before = db.total_changes();
                affected = native_index::remove_root(&mut db, &root)?;
                changed = db.total_changes() != before;
                self.account_scans
                    .lock()
                    .expect("usage account scans")
                    .remove(&(root.provider.clone(), native_index::scan_key(&root)));
            }
            native_index::Change::Scan(root) => {
                let files;
                {
                    let _gate = self.hold();
                    let scan =
                        native_index::scan_files(&root.folder, root.kind, now - native_index::KEEP);
                    let mut db = self.open()?;
                    let before = db.total_changes();
                    affected = native_index::forget_missing(&mut db, &root, &scan)?;
                    changed |= db.total_changes() != before;
                    files = scan.files;
                }
                let (sessions, dirty) = self.fold_native_files(&root, files, limits, now)?;
                affected.extend(sessions);
                changed |= dirty;
            }
            native_index::Change::Files(root, paths) => {
                let files = native_index::changed_files(
                    &root.folder,
                    root.kind,
                    &paths,
                    now - native_index::KEEP,
                );
                let (sessions, dirty) = self.fold_native_files(&root, files, limits, now)?;
                affected = sessions;
                changed = dirty;
            }
        }
        if whole || changed {
            let _gate = self.hold();
            native_index::keep_observations(
                &mut *self.open()?,
                &mut self.native_observations.lock().expect("native usage observations"),
            )?;
        }
        changed |= self.reconcile_native(affected, now)?;
        if changed {
            self.changed_index();
        }
        Ok(())
    }
    pub(super) fn fold_native_files(
        &self,
        root: &native_index::Root,
        files: Vec<PathBuf>,
        limits: &super::super::limits::Service,
        now: i64,
    ) -> Result<(BTreeSet<String>, bool)> {
        let mut affected = BTreeSet::new();
        let mut dirty = false;
        // (Also with no file to read: the usage history is priced by the lists of now.)
        let mut db = {
            let _gate = self.hold();
            let mut db = self.open()?;
            self.price_index(&mut db, now)?;
            db
        };
        let mut failed = false;
        for path in files {
            let _gate = self.hold();
            // (The index may have moved to its new path since it was opened, #5574.)
            self.current(&mut db)?;
            // (For each file: a list that came since the last one has priced the rest already.)
            let (pricing, fallback, _) = self.price_index(&mut db, now)?;
            let before = db.total_changes();
            let mut observations = self
                .native_observations
                .lock()
                .expect("native usage observations");
            match native_index::fold_file(
                &mut db,
                &self.home,
                root,
                &path,
                now,
                &pricing,
                fallback.as_deref(),
                &mut observations,
            ) {
                Ok(sessions) => affected.extend(sessions),
                Err(error) => {
                    failed = true;
                    eprintln!("Couldn't fold usage file {}: {error}", path.display());
                }
            }
            dirty |= db.total_changes() != before;
        }
        {
            let mut issues = self.issues.lock().expect("usage issues");
            if failed {
                dirty |= issues.insert(root.provider.clone());
            } else {
                dirty |= issues.remove(&root.provider);
            }
        }
        {
            let _gate = self.hold();
            self.current(&mut db)?;
            if !failed {
                if dirty {
                    native_index::scanned(&db, root, now)?;
                }
                self.remember_account_scan(&root.provider, native_index::scan_key(root), now);
            }
            if dirty {
                set(&db, "rust-local-scan", &json!(now))?;
            }
            self.remember_counted(now);
        }
        let logged = native_index::recent_limits(&db, root, now.max(0) as u64)?;
        if !logged.is_empty() {
            limits.observe_logged(&root.provider, logged, now.max(0) as u64);
        }
        Ok((affected, dirty))
    }
    pub(super) fn reconcile_native(&self, affected: BTreeSet<String>, now: i64) -> Result<bool> {
        if !affected.is_empty() {
            let _gate = self.hold();
            let mut db = self.open()?;
            let pricing = self.pricing()?;
            let tx = db.transaction()?;
            let before = tx.total_changes();
            let mut seq = get(&tx, "sequence")?.and_then(|v| v.as_u64()).unwrap_or(0);
            for session in affected {
                let steps = {
                    let mut query = tx.prepare_cached(&format!("SELECT n.provider,n.thread,n.created,{} FROM native_step n JOIN event e ON n.key=e.key WHERE n.session=? ORDER BY n.created", body_columns("e")))?;
                    query
                        .query_map([session], |r| {
                            Ok((
                                r.get::<_, String>(0)?,
                                r.get::<_, String>(1)?,
                                r.get::<_, i64>(2)?,
                                body_of(r, 3)?,
                            ))
                        })?
                        .collect::<rusqlite::Result<Vec<_>>>()?
                };
                for (provider, thread, created, body) in steps {
                    reconcile_native_step(
                        &tx,
                        &mut seq,
                        now,
                        &pricing,
                        &serde_json::from_str(&body)?,
                        &provider,
                        Some(&thread),
                        created,
                    )?;
                }
            }
            set(&tx, "sequence", &json!(seq))?;
            let changed = tx.total_changes() != before;
            tx.commit()?;
            return Ok(changed);
        }
        Ok(false)
    }
}

/// Reconcile independently of the source transcript. A file notification can
/// refine a completed portable step using only the saved metadata, not its words.
#[allow(clippy::too_many_arguments)]
pub(super) fn reconcile_native_step(
    db: &Connection,
    seq: &mut u64,
    now: i64,
    pricing: &Pricing,
    body: &Value,
    account_provider: &str,
    thread: Option<&str>,
    created: i64,
) -> Result<()> {
    let key = body["key"].as_str().ok_or("missing portable usage key")?;
    let provider = body["provider"].as_str().ok_or("missing usage provider")?;
    let at = body["at"].as_i64().ok_or("missing usage time")?;
    // A turn whose calls may have been let go is settled: its calls' records stay as they were
    // read, and take only what the turn itself says now (a new title, say).
    if settled_turn(db, created)? {
        return carry_settled(db, seq, now, pricing, body, key);
    }
    let mut active = BTreeSet::new();
    if let Some(thread) = thread {
        for (dedup, native) in native_index::candidates(
            db,
            account_provider,
            thread,
            created.saturating_sub(1000),
            at.saturating_add(1000),
        )? {
            let native_call = if provider == "antigravity" {
                native.call.as_deref().unwrap_or(&dedup)
            } else if provider == "claude" {
                native
                    .message
                    .as_deref()
                    .or(native.request.as_deref())
                    .unwrap_or(&dedup)
            } else {
                &dedup
            };
            let native_key = hash(&json!([provider, thread, native_call]));
            // A native observation may land in overlapping portable turns; the
            // first claimant owns it, including after a restart.
            let owner: Option<Option<String>> = db
                .prepare_cached("SELECT supersedes FROM event WHERE key=?")?
                .query_row([&native_key], |r| r.get(0))
                .optional()?;
            if owner.is_some_and(|owner| owner.as_deref() != Some(key)) {
                continue;
            }
            active.insert(native_key.clone());
            let mut actual = body.clone();
            actual["key"] = json!(native_key);
            actual["call"] = json!(native_call);
            actual["supersedes"] = json!(key);
            actual["nativeSession"] = json!(thread);
            actual["at"] = json!(native.at);
            actual.as_object_mut().expect("object").remove("partial");
            if let Some(model) = &native.model {
                actual["model"] = json!(model);
            }
            if let Some(pricing_model) = &native.pricing_model {
                actual["pricingModels"] = if provider == "antigravity" {
                    json!([native.model, pricing_model])
                } else {
                    json!([pricing_model])
                };
            }
            let t = native.counts.price_tokens();
            actual["tokens"] = json!({"input":t.input,"output":t.output,"cacheRead":t.cache_read,"cacheWrite5m":t.cache_write_5m,"cacheWrite1h":t.cache_write_1h,"fast":t.fast});
            if let Some(total) = native.counts.total {
                actual["reportedTotal"] = json!(total);
            }
            if native.counts.ultrafast {
                actual["tokens"]["ultrafast"] = json!(true);
            }
            let cost = estimate_body(&actual, pricing, now);
            let count = t
                .input
                .saturating_add(t.output)
                .saturating_add(t.cache_write_5m)
                .saturating_add(t.cache_write_1h);
            save_event(
                db,
                seq,
                now,
                actual,
                cost,
                Some(count),
                Some(
                    native
                        .counts
                        .total
                        .unwrap_or(count.saturating_add(t.cache_read)),
                ),
                Some(t.input),
                Some(t.cache_read),
                Some(t.cache_write_5m.saturating_add(t.cache_write_1h)),
                Some(t.output),
            )?;
        }
    }
    let old = {
        let mut query =
            db.prepare_cached("SELECT key FROM event WHERE supersedes=? AND sender IS NULL")?;
        query
            .query_map([key], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?
    };
    for stale in old.into_iter().filter(|key| !active.contains(key)) {
        // Only a correction here retires a call. Folding and ageing also remove rows.
        // Save its full key in the same transaction so a peer's stale copy stays out.
        db.execute(
            "INSERT INTO insight_deleted(key,at,deleted)
             SELECT unhex(key),at,? FROM event WHERE key=? AND sender IS NULL
             ON CONFLICT(key) DO UPDATE SET at=excluded.at, deleted=excluded.deleted
             WHERE excluded.deleted >= insight_deleted.deleted",
            params![now, stale],
        )?;
        db.execute("DELETE FROM event WHERE key=? AND sender IS NULL", [&stale])?;
    }
    Ok(())
}

/// A settled turn's calls' records, read again as `reconcile_native_step` reads them, with what
/// each call gave it taken from its own record rather than from the call (#5574).
fn carry_settled(
    db: &Connection,
    seq: &mut u64,
    now: i64,
    pricing: &Pricing,
    body: &Value,
    key: &str,
) -> Result<()> {
    let records = {
        let mut query = db.prepare_cached(&format!(
            "SELECT tokens,processed,input,cache_read,cache_write,output,{} FROM event WHERE supersedes=? AND sender IS NULL",
            body_columns("event")
        ))?;
        query
            .query_map([key], |r| {
                Ok((
                    [r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?],
                    body_of(r, 6)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<([Option<u64>; 6], String)>>>()?
    };
    for ([count, processed, input, cached, creation, output], record) in records {
        let read: Value = serde_json::from_str(&record)?;
        // (In the order, and with the fields, the call gave them.)
        let mut actual = body.clone();
        actual["key"] = read["key"].clone();
        actual["call"] = read["call"].clone();
        actual["supersedes"] = json!(key);
        actual["nativeSession"] = read["nativeSession"].clone();
        actual["at"] = read["at"].clone();
        actual.as_object_mut().expect("object").remove("partial");
        for field in ["model", "pricingModels", "tokens", "reportedTotal"] {
            if let Some(value) = read.get(field) {
                actual[field] = value.clone();
            }
        }
        let cost = estimate_body(&actual, pricing, now);
        save_event(
            db, seq, now, actual, cost, count, processed, input, cached, creation, output,
        )?;
    }
    Ok(())
}

/// Whether a turn begun at `created` is settled: the calls it's read from (from a second before
/// it began, `native_index::candidates`) may have been let go (`keep::SETTLED`), so it isn't
/// read from them again.
pub(super) fn settled_turn(db: &Connection, created: i64) -> Result<bool> {
    Ok(native_index::settled(db)?.is_some_and(|settled| created.saturating_sub(1000) < settled))
}
