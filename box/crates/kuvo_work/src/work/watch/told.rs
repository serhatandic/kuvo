//! What the work watcher keeps in `run/work`: what waits to be told each conversation
//! (`wakes.json`, gathered until it's sent, so none is lost to the box starting again), what each
//! followed session's starter was told and when the box last heard of any (`told.json`), and which
//! sessions you stopped (`stopped.json`). Each under its lock, shared with the TS box.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

use kuvo_os::threads::Lane;
use kuvo_store::locks::{OnBusy, StaleLock};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

/// What waits to be told a conversation: its lines, whether one is an ask (read at its next step,
/// not after its turn), and since when (ms). `tried`: its first lines went once already under this
/// id, the answer lost, so they go again alone under the same id, which a conversation takes once.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Waiting {
    pub lines: Vec<String>,
    pub asks: bool,
    pub since: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tried: Option<Tried>,
    /// The actual asks behind the gathered lines, kept across retries.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty", rename = "askLines")]
    pub ask_lines: BTreeMap<String, AskLine>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AskLine {
    pub session: String,
    pub ask: String,
}

/// A message of its sessions' news sent to a conversation, which may still wait there unread: its
/// id, its lines and the asks behind them. The next news, while it waits, goes in its place with
/// its lines, and it's taken back (#5632). `replaces`: those it went in place of itself that may
/// still wait, to be taken back without saying their lines again.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Unread {
    pub id: String,
    pub lines: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty", rename = "askLines")]
    pub ask_lines: BTreeMap<String, AskLine>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub replaces: Vec<String>,
}

// How many messages sent to one conversation are kept, which may still wait there unread.
const UNREAD_KEPT: usize = 40;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Tried {
    pub id: String,
    pub lines: usize,
    pub asks: bool,
    /// The news it goes in place of, taken back once it's sent, and how many of its first lines
    /// are that news's.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub replaces: Vec<String>,
    #[serde(default, skip_serializing_if = "is_none")]
    pub folded: usize,
}

fn is_none(lines: &usize) -> bool {
    *lines == 0
}

/// COMPAT(2027-03-11): What a starter was told of one session: its last reply, the asks told, when its finish was told,
/// its newest message as a failed turn was told, why its last failed turn failed, and the request
/// of the starter's that was answered (`turns::Request`, its message's id). (Older boxes kept what
/// a reply said, whether it was told early and how far it had been read: no longer read.)
/// Goes when all supported peers, clients and rollback releases use the replacement.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SessionTold {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub asks: Vec<String>,
    /// News message IDs for the exact asks told to the starter.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty", rename = "askNews")]
    pub ask_news: BTreeMap<String, String>,
    /// Asks queued for news by this watcher, but not yet assigned a message ID.
    #[serde(default, skip_serializing_if = "Vec::is_empty", rename = "askNewsPending")]
    pub ask_news_pending: Vec<String>,
    /// Asks from a stopped turn that the watcher must not report as news.
    #[serde(default, skip_serializing_if = "Vec::is_empty", rename = "askNewsSuppressed")]
    pub ask_news_suppressed: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<String>,
    /// The user's late answer that re-opened `request` (its message's id), when its finish was
    /// told once more (`turns::Request`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reopened: Option<String>,
    /// When `request` was first written, and when it was first answered: what was asked between
    /// them was asked within it, and a late answer to that re-opens it.
    #[serde(default, rename = "requestAt", skip_serializing_if = "Option::is_none")]
    pub request_at: Option<u64>,
    #[serde(default, rename = "requestTold", skip_serializing_if = "Option::is_none")]
    pub request_told: Option<u64>,
    /// The request that was told of and is still to finish: what it left running goes on, or its
    /// turn failed. None once its final report, or a stop, answered it. (An older box drops it and
    /// takes the request for one not told of yet; a request one marked answered while its work went
    /// on stays answered.)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open: Option<Open>,
}

/// A request its starter heard of that isn't finished (`SessionTold::open`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Open {
    /// The newest of the starter's messages it was told of with (its id), and when the first one
    /// not answered yet was written.
    pub request: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<u64>,
    /// The turn's end the last report went up to: what's said after it is still to be sent. None
    /// while only a failure was told.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upto: Option<String>,
    /// When the last report was sent, or the first failure.
    pub at: u64,
}

impl SessionTold {
    /// Whether `ask` was told already (one with no id never is).
    pub fn told_ask(&self, ask: Option<&str>) -> bool {
        ask.is_some_and(|ask| self.asks.iter().any(|each| each == ask))
    }

    /// COMPAT(2027-03-11): Whether the starter's request (its message's id, and when it was written) was answered:
    /// its finish, or its failure, told. `held`: a finish of it waits on what the session left
    /// running. As an older box kept it (no request noted), a finish or failure told since the
    /// request was written answered it, unless one waits now.
    /// Goes when all supported peers, clients and rollback releases use the replacement.
    pub fn answered(&self, request: &str, asked: Option<u64>, held: bool) -> bool {
        // (While one told of is still to finish, when it was told says nothing of another.)
        if let Some(open) = &self.open {
            return open.request != request && self.request.as_deref() == Some(request);
        }
        match &self.request {
            Some(told) => told == request,
            None => {
                !held
                    && self
                        .at
                        .is_some_and(|at| asked.is_none_or(|asked| at >= asked))
            }
        }
    }
}

/// What's noted of a session as it's told (each field only where it's given).
#[derive(Default)]
pub struct Note {
    pub reply: Option<String>,
    pub ask: Option<String>,
    pub at: Option<u64>,
    pub turn: Option<String>,
    pub failure: Option<String>,
    pub request: Option<String>,
    pub reopened: Option<String>,
    pub request_at: Option<u64>,
    /// Its request told of, and still to finish.
    pub open: Option<Open>,
}

impl Note {
    /// What telling of `request` notes: still to finish as `open` says, or answered.
    pub fn told_of(request: Option<super::turns::Request>, open: Option<Open>) -> Self {
        match open {
            Some(open) => Self { open: Some(open), ..Self::default() },
            None => Self::answering(request),
        }
    }

    /// What answering `request` notes: its id, when it was written, and the late answer that
    /// re-opened it.
    pub fn answering(request: Option<super::turns::Request>) -> Self {
        let Some(request) = request else {
            return Self::default();
        };
        Self {
            request_at: request.at.filter(|_| request.reopened.is_none()),
            request: Some(request.id),
            reopened: request.reopened,
            ..Self::default()
        }
    }
}

/// The engine's place, as `told.json` names it: its time is `since`; the others' are in `sinces`.
pub const ENGINE: &str = "engine";
const OTHERS: &[&str] = &["bridge"];
const KEPT: usize = 400;

/// The oldest let go of, past the latest few hundred.
fn drop_oldest(kept: &mut Map<String, Value>) {
    let over = kept.len().saturating_sub(KEPT);
    let oldest: Vec<String> = kept.keys().take(over).cloned().collect();
    for key in oldest {
        kept.shift_remove(&key);
    }
}

pub use kuvo_store::now_ms_u64 as now;

fn read(file: &std::path::Path) -> Option<Value> {
    kuvo_store::files::text_of(file).and_then(|text| serde_json::from_str(&text).ok())
}

/// Which turns' ends (by their place in the turns' order, `kuvo_agents::sequence`) the watcher
/// has heard and finished with: until where it's done with every one, kept in `told.json` as
/// `heard` for the look back after a restart to start from.
#[derive(Debug, Default)]
pub struct Hearing {
    /// The last end it heard in order (or that was said before it began listening).
    last: Option<u64>,
    /// Those heard and still being looked at.
    under_way: BTreeSet<u64>,
    /// Some went unheard after this: not done with past it until a look back has looked at them.
    limit: Option<u64>,
    /// How many times some went unheard.
    gaps: u64,
}

impl Hearing {
    /// Listening from after `sequence`.
    pub fn begin(&mut self, sequence: u64) {
        self.last = Some(self.last.map_or(sequence, |last| last.max(sequence)));
    }

    /// An end heard, to be looked at.
    pub fn heard(&mut self, sequence: u64) {
        self.begin(sequence);
        self.under_way.insert(sequence);
    }

    pub fn done(&mut self, sequence: u64) {
        self.under_way.remove(&sequence);
    }

    /// Some went unheard after `heard` (the last end heard in order).
    pub fn missed(&mut self, heard: u64) {
        self.limit = Some(self.limit.map_or(heard, |limit| limit.min(heard)));
        self.gaps += 1;
    }

    /// Which gap the last was, for a look back starting now.
    pub fn gaps(&self) -> u64 {
        self.gaps
    }

    /// A look back that started after gap `gaps` looked at everything: done with what went unheard,
    /// unless more did since it started. Whether it was the last.
    pub fn looked(&mut self, gaps: u64) -> bool {
        let last = self.gaps == gaps;
        if last {
            self.limit = None;
        }
        last
    }

    /// Until where every end heard has been looked at: before the first still under way, and not
    /// past what went unheard and isn't looked at yet.
    pub fn done_until(&self) -> Option<u64> {
        let last = self.last?;
        let done = self.under_way.first().map_or(last, |first| first.saturating_sub(1).min(last));
        Some(self.limit.map_or(done, |limit| done.min(limit)))
    }
}

/// COMPAT(2027-03-11): Until where in the turns' order `told` has heard of every end: none before a look back set it,
/// or once another box (an older release) moved `since` on without it.
/// Goes when all supported peers, clients and rollback releases use the replacement.
pub fn heard_of(told: &Value) -> Option<u64> {
    told["heard"].as_u64().filter(|_| told["heardSince"] == told["since"])
}

/// The news sent to a conversation before that it hasn't read, to go with its next: the lines and
/// the asks behind them, the messages to take back, and those it has read, to forget.
#[derive(Debug, Default)]
pub struct Folded {
    pub lines: Vec<String>,
    pub ask_lines: BTreeMap<String, AskLine>,
    pub replaces: Vec<String>,
    pub read: Vec<String>,
}

impl Folded {
    /// From what was sent (`unread`) and what still waits there (whether it's queued: one on its
    /// way to the agent is left to it), without the asks answered since (`open`).
    pub fn of(unread: Vec<Unread>, waits: &HashMap<String, bool>, open: impl Fn(&AskLine) -> bool) -> Self {
        let mut folded = Self::default();
        for sent in unread {
            let still = waits.get(&sent.id) == Some(&true);
            let ids = [sent.replaces, vec![sent.id.clone()]].concat();
            if !ids.iter().any(|id| waits.contains_key(id)) {
                folded.read.push(sent.id);
                continue;
            }
            for id in ids {
                if waits.get(&id) == Some(&true) && !folded.replaces.contains(&id) {
                    folded.replaces.push(id);
                }
            }
            for line in sent.lines.into_iter().filter(|_| still) {
                match sent.ask_lines.get(&line) {
                    Some(ask) if !open(ask) => continue,
                    Some(ask) => drop(folded.ask_lines.insert(line.clone(), ask.clone())),
                    None => {}
                }
                folded.lines.push(line);
            }
        }
        folded
    }
}

/// The watcher's files.
#[derive(Clone)]
pub struct Kept {
    folder: PathBuf,
    /// The watcher's own: none heard for another's.
    pub hearing: Arc<Mutex<Hearing>>,
}

static IO: Lane = Lane::new("kuvo-work-told");

/// The resident has stopped its tasks and still owns the home. Finish any
/// outstanding file work before another resident or the wipe takes it over.
pub fn shutdown() {
    IO.shutdown();
}

impl Kept {
    pub fn new(run: &std::path::Path) -> Self {
        Self {
            folder: run.join("work"),
            hearing: Arc::default(),
        }
    }

    /// Run file work on the watcher's own lane so the async runtime never waits on locks or
    /// whole-file reads and rewrites.
    async fn io<T: Send + 'static>(&self, work: impl FnOnce(Kept) -> T + Send + 'static) -> T {
        let kept = self.clone();
        match IO.run(move || work(kept)).await {
            Ok(value) => value,
            Err(error) => panic!("work watcher files stopped: {error}"),
        }
    }

    /// Each accepted change runs once, in order, even on disconnect. Reads
    /// and especially take_waiting need a recipient and stay on cancellable io.
    async fn save<T: Send + 'static>(&self, work: impl FnOnce(Kept) -> T + Send + 'static) -> T {
        let kept = self.clone();
        IO.run_to_end(move || work(kept)).await.expect("work watcher files stopped")
    }

    fn locked<T>(&self, lock: &str, change: impl FnOnce() -> T) -> T {
        let _ = std::fs::create_dir_all(&self.folder);
        let (stale, wait) = (Duration::from_secs(10), Duration::from_secs(3));
        let _lock = StaleLock::acquire(&self.folder.join(lock), stale, wait, OnBusy::Proceed);
        change()
    }

    fn write(&self, name: &str, value: &impl Serialize) {
        let text = serde_json::to_string(value).expect("JSON");
        let _ = kuvo_store::files::write_secret(&self.folder.join(name), text.as_bytes());
    }

    /// What waits for each conversation.
    pub async fn waiting(&self) -> Map<String, Value> {
        self.io(|kept| kept.waiting_now()).await
    }

    fn waiting_now(&self) -> Map<String, Value> {
        read(&self.folder.join("wakes.json"))
            .and_then(|kept| kept.as_object().cloned())
            .unwrap_or_default()
    }

    pub async fn waiting_for(&self, starter: &str) -> Option<Waiting> {
        let starter = starter.to_owned();
        self.io(move |kept| {
            serde_json::from_value(kept.waiting_now().get(&starter)?.clone()).ok()
        })
        .await
    }

    /// Change pending notices without taking a batch out for delivery.
    pub async fn change_waiting(
        &self,
        change: impl FnOnce(&mut Map<String, Value>) + Send + 'static,
    ) {
        self.save(move |kept| kept.change_waiting_now(change)).await
    }

    fn change_waiting_now<T>(
        &self,
        change: impl FnOnce(&mut Map<String, Value>) -> T,
    ) -> T {
        self.locked(".wakes.lock", || {
            let mut waiting = self.waiting_now();
            let made = change(&mut waiting);
            self.write("wakes.json", &waiting);
            made
        })
    }

    /// Taking a batch waits for the asks in it to have been noted in told.json.
    pub async fn take_waiting(&self, starter: &str) -> Option<Value> {
        let starter = starter.to_owned();
        self.io(move |kept| kept.take_waiting_now(&starter)).await
    }

    fn take_waiting_now(&self, starter: &str) -> Option<Value> {
        self.locked(".wakes.lock-asks", || {
            self.change_waiting_now(|all| all.shift_remove(starter))
        })
    }

    /// What `starter` was still to hear of its sessions, dropped (Stop All).
    pub async fn forget_wakes(&self, starter: &str) {
        let starter = starter.to_owned();
        self.save(move |kept| kept.forget_wakes_now(&starter)).await
    }

    fn forget_wakes_now(&self, starter: &str) {
        let dropped = self.take_waiting_now(starter);
        if let Some(waiting) = dropped.and_then(|row| serde_json::from_value::<Waiting>(row).ok()) {
            self.discard_ask_news_now(waiting.ask_lines.into_values().collect());
        }
    }

    /// The news sent to each conversation that may wait there unread (`unread.json`).
    fn unread_now(&self) -> BTreeMap<String, Vec<Unread>> {
        let kept = read(&self.folder.join("unread.json"));
        kept.and_then(|kept| serde_json::from_value(kept).ok())
            .unwrap_or_default()
    }

    /// The news sent to `starter` that may wait there unread.
    pub async fn unread_by(&self, starter: &str) -> Vec<Unread> {
        let starter = starter.to_owned();
        self.io(move |kept| kept.unread_now().remove(&starter).unwrap_or_default())
            .await
    }

    fn change_unread(&self, starter: &str, change: impl FnOnce(&mut Vec<Unread>)) {
        self.locked(".unread.lock", || {
            let mut all = self.unread_now();
            let mut its = all.remove(starter).unwrap_or_default();
            change(&mut its);
            if !its.is_empty() {
                all.insert(starter.to_owned(), its);
            }
            self.write("unread.json", &all);
        });
    }

    /// `sent` went to `starter`, and may wait there unread, in place of those it replaces.
    pub async fn note_unread(&self, starter: &str, sent: Unread) {
        let starter = starter.to_owned();
        self.save(move |kept| {
            kept.change_unread(&starter, |its| {
                its.retain(|each| each.id != sent.id && !sent.replaces.contains(&each.id));
                its.push(sent);
                let over = its.len().saturating_sub(UNREAD_KEPT);
                its.drain(..over);
            });
        })
        .await
    }

    /// What `starter` has read by now, no longer kept.
    pub async fn forget_unread(&self, starter: &str, read: &[String]) {
        if read.is_empty() {
            return;
        }
        let (starter, read) = (starter.to_owned(), read.to_vec());
        self.save(move |kept| {
            kept.change_unread(&starter, |its| its.retain(|each| !read.contains(&each.id)));
        })
        .await
    }

    /// Lines kept for conversations from outside a watcher (a stop), each with what else waits for
    /// it; one waiting already isn't added again. The starters to send to.
    pub async fn add_lines(&self, told: &[(String, String)]) -> Vec<String> {
        let told = told.to_vec();
        self.save(move |kept| {
            kept.change_waiting_now(|all| {
                for (starter, line) in &told {
                    let kept = all
                        .get(starter)
                        .and_then(|kept| serde_json::from_value(kept.clone()).ok());
                    let mut kept: Waiting = kept.unwrap_or(Waiting {
                        since: now(),
                        ..Waiting::default()
                    });
                    if !kept.lines.contains(line) {
                        kept.lines.push(line.clone());
                    }
                    all.insert(starter.clone(), json!(kept));
                }
            });
            let mut starters: Vec<String> = told.iter().map(|(starter, _)| starter.clone()).collect();
            starters.dedup();
            starters
        })
        .await
    }

    /// Each of `asks` of `session` (its id, and its line) that wasn't told yet, kept for `starter`
    /// and noted told (`from` as for `note_told`), as one: an ask found both as it's asked and by
    /// a look back after events went unheard is told once. Whether any was.
    pub async fn tell_asks(
        &self,
        session: &str,
        starter: &str,
        asks: Vec<(Option<String>, String)>,
        from: Option<&str>,
    ) -> bool {
        let (session, starter, from) =
            (session.to_owned(), starter.to_owned(), from.map(str::to_owned));
        self.save(move |kept| {
            kept.tell_asks_now(&session, &starter, asks, from.as_deref())
        })
        .await
    }

    fn tell_asks_now(
        &self,
        session: &str,
        starter: &str,
        asks: Vec<(Option<String>, String)>,
        from: Option<&str>,
    ) -> bool {
        self.locked(".wakes.lock-asks", || {
            let was = self.session_told_now(session);
            let untold: Vec<_> = asks
                .into_iter()
                .filter(|(ask, _)| !was.told_ask(ask.as_deref()))
                .collect();
            if untold.is_empty() {
                return false;
            }
            self.change_waiting_now(|all| {
                let kept = all
                    .get(starter)
                    .and_then(|kept| serde_json::from_value(kept.clone()).ok());
                let mut kept: Waiting = kept.unwrap_or(Waiting {
                    since: now(),
                    ..Waiting::default()
                });
                for (ask, line) in &untold {
                    if let Some(ask) = ask {
                        kept.ask_lines.insert(line.clone(), AskLine { session: session.to_owned(), ask: ask.clone() });
                    }
                }
                kept.lines.extend(untold.iter().map(|(_, line)| line.clone()));
                kept.asks = true;
                all.insert(starter.to_owned(), json!(kept));
            });
            for (ask, _) in untold {
                self.note_told_now(session, Note { ask, ..Note::default() }, from);
            }
            true
        })
    }

    /// A settled ask is no longer news that has been told. If the same native
    /// request genuinely returns (for instance on a rollback to an older
    /// resident), its starter must hear of it again.
    pub async fn forget_ask(&self, session: &str, ask: &str) {
        let (session, ask) = (session.to_owned(), ask.to_owned());
        self.save(move |kept| kept.forget_ask_now(&session, &ask)).await
    }

    fn forget_ask_now(&self, session: &str, ask: &str) {
        self.locked(".wakes.lock-asks", || {
            self.change_told_now(
                |told| {
                    let Some(row) = told["sessions"].get_mut(session) else {
                        return;
                    };
                    let Ok(mut its) = serde_json::from_value::<SessionTold>(row.clone()) else {
                        return;
                    };
                    its.asks.retain(|each| each != ask);
                    its.ask_news.remove(ask);
                    its.ask_news_pending.retain(|each| each != ask);
                    its.ask_news_suppressed.retain(|each| each != ask);
                    *row = json!(its);
                },
                None,
                now(),
            );
        });
    }

    /// Keep the id assigned to a news message for each of its specific asks. An old
    /// question's message can never stand for another pending ask.
    pub async fn note_ask_news(&self, asks: impl Iterator<Item = AskLine>, message: &str) {
        let (asks, message): (Vec<_>, String) = (asks.collect(), message.to_owned());
        if asks.is_empty() {
            return;
        }
        self.save(move |kept| kept.note_ask_news_now(asks, &message)).await;
    }

    fn note_ask_news_now(&self, asks: Vec<AskLine>, message: &str) {
        self.change_told_now(|told| {
            for ask in asks {
                let Some(row) = told["sessions"].get_mut(&ask.session) else { continue; };
                if let Ok(mut its) = serde_json::from_value::<SessionTold>(row.clone()) {
                    if its.told_ask(Some(&ask.ask)) {
                        its.ask_news_pending.retain(|pending| *pending != ask.ask);
                        its.ask_news.insert(ask.ask, message.to_owned());
                        *row = json!(its);
                    }
                }
            }
        }, None, now());
    }

    /// A question left by a stopped turn isn't news, but can still wait on the user.
    pub async fn suppress_ask_news(&self, session: &str, asks: impl Iterator<Item = String>) {
        let (session, asks): (String, Vec<_>) = (session.to_owned(), asks.collect());
        if asks.is_empty() {
            return;
        }
        self.save(move |kept| {
            kept.change_told_now(|told| {
                let sessions = told["sessions"].as_object_mut().expect("sessions");
                let was = sessions.shift_remove(&session).unwrap_or_default();
                let mut its: SessionTold = serde_json::from_value(was).unwrap_or_default();
                for ask in asks {
                    its.ask_news_suppressed.retain(|each| *each != ask);
                    its.ask_news_suppressed.push(ask);
                }
                let over = its.ask_news_suppressed.len().saturating_sub(20);
                its.ask_news_suppressed.drain(..over);
                sessions.insert(session.clone(), json!(its));
            }, None, now());
        })
        .await;
    }

    /// News abandoned without an assigned ID must not keep the asking row hidden.
    pub async fn discard_ask_news(&self, asks: impl Iterator<Item = AskLine>) {
        let asks: Vec<_> = asks.collect();
        if asks.is_empty() {
            return;
        }
        self.save(move |kept| kept.discard_ask_news_now(asks)).await;
    }

    fn discard_ask_news_now(&self, asks: Vec<AskLine>) {
        self.change_told_now(|told| {
            for ask in asks {
                let Some(row) = told["sessions"].get_mut(&ask.session) else { continue; };
                if let Ok(mut its) = serde_json::from_value::<SessionTold>(row.clone()) {
                    its.ask_news_pending.retain(|pending| *pending != ask.ask);
                    *row = json!(its);
                }
            }
        }, None, now());
    }

    /// A previous process could stop while taking a batch. If it left no waiting
    /// lines or assigned ID, the pending ask is still shown, without a news link.
    pub async fn reconcile_ask_news(&self) {
        self.save(|kept| kept.reconcile_ask_news_now()).await;
    }

    fn reconcile_ask_news_now(&self) {
        let waiting: std::collections::BTreeSet<_> = self.waiting_now().into_values()
            .filter_map(|row| serde_json::from_value::<Waiting>(row).ok())
            .flat_map(|waiting| waiting.ask_lines.into_values())
            .map(|ask| (ask.session, ask.ask)).collect();
        self.change_told_now(|told| {
            let Some(sessions) = told["sessions"].as_object_mut() else { return; };
            for (session, row) in sessions {
                if let Ok(mut its) = serde_json::from_value::<SessionTold>(row.clone()) {
                    let before = its.ask_news_pending.len();
                    its.ask_news_pending.retain(|ask| waiting.contains(&(session.clone(), ask.clone())));
                    if before != its.ask_news_pending.len() { *row = json!(its); }
                }
            }
        }, None, now());
    }

    /// What's been told, or none for a box that hasn't kept it yet.
    pub async fn told(&self) -> Option<Value> {
        self.io(|kept| kept.told_now()).await
    }

    fn told_now(&self) -> Option<Value> {
        read(&self.folder.join("told.json")).filter(|told| told["since"].is_number())
    }

    pub async fn session_told(&self, session: &str) -> SessionTold {
        let session = session.to_owned();
        self.io(move |kept| kept.session_told_now(&session)).await
    }

    fn session_told_now(&self, session: &str) -> SessionTold {
        let told = self.told_now().unwrap_or_default();
        serde_json::from_value(told["sessions"][session].clone()).unwrap_or_default()
    }

    /// What's been told, as `change` leaves it; with `from`, the box has heard of everything of its
    /// place until `until`, and of the engine's turns' ends until where its watcher is done with
    /// them (`heard`, once a look back has set it). The latest few hundred sessions are kept.
    pub async fn change_told(
        &self,
        change: impl FnOnce(&mut Value) + Send + 'static,
        from: Option<&str>,
        until: u64,
    ) {
        let from = from.map(str::to_owned);
        self.save(move |kept| kept.change_told_now(change, from.as_deref(), until))
            .await;
    }

    fn change_told_now(&self, change: impl FnOnce(&mut Value), from: Option<&str>, until: u64) {
        self.locked(".wakes.lock-told", || {
            let mut told = self
                .told_now()
                .unwrap_or_else(|| json!({ "since": until, "sessions": {} }));
            if !told["sessions"].is_object() {
                told["sessions"] = json!({});
            }
            let heard = heard_of(&told);
            if let (Some(ENGINE), Some(heard)) = (from, heard) {
                if let Some(done) = self.hearing.lock().expect("hearing").done_until() {
                    told["heard"] = json!(heard.max(done));
                }
            }
            let was = told["heard"].clone();
            change(&mut told);
            let since = told["since"].as_u64().unwrap_or(0);
            match from {
                Some(ENGINE) => {
                    // (Each other place keeps the time the engine had, which was theirs too until now.)
                    for other in OTHERS {
                        if !told["sinces"][other].is_number() {
                            told["sinces"][other] = json!(since);
                        }
                    }
                    told["since"] = json!(since.max(until));
                }
                Some(place) => {
                    let was = told["sinces"][place].as_u64().unwrap_or(since);
                    told["sinces"][place] = json!(was.max(until));
                }
                None => {}
            }
            // Kept with the time it goes with, as long as it holds (`heard_of`).
            let told_object = told.as_object_mut().expect("told");
            if told_object.get("heard").is_some_and(Value::is_u64) && (heard.is_some() || told_object["heard"] != was) {
                let since = told_object.get("since").cloned().unwrap_or_default();
                told_object.insert("heardSince".into(), since);
            } else {
                told_object.shift_remove("heard");
                told_object.shift_remove("heardSince");
            }
            let sessions = told["sessions"].as_object_mut().expect("sessions");
            drop_oldest(sessions);
            self.write("told.json", &told);
        });
    }

    /// What's noted of `session` as it's told, as the latest told of.
    pub async fn note_told(&self, session: &str, note: Note, from: Option<&str>) {
        let (session, from) = (session.to_owned(), from.map(str::to_owned));
        self.save(move |kept| kept.note_told_now(&session, note, from.as_deref()))
            .await;
    }

    fn note_told_now(&self, session: &str, note: Note, from: Option<&str>) {
        self.change_told_now(
            |told| {
                let sessions = told["sessions"].as_object_mut().expect("sessions");
                let was = sessions.shift_remove(session).unwrap_or_default();
                let mut its: SessionTold = serde_json::from_value(was).unwrap_or_default();
                if let Some(reply) = note.reply {
                    its.reply = Some(reply);
                    if let Some(held) = told["held"].as_object_mut() {
                        held.shift_remove(session);
                        if held.is_empty() {
                            told.as_object_mut().expect("told").shift_remove("held");
                        }
                    }
                }
                its.at = note.at.or(its.at);
                its.turn = note.turn.or(its.turn);
                its.failure = note.failure.or(its.failure);
                // (Answered, nothing of it is still to come.)
                if note.request.is_some() {
                    its.open = None;
                }
                its.open = note.open.or(its.open.take());
                // A new request answered: when it was written and answered, and the re-opening of
                // the one before left behind it.
                if note.request.is_some() && note.request != its.request {
                    its.reopened = None;
                    its.request_at = note.request_at;
                    // (A stop answers it too, though it isn't told as a finish.)
                    its.request_told = note.at.or(Some(now()));
                }
                its.request = note.request.or(its.request);
                its.reopened = note.reopened.or(its.reopened);
                if let Some(ask) = note.ask {
                    its.asks.retain(|each| *each != ask);
                    its.ask_news_suppressed.retain(|suppressed| *suppressed != ask);
                    its.ask_news_pending.retain(|pending| *pending != ask);
                    its.ask_news_pending.push(ask.clone());
                    its.asks.push(ask);
                    let over = its.asks.len().saturating_sub(20);
                    its.asks.drain(..over);
                    its.ask_news.retain(|ask, _| its.asks.contains(ask));
                    its.ask_news_pending.retain(|ask| its.asks.contains(ask));
                }
                let sessions = told["sessions"].as_object_mut().expect("sessions");
                sessions.insert(session.to_owned(), json!(its));
            },
            from,
            now(),
        );
    }

    /// When each session you stopped was stopped (ms).
    pub async fn stopped(&self) -> Map<String, Value> {
        self.io(|kept| kept.stopped_now()).await
    }

    fn stopped_now(&self) -> Map<String, Value> {
        let kept =
            read(&self.folder.join("stopped.json")).and_then(|kept| kept.as_object().cloned());
        let mut kept = kept.unwrap_or_default();
        kept.retain(|_, at| at.is_number());
        kept
    }

    fn change_stopped_now(&self, change: impl FnOnce(&mut Map<String, Value>)) {
        self.locked(".background.lock-stopped", || {
            let mut stopped = self.stopped_now();
            change(&mut stopped);
            drop_oldest(&mut stopped);
            self.write("stopped.json", &stopped);
        });
    }

    /// `session` was stopped, now: nothing comes of it until someone writes to it.
    pub async fn note_stopped(&self, session: &str) {
        let session = session.to_owned();
        self.save(move |kept| {
            kept.change_stopped_now(|stopped| {
                stopped.shift_remove(&session);
                stopped.insert(session.clone(), json!(now()));
            });
        })
        .await;
    }

    /// `session` was written to since it was stopped: it's at work again.
    pub async fn forget_stopped(&self, session: &str) {
        let session = session.to_owned();
        self.save(move |kept| {
            if kept.stopped_now().contains_key(&session) {
                kept.change_stopped_now(|stopped| {
                    stopped.shift_remove(&session);
                });
            }
        })
        .await;
    }

    /// A finish waiting on a turn or a scheduled wake-up, if it waits.
    pub async fn waited(&self, session: &str) -> Option<Waited> {
        let session = session.to_owned();
        self.io(move |kept| kept.waited_now(&session)).await
    }

    fn waited_now(&self, session: &str) -> Option<Waited> {
        let told = self.told_now()?;
        serde_json::from_value(told["waiting"][session].clone()).ok()
    }

    /// Each finish waiting on a turn or a scheduled wake-up.
    pub async fn all_waited(&self) -> Vec<(String, Waited)> {
        self.io(|kept| kept.all_waited_now()).await
    }

    fn all_waited_now(&self) -> Vec<(String, Waited)> {
        let told = self.told_now().unwrap_or_default();
        let waiting = told["waiting"].as_object().cloned().unwrap_or_default();
        let parsed = waiting
            .into_iter()
            .map(|(id, each)| Some((id, serde_json::from_value(each).ok()?)));
        parsed.flatten().collect()
    }

    /// The sessions with a request told of that's still to finish (`SessionTold::open`).
    pub async fn all_open(&self) -> Vec<String> {
        self.io(|kept| {
            let told = kept.told_now().unwrap_or_default();
            let sessions = told["sessions"].as_object().into_iter().flatten();
            sessions.filter(|(_, its)| its["open"].is_object()).map(|(id, _)| id.clone()).collect()
        })
        .await
    }

    /// `session`'s request that was told of, no longer to finish: it's gone from here.
    pub async fn close(&self, session: &str) {
        let session = session.to_owned();
        self.save(move |kept| {
            let forget = |told: &mut Value| {
                if let Some(its) = told["sessions"][session.as_str()].as_object_mut() {
                    its.shift_remove("open");
                }
            };
            kept.change_told_now(forget, None, now());
        })
        .await;
    }

    /// `session`'s finish noted as waiting.
    pub async fn wait(&self, session: &str, waited: &Waited) {
        let (session, waited) = (session.to_owned(), waited.clone());
        self.save(move |kept| {
            kept.change_told_now(|told| told["waiting"][session.as_str()] = json!(waited), None, now());
        })
        .await;
    }

    /// A finish waiting on a turn or a scheduled wake-up, no longer.
    pub async fn let_go_of(&self, session: &str) {
        let wanted = session.to_owned();
        self.save(move |kept| kept.let_go_of_now(&wanted)).await;
    }

    fn let_go_of_now(&self, session: &str) {
        if self.waited_now(session).is_none() {
            return;
        }
        self.change_told_now(
            |told| {
                let Some(waiting) = told["waiting"].as_object_mut() else {
                    return;
                };
                waiting.shift_remove(session);
                if waiting.is_empty() {
                    told.as_object_mut().expect("told").shift_remove("waiting");
                }
            },
            None,
            now(),
        );
    }
}

/// A finish waiting on a turn or a scheduled wake-up: the place it runs, since when, and when the
/// question its turn answered was asked.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Waited {
    pub from: String,
    pub at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asked: Option<u64>,
    #[serde(
        default,
        rename = "askedOrder",
        skip_serializing_if = "Option::is_none"
    )]
    pub asked_order: Option<super::background::WorkOrder>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn disconnect_keeps_queued_notices_and_stops_without_taking_a_batch() {
        use futures_util::FutureExt;

        let run = tempfile::tempdir().unwrap();
        let kept = Kept::new(run.path());
        kept.add_lines(&[("ses_bot".into(), "first".into())]).await;
        // Hold the lane ahead of the requests. Poll each through submission,
        // then drop the request while its file operation is still waiting.
        let (release, gate) = std::sync::mpsc::channel();
        let mut busy = Box::pin(IO.run(move || gate.recv().unwrap()));
        assert!(busy.as_mut().now_or_never().is_none());
        assert!(kept.note_stopped("ses_one").now_or_never().is_none());
        let note = Note { reply: Some("msg_reply".into()), ..Note::default() };
        assert!(kept.note_told("ses_one", note, None).now_or_never().is_none());
        let sent = Unread {
            id: "msg_sent".into(),
            lines: vec!["earlier".into()],
            ask_lines: BTreeMap::new(),
            replaces: Vec::new(),
        };
        assert!(kept.note_unread("ses_bot", sent).now_or_never().is_none());
        assert!(kept.add_lines(&[("ses_bot".into(), "second".into())]).now_or_never().is_none());
        assert!(kept.take_waiting("ses_bot").now_or_never().is_none());
        release.send(()).unwrap();
        busy.await.unwrap();

        let reopened = Kept::new(run.path());
        assert!(reopened.stopped().await.contains_key("ses_one"));
        assert_eq!(reopened.session_told("ses_one").await.reply.as_deref(), Some("msg_reply"));
        let unread = reopened.unread_by("ses_bot").await;
        assert_eq!(unread.iter().map(|row| row.id.as_str()).collect::<Vec<_>>(), ["msg_sent"]);
        assert_eq!(reopened.waiting_for("ses_bot").await.unwrap().lines, ["first", "second"]);
    }

    // An ask found twice, as it's asked and by a look back after events went unheard, is told
    // once; another of the same session still is.
    #[tokio::test]
    async fn an_ask_found_twice_is_told_once() {
        let run = tempfile::tempdir().unwrap();
        let kept = Kept::new(run.path());
        let ask = |id: &str| vec![(Some(id.to_owned()), format!("[Session asks] {id}"))];
        assert!(kept.tell_asks("ses_one", "ses_bot", ask("per_one"), None).await);
        assert!(!kept.tell_asks("ses_one", "ses_bot", ask("per_one"), None).await, "told twice");
        assert!(kept.tell_asks("ses_one", "ses_bot", ask("per_two"), None).await);
        let waiting = kept.waiting_for("ses_bot").await.unwrap();
        assert_eq!(waiting.lines, ["[Session asks] per_one", "[Session asks] per_two"]);
        assert!(waiting.asks);
        assert_eq!(kept.session_told("ses_one").await.asks, ["per_one", "per_two"]);
    }

    // #5575: a request is answered once; one an older box told (no request noted) counts as
    // answered by a finish told since it was written, unless a finish of it still waits, so an
    // upgrade neither tells an old finish again nor loses a waiting one.
    #[tokio::test]
    async fn a_request_is_answered_once_and_an_older_boxs_finish_still_counts() {
        let run = tempfile::tempdir().unwrap();
        let kept = Kept::new(run.path());
        // Kept by an older box: told at 500, with what it kept then.
        kept.change_told(
            |told| {
                told["sessions"]["ses_old"] =
                    json!({ "reply": "msg_r", "at": 500, "said": "abc", "early": true, "upto": 400, "unread": false });
            },
            None,
            now(),
        ).await;
        let was = kept.session_told("ses_old").await;
        assert!(was.answered("msg_request", Some(450), false), "told after it was written");
        assert!(!was.answered("msg_request", Some(450), true), "its finish still waits");
        assert!(!was.answered("msg_next", Some(600), false), "written after the finish told");
        // Noted now: that request only.
        kept.note_told(
            "ses_old",
            Note { request: Some("msg_next".into()), at: Some(700), ..Note::default() },
            None,
        ).await;
        let was = kept.session_told("ses_old").await;
        assert!(was.answered("msg_next", Some(600), false));
        assert!(!was.answered("msg_after", Some(650), false), "another request, though older than the tell");
        assert_eq!(was.reply.as_deref(), Some("msg_r"));
    }

    // #5584: when a request was written and first answered is kept with it; its re-open's finish
    // leaves that as it was, and the next request's answer starts it anew.
    #[tokio::test]
    async fn a_requests_window_is_kept_from_its_first_answer() {
        let run = tempfile::tempdir().unwrap();
        let kept = Kept::new(run.path());
        let note = |request: &str, request_at, at, reopened: Option<&str>| Note {
            request: Some(request.into()),
            request_at,
            at: Some(at),
            reopened: reopened.map(Into::into),
            ..Note::default()
        };
        kept.note_told("ses_one", note("msg_a", Some(10), 20, None), None).await;
        kept.note_told("ses_one", note("msg_a", None, 40, Some("msg_answer")), None).await;
        let was = kept.session_told("ses_one").await;
        assert_eq!((was.request_at, was.request_told, was.at), (Some(10), Some(20), Some(40)));
        assert_eq!(was.reopened.as_deref(), Some("msg_answer"));
        kept.note_told("ses_one", note("msg_b", Some(50), 60, None), None).await;
        let was = kept.session_told("ses_one").await;
        assert_eq!((was.request_at, was.request_told, was.reopened), (Some(50), Some(60), None));
        // Answered by a stop (no finish told): answered now.
        let stop = Note { request: Some("msg_c".into()), request_at: Some(70), ..Note::default() };
        kept.note_told("ses_one", stop, None).await;
        let was = kept.session_told("ses_one").await;
        assert_eq!(was.request_at, Some(70));
        assert!(was.request_told.is_some_and(|at| at >= 70), "{:?}", was.request_told);
    }

    // What's told moves on in the turns' order only past the ends the watcher is done with: one
    // still being looked at holds it before that end, so a restart looks at it again. Not before a
    // look back has set where it is in the order (an upgraded box's first look is by time).
    #[tokio::test]
    async fn what_is_told_moves_on_only_past_the_ends_looked_at() {
        let run = tempfile::tempdir().unwrap();
        let kept = Kept::new(run.path());
        let heard = || {
            let kept = kept.clone();
            async move { kept.told().await.unwrap()["heard"].as_u64() }
        };
        kept.hearing.lock().unwrap().begin(4);
        kept.change_told(|_| {}, Some(ENGINE), 100).await;
        assert_eq!(heard().await, None, "set by a look back first");
        kept.change_told(|told| told["heard"] = json!(2), None, 100).await;
        let ending = |sequence| kept.hearing.lock().unwrap().heard(sequence);
        ending(5);
        ending(6);
        kept.hearing.lock().unwrap().done(6);
        kept.change_told(|_| {}, Some(ENGINE), 200).await;
        assert_eq!(heard().await, Some(4), "5 still being looked at");
        kept.change_told(|_| {}, None, 300).await;
        kept.hearing.lock().unwrap().done(5);
        kept.change_told(|_| {}, None, 300).await;
        assert_eq!(heard().await, Some(4), "only as the engine's place moves");
        kept.change_told(|_| {}, Some(ENGINE), 400).await;
        assert_eq!(heard().await, Some(6));
        kept.change_told(|told| told["heard"] = json!(9), None, 500).await;
        kept.change_told(|_| {}, Some(ENGINE), 600).await;
        assert_eq!(heard().await, Some(9), "never back");
        // Some went unheard after 10: not past it, though later ones are done, until the look
        // back for that gap (and none after it) is over.
        kept.hearing.lock().unwrap().missed(10);
        let gap = kept.hearing.lock().unwrap().gaps();
        ending(12);
        kept.hearing.lock().unwrap().done(12);
        kept.change_told(|_| {}, Some(ENGINE), 700).await;
        assert_eq!(heard().await, Some(10));
        kept.hearing.lock().unwrap().missed(11);
        let next = kept.hearing.lock().unwrap().gaps();
        assert!(!kept.hearing.lock().unwrap().looked(gap), "another gap since");
        kept.change_told(|_| {}, Some(ENGINE), 800).await;
        assert_eq!(heard().await, Some(10));
        assert!(kept.hearing.lock().unwrap().looked(next));
        kept.change_told(|_| {}, Some(ENGINE), 900).await;
        assert_eq!(heard().await, Some(12));
        // An older release moved its time on without it: no longer trusted, and let go of.
        let mut told = kept.told().await.unwrap();
        told["since"] = json!(5_000);
        kept.write("told.json", &told);
        kept.change_told(|_| {}, Some(ENGINE), 6_000).await;
        assert_eq!(heard().await, None);
    }

    // #5632: the news sent to each conversation is kept until it's read or replaced, and only the
    // latest few of it; another conversation's stays.
    #[tokio::test]
    async fn news_sent_is_kept_until_its_read_or_replaced() {
        let run = tempfile::tempdir().unwrap();
        let kept = Kept::new(run.path());
        let sent = |id: &str, replaces: &[&str]| Unread {
            id: id.into(),
            lines: vec![format!("[Session finished] {id}")],
            ask_lines: BTreeMap::new(),
            replaces: replaces.iter().map(|id| (*id).to_owned()).collect(),
        };
        let ids = |starter: &'static str| {
            let kept = kept.clone();
            async move {
                kept.unread_by(starter).await.into_iter().map(|each| each.id).collect::<Vec<_>>()
            }
        };
        kept.note_unread("ses_bot", sent("msg_1", &[])).await;
        kept.note_unread("ses_other", sent("msg_2", &[])).await;
        kept.note_unread("ses_bot", sent("msg_3", &[])).await;
        kept.note_unread("ses_bot", sent("msg_4", &["msg_1"])).await;
        assert_eq!(ids("ses_bot").await, ["msg_3", "msg_4"]);
        kept.forget_unread("ses_bot", &["msg_3".into(), "msg_4".into()]).await;
        assert!(ids("ses_bot").await.is_empty());
        for n in 0..UNREAD_KEPT + 3 {
            kept.note_unread("ses_bot", sent(&format!("msg_{n}"), &[])).await;
        }
        assert_eq!((ids("ses_bot").await.len(), ids("ses_bot").await[0].as_str()), (UNREAD_KEPT, "msg_3"));
        assert_eq!(ids("ses_other").await, ["msg_2"]);
    }

    // #5632: what goes out is every line still unread, then the new ones. An ask answered since is
    // left out; a message read already, or on its way to the agent, isn't said again, though one it replaced and that still
    // waits is taken back; the same words twice are two reports.
    #[test]
    fn unread_news_goes_before_the_new() {
        let ask = AskLine { session: "ses_a".into(), ask: "frm_1".into() };
        let open = AskLine { session: "ses_a".into(), ask: "frm_2".into() };
        let sent = |id: &str, lines: &[&str], replaces: &[&str]| Unread {
            id: id.into(),
            lines: lines.iter().map(|line| (*line).to_owned()).collect(),
            ask_lines: BTreeMap::from([("asks one".to_owned(), ask.clone()), ("asks two".to_owned(), open.clone())]),
            replaces: replaces.iter().map(|id| (*id).to_owned()).collect(),
        };
        let unread = vec![
            sent("msg_read", &["read already"], &["msg_stuck"]),
            sent("msg_gone", &["gone"], &[]),
            sent("msg_starting", &["being started"], &[]),
            sent("msg_waits", &["done", "asks one", "asks two"], &["msg_stuck"]),
        ];
        let waits = [("msg_waits", true), ("msg_stuck", true), ("msg_starting", false)];
        let waits = waits.map(|(id, queued)| (id.to_owned(), queued)).into_iter().collect();
        let folded = Folded::of(unread, &waits, |ask| ask.ask == "frm_2");
        assert_eq!(folded.lines, ["done", "asks two"]);
        assert_eq!(folded.ask_lines.keys().collect::<Vec<_>>(), ["asks two"]);
        assert_eq!(folded.replaces, ["msg_stuck", "msg_waits"]);
        assert_eq!(folded.read, ["msg_gone"]);
    }

    #[tokio::test]
    async fn waiting_for_the_told_lock_does_not_block_the_runtime() {
        let run = tempfile::tempdir().unwrap();
        let kept = Kept::new(run.path());
        let folder = run.path().join("work");
        std::fs::create_dir_all(&folder).unwrap();
        let lock = folder.join(".wakes.lock-told");
        std::fs::create_dir(&lock).unwrap();
        let release = lock.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            std::fs::remove_dir(&release).unwrap();
        });
        let began = std::time::Instant::now();
        kept.note_told("ses_one", Note { at: Some(5), ..Note::default() }, None).await;
        assert!(began.elapsed() < Duration::from_secs(1), "the runtime waited {:?} on the file lock", began.elapsed());
        assert_eq!(kept.session_told("ses_one").await.at, Some(5));
    }

    #[tokio::test]
    async fn a_settled_ask_that_returns_is_told_again() {
        let temp = tempfile::tempdir().unwrap();
        let kept = Kept::new(temp.path());
        let asks = || {
            vec![(
                Some("frm_one".to_owned()),
                "[Session asks] Where next?".to_owned(),
            )]
        };
        assert!(kept.tell_asks("ses_one", "ses_bot", asks(), None).await);
        kept.forget_ask("ses_one", "frm_one").await;
        assert!(kept.tell_asks("ses_one", "ses_bot", asks(), None).await);
        assert!(!kept.tell_asks("ses_one", "ses_bot", asks(), None).await);
    }
}
