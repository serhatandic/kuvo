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
}

impl Note {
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

impl Kept {
    pub fn new(run: &std::path::Path) -> Self {
        Self {
            folder: run.join("work"),
            hearing: Arc::default(),
        }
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
    pub fn waiting(&self) -> Map<String, Value> {
        read(&self.folder.join("wakes.json"))
            .and_then(|kept| kept.as_object().cloned())
            .unwrap_or_default()
    }

    pub fn waiting_for(&self, starter: &str) -> Option<Waiting> {
        serde_json::from_value(self.waiting().get(starter)?.clone()).ok()
    }

    /// What waits, as `change` leaves it.
    pub fn change_waiting<T>(&self, change: impl FnOnce(&mut Map<String, Value>) -> T) -> T {
        self.locked(".wakes.lock", || {
            let mut waiting = self.waiting();
            let made = change(&mut waiting);
            self.write("wakes.json", &waiting);
            made
        })
    }

    /// Taking a batch waits for the asks in it to have been noted in told.json.
    pub fn take_waiting(&self, starter: &str) -> Option<Value> {
        self.locked(".wakes.lock-asks", || self.change_waiting(|all| all.shift_remove(starter)))
    }

    /// What `starter` was still to hear of its sessions, dropped (Stop All).
    pub fn forget_wakes(&self, starter: &str) {
        let dropped = self.take_waiting(starter);
        if let Some(waiting) = dropped.and_then(|row| serde_json::from_value::<Waiting>(row).ok()) {
            self.discard_ask_news(waiting.ask_lines.into_values());
        }
    }

    /// The news sent to each conversation that may wait there unread (`unread.json`).
    fn unread(&self) -> BTreeMap<String, Vec<Unread>> {
        let kept = read(&self.folder.join("unread.json"));
        kept.and_then(|kept| serde_json::from_value(kept).ok())
            .unwrap_or_default()
    }

    /// The news sent to `starter` that may wait there unread.
    pub fn unread_by(&self, starter: &str) -> Vec<Unread> {
        self.unread().remove(starter).unwrap_or_default()
    }

    fn change_unread(&self, starter: &str, change: impl FnOnce(&mut Vec<Unread>)) {
        self.locked(".unread.lock", || {
            let mut all = self.unread();
            let mut its = all.remove(starter).unwrap_or_default();
            change(&mut its);
            if !its.is_empty() {
                all.insert(starter.to_owned(), its);
            }
            self.write("unread.json", &all);
        });
    }

    /// `sent` went to `starter`, and may wait there unread, in place of those it replaces.
    pub fn note_unread(&self, starter: &str, sent: Unread) {
        self.change_unread(starter, |its| {
            its.retain(|each| each.id != sent.id && !sent.replaces.contains(&each.id));
            its.push(sent);
            let over = its.len().saturating_sub(UNREAD_KEPT);
            its.drain(..over);
        });
    }

    /// What `starter` has read by now, no longer kept.
    pub fn forget_unread(&self, starter: &str, read: &[String]) {
        if !read.is_empty() {
            self.change_unread(starter, |its| its.retain(|each| !read.contains(&each.id)));
        }
    }

    /// Lines kept for conversations from outside a watcher (a stop), each with what else waits for
    /// it; one waiting already isn't added again. The starters to send to.
    pub fn add_lines(&self, told: &[(String, String)]) -> Vec<String> {
        self.change_waiting(|all| {
            for (starter, line) in told {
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
    }

    /// Each of `asks` of `session` (its id, and its line) that wasn't told yet, kept for `starter`
    /// and noted told (`from` as for `note_told`), as one: an ask found both as it's asked and by
    /// a look back after events went unheard is told once. Whether any was.
    pub fn tell_asks(
        &self,
        session: &str,
        starter: &str,
        asks: Vec<(Option<String>, String)>,
        from: Option<&str>,
    ) -> bool {
        self.locked(".wakes.lock-asks", || {
            let was = self.session_told(session);
            let untold: Vec<_> = asks
                .into_iter()
                .filter(|(ask, _)| !was.told_ask(ask.as_deref()))
                .collect();
            if untold.is_empty() {
                return false;
            }
            self.change_waiting(|all| {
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
                self.note_told(session, Note { ask, ..Note::default() }, from);
            }
            true
        })
    }

    /// A settled ask is no longer news that has been told. If the same native
    /// request genuinely returns (for instance on a rollback to an older
    /// resident), its starter must hear of it again.
    pub fn forget_ask(&self, session: &str, ask: &str) {
        self.locked(".wakes.lock-asks", || {
            self.change_told(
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
    pub fn note_ask_news(&self, asks: impl Iterator<Item = AskLine>, message: &str) {
        let asks: Vec<_> = asks.collect();
        if asks.is_empty() { return; }
        self.change_told(|told| {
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
    pub fn suppress_ask_news(&self, session: &str, asks: impl Iterator<Item = String>) {
        let asks: Vec<_> = asks.collect();
        if asks.is_empty() { return; }
        self.change_told(|told| {
            let sessions = told["sessions"].as_object_mut().expect("sessions");
            let was = sessions.shift_remove(session).unwrap_or_default();
            let mut its: SessionTold = serde_json::from_value(was).unwrap_or_default();
            for ask in asks {
                its.ask_news_suppressed.retain(|each| *each != ask);
                its.ask_news_suppressed.push(ask);
            }
            let over = its.ask_news_suppressed.len().saturating_sub(20);
            its.ask_news_suppressed.drain(..over);
            sessions.insert(session.to_owned(), json!(its));
        }, None, now());
    }

    /// News abandoned without an assigned ID must not keep the asking row hidden.
    pub fn discard_ask_news(&self, asks: impl Iterator<Item = AskLine>) {
        let asks: Vec<_> = asks.collect();
        if asks.is_empty() { return; }
        self.change_told(|told| {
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
    pub fn reconcile_ask_news(&self) {
        let waiting: std::collections::BTreeSet<_> = self.waiting().into_values()
            .filter_map(|row| serde_json::from_value::<Waiting>(row).ok())
            .flat_map(|waiting| waiting.ask_lines.into_values())
            .map(|ask| (ask.session, ask.ask)).collect();
        self.change_told(|told| {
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
    pub fn told(&self) -> Option<Value> {
        read(&self.folder.join("told.json")).filter(|told| told["since"].is_number())
    }

    pub fn session_told(&self, session: &str) -> SessionTold {
        let told = self.told().unwrap_or_default();
        serde_json::from_value(told["sessions"][session].clone()).unwrap_or_default()
    }

    /// What's been told, as `change` leaves it; with `from`, the box has heard of everything of its
    /// place until `until`, and of the engine's turns' ends until where its watcher is done with
    /// them (`heard`, once a look back has set it). The latest few hundred sessions are kept.
    pub fn change_told(&self, change: impl FnOnce(&mut Value), from: Option<&str>, until: u64) {
        self.locked(".wakes.lock-told", || {
            let mut told = self
                .told()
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
    pub fn note_told(&self, session: &str, note: Note, from: Option<&str>) {
        self.change_told(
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
    pub fn stopped(&self) -> Map<String, Value> {
        let kept =
            read(&self.folder.join("stopped.json")).and_then(|kept| kept.as_object().cloned());
        let mut kept = kept.unwrap_or_default();
        kept.retain(|_, at| at.is_number());
        kept
    }

    fn change_stopped(&self, change: impl FnOnce(&mut Map<String, Value>)) {
        self.locked(".background.lock-stopped", || {
            let mut stopped = self.stopped();
            change(&mut stopped);
            drop_oldest(&mut stopped);
            self.write("stopped.json", &stopped);
        });
    }

    /// `session` was stopped, now: nothing comes of it until someone writes to it.
    pub fn note_stopped(&self, session: &str) {
        self.change_stopped(|stopped| {
            stopped.shift_remove(session);
            stopped.insert(session.to_owned(), json!(now()));
        });
    }

    /// `session` was written to since it was stopped: it's at work again.
    pub fn forget_stopped(&self, session: &str) {
        if self.stopped().contains_key(session) {
            self.change_stopped(|stopped| {
                stopped.shift_remove(session);
            });
        }
    }

    /// A finish waiting for what its session left running, if it waits.
    pub fn waited(&self, session: &str) -> Option<Waited> {
        let told = self.told()?;
        serde_json::from_value(told["waiting"][session].clone()).ok()
    }

    /// Each finish waiting for what its session left running.
    pub fn all_waited(&self) -> Vec<(String, Waited)> {
        let told = self.told().unwrap_or_default();
        let waiting = told["waiting"].as_object().cloned().unwrap_or_default();
        let parsed = waiting
            .into_iter()
            .map(|(id, each)| Some((id, serde_json::from_value(each).ok()?)));
        parsed.flatten().collect()
    }

    /// `session`'s finish noted as waiting.
    pub fn wait(&self, session: &str, waited: &Waited) {
        self.change_told(|told| told["waiting"][session] = json!(waited), None, now());
    }

    /// A finish waiting for what its session left running, no longer.
    pub fn let_go_of(&self, session: &str) {
        if self.waited(session).is_none() {
            return;
        }
        self.change_told(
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

/// A finish waiting for what its session left running: the place it runs, since when, and when the
/// question its turn answered was asked (what ran before that doesn't hold it).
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

    // An ask found twice, as it's asked and by a look back after events went unheard, is told
    // once; another of the same session still is.
    #[test]
    fn an_ask_found_twice_is_told_once() {
        let run = tempfile::tempdir().unwrap();
        let kept = Kept::new(run.path());
        let ask = |id: &str| vec![(Some(id.to_owned()), format!("[Session asks] {id}"))];
        assert!(kept.tell_asks("ses_one", "ses_bot", ask("per_one"), None));
        assert!(!kept.tell_asks("ses_one", "ses_bot", ask("per_one"), None), "told twice");
        assert!(kept.tell_asks("ses_one", "ses_bot", ask("per_two"), None));
        let waiting = kept.waiting_for("ses_bot").unwrap();
        assert_eq!(waiting.lines, ["[Session asks] per_one", "[Session asks] per_two"]);
        assert!(waiting.asks);
        assert_eq!(kept.session_told("ses_one").asks, ["per_one", "per_two"]);
    }

    // #5575: a request is answered once; one an older box told (no request noted) counts as
    // answered by a finish told since it was written, unless a finish of it still waits, so an
    // upgrade neither tells an old finish again nor loses a waiting one.
    #[test]
    fn a_request_is_answered_once_and_an_older_boxs_finish_still_counts() {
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
        );
        let was = kept.session_told("ses_old");
        assert!(was.answered("msg_request", Some(450), false), "told after it was written");
        assert!(!was.answered("msg_request", Some(450), true), "its finish still waits");
        assert!(!was.answered("msg_next", Some(600), false), "written after the finish told");
        // Noted now: that request only.
        kept.note_told(
            "ses_old",
            Note { request: Some("msg_next".into()), at: Some(700), ..Note::default() },
            None,
        );
        let was = kept.session_told("ses_old");
        assert!(was.answered("msg_next", Some(600), false));
        assert!(!was.answered("msg_after", Some(650), false), "another request, though older than the tell");
        assert_eq!(was.reply.as_deref(), Some("msg_r"));
    }

    // #5584: when a request was written and first answered is kept with it; its re-open's finish
    // leaves that as it was, and the next request's answer starts it anew.
    #[test]
    fn a_requests_window_is_kept_from_its_first_answer() {
        let run = tempfile::tempdir().unwrap();
        let kept = Kept::new(run.path());
        let note = |request: &str, request_at, at, reopened: Option<&str>| Note {
            request: Some(request.into()),
            request_at,
            at: Some(at),
            reopened: reopened.map(Into::into),
            ..Note::default()
        };
        kept.note_told("ses_one", note("msg_a", Some(10), 20, None), None);
        kept.note_told("ses_one", note("msg_a", None, 40, Some("msg_answer")), None);
        let was = kept.session_told("ses_one");
        assert_eq!((was.request_at, was.request_told, was.at), (Some(10), Some(20), Some(40)));
        assert_eq!(was.reopened.as_deref(), Some("msg_answer"));
        kept.note_told("ses_one", note("msg_b", Some(50), 60, None), None);
        let was = kept.session_told("ses_one");
        assert_eq!((was.request_at, was.request_told, was.reopened), (Some(50), Some(60), None));
        // Answered by a stop (no finish told): answered now.
        let stop = Note { request: Some("msg_c".into()), request_at: Some(70), ..Note::default() };
        kept.note_told("ses_one", stop, None);
        let was = kept.session_told("ses_one");
        assert_eq!(was.request_at, Some(70));
        assert!(was.request_told.is_some_and(|at| at >= 70), "{:?}", was.request_told);
    }

    // What's told moves on in the turns' order only past the ends the watcher is done with: one
    // still being looked at holds it before that end, so a restart looks at it again. Not before a
    // look back has set where it is in the order (an upgraded box's first look is by time).
    #[test]
    fn what_is_told_moves_on_only_past_the_ends_looked_at() {
        let run = tempfile::tempdir().unwrap();
        let kept = Kept::new(run.path());
        let heard = || kept.told().unwrap()["heard"].as_u64();
        kept.hearing.lock().unwrap().begin(4);
        kept.change_told(|_| {}, Some(ENGINE), 100);
        assert_eq!(heard(), None, "set by a look back first");
        kept.change_told(|told| told["heard"] = json!(2), None, 100);
        let ending = |sequence| kept.hearing.lock().unwrap().heard(sequence);
        ending(5);
        ending(6);
        kept.hearing.lock().unwrap().done(6);
        kept.change_told(|_| {}, Some(ENGINE), 200);
        assert_eq!(heard(), Some(4), "5 still being looked at");
        kept.change_told(|_| {}, None, 300);
        kept.hearing.lock().unwrap().done(5);
        kept.change_told(|_| {}, None, 300);
        assert_eq!(heard(), Some(4), "only as the engine's place moves");
        kept.change_told(|_| {}, Some(ENGINE), 400);
        assert_eq!(heard(), Some(6));
        kept.change_told(|told| told["heard"] = json!(9), None, 500);
        kept.change_told(|_| {}, Some(ENGINE), 600);
        assert_eq!(heard(), Some(9), "never back");
        // Some went unheard after 10: not past it, though later ones are done, until the look
        // back for that gap (and none after it) is over.
        kept.hearing.lock().unwrap().missed(10);
        let gap = kept.hearing.lock().unwrap().gaps();
        ending(12);
        kept.hearing.lock().unwrap().done(12);
        kept.change_told(|_| {}, Some(ENGINE), 700);
        assert_eq!(heard(), Some(10));
        kept.hearing.lock().unwrap().missed(11);
        let next = kept.hearing.lock().unwrap().gaps();
        assert!(!kept.hearing.lock().unwrap().looked(gap), "another gap since");
        kept.change_told(|_| {}, Some(ENGINE), 800);
        assert_eq!(heard(), Some(10));
        assert!(kept.hearing.lock().unwrap().looked(next));
        kept.change_told(|_| {}, Some(ENGINE), 900);
        assert_eq!(heard(), Some(12));
        // An older release moved its time on without it: no longer trusted, and let go of.
        let mut told = kept.told().unwrap();
        told["since"] = json!(5_000);
        kept.write("told.json", &told);
        kept.change_told(|_| {}, Some(ENGINE), 6_000);
        assert_eq!(heard(), None);
    }

    // #5632: the news sent to each conversation is kept until it's read or replaced, and only the
    // latest few of it; another conversation's stays.
    #[test]
    fn news_sent_is_kept_until_its_read_or_replaced() {
        let run = tempfile::tempdir().unwrap();
        let kept = Kept::new(run.path());
        let sent = |id: &str, replaces: &[&str]| Unread {
            id: id.into(),
            lines: vec![format!("[Session finished] {id}")],
            ask_lines: BTreeMap::new(),
            replaces: replaces.iter().map(|id| (*id).to_owned()).collect(),
        };
        let ids = |starter: &str| -> Vec<String> {
            kept.unread_by(starter).into_iter().map(|each| each.id).collect()
        };
        kept.note_unread("ses_bot", sent("msg_1", &[]));
        kept.note_unread("ses_other", sent("msg_2", &[]));
        kept.note_unread("ses_bot", sent("msg_3", &[]));
        kept.note_unread("ses_bot", sent("msg_4", &["msg_1"]));
        assert_eq!(ids("ses_bot"), ["msg_3", "msg_4"]);
        kept.forget_unread("ses_bot", &["msg_3".into(), "msg_4".into()]);
        assert!(ids("ses_bot").is_empty());
        for n in 0..UNREAD_KEPT + 3 {
            kept.note_unread("ses_bot", sent(&format!("msg_{n}"), &[]));
        }
        assert_eq!((ids("ses_bot").len(), ids("ses_bot")[0].as_str()), (UNREAD_KEPT, "msg_3"));
        assert_eq!(ids("ses_other"), ["msg_2"]);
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

    #[test]
    fn a_settled_ask_that_returns_is_told_again() {
        let temp = tempfile::tempdir().unwrap();
        let kept = Kept::new(temp.path());
        let asks = || {
            vec![(
                Some("frm_one".to_owned()),
                "[Session asks] Where next?".to_owned(),
            )]
        };
        assert!(kept.tell_asks("ses_one", "ses_bot", asks(), None));
        kept.forget_ask("ses_one", "frm_one");
        assert!(kept.tell_asks("ses_one", "ses_bot", asks(), None));
        assert!(!kept.tell_asks("ses_one", "ses_bot", asks(), None));
    }
}
