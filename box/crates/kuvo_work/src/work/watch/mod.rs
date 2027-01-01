//! A conversation hears of the sessions it started (PROTOCOL.md, "Work"): as one finishes what it
//! asked of it (`turns::Request`: at its first turn's end, with what still runs, and once more as
//! nothing does), fails or asks for something, the box writes to it, as a wake-up does, so it never
//! checks on them. Those that come close together go as one message. Batches beginning with asks
//! wait in `TOLD.askBatches`, other news in `run/work/wakes.json`. `kuvo_store::work::TOLD` says up to
//! where in each session's conversation its starter was told, so what came after is what's news. Each changes its bot's work, for clients to read again.

pub mod answers;
mod background;
mod catchup;
mod due;
mod held;
mod holding;
mod led;
mod open_asks;
mod remote_asks;
pub mod lines;
pub mod question;
pub mod services;
mod stopping;
pub mod told;
pub mod tools;
pub mod turns;

pub use answers::NewsElsewhere;
pub use stopping::Stops;

use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc, LazyLock, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use kuvo_engine::{BotEngine, BoxMessage, EngineEvent, SESSION_NEWS_FROM, WakeEngine};
use kuvo_store::session_news;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::{
    Work,
    unanswering::{ModelRef, error_of, hold_words},
};
use lines::{FAILED_OPENING, FINISHED_OPENING, STOPPED_OPENING, wake_line_shown, wake_text};
use due::Due;
use told::{AskLine, ENGINE, Folded, Kept, Note, Report, Tried, Unread, Waiting, now};
use turns::{BeganBy, LastReply, Request};

/// How long the box gathers what's to tell a conversation before it writes.
pub const GATHER: Duration = Duration::from_secs(4);
// How long what a conversation would hear waits while it's archived.
const ARCHIVED_FOR: u64 = 7 * 86_400_000;
// How long what a conversation no one here runs now would hear is kept.
const NOTE_MEMORY: u64 = 30 * 86_400_000;
// How long a finish waits while its session's conversation can't be read, before it's told without
// its report.
const UNREAD_MOST: Duration = Duration::from_secs(30 * 60);
// How many times a session heard of is read, each twice as long after the last, before it's let go
// of until the next look back.
const READ_AGAIN: u32 = 7;
/// The most requests told on their own at one look, before the latest (`Watch::finish_earlier`).
const EARLIER_MOST: usize = 8;

/// What a failure at a usage limit is kept as (`SessionTold::failure`): one limit after another
/// is told once, whatever its words say of its reset.
const LIMIT_FAILURE: &str = "[usage limit]";
const LIMIT_PAUSE: &str = "[usage limit paused]";
pub(super) const EVENTS: &[&str] = &[
    "session.inbox.delivered",
    "session.execution.started",
    "session.execution.succeeded",
    "session.execution.failed",
    "session.execution.interrupted",
    "permission.asked",
    "form.created",
    "permission.replied",
    "form.replied",
    "form.cancelled",
];
static ADDRESS: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"\(address (\S+?)\)").expect("a pattern"));

pub(crate) fn address_in(line: &str) -> Option<&str> {
    Some(ADDRESS.captures(line)?.get(1)?.as_str())
}

pub use kuvo_engine::{reports_to, started_by};

/// The bot a session works for.
pub fn works_for(session: &Value) -> Option<&str> {
    let by = &session["metadata"]["kuvo"]["by"];
    by["name"].is_string().then(|| by["bot"].as_str()).flatten()
}

pub(crate) fn wakes_of(session: &Value) -> Vec<&str> {
    let wake = session["metadata"]["kuvo"]["wake"]
        .as_array()
        .into_iter()
        .flatten();
    wake.filter_map(Value::as_str).collect()
}

/// Whether a session was put away, in any of the ways a client marks it.
pub fn is_archived(session: &Value) -> bool {
    let metadata = &session["metadata"];
    let time = &session["time"]["archived"];
    (!time.is_null() && time != false)
        || metadata["kuvo.archived"] == true
        || truthy(&metadata["kuvo"]["archived"])
}

pub(crate) fn truthy(value: &Value) -> bool {
    !matches!(value, Value::Null | Value::Bool(false)) && value != 0 && value != ""
}

fn is_ask(line: &String) -> bool {
    line.starts_with("[Session asks]")
}

/// Whether news goes at its conversation's next step, not after its turn: with an ask among the
/// `new` lines, or among the `unread` ones it goes with; not for those alone where you stopped the
/// conversation, as that would set it going again.
fn steers(new: &[String], unread: &[String], stopped: bool) -> bool {
    new.iter().any(is_ask) || !stopped && unread.iter().any(is_ask)
}

/// Marks the watcher over as its task ends: what it was still to look at later isn't.
struct Over(Arc<Inner>);

impl Drop for Over {
    fn drop(&mut self) {
        self.0.over.store(true, Ordering::Relaxed);
        self.0.stopped.cancel();
    }
}

/// A turn's end heard, being looked at: done with as it's dropped (`told::Hearing`).
struct Ending(Kept, u64);

impl Ending {
    fn heard(kept: &Kept, sequence: u64) -> Self {
        kept.hearing.lock().expect("hearing").heard(sequence);
        Self(kept.clone(), sequence)
    }
}

impl Drop for Ending {
    fn drop(&mut self) {
        self.0.hearing.lock().expect("hearing").done(self.1);
    }
}

/// The work watcher: what's gathered for each conversation, sent one message at a time.
#[derive(Clone)]
pub struct Watcher {
    inner: Arc<Inner>,
}

struct Inner {
    work: Work,
    kept: Kept,
    due: Mutex<HashSet<String>>,
    sending: Mutex<HashSet<String>>,
    failures: Mutex<HashMap<String, u32>>,
    // Finishes held for a starter's own wait, and those looked at while they wait.
    holding: Mutex<HashSet<String>>,
    looking: Mutex<HashSet<String>>,
    // Finishes that waited, being looked at now (once at a time each).
    settling: Mutex<HashSet<String>>,
    // A session's finish looked at one look at a time, each after the one before.
    finishing: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    // Requests told of and still to finish: those a later look at is set for, and since when
    // nothing of what they left running goes on.
    watching: Mutex<HashMap<String, tokio::time::Instant>>,
    over_since: Mutex<HashMap<String, tokio::time::Instant>>,
    // Who has what's asked, looked at one look at a time, and whether one is about to begin.
    held_looks: tokio::sync::Mutex<()>,
    held_look_due: AtomicBool,
    /// Those not told of while something they left running runs, by when their latest turn ended.
    held_at: Mutex<HashMap<String, Option<u64>>>,
    /// Since when a session's finish is put off by something that should pass in a moment.
    delays: Mutex<HashMap<(String, Delay), tokio::time::Instant>>,
    changing: AtomicBool,
    started: tokio::time::Instant,
    // Whether what happened while the box was down has been looked at: until then, what it hears
    // doesn't move when it last heard of everything.
    caught: AtomicBool,
    over: AtomicBool,
    stopped: tokio_util::sync::CancellationToken,
}

/// What puts off a finish that's otherwise to be told.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Delay {
    /// Its conversation can't be read.
    Unread,
    /// Its agent has yet to say something of what it left running.
    Completion,
    /// Its own wake-ups can't be read.
    Wakes,
}

/// What's said of a session whose last turn was cut short and never went on.
const CUT_SHORT: &str = "(Its last turn was cut short, and it hasn't gone on.)";
/// What's said of a session archived while its starter still waited for it.
const ARCHIVED: &str = "(It was archived since, so nothing more may come from it.)";
/// How often one whose command's end is still to wake it is looked at.
const WAKE_LOOK: Duration = Duration::from_secs(30);

impl Inner {
    fn caught(&self) {
        self.caught.store(true, Ordering::Relaxed);
    }

    fn over(&self) -> bool {
        self.over.load(Ordering::Relaxed)
    }
}

impl Work {
    /// Lines for conversations from outside the watcher (a stop), each kept until it's sent with
    /// what else waits for it, as one message.
    pub async fn tell_starters(&self, told: &[(String, String)]) {
        if told.is_empty() {
            return;
        }
        for starter in Kept::new(&self.home.join("run")).add_lines(told, false).await {
            let _ = self.wakes.send(starter);
        }
    }

    /// What `starter` was still to hear of its sessions, dropped (Stop All).
    pub async fn forget_wakes(&self, starter: &str) {
        Kept::new(&self.home.join("run")).forget_wakes(starter).await;
    }
}

impl Watcher {
    pub fn new(work: Work) -> Self {
        let kept = Kept::new(&work.home.join("run"));
        let inner = Arc::new(Inner {
            work,
            kept,
            due: Mutex::default(),
            sending: Mutex::default(),
            failures: Mutex::default(),
            holding: Mutex::default(),
            looking: Mutex::default(),
            settling: Mutex::default(),
            finishing: Mutex::default(),
            watching: Mutex::default(),
            over_since: Mutex::default(),
            held_looks: tokio::sync::Mutex::default(),
            held_look_due: AtomicBool::new(false),
            held_at: Mutex::default(),
            delays: Mutex::default(),
            changing: AtomicBool::new(false),
            started: tokio::time::Instant::now(),
            caught: AtomicBool::new(false),
            over: AtomicBool::new(false),
            stopped: tokio_util::sync::CancellationToken::new(),
        });
        Self { inner }
    }

    fn work(&self) -> &Work {
        &self.inner.work
    }

    fn kept(&self) -> &Kept {
        &self.inner.kept
    }

    /// Follows the engine's events, and sends what's added from outside; what a box left waiting as
    /// it stopped is sent now.
    pub fn start(self, mut added: mpsc::UnboundedReceiver<String>) -> tokio::task::JoinHandle<()> {
        let engine = self.work().list.engine().clone();
        // (What the coding agents' conversations do, in the engine's words.)
        let mut events = engine.agent_events();
        let mut left_running = engine.work_engine().left_running_changes();
        // (Who has what's asked can change with a starter's queue held, or it archived or gone.)
        let mut queues = engine.work_engine().queue_changes();
        let mut listed = self.work().sessions.clone();
        let mut peers = self.work().peers.watch();
        tokio::spawn(async move {
            let _over = Over(self.inner.clone());
            let before = self.kept().told().await;
            if before.as_ref().is_some_and(|told| told["askTurns"].as_object().is_some_and(|turns| !turns.is_empty())) {
                self.work().returning.store(true, Ordering::Release);
            }
            if before.is_some() {
                self.kept().reconcile_ask_news().await;
                self.kept().note_reports().await;
            }
            let waiting = self.kept().waiting().await;
            for starter in waiting.keys() {
                self.soon(starter, GATHER);
            }
            let listening = events.as_ref().map(kuvo_engine::AgentEvents::heard_until);
            if let Some(listening) = listening {
                self.kept().hearing.lock().expect("hearing").begin(listening.sequence);
            }
            // A box with nothing told yet has heard of everything until now.
            if before.is_none() {
                let heard = move |told: &mut Value| {
                    if let Some(listening) = listening {
                        told["heard"] = json!(listening.sequence);
                    }
                };
                self.kept().change_told(heard, Some(ENGINE), now()).await;
            }
            let commands = self.work().background_commands.clone();
            tokio::spawn(async move { commands.check_listeners(None).await; });
            let look_again = self.catch_up(before);
            loop {
                tokio::select! {
                    starter = added.recv() => match starter {
                        Some(starter) => self.soon(&starter, GATHER),
                        None => return,
                    },
                    // (What one left running may end with no turn after it.)
                    changed = async {
                        match &mut left_running {
                            Some(changes) => changes.changed().await,
                            None => std::future::pending().await,
                        }
                    } => match changed {
                        Ok(()) => self.left_running_changed(),
                        Err(_) => left_running = None,
                    },
                    _ = self.work().ask_turns.notified() => {
                        let watcher = self.clone();
                        tokio::spawn(async move { watcher.look_at_held(None).await; });
                    }
                    Ok(()) = peers.changed() => {
                        if !engine.work_engine().waiting_asks().is_empty() { self.held_changed(); }
                    }
                    Ok(()) = queues.changed() => self.held_changed(),
                    true = listed.changed_beyond_moments() => self.held_changed(),
                    event = async {
                        match &mut events {
                            Some(events) => events.recv().await,
                            None => std::future::pending().await,
                        }
                    } => match event {
                        Ok(event) => {
                            // (A turn's end is done with once it's been looked at.)
                            let end = event.sequence.map(|sequence| Ending::heard(self.kept(), sequence));
                            let event = Arc::new(EngineEvent {
                                kind: event.kind.to_owned(),
                                data: event.data,
                                location: Value::Null,
                            });
                            let watcher = self.clone();
                            tokio::spawn(async move {
                                watcher.heard(event).await;
                                drop(end);
                            });
                        }
                        // Some went unheard (finishes and asks among them): what happened
                        // since it last heard everything is read from the sessions themselves, as
                        // after a restart; until then, what it hears doesn't move that time on.
                        Err(kuvo_engine::NotHeard::Missed) => {
                            let heard = events.as_ref().map(kuvo_engine::AgentEvents::heard_until).unwrap_or_default();
                            self.kept().hearing.lock().expect("hearing").missed(heard.sequence);
                            self.inner.caught.store(false, Ordering::Relaxed);
                            let _ = look_again.try_send(catchup::from_heard(self.kept().told().await, heard));
                        }
                        Err(kuvo_engine::NotHeard::Closed) => events = None,
                    },
                }
            }
        })
    }

    /// What's told `starter` goes in a moment, with what else comes meanwhile.
    fn soon(&self, starter: &str, after: Duration) {
        if !self
            .inner
            .due
            .lock()
            .expect("due")
            .insert(starter.to_owned())
        {
            return;
        }
        let (watcher, starter) = (self.clone(), starter.to_owned());
        tokio::spawn(async move {
            tokio::time::sleep(after).await;
            watcher.send(&starter).await;
        });
    }

    async fn send(&self, starter: &str) {
        self.inner.due.lock().expect("due").remove(starter);
        // (One at a time to each: what one puts back goes first.)
        if !self
            .inner
            .sending
            .lock()
            .expect("sending")
            .insert(starter.to_owned())
        {
            return self.soon(starter, GATHER);
        }
        self.send_now(starter).await;
        self.inner.sending.lock().expect("sending").remove(starter);
    }

    async fn send_now(&self, starter: &str) {
        let Some(mut waiting) = self.kept().to_send(starter).await else {
            return;
        };
        let read = waiting.lines.clone();
        // What went once already, its answer lost: again alone, under the same id, and what came
        // after it next. One stopped since it was gathered: nothing to tell of it.
        let tried = waiting
            .tried
            .clone()
            .filter(|tried| tried.lines > 0 && tried.lines <= waiting.lines.len());
        let stopped = self.kept().stopped().await;
        let at = now();
        self.date_older_lines(&mut waiting).await;
        let unstopped = |lines: &[String]| -> Vec<String> {
            // (What a session said before it was stopped is still to be told: it's noted as told.)
            let shown = |line: &&String| {
                [STOPPED_OPENING, FINISHED_OPENING, FAILED_OPENING].iter().any(|opening| line.starts_with(opening))
                    || address_in(line).is_none_or(|id| !stopped.contains_key(id))
            };
            lines.iter().filter(shown).cloned().collect()
        };
        let too_old = |line: &String| session_news::too_old(waiting.ended.get(line).copied(), at);
        let split = tried
            .as_ref()
            .map_or(waiting.lines.len(), |tried| tried.lines);
        // (Not the news it goes in place of: that was sent before the stop, and this is all of it.)
        let folded = tried.as_ref().map_or(0, |tried| tried.folded.min(split));
        let mut first = [waiting.lines[..folded].to_vec(), unstopped(&waiting.lines[folded..split])].concat();
        // (It says the same each time it goes, so what went once goes whole or not at all.)
        if first.iter().all(too_old) {
            first.clear();
        }
        let mut after = unstopped(&waiting.lines[split..]);
        match tried {
            Some(_) => after.retain(|line| !too_old(line)),
            None => first.retain(|line| !too_old(line)),
        }
        let again = tried.filter(|_| !first.is_empty());
        let (lines, rest) = match again {
            Some(_) => (first, after),
            None => ([first, after].concat(), Vec::new()),
        };
        // Lines dropped because a session was stopped will never receive a news ID.
        self.kept().discard_ask_news(
            waiting
                .ask_lines
                .iter()
                .filter(|(line, _)| !lines.contains(line) && !rest.contains(line))
                .map(|(_, ask)| ask.clone()),
        ).await;
        if lines.is_empty() {
            self.kept().make_of(starter, read, None).await;
            return;
        }
        let engine = self.work().list.engine().agents_wake_engine();
        let id = match (&again, &engine) {
            (Some(again), _) => Some(again.id.clone()),
            (None, Some(engine)) => engine.message_id().ok(),
            (None, None) => None,
        };
        // Not here (on another computer that isn't known, or gone), or not
        // to be reached now (the engine starting again, or moving to or from another computer):
        // kept, as long as a note would be, and tried again a little later each time.
        let place = match &engine {
            Some(engine) => engine.session(starter).await.ok(),
            None => None,
        };
        let since = now().saturating_sub(waiting.since);
        if matches!(place, Some(None)) && since > NOTE_MEMORY {
            self.kept().make_of(starter, read, None).await;
            self.kept()
                .discard_ask_news(waiting.ask_lines.into_values()).await;
            self.inner
                .failures
                .lock()
                .expect("failures")
                .remove(starter);
            return;
        }
        let archived = place
            .as_ref()
            .and_then(Option::as_ref)
            .is_some_and(is_archived);
        if archived && now().saturating_sub(waiting.since) > ARCHIVED_FOR {
            self.kept().make_of(starter, read, None).await;
            self.kept()
                .discard_ask_news(waiting.ask_lines.into_values()).await;
            return;
        }
        // The news sent before that still waits there unread goes with these, as one message in
        // its place (#5632): taken back once this one is sent, so none is lost on the way.
        let reached = matches!(place, Some(Some(_))) && !archived && id.is_some();
        let (mut lines, mut replaces, mut folded) = (lines, Vec::new(), folded);
        let asks = match (&again, &engine) {
            (Some(again), engine) => {
                replaces = again.replaces.clone();
                let (unread, new) = lines.split_at(folded);
                // (You may have stopped it since it was tried.)
                match engine {
                    Some(engine) if !unread.is_empty() => {
                        steers(new, unread, engine.stopped(starter).await)
                    }
                    _ => again.asks,
                }
            }
            (None, Some(engine)) if reached => {
                let unread = self.fold_unread(engine, starter).await;
                let asks = steers(&lines, &unread.lines, engine.stopped(starter).await);
                folded = unread.lines.len();
                lines = [unread.lines, lines].concat();
                waiting.ask_lines.extend(unread.ask_lines);
                waiting.ended.extend(unread.ended);
                replaces = unread.replaces;
                asks
            }
            _ => lines.iter().any(is_ask),
        };
        let elsewhere = matches!(place, Some(None));
        // Kept as it's sent, under its id, until it's there: it goes again the same if this box
        // stops on the way, or its answer is lost.
        let goes = (reached || elsewhere) && engine.is_some();
        let at = again.as_ref().map_or(at, |again| again.at);
        let tried = id.clone().filter(|_| goes || again.is_some()).map(|id| Tried {
            id,
            at,
            lines: lines.len(),
            asks,
            replaces: replaces.clone(),
            folded,
        });
        let sending = Waiting {
            lines: [lines.clone(), rest].concat(),
            asks,
            since: waiting.since,
            tried,
            ask_lines: waiting.ask_lines.clone(),
            reports: waiting.reports,
            ended: waiting.ended.clone(),
        };
        let ended = |line: &String| waiting.ended.get(line).copied();
        if !self.kept().make_of(starter, read, Some(sending)).await {
            return self.soon(starter, GATHER);
        }
        let sent = match (engine, id, place.flatten()) {
            (Some(engine), Some(id), Some(_)) if !archived => {
                let line = wake_line_shown(&lines);
                let mut sessions: Vec<&str> = Vec::new();
                for each in lines.iter().filter_map(|line| address_in(line)) {
                    if !sessions.contains(&each) {
                        sessions.push(each);
                    }
                }
                let note = json!({ "from": SESSION_NEWS_FROM, "line": line, "sessions": sessions });
                let mut metadata = json!({ "kuvo": { "note": note } });
                // Routine news: a small check may still find that it needs no turn, and other routine
                // news waiting there goes with it. But due now, not after the window wake-ups gather
                // in (`routine_at`): its row is in the chat already, and `GATHER` joined what
                // finished together.
                if lines.iter().all(|line| line.starts_with("[Session finished]")) {
                    metadata["kuvo"]["routineAt"] = json!(now());
                }
                if self.work().answers(starter, &lines).await {
                    metadata["kuvo"]["answersYou"] = json!(true);
                }
                let message = BoxMessage {
                    id: id.clone(),
                    text: wake_text(&lines.iter().map(|line| session_news::dated(line, ended(line), at)).collect::<Vec<_>>()),
                    metadata: Some(metadata),
                    from: SESSION_NEWS_FROM,
                    words: &line,
                    steer: asks,
                    files: vec![],
                };
                // Reserve the exact news id before delivery: it may be held, or
                // its delivery acknowledgement lost. The queue retries this same id.
                self.kept().note_ask_news(
                    lines
                        .iter()
                        .filter_map(|line| waiting.ask_lines.get(line).cloned()),
                    &id,
                ).await;
                let told = engine.tell(starter, message).await;
                if told.is_ok() {
                    let ask_lines = lines.iter().filter_map(|line| {
                        Some((line.clone(), waiting.ask_lines.get(line)?.clone()))
                    });
                    let mut sent = Unread {
                        id: id.clone(),
                        lines: lines.clone(),
                        ask_lines: ask_lines.collect(),
                        ended: lines.iter().filter_map(|line| Some((line.clone(), ended(line)?))).collect(),
                        replaces: replaces.clone(),
                    };
                    // Noted first: one not taken back now is with the next news, its lines not
                    // said again. (One being read already is read twice rather than not at all.)
                    self.kept().note_unread(starter, sent.clone()).await;
                    for earlier in &replaces {
                        if matches!(engine.withdraw(starter, earlier).await, Ok(true)) {
                            sent.replaces.retain(|each| each != earlier);
                        }
                    }
                    if sent.replaces != replaces {
                        self.kept().note_unread(starter, sent).await;
                    }
                }
                told.ok().map(|_| id)
            }
            // On another of your computers: by mail, which keeps it until it's there.
            (Some(_), Some(id), None) if elsewhere => {
                let line = wake_line_shown(&lines);
                let news: Vec<_> = lines.iter().map(|line| session_news::Line { text: line.clone(), ended: ended(line) }).collect();
                let asked = lines.iter().filter_map(|line| waiting.ask_lines.get(line).cloned()).collect();
                let left = self.work().news_elsewhere(starter, &id, &news, &line, asks, asked).await;
                let left = matches!(left, Some(Ok(())));
                left.then_some(id)
            }
            _ => None,
        };
        let Some(id) = sent else {
            let tries = {
                let mut failures = self.inner.failures.lock().expect("failures");
                let tries = failures.entry(starter.to_owned()).or_default();
                *tries += 1;
                *tries
            };
            let after = GATHER
                .saturating_mul(2u32.saturating_pow(tries))
                .min(Duration::from_secs(300));
            return self.soon(starter, after);
        };
        self.inner
            .failures
            .lock()
            .expect("failures")
            .remove(starter);
        if self.kept().sent(starter, &id).await {
            self.soon(starter, GATHER);
        }
        // (Its queue may be held.)
        self.held_changed();
    }

    /// COMPAT(2027-03-11): When the sessions that an older box's lines tell of ended, which it didn't
    /// keep: when it told of them last, or else since when it kept any.
    /// Goes when all supported peers, clients and rollback releases use the replacement.
    async fn date_older_lines(&self, waiting: &mut Waiting) {
        for line in waiting.lines.iter().filter(|line| !is_ask(line)) {
            if waiting.ended.contains_key(line) {
                continue;
            }
            let at = match address_in(line) {
                Some(session) => self.kept().session_told(session).await.at,
                None => None,
            };
            waiting.ended.insert(line.clone(), at.unwrap_or(waiting.since));
        }
    }

    /// The news sent to `starter` before that still waits there unread, to go with its next; none
    /// where that can't be read now (its own next time).
    async fn fold_unread(&self, engine: &WakeEngine, starter: &str) -> Folded {
        let unread = self.kept().unread_by(starter).await;
        if unread.is_empty() {
            return Folded::default();
        }
        let Ok(waits) = engine.waiting(starter).await else {
            return Folded::default();
        };
        let mut open = std::collections::HashSet::new();
        for sent in &unread {
            for ask in sent.ask_lines.values() {
                let told = self.kept().session_told(&ask.session).await;
                if told.told_ask(Some(&ask.ask)) && !told.ask_handed_on.contains(&ask.ask) {
                    open.insert((ask.session.clone(), ask.ask.clone()));
                }
            }
        }
        let is_open = |ask: &AskLine| open.contains(&(ask.session.clone(), ask.ask.clone()));
        let folded = Folded::of(unread, &waits, is_open);
        self.kept().forget_unread(starter, &folded.read).await;
        folded
    }

    /// A line for `starter`, kept until it's sent. `ended`: when what it tells of did.
    async fn tell(&self, starter: &str, line: String, ended: Option<u64>) {
        self.kept().add_line(starter, line, ended).await;
        let (watcher, starter) = (self.clone(), starter.to_owned());
        tokio::spawn(async move { watcher.send(&starter).await; });
    }

    /// When a session ended whose turn did at `end`: later than that where it was `held` for what it
    /// left running, by the most such work counts.
    fn over_at(end: Option<u64>, held: bool) -> Option<u64> {
        end.map(|end| if held { now().min(end.saturating_add(background::AT_WORK_LIMIT)) } else { end })
    }

    /// A report of `session`, which ended at `ended`, told its starter and noted.
    async fn tell_report(&self, session: &Value, starter: &str, line: String, note: Note, ended: Option<u64>) {
        let id = session["id"].as_str().unwrap_or_default();
        let over = note.open.as_ref().and_then(|open| open.until);
        let report = Report {
            session: id.to_owned(),
            // (A finish told: a failure after it is news again.)
            note: Note { at: Some(now()), failure: Some(String::new()), ..note },
        };
        // (Its starter hears of it only this way: send_message doesn't reach it.)
        let ended = ended.unwrap_or_else(now);
        self.kept().tell_report(starter, line, report, ended, self.noted_from()).await;
        self.soon(starter, GATHER);
        // One of a bot's sessions done: for clients to show it seeing that, once, as it's told.
        if let Some(bot) = works_for(session) {
            self.work().records.note_oversight(bot, id, "finished");
        }
        // (What runs on without a word more is let go of then.)
        if let Some(over) = over {
            self.look_at_open(id, Duration::from_millis(over.saturating_sub(now())));
        }
    }

    /// The place whose events are heard until now, as they're noted: none before what was missed
    /// was looked at.
    fn noted_from(&self) -> Option<&'static str> {
        let caught = self.inner.caught.load(Ordering::Relaxed) && !self.inner.over();
        caught.then_some(ENGINE)
    }

    async fn note_told(&self, session: &str, note: Note) {
        self.kept().note_told(session, note, self.noted_from()).await;
    }

    /// Whether a session stopped hasn't been set going since, so nothing of it is news. What it
    /// left running ending, or the box's own word, doesn't set it going; anything else written
    /// since does, and it's noted that it isn't stopped any more.
    async fn stays_stopped(&self, session: &str, last: Option<&LastReply>) -> bool {
        let Some(at) = self.kept().stopped().await.get(session).and_then(Value::as_u64) else {
            return false;
        };
        let Some(last) = last else {
            return true;
        };
        if matches!(last.began.kind, BeganBy::Left | BeganBy::Word)
            || last.began.at.unwrap_or(0) <= at
        {
            return true;
        }
        self.kept().forget_stopped(session).await;
        false
    }

    /// Whether what a stopped session asks now is news: not if it went with its stop
    /// (`Began::ask_went_with_stop`). One set going since, or whose turn can't be read, asks anew
    /// and isn't stopped any more, as what's sent of a stopped one is dropped, though no turn of
    /// it has ended since to say so (11-29: a session's question to its bot sat unseen all night).
    /// (A finish is judged the other way where its turn can't be read, by `stays_stopped`: a turn
    /// ends after a stop too, but an ask comes only from a turn under way, and a stop ends that.)
    async fn asks_anew(&self, engine: &BotEngine, session: &str) -> bool {
        let Some(stop) = self.kept().stopped().await.get(session).and_then(Value::as_u64) else {
            return true;
        };
        let last = turns::last_reply(engine, session).await;
        if last.is_some_and(|last| last.began.ask_went_with_stop(stop)) {
            return false;
        }
        self.kept().forget_stopped(session).await;
        true
    }

    /// A session here; none for one that's gone, an error where that couldn't be read.
    async fn session(engine: &BotEngine, id: &str) -> Result<Option<Value>, ()> {
        let read = engine.session_here(id).await.map_err(drop)?;
        Ok(read.filter(|session| session["id"].is_string()))
    }

    /// As `session`, of one that did something just now: read again for a while where it can't be.
    async fn session_heard(&self, engine: &BotEngine, id: &str) -> Option<Value> {
        for tries in 0..READ_AGAIN {
            if let Ok(session) = Self::session(engine, id).await {
                return session;
            }
            if self.inner.over() {
                break;
            }
            tokio::time::sleep(Duration::from_secs(1 << tries)).await;
        }
        None
    }

    async fn at_work(engine: &BotEngine, id: &str) -> bool {
        engine.running_ids().await.contains(id)
    }

    /// What an event changes for the sessions' starters.
    async fn heard(&self, event: Arc<EngineEvent>) {
        let data = &event.data;
        let Some(id) = data["sessionID"]
            .as_str()
            .or(data["form"]["sessionID"].as_str())
        else {
            return;
        };
        // (What an MCP server asks is filed under no session.)
        if !EVENTS.contains(&event.kind.as_str()) || id == "global" {
            return;
        }
        let Some(engine) = self.work().list.engine().bot_engine() else {
            return;
        };
        if event.kind == "session.execution.succeeded" {
            let commands = self.work().background_commands.clone();
            let ended = id.to_owned();
            tokio::spawn(async move { commands.check_listeners(Some(&ended)).await; });
        }
        // A subagent's ask is its conversation's.
        let mut session = self.session_heard(&engine, id).await;
        for _ in 0..5 {
            let Some(parent) = session
                .as_ref()
                .and_then(|session| session["parentID"].as_str().map(str::to_owned))
            else {
                break;
            };
            session = self.session_heard(&engine, &parent).await;
        }
        let Some(session) = session else {
            return;
        };
        let kind = event.kind.as_str();
        let own = session["id"] == id;
        if !own && (kind.starts_with("session.execution") || kind == "session.inbox.delivered") {
            return;
        }
        let session_id = session["id"].as_str().unwrap_or_default().to_owned();
        let (starter, wakes) = (started_by(&session).map(str::to_owned), wakes_of(&session));
        let stopped = self.kept().stopped().await.contains_key(&session_id);
        if kind == "session.inbox.delivered" {
            self.work().report_letter_refusal(&session, data).await;
            return self
                .written_to(&engine, &session, starter.is_some(), stopped)
                .await;
        }
        // Its turn ended. Check what it read and left unanswered.
        if kind.starts_with("session.execution") && kind != "session.execution.started" {
            let (watcher, id) = (self.clone(), session_id.clone());
            tokio::spawn(async move { watcher.look_at_held(Some(&id)).await });
        }
        let bot = works_for(&session).map(str::to_owned);
        if let Some(bot) = &bot {
            self.work().records.note_changed(bot);
        }
        if matches!(
            kind,
            "permission.replied" | "form.replied" | "form.cancelled"
        ) {
            if let Some(ask) = data["requestID"].as_str().or(data["id"].as_str()) {
                self.kept().forget_ask(&session_id, ask).await;
            }
            return;
        }
        let ended = kind == "session.execution.succeeded" || kind == "session.execution.failed";
        // Only a summary it was asked for: not news, and not its work finishing. One that failed
        // says only that, whichever way its run ended.
        if ended {
            let rows = turns::newest(&engine, &session_id, 6)
                .await
                .unwrap_or_default();
            if let Some(summary) = turns::summary_row_at_end(&rows) {
                if summary["status"] == "failed" {
                    if let Some(starter) = starter.as_deref().filter(|_| {
                        wakes.contains(&"finished") && !is_archived(&session) && !stopped
                    }) {
                        let error = error_of(&data["error"], None)
                            .or_else(|| error_of(&summary["error"], None));
                        let line = self.work().not_summarized_line(
                            &session,
                            error.as_ref().map(|error| error.message.as_str()),
                        );
                        self.tell(starter, line, None).await;
                    }
                    let _ = self.settle(&session_id).await;
                    return;
                }
                if summary["status"] == "completed" && kind == "session.execution.succeeded" {
                    let _ = self.settle(&session_id).await;
                    return;
                }
            }
        }
        let wanted = if ended {
            "finished"
        } else if kind.ends_with(".asked") || kind == "form.created" {
            "asks"
        } else {
            ""
        };
        if kind == "session.execution.succeeded"
            && (starter.is_none() || !wakes.contains(&"finished"))
        {
            // Quiet to its starter, but still its bot's to see, once it's really done.
            if let Some(bot) = bot {
                self.finished_quietly(&session, &bot).await;
            }
            return;
        }
        let Some(starter) = starter.filter(|_| !wanted.is_empty() && wakes.contains(&wanted))
        else {
            return;
        };
        match kind {
            "session.execution.succeeded" => self.finish(&engine, &session, &starter, None).await,
            "session.execution.failed" => {
                let last = turns::last_reply(&engine, &session_id).await;
                self.failed(&engine, &session, &starter, &data["error"], last.as_ref()).await
            }
            _ => {
                // From one put away, nothing; from one stopped, only what didn't go with its stop.
                if is_archived(&session) {
                    return;
                }
                if stopped && !self.asks_anew(&engine, &session_id).await {
                    let ask = if kind == "form.created" && data["form"].is_object() {
                        data["form"]["id"].as_str()
                    } else {
                        data["id"].as_str()
                    };
                    self.kept()
                        .suppress_ask_news(&session_id, ask.map(str::to_owned).into_iter()).await;
                    return;
                }
                // Name it against the same set list_sessions and answer_ask see. A reply
                // may already have overtaken the event.
                if let Some(open) = open_asks::current(&engine, &session_id).await {
                    let asks = open.iter().map(|item| (Some(item.ask.id().to_owned()), item.line(self.work(), &session))).collect();
                    self.tell_asks_once(&session_id, &starter, asks).await;
                }
            }
        }
    }

    /// Each of `asks` (its id, and its line) of `session` that `starter` hasn't been told, told
    /// (`Kept::tell_asks`).
    async fn tell_asks_once(&self, session: &str, starter: &str, asks: Vec<(Option<String>, String)>) {
        if self
            .kept()
            .tell_asks(session, starter, asks, self.noted_from()).await
        {
            let (watcher, starter) = (self.clone(), starter.to_owned());
            tokio::spawn(async move { watcher.send(&starter).await; });
        }
    }

    /// Something written to a session of someone's that was stopped or put away, in its
    /// conversation by now. What it left running ending stops there, as that began no turn anyone
    /// wanted; anything else goes on, and a stopped one is no longer stopped.
    async fn written_to(&self, engine: &BotEngine, session: &Value, started: bool, stopped: bool) {
        if !started || (!stopped && !is_archived(session)) {
            return;
        }
        let id = session["id"].as_str().unwrap_or_default();
        let Some(began) = turns::last_reply(engine, id)
            .await
            .filter(|began| began.under_way)
        else {
            return;
        };
        if stopped && !self.stays_stopped(id, Some(&began)).await {
            return;
        }
        if began.began.kind == BeganBy::Left || (stopped && began.began.kind == BeganBy::Word) {
            engine.interrupt(id).await;
        }
    }

    /// A turn of a session someone started ended well. Its starter hears of each request of theirs
    /// (`turns::Request`) as its first turn ends, with what still runs then, and once more, with
    /// all it said since, at the first end with nothing left running (`due`).
    async fn finish(
        &self,
        engine: &BotEngine,
        session: &Value,
        starter: &str,
        known: Option<LastReply>,
    ) {
        let id = session["id"].as_str().unwrap_or_default();
        let gate = self.finish_gate(id);
        {
            // (What was read before another look was done with may be behind what that one told.)
            let (_one, known) = match gate.try_lock() {
                Ok(one) => (one, known),
                Err(_) => (gate.lock().await, None),
            };
            let known = match known {
                Some(known) => Some(known),
                None => turns::last_reply(engine, id).await,
            };
            // (A request the starter followed with another is told first, each on its own.)
            let known = self.finish_earlier_ones(engine, session, starter, known).await;
            self.finish_now(engine, session, starter, known).await;
        }
        self.finish_gate_done(id, gate);
    }

    /// The gate one look at `id`'s finish at a time goes through.
    fn finish_gate(&self, id: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut finishing = self.inner.finishing.lock().expect("finishing");
        finishing.entry(id.to_owned()).or_default().clone()
    }

    fn finish_gate_done(&self, id: &str, gate: Arc<tokio::sync::Mutex<()>>) {
        drop(gate);
        let mut finishing = self.inner.finishing.lock().expect("finishing");
        if finishing.get(id).is_some_and(|gate| Arc::strong_count(gate) == 1) {
            finishing.remove(id);
        }
    }

    /// Each request the starter followed with another, told on its own (`finish_earlier`), within
    /// the session's finish gate. `known` back, where none was told.
    async fn finish_earlier_ones(
        &self,
        engine: &BotEngine,
        session: &Value,
        starter: &str,
        known: Option<LastReply>,
    ) -> Option<LastReply> {
        self.finish_over(engine, session, starter, known.as_ref()).await;
        let mut known = known;
        let mut earlier = 0;
        while earlier < EARLIER_MOST
            && self
                .finish_earlier(engine, session, starter, known.clone())
                .await
        {
            known = None;
            earlier += 1;
        }
        known
    }

    /// Before a failure is told: each request the starter followed with another, told on its own
    /// first, where the turn that failed is the latest (one that failed before the next request's
    /// turn began is that request's: the next is under way). Within the session's finish gate.
    async fn finish_earlier_before_failure(
        &self,
        engine: &BotEngine,
        session: &Value,
        starter: &str,
        last: Option<&LastReply>,
    ) {
        if last.is_none_or(|last| last.under_way) {
            return;
        }
        self.finish_earlier_ones(engine, session, starter, last.cloned()).await;
    }

    /// A request told of whose time was up before the latest turn began, though what it left running
    /// runs on: over, with what it said by then where that wasn't told yet. The turn isn't its own.
    async fn finish_over(&self, engine: &BotEngine, session: &Value, starter: &str, last: Option<&LastReply>) {
        let id = session["id"].as_str().unwrap_or_default();
        let was = self.kept().session_told(id).await;
        // (Paused at a limit, it goes on with the request however long after.)
        let paused = was.failure.as_deref() == Some(LIMIT_PAUSE);
        let Some(last) = last.filter(|_| was.open.is_some() && !paused && !is_archived(session)) else {
            return;
        };
        let Some(request) = turns::said_by(engine, id, starter, last, &was).await else {
            return;
        };
        let said = request.report();
        let note = Note::answering(Some(request));
        match said {
            Some(said) => {
                let line = self.work().finished_line(session, Some(said), &[]);
                let ended = Self::over_at(note.through.as_ref().map(|end| end.at), true);
                self.tell_report(session, starter, line, note, ended).await;
            }
            None => self.note_told(id, note).await,
        }
    }

    /// A request of the starter's that it followed with another, written after that one's turn had
    /// ended (`turns::Request::earlier`): told on its own, with its own report, where its finish
    /// isn't waiting already on a scheduled wake-up.
    /// (Held, they stay one request, told as the last of them ends, as they always were.) Whether
    /// it was told.
    async fn finish_earlier(
        &self,
        engine: &BotEngine,
        session: &Value,
        starter: &str,
        known: Option<LastReply>,
    ) -> bool {
        let id = session["id"].as_str().unwrap_or_default();
        let last = match known {
            Some(known) => Some(known),
            None => turns::last_reply(engine, id).await,
        };
        if is_archived(session) || self.stays_stopped(id, last.as_ref()).await {
            return false;
        }
        let was = self.kept().session_told(id).await;
        let Some(last) = last else {
            return false;
        };
        let held = self.kept().waited(id).await.is_some();
        let request = turns::request_of(engine, id, starter, &last, &was, held).await;
        let Some(earlier) = request.ok().flatten().and_then(|request| request.earlier) else {
            return false;
        };
        // A message queued during a limit pause continues the unfinished work.
        if was.failure.as_deref() == Some(LIMIT_PAUSE) {
            return false;
        }
        // A finish already waiting on a continuation belongs to the earlier request.
        let held_then = held
            && !earlier.turns.first().is_some_and(|turn| turn.left);
        if held_then {
            return false;
        }
        if self.own_wake_holds(id, earlier.at).await {
            return false;
        }
        let running = background::Running::left_by(engine, id).await;
        let words = running.as_ref().map(|work| work.words()).unwrap_or_default();
        let line = self.work().finished_line(session, earlier.report(), &words);
        let open = running.as_ref().map(|running| earlier.told_with(running));
        let ended = Self::over_at(earlier.last_end.as_ref().map(|end| end.at), true);
        self.tell_report(session, starter, line, Note::told_of(Some(*earlier), open), ended).await;
        true
    }

    async fn finish_now(
        &self,
        engine: &BotEngine,
        session: &Value,
        starter: &str,
        known: Option<LastReply>,
    ) {
        let id = session["id"].as_str().unwrap_or_default();
        let mut last = match known {
            Some(known) => Some(known),
            None => turns::last_reply(engine, id).await,
        };
        let reply = last.as_ref().and_then(|last| last.id.clone());
        let only = |reply| Note {
            reply,
            ..Note::default()
        };
        let waited = self.kept().waited(id).await;
        let was = self.kept().session_told(id).await;
        // (Archived with something its starter still waits for, it's told of below.)
        let nothing_waits = is_archived(session) && waited.is_none() && was.open.is_none();
        if nothing_waits || self.stays_stopped(id, last.as_ref()).await {
            self.kept().let_go_of(id).await;
            return self.note_told(id, only(reply)).await;
        }
        // Its request still to be told of; or, with none of the starter's to be found, a finish that
        // was already waiting (it isn't left unsaid). Anything else is told nothing.
        let request = match &last {
            Some(read) => {
                let request = turns::request_of(engine, id, starter, read, &was, waited.is_some()).await;
                // (Not read as far back as that goes: unread.)
                request.unwrap_or_else(|()| {
                    last = None;
                    None
                })
            }
            None => None,
        };
        // COMPAT(2027-03-11): Up to where an older box told it, noted before anything newer is.
        // Goes when all supported peers, clients and rollback releases use the replacement.
        if let Some(from) = request.as_ref().and_then(|request| request.from.clone()) {
            self.note_told(id, Note { through: Some(from), ..Note::default() }).await;
        }
        // Its conversation unread (the engine slow), or a turn under way that has its request's
        // message but no end yet: told as that turn ends, and looked at again meanwhile. One
        // unread for long is told without its report rather than not at all. A turn under way
        // that isn't an unanswered request (self-started or the user's own) has no finish waiting.
        let unread_long = self.long(id, Delay::Unread, last.is_none()) && waited.is_some() && was.open.is_none();
        let under_way = last.as_ref().is_some_and(|last| last.under_way)
            || request.as_ref().is_some_and(|request| !request.ended);
        if (last.is_none() && !unread_long) || (under_way && (request.is_some() || waited.is_some())) {
            if !Self::at_work(engine, id).await || waited.is_some() {
                let since = waited.as_ref().map_or(now(), |waited| waited.at);
                let (asked, order) = match (&waited, &request) {
                    (Some(waited), _) => (waited.asked, waited.asked_order.clone()),
                    (None, Some(request)) => (request.at, request.order.clone()),
                    (None, None) => (None, None),
                };
                self.wait_for(id, since, asked, order).await;
            }
            return;
        }
        if is_archived(session) {
            // (Nothing more may come of it, so nothing is waited for.)
            let said = request.as_ref().and_then(Request::report);
            let note = Note { reply, ..Note::answering(request) };
            self.kept().close(id).await;
            if said.is_none() && was.open.is_none() {
                self.kept().let_go_of(id).await;
                return self.note_told(id, note).await;
            }
            let said = [said.as_deref().unwrap_or_default(), ARCHIVED].join("\n").trim_start().to_owned();
            let line = self.work().finished_line(session, Some(said), &[]);
            let ended = Self::over_at(note.through.as_ref().map(|end| end.at), true);
            return self.tell_report(session, starter, line, note, ended).await;
        }
        // A background completion doesn't finish work paused at a limit.
        if was.failure.as_deref() == Some(LIMIT_PAUSE)
            && last.as_ref().is_some_and(|last| last.began.kind == BeganBy::Left)
        {
            return self.note_told(id, only(reply)).await;
        }
        if request.is_none() && waited.is_none() {
            // (None of its starter's: dealt with.)
            let through = last.and_then(|last| last.end);
            return self.note_told(id, Note { through, ..only(reply) }).await;
        }
        let (asked, order) = match (&waited, &request) {
            (Some(waited), _) => (waited.asked, waited.asked_order.clone()),
            (None, Some(request)) => (request.at, request.order.clone()),
            (None, None) => (None, None),
        };
        // A scheduled continuation is part of the request.
        let since = waited.as_ref().map_or(now(), |waited| waited.at);
        if !unread_long && self.own_wake_holds(id, asked).await {
            return self.wait_for(id, since, asked, order).await;
        }
        let running = background::Running::left_by(engine, id).await;
        // Something it left running ended, as its turn did or since: what it says of that is still to
        // come.
        let wakes = !unread_long && self.work().background_commands.wake_comes(self.work().list.engine(), id).await;
        let completes = wakes || running.is_none() && !unread_long && engine.completion_waits(id);
        let for_long = self.long(id, Delay::Completion, completes);
        let end = request.as_ref().and_then(|request| request.last_end.as_ref()).map(|end| end.at);
        if completes && !for_long {
            self.inner.held_at.lock().expect("held at").insert(id.to_owned(), end);
            self.wait_for(id, since, asked, order).await;
            // (A wake-up may come to nothing, and no turn's end says so.)
            if wakes {
                self.settle_in(id, WAKE_LOOK);
            }
            return;
        }
        let open = was.open.as_ref();
        // (Told of as its turn failed, and no turn of it ended since: nothing to say.)
        if open.is_some_and(|open| open.until.is_none())
            && request.as_ref().is_some_and(|request| request.last_end.is_none() && request.report().is_none())
        {
            self.kept().let_go_of(id).await;
            return;
        }
        // (A turn the user had with it is theirs: it's told of only as the request's end.)
        let began = last.as_ref().map(|last| &last.began);
        if let Some(request) = &request {
            match self.due(engine, id, request, open, running.as_ref(), began, waited.is_some()).await {
                Due::Now => {}
                Due::At(at) => {
                    let after = Duration::from_millis(at.saturating_sub(now()));
                    let open = match open {
                        Some(open) => {
                            self.kept().let_go_of(id).await;
                            self.look_at_open(id, after);
                            // (What it left running since counts from when that began.)
                            let until = running.as_ref().map(|running| running.until()).max(open.until);
                            Some(told::Open { until, ..open.clone() })
                        }
                        None => {
                            self.wait_for(id, since, asked, order).await;
                            self.settle_in(id, after);
                            None
                        }
                    };
                    return self.note_told(id, Note { open, ..only(reply) }).await;
                }
                Due::Never => {
                    let answered = Note { reply, ..Note::answering(Some(request.clone())) };
                    return self.note_told(id, answered).await;
                }
            }
        }
        self.inner.over_since.lock().expect("over since").remove(id);
        let started = now().saturating_sub(self.inner.started.elapsed().as_millis() as u64);
        let held = self.inner.held_at.lock().expect("held at").remove(id).is_some()
            || waited.as_ref().is_some_and(|waited| waited.at < started)
            || open.is_some();
        let ended = Self::over_at(end, held);
        self.inner.delays.lock().expect("delays").retain(|(session, _), _| session != id);
        // (Nothing of its starter's stays open after what it did by itself, so no more is promised.)
        let asked_for = request.as_ref().is_none_or(|request| !request.by_itself);
        let running = running.filter(|_| asked_for);
        let words = running.as_ref().map(|work| work.words()).unwrap_or_default();
        let report = match &request {
            Some(request) => request
                .report()
                .or_else(|| open.and_then(|open| open.at).map(|_| due::NOTHING_MORE.to_owned())),
            // (Read, and nothing of it is to be told: the person's own turn since, say.)
            None if last.is_some() => {
                self.kept().let_go_of(id).await;
                let through = last.and_then(|last| last.end);
                return self.note_told(id, Note { through, ..only(reply) }).await;
            }
            None => None,
        };
        let report = match last.as_ref().is_some_and(LastReply::cut_short) {
            true => Some([report.as_deref().unwrap_or_default(), CUT_SHORT].join("\n").trim_start().to_owned()),
            false => report,
        };
        let line = self.work().finished_line(session, report, &words);
        let open = request.as_ref().zip(running.as_ref()).map(|(request, running)| request.told_with(running));
        let through = last.and_then(|last| last.end);
        let note = Note::told_of(request, open);
        let through = note.through.clone().or(through);
        self.tell_report(session, starter, line, Note { reply, through, ..note }, ended).await;
    }

    /// Whether `delay` has put off the finish of `session` for too long. `on`: whether it still does.
    fn long(&self, session: &str, delay: Delay, on: bool) -> bool {
        let mut delays = self.inner.delays.lock().expect("delays");
        let of = (session.to_owned(), delay);
        if !on {
            delays.remove(&of);
            return false;
        }
        delays.entry(of).or_insert_with(tokio::time::Instant::now).elapsed() > UNREAD_MOST
    }

    /// Whether a wake-up `session` scheduled for itself within its request, asked at `asked`, holds
    /// its finish (`held::wake_holds`, `held::wakes_sent`).
    async fn own_wake_holds(&self, session: &str, asked: Option<u64>) -> bool {
        let places = self.work().list.wakes().places();
        let all = places.place_of(session)
            .and_then(|place| place.map_or(Ok(None), |place| places.database.read(|tables| tables.all(&place.id))));
        let for_long = self.long(session, Delay::Wakes, all.is_err());
        let all = match all {
            Ok(all) => all.unwrap_or_default(),
            // (It may have one: looked at again.)
            Err(_) => return !for_long,
        };
        if held::wake_holds(&all, asked, now()) {
            return true;
        }
        let sent = held::wakes_sent(&all, asked, now());
        let Some(engine) = self.work().list.engine().agents_wake_engine().filter(|_| !sent.is_empty()) else {
            return false;
        };
        for (occurrence, to) in sent {
            if engine.wake_waits(&to, &occurrence).await {
                return true;
            }
        }
        false
    }

    /// A turn that failed: why, told to who started it, once; one at its account or its limit holds
    /// that model back.
    async fn failed(
        &self,
        engine: &BotEngine,
        session: &Value,
        starter: &str,
        error: &Value,
        last: Option<&LastReply>,
    ) {
        let id = session["id"].as_str().unwrap_or_default();
        let gate = self.finish_gate(id);
        {
            let _one = gate.lock().await;
            self.failed_now(engine, session, starter, error, last).await;
        }
        self.finish_gate_done(id, gate);
    }

    async fn failed_now(
        &self,
        engine: &BotEngine,
        session: &Value,
        starter: &str,
        error: &Value,
        last: Option<&LastReply>,
    ) {
        let id = session["id"].as_str().unwrap_or_default();
        let at = now();
        let reply = last.and_then(|last| last.id.clone());
        let turn = last.and_then(|last| last.turn.clone());
        let noted = |reply, turn| Note {
            reply,
            turn,
            ..Note::default()
        };
        let waits = self.kept().waited(id).await.is_some() || self.kept().session_told(id).await.open.is_some();
        if is_archived(session) && !waits || self.stays_stopped(id, last).await {
            self.kept().let_go_of(id).await;
            return self.note_told(id, noted(reply, turn)).await;
        }
        // (One the user started, writing to it: theirs to see, as its answer would be.)
        if last
            .is_some_and(|last| last.began.kind == BeganBy::You)
        {
            self.note_told(id, noted(reply, turn)).await;
            // (What was to be told before it still is.)
            self.settle_in(id, WAKE_LOOK);
            if self.kept().session_told(id).await.open.is_some() {
                self.look_at_open(id, WAKE_LOOK);
            }
            return;
        }
        // The same failure again, in a turn no one asked for (a timer's), or at the same limit
        // whoever asked (tried again at it, #5748): told once.
        let resume = engine.limit_resume(id, error).await;
        // (Nothing to say yet: what it was asked is still being worked on.)
        if matches!(resume, Some(kuvo_engine::LimitResume::WentOn)) {
            return self.note_told(id, noted(reply, turn)).await;
        }
        let error = error_of(error, last.and_then(|last| last.turn_at));
        // (A limit's words change with its reset: any limit is the same failure as another.)
        let limit = error.as_ref().is_some_and(|error| error.limit.is_some() || error.kind == "limit");
        let failure = match &error {
            _ if resume.is_some() => LIMIT_PAUSE.to_owned(),
            Some(_) if limit => LIMIT_FAILURE.to_owned(),
            Some(error) => error.message.clone(),
            None => String::new(),
        };
        let unasked = last
            .is_some_and(|last| last.began.kind != BeganBy::Asked);
        if !failure.is_empty()
            && (unasked || limit || resume.is_some())
            && self.kept().session_told(id).await.failure.as_deref() == Some(failure.as_str())
        {
            if resume.is_some() {
                return self.note_told(id, noted(reply, turn)).await;
            }
            let open = self.open_after_failure(engine, id, starter, last).await;
            return self.note_told(id, Note { open, ..noted(reply, turn) }).await;
        }
        // (A request of the starter's before the one that failed, done before it began: its own
        // report first.)
        self.finish_earlier_before_failure(engine, session, starter, last)
            .await;
        // (With what it said before that, as it may never go on. At a limit it goes on by itself.)
        let was = self.kept().session_told(id).await;
        let request = match last.filter(|_| resume.is_none()) {
            Some(last) => {
                let held = self.kept().waited(id).await.is_some();
                turns::request_of(engine, id, starter, last, &was, held).await.ok().flatten()
            }
            None => None,
        };
        let said = request.as_ref().and_then(Request::report);
        let line = self.failure_line_of(engine, session, error, resume.as_ref()).await;
        self.kept().let_go_of(id).await;
        let ended = last.and_then(|last| last.end.as_ref()).map(|end| end.at);
        self.tell(starter, lines::said_before(line, said.as_deref()), ended).await;
        if resume.is_some() {
            // Neither a request ID nor a finish time: even a first request stays unanswered.
            return self.note_told(id, Note { failure: Some(failure), ..noted(reply, turn) }).await;
        }
        // (Its failure doesn't answer the request it worked on: once it goes on, whoever set it
        // going, that's finished with its report.)
        let through = request.as_ref().and_then(|request| request.last_end.clone());
        let open = request.filter(|request| !request.by_itself).map(|request| request.failed(was.open.as_ref()));
        self.note_told(
            id,
            Note {
                at: Some(at),
                failure: Some(failure),
                through,
                open,
                ..noted(reply, turn)
            },
        ).await;
    }

    /// The request of `starter`'s that `session` works on now, as its conversation `last` says,
    /// still to finish though its turn failed; none for one answered already.
    async fn open_after_failure(
        &self,
        engine: &BotEngine,
        session: &str,
        starter: &str,
        last: Option<&LastReply>,
    ) -> Option<told::Open> {
        let was = self.kept().session_told(session).await;
        let request = turns::request_of(engine, session, starter, last?, &was, false).await.ok()??;
        // (What it did by itself is told on its own each time.)
        (!request.by_itself).then(|| request.failed(was.open.as_ref()))
    }

    /// A failed session's line: why, in its engine's words (the event's own, else read from its
    /// conversation); one at its account or its limit holds that model back, and says so.
    async fn failure_line_of(
        &self,
        engine: &BotEngine,
        session: &Value,
        error: Option<super::unanswering::TurnError>,
        resume: Option<&kuvo_engine::LimitResume>,
    ) -> String {
        let id = session["id"].as_str().unwrap_or_default();
        let error = match error {
            Some(error) => Some(error),
            None => {
                let rows = turns::newest(engine, id, 5).await.unwrap_or_default();
                let end = turns::last_turn_end(&rows).filter(|end| end["outcome"] == "failed");
                end.map(|end| {
                    let at = end["time"]["created"].as_f64().map(|at| at as u64);
                    let none = super::unanswering::TurnError {
                        kind: String::new(),
                        message: String::new(),
                        at: None,
                        limit: None,
                    };
                    error_of(&end["error"], at).unwrap_or(none)
                })
            }
        };
        let model = &session["model"];
        let held = match (&error, model["providerID"].as_str(), model["id"].as_str()) {
            (Some(error), Some(provider), Some(model)) => {
                let model = ModelRef::new(provider, model);
                self.work()
                    .unanswering
                    .failed_on(engine, &model, error)
                    .await
            }
            _ => None,
        };
        if let Some(resume) = resume {
            return self.work().paused_line(session, resume);
        }
        let held = held.map(|held| hold_words(&held, &self.work().home));
        let why = error.as_ref().map(|error| error.message.as_str());
        self.work().failed_line(session, why, held)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // #5632: a bot you stopped, an ask waiting there unread: another session's finish, which goes
    // out with that ask, waits as it would alone.
    #[test]
    fn an_ask_waiting_unread_sets_no_stopped_bot_going() {
        let ask = ["[Session asks] \"A\" in app (address ses_a)".to_owned()];
        let done = ["[Session finished] \"B\" in app (address ses_b)".to_owned()];
        assert!(!steers(&done, &ask, true));
        assert!(steers(&done, &ask, false), "an open ask isn't put behind the turn");
        assert!(steers(&ask, &done, true), "a new ask goes at once, as it did");
        assert!(!steers(&done, &done, false));
    }
}
