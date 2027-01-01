//! The tools a conversation runs its sessions with (PROTOCOL.md, "Work"), as this box answers them
//! for it: where each session it started stands (list_sessions), one stopped (stop_session), one
//! summarized to free up its context (compact_session). Every box answers them alike: here for one
//! of its own conversations, and for a lead on another computer through its calls (`elsewhere`).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use kuvo_engine::{BotEngine, NoteEdits};
use serde_json::{Map, Value, json};

use super::{
    catchup::work_sessions,
    open_asks,
    lines::{ProjectNames, describe_permission, folder_of},
    question::Question,
    started_by,
    turns::{last_turn_end, past_summaries, reply_in, turn_in, work_outcome},
    works_for,
};
use crate::{bots::here::BotHere, work::Work};


/// What a tool says back, and whether that's a refusal.
#[derive(Clone, Debug, PartialEq)]
pub struct Said {
    pub text: String,
    pub refused: bool,
    pub delivery: Option<&'static str>,
    pub started_session: Option<kuvo_engine::StartedSession>,
    pub answered_session: Option<kuvo_engine::StartedSession>,
    pub wake: crate::wakes::verbs::WakeResult,
    pub send_result: Option<kuvo_engine::SendResult>,
}

pub(super) fn said(text: impl Into<String>) -> Said {
    Said {
        text: text.into(),
        refused: false,
        delivery: None,
        started_session: None,
        answered_session: None,
        wake: Default::default(),
        send_result: None,
    }
}

pub(super) fn refused(text: impl Into<String>) -> Said {
    Said {
        text: text.into(),
        refused: true,
        delivery: None,
        started_session: None,
        answered_session: None,
        wake: Default::default(),
        send_result: None,
    }
}

pub(super) fn title_of(data: &Value) -> &str {
    data["title"]
        .as_str()
        .filter(|title| !title.is_empty())
        .unwrap_or("New Session")
}

/// The conversations above a session, its starter's starter first (`kuvo.line`); one from before
/// lines, its starter.
pub fn line_of(data: &Value) -> Vec<&str> {
    let Some(line) = data["metadata"]["kuvo"]["line"].as_array() else {
        return started_by(data).into_iter().collect();
    };
    let sessions = line.iter().filter_map(Value::as_str).filter(|each| {
        each.strip_prefix("ses_").is_some_and(|rest| {
            (1..=60).contains(&rest.len()) && rest.bytes().all(|byte| byte.is_ascii_alphanumeric())
        })
    });
    let sessions: Vec<&str> = sessions.collect();
    sessions[sessions.len().saturating_sub(20)..].to_vec()
}

/// `all` by their ids.
pub(crate) fn by_id(all: &[Value]) -> HashMap<&str, &Value> {
    // (The first of two with one id, as a search would find it.)
    all.iter().rev().filter_map(|each| Some((each["id"].as_str()?, each))).collect()
}

/// The sessions under `root` (those it started, theirs, and so on), from `all`: up their starters
/// here, and their lines, for one whose line crosses computers.
pub fn under<'a>(root: &str, all: &'a [Value]) -> Vec<&'a Value> {
    let all_by_id = by_id(all);
    let is_under = |each: &Value| {
        let mut at = Some(each);
        for _ in 0..20 {
            let Some(data) = at else {
                return false;
            };
            if line_of(data).contains(&root) {
                return true;
            }
            let Some(above) = started_by(data) else {
                return false;
            };
            at = all_by_id.get(above).copied();
        }
        false
    };
    all.iter().filter(|each| is_under(each)).collect()
}

/// Every session here that's someone's work, the latest first; none where a page can't be read.
pub(crate) async fn all_work(engine: &BotEngine) -> Option<Vec<Value>> {
    work_sessions(engine).await
}

/// As `all_work`, those put away too.
pub(crate) async fn all_work_archived(engine: &BotEngine) -> Option<Vec<Value>> {
    super::catchup::work_sessions_as(engine, true).await
}

/// The sessions at work now.
pub(crate) async fn working_now(engine: &BotEngine) -> HashSet<String> {
    engine.running_ids().await
}

/// What a session (or one of its subagents) asks now, in words, with the ask's id.
async fn asking_now(engine: &BotEngine, session: &str) -> Option<(String, String)> {
    let open = open_asks::current(engine, session).await?;
    let (first, rest) = open.split_first()?;
    let mut words = first.words();
    for item in rest {
        words.push_str("\n");
        words.push_str(&item.named());
    }
    Some((first.short.clone(), words))
}

async fn last_messages(engine: &BotEngine, session: &str, limit: u32) -> Vec<Value> {
    engine.agent_recent(session, limit).await.unwrap_or_default()
}

/// How full a session's context is now, as the app's gauge reads it: what its last step sent and
/// got back; `summarized` where it was summarized since. None where it hasn't said.
pub(super) async fn context_of(engine: &BotEngine, session: &str) -> Option<Value> {
    for message in last_messages(engine, session, 20).await {
        if message["type"] == "compaction" && message["status"] == "completed" {
            return Some(json!({ "summarized": true }));
        }
        let tokens = &message["tokens"];
        if message["type"] != "assistant" || !tokens.is_object() {
            continue;
        }
        let count = |value: &Value| value.as_u64().unwrap_or(0);
        let used = count(&tokens["input"])
            + count(&tokens["cache"]["read"])
            + count(&tokens["cache"]["write"])
            + count(&tokens["output"]);
        return Some(json!({ "used": used }));
    }
    None
}

/// When a conversation was last active (milliseconds), as its data says: when it last changed,
/// else when it began.
fn active_at(data: &Value) -> Value {
    let time = &data["time"];
    let at = time["updated"].as_f64().or_else(|| time["created"].as_f64());
    at.map_or(Value::Null, |at| json!(at))
}

/// What a session said in its latest turn of work, past a summary asked for after it.
fn reply_of_last_turn(page: &[Value]) -> Option<String> {
    let work = past_summaries(page);
    let (from, before) = turn_in(&work);
    reply_in(&work[from..before.unwrap_or(work.len())])
}

/// What the sessions here are doing now, read once for any number of rows (`describe_work`): a list
/// of thousands reads no more than one of a few.
pub(crate) struct Now {
    /// In a turn, or with something they left running.
    pub working: HashSet<String>,
    /// In a turn.
    pub turns: HashSet<String>,
    /// Those that ask something; none where each has to be asked.
    asking: Option<BTreeSet<String>>,
    limits: BTreeMap<String, String>,
    left: BTreeMap<String, Value>,
    command_waits: BTreeMap<String, u64>,
    stopped: Map<String, Value>,
    projects: ProjectNames,
}

impl Work {
    pub(crate) async fn now(&self, engine: &BotEngine) -> Now {
        let (working, turns) = self.at_work_now(engine).await;
        Now {
            working,
            turns,
            asking: engine.asking().await,
            limits: engine.limit_stops().await,
            left: engine.all_left_running().await,
            command_waits: self.background_commands.command_waits(),
            stopped: self.kept().stopped().await,
            projects: self.project_names(),
        }
    }

    /// The bot a conversation is, by its session.
    pub(crate) fn bot_of_conversation(&self, session: &str) -> Option<BotHere> {
        let names = crate::wakes::folder::names(&self.bots).into_iter();
        names
            .filter_map(|id| BotHere::read(&self.bots, &id))
            .find(|bot| bot.session == session)
    }

    /// A change to the work of the bot a session works for, for clients to read it again; and,
    /// done by that bot itself, what it did, for clients to show it looking after its sessions.
    pub(super) fn work_changed(&self, data: &Value, did: Option<(&str, &str)>) {
        let Some(bot) = works_for(data) else {
            return;
        };
        self.records.note_changed(bot);
        if let Some((by, kind)) = did
            && self
                .bot_of_conversation(by)
                .is_some_and(|here| here.id == bot)
            && let Some(id) = data["id"].as_str()
        {
            self.records.note_oversight(bot, id, kind);
        }
    }

    /// A session of someone's work as clients and its lead see it: where it stands `now`, and, with
    /// `replies`, its last reply's first lines. Without, nothing is read but what it asks.
    pub(crate) async fn describe_work(
        &self,
        engine: &BotEngine,
        data: &Value,
        now: &Now,
        replies: bool,
    ) -> Value {
        let id = data["id"].as_str().unwrap_or_default();
        let folder = folder_of(data);
        let may_ask = now.asking.as_ref().is_none_or(|asking| asking.contains(id));
        let asking = if may_ask { asking_now(engine, id).await } else { None };
        let read = replies && !now.working.contains(id);
        let page = if read {
            last_messages(engine, id, 6).await
        } else {
            Vec::new()
        };
        let outcome = if read {
            work_outcome(&page, &data["outcome"])
        } else {
            data["outcome"].clone()
        };
        // Stopped at rest (#428): its last turn, before the stop, isn't how it stands.
        let stopped_at = now.stopped.get(id).and_then(Value::as_f64);
        let ended_at = last_turn_end(&page)
            .and_then(|end| end["time"]["created"].as_f64())
            .or_else(|| data["time"]["idle"].as_f64())
            .unwrap_or(0.0);
        let at_rest = stopped_at.is_some_and(|at| ended_at < at);
        let ended = match outcome.as_str() {
            Some("succeeded") => "finished",
            Some("failed") => "failed",
            Some("interrupted") => "stopped",
            _ if super::truthy(&data["time"]["idle"]) => "finished",
            _ => "idle",
        };
        // As Kuvo knows it, not as its agent says: a stop at a usage limit, and what it left
        // running (listed separately from the turn's outcome).
        let limit = now.limits.get(id);
        let left = now
            .left
            .get(id)
            .and_then(super::background::Running::still);
        let waiting = now.command_waits.contains_key(id)
            || left.as_ref().is_some_and(|left| left.waits_for_command(0));
        let left = left.map(|left| left.words())
            .unwrap_or_default();
        // (At work with only what it left running: its turn is over.)
        let in_turn = now.turns.contains(id) || now.working.contains(id) && left.is_empty() && !waiting;
        let state = if asking.is_some() {
            "asking"
        } else if in_turn {
            "working"
        } else if limit.is_some() {
            "limit"
        } else if at_rest {
            "stopped"
        } else if waiting && ended == "finished" {
            "waiting"
        } else {
            ended
        };
        let before_stop = at_rest && state == "stopped";
        let as_said = if before_stop { ended } else { state };
        let reply = match () {
            () if !replies || state == "working" => None,
            () if matches!(as_said, "stopped" | "failed" | "limit") => reply_of_last_turn(&page),
            () if read => reply_in(&page),
            () => reply_in(&last_messages(engine, id, 6).await),
        };
        let mut row = Map::new();
        row.insert("session".into(), json!(id));
        row.insert("title".into(), json!(title_of(data)));
        row.insert("folder".into(), json!(folder));
        let chats = self.home.join("chats");
        if std::path::Path::new(folder) != chats
            && let Some(project) = now.projects.of(data)
        {
            row.insert("project".into(), json!(project));
        }
        row.insert(
            "startedBy".into(),
            json!(started_by(data).unwrap_or_default()),
        );
        let depth = data["metadata"]["kuvo"]["depth"]
            .as_u64()
            .filter(|depth| *depth > 0);
        row.insert("depth".into(), json!(depth.unwrap_or(1)));
        let model = &data["model"];
        if let (Some(model_id), Some(provider)) =
            (model["id"].as_str(), model["providerID"].as_str())
        {
            let mut shown = json!({ "id": model_id, "providerID": provider });
            if let Some(variant) = model["variant"]
                .as_str()
                .filter(|variant| !variant.is_empty())
            {
                shown["variant"] = json!(variant);
            }
            row.insert("model".into(), shown);
        }
        if let Some(mode) = data["agent"].as_str().filter(|mode| !mode.is_empty()) {
            row.insert("mode".into(), json!(mode));
        }
        row.insert("state".into(), json!(state));
        if let Some((ask, what)) = asking {
            row.insert("asks".into(), json!(what));
            row.insert("askID".into(), json!(ask));
        }
        if let Some(limit) = limit {
            row.insert("limit".into(), json!(limit));
        }
        if !left.is_empty() {
            row.insert("leftRunning".into(), json!(left));
        }
        let started = &data["time"]["created"];
        row.insert(
            "started".into(),
            if started.is_number() {
                started.clone()
            } else {
                json!(0)
            },
        );
        let tokens = &data["tokens"];
        let count = |value: &Value| value.as_u64().unwrap_or(0);
        let total =
            count(&tokens["input"]) + count(&tokens["output"]) + count(&tokens["reasoning"]);
        row.insert("tokens".into(), json!(total));
        if let Some(cost) = data["cost"].as_f64().filter(|cost| *cost > 0.0) {
            row.insert("cost".into(), json!(cost));
        }
        if let Some(reply) = reply {
            row.insert("lastReply".into(), json!(reply));
            if before_stop {
                row.insert("replyBeforeStop".into(), json!(true));
            }
        }
        Value::Object(row)
    }

    /// The rows of `lead`'s sessions here, the latest first, at most `most`, as list_sessions
    /// shows them: with how full each one's context is. Only those `keep` keeps (from their brief
    /// rows) count. None where they can't be read now.
    pub async fn live_rows(
        &self,
        engine: &BotEngine,
        lead: &str,
        most: usize,
        keep: impl Fn(&Value) -> bool,
    ) -> Option<Vec<Value>> {
        let now = self.now(engine).await;
        let brief = self.brief_rows(engine, lead, &now).await?;
        let mut rows = Vec::new();
        for (data, _) in brief.iter().filter(|(_, row)| keep(row)).take(most) {
            rows.push(self.full_row(engine, data, &now).await);
        }
        Some(rows)
    }

    /// Every one of `lead`'s sessions here, the latest first, each with its conversation's data
    /// and its row as list_sessions first weighs it: where it stands and when it was last active
    /// (`active`), without reading its last reply. None where they can't be read now.
    pub(crate) async fn brief_rows(
        &self,
        engine: &BotEngine,
        lead: &str,
        now: &Now,
    ) -> Option<Vec<(Value, Value)>> {
        let all = work_sessions(engine).await?;
        let mut rows = Vec::new();
        for data in under(lead, &all) {
            let mut row = self.describe_work(engine, data, now, false).await;
            row["active"] = active_at(data);
            rows.push((data.clone(), row));
        }
        Some(rows)
    }

    /// A session's whole row, as list_sessions shows it: with its last reply and how full its
    /// context is.
    pub(crate) async fn full_row(&self, engine: &BotEngine, data: &Value, now: &Now) -> Value {
        let mut row = self.describe_work(engine, data, now, true).await;
        row["active"] = active_at(data);
        if let Some(context) = context_of(engine, data["id"].as_str().unwrap_or_default()).await {
            row["context"] = context;
        }
        row
    }

    /// One of `lead`'s sessions by its address, or what to say when it isn't one.
    pub(super) async fn one_of_mine(
        &self,
        engine: &BotEngine,
        lead: &str,
        session: Option<&str>,
        doing: &str,
    ) -> Result<Value, Said> {
        let Some(session) = session.map(str::trim).filter(|session| !session.is_empty()) else {
            return Err(refused(
                "Say which session (session), by its address from list_sessions.",
            ));
        };
        let all = work_sessions(engine).await.unwrap_or_default();
        if let Some(found) = under(lead, &all)
            .into_iter()
            .find(|each| each["id"] == session)
        {
            return Ok(found.clone());
        }
        let title = match all.iter().find(|each| each["id"] == session) {
            Some(any) => Some(title_of(any).to_owned()),
            None => {
                let found = engine.session_data(session).await;
                found
                    .ok()
                    .filter(|found| found.is_object())
                    .map(|found| title_of(&found).to_owned())
            }
        };
        let Some(title) = title else {
            return Err(refused(format!(
                "There's no session {session} here. Use list_sessions to see yours."
            )));
        };
        Err(refused(if doing == "answer" {
            format!("\"{title}\" isn't one of your sessions: only the user answers what it asks.")
        } else {
            format!("\"{title}\" isn't yours to {doing}: ask the user.")
        }))
    }

    /// stop_session: one of `lead`'s sessions stopped (what waits for it held), and put away if it
    /// says so.
    pub async fn stop_session_tool(
        &self,
        engine: &BotEngine,
        lead: &str,
        args: &Map<String, Value>,
    ) -> Said {
        let session = args.get("session").and_then(Value::as_str);
        let data = match self.one_of_mine(engine, lead, session, "stop").await {
            Ok(data) => data,
            Err(said) => return said,
        };
        let (id, title) = (data["id"].as_str().unwrap_or_default(), title_of(&data));
        let given = engine.is_being_given(id).await;
        let untold = match self.stop_work(engine, id, kuvo_engine::StoppedBy::Lead, Vec::new(), None).await {
            Ok((_, said)) => said,
            Err(refusal) => {
                let why = refusal_words(refusal).await;
                return refused(format!("Couldn't stop \"{title}\": {why}"));
            }
        };
        let with_untold = |mut line: String| {
            if given {
                line += " The message it was just given may not have arrived. If read_conversation shows no answer to it, send it again.";
            }
            said(super::lines::said_before(line, untold.as_deref()))
        };
        self.work_changed(&data, Some((lead, "stopped")));
        if args.get("archive") != Some(&Value::Bool(true)) {
            return with_untold(format!("Stopped \"{title}\"."));
        }
        let archived = engine
            .rewrite(id, |_| {
                let top = [("kuvo.archived".to_owned(), Some(json!(true)))].into();
                Some(NoteEdits {
                    top,
                    ..NoteEdits::default()
                })
            })
            .await;
        if archived.is_err() {
            return refused(format!("Couldn't archive \"{title}\"."));
        }
        if let Err(not) = self.list.wakes().hold_archived(id, true) {
            return refused(format!("Couldn't keep the wake-ups paused for \"{title}\": {}", not.words.unwrap_or_default()));
        }
        with_untold(format!("Stopped and archived \"{title}\"."))
    }

    /// stop_command: stops a named background command here or a command in one of `lead`'s sessions,
    /// not the session, and tells the session's agent to carry on.
    pub async fn stop_command_tool(&self, lead: &str, args: &Map<String, Value>) -> Said {
        let engine = self.list.engine().work_engine();
        let session = args.get("session").and_then(Value::as_str).map(str::trim);
        let selector = args.get("command").and_then(Value::as_str).map(str::trim);
        let background = selector.filter(|id| crate::work::background_commands::command_id(id));
        let parent = session.and_then(|id| self.stalls().live_parent(id));
        // The delegated-session list excludes subagents. For a live child only
        // its actual parent can stop a command, regardless of saved metadata.
        let data = if let Some(id) = session
            && (parent.is_some() || (id == lead && background.is_some()))
        {
            if parent.is_some_and(|parent| parent != lead) {
                return refused("Only the session running this subagent can stop its command.");
            }
            match engine.session_data(id).await {
                Ok(data) if data["id"] == id => data,
                _ => return refused(format!("There’s no session {id} here.")),
            }
        } else {
            match self.one_of_mine(&engine, lead, session, "stop its command").await {
                Ok(data) => data,
                Err(said) => return said,
            }
        };
        let id = data["id"].as_str().unwrap_or_default();
        let title = title_of(&data).to_owned();
        if let Some(command) = background {
            return match self.background_commands.stop_one(id, command).await {
                Ok(()) => said(format!("Stopped background command {command}.")),
                Err(why) => refused(why),
            };
        }
        match self.stalls().stop_command(id, &title, selector).await {
            Ok(text) => said(text),
            Err(why) => refused(why),
        }
    }

    /// compact_session: one of `lead`'s sessions summarizes its conversation to free up its
    /// context, as its `/compact` does.
    pub async fn compact_session_tool(
        &self,
        engine: &BotEngine,
        lead: &str,
        args: &Map<String, Value>,
    ) -> Said {
        let session = args.get("session").and_then(Value::as_str);
        let data = match self.one_of_mine(engine, lead, session, "compact").await {
            Ok(data) => data,
            Err(said) => return said,
        };
        let (id, title) = (data["id"].as_str().unwrap_or_default(), title_of(&data));
        let working = working_now(engine).await.contains(id);
        let state = match engine.compact(id).await {
            Ok(state) => Some(state),
            Err(error) => return refused(format!("Couldn't summarize \"{title}\": {}", error.0)),
        };
        self.work_changed(&data, None);
        if state == Some("waiting") {
            return said(format!(
                "\"{title}\" will be summarized when its turn ends."
            ));
        }
        if working && state != Some("compacting") {
            return said(format!("\"{title}\" will be summarized at its next step."));
        }
        said(format!(
            "Summarizing \"{title}\" now. list_sessions shows its context size again after its next step."
        ))
    }

    /// Whether a conversation is here.
    pub(crate) async fn has_session_here(&self, engine: &BotEngine, session: &str) -> bool {
        let found = engine.session_data(session).await;
        found.is_ok_and(|found| found["id"] == session)
    }
}

/// What a session asks, that an answer is for.
pub enum Ask {
    Permission(Value),
    Question(Value),
}

/// The answers kept on a session, at most this many (the latest).
const ANSWERS_KEPT: usize = 40;

impl Work {
    /// What one of `lead`'s sessions asks that `args` answers, before anything's answered: or what
    /// to say where it can't be.
    pub async fn ask_to_answer(
        &self,
        engine: &BotEngine,
        lead: &str,
        args: &Map<String, Value>,
    ) -> Result<(Value, Ask), Said> {
        let session = args.get("session").and_then(Value::as_str);
        let data = self.one_of_mine(engine, lead, session, "answer").await?;
        let title = title_of(&data).to_owned();
        let text = |field: &str| {
            args.get(field)
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or_default()
        };
        let id = data["id"].as_str().unwrap_or_default();
        let Some(mut open) = open_asks::current(engine, id).await else {
            return Err(refused(format!("Couldn't check what \"{title}\" asks now. Try list_sessions again.")));
        };
        let wanted = text("ask");
        let matches = |item: &open_asks::OpenAsk| match args.get("ask") {
            None => open.len() == 1,
            Some(_) => !wanted.is_empty() && (item.ask.id() == wanted || item.short == wanted),
        };
        let mut found = open.iter().enumerate().filter(|(_, item)| matches(item));
        let index = found.next().map(|(index, _)| index);
        let Some(index) = index.filter(|_| found.next().is_none()) else {
            if wanted.is_empty() && open.is_empty() {
                return Err(refused(format!("\"{title}\" isn't asking anything now.")));
            }
            let why = if wanted.is_empty() {
                "Say which ask to answer.".to_owned()
            } else {
                format!("\"{title}\" doesn't ask {wanted} now.")
            };
            let now = if open.is_empty() {
                "Nothing is waiting.".to_owned()
            } else {
                open.iter().map(|item| item.named()).collect::<Vec<_>>().join("\n")
            };
            return Err(refused(format!("{why}\n{now}")));
        };
        // (Given to the user, it's answered by them.)
        if text("reason").is_empty() && text("decision") != "user" {
            return Err(refused(
                "Say why, in a line (reason): the user sees it with your answer.",
            ));
        }
        Ok((data, open.swap_remove(index).ask))
    }

    /// Why nothing it asks may be allowed for the user: it's in Ask First (for now, or as it's set)
    /// as it stands here now, whatever the lead's mode.
    pub fn ask_first_refusal(&self, data: &Value) -> Option<String> {
        let approvals = crate::approval::Approvals::new(&self.home, self.settings.is_mac());
        let id = data["id"].as_str().unwrap_or_default();
        let bot = self.bot_of_conversation(id).is_some() || works_for(data).is_some();
        let mode = approvals.of(data, bot, &approvals.here());
        if mode.effective != crate::approval::Approval::AskFirst {
            return None;
        }
        let title = title_of(data);
        let state = match mode.held {
            Some(held) => format!(
                "\"{title}\" asks first for now ({})",
                held.why.trim_end_matches('.')
            ),
            None => format!("\"{title}\" is in Ask First"),
        };
        Some(format!(
            "You can't allow that: {state}, so the user answers every ask it makes, whatever mode you're in. The user has it now, and answers it on \"{title}\". Tell them in a line why it's needed if it matters, and carry on with the rest. You can still deny it."
        ))
    }

    /// What an allow of `permission` is judged by, as `action` and what: a command's parts as the
    /// engine matches each and what it lists; a file's paths as written, and, outside the
    /// session's folders, as working outside the project, where it's written and where it is.
    pub async fn allow_checks(
        &self,
        engine: &BotEngine,
        data: &Value,
        permission: &Value,
    ) -> Vec<(String, String)> {
        let action = permission["action"].as_str().unwrap_or_default().to_owned();
        let mut asked: Vec<String> = permission["resources"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
        if asked.is_empty() {
            asked.push("*".into());
        }
        let input = call_input(engine, permission).await;
        let mut checks: Vec<(String, String)> = Vec::new();
        if action == "shell" || action == "bash" {
            let command = input.as_ref().and_then(|input| input["command"].as_str());
            for part in command
                .map(super::super::policy::parts_of)
                .unwrap_or_default()
            {
                checks.push((action.clone(), part));
            }
        }
        let files = super::super::policy::FILES.contains(&action.as_str());
        let named: Vec<String> = match &input {
            Some(input) if files => ["filePath", "file_path", "path", "file"]
                .iter()
                .filter_map(|field| input[*field].as_str().map(str::to_owned))
                .collect(),
            _ => Vec::new(),
        };
        // (A path the tool names is judged for its `\\` only, which the engine reads as a `/`: the
        // peers refuse that for a file tool.)
        let marked = named.iter().filter(|each| each.contains('\\'));
        for each in asked.iter().chain(marked) {
            checks.push((action.clone(), each.clone()));
        }
        if files {
            let folder = folder_of(data);
            let mut folders: Vec<std::path::PathBuf> = Vec::new();
            if !folder.is_empty() {
                folders.push(folder.into());
                let projects = kuvo_services::git::read_projects(&self.home).unwrap_or_default();
                let listed = projects
                    .iter()
                    .find(|each| each.get("directory").and_then(Value::as_str) == Some(folder));
                let more = listed
                    .and_then(|each| each.get("folders"))
                    .and_then(Value::as_array);
                folders.extend(
                    more.into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .map(Into::into),
                );
            }
            let from = folders.first().cloned().unwrap_or_else(|| "/".into());
            for each in asked.iter().chain(&named).filter(|each| *each != "*") {
                if !(std::path::Path::new(each).is_absolute() || !folders.is_empty()) {
                    continue;
                }
                let full = super::super::policy::resolved(&from, each);
                let real = super::super::policy::real_of(&full);
                let inside = folders.iter().any(|folder| {
                    super::super::policy::within(&real, &super::super::policy::real_of(folder))
                });
                if !inside {
                    for at in [&full, &real] {
                        checks.push((
                            "external_directory".into(),
                            at.to_string_lossy().into_owned(),
                        ));
                    }
                }
            }
        }
        checks
    }

    /// answer_ask, once it's been checked: what one of `lead`'s sessions asks answered, by `by`
    /// (the bot it is, or its name), and kept on the session with why.
    pub async fn answer_ask_tool(
        &self,
        engine: &BotEngine,
        lead: &str,
        by: Value,
        args: &Map<String, Value>,
    ) -> Said {
        let (data, ask) = match self.ask_to_answer(engine, lead, args).await {
            Ok(found) => found,
            Err(said) => return said,
        };
        let (id, title) = (
            data["id"].as_str().unwrap_or_default(),
            title_of(&data).to_owned(),
        );
        let text = |field: &str| {
            args.get(field)
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or_default()
                .to_owned()
        };
        let reason = text("reason");
        if text("decision") == "user" {
            let (Ask::Permission(asked) | Ask::Question(asked)) = &ask;
            self.hand_on_asked(engine, &data, asked).await;
            return said(format!("The user has it now: they see what \"{title}\" asks, and answer it there. Carry on with the rest."));
        }
        let at = super::told::now();
        let (kept, answered, in_words) = match ask {
            Ask::Question(question) => {
                let asked = Question::of(&question);
                let given = args.get("answer").filter(|given| match given {
                    Value::String(words) => !words.trim().is_empty(),
                    given => !given.is_null(),
                });
                let Some(given) = given else {
                    return refused(format!(
                        "\"{title}\" asks: {}\n{}.",
                        asked.whole(),
                        asked.how_to_answer()
                    ));
                };
                let fields = match asked.answer(given) {
                    Ok(fields) => fields,
                    Err(why) => return refused(format!("Not answered: {why}")),
                };
                let asker = question["asker"].as_str().unwrap_or(id);
                let form = question["id"].as_str().unwrap_or_default();
                let shown = asked.said(&fields);
                let in_words = asked.answer_words(given, &fields);
                let body = json!({ "answer": fields, "by": by["name"] });
                if let Err(error) = engine.answer(asker, form, body).await {
                    return refused(format!("Couldn't answer it: {}", error.0));
                }
                let kept = json!({ "ask": form, "what": format!("Asks: {}", asked.summary()), "decision": "answer", "reason": format!("{shown} ({reason})"), "by": by, "at": at });
                (kept, format!("Answered \"{title}\"."), in_words)
            }
            Ask::Permission(permission) => {
                let decision = text("decision");
                if decision != "allow" && decision != "deny" {
                    return refused("Say allow, deny or user (decision).");
                }
                let resources: Vec<&str> = permission["resources"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect();
                let shown: Vec<&str> = resources
                    .iter()
                    .copied()
                    .filter(|each| *each != "*")
                    .collect();
                let shown = if shown.is_empty() {
                    permission["action"].as_str().unwrap_or_default().to_owned()
                } else {
                    shown.join(", ")
                };
                let asker = permission["asker"].as_str().unwrap_or(id);
                let ask = permission["id"].as_str().unwrap_or_default();
                let name = by["name"].as_str().unwrap_or_default();
                let body = if decision == "allow" {
                    json!({ "decision": "once" })
                } else {
                    json!({ "decision": "reject", "message": format!("{name}: {reason}") })
                };
                if let Err(error) = engine.answer(asker, ask, body).await {
                    return refused(format!("Couldn't answer it: {}", error.0));
                }
                let mut kept = json!({ "ask": ask, "what": describe_permission(&permission), "decision": decision, "reason": reason, "by": by, "at": at });
                if let Some(call) = permission["source"]["id"].as_str() {
                    kept["call"] = json!(call);
                }
                let answered = if decision == "allow" {
                    format!("Allowed: {shown}.")
                } else {
                    format!("Denied: {shown}. \"{title}\" is told why.")
                };
                (kept, answered, None)
            }
        };
        // Record the settlement here as well as on the feed: the answering
        // lead may be on another computer and miss the reply event.
        if let Some(ask) = kept["ask"].as_str() {
            self.kept().forget_ask(id, ask).await;
        }
        let _ = engine
            .rewrite(id, |now| {
                let before = now["metadata"]["kuvo"]["answers"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                let mut answers: Vec<Value> = before.into_iter().chain([kept]).collect();
                let over = answers.len().saturating_sub(ANSWERS_KEPT);
                answers.drain(..over);
                let kuvo = [("answers".to_owned(), Some(Value::Array(answers)))].into();
                Some(NoteEdits {
                    kuvo,
                    ..NoteEdits::default()
                })
            })
            .await;
        self.work_changed(&data, Some((lead, "answered")));
        let here = self.peers.view().roster.local();
        Said {
            answered_session: Some(kuvo_engine::StartedSession {
                session: id.to_owned(), title,
                computer: kuvo_engine::StartedComputer { id: here.id, name: here.name },
                answer: in_words,
            }),
            ..said(answered)
        }
    }
}

impl Work {
    /// list_projects: the projects here, with where each is, whether it's a git repository, and
    /// who made it; `place`: this computer, by its name.
    pub async fn list_projects_tool(&self, place: &str) -> Said {
        let home = self.settings.account();
        let projects = kuvo_services::git::read_projects(&self.home).unwrap_or_default();
        let projects: Vec<_> = projects
            .iter()
            .filter(|each| each.get("removed") != Some(&Value::Bool(true)))
            .collect();
        let folder = match self.settings.projects_folder() {
            Ok(Some(root)) => format!(" New ones go in {}.", super::super::projects::shown_path(&root.to_string_lossy(), home)),
            Ok(None) => " No projects folder is picked yet: the user picks one the first time you make a project.".into(),
            Err(_) => " Where new ones go can’t be read there now.".into(),
        };
        if projects.is_empty() {
            return said(format!("There are no projects on {place} yet.{folder}"));
        }
        let mut lines = Vec::new();
        for (index, each) in projects.into_iter().enumerate() {
            let directory = each
                .get("directory")
                .and_then(Value::as_str)
                .unwrap_or_default();
            // Keep the existing limit on git processes without dropping later projects.
            let git = if index < 60 {
                let inside = super::super::projects::git(
                    std::path::Path::new(directory),
                    &["rev-parse", "--is-inside-work-tree"],
                    &[],
                )
                .await;
                if inside.as_deref() == Some("true") { " (git)" } else { " (not git)" }
            } else {
                ""
            };
            let name = kuvo_store::projects::project_name(each.get("name").and_then(Value::as_str), directory)
                .unwrap_or(directory);
            let made = each
                .get("madeBy")
                .and_then(|by| by["name"].as_str())
                .map(|by| format!(", made by {by}"))
                .unwrap_or_default();
            lines.push(format!(
                "- {name}: {}{git}{made}",
                super::super::projects::shown_path(directory, home)
            ));
        }
        said(format!(
            "Projects on {place}:\n{}\n{}",
            lines.join("\n"),
            folder.trim()
        ))
    }

    /// list_models: the models a session can be started on here, by the one rule every client's
    /// picker offers by; those that can't answer now apart, at its end. `place`: this computer.
    pub async fn list_models_tool(&self, place: &str) -> Said {
        use super::super::unanswering::{ModelRef, hold_of, hold_words};
        let offered = self.list.engine().offered_models().await;
        let shown = |model: &&Value| model["retiring"] != true && model["hidden"] != true;
        let models: Vec<&Value> = offered.models.iter().filter(shown).collect();
        let mut notes = Vec::new();
        if offered.engine == Some(false) {
            notes.push(format!("The engine on {place} can't say which of its models run yet: try list_models again in a moment."));
        }
        if offered.agents == Some(false) {
            notes.push(format!("The coding agents on {place} can't say which of their models run yet: try list_models again in a moment."));
        }
        if models.is_empty() {
            return said(if notes.is_empty() {
                format!(
                    "There's no model with an account on {place}. Ask the user to sign in to one in Settings › Accounts."
                )
            } else {
                notes.join("\n")
            });
        }
        let text =
            |model: &Value, field: &str| model[field].as_str().unwrap_or_default().to_owned();
        let strings = |model: &Value, field: &str| -> Vec<String> {
            model[field]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        };
        let held = self.unanswering.now();
        let held_by = |model: &Value, holds: &[_]| {
            let mut reference = ModelRef::new(&text(model, "providerID"), &text(model, "id"));
            reference.free = Some(model["free"] == true);
            hold_of(&reference, &strings(model, "aliases"), holds).is_some()
        };
        let hold = |model: &Value| held_by(model, &held).then_some(());
        let line = |model: &Value| {
            let efforts = strings(model, "efforts");
            let efforts = if efforts.is_empty() {
                String::new()
            } else {
                format!(", efforts: {}", efforts.join(", "))
            };
            format!(
                "- {}/{} ({}){efforts}",
                text(model, "providerID"),
                text(model, "id"),
                text(model, "name")
            )
        };
        let answering: Vec<String> = models
            .iter()
            .filter(|model| hold(model).is_none())
            .map(|model| line(model))
            .collect();
        let mut holds: Vec<String> = Vec::new();
        for each in &held {
            if models
                .iter()
                .any(|model| held_by(model, std::slice::from_ref(each)))
            {
                holds.push(format!("- {}", hold_words(each, &self.home)));
            }
        }
        let list = if answering.is_empty() {
            "No model here can answer now: tell the user why, from below.".to_owned()
        } else {
            format!(
                "Models you can start a session on, as provider/model (give it to start_session as model, and an effort as effort):\n{}",
                answering.join("\n")
            )
        };
        let whole = if holds.is_empty() {
            list
        } else {
            format!(
                "{list}\n\nLeft out, as a session on them just failed:\n{}",
                holds.join("\n")
            )
        };
        said(if notes.is_empty() {
            whole
        } else {
            format!("{whole}\n\n{}", notes.join("\n"))
        })
    }

    /// Every session under `lead` here that's working or waiting on an answer, a usage limit or a
    /// timer of its own, made before `before`, stopped (a bot's Stop All, from the computer it lives on): how
    /// many.
    pub async fn stop_line_work(&self, engine: &BotEngine, lead: &str, before: f64) -> usize {
        let all = work_sessions(engine).await.unwrap_or_default();
        let made = |data: &Value| data["time"]["created"].as_f64().unwrap_or(0.0);
        let work: Vec<&Value> = under(lead, &all)
            .into_iter()
            .filter(|data| made(data) <= before)
            .collect();
        if work.is_empty() {
            return 0;
        }
        let (working, turns) = self.at_work_now(engine).await;
        let mut stopped = 0;
        for data in work {
            let id = data["id"].as_str().unwrap_or_default();
            let Some(going) = self.going(engine, id, (&working, &turns)).await else {
                continue;
            };
            // (What it said isn't sent back: it would wake the bot that was just stopped.)
            if self.stop_work(engine, id, going.stopped_by(), Vec::new(), None).await.is_ok() {
                stopped += 1;
            }
        }
        stopped
    }
}

/// The tool call a permission asks for, whole (its input): never only what the ask lists (it
/// leaves out a command's `cd`), so what's judged is what would run.
async fn call_input(engine: &BotEngine, permission: &Value) -> Option<Value> {
    let call = permission["source"]["id"].as_str()?;
    let message = permission["source"]["messageID"].as_str();
    let asker = permission["asker"].as_str()?;
    for each in last_messages(engine, asker, 30).await {
        if message.is_some_and(|message| each["id"] != message) {
            continue;
        }
        let parts = each["content"].as_array().into_iter().flatten();
        if let Some(part) = parts
            .into_iter()
            .find(|part| part["type"] == "tool" && part["id"] == call)
        {
            let input = &part["state"]["input"];
            return Some(if input.is_object() {
                input.clone()
            } else {
                json!({})
            });
        }
    }
    None
}

/// What a refusal says, in words.
pub async fn refusal_words(refusal: kuvo_server::Refusal) -> String {
    use http_body_util::BodyExt;
    let body = refusal
        .reply()
        .body
        .collect()
        .await
        .map(|body| body.to_bytes());
    let said: Value = body
        .ok()
        .and_then(|body| serde_json::from_slice(&body).ok())
        .unwrap_or_default();
    said["message"]
        .as_str()
        .unwrap_or("it couldn't be done now")
        .to_owned()
}
