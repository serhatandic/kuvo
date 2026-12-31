//! The transcripts read into the index: what changed since the last scan.
use super::*;

impl Service {
    /// COMPAT(2027-03-11): Read only the compact usage projection of the new transcript format. Legacy JSON rows
    /// are consumed one conversation at a time. No prompt or reply words enter the index.
    /// Goes when supported upgrades, restores and rollbacks no longer need the old records.
    pub fn scan(&self, db: &mut Connection, now: i64) -> Result<()> {
        self.scan_changed(db, now, None, true).map(|_| ())
    }
    /// Whether the index changed: a usage event saved or revised, or a conversation's line.
    /// A conversation only read, or written again as it was, changes nothing. `changed` names the
    /// conversations to look at (all when `None`); `repair` also writes every listed
    /// conversation's line into its events again, as a catch-up does, whether its line changed
    /// or not.
    pub(super) fn scan_changed(
        &self,
        db: &mut Connection,
        now: i64,
        changed: Option<&BTreeSet<String>>,
        repair: bool,
    ) -> Result<bool> {
        let root = self.home.join("agents/sessions");
        let pricing = self.pricing()?;
        let mut headers = BTreeMap::new();
        let listed = changed.is_none().then(|| {
            kuvo_store::files::list_of(&root)
                .into_iter()
                .filter_map(|name| name.to_str().map(str::to_owned))
                .collect::<BTreeSet<_>>()
        });
        let mut wanted = changed
            .or(listed.as_ref())
            .into_iter()
            .flatten()
            .cloned()
            .collect::<Vec<_>>();
        let mut seen = BTreeSet::new();
        while let Some(id) = wanted.pop() {
            if !id.starts_with("ses_")
                || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                || !seen.insert(id.clone())
            {
                continue;
            }
            let folder = root.join(&id);
            let Some(text) = kuvo_store::files::text_of(&folder.join("session.json")) else {
                continue;
            };
            let Ok(session) = serde_json::from_str::<Value>(&text) else {
                continue;
            };
            if session["id"].as_str() != Some(&id) {
                continue;
            }
            let node = lineage::Node::from_metadata(
                session["parentID"].as_str().map(str::to_owned),
                &session["metadata"],
            );
            wanted.extend(node.parent.iter().chain(node.starters.iter()).cloned());
            headers.insert(id, (folder, session));
        }
        let mut observed = self
            .observed_stamps
            .lock()
            .expect("usage file observations");
        let mut observations = BTreeMap::new();
        // Even an unchanged scan writes the sequence conditionally. Take our
        // turn before reading it so SQLite can wait for a writer already there.
        // A deferred read-to-write upgrade can fail without the busy timeout.
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let changes = tx.total_changes();
        let mut seq = get(&tx, "sequence")?.and_then(|v| v.as_u64()).unwrap_or(0);
        let started = seq;
        let nodes = headers
            .iter()
            .map(|(id, (_, session))| {
                (
                    id.clone(),
                    lineage::Node::from_metadata(
                        session["parentID"].as_str().map(str::to_owned),
                        &session["metadata"],
                    ),
                )
            })
            .collect::<BTreeMap<_, _>>();
        let bots = lineage::Bots::read(&self.home);
        let lines_changed = lineage::take(&tx, 1, &nodes, &bots, &mut seq, repair)?;
        for id in gone(&tx, &root, changed, listed.as_ref())? {
            tx.execute("DELETE FROM state WHERE key=?", [checkpoint_key(&id)])?;
        }
        for (id, (folder, session)) in &headers {
            if changed.is_some_and(|selected| !selected.contains(id)) {
                continue;
            }
            // OpenCode conversations are counted from its own database, not its portable mirror.
            let agent = session["model"]["providerID"]
                .as_str()
                .and_then(kuvo_agents::accounts::Provider::of_model);
            if agent.is_some_and(|agent| agent.kind == kuvo_agents::accounts::AgentKind::OpenCode) {
                continue;
            }
            // A watch notice names a conversation, not necessarily a changed transcript.
            // Neither a saved mode nor a new title is evidence of another usage record.
            let observed_file = |name: &str| file_stamp(&folder.join(name))
                // Opening a transcript with no WAL leaves an empty one beside it.
                .filter(|(len, _)| *len != 0 || !name.ends_with("-wal"))
                .map(|(len, mtime)| (len, mtime.map(|n| n.to_string())));
            let files = ["messages-v1.sqlite", "messages-v1.sqlite-wal", "messages.json"].map(observed_file);
            let mut stamp = hash(&json!(files));
            let checkpoint = checkpoint_key(id);
            let durable = kept_checkpoint(&tx, &checkpoint)?;
            let before = durable.as_ref().map(|durable| {
                observed
                    .get(id)
                    .filter(|(kept, _)| kept == durable)
                    .map_or(durable, |(_, latest)| latest)
            });
            let line = lineage::line_of(&tx, id)?;
            let lineage = line.root.as_str();
            let bot = line.bot.as_deref();
            let bot_name = line.name.as_deref();
            // A session's updated timestamp changes on each turn, but its attribution
            // usually does not. Only that relevant header signature forces re-attribution.
            let agent = match kuvo_agents::session_store::read_agent(folder) {
                Ok(saved) => Value::Object(saved),
                Err(error) => {
                    eprintln!("{error}");
                    continue;
                }
            };
            let transcript_changes = tx.total_changes();
            let transcript_sequence = seq;
            let threads = native_index::threads(&tx, id, &agent)?;
            // The model in the header is for the next prompt. An earlier answer names
            // its own model, and changing providers mustn't move old prompts to the new
            // account. Ownership and the native threads still affect past steps.
            let header = hash(&json!([
                session["parentID"], lineage, bot, line.own, "skills-v1-buckets-v2", threads
            ]));
            let title = session["title"].as_str();
            let mut same_owner = before.is_some_and(|b| b.header == header);
            // COMPAT(2027-03-11): Earlier checkpoints included both headers' file
            // times and the selected model. Leave a matching one alone on upgrade.
            // Goes when supported updates no longer start with those checkpoints.
            if let Some(old) = before.filter(|_| !same_owner) {
                let named = |title: Option<&str>, name: Option<&str>| hash(&json!([
                    title, session["model"], session["parentID"], lineage, bot, name,
                    line.own, "skills-v1-buckets-v2", threads
                ]));
                same_owner = old.header == named(title, bot_name);
                if same_owner && old.stamp == hash(&json!([
                    observed_file("session.json"), observed_file("agent.json"), files[0], files[1], files[2]
                ])) {
                    continue;
                }
                same_owner |= old.header == named(old.title.as_deref(), old.bot_name.as_deref());
            }
            let known = |stamp: &str| same_owner && before.is_some_and(|b| b.stamp == stamp);
            if !known(&stamp) && !self.settled(id, &stamp, &folder.join("messages-v1.sqlite-wal"), now) {
                stamp.push_str(UNSETTLED);
            }
            if let Some(old) = before.filter(|_| known(&stamp)) {
                if old.title.as_deref() != title {
                    if let Some(title) = title {
                        newest::rename(&tx, &mut seq, id, title)?;
                    }
                    let mut next = old.clone();
                    next.title = title.map(str::to_owned);
                    next.decoded = 0;
                    set(&tx, &checkpoint, &serde_json::to_value(next)?)?;
                }
                continue;
            }
            let mut decoded = 0;
            let mut cursor = None;
            #[cfg(debug_assertions)]
            if std::env::var_os("KUVO_TEST_DISK").is_some() {
                eprintln!("disk-insights {id}");
            }
            let mut accept = |message: Value| -> Result<()> {
                let role = message["type"].as_str().unwrap_or_default();
                if !matches!(role, "user" | "assistant") {
                    return Ok(());
                }
                let human = role == "user";
                if human
                    && (session["parentID"].is_string()
                        || matches!(
                            message["metadata"]["source"].as_str(),
                            Some("agent" | "group" | "queue" | "wake" | "system")
                        ))
                {
                    return Ok(());
                }
                let completed = message["time"]["completed"].as_i64();
                if !human && completed.is_none() {
                    return Ok(());
                }
                let Some(at) = completed.or_else(|| message["time"]["created"].as_i64()) else {
                    return Ok(());
                };
                if at < now - 366 * DAY || at > now + DAY {
                    return Ok(());
                }
                if message["time"]["usageSession"]
                    .as_str()
                    .is_some_and(|s| s != id)
                {
                    return Ok(());
                }
                let Some(call) = message["id"].as_str() else {
                    return Ok(());
                };
                let computer = message["time"]["origin"].as_str().unwrap_or(self.alias());
                if computer != self.alias() && computer != self.own_key() {
                    return Ok(());
                }
                let model = if human {
                    &session["model"]
                } else {
                    &message["model"]
                };
                let account_provider = model["providerID"].as_str().unwrap_or("engine");
                let provider = provider_name(account_provider);
                let account = message["time"]["usageAccount"]
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("{computer}/{account_provider}"));
                let key = hash(&json!(["kuvo", id, call]));
                let tokens = if human || provider == "cursor" {
                    None
                } else {
                    tokens(&message["tokens"])
                };
                let partial = !human && tokens.is_none();
                let model_id = model["id"].as_str();

                let input = tokens.as_ref().and_then(|t| t.input);
                let output = tokens.as_ref().and_then(|t| t.output);
                let cached = tokens.as_ref().and_then(|t| t.cache_read);
                let creation = tokens.as_ref().and_then(|t| {
                    super::super::insight_mail::total([t.cache_write_5m, t.cache_write_1h])
                });
                let count = super::super::insight_mail::total([input, output, creation]);
                let processed = super::super::insight_mail::total([count, cached]);
                let mut body = json!({"key":key,"at":at,"session":id,"call":call,"computer":computer,"provider":provider,"account":account});
                let mut put = |name: &str, value: Option<&str>| {
                    if let Some(value) = value {
                        body[name] = json!(value);
                    }
                };
                put("title", title);
                put("bot", bot);
                put("botName", bot_name);
                if lineage != id {
                    put("root", Some(lineage));
                }
                if human {
                    body["human"] = json!(true);
                    // A prompt has no model of its own. The header is a fallback
                    // for its first reading, never evidence to move it later.
                    if let Some((provider, account)) = tx.prepare_cached(
                        "SELECT provider,account FROM event WHERE key=? AND computer=? AND human=1"
                    )?.query_row(params![key, computer], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))).optional()? {
                        body["provider"] = json!(provider);
                        if !message["time"]["usageAccount"].is_string() {
                            body["account"] = json!(account);
                        }
                    }
                } else {
                    put("model", model_id);
                    put("agent", message["agent"].as_str());
                    body["skills"] = json!(super::super::insight_skills::portable(&message));
                    if let Some(t) = tokens.as_ref() {
                        body["tokens"] = json!(t);
                    }
                    if partial {
                        body["partial"] = json!(true);
                    }
                }
                if line.own {
                    body["botOwn"] = json!(true);
                }
                if message["time"]["origin"].is_string() {
                    body["attributed"] = json!(true);
                }
                if message["time"]["usageAccount"].is_string() {
                    body["accountObserved"] = json!(true);
                }
                if !human {
                    let created = message["time"]["created"].as_i64().unwrap_or(at);
                    let thread = threads.get(account_provider).map(String::as_str);
                    // (A settled turn's step isn't kept again: it's never read again.)
                    if let Some(thread) = thread
                        && !settled_turn(&tx, created)?
                    {
                        tx.execute(
                            "INSERT INTO native_step VALUES(?,?,?,?,?)
                     ON CONFLICT(key) DO UPDATE SET session=excluded.session,provider=excluded.provider,thread=excluded.thread,created=excluded.created
                     WHERE native_step.session IS NOT excluded.session OR native_step.provider IS NOT excluded.provider
                        OR native_step.thread IS NOT excluded.thread OR native_step.created IS NOT excluded.created",
                            params![key, id, account_provider, thread, created],
                        )?;
                    } else if thread.is_none() {
                        tx.execute("DELETE FROM native_step WHERE key=?", [&key])?;
                    }
                    reconcile_native_step(
                        &tx,
                        &mut seq,
                        now,
                        &pricing,
                        &body,
                        account_provider,
                        thread,
                        created,
                    )?;
                }
                let cost = estimate_body(&body, &pricing, now);
                save_event(
                    &tx, &mut seq, now, body, cost, count, processed, input, cached, creation,
                    output,
                )?;
                Ok(())
            };
            if folder.join("messages-v1.sqlite").is_file() {
                #[cfg(test)]
                self.transcripts_opened
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let mut transcript = match kuvo_store::sqlite::open_agent_index(
                    &folder.join("messages-v1.sqlite"),
                    kuvo_store::sqlite::INSIGHTS_BUSY,
                ) {
                    Ok(reader) => reader,
                    Err(kuvo_store::sqlite::Error::Retiring(_)) => continue,
                    Err(_) if !folder.exists() => continue,
                    Err(error) => return Err(error.into()),
                };
                let read = transcript.transaction()?;
                let indexed:bool=read.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='insight_revision')",[],|r|r.get(0))?;
                if indexed {
                    cursor = Some(read.query_row(
                        "SELECT generation,revision FROM insight_revision WHERE id=1",
                        [],
                        |r| {
                            Ok(TranscriptRevision {
                                generation: r.get(0)?,
                                revision: r.get(1)?,
                            })
                        },
                    )?);
                }
                let from = before
                    .filter(|_| same_owner)
                    .and_then(|b| b.cursor.as_ref())
                    .filter(|old| {
                        cursor.as_ref().is_some_and(|new| {
                            old.generation == new.generation && old.revision <= new.revision
                        })
                    })
                    .map(|r| r.revision);
                if let Some(from) = from {
                    let mut query=read.prepare("SELECT m.insight FROM insight_change c JOIN message m ON m.position=c.position WHERE c.revision>? AND m.insight IS NOT NULL ORDER BY c.revision")?;
                    let mut rows = query.query([from])?;
                    while let Some(row) = rows.next()? {
                        let text: String = row.get(0)?;
                        accept(serde_json::from_str(&text)?)?;
                        decoded += 1;
                    }
                } else {
                    // COMPAT(2027-03-11): The initial catch-up, a legacy v1 writer which hasn't installed
                    // the additive index, or a relevant ownership/header change.
                    // Goes when supported upgrades, restores and rollbacks no longer need the old records.
                    let mut query = read.prepare(
                        "SELECT insight FROM message WHERE insight IS NOT NULL ORDER BY position",
                    )?;
                    let mut rows = query.query([])?;
                    while let Some(row) = rows.next()? {
                        let text: String = row.get(0)?;
                        accept(serde_json::from_str(&text)?)?;
                        decoded += 1;
                    }
                }
                read.commit()?;
            } else {
                for message in
                    kuvo_agents::session_store::legacy_insight(&folder.join("messages.json"))?
                {
                    accept(message)?;
                    decoded += 1;
                }
            }
            if let Some(title) = title
                && before.is_none_or(|b| !same_owner || b.title.as_deref() != Some(title))
            {
                newest::rename(&tx, &mut seq, id, title)?;
            }
            // A streamed fragment can advance the transcript's cursor without
            // adding usage. It's remembered in memory, and written with the next
            // pass that writes anyway, or looks at everything.
            let next = TranscriptCheckpoint {
                stamp,
                header,
                cursor,
                decoded,
                title: title.map(str::to_owned),
                bot_name: line.name.clone(),
            };
            if durable.as_ref().is_none_or(|old| old.header != next.header)
                || tx.total_changes() != transcript_changes
                || seq != transcript_sequence
            {
                set(&tx, &checkpoint, &serde_json::to_value(next)?)?;
            } else if let Some(durable) = durable {
                observations.insert(id.clone(), (durable, next));
            }
        }
        set(&tx, "sequence", &json!(seq))?;
        // The catch-up and every changed checkpoint land atomically with the data.
        // Merely confirming that the index is up to date doesn't need a disk write.
        if tx.total_changes() != changes || get(&tx, "rust-local-scan")?.is_none() {
            set(
                &tx,
                "rust-portable-scan",
                &json!({"scanned":now,"issues":[]}),
            )?;
            set(&tx, "rust-local-scan", &json!(now))?;
        }
        let keep = changed.is_none() || tx.total_changes() != changes;
        if keep {
            let earlier = observed.iter().filter(|(id, _)| !observations.contains_key(*id));
            for (id, (durable, latest)) in earlier.chain(&observations) {
                let checkpoint = checkpoint_key(id);
                if kept_checkpoint(&tx, &checkpoint)?.as_ref() == Some(durable) {
                    set(&tx, &checkpoint, &serde_json::to_value(latest)?)?;
                }
            }
        }
        tx.commit()?;
        // (Only once they're committed: a failed transaction leaves them as they were.)
        if keep {
            observed.clear();
        } else {
            observed.append(&mut observations);
        }
        self.remember_counted(now);
        Ok(lines_changed || seq != started)
    }
    /// Once opened, reads are served straight from SQLite. A query just before the first
    /// catch-up completes may help finish it, but it never schedules a periodic history scan.
    pub(super) fn ensure(&self, db: &mut Connection, now: i64) -> Result<()> {
        use std::sync::atomic::Ordering;
        if !self.caught_up.load(Ordering::Acquire) {
            self.scan(db, now)?;
            self.caught_up.store(true, Ordering::Release);
        }
        Ok(())
    }
}

pub(super) const CHECKPOINTS: &str = "scan/rust-transcript-v1/";

fn checkpoint_key(id: &str) -> String {
    format!("{CHECKPOINTS}{id}")
}

/// The checkpoint kept, if there's one that can be read: without it the conversation is read again.
fn kept_checkpoint(db: &Connection, key: &str) -> Result<Option<TranscriptCheckpoint>> {
    let body: Option<String> = db
        .prepare_cached("SELECT body FROM state WHERE key=?")?
        .query_row([key], |row| row.get(0))
        .optional()?;
    Ok(body.and_then(|body| serde_json::from_str(&body).ok()))
}

/// Ends the stamp of a transcript that's to be looked at once more, whatever happens before.
const UNSETTLED: &str = "+";
/// A writer's rows are in the WAL a moment before SQLite shows them to a reader. One that looks in
/// between sees the file as it stays, without what's in it.
const SETTLES: i64 = 2000;

impl Service {
    /// Whether what a reader finds in the transcript now is all its files hold: its WAL wasn't
    /// written just now, or the same files were already looked at `SETTLES` ago (whatever time the
    /// WAL gives itself, so one more look is always the last). If not, it's looked at again then.
    fn settled(&self, id: &str, stamp: &str, wal: &Path, now: i64) -> bool {
        let written = file_stamp(wal)
            .filter(|(len, _)| *len != 0)
            .and_then(|(_, at)| i64::try_from(at? / 1_000_000).ok());
        if written.is_none_or(|at| at <= now - SETTLES) {
            return true;
        }
        let mut unsettled = self.unsettled.lock().expect("transcripts to look at again");
        let first = unsettled
            .get(id)
            .filter(|(seen, at)| seen == stamp && *at <= now)
            .map(|(_, at)| *at);
        if first.is_none() {
            unsettled.insert(id.to_owned(), (stamp.to_owned(), now));
            self.look_again.notify_one();
        }
        first.is_some_and(|at| at <= now - SETTLES)
    }
    /// How long until a transcript is to be looked at again, if any is.
    pub(super) fn settles_in(&self, now: i64) -> Option<std::time::Duration> {
        let unsettled = self.unsettled.lock().expect("transcripts to look at again");
        let first = unsettled.values().map(|(_, at)| *at).min()?;
        let wait = (first + SETTLES - now).clamp(0, SETTLES);
        Some(std::time::Duration::from_millis(wait as u64))
    }
    /// The transcripts to look at again now, each with when it was first seen as it is.
    pub(super) fn settling(&self, now: i64) -> BTreeMap<String, i64> {
        let unsettled = self.unsettled.lock().expect("transcripts to look at again");
        unsettled
            .iter()
            .filter(|(_, (_, at))| *at <= now - SETTLES || *at > now)
            .map(|(id, (_, at))| (id.clone(), *at))
            .collect()
    }
    /// They've been looked at again: once, whatever came of it. (One written since stays.)
    pub(super) fn looked_again(&self, looked: &BTreeMap<String, i64>) {
        self.unsettled
            .lock()
            .expect("transcripts to look at again")
            .retain(|id, (_, at)| looked.get(id) != Some(at));
    }
}

/// The conversations whose folders are gone, of those looked at: `listed` is every one there is,
/// when all are. (None at all more likely means the folder couldn't be read.)
fn gone(
    db: &Connection,
    root: &Path,
    changed: Option<&BTreeSet<String>>,
    listed: Option<&BTreeSet<String>>,
) -> Result<Vec<String>> {
    if let Some(changed) = changed {
        return Ok(changed
            .iter()
            .filter(|id| id.starts_with("ses_") && matches!(root.join(id).try_exists(), Ok(false)))
            .cloned()
            .collect());
    }
    let Some(listed) = listed.filter(|listed| !listed.is_empty()) else {
        return Ok(Vec::new());
    };
    let mut query = db.prepare("SELECT key FROM state WHERE key>=?1 AND key<?1||'~'")?;
    let kept = query.query_map([CHECKPOINTS], |row| row.get::<_, String>(0))?;
    let mut gone = Vec::new();
    for key in kept {
        if let Some(id) = key?.strip_prefix(CHECKPOINTS)
            && !listed.contains(id)
        {
            gone.push(id.to_owned());
        }
    }
    Ok(gone)
}
