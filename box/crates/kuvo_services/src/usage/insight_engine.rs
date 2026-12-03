//! OpenCode's sessions followed into the index, and recounts.
use super::*;

impl Service {
    pub(super) fn engine_folder(&self) -> PathBuf {
        std::env::var_os("KUVO_ENGINE_DATA")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| self.home.join("data/opencode"))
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
                service
                    .native_ready
                    .store(true, std::sync::atomic::Ordering::Release);
                service.fold_engine(
                    super::super::engine_index::databases(&service.engine_folder())?,
                    true,
                )?;
                if !service
                    .engine_ready
                    .swap(true, std::sync::atomic::Ordering::AcqRel)
                {
                    service.changed_index();
                }
                let _gate = service.gate.lock().expect("insights gate");
                let mut db = service.open()?;
                service.scan(&mut db, Timestamp::now().as_millisecond())?;
                service
                    .caught_up
                    .store(true, std::sync::atomic::Ordering::Release);
                service.changed_index();
                Ok(())
            };
            count().map_err(|error| error.to_string())
        })
        .await;
    }
    pub fn follow_engine(&self, hub: kuvo_os::watch::WatchHub) -> tokio::task::JoinHandle<()> {
        let service = self.clone();
        tokio::spawn(async move {
            let root = service.engine_folder();
            let (send, mut inbox) = tokio::sync::mpsc::channel(8);
            let task = tokio::spawn(super::super::engine_index::follow(root, hub, send));
            struct Stop(tokio::task::JoinHandle<()>);
            impl Drop for Stop {
                fn drop(&mut self) {
                    self.0.abort();
                }
            }
            let _watch = Stop(task);
            while let Some(paths) = inbox.recv().await {
                let worker = service.clone();
                let result = tokio::task::spawn_blocking(move || {
                    worker.fold_engine(paths, false).map_err(|e| e.to_string())
                })
                .await;
                if !matches!(result, Ok(Ok(()))) {
                    eprintln!("Couldn't fold engine usage: {result:?}");
                }
                if !service
                    .engine_ready
                    .swap(true, std::sync::atomic::Ordering::AcqRel)
                {
                    service.changed_index();
                }
            }
        })
    }
    pub(super) fn fold_engine(&self, paths: Vec<PathBuf>, force_headers: bool) -> Result<()> {
        let now = Timestamp::now().as_millisecond();
        let prices = self.pricing()?;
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
        if let Ok(kept) = super::super::engine_index::databases(&folder) {
            let _gate = self.gate.lock().expect("insights gate");
            let db = self.open()?;
            let keys = kept.iter().map(|path| key_of(path)).collect::<Vec<_>>();
            super::super::engine_hosted_history::retain(&db, &keys)?;
        }
        let mut failed = false;
        for path in paths {
            if !path.is_file() {
                continue;
            }
            let _gate = self.gate.lock().expect("insights gate");
            let result = (|| -> Result<()> {
                let mut db = self.open()?;
                let key = key_of(&path);
                let checkpoint = get(&db, &key)?
                    .and_then(|v| {
                        serde_json::from_value::<super::super::engine_index::Checkpoint>(v).ok()
                    })
                    .unwrap_or_default();
                let tx = db.transaction()?;
                let mut seq = get(&tx, "sequence")?.and_then(|v| v.as_u64()).unwrap_or(0);
                let mut decoded = 0u64;
                // Read relevant saved session headers only on a changed engine channel.
                // An old index seeds that set once, including retained peer observations.
                let known = if checkpoint.lineage_version == 0 || force_headers {
                    let mut q = tx.prepare("SELECT DISTINCT session FROM event")?;
                    let rows = q.query_map([], |row| row.get::<_, String>(0))?;
                    rows.collect::<rusqlite::Result<Vec<_>>>()?
                } else {
                    lineage::channel_sessions(&tx, &key)?
                };
                let mut lines = BTreeMap::<String, lineage::Line>::new();
                let next = super::super::engine_index::read(
                    &path,
                    now - 366 * DAY,
                    &checkpoint,
                    &known,
                    force_headers,
                    |version| super::super::engine_hosted_history::reset(&tx, &key, version),
                    |record, sessions| {
                        decoded += 1;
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
                    let bots = lineage::Bots::read(&self.home);
                    let nodes = sessions
                        .into_iter()
                        .map(|(id, header)| (id, header.node))
                        .collect::<BTreeMap<_, _>>();
                    lineage::keep_channel(&tx, &key, &nodes)?;
                    lineage::take(&tx, 0, &nodes, &bots, &mut seq, force_headers)?;
                    super::super::engine_codex_history::source(
                        &tx,
                        &key,
                        next.sign_in,
                        now,
                        &place,
                    )?;
                    super::super::engine_hosted_history::source(
                        &tx,
                        &key,
                        &path.to_string_lossy(),
                        now,
                        &go,
                        &zen,
                    )?;
                    set(&tx, &key, &serde_json::to_value(next)?)?;
                    set(&tx, &format!("{key}/decoded"), &json!(decoded))?;
                    set(&tx, "sequence", &json!(seq))?;
                }
                tx.commit()?;
                Ok(())
            })();
            if let Err(error) = result {
                failed = true;
                eprintln!(
                    "Couldn't read engine usage database {}: {error}",
                    path.display()
                );
            }
        }
        {
            let mut issues = self.issues.lock().expect("usage issues");
            if failed {
                issues.insert("opencode".into());
            } else {
                issues.remove("opencode");
            }
        }
        let _gate = self.gate.lock().expect("insights gate");
        let db = self.open()?;
        set(&db, "rust-local-scan", &json!(now))?;
        self.remember_counted(now);
        self.changed_index();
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
        let provider = record.provider.as_deref().unwrap_or("opencode");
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
