//! Background import run: starting an import answers at once, brings bots over one by one,
//! persists progress to `run/bot-import/run.json` (with no secrets or bot content), survives
//! closing the page/app and box restarts without doubling or half-making bots, supports per-bot
//! Try Again, and notifies the bell once if the run finishes while no client is watching it.
use super::{
    BotPlan, Choice, Decision, Plan, Stage, atomic, bring_chats, find, identity, make, mark_have,
    reminders, typed, update, words,
};
use crate::bots::{Bots, here::BotHere};
use http::StatusCode;
use kuvo_protocol::routes::{
    get_kuvo_bot_import_run as get_run, get_kuvo_bot_import_run_events as run_events,
    post_kuvo_bot_import_run_done as run_done, post_kuvo_bot_import_run_retry as run_retry,
};
use kuvo_server::{Access, JsonLine, Refusal, Registry, RouteReply};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};
use tokio::sync::{Mutex, watch};

const RUN_FILE: &str = "run.json";

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) enum RunState {
    Running,
    Done,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) enum BotState {
    Waiting,
    Working,
    Imported,
    Updated,
    Failed,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BotRecord {
    key: String,
    bot_key: String,
    source: super::read::Source,
    source_name: String,
    source_path: PathBuf,
    identity: String,
    name: String,
    look: Value,
    decision: Decision,
    #[serde(default)]
    existing_bot: Option<String>,
    state: BotState,
    #[serde(default)]
    bot_id: Option<String>,
    #[serde(default)]
    session: Option<String>,
    #[serde(default)]
    reason: Option<String>,
    /// Raw Vault key names needed by this bot: only key names, never secret values.
    #[serde(default)]
    needs: Vec<String>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RunRecord {
    id: String,
    state: RunState,
    seen: bool,
    notified: bool,
    #[serde(default)]
    first_run: bool,
    bots: Vec<BotRecord>,
}

#[derive(Default)]
struct Inner {
    record: Option<RunRecord>,
    /// In-memory staged plans for the active run, keyed by wire key.
    plans: BTreeMap<String, BotPlan>,
}

#[derive(Clone)]
pub(super) struct RunManager {
    bots: Bots,
    state: Arc<Mutex<Inner>>,
    changes: watch::Sender<u64>,
    watchers: Arc<AtomicUsize>,
    pending_notice: Arc<AtomicBool>,
}

struct WatchGuard(Arc<AtomicUsize>);
impl Drop for WatchGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

fn run_file(bots: &Bots) -> PathBuf {
    super::receipts(bots).join(RUN_FILE)
}

fn save_record(bots: &Bots, record: Option<&RunRecord>) {
    let file = run_file(bots);
    match record {
        Some(record) => {
            if let Ok(bytes) = serde_json::to_vec(record) {
                let _ = atomic(&file, &bytes);
            }
        }
        None => {
            let _ = fs::remove_file(&file);
        }
    }
}

fn load_record(bots: &Bots) -> Option<RunRecord> {
    let file = run_file(bots);
    if !file.symlink_metadata().ok()?.is_file() {
        return None;
    }
    serde_json::from_slice(&fs::read(file).ok()?).ok()
}

impl RunManager {
    pub(super) fn load(bots: Bots) -> Self {
        let mut record = load_record(&bots);
        if let Some(rec) = record.as_mut()
            && rec.state == RunState::Running
        {
            for bot in &mut rec.bots {
                match bot.state {
                    BotState::Working => {
                        if bot.decision == Decision::Import
                            && let Some(bot_id) = find(&bots, &bot.identity)
                        {
                            bot.state = BotState::Imported;
                            bot.bot_id = Some(bot_id.clone());
                            bot.session =
                                BotHere::read(bots.bots_folder(), &bot_id).map(|h| h.session);
                            bot.reason = None;
                            reminders::keep_needs(&bots, &bot_id, &bot.needs);
                        } else {
                            bot.state = BotState::Failed;
                            bot.reason =
                                Some("Kuvo restarted before this bot finished.".to_owned());
                        }
                    }
                    BotState::Waiting => {
                        bot.state = BotState::Failed;
                        bot.reason = Some("Kuvo restarted before this bot finished.".to_owned());
                    }
                    BotState::Imported | BotState::Updated | BotState::Failed => {}
                }
            }
            rec.state = RunState::Done;
            rec.seen = false;
            save_record(&bots, Some(rec));
        }
        let pending_notice = record.as_ref().is_some_and(|rec| {
            rec.state == RunState::Done && !rec.first_run && !rec.notified && !rec.seen
        });
        Self {
            bots,
            state: Arc::new(Mutex::new(Inner {
                record,
                plans: BTreeMap::new(),
            })),
            changes: watch::channel(0).0,
            watchers: Arc::new(AtomicUsize::new(0)),
            pending_notice: Arc::new(AtomicBool::new(pending_notice)),
        }
    }

    pub(super) fn has_pending_notice(&self) -> bool {
        self.pending_notice.load(Ordering::SeqCst)
    }

    /// Tells the notice a finished import still owes after a restart, once the bell is ready.
    pub(super) async fn resume_notice(&self) {
        if !self.pending_notice.swap(false, Ordering::SeqCst) {
            return;
        }
        let record = {
            let inner = self.state.lock().await;
            inner.record.clone().filter(|r| {
                r.state == RunState::Done && !r.first_run && !r.notified && !r.seen
            })
        };
        if let Some(record) = record
            && self.notice_told(&record).await
        {
            self.mark_notified(&record.id).await;
        }
    }

    fn bump(&self) {
        self.changes.send_modify(|n| *n = n.wrapping_add(1));
    }

    /// Whether a run is currently working.
    pub(super) async fn is_running(&self) -> bool {
        self.state
            .lock()
            .await
            .record
            .as_ref()
            .is_some_and(|r| r.state == RunState::Running)
    }

    /// Starts a background run from the validated preview `stage` and `choices`, returning the
    /// initial run snapshot immediately.
    pub(super) async fn start(
        &self,
        stage: Stage,
        mut choices: BTreeMap<String, Choice>,
        first_run: bool,
    ) -> Result<Value, Refusal> {
        let mut records = Vec::new();
        let mut plans = BTreeMap::new();
        for plan in stage.plans {
            let source = plan.source;
            let source_name = source.name().to_owned();
            let source_path = plan.source_path.clone();
            let plan_identity = plan.identity.clone();
            for bot in plan.bots {
                let Some(c) = choices.remove(&bot.wire) else {
                    continue;
                };
                if c.decision == Decision::Leave {
                    continue;
                }
                let id = identity(source, &plan_identity, &bot.key);
                let raw_needs = words::needs(&bot);
                let rec = BotRecord {
                    key: bot.wire.clone(),
                    bot_key: bot.key.clone(),
                    source,
                    source_name: source_name.clone(),
                    source_path: source_path.clone(),
                    identity: id,
                    name: bot.name.clone(),
                    look: bot.look.clone(),
                    decision: c.decision,
                    existing_bot: bot.existing.clone(),
                    state: BotState::Waiting,
                    bot_id: None,
                    session: None,
                    reason: None,
                    needs: raw_needs,
                };
                plans.insert(bot.wire.clone(), bot);
                records.push(rec);
            }
        }
        if records.is_empty() {
            return Err(super::refusal("Choose at least one bot to bring over."));
        }
        // Mark the first bot working immediately so the initial response already shows activity.
        records[0].state = BotState::Working;
        let run_id = format!("run_{}", super::new_id().trim_start_matches("bot_"));
        let record = RunRecord {
            id: run_id.clone(),
            state: RunState::Running,
            seen: false,
            notified: false,
            first_run,
            bots: records,
        };
        let initial = {
            let mut inner = self.state.lock().await;
            if inner
                .record
                .as_ref()
                .is_some_and(|r| r.state == RunState::Running)
            {
                return Err(Refusal::new(
                    StatusCode::CONFLICT,
                    "An import is already running.",
                ));
            }
            save_record(&self.bots, Some(&record));
            inner.record = Some(record.clone());
            inner.plans = plans;
            record
        };
        self.bump();

        // Run bots one by one in the background, detached from the HTTP request.
        let mgr = self.clone();
        tokio::spawn(async move {
            mgr.run_all(run_id).await;
        });

        Ok(self.snapshot(&initial).await)
    }

    async fn run_all(&self, run_id: String) {
        let count = {
            let inner = self.state.lock().await;
            match &inner.record {
                Some(r) if r.id == run_id => r.bots.len(),
                _ => return,
            }
        };
        for ix in 0..count {
            let (rec, plan) = {
                let mut inner = self.state.lock().await;
                let Some(record) = inner.record.as_mut().filter(|r| r.id == run_id) else {
                    return;
                };
                let Some(bot) = record.bots.get_mut(ix) else {
                    return;
                };
                bot.state = BotState::Working;
                bot.reason = None;
                let rec = bot.clone();
                save_record(&self.bots, Some(record));
                let plan = inner.plans.get(&rec.key).cloned();
                (rec, plan)
            };
            self.bump();

            let outcome = self.execute_one(&rec, plan).await;

            {
                let mut inner = self.state.lock().await;
                let Some(record) = inner.record.as_mut().filter(|r| r.id == run_id) else {
                    return;
                };
                if let Some(bot) = record.bots.get_mut(ix) {
                    apply_outcome(bot, outcome);
                }
                save_record(&self.bots, Some(record));
            }
            self.bump();
        }

        self.finish_run(&run_id).await;
    }

    async fn retry(&self, key: String) -> Result<Value, Refusal> {
        let (run_id, rec) = {
            let mut inner = self.state.lock().await;
            let Some(record) = inner.record.as_mut() else {
                return Err(Refusal::new(
                    StatusCode::NOT_FOUND,
                    "There is no import to try again.",
                ));
            };
            if record.state == RunState::Running {
                return Err(Refusal::new(
                    StatusCode::CONFLICT,
                    "An import is already running.",
                ));
            }
            let Some(bot) = record.bots.iter_mut().find(|b| b.key == key) else {
                return Err(Refusal::new(
                    StatusCode::NOT_FOUND,
                    "That bot wasn’t in this import.",
                ));
            };
            if bot.state != BotState::Failed {
                return Err(super::refusal("That bot didn’t fail."));
            }
            bot.state = BotState::Working;
            bot.reason = None;
            record.state = RunState::Running;
            record.notified = false;
            let run_id = record.id.clone();
            let rec = bot.clone();
            save_record(&self.bots, Some(record));
            (run_id, rec)
        };
        self.bump();

        let snap = {
            let inner = self.state.lock().await;
            inner.record.clone().expect("checked")
        };

        let mgr = self.clone();
        tokio::spawn(async move {
            // Re-read the source on Try Again so fixes on disk or box restarts are picked up.
            let plan = mgr.reread_bot(&rec).await;
            let outcome = match plan {
                Ok(plan) => mgr.execute_one(&rec, Some(plan)).await,
                Err(reason) => Outcome::Failed(reason),
            };
            {
                let mut inner = mgr.state.lock().await;
                if let Some(record) = inner.record.as_mut().filter(|r| r.id == run_id)
                    && let Some(bot) = record.bots.iter_mut().find(|b| b.key == rec.key)
                {
                    apply_outcome(bot, outcome);
                    save_record(&mgr.bots, Some(record));
                }
            }
            mgr.bump();
            mgr.finish_run(&run_id).await;
        });

        Ok(self.snapshot(&snap).await)
    }

    async fn reread_bot(&self, rec: &BotRecord) -> Result<BotPlan, String> {
        let source = rec.source;
        let path = rec.source_path.clone();
        let account = self.bots.inner.account.clone();
        let zone = super::schedules::zone(&self.bots);
        let plan: Plan = tokio::task::spawn_blocking(move || super::read::read(source, &path, &account, &zone))
            .await
            .map_err(|_| "Couldn’t read its files — its folder may have moved or is unreadable.".to_owned())??;
        let mut bot = plan
            .bots
            .into_iter()
            .find(|b| b.key == rec.bot_key)
            .ok_or_else(|| "That bot is no longer in its source folder.".to_owned())?;
        bot.wire = rec.key.clone();
        bot.look = rec.look.clone();
        let id = identity(plan.source, &plan.identity, &bot.key);
        bot.existing = find(&self.bots, &id);
        if let Some(existing) = bot.existing.clone() {
            mark_have(&self.bots, &mut bot, &existing, &id)?;
        }
        Ok(bot)
    }

    async fn execute_one(&self, rec: &BotRecord, plan: Option<BotPlan>) -> Outcome {
        let Some(bot) = plan else {
            return Outcome::Failed("Couldn’t read its files — try again.".into());
        };
        let choice = Choice {
            key: rec.key.clone(),
            decision: rec.decision,
        };
        let result = match (find(&self.bots, &rec.identity), rec.decision) {
            // Already imported (e.g., race/recovery): never double it.
            (Some(existing), Decision::Import) => Ok((BotState::Imported, existing)),
            (None, Decision::Import) => make(&self.bots, &bot, &choice, rec.identity.clone())
                .await
                .map(|id| (BotState::Imported, id)),
            (Some(existing), Decision::Update) => {
                update(&self.bots, &bot, &choice, rec.identity.clone(), &existing)
                    .await
                    .map(|()| (BotState::Updated, existing))
            }
            (None, Decision::Update) => Err("That bot isn’t in Kuvo any more.".into()),
            (_, Decision::Leave) => return Outcome::Failed("Bot was left out.".into()),
        };
        match result {
            Ok((state, bot_id)) => {
                let missed = bring_chats(&self.bots, &bot, &bot_id, rec.source).await;
                reminders::keep(&self.bots, &bot_id, &bot);
                let session = BotHere::read(self.bots.bots_folder(), &bot_id).map(|h| h.session);
                let reason = (missed > 0).then(|| words::chats_missed(missed));
                Outcome::Ok {
                    state,
                    bot_id,
                    session,
                    reason,
                }
            }
            Err(reason) => Outcome::Failed(reason),
        }
    }

    async fn finish_run(&self, run_id: &str) {
        let mut inner = self.state.lock().await;
        let finished = {
            let Some(record) = inner.record.as_mut().filter(|r| r.id == run_id) else {
                return;
            };
            record.state = RunState::Done;
            let watching = self.watchers.load(Ordering::SeqCst) > 0;
            if watching {
                record.seen = true;
            }
            let should_notify = !watching && !record.first_run && !record.notified;
            if should_notify {
                record.seen = false;
            }
            save_record(&self.bots, Some(record));
            (record.clone(), should_notify)
        };
        let (record, should_notify) = finished;
        // Keep the state lock through telling the bell and recording that it kept the notice,
        // so a client seeing Done (or stopping and replacing run.json) never races a stale save.
        if should_notify
            && self.notice_told(&record).await
            && let Some(rec) = inner
                .record
                .as_mut()
                .filter(|r| r.id == run_id && r.state == RunState::Done && !r.notified)
        {
            rec.notified = true;
            save_record(&self.bots, Some(rec));
        }
        drop(inner);
        self.bump();
    }

    /// Tells the bell about a finished run that nobody was watching. True once the bell has kept
    /// it (or already had this run's notice); records notified separately.
    async fn notice_told(&self, record: &RunRecord) -> bool {
        let Some(notices) = self.bots.notices() else {
            return false;
        };
        if notices.read().iter().any(|entry| {
            entry.notice.category == "bot-import"
                && entry.notice.data.get("run").and_then(Value::as_str) == Some(record.id.as_str())
        }) {
            return true;
        }
        let snap = self.snapshot(record).await;
        let title = snap["title"].as_str().unwrap_or("Bots are in Kuvo").to_owned();
        let body = snap["subtitle"].as_str().map(str::to_owned);
        let mut data = Map::new();
        data.insert("open".into(), json!("bot-import"));
        data.insert("run".into(), json!(record.id));
        let notice = crate::notices::Notice {
            title,
            body,
            category: "bot-import".into(),
            data,
            ..Default::default()
        };
        notices.apart(|notices| notices.tell(notice)).await == Some(true)
    }

    async fn mark_notified(&self, run_id: &str) {
        let mut inner = self.state.lock().await;
        if let Some(rec) = inner.record.as_mut().filter(|r| r.id == run_id)
            && rec.state == RunState::Done
            && !rec.notified
        {
            rec.notified = true;
            save_record(&self.bots, Some(rec));
        }
    }

    async fn read(&self, open: bool) -> Option<Value> {
        let record = {
            let mut inner = self.state.lock().await;
            let rec = inner.record.as_mut()?;
            if open && rec.state == RunState::Done {
                if rec.seen {
                    inner.record = None;
                    inner.plans.clear();
                    save_record(&self.bots, None);
                    return None;
                }
                rec.seen = true;
                save_record(&self.bots, Some(rec));
            }
            rec.clone()
        };
        Some(self.snapshot(&record).await)
    }

    async fn done(&self) -> Result<(), Refusal> {
        let mut inner = self.state.lock().await;
        if inner
            .record
            .as_ref()
            .is_some_and(|r| r.state == RunState::Running)
        {
            return Err(Refusal::new(
                StatusCode::CONFLICT,
                "An import is still running.",
            ));
        }
        inner.record = None;
        inner.plans.clear();
        save_record(&self.bots, None);
        drop(inner);
        self.bump();
        Ok(())
    }

    /// Builds the live client-ready JSON for `record`, checking Vault right now.
    async fn snapshot(&self, record: &RunRecord) -> Value {
        let keys: Vec<String> = record
            .bots
            .iter()
            .filter(|b| matches!(b.state, BotState::Imported | BotState::Updated))
            .flat_map(|b| b.needs.iter().cloned())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let added = reminders::live_keys(&self.bots, keys).await;

        // Collect all finished bots that still need each key so Add Key can name every bot (and
        // carry their IDs for Vault bot permissions).
        let mut shared: BTreeMap<String, Vec<Value>> = BTreeMap::new();
        for bot in &record.bots {
            if !matches!(bot.state, BotState::Imported | BotState::Updated) {
                continue;
            }
            for name in &bot.needs {
                if !added.contains(name) {
                    let mut entry = json!({ "name": bot.name, "look": bot.look });
                    if let Some(id) = &bot.bot_id {
                        entry["id"] = json!(id);
                    }
                    shared.entry(name.clone()).or_default().push(entry);
                }
            }
        }
        // (And every other bot here still waiting for the same key, brought over before: the key
        // added clears it on them too, so it's given to them too.)
        if !shared.is_empty() {
            for (name, others) in reminders::still_needing(&self.bots).await {
                let Some(listed) = shared.get_mut(&name) else { continue };
                for other in others {
                    if !listed.iter().any(|bot| bot.get("id").is_some() && bot["id"] == other["id"]) {
                        listed.push(other);
                    }
                }
            }
        }

        let mut bots_json = Vec::with_capacity(record.bots.len());
        let mut groups: Vec<(String, String, Vec<Value>)> = Vec::new();
        let mut ok = 0usize;
        let mut failed_names = Vec::new();
        let mut has_needs = false;

        for bot in &record.bots {
            let finished = matches!(bot.state, BotState::Imported | BotState::Updated);
            if finished {
                ok += 1;
            } else if bot.state == BotState::Failed {
                failed_names.push(bot.name.clone());
            }
            let bot_needs: Vec<Value> = if finished {
                bot.needs
                    .iter()
                    .filter(|name| !added.contains(*name))
                    .map(|name| {
                        let others = shared.get(name).cloned().unwrap_or_default();
                        words::run_need(name, others)
                    })
                    .collect()
            } else {
                Vec::new()
            };
            if !bot_needs.is_empty() {
                has_needs = true;
            }
            let status = match bot.state {
                BotState::Waiting => Some("Waiting"),
                BotState::Working => Some("Working…"),
                BotState::Updated => Some("Updated"),
                BotState::Imported | BotState::Failed => None,
            };
            let source_str = serde_json::to_value(bot.source)
                .ok()
                .and_then(|v| v.as_str().map(str::to_owned))
                .unwrap_or_default();
            let mut v = json!({
                "key": bot.key,
                "name": bot.name,
                "look": bot.look,
                "source": source_str,
                "sourceName": bot.source_name,
                "decision": bot.decision,
                "state": bot.state,
                "needs": bot_needs,
            });
            if let Some(status) = status {
                v["status"] = json!(status);
            }
            if let Some(id) = &bot.bot_id {
                v["botId"] = json!(id);
            }
            if let Some(session) = &bot.session {
                v["session"] = json!(session);
            }
            if let Some(reason) = &bot.reason {
                v["reason"] = json!(reason);
            }
            bots_json.push(v.clone());
            if let Some((_, _, list)) = groups.iter_mut().find(|(s, n, _)| *s == source_str && *n == bot.source_name) {
                list.push(v);
            } else {
                groups.push((source_str, bot.source_name.clone(), vec![v]));
            }
        }

        let all_updates = !record.bots.is_empty()
            && record.bots.iter().all(|b| b.decision == Decision::Update);
        let single_name = (record.bots.len() == 1).then(|| record.bots[0].name.as_str());
        let w = words::run_words(
            record.state == RunState::Running,
            record.bots.len(),
            ok,
            &failed_names,
            has_needs,
            all_updates,
            single_name,
        );

        let groups_json: Vec<Value> = groups
            .into_iter()
            .map(|(source, name, bots)| {
                json!({
                    "source": source,
                    "name": name,
                    "bots": bots,
                })
            })
            .collect();

        let mut out = json!({
            "id": record.id,
            "state": record.state,
            "title": w.title,
            "subtitle": w.subtitle,
            "firstRunSubtitle": w.first_run_subtitle,
            "oneBot": record.bots.len() == 1,
            "groups": groups_json,
            "bots": bots_json,
        });
        if let Some(note) = w.first_run_note {
            out["firstRunNote"] = json!(note);
        }
        out
    }

    pub(super) fn register(&self, routes: &mut Registry) {
        let mgr = self.clone();
        routes.register::<get_run::Spec, _, _>(Access::Desktop, move |call| {
            let mgr = mgr.clone();
            async move {
                let open = call
                    .request
                    .path
                    .split_once('?')
                    .is_some_and(|(_, q)| q.split('&').any(|p| p == "open=1"));
                let run = mgr.read(open).await;
                Ok(RouteReply::json::<200>(typed(json!({ "run": run }))?))
            }
        });

        let mgr = self.clone();
        routes.register::<run_events::Spec, _, _>(Access::Desktop, move |call| {
            let mgr = mgr.clone();
            async move {
                mgr.watchers.fetch_add(1, Ordering::SeqCst);
                let guard = WatchGuard(mgr.watchers.clone());
                let mut changes = mgr.changes.subscribe();
                Ok(RouteReply::ndjson::<200>(async_stream::try_stream! {
                    let _guard = guard;
                    let mut previous: Option<Value> = None;
                    loop {
                        let current = {
                            let rec = mgr.state.lock().await.record.clone();
                            match rec {
                                Some(rec) => Some(mgr.snapshot(&rec).await),
                                None => None,
                            }
                        };
                        let payload = json!({ "run": current });
                        if previous.as_ref() != Some(&payload) {
                            let line = JsonLine::new(serde_json::from_value(payload.clone())?)?;
                            previous = Some(payload);
                            yield line;
                        }
                        tokio::select! {
                            () = call.cancel.cancelled() => break,
                            changed = changes.changed() => if changed.is_err() { break; },
                        }
                    }
                }))
            }
        });

        let mgr = self.clone();
        routes.register::<run_retry::Spec, _, _>(Access::Desktop, move |call| {
            let mgr = mgr.clone();
            async move {
                #[derive(Deserialize)]
                struct Asked {
                    key: String,
                }
                let asked: Asked = serde_json::from_slice(&call.request.body)
                    .map_err(|_| super::refusal("Name the bot to try again."))?;
                let run = mgr.retry(asked.key).await?;
                Ok(RouteReply::json::<200>(typed(json!({ "run": run }))?))
            }
        });

        let mgr = self.clone();
        routes.register::<run_done::Spec, _, _>(Access::Desktop, move |_| {
            let mgr = mgr.clone();
            async move {
                mgr.done().await?;
                Ok(RouteReply::json::<200>(typed(json!({ "ok": true }))?))
            }
        });
    }
}

enum Outcome {
    Ok {
        state: BotState,
        bot_id: String,
        session: Option<String>,
        reason: Option<String>,
    },
    Failed(String),
}

fn apply_outcome(bot: &mut BotRecord, outcome: Outcome) {
    match outcome {
        Outcome::Ok {
            state,
            bot_id,
            session,
            reason,
        } => {
            bot.state = state;
            bot.bot_id = Some(bot_id);
            bot.session = session;
            bot.reason = reason;
        }
        Outcome::Failed(reason) => {
            bot.state = BotState::Failed;
            bot.reason = Some(reason);
        }
    }
}
