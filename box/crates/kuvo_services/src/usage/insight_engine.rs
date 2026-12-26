//! OpenCode's sessions followed into the index, and recounts.
use super::*;

impl Service {
    pub(super) fn engine_folder(&self) -> PathBuf {
        if let Ok(Some(native)) = kuvo_store::home::read_native_opencode(&self.home) {
            if let Some(folder) = native.database.parent() { return folder.to_owned(); }
        }
        std::env::var_os("KUVO_ENGINE_DATA")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| self.home.join("data/opencode"))
    }
    fn engine_sources(&self) -> Result<Vec<PathBuf>> {
        if let Some(native) = kuvo_store::home::read_native_opencode(&self.home)? {
            let path = native.database;
            if !path.is_file() { return Ok(Vec::new()); }
            let folder = path.parent().ok_or("OpenCode database has no folder")?;
            return Ok(super::super::engine_index::owned(folder, &path)?.into_iter().collect());
        }
        super::super::engine_index::databases(&self.engine_folder())
    }
    pub async fn recount(&self) {
        let Some(history) = self.history.clone() else {
            return;
        };
        let roots = match native_index::roots(&self.home).await {
            Ok(roots) => roots,
            Err(error) => {
                eprintln!("Couldn't list usage roots: {error}");
                return;
            }
        };
        let service = self.clone();
        let _ = tokio::task::spawn_blocking(move || -> std::result::Result<(), String> {
            let count = || -> Result<()> {
                service
                    .fold_native(native_index::Change::Roster(roots.clone()), &history.limits)?;
                for root in roots {
                    service.fold_native(native_index::Change::Scan(root), &history.limits)?;
                }
                if !service
                    .native_ready
                    .swap(true, std::sync::atomic::Ordering::AcqRel)
                {
                    service.changed_index();
                }
                service.fold_engine(
                    service.engine_sources()?,
                    true,
                )?;
                if !service
                    .engine_ready
                    .swap(true, std::sync::atomic::Ordering::AcqRel)
                {
                    service.changed_index();
                }
                let _gate = service.hold();
                let mut db = service.open()?;
                let changed =
                    service.scan_changed(&mut db, kuvo_store::now_ms(), None, true)?;
                let first = !service
                    .caught_up
                    .swap(true, std::sync::atomic::Ordering::AcqRel);
                if changed || first {
                    service.changed_index();
                }
                Ok(())
            };
            count().map_err(|error| error.to_string())
        })
        .await;
    }
    pub fn follow_engine(&self, hub: kuvo_os::watch::WatchHub) -> tokio::task::JoinHandle<()> {
        let service = self.clone();
        tokio::spawn(async move {
            // Before cutover the old directory can have several release channels;
            // afterwards watch exactly the verified native database (including an
            // arbitrary OPENCODE_DB name) and never scan neighboring terminal stores.
            let marker = service.home.join("data/opencode-native-migration.json");
            let mut migration = kuvo_os::watch::FileSet::new(hub.clone());
            migration.set_files(vec![marker]);
            loop {
                if let Some(native) = kuvo_store::home::native_opencode(&service.home) {
                    let mut wal = native.database.as_os_str().to_owned();
                    wal.push("-wal");
                    let mut files = kuvo_os::watch::FileSet::new(hub.clone());
                    files.set_files(vec![native.database, PathBuf::from(wal)]);
                    loop {
                        let worker = service.clone();
                        let result = tokio::task::spawn_blocking(move || {
                            worker.engine_sources().and_then(|paths| worker.fold_engine(paths, false)).map_err(|e| e.to_string())
                        }).await;
                        if !matches!(result, Ok(Ok(()))) {
                            eprintln!("Couldn't fold native OpenCode usage: {result:?}");
                        }
                        if !service.engine_ready.swap(true, std::sync::atomic::Ordering::AcqRel) {
                            service.changed_index();
                        }
                        tokio::select! {
                            _ = migration.changed() => break,
                            () = files.written() => {}
                        }
                    }
                    continue;
                }
                let (send, mut inbox) = tokio::sync::mpsc::channel(8);
                let task = tokio::spawn(super::super::engine_index::follow(service.engine_folder(), hub.clone(), send));
                struct Stop(tokio::task::JoinHandle<()>);
                impl Drop for Stop {
                    fn drop(&mut self) { self.0.abort(); }
                }
                let _watch = Stop(task);
                loop {
                    let paths = tokio::select! {
                        _ = migration.changed() => break,
                        paths = inbox.recv() => match paths { Some(paths) => paths, None => return }
                    };
                    let worker = service.clone();
                    let result = tokio::task::spawn_blocking(move || {
                        worker.fold_engine(paths, false).map_err(|e| e.to_string())
                    }).await;
                    if !matches!(result, Ok(Ok(()))) {
                        eprintln!("Couldn't fold engine usage: {result:?}");
                    }
                    if !service.engine_ready.swap(true, std::sync::atomic::Ordering::AcqRel) {
                        service.changed_index();
                    }
                }
            }
        })
    }
    pub(super) fn fold_engine(&self, paths: Vec<PathBuf>, force_headers: bool) -> Result<()> {
        let now = kuvo_store::now_ms();
        let folder = self.engine_folder();
        let computer = self.machine_identity();
        let place = native_index::place_of(computer, &folder, None);
        let go = native_index::place_of(computer, &folder, Some("opencode:opencode-go"));
        let zen = native_index::place_of(computer, &folder, Some("opencode:opencode"));
        let key_of = |path: &Path| {
            format!(
                "scan/rust-engine-v1/{}",
                hex::encode(Sha256::digest(path.as_os_str().as_encoded_bytes()))
            )
        };
        // Directory enumeration is tiny and lets a deleted channel lose its history
        // without reopening unchanged databases or touching durable Insights events.
        let mut changed = false;
        if let Ok(kept) = self.engine_sources() {
            let _gate = self.hold();
            let db = self.open()?;
            let keys = kept.iter().map(|path| key_of(path)).collect::<Vec<_>>();
            changed |= super::super::engine_hosted_history::retain(&db, &keys)?;
            self.engine_observations
                .lock()
                .expect("engine usage observations")
                .retain(|key, _| keys.contains(key));
            self.account_scans
                .lock()
                .expect("usage account scans")
                .retain(|(_, source), _| {
                    !source.starts_with("scan/rust-engine-v1/") || keys.contains(source)
                });
        }
        let mut failed = false;
        let native = kuvo_store::home::read_native_opencode(&self.home)?;
        let owned = native.as_ref().map(|state| kuvo_agents::session_store::SessionStore::native_opencode_ids_from_disk(&self.home, state)).transpose()?;
        for path in paths {
            if native.as_ref().is_some_and(|state| state.database.canonicalize().ok().as_ref() != Some(&path)) {
                continue;
            }
            if !path.is_file() {
                continue;
            }
            let _gate = self.hold();
            let result = (|| -> Result<(bool, Option<Vec<&'static str>>)> {
                let mut db = self.open()?;
                let prices = self.pricing()?;
                let key = key_of(&path);
                let durable = get(&db, &key)?;
                let mut observations = self
                    .engine_observations
                    .lock()
                    .expect("engine usage observations");
                let durable_checkpoint = durable
                    .clone()
                    .and_then(|v| {
                        serde_json::from_value::<super::super::engine_index::Checkpoint>(v).ok()
                    })
                    .unwrap_or_default();
                let migration = !durable_checkpoint.current_format();
                let checkpoint = observations
                    .get(&key)
                    .filter(|(old, _)| old == &durable)
                    .map(|(_, latest)| latest.clone())
                    .unwrap_or(durable_checkpoint);
                let tx = db.transaction()?;
                let before = tx.total_changes();
                let mut observed = None;
                let mut providers = None;
                let mut seq = get(&tx, "sequence")?.and_then(|v| v.as_u64()).unwrap_or(0);
                let mut decoded = 0u64;
                // Read relevant saved session headers only on a changed engine channel.
                // An old index seeds that set once, including retained peer observations.
                let known = if checkpoint.lineage_version == 0 || force_headers {
                    let mut q = tx.prepare(
                        "SELECT session FROM event UNION SELECT session FROM insight_rollup",
                    )?;
                    let rows = q.query_map([], |row| row.get::<_, String>(0))?;
                    rows.collect::<rusqlite::Result<Vec<_>>>()?
                } else {
                    lineage::channel_sessions(&tx, &key)?
                };
                let mut lines = BTreeMap::<String, lineage::Line>::new();
                // A full scan is not itself a change. Track existing IDs that
                // have not been seen, so an older maker can skip unchanged calls.
                let full_scans = std::cell::RefCell::new(BTreeMap::<i64, BTreeSet<String>>::new());
                let next = super::super::engine_index::read(
                    &path,
                    now - 366 * DAY,
                    &checkpoint,
                    &known,
                    owned.as_ref(),
                    force_headers,
                    |version| {
                        full_scans.borrow_mut().insert(
                            version,
                            super::super::engine_hosted_history::full_scan_existing(
                                &tx, &key, version,
                            )?,
                        );
                        Ok(())
                    },
                    |record, sessions| {
                        decoded += 1;
                        if let Some(missing) = full_scans.borrow_mut().get_mut(&record.version) {
                            missing.remove(&record.call);
                        }
                        super::super::engine_codex_history::observe(&tx, &key, &record, &prices)?;
                        super::super::engine_hosted_history::observe(&tx, &key, &record)?;
                        let line = match lines.entry(record.session.clone()) {
                            std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                            std::collections::btree_map::Entry::Vacant(entry) => {
                                entry.insert(lineage::line_of(&tx, &record.session)?)
                            }
                        };
                        self.accept_engine(&tx, &mut seq, now, &prices, record, sessions, line)
                    },
                )?;
                if let Some((next, sessions)) = next {
                    for (version, missing) in full_scans.into_inner() {
                        super::super::engine_hosted_history::finish_full_scan(
                            &tx, &key, version, &missing,
                        )?;
                    }
                    let bots = lineage::Bots::read(&self.home);
                    for (id, header) in &sessions {
                        if let Some(title) = &header.title {
                            newest::rename(&tx, &mut seq, id, title)?;
                        }
                    }
                    let nodes = sessions
                        .into_iter()
                        .map(|(id, header)| (id, header.node))
                        .collect::<BTreeMap<_, _>>();
                    lineage::keep_channel(&tx, &key, &nodes)?;
                    lineage::take(&tx, 0, &nodes, &bots, &mut seq, force_headers)?;
                    let data_changed = tx.total_changes() != before;
                    super::super::engine_codex_history::source(
                        &tx,
                        &key,
                        next.sign_in,
                        now,
                        &place,
                        data_changed,
                    )?;
                    super::super::engine_hosted_history::source(
                        &tx,
                        &key,
                        &path.to_string_lossy(),
                        now,
                        &go,
                        &zen,
                        data_changed,
                    )?;
                    let mut found = Vec::new();
                    if next.sign_in.active() {
                        found.push("openai");
                    }
                    for provider in ["opencode-go", "opencode"] {
                        let present: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM engine_hosted_call WHERE source=? AND provider=?)", params![key,provider], |r| r.get(0))?;
                        if present {
                            found.push(provider);
                        }
                    }
                    providers = Some(found);
                    if migration || tx.total_changes() != before {
                        set(&tx, &key, &serde_json::to_value(next)?)?;
                        set(&tx, &format!("{key}/decoded"), &json!(decoded))?;
                        set(&tx, "sequence", &json!(seq))?;
                    } else {
                        observed = Some(next);
                    }
                }
                let dirty = tx.total_changes() != before;
                tx.commit()?;
                if let Some(next) = observed {
                    if observations.len() >= 512 && !observations.contains_key(&key) {
                        observations.pop_first();
                    }
                    observations.insert(key, (durable, next));
                } else if dirty {
                    observations.remove(&key);
                }
                Ok((dirty, providers))
            })();
            match result {
                Ok((dirty, providers)) => {
                    changed |= dirty;
                    let key = key_of(&path);
                    if let Some(providers) = providers {
                        self.account_scans
                            .lock()
                            .expect("usage account scans")
                            .retain(|(provider, source), _| {
                                source != &key || providers.contains(&provider.as_str())
                            });
                        for provider in providers {
                            self.remember_account_scan(provider, key.clone(), now);
                        }
                    }
                }
                Err(error) => {
                    failed = true;
                    eprintln!(
                        "Couldn't read engine usage database {}: {error}",
                        path.display()
                    );
                }
            }
        }
        {
            let mut issues = self.issues.lock().expect("usage issues");
            if failed {
                changed |= issues.insert("opencode".into());
            } else {
                changed |= issues.remove("opencode");
            }
        }
        if changed {
            let _gate = self.hold();
            let db = self.open()?;
            set(&db, "rust-local-scan", &json!(now))?;
            self.changed_index();
        }
        self.remember_counted(now);
        Ok(())
    }
    #[allow(clippy::too_many_arguments)]
    pub(super) fn accept_engine(
        &self,
        db: &Connection,
        seq: &mut u64,
        now: i64,
        pricing: &Pricing,
        record: super::super::engine_index::Record,
        sessions: &BTreeMap<String, super::super::engine_index::Session>,
        line: &lineage::Line,
    ) -> Result<()> {
        let human = record.role == "user";
        let saved = sessions.get(&record.session);
        if human
            && (saved.is_some_and(|s| s.node.parent.is_some() || s.seat)
                || matches!(
                    record.source.as_deref(),
                    Some("agent" | "group" | "queue" | "wake" | "system")
                ))
        {
            return Ok(());
        }
        if !human && record.completed.is_none() && record.usage.is_none() {
            return Ok(());
        }
        let at = record.completed.unwrap_or(record.created);
        if at < now - 366 * DAY || at > now + DAY {
            return Ok(());
        }
        let computer = record.origin.as_deref().unwrap_or(self.alias());
        if computer != self.alias() && computer != self.own_key() {
            return Ok(());
        }
        // A user message carries no model; the session's model names its account.
        let provider = record
            .provider
            .as_deref()
            .or_else(|| saved.and_then(|session| session.provider.as_deref()))
            .unwrap_or("opencode");
        let account = record
            .observed_account
            .clone()
            .unwrap_or_else(|| format!("{computer}/{provider}"));
        let key = hash(&json!(["engine", record.session, record.call]));
        let mut body = json!({"key":key,"at":at,"session":record.session,"call":record.call,"computer":computer,"provider":provider,"account":account});
        if let Some(s) = saved
            && let Some(title) = &s.title
        {
            body["title"] = json!(title);
        }
        if line.root != record.session {
            body["root"] = json!(line.root);
        }
        if let Some(bot) = &line.bot {
            body["bot"] = json!(bot);
        }
        if let Some(name) = &line.name {
            body["botName"] = json!(name);
        }
        if line.own {
            body["botOwn"] = json!(true);
        }
        if record.origin.is_some() {
            body["attributed"] = json!(true);
        }
        if record.observed_account.is_some() {
            body["accountObserved"] = json!(true);
        }
        if let Some(model) = &record.model {
            body["model"] = json!(model);
        }
        if let Some(agent) = &record.agent {
            body["agent"] = json!(agent);
        }
        if let Some(skills) = &record.skills {
            body["skills"] = json!(skills);
        }
        let mut input = None;
        let mut output = None;
        let mut cached = None;
        let mut creation = None;
        let mut processed = None;
        let mut count = None;
        if human {
            body["human"] = json!(true);
        } else if let Some(raw) = record.usage {
            let buckets = tokens(&raw);
            if let Some(t) = buckets.as_ref() {
                input = t.input;
                output = t.output;
                cached = t.cache_read;
                creation = super::super::insight_mail::total([t.cache_write_5m, t.cache_write_1h]);
                count = super::super::insight_mail::total([input, output, creation]);
                processed = super::super::insight_mail::total(t.fields());
                body["tokens"] = json!(t);
            }
            if let Some(total) = token_count(&raw["total"]) {
                processed = Some(total);
                body["reportedTotal"] = json!(total);
            }
            if buckets.is_none() {
                body["partial"] = json!(true);
            }
        } else {
            body["partial"] = json!(true);
        }
        let cost = estimate_body(&body, pricing, now);
        save_event(
            db, seq, now, body, cost, count, processed, input, cached, creation, output,
        )?;
        Ok(())
    }
}
