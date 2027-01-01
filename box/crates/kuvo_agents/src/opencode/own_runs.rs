//! Turns OpenCode begins by itself: a command it left running ends after the turn that started it
//! did, and OpenCode goes on with the conversation, with nothing sent to it. Such a run is found
//! in the server's events, also once the conversation's thread was let go, and offered to the
//! resident as any agent's own turn is. What it said until it's taken is kept for that turn.
//!
//! Only a run whose first step follows the report of an ended command is one. A command still
//! running has none, a run a prompt began is that prompt's, and a report counts once.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard},
};

use reqwest::Method;
use serde_json::{Value, json};
use tokio::sync::{
    broadcast::{self, error::RecvError},
    mpsc, oneshot,
};

use super::{
    rewind::{LEGACY_SESSION, SESSION},
    server::{Event, Kind, Server, encode},
    thread::Control,
};
use crate::{
    accounts::{AgentKind, Provider},
    session::OwnTurns,
    session_store::SessionStore,
};

/// What a run says before its turn takes it, at most (what's past it is read as a feed gap).
const BUFFER: usize = 1024;
/// The reports remembered as heard, so one told again begins nothing.
const REPORTS: usize = 512;

/// A run OpenCode began by itself, for the turn that follows it.
pub(super) struct OwnRun {
    service: bool,
    /// The report that began it, as OpenCode's transcript has it.
    pub report: String,
    /// The server's events, from the run's beginning on.
    pub events: broadcast::Receiver<Arc<Event>>,
}

/// What a native session is doing, as its events say.
#[derive(Default)]
enum Run {
    Idle,
    /// Begun, its first step still to come.
    Opening {
        report: Option<String>,
        heard: Vec<Arc<Event>>,
    },
    /// One it began by itself, by its report.
    Own(String),
    /// A prompt's, or one whose beginning wasn't heard.
    #[default]
    Other,
}

#[derive(Default)]
struct Native {
    run: Run,
    /// Reports of ended commands it has yet to take.
    reports: HashSet<String>,
    /// Kuvo's messages it has yet to take.
    prompts: HashSet<String>,
    /// Its own runs no turn took yet, in order.
    waiting: VecDeque<OwnRun>,
    /// The turn that hears it, while there is one.
    listener: Option<mpsc::UnboundedSender<Control>>,
}

struct Following {
    native: String,
    report: String,
    events: broadcast::Sender<Arc<Event>>,
}

/// What was heard of every native session, in the order the server said it.
#[derive(Default)]
struct Heard {
    sessions: HashMap<String, Native>,
    following: Vec<Following>,
    reported: VecDeque<String>,
    /// Each shell report's command shell ID, until a turn here hears it taken.
    report_shells: HashMap<String, String>,
    /// Ended commands whose report a turn here heard taken: the run it began, or the one it was
    /// taken in.
    told_shells: VecDeque<String>,
    /// Same bound as the shell reports. A native continuation may be
    /// offered before the concurrent shell watcher sees the exit.
    services: VecDeque<String>,
}

/// `report` was taken in a run a turn here hears: its command needs nothing more.
fn told(report_shells: &mut HashMap<String, String>, told_shells: &mut VecDeque<String>, report: &str) {
    if let Some(shell) = report_shells.remove(report) {
        told_shells.push_back(shell);
        if told_shells.len() > REPORTS {
            told_shells.pop_front();
        }
    }
}

impl Native {
    /// Whether a turn here hears what it does now, or will: a run whose beginning nobody heard
    /// belongs to no turn, unless one listens meanwhile.
    fn is_heard(&self) -> bool {
        !matches!(self.run, Run::Other)
            || self.listener.as_ref().is_some_and(|listener| !listener.is_closed())
    }
}

impl Heard {
    /// The next event: the session whose own run is to be offered now, if it began one.
    fn on(&mut self, event: &Arc<Event>) -> Option<String> {
        self.following
            .retain(|each| each.events.send(event.clone()).is_ok());
        match event.kind {
            Kind::Exited => {
                self.following.clear();
                for session in self.sessions.values_mut() {
                    session.run = Run::Idle;
                    session.reports.clear();
                    session.prompts.clear();
                }
                self.report_shells.clear();
                return None;
            }
            // (What began meanwhile wasn't heard: each is known again from its next beginning.)
            Kind::Reconnected => {
                for session in self.sessions.values_mut() {
                    session.run = Run::Other;
                }
                return None;
            }
            _ => {}
        }
        let native = event.data["sessionID"].as_str()?;
        if !self.sessions.contains_key(native) {
            if !matches!(
                event.kind,
                Kind::InboxEnqueued
                    | Kind::InboxDelivered
                    | Kind::ExecutionStarted
                    | Kind::Succeeded
                    | Kind::Failed
                    | Kind::Interrupted
            ) {
                return None;
            }
            self.sessions.insert(native.to_owned(), Native::default());
        }
        let session = self.sessions.get_mut(native)?;
        let id = event.data["inboxID"].as_str();
        match event.kind {
            Kind::InboxEnqueued => {
                let item = &event.data["item"];
                if item["type"] == "synthetic"
                    && item["payload"]["metadata"]["source"] == "shell"
                    && let Some(id) = id
                    && !self.reported.iter().any(|each| each == id)
                {
                    if let Some(shell) = item["payload"]["metadata"]["shellID"].as_str() {
                        self.report_shells.insert(id.to_owned(), shell.to_owned());
                    }
                    session.reports.insert(id.to_owned());
                }
            }
            Kind::ExecutionStarted => match &mut session.run {
                // (Its report can be taken just before the run is said to begin.)
                Run::Opening { heard, .. } => heard.push(event.clone()),
                Run::Own(_) => {}
                Run::Idle | Run::Other => {
                    session.run = Run::Opening {
                        report: None,
                        heard: vec![event.clone()],
                    };
                }
            },
            Kind::InboxDelivered => {
                let id = id?;
                if session.prompts.remove(id) {
                    // From here on the run is that message's: its own turn hears it, and a report
                    // taken just before it.
                    if let Run::Opening { report: Some(report), .. } = &session.run {
                        told(&mut self.report_shells, &mut self.told_shells, report);
                    }
                    session.run = Run::Other;
                    let over = Arc::new(Event {
                        kind: Kind::Succeeded,
                        name: "session.execution.succeeded".into(),
                        data: json!({"sessionID": native}),
                    });
                    self.following.retain(|each| {
                        let theirs = each.native == native;
                        if theirs {
                            let _ = each.events.send(over.clone());
                        }
                        !theirs
                    });
                } else if session.reports.remove(id) {
                    self.reported.push_back(id.to_owned());
                    if self.reported.len() > REPORTS {
                        self.reported.pop_front();
                    }
                    match &mut session.run {
                        Run::Idle => {
                            session.run = Run::Opening {
                                report: Some(id.to_owned()),
                                heard: vec![event.clone()],
                            };
                        }
                        Run::Opening { report, heard } => {
                            report.get_or_insert_with(|| id.to_owned());
                            heard.push(event.clone());
                        }
                        // (One taken partway is part of the run under way.)
                        Run::Own(_) | Run::Other => {
                            if session.is_heard() {
                                told(&mut self.report_shells, &mut self.told_shells, id);
                            } else {
                                self.report_shells.remove(id);
                            }
                        }
                    }
                } else if let Run::Opening { heard, .. } = &mut session.run {
                    heard.push(event.clone());
                }
            }
            Kind::StepStarted => {
                let Run::Opening { report, heard } = &mut session.run else {
                    return None;
                };
                let (report, mut heard) = (report.take(), std::mem::take(heard));
                let Some(report) = report else {
                    session.run = Run::Other;
                    return None;
                };
                let service = self.report_shells.get(&report).is_some_and(|shell| self.services.contains(shell));
                told(&mut self.report_shells, &mut self.told_shells, &report);
                heard.push(event.clone());
                let (sender, events) = broadcast::channel(BUFFER);
                for event in heard {
                    let _ = sender.send(event);
                }
                self.following.push(Following {
                    native: native.to_owned(),
                    report: report.clone(),
                    events: sender,
                });
                session.run = Run::Own(report.clone());
                session.waiting.push_back(OwnRun { report, events, service });
                // (Others wait until those before them are taken or turned away.)
                return (session.waiting.len() == 1).then(|| native.to_owned());
            }
            Kind::Succeeded | Kind::Failed | Kind::Interrupted => session.run = Run::Idle,
            _ => {
                if let Run::Opening { heard, .. } = &mut session.run {
                    heard.push(event.clone());
                }
            }
        }
        None
    }

    fn next(&self, native: &str) -> Option<String> {
        let waiting = &self.sessions.get(native)?.waiting;
        waiting.front().map(|run| run.report.clone())
    }

    fn listener(&self, native: &str) -> Option<mpsc::UnboundedSender<Control>> {
        self.sessions.get(native)?.listener.clone()
    }

    /// Its own run begun by `report`, no longer waiting for a turn: whether it still runs. None
    /// where it wasn't waiting.
    fn remove(&mut self, native: &str, report: &str) -> Option<bool> {
        let session = self.sessions.get_mut(native)?;
        let at = session.waiting.iter().position(|run| run.report == report)?;
        session.waiting.remove(at);
        self.following.retain(|each| each.report != report);
        Some(matches!(&session.run, Run::Own(now) if now == report))
    }
}

/// What became of an offer.
enum Offered {
    /// A turn here takes it.
    Taken,
    /// Nothing more to do: a turn hears it already, or it isn't a conversation's here.
    Left,
    /// No turn takes it: it stops (nothing would show what it does).
    Refused,
}

pub(super) struct OwnRuns {
    server: Server,
    store: SessionStore,
    own_turns: Mutex<Option<OwnTurns>>,
    heard: Mutex<Heard>,
}

impl OwnRuns {
    /// One that follows nothing: for a disposable turn with no resident to offer to.
    pub fn detached(server: Server, store: SessionStore) -> Arc<Self> {
        Arc::new(Self {
            server,
            store,
            own_turns: Mutex::default(),
            heard: Mutex::default(),
        })
    }

    /// Follows the server's events for as long as the box runs.
    pub fn follow(server: Server, store: SessionStore) -> Arc<Self> {
        let runs = Self::detached(server, store);
        let mut events = runs.server.events();
        let following = runs.clone();
        tokio::spawn(async move {
            loop {
                let event = match events.recv().await {
                    Ok(event) => event,
                    Err(RecvError::Lagged(_)) => Arc::new(Event {
                        kind: Kind::Reconnected,
                        name: String::new(),
                        data: Value::Null,
                    }),
                    Err(RecvError::Closed) => break,
                };
                let begun = following.heard().on(&event);
                if let Some(native) = begun {
                    following.offer(native);
                }
            }
        });
        runs
    }

    /// Where turns agents begin by themselves go (the same for every conversation here).
    pub fn connect(&self, own_turns: OwnTurns) {
        *self
            .own_turns
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(own_turns);
    }

    /// A message of Kuvo's on its way to `native`: the run that takes it is its turn's.
    pub fn prompted(&self, native: &str, id: &str) {
        let mut heard = self.heard();
        let session = heard.sessions.entry(native.to_owned()).or_default();
        session.prompts.insert(id.to_owned());
    }

    /// The turn that hears `native` from now on.
    pub fn listens(&self, native: &str, control: mpsc::UnboundedSender<Control>) {
        let mut heard = self.heard();
        let session = heard.sessions.entry(native.to_owned()).or_default();
        session.listener = Some(control);
    }

    /// The run a turn begins to follow, heard by it from now on.
    pub fn take(
        self: &Arc<Self>,
        native: &str,
        control: mpsc::UnboundedSender<Control>,
    ) -> Option<OwnRun> {
        let (run, more) = {
            let mut heard = self.heard();
            let session = heard.sessions.get_mut(native)?;
            let run = session.waiting.pop_front()?;
            session.listener = Some(control);
            (run, !session.waiting.is_empty())
        };
        if more {
            self.offer(native.to_owned());
        }
        Some(run)
    }

    /// Its own runs no turn took are given up, and the one still running stops: whether there
    /// were any.
    pub async fn discard(&self, native: &str) -> bool {
        let (some, running) = {
            let mut heard = self.heard();
            let (mut some, mut running) = (false, false);
            while let Some(report) = heard.next(native) {
                some = true;
                running |= heard.remove(native, &report) == Some(true);
            }
            (some, running)
        };
        if running {
            self.stop(native, "the resident discarded the pending follow-up").await;
        }
        some
    }

    pub fn service(&self, shell: &str) {
        let mut heard = self.heard();
        heard.services.push_back(shell.to_owned());
        if heard.services.len() > REPORTS {
            heard.services.pop_front();
        }
    }

    /// Whether a turn here heard OpenCode take the end of the command `shell`, so Kuvo must not
    /// start a second one for it.
    pub fn told(&self, shell: &str) -> bool {
        self.heard().told_shells.iter().any(|told| told == shell)
    }

    /// Whether `native`, at work now, has the end of the command `shell` still to take, in a run a
    /// turn here will hear.
    pub fn will_tell(&self, native: &str, shell: &str) -> bool {
        let heard = self.heard();
        heard.report_shells.values().any(|reported| reported == shell)
            && heard.sessions.get(native).is_some_and(Native::is_heard)
    }

    fn heard(&self) -> MutexGuard<'_, Heard> {
        self.heard
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Offers what waits of `native`, one after another, until a turn is to take one.
    fn offer(self: &Arc<Self>, native: String) {
        let runs = self.clone();
        tokio::spawn(async move {
            loop {
                let next = runs.heard().next(&native);
                let Some(report) = next else { return };
                match runs.offered(&native, &report).await {
                    Offered::Taken => return,
                    Offered::Left => {
                        runs.heard().remove(&native, &report);
                    }
                    Offered::Refused => {
                        let running = runs.heard().remove(&native, &report);
                        if running == Some(true) {
                            runs.stop(&native, "the conversation declined the follow-up").await;
                        }
                    }
                }
            }
        });
    }

    async fn offered(&self, native: &str, report: &str) -> Offered {
        // A turn that goes on past its native end (a subagent of its still works) hears what
        // follows as its own. One that ends first drops the question.
        let listener = self.heard().listener(native);
        if let Some(listener) = listener {
            let (reply, hears) = oneshot::channel();
            if listener.send(Control::Hears(report.to_owned(), reply)).is_ok()
                && hears.await.unwrap_or(false)
            {
                return Offered::Left;
            }
        }
        let Some((session, provider)) = self.conversation(native).await else {
            return Offered::Left;
        };
        let own_turns = self
            .own_turns
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let Some(own_turns) = own_turns else {
            return Offered::Left;
        };
        let service = self.heard().sessions.get(native).and_then(|session| session.waiting.front())
            .is_some_and(|run| run.report == report && run.service);
        if own_turns.offer_result(&session, &provider, service).await {
            Offered::Taken
        } else if own_turns.handing_over() {
            // (The server goes on for the next box, and so does what runs on it.)
            Offered::Left
        } else {
            Offered::Refused
        }
    }

    /// The conversation here that `native` is the session of now, and its model's provider. None
    /// for a subagent's, one a conversation no longer uses, and any other program's.
    async fn conversation(&self, native: &str) -> Option<(String, String)> {
        let (session, header) = match self.store.read(native).await.ok()? {
            Some(header) => (native.to_owned(), header),
            None => {
                let info = self.session(native).await?;
                let session = info["metadata"]["kuvo"]["session"].as_str()?.to_owned();
                let header = self.store.read(&session).await.ok()??;
                (session, header)
            }
        };
        if header.parent().is_some() {
            return None;
        }
        let state = self
            .store
            .saved_state(&session, AgentKind::OpenCode.provider())
            .await
            .ok()??;
        let used = state
            .get(SESSION)
            .or_else(|| state.get(LEGACY_SESSION))
            .and_then(Value::as_str);
        if used != Some(native) {
            return None;
        }
        let fields = header.into_fields();
        let picked = fields
            .get("model")
            .and_then(|model| model["providerID"].as_str())
            .filter(|provider| {
                Provider::of_model(provider)
                    .is_some_and(|provider| provider.kind == AgentKind::OpenCode)
            })
            .map(str::to_owned);
        let provider = match picked {
            Some(provider) => provider,
            // (On another agent since: the model OpenCode still has it on.)
            None => self.session(native).await?["model"]["providerID"]
                .as_str()?
                .to_owned(),
        };
        Some((session, provider))
    }

    /// OpenCode's session as it has it, while its server runs (never started for it).
    async fn session(&self, native: &str) -> Option<Value> {
        let used = self.server.observe().await?;
        let at = format!("api/session/{}", encode(native));
        let info = used.call(Method::GET, &at, None, None).await.ok()?;
        Some(info["data"].clone())
    }

    async fn stop(&self, native: &str, reason: &str) {
        let Some(used) = self.server.observe().await else {
            return;
        };
        let directory = match self.session(native).await {
            Some(info) => info["location"]["directory"].as_str().map(PathBuf::from),
            None => None,
        };
        eprintln!("Stopping OpenCode session {native} because {reason}");
        let at = format!("api/session/{}/interrupt", encode(native));
        if let Err(failure) = used
            .call(Method::POST, &at, None, directory.as_deref())
            .await
        {
            eprintln!(
                "Kuvo could not stop a turn OpenCode began by itself: {}",
                failure.message
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Feed(Heard);

    impl Feed {
        /// A session whose last turn was heard to end.
        fn idle(native: &str) -> Self {
            let mut feed = Self(Heard::default());
            assert_eq!(feed.say("session.execution.succeeded", native, json!({})), None);
            feed
        }

        fn say(&mut self, name: &str, native: &str, mut data: Value) -> Option<String> {
            data["sessionID"] = native.into();
            self.0.on(&Arc::new(Event {
                kind: Kind::of(name),
                name: name.into(),
                data,
            }))
        }

        fn report(&mut self, native: &str, id: &str, source: &str) {
            let item = json!({"type": "synthetic", "payload": {"metadata": {"source": source, "shellID": "sh_1"}}});
            let data = json!({"inboxID": id, "item": item});
            assert_eq!(self.say("session.inbox.enqueued", native, data), None);
        }

        fn started(&mut self, native: &str) {
            assert_eq!(self.say("session.execution.started", native, json!({})), None);
        }

        fn delivered(&mut self, native: &str, id: &str) {
            let data = json!({"inboxID": id});
            assert_eq!(self.say("session.inbox.delivered", native, data), None);
        }

        fn step(&mut self, native: &str) -> Option<String> {
            let data = json!({"assistantMessageID": "asst_1"});
            self.say("session.step.started", native, data)
        }

        fn take(&mut self, native: &str) -> OwnRun {
            let session = self.0.sessions.get_mut(native).unwrap();
            session.waiting.pop_front().expect("a run of its own")
        }
    }

    fn kinds(run: &mut OwnRun) -> Vec<Kind> {
        std::iter::from_fn(|| run.events.try_recv().ok().map(|event| event.kind)).collect()
    }

    #[test]
    fn the_run_after_an_ended_command_is_found_once_with_all_it_said() {
        // OpenCode can say the report was taken before or after the run began.
        for report_first in [false, true] {
            let mut feed = Feed::idle("ses_a");
            if report_first {
                feed.0.services.push_back("sh_1".into());
            }
            feed.report("ses_a", "msg_shell", "shell");
            if report_first {
                feed.delivered("ses_a", "msg_shell");
                feed.started("ses_a");
            } else {
                feed.started("ses_a");
                feed.delivered("ses_a", "msg_shell");
            }
            assert_eq!(feed.step("ses_a").as_deref(), Some("ses_a"));
            assert!(feed.0.told_shells.contains(&"sh_1".to_owned()), "its command's end wasn't noted as told");
            feed.say("permission.asked", "ses_a", json!({"id": "per_1"}));
            feed.say("session.execution.succeeded", "ses_a", json!({}));
            let mut run = feed.take("ses_a");
            assert_eq!(run.report, "msg_shell");
            assert_eq!(run.service, report_first);
            let mut heard = kinds(&mut run);
            heard[..2].sort_by_key(|kind| *kind != Kind::ExecutionStarted);
            assert_eq!(
                heard,
                [
                    Kind::ExecutionStarted,
                    Kind::InboxDelivered,
                    Kind::StepStarted,
                    Kind::PermissionAsked,
                    Kind::Succeeded,
                ]
            );

            // The same report told again begins nothing.
            feed.report("ses_a", "msg_shell", "shell");
            feed.started("ses_a");
            feed.delivered("ses_a", "msg_shell");
            assert_eq!(feed.step("ses_a"), None);
        }
    }

    #[test]
    fn a_running_command_a_prompt_and_a_subagents_report_begin_no_run_of_its_own() {
        let mut feed = Feed::idle("ses_a");
        // A command still running, and one that ended whose run hasn't begun.
        let progress = json!({"id": "call_1", "metadata": {"shellID": "sh_1"}});
        assert_eq!(feed.say("session.tool.progress", "ses_a", progress), None);
        feed.report("ses_a", "msg_shell", "shell");
        assert!(feed.0.next("ses_a").is_none());

        // A prompt taken first has the run, with the report taken in it.
        let prompted = |feed: &mut Feed, id: &str| {
            let session = feed.0.sessions.get_mut("ses_a").unwrap();
            session.prompts.insert(id.into());
        };
        prompted(&mut feed, "msg_wake");
        feed.started("ses_a");
        feed.delivered("ses_a", "msg_wake");
        feed.delivered("ses_a", "msg_shell");
        assert_eq!(feed.step("ses_a"), None);
        feed.say("session.execution.succeeded", "ses_a", json!({}));

        // Taken with a prompt before the first step, it's the prompt's too.
        feed.report("ses_a", "msg_second", "shell");
        prompted(&mut feed, "msg_next");
        feed.started("ses_a");
        feed.delivered("ses_a", "msg_second");
        feed.delivered("ses_a", "msg_next");
        assert_eq!(feed.step("ses_a"), None);
        feed.say("session.execution.succeeded", "ses_a", json!({}));

        feed.report("ses_a", "msg_child", "subagent");
        feed.started("ses_a");
        feed.delivered("ses_a", "msg_child");
        assert_eq!(feed.step("ses_a"), None);
        feed.say("session.execution.succeeded", "ses_a", json!({}));

        // Another session's report says nothing of this one.
        feed.report("ses_b", "msg_other", "shell");
        feed.started("ses_a");
        feed.delivered("ses_a", "msg_other");
        assert_eq!(feed.step("ses_a"), None);
        assert!(feed.0.next("ses_a").is_none() && feed.0.next("ses_b").is_none());
    }

    #[test]
    fn a_run_whose_beginning_a_feed_gap_hid_is_not_taken_for_a_new_one() {
        let mut feed = Feed::idle("ses_a");
        feed.report("ses_a", "msg_shell", "shell");
        assert_eq!(feed.say("", "ses_a", json!({})), None);
        assert_eq!(
            feed.0.on(&Arc::new(Event {
                kind: Kind::Reconnected,
                name: String::new(),
                data: Value::Null,
            })),
            None
        );
        feed.delivered("ses_a", "msg_shell");
        assert_eq!(feed.step("ses_a"), None);
        // The next one is heard whole.
        feed.say("session.execution.succeeded", "ses_a", json!({}));
        feed.report("ses_a", "msg_second", "shell");
        feed.started("ses_a");
        feed.delivered("ses_a", "msg_second");
        assert_eq!(feed.step("ses_a").as_deref(), Some("ses_a"));
    }

    #[test]
    fn a_report_taken_in_a_run_no_turn_hears_isnt_told_and_one_a_turn_hears_is() {
        for listened in [false, true] {
            let mut feed = Feed(Heard::default());
            feed.report("ses_a", "msg_shell", "shell");
            let (control, controls) = mpsc::unbounded_channel();
            feed.0.sessions.get_mut("ses_a").unwrap().listener = Some(control);
            if !listened {
                drop(controls);
            }
            assert_eq!(feed.0.sessions["ses_a"].is_heard(), listened);
            feed.delivered("ses_a", "msg_shell");
            assert_eq!(feed.0.told_shells.len(), usize::from(listened));
            assert!(feed.0.report_shells.is_empty());
        }
    }

    #[test]
    fn a_wake_taken_in_a_run_of_its_own_ends_what_that_run_shows() {
        let mut feed = Feed::idle("ses_a");
        feed.report("ses_a", "msg_shell", "shell");
        feed.started("ses_a");
        feed.delivered("ses_a", "msg_shell");
        assert!(feed.step("ses_a").is_some());
        let session = feed.0.sessions.get_mut("ses_a").unwrap();
        session.prompts.insert("msg_wake".into());
        feed.delivered("ses_a", "msg_wake");
        // The wake's own steps aren't said twice.
        assert_eq!(feed.step("ses_a"), None);
        let mut run = feed.take("ses_a");
        assert_eq!(
            kinds(&mut run),
            [
                Kind::ExecutionStarted,
                Kind::InboxDelivered,
                Kind::StepStarted,
                Kind::InboxDelivered,
                Kind::Succeeded,
            ]
        );
    }

    #[test]
    fn one_given_up_says_whether_it_still_runs_and_the_next_waits_its_turn() {
        let mut feed = Feed::idle("ses_a");
        for (id, offered) in [("msg_one", true), ("msg_two", false)] {
            feed.report("ses_a", id, "shell");
            feed.started("ses_a");
            feed.delivered("ses_a", id);
            assert_eq!(feed.step("ses_a").is_some(), offered, "{id}");
            if offered {
                feed.say("session.execution.succeeded", "ses_a", json!({}));
            }
        }
        assert_eq!(feed.0.next("ses_a").as_deref(), Some("msg_one"));
        assert_eq!(feed.0.remove("ses_a", "msg_one"), Some(false));
        assert_eq!(feed.0.next("ses_a").as_deref(), Some("msg_two"));
        assert_eq!(feed.0.remove("ses_a", "msg_two"), Some(true));
        assert_eq!(feed.0.remove("ses_a", "msg_two"), None);
    }
}
