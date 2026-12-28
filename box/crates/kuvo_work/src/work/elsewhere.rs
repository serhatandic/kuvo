//! Work this computer does for a lead that lives on another (PROTOCOL.md, "Peers", `call`): its
//! sessions here listed, stopped and summarized for it, as its own computer's tools do there, and
//! the rows of them told to the computer it lives on. The calls themselves (who sent them, once
//! only, kept for a computer that's away) are the peers' (`kuvo_peers::remote_work`); what's here
//! checks each against the sessions here and does it.

use kuvo_os::timer_fires::{self, Timer};
use std::{
    collections::HashSet,
    io,
    sync::{Arc, OnceLock},
    time::Duration,
};

use kuvo_peers::{
    calls::{
        Admission, Answer, Lead, MailedCall, Permission, RemoteWork, Resource, Rule, Tool, WorkFuture,
    },
    directory::ComputerKey,
    outbox::Id,
    remote_work::WorkHandle,
    work_rows::{Row, RowsByLead},
};

use kuvo_store::messages::done::{self, Claim, Made, TOLD};
use serde_json::{Value, json};

use super::{
    Work,
    watch::{
        started_by,
        tools::{Ask, line_of},
    },
};

/// How many of each lead's sessions its computer is told of unasked (and an earlier Kuvo, asking).
const ROWS_EACH: usize = 40;
/// Retry a failed read of a running engine, not a healthy or parked engine.
const RETRY_READ: Duration = Duration::from_secs(5);

fn not_now(why: impl Into<String>) -> io::Error {
    io::Error::other(why.into())
}

/// The sessions here a lead on another computer runs, as the peers reach them. Made as the
/// resident starts, before its work is: it takes no call until that's there.
#[derive(Clone, Default)]
pub struct Elsewhere {
    work: Arc<OnceLock<Work>>,
}

impl Elsewhere {
    pub fn new() -> Self {
        Self::default()
    }

    /// The box's work is there: calls are taken from now on, and the rows of what it does for
    /// leads elsewhere told through `peers`.
    pub fn serve(&self, work: Work, peers: WorkHandle) -> tokio::task::JoinHandle<()> {
        let _ = work.calls.set(peers.clone());
        let _ = self.work.set(work.clone());
        tokio::spawn(work.tell_rows(peers))
    }

    fn work(&self) -> io::Result<&Work> {
        self.work
            .get()
            .ok_or_else(|| not_now("This computer is still starting."))
    }
}

impl RemoteWork for Elsewhere {
    fn inspect<'a>(&'a self, _: ComputerKey, call: &'a MailedCall) -> WorkFuture<'a, Admission> {
        Box::pin(async move {
            let work = match self.work() {
                Ok(work) => work,
                Err(why) => return Ok(Admission::Retry(why.to_string())),
            };
            let tool = call.request.tool;
            if !matches!(
                tool,
                Tool::ListSessions
                    | Tool::StopSession
                    | Tool::CompactSession
                    | Tool::SwitchModel
                    | Tool::ResumeSession
                    | Tool::AnswerAsk
                    | Tool::ListProjects
                    | Tool::ListModels
                    | Tool::StartSession
                    | Tool::StopWork
                    | Tool::Bots
                    | Tool::Computers
                    | Tool::Settings
            ) {
                return Ok(Admission::Reject(
                    "That isn't something another computer can do here.".into(),
                ));
            }
            // Work started here from your other computers only while you let them.
            let approvals = crate::approval::Approvals::new(&work.home, work.settings.is_mac());
            let open = matches!(
                tool,
                Tool::StartSession | Tool::ListModels | Tool::ListProjects | Tool::Bots | Tool::Computers | Tool::Settings
            ) && !super::agent_tools::own_app(call.request.tool, &call.request.args);
            if open && !approvals.other_computers_allowed() {
                let here = work.own_name();
                return Ok(Admission::Reject(format!(
                    "{here} doesn't take work from your other computers. Ask the user to allow it in Settings › {here}."
                )));
            }
            let Some(engine) = work.list.engine().bot_engine() else {
                return Ok(Admission::Retry("The coding agents on this computer aren't ready yet.".into()));
            };
            // Who it's for lives on the computer that called: never one of this computer's own.
            if work.has_session_here(&engine, &call.from).await {
                return Ok(Admission::Reject(
                    "That conversation is on this computer: another can't speak for it.".into(),
                ));
            }
            if let Some(session) = call
                .request
                .session()
                .filter(|_| tool != Tool::ListSessions)
                && !work.has_session_here(&engine, session).await
            {
                return Ok(Admission::Reject(format!(
                    "There's no session {session} on this computer."
                )));
            }
            if tool == Tool::AnswerAsk {
                return Ok(work
                    .admit_answer(&engine, &call.from, &call.request.args, &call.request.lead)
                    .await);
            }
            if tool == Tool::StartSession && !super::starts::start_call(call) {
                return Ok(Admission::Reject("That isn't a call.".into()));
            }
            Ok(Admission::Ready)
        })
    }

    fn apply<'a>(&'a self, sender: ComputerKey, call: &'a MailedCall) -> WorkFuture<'a, Answer> {
        Box::pin(async move {
            let work = self.work()?;
            if call.request.tool == Tool::StartSession {
                return work.take_start(sender, call).await;
            }
            let engine = work.list.engine().bot_engine();
            let engine = engine.ok_or_else(|| not_now("The coding agents on this computer aren't ready yet."))?;
            let (lead, args) = (call.from.as_str(), &call.request.args);
            let said = match call.request.tool {
                // (A page of them, for a list its computer lays out across every computer.)
                Tool::ListSessions if args.contains_key("page") => {
                    let page = work.page_for_lead(&engine, lead, args).await;
                    let page = page.ok_or_else(|| not_now("Its sessions can't be read now."))?;
                    let text = match page {
                        Ok(text) => text,
                        Err(why) => return Ok(Answer::refused(why)),
                    };
                    return Ok(Answer {
                        text,
                        refused: false,
                        started_session: None,
                        answered_session: None,
                    });
                }
                // (From an earlier Kuvo, which takes only the latest.)
                Tool::ListSessions => {
                    // (Searched before they're cut to the latest: an old one is found here too.)
                    let search = args.get("search").and_then(Value::as_str).unwrap_or_default();
                    let finds = |row: &Value| super::agent_tools::search_finds(search, row);
                    let rows = work.live_rows(&engine, lead, ROWS_EACH, finds).await;
                    let rows = rows.ok_or_else(|| not_now("Its sessions can't be read now."))?;
                    return Ok(Answer::rows(rows));
                }
                Tool::StopSession => work.stop_session_tool(&engine, lead, args).await,
                // Only an authenticated call from the asking computer can
                // vouch for a request. It isn't a verb of the agent tools.
                Tool::Bots if args.get("do").and_then(Value::as_str) == Some("requested") => {
                    match work.requested_bot(sender, lead, args).await {
                        Ok(done) => super::agent_tools::said(done.to_string()),
                        Err(why) => super::agent_tools::refused(why),
                    }
                }
                Tool::Bots => match work.list.for_agent(args).await {
                    Ok(done) => super::agent_tools::said(done.to_string()),
                    Err((_, why)) => super::agent_tools::refused(why),
                },
                // (The person said yes to a move on its own computer's card, or is about to be asked.)
                Tool::Computers => match work.move_from_here(args, None).await {
                    Ok(done) => super::agent_tools::said(done.to_string()),
                    Err(refusal) => super::agent_tools::refused(super::agent_tools::words_of(refusal).await),
                },
                // (What asks the person there has their yes on a card on its own computer.)
                Tool::Settings => match work.agent_settings.get() {
                    Some(settings) => match settings.answer(args).await {
                        Ok(done) => super::agent_tools::said(done.to_string()),
                        Err(why) => super::agent_tools::refused(why),
                    },
                    None => return Err(not_now("Kuvo is still starting there.")),
                },
                Tool::ListProjects => work.list_projects_tool(&work.own_name()).await,
                Tool::ListModels => work.list_models_tool(&work.own_name()).await,
                Tool::StopWork => {
                    // (On this computer's clock: the call was sealed as it went, on the other's.)
                    let before = args.get("before").and_then(Value::as_f64);
                    let skew = kuvo_store::now_ms() - call.at;
                    let before = before.unwrap_or(call.made as f64) + skew as f64;
                    work.stop_line_work(&engine, lead, before).await;
                    // (Nothing's said back: it would wake the bot.)
                    return Ok(Answer {
                        text: String::new(),
                        refused: false,
                        started_session: None,
                        answered_session: None,
                    });
                }
                Tool::CompactSession => work.compact_session_tool(&engine, lead, args).await,
                Tool::SwitchModel => work.switch_model_tool(&engine, lead, &call.request.lead.name, &work.own_name(), args).await,
                Tool::ResumeSession => work.resume_session_tool(&engine, lead, args).await,
                Tool::AnswerAsk => {
                    let as_lead = &call.request.lead;
                    let by = match &as_lead.bot {
                        Some(bot) => json!({ "bot": bot.bot, "name": bot.name }),
                        None => json!({ "name": as_lead.name }),
                    };
                    work.answer_ask_tool(&engine, lead, by, args).await
                }
                _ => {
                    return Err(not_now(
                        "That isn't something another computer can do here.",
                    ));
                }
            };
            Ok(Answer {
                text: said.text,
                refused: said.refused,
                started_session: said.started_session,
                answered_session: said.answered_session,
            })
        })
    }

    fn deliver<'a>(
        &'a self,
        id: &'a Id,
        session: &'a str,
        answer: &'a Answer,
    ) -> WorkFuture<'a, ()> {
        Box::pin(async move {
            let work = self
                .work
                .get()
                .ok_or_else(|| not_now("The box's work isn't ready."))?;
            // (Told again after a restart, it's the same message, which the conversation takes once.)
            let (id, new) = (id.as_str().to_owned(), work.message_id()?);
            let message = work.messages.change(move |db| {
                if let Claim::Known(done::Row { progress: Some(Value::String(message)), .. }) = done::claim(db, TOLD, &id, None, Made::Lately)? {
                    return Ok(message);
                }
                done::progress(db, TOLD, &id, &json!(new))?;
                Ok(new)
            }).await?;
            work.tell_lead(message, session, &answer.text).await
        })
    }
}

impl Work {
    /// A new message's ID.
    pub(super) fn message_id(&self) -> io::Result<String> {
        let engine = self.list.engine().agents_wake_engine()
            .ok_or_else(|| not_now("The coding agents aren't running on this computer."))?;
        engine.message_id().map_err(|error| not_now(error.to_string()))
    }

    /// `text` for the conversation `session` here, as the box's own word from your other
    /// computers: the answer to a call of its that came after its tool stopped waiting.
    pub(super) async fn tell_lead(&self, message: String, session: &str, text: &str) -> io::Result<()> {
        let engine = self
            .list
            .engine()
            .agents_wake_engine()
            .ok_or_else(|| not_now("The coding agents aren't running on this computer."))?;
        if !matches!(engine.session(session).await, Ok(Some(_))) {
            // (One that moved to another computer since hears it there: 5.1e-2, with the letters.)
            return Err(not_now("That conversation isn't here."));
        }
        let message = kuvo_engine::BoxMessage {
            id: message,
            text: text.to_owned(),
            // (Marked as the box's, as a letter with such an answer is: it's never the user's word.)
            metadata: Some(json!({ "kuvo": {
                "note": { "from": "Your other computers", "line": text.chars().take(300).collect::<String>() },
                "answersYou": self.answers(session, &text.lines().map(str::to_owned).collect::<Vec<_>>()).await,
            } })),
            from: "Your other computers",
            words: text,
            steer: false,
            files: vec![],
        };
        engine
            .tell(session, message)
            .await
            .map(drop)
            .map_err(|error| not_now(error.to_string()))
    }

    /// This computer, by its name, as the other computers know it.
    pub fn own_name(&self) -> String {
        let name = self.peers.view().roster.name.clone();
        let name = kuvo_peers::calls::plain(&name, 100);
        match name.as_str() {
            "" if self.settings.is_mac() => "the Mac".into(),
            "" => "a machine".into(),
            _ => name,
        }
    }

    /// What an answer from a lead elsewhere may give: refused here as its own tool would refuse
    /// it, or, for an allow, what the peers judge it by (the lead's own rules where it lives and
    /// this computer's, each on its own).
    pub(super) async fn admit_answer(
        &self,
        engine: &kuvo_engine::BotEngine,
        lead: &str,
        args: &serde_json::Map<String, Value>,
        rules: &Lead,
    ) -> Admission {
        let refused = |text: String| Admission::Refused(Answer::refused(text));
        let (data, ask) = match self.ask_to_answer(engine, lead, args).await {
            Err(said) => return refused(said.text),
            Ok(found) => found,
        };
        let id = ask.id().to_owned();
        let ready = || Admission::Ask { id: id.clone(), permission: None };
        // Giving it to the user or answering a question allows nothing.
        let Ask::Permission(permission) = ask else { return ready() };
        match args.get("decision").and_then(Value::as_str) {
            Some("deny" | "user") => return ready(),
            Some("allow") => {}
            _ => return refused("Say allow, deny or user (decision).".into()),
        }
        if let Some(why) = self.ask_first_refusal(&data) {
            // (Only the person may allow it: it's theirs.)
            self.hand_on_asked(engine, &data, &permission).await;
            return refused(why);
        }
        let checks = self.allow_checks(engine, &data, &permission).await;
        let approvals = crate::approval::Approvals::new(&self.home, self.settings.is_mac());
        let local_rules = approvals.permissions_here().unwrap_or_else(|| {
            let kept: Vec<_> = data["permissions"].as_array().into_iter().flatten().filter_map(kuvo_store::session_rules::Rule::of).collect();
            kuvo_store::session_rules::held_back(&kept)
        });
        let title = data["title"].as_str().filter(|title| !title.is_empty());
        let check = Permission {
            title: title.unwrap_or("New Session").to_owned(),
            ask_first: false,
            checks: checks
                .into_iter()
                .map(|(action, value)| Resource { action, value })
                .collect(),
            local_rules: local_rules
                .into_iter()
                .map(|rule| Rule {
                    action: rule.action,
                    resource: rule.resource,
                    effect: rule.effect,
                })
                .collect(),
        };
        // A refusal on either computer's rules puts this permission in the user's
        // hands. The peer also checks how long an allow spent on its way here.
        let now = kuvo_store::now_ms();
        if let Some(answer) = check.refusal(rules, now, now) {
            self.hand_on_asked(engine, &data, &permission).await;
            return Admission::Refused(answer);
        }
        Admission::Ask { id, permission: Some(check) }
    }

    /// The rows of the sessions here whose lead lives elsewhere, by lead: each session's leads are
    /// the first conversation above it, up its starters, that isn't here, and those in its line
    /// that aren't. Which computer each lives on is the peers' to say. None where the engine
    /// can't say now.
    async fn rows_elsewhere(&self) -> Option<RowsByLead> {
        let engine = self.list.engine().bot_engine()?;
        let all = super::watch::tools::all_work(&engine).await?;
        let here: HashSet<&str> = all.iter().filter_map(|each| each["id"].as_str()).collect();
        let all_by_id = super::watch::tools::by_id(&all);
        let mut now = self.now(&engine).await;
        // (Only a turn is work here: what one left running is told beside it.)
        now.working.clone_from(&now.turns);
        let mut leads = RowsByLead::new();
        for each in &all {
            let mut above: Vec<&str> = Vec::new();
            let mut at = Some(each);
            for _ in 0..20 {
                let Some(data) = at else { break };
                for session in line_of(data) {
                    if !here.contains(session) && !above.contains(&session) {
                        above.push(session);
                    }
                }
                let Some(starter) = started_by(data) else {
                    break;
                };
                if !here.contains(starter) && !above.contains(&starter) {
                    above.push(starter);
                }
                at = all_by_id.get(starter).copied();
            }
            let mut row: Option<Row> = None;
            for lead in above {
                let rows = leads.entry(lead.to_owned()).or_default();
                if rows.len() >= ROWS_EACH {
                    continue;
                }
                if row.is_none() {
                    let described = self.describe_work(&engine, each, &now, false).await;
                    row = serde_json::from_value(described).ok();
                }
                rows.extend(row.clone());
            }
        }
        leads.retain(|_, rows| !rows.is_empty());
        Some(leads)
    }

    /// The rows of leads elsewhere, told as the work/session facts change. No computer to
    /// tell means there is no engine read at all; when one joins it receives the current rows.
    async fn tell_rows(self, peers: WorkHandle) {
        let mut files = kuvo_os::watch::FileSet::new(kuvo_os::watch::WatchHub::default());
        let run = self.home.join("run");
        files.set_files(vec![run.join("work/changes.json"), run.join("moves/moved.json"), run.join("work/homes.json")]);
        let mut reader = self.peers.clone();
        let mut has_peers = !reader.view().roster.members.is_empty();
        let mut sessions = self.sessions.clone();
        let mut engine = self.list.engine().states();
        let mut events = self.list.engine().agent_events();
        let mut latest = None;
        let mut retry = None;
        let mut changed = true;
        loop {
            if changed {
                retry = None;
                if has_peers {
                    // If the engine can't say now, retain the last successful rows. A parked
                    // engine sends a state event when it returns; a failed active read retries.
                    if let Some(rows) = self.rows_elsewhere().await {
                        if latest.as_ref() != Some(&rows) {
                            if peers.publish(rows.clone()).await.is_err() { return; }
                            latest = Some(rows);
                        }
                    } else if matches!(*engine.borrow(), kuvo_engine::State::Running { .. }) {
                        retry = Some(tokio::time::Instant::now() + RETRY_READ);
                    }
                }
            }
            changed = tokio::select! {
                _ = files.changed() => true,
                changed = reader.changed() => {
                    if changed.is_err() { return; }
                    let current = !reader.view().roster.members.is_empty();
                    let changed = current != has_peers;
                    has_peers = current;
                    changed
                }
                changed = sessions.changed() => if !changed { return } else { true },
                changed = engine.changed() => if changed.is_err() { return } else { true },
                event = async { match &mut events {
                    Some(events) => events.recv().await,
                    None => std::future::pending().await,
                } } => match event {
                    Ok(event) => super::watch::EVENTS.contains(&event.kind)
                        || matches!(event.kind, "session.created" | "session.updated" | "session.deleted"),
                    Err(kuvo_engine::NotHeard::Missed) => true,
                    Err(kuvo_engine::NotHeard::Closed) => { events = None; false }
                },
                _ = async { match retry {
                    Some(at) => timer_fires::sleep_until(Timer::RemoteWorkRows, at).await,
                    None => std::future::pending().await,
                } } => true,
            };
        }
    }
}
