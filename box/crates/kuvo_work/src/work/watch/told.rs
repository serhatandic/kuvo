//! What the work watcher keeps in `run/work`: what waits to be told each conversation
//! (batches beginning with asks in `TOLD.askBatches`, other news in `wakes.json`), what each
//! followed session's starter was told and when the box last heard of any (`kuvo_store::work::TOLD`),
//! and which sessions you stopped (`stopped.json`).

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::PathBuf,
    sync::{Arc, Mutex},
};

use kuvo_os::threads::Lane;
use kuvo_store::work;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

/// What waits to be told a conversation: its lines, whether one is an ask (read at its next step,
/// not after its turn), and since when (ms). `tried`: its first lines are being sent under this id,
/// or were, the answer lost: they stay until they're known to be there, and go again alone under the
/// same id, which a conversation takes once.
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
    /// What each line that's a session's report tells: noted as the box starts, where it stopped
    /// between keeping the line and noting that.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub reports: BTreeMap<String, Report>,
    /// When the session each line tells of ended, for one that's sent late (`session_news`). None
    /// for a question, and for what an older box kept.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub ended: BTreeMap<String, u64>,
}

impl Waiting {
    fn of(kept: Option<&Value>) -> Self {
        let kept = kept.and_then(|kept| serde_json::from_value(kept.clone()).ok());
        kept.unwrap_or_else(|| Self { since: now(), ..Self::default() })
    }

    /// Without what's kept of lines that are gone.
    fn only_its_lines(mut self) -> Self {
        self.asks = self.lines.iter().any(super::is_ask);
        self.ask_lines.retain(|line, _| self.lines.contains(line));
        self.reports.retain(|line, _| self.lines.contains(line));
        self.ended.retain(|line, _| self.lines.contains(line));
        self
    }
}

#[derive(Copy, Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TurnReceipt {
    Ended,
    Blocked,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AskLetter {
    pub peer: String,
    pub starter: String,
    pub id: String,
    pub reminder: bool,
    pub before: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt: Option<TurnReceipt>,
    pub legacy: bool,
}

/// A report of `session`, and what's noted as it's told.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Report {
    pub session: String,
    pub note: Note,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AskLine {
    pub session: String,
    pub ask: String,
    #[serde(default)]
    pub reminder: bool,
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
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub ended: BTreeMap<String, u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub replaces: Vec<String>,
}

// How many of a session's asks are remembered as handed on: more than wait at once.
const HANDED_ON_KEPT: usize = 40;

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
    /// When it was first sent: it says the same each time it goes.
    #[serde(default)]
    pub at: u64,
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
    /// The second message, separate so the activity link still opens the first.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty", rename = "askReminder")]
    pub ask_reminder: BTreeMap<String, String>,
    /// The latest letter to another computer for each ask.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty", rename = "askLetters")]
    pub ask_letters: BTreeMap<String, AskLetter>,
    /// Asks queued for news by this watcher, but not yet assigned a message ID.
    #[serde(default, skip_serializing_if = "Vec::is_empty", rename = "askNewsPending")]
    pub ask_news_pending: Vec<String>,
    /// Asks from a stopped turn that the watcher must not report as news.
    #[serde(default, skip_serializing_if = "Vec::is_empty", rename = "askNewsSuppressed")]
    pub ask_news_suppressed: Vec<String>,
    /// Asks its starter is done with unanswered (`holding`): the person's from then on
    /// (`kuvo_engine`'s `asks::whose` reads it). An older box ignores it.
    #[serde(default, skip_serializing_if = "Vec::is_empty", rename = "askHandedOn")]
    pub ask_handed_on: Vec<String>,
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
    /// The end of the turn everything up to was dealt with: told, or none of its starter's to hear.
    /// Only what came after it is news.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub through: Option<End>,
    /// The request that was told of and is still to finish: what it left running goes on, or its
    /// turn failed. None once its final report, or a stop, answered it. (An older box drops it and
    /// takes the request for one not told of yet; a request one marked answered while its work went
    /// on stays answered.)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open: Option<Open>,
    /// COMPAT(2027-03-11): Until when what a session nothing is kept of ended well was told, as
    /// it's kept (`all_kept_since`): older boxes let go of all but the latest few hundred.
    /// Goes when all supported peers, clients and rollback releases use the replacement.
    #[serde(skip)]
    pub told_until: Option<u64>,
}

/// A turn's end in a conversation: its message's id, and when it was.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct End {
    pub id: String,
    pub at: u64,
}

/// A request its starter heard of that isn't finished (`SessionTold::open`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Open {
    /// The newest of the starter's messages it was told of with (its id), and when the first one
    /// not answered yet was written.
    pub request: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<u64>,
    /// When its last report was sent; none while only its failure was told.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<u64>,
    /// When nothing of what it left running counts any more, whatever still runs then: a turn that
    /// begins after that is none of it. None for one whose turn failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<u64>,
}

impl SessionTold {
    /// Whether `ask` was told already (one with no id never is).
    pub fn told_ask(&self, ask: Option<&str>) -> bool {
        ask.is_some_and(|ask| self.asks.iter().any(|each| each == ask))
    }

}

/// What's noted of a session as it's told (each field only where it's given).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Note {
    pub reply: Option<String>,
    pub ask: Option<String>,
    pub at: Option<u64>,
    pub turn: Option<String>,
    pub failure: Option<String>,
    pub request: Option<String>,
    pub reopened: Option<String>,
    pub request_at: Option<u64>,
    /// Everything up to there dealt with.
    pub through: Option<End>,
    /// Its request told of, and still to finish.
    pub open: Option<Open>,
}

impl Note {
    /// What telling of `request` notes: still to finish as `open` says, or answered.
    pub fn told_of(request: Option<super::turns::Request>, open: Option<Open>) -> Self {
        let answered = Self::answering(request);
        match open {
            Some(open) => Self {
                open: Some(open),
                through: answered.through,
                reopened: answered.reopened,
                ..Self::default()
            },
            None => answered,
        }
    }

    /// What answering `request` notes: its id, when it was written, and the late answer that
    /// re-opened it.
    pub fn answering(request: Option<super::turns::Request>) -> Self {
        let Some(request) = request else {
            return Self::default();
        };
        // (No request of its starter's: only told up to there.)
        if request.by_itself {
            return Self { through: request.last_end, ..Self::default() };
        }
        Self {
            request_at: request.at.filter(|_| request.reopened.is_none()),
            request: Some(request.id),
            reopened: request.reopened,
            through: request.last_end,
            ..Self::default()
        }
    }
}

/// The engine's place, as what's kept names it: its time is `since`; the others' are in `sinces`.
pub const ENGINE: &str = "engine";
const OTHERS: &[&str] = &["bridge"];
const STOPPED_KEPT: usize = 400;

/// COMPAT(2027-03-11): How long before an older box last ran the sessions it kept nothing of were told for sure:
/// one whose end it was still to tell as it stopped is told now.
/// Goes when all supported peers, clients and rollback releases use the replacement.
const SURELY_TOLD: u64 = 60 * 60_000;

/// COMPAT(2027-03-11): Since when every session that was told is kept (`allKept`): older boxes kept the
/// latest few hundred, and move `since` on without it.
/// Goes when all supported peers, clients and rollback releases use the replacement.
fn all_kept_since(told: &Value) -> u64 {
    let kept = &told["allKept"];
    let since = told["since"].as_u64().unwrap_or(0);
    let ours = kept["from"].as_u64().filter(|_| kept["since"] == told["since"]);
    ours.unwrap_or(since.saturating_sub(SURELY_TOLD))
}

/// The oldest let go of, past the latest few hundred.
fn drop_oldest(kept: &mut Map<String, Value>) {
    let over = kept.len().saturating_sub(STOPPED_KEPT);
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
/// has heard and finished with: until where it's done with every one, kept as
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
    pub ended: BTreeMap<String, u64>,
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
                if let Some(ended) = sent.ended.get(&line) {
                    folded.ended.insert(line.clone(), *ended);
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
    /// Kept open for as long as the watcher is there.
    database: Arc<work::Database>,
    /// The watcher's own: none heard for another's.
    pub hearing: Arc<Mutex<Hearing>>,
}

static IO: Lane = Lane::new("kuvo-work-told");

/// The resident has stopped its tasks and still owns the home. Finish any
/// outstanding file work before another resident or the wipe takes it over.
pub fn shutdown() {
    IO.shutdown();
}

/// What waits for `starter` kept as `waiting`; whether anything does.
fn keep(all: &mut Map<String, Value>, starter: &str, waiting: Waiting) -> bool {
    let waiting = waiting.only_its_lines();
    let any = !waiting.lines.is_empty();
    if any {
        all.insert(starter.to_owned(), json!(waiting));
    } else {
        all.shift_remove(starter);
    }
    any
}

impl Kept {
    pub fn new(run: &std::path::Path) -> Self {
        Self {
            folder: run.join("work"),
            database: work::database(run),
            hearing: Arc::default(),
        }
    }

    /// Run file work on the watcher's own lane, one at a time (so these files need no lock), and
    /// never on the async threads: whole files are read and written again.
    async fn io<T: Send + 'static>(&self, work: impl FnOnce(Kept) -> T + Send + 'static) -> T {
        let kept = self.clone();
        match IO.run(move || work(kept)).await {
            Ok(value) => value,
            Err(error) => panic!("work watcher files stopped: {error}"),
        }
    }

    /// Each accepted change runs once, in order, even on disconnect. Reads
    /// need a recipient and stay on cancellable io.
    async fn save<T: Send + 'static>(&self, work: impl FnOnce(Kept) -> T + Send + 'static) -> T {
        let kept = self.clone();
        IO.run_to_end(move || work(kept)).await.expect("work watcher files stopped")
    }

    fn write(&self, name: &str, value: &impl Serialize) {
        let text = serde_json::to_string(value).expect("JSON");
        let _ = kuvo_store::files::write_secret(&self.folder.join(name), text.as_bytes());
    }

    /// What waits for each conversation.
    pub async fn waiting(&self) -> Map<String, Value> {
        self.io(|kept| kept.waiting_now()).await
    }

    fn other_news(&self) -> Map<String, Value> {
        read(&self.folder.join("wakes.json"))
            .and_then(|kept| kept.as_object().cloned())
            .unwrap_or_default()
    }

    fn ask_batches(&self) -> Map<String, Value> {
        self.database.read(|tables| tables.ask_batches())
            .inspect_err(|error| eprintln!("Kuvo could not read questions waiting to go: {error}"))
            .unwrap_or_default()
    }

    fn waiting_now(&self) -> Map<String, Value> {
        let mut all = self.other_news();
        all.extend(self.ask_batches());
        all
    }

    pub async fn waiting_for(&self, starter: &str) -> Option<Waiting> {
        let starter = starter.to_owned();
        self.io(move |kept| {
            serde_json::from_value(kept.waiting_now().get(&starter)?.clone()).ok()
        })
        .await
    }

    fn change_waiting_now<T>(
        &self,
        change: impl FnOnce(&mut Map<String, Value>) -> T,
    ) -> T {
        // Keep each new batch of asks in its own row, including through retries.
        // Finish an existing batch wherever it started. On rollback an older
        // version may have left more news for the same starter in wakes.json.
        let other = self.other_news();
        let asks = self.ask_batches();
        let mut waiting = other.clone();
        waiting.extend(asks.clone());
        let made = change(&mut waiting);
        let mut batches = Map::new();
        waiting.retain(|starter, batch| {
            if asks.contains_key(starter) || (!other.contains_key(starter) && batch["asks"] == true) {
                batches.insert(starter.clone(), batch.take());
                false
            } else {
                true
            }
        });
        for starter in asks.keys() {
            if let Some(older) = other.get(starter) {
                waiting.insert(starter.clone(), older.clone());
            }
        }
        if asks != batches {
            self.change_told_now(|told| told["askBatches"] = Value::Object(batches), None, now());
        }
        if other != waiting {
            self.write("wakes.json", &waiting);
        }
        made
    }

    /// What waits for `starter`, to send: once the asks in it have been noted as told. It stays
    /// there until it's `sent`.
    pub async fn to_send(&self, starter: &str) -> Option<Waiting> {
        let starter = starter.to_owned();
        self.io(move |kept| {
            serde_json::from_value(kept.waiting_now().get(&starter)?.clone()).ok()
        })
        .await
    }

    /// What was `read` of `starter`'s, now as `made` of it (none: nothing of it is sent), with what
    /// came since after it. Whether it was: not where what was read isn't there as it was.
    pub async fn make_of(&self, starter: &str, read: Vec<String>, made: Option<Waiting>) -> bool {
        let starter = starter.to_owned();
        self.save(move |kept| {
            kept.change_waiting_now(|all| {
                let mut now = Waiting::of(all.get(&starter));
                if !now.lines.starts_with(&read) {
                    return false;
                }
                now.lines.drain(..read.len());
                let mut made = made.unwrap_or(Waiting { since: now.since, ..Waiting::default() });
                made.lines.append(&mut now.lines);
                made.ask_lines.append(&mut now.ask_lines);
                made.reports.append(&mut now.reports);
                made.ended.append(&mut now.ended);
                keep(all, &starter, made);
                true
            })
        })
        .await
    }

    /// `starter` has the message `id`, so its lines wait no longer. Whether others do.
    pub async fn sent(&self, starter: &str, id: &str) -> bool {
        let (starter, id) = (starter.to_owned(), id.to_owned());
        self.save(move |kept| {
            kept.change_waiting_now(|all| {
                let mut now = Waiting::of(all.get(&starter));
                if let Some(sent) = now.tried.take_if(|tried| tried.id == id) {
                    now.lines.drain(..sent.lines.min(now.lines.len()));
                }
                keep(all, &starter, now)
            }) || kept.other_news().contains_key(&starter)
        })
        .await
    }

    /// A line for `starter`, kept until it's sent.
    pub async fn add_line(&self, starter: &str, line: String, ended: Option<u64>) {
        let starter = starter.to_owned();
        self.save(move |kept| kept.add_line_now(&starter, line, ended.unwrap_or_else(now))).await;
    }

    fn add_line_now(&self, starter: &str, line: String, ended: u64) {
        self.change_waiting_now(|all| {
            let mut kept = Waiting::of(all.get(starter));
            kept.lines.push(line.clone());
            kept.ended.insert(line, ended);
            all.insert(starter.to_owned(), json!(kept));
        });
    }

    /// A report for `starter`, kept until it's sent, and noted told (`from` as for `note_told`): its
    /// finish waits no longer, once it's kept. `ended`: when its session did.
    pub async fn tell_report(&self, starter: &str, line: String, report: Report, ended: u64, from: Option<&str>) {
        let (starter, from) = (starter.to_owned(), from.map(str::to_owned));
        self.save(move |kept| {
            kept.let_go_of_now(&report.session);
            // (Stopped since that turn ended, by which all it said is told: `Work::stop_work`.)
            let stopped = kept.stopped_now().get(&report.session).and_then(Value::as_u64);
            if stopped.is_some_and(|stopped| report.note.through.as_ref().is_some_and(|end| end.at <= stopped)) {
                return;
            }
            kept.add_report_now(&starter, line, report.clone(), ended);
            kept.note_told_now(&report.session, report.note, from.as_deref());
        })
        .await;
    }

    fn add_report_now(&self, starter: &str, line: String, report: Report, ended: u64) {
        self.change_waiting_now(|all| {
            let mut kept = Waiting::of(all.get(starter));
            kept.lines.push(line.clone());
            kept.ended.insert(line.clone(), ended);
            kept.reports.insert(line, report);
            keep(all, starter, kept);
        });
    }

    /// Reports kept to be sent that a box stopped before noting as told, noted now.
    pub async fn note_reports(&self) {
        self.save(|kept| {
            let waiting = kept.waiting_now().into_values();
            let waiting = waiting.filter_map(|row| serde_json::from_value::<Waiting>(row).ok());
            for report in waiting.flat_map(|waiting| waiting.reports.into_values()) {
                if kept.session_told_now(&report.session).at < report.note.at {
                    kept.let_go_of_now(&report.session);
                    kept.note_told_now(&report.session, report.note, None);
                }
            }
        })
        .await;
    }

    /// What `starter` was still to hear of its sessions, dropped (Stop All).
    pub async fn forget_wakes(&self, starter: &str) {
        let starter = starter.to_owned();
        self.save(move |kept| kept.forget_wakes_now(&starter)).await
    }

    fn forget_wakes_now(&self, starter: &str) {
        let dropped = self.change_waiting_now(|all| all.shift_remove(starter));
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
        let mut all = self.unread_now();
        let mut its = all.remove(starter).unwrap_or_default();
        change(&mut its);
        if !its.is_empty() {
            all.insert(starter.to_owned(), its);
        }
        self.write("unread.json", &all);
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
    /// it; one waiting already isn't added again, unless `again`. The starters to send to.
    pub async fn add_lines(&self, told: &[(String, String)], again: bool) -> Vec<String> {
        let told = told.to_vec();
        self.save(move |kept| {
            kept.change_waiting_now(|all| {
                for (starter, line) in &told {
                    let mut kept = Waiting::of(all.get(starter));
                    if again || !kept.lines.contains(line) {
                        kept.lines.push(line.clone());
                        kept.ended.insert(line.clone(), now());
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
        let was = self.session_told_now(session);
        let untold: Vec<_> = asks
            .into_iter()
            .filter(|(ask, _)| !was.told_ask(ask.as_deref()))
            .collect();
        if untold.is_empty() {
            return false;
        }
        self.change_waiting_now(|all| {
            let mut kept = Waiting::of(all.get(starter));
            for (ask, line) in &untold {
                if let Some(ask) = ask {
                    kept.ask_lines.insert(line.clone(), AskLine { session: session.to_owned(), ask: ask.clone(), reminder: false });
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
    }

    /// Put the reminder in the usual durable queue. Until it gets a message
    /// ID, the queued line itself is the receipt, also after a restart.
    pub async fn remind(&self, starter: &str, session: &str, ask: &str, line: String) -> bool {
        let (starter, session, ask) = (starter.to_owned(), session.to_owned(), ask.to_owned());
        self.save(move |kept| {
            let its = kept.session_told_now(&session);
            if !its.told_ask(Some(&ask)) || its.ask_handed_on.contains(&ask)
                || its.ask_reminder.contains_key(&ask) || its.ask_letters.get(&ask).is_some_and(|letter| letter.reminder)
            {
                return false;
            }
            kept.change_waiting_now(|all| {
                let mut waiting = Waiting::of(all.get(&starter));
                if waiting.ask_lines.values().any(|item| item.session == session && item.ask == ask) {
                    return false;
                }
                waiting.ask_lines.insert(line.clone(), AskLine { session, ask, reminder: true });
                waiting.lines.push(line);
                waiting.asks = true;
                all.insert(starter, json!(waiting));
                true
            })
        }).await
    }

    /// A settled ask is no longer news that has been told. If the same native
    /// request genuinely returns (for instance on a rollback to an older
    /// resident), its starter must hear of it again.
    pub async fn forget_ask(&self, session: &str, ask: &str) {
        let (session, ask) = (session.to_owned(), ask.to_owned());
        self.save(move |kept| kept.forget_ask_now(&session, &ask)).await
    }

    fn forget_ask_now(&self, session: &str, ask: &str) {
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
                its.ask_reminder.remove(ask);
                its.ask_letters.remove(ask);
                its.ask_news_pending.retain(|each| each != ask);
                its.ask_news_suppressed.retain(|each| each != ask);
                its.ask_handed_on.retain(|each| each != ask);
                *row = json!(its);
            },
            None,
            now(),
        );
    }

    /// `ask` of `session` is the person's from now on; whether it wasn't noted yet.
    pub async fn hand_on(&self, session: &str, ask: &str) -> bool {
        let (session, ask) = (session.to_owned(), ask.to_owned());
        self.save(move |kept| {
            let mut new = false;
            kept.change_told_now(|told| {
                let sessions = told["sessions"].as_object_mut().expect("sessions");
                let mut its: SessionTold = sessions.get(&session).cloned()
                    .and_then(|its| serde_json::from_value(its).ok()).unwrap_or_default();
                new = !its.ask_handed_on.contains(&ask);
                if new {
                    its.ask_handed_on.push(ask);
                    let over = its.ask_handed_on.len().saturating_sub(HANDED_ON_KEPT);
                    its.ask_handed_on.drain(..over);
                    sessions.insert(session, json!(its));
                }
            }, None, now());
            new
        })
        .await
    }

    /// Whether the news `message` for `starter` is on its way: noted, and not known to be there.
    pub async fn on_its_way(&self, starter: &str, message: &str) -> bool {
        self.waiting_for(starter).await.and_then(|waiting| waiting.tried).is_some_and(|tried| tried.id == message)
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
                        let map = if ask.reminder { &mut its.ask_reminder } else { &mut its.ask_news };
                        map.insert(ask.ask.clone(), message.to_owned());
                        its.ask_letters.remove(&ask.ask);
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
        // The previous resident could have stopped between saving a queued
        // line and noting its native ID. Restore it before catch-up scans asks.
        for (session, ask) in &waiting {
            if !self.session_told_now(session).told_ask(Some(ask)) {
                self.note_told_now(session, Note { ask: Some(ask.clone()), ..Note::default() }, None);
            }
        }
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
        let kept = work::TOLD.read(self.run());
        kept.inspect_err(|error| eprintln!("Kuvo could not read what it told: {error}")).ok().flatten().filter(|told| told["since"].is_number())
    }

    fn run(&self) -> &std::path::Path {
        self.folder.parent().expect("the watcher's folder is in the run folder")
    }

    pub async fn session_told(&self, session: &str) -> SessionTold {
        let session = session.to_owned();
        self.io(move |kept| kept.session_told_now(&session)).await
    }

    fn session_told_now(&self, session: &str) -> SessionTold {
        let told = self.told_now().unwrap_or_default();
        let its: SessionTold = serde_json::from_value(told["sessions"][session].clone()).unwrap_or_default();
        SessionTold { told_until: Some(all_kept_since(&told)), ..its }
    }

    /// What's been told, as `change` leaves it; with `from`, the box has heard of everything of its
    /// place until `until`, and of the engine's turns' ends until where its watcher is done with
    /// them (`heard`, once a look back has set it). Every session's is kept while the session is
    /// (`forget_sessions`).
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
        if let Err(error) = self.try_change_now(change, from, until) {
            eprintln!("Kuvo could not keep what it told: {error}");
        }
    }

    /// A peer may only be told its letter arrived after this write succeeds.
    pub async fn save_receipt(&self, change: impl FnOnce(&mut Value) + Send + 'static) -> std::io::Result<()> {
        self.save(move |kept| kept.try_change_now(change, None, now())).await.map_err(std::io::Error::other)
    }

    fn try_change_now(&self, change: impl FnOnce(&mut Value), from: Option<&str>, until: u64) -> Result<(), work::Error> {
        work::TOLD.change(self.run(), |kept| {
            // (What happened before a box followed any session isn't news.)
            let told = kept.take().filter(|told| told["since"].is_number()).unwrap_or_else(|| {
                json!({ "since": until, "allKept": { "from": until, "since": until }, "sessions": {} })
            });
            *kept = Some(self.changed_told(told, change, from, until));
            Ok::<_, work::Error>(())
        })
    }

    fn changed_told(&self, mut told: Value, change: impl FnOnce(&mut Value), from: Option<&str>, until: u64) -> Value {
        let all_kept = all_kept_since(&told);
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
        told["allKept"] = json!({ "from": all_kept, "since": told["since"] });
        told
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
                its.through = note.through.or(its.through.take());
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
                    its.ask_reminder.retain(|ask, _| its.asks.contains(ask));
                    its.ask_letters.retain(|ask, _| its.asks.contains(ask));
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
        let mut stopped = self.stopped_now();
        change(&mut stopped);
        drop_oldest(&mut stopped);
        self.write("stopped.json", &stopped);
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
        let forget = move |told: &mut Value| {
            if let Some(its) = told["sessions"][session.as_str()].as_object_mut() {
                its.shift_remove("open");
            }
        };
        self.change_told(forget, None, now()).await;
    }

    /// What was told of `sessions`, deleted here, no longer kept.
    pub async fn forget_sessions(&self, sessions: Vec<String>) {
        if sessions.is_empty() {
            return;
        }
        let forget = move |told: &mut Value| {
            let kept = told["sessions"].as_object_mut().expect("sessions");
            kept.retain(|id, _| !sessions.contains(id));
        };
        self.change_told(forget, None, now()).await;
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
        kept.add_lines(&[("ses_bot".into(), "first".into())], false).await;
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
            ended: BTreeMap::new(),
            replaces: Vec::new(),
        };
        assert!(kept.note_unread("ses_bot", sent).now_or_never().is_none());
        assert!(kept.add_lines(&[("ses_bot".into(), "second".into())], false).now_or_never().is_none());
        assert!(kept.to_send("ses_bot").now_or_never().is_none());
        release.send(()).unwrap();
        busy.await.unwrap();

        let reopened = Kept::new(run.path());
        assert!(reopened.stopped().await.contains_key("ses_one"));
        assert_eq!(reopened.session_told("ses_one").await.reply.as_deref(), Some("msg_reply"));
        let unread = reopened.unread_by("ses_bot").await;
        assert_eq!(unread.iter().map(|row| row.id.as_str()).collect::<Vec<_>>(), ["msg_sent"]);
        assert_eq!(reopened.waiting_for("ses_bot").await.unwrap().lines, ["first", "second"]);
    }

    // The locks a killed box left (as one before these files had a lane of their own) held up each
    // change for three seconds.
    #[tokio::test]
    async fn what_a_killed_box_left_locked_is_changed_at_once() {
        let run = tempfile::tempdir().unwrap();
        for lock in [".wakes.lock", ".wakes.lock-asks", ".wakes.lock-told", ".unread.lock"] {
            std::fs::create_dir_all(run.path().join("work").join(lock)).unwrap();
        }
        let kept = Kept::new(run.path());
        let began = std::time::Instant::now();
        kept.add_line("ses_bot", "done".into(), None).await;
        assert_eq!(kept.waiting_for("ses_bot").await.unwrap().lines, ["done"]);
        assert!(began.elapsed() < std::time::Duration::from_secs(3));
    }

    // An ask found twice, as it's asked and by a look back after events went unheard, is told
    // once; another of the same session still is.
    #[tokio::test]
    async fn an_ask_found_twice_is_told_once() {
        let run = tempfile::tempdir().unwrap();
        let kept = Kept::new(run.path());
        kept.add_line("ses_other", "another report".into(), None).await;
        let other = kept.other_news();
        let ask = |id: &str| vec![(Some(id.to_owned()), format!("[Session asks] {id}"))];
        assert!(kept.tell_asks("ses_one", "ses_bot", ask("per_one"), None).await);
        assert!(!kept.tell_asks("ses_one", "ses_bot", ask("per_one"), None).await, "told twice");
        assert!(kept.tell_asks("ses_one", "ses_bot", ask("per_two"), None).await);
        let waiting = kept.waiting_for("ses_bot").await.unwrap();
        assert_eq!(waiting.lines, ["[Session asks] per_one", "[Session asks] per_two"]);
        assert!(waiting.asks);
        assert_eq!(kept.session_told("ses_one").await.asks, ["per_one", "per_two"]);
        assert_eq!(kept.other_news(), other);
        // Crash between storing the batch and noting what it contained.
        kept.change_told(|told| told["sessions"] = json!({}), None, now()).await;
        let reopened = Kept::new(run.path());
        reopened.reconcile_ask_news().await;
        assert!(!reopened.tell_asks("ses_one", "ses_bot", ask("per_two"), None).await);
        assert_eq!(reopened.ask_batches().len(), 1);
        assert!(reopened.database.read(|tables| tables.ask_pending()).unwrap());
        assert_eq!(reopened.to_send("ses_bot").await.unwrap().lines, waiting.lines);
        reopened.forget_wakes("ses_bot").await;
        assert!(reopened.ask_batches().is_empty());
        assert!(!reopened.database.read(|tables| tables.ask_pending()).unwrap());
        assert_eq!(reopened.other_news(), other);
    }

    // What was told of a session is kept while the session is, however many others are told of
    // since: with nothing kept of it, a turn there would be taken for its request's. One an older
    // box kept nothing of was told until a while before that box last ran.
    #[tokio::test]
    async fn what_was_told_of_a_session_goes_only_with_the_session() {
        let run = tempfile::tempdir().unwrap();
        let kept = Kept::new(run.path());
        let hour = SURELY_TOLD;
        let old: Map<String, Value> = (0..3).map(|n| (format!("ses_old{n}"), json!({ "request": "msg_1", "at": 5 }))).collect();
        kept.write("told.json", &json!({ "since": 10 * hour, "sessions": old }));
        assert_eq!(kept.session_told("ses_dropped").await.told_until, Some(9 * hour));
        for n in 0..STOPPED_KEPT + 5 {
            let note = Note { request: Some("msg_2".into()), at: Some(7), ..Note::default() };
            kept.note_told(&format!("ses_{n}"), note, Some(ENGINE)).await;
        }
        assert_eq!(kept.session_told("ses_old0").await.request.as_deref(), Some("msg_1"));
        assert_eq!(kept.session_told("ses_dropped").await.told_until, Some(9 * hour), "as the older box left it");
        kept.forget_sessions(vec!["ses_old0".into()]).await;
        assert_eq!(kept.session_told("ses_old0").await.request, None);
        assert_eq!(kept.session_told("ses_old1").await.request.as_deref(), Some("msg_1"));
        // An older box ran again since, and may have let some go.
        let mut told = kept.told().await.unwrap();
        told["since"] = json!(now() + 20 * hour);
        kept.write("told.json", &told);
        assert_eq!(kept.session_told("ses_dropped").await.told_until, Some(told["since"].as_u64().unwrap() - hour));
    }

    // Lines wait in the file until the message they went in is known to be there, so a box that
    // stops on the way sends them again under the same id; what came meanwhile stays.
    #[tokio::test]
    async fn lines_wait_until_their_message_is_there() {
        let run = tempfile::tempdir().unwrap();
        let kept = Kept::new(run.path());
        let lines = || async { kept.waiting_for("ses_bot").await.map(|waiting| waiting.lines).unwrap_or_default() };
        for line in ["first", "first", "next"] {
            kept.add_line("ses_bot", line.into(), None).await;
        }
        let waiting = kept.to_send("ses_bot").await.unwrap();
        let tried = Tried { id: "msg_1".into(), at: 5, lines: 2, asks: false, replaces: Vec::new(), folded: 0 };
        let made = Waiting { tried: Some(tried), ..waiting.clone() };
        assert!(kept.make_of("ses_bot", waiting.lines, Some(made)).await);
        kept.add_line("ses_bot", "later".into(), None).await;
        let again = Kept::new(run.path()).to_send("ses_bot").await.unwrap();
        assert_eq!((again.lines.len(), again.tried.unwrap().id.as_str()), (4, "msg_1"));
        assert!(kept.sent("ses_bot", "msg_other").await, "another message's");
        assert_eq!(lines().await.len(), 4);
        assert!(kept.sent("ses_bot", "msg_1").await);
        assert_eq!(lines().await, ["next", "later"]);
        // Dropped by a stop as it was being sent: what came since isn't taken for it.
        assert!(!kept.make_of("ses_bot", vec!["gone".into()], None).await);
        assert!(kept.make_of("ses_bot", vec!["next".into(), "later".into()], None).await);
        assert!(kept.waiting_for("ses_bot").await.is_none());
    }

    // A report kept to be sent says what it tells, so a box that stopped before noting that notes
    // it as it starts; once noted, or told of since, not again.
    #[tokio::test]
    async fn a_report_kept_but_not_noted_is_noted_as_the_box_starts() {
        let run = tempfile::tempdir().unwrap();
        let kept = Kept::new(run.path());
        let report = |request: &str, at| Report {
            session: "ses_one".into(),
            note: Note { request: Some(request.into()), at: Some(at), ..Note::default() },
        };
        kept.add_report_now("ses_bot", "done".into(), report("msg_1", 5), 5);
        kept.note_reports().await;
        assert_eq!(kept.session_told("ses_one").await.request.as_deref(), Some("msg_1"));
        kept.tell_report("ses_bot", "more".into(), report("msg_2", 6), 6, None).await;
        kept.note_reports().await;
        assert_eq!(kept.session_told("ses_one").await.request.as_deref(), Some("msg_2"));
        assert_eq!(kept.waiting_for("ses_bot").await.unwrap().lines, ["done", "more"]);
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
            ended: BTreeMap::new(),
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
        let ask = AskLine { session: "ses_a".into(), ask: "frm_1".into(), reminder: false };
        let open = AskLine { session: "ses_a".into(), ask: "frm_2".into(), reminder: false };
        let sent = |id: &str, lines: &[&str], replaces: &[&str]| Unread {
            id: id.into(),
            lines: lines.iter().map(|line| (*line).to_owned()).collect(),
            ask_lines: BTreeMap::from([("asks one".to_owned(), ask.clone()), ("asks two".to_owned(), open.clone())]),
            ended: BTreeMap::new(),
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
    async fn waiting_for_another_change_does_not_block_the_runtime() {
        let run = tempfile::tempdir().unwrap();
        let kept = Kept::new(run.path());
        let (release, held) = std::sync::mpsc::channel();
        let changing = tokio::spawn(IO.run(move || held.recv().unwrap()));
        tokio::task::yield_now().await;
        // (On the test's one thread: it runs only while the wait for the lane leaves that free.)
        let released = tokio::spawn(async move { release.send(()).unwrap() });
        kept.note_told("ses_one", Note { at: Some(5), ..Note::default() }, None).await;
        assert!(released.is_finished(), "the runtime waited on another change");
        changing.await.unwrap().unwrap();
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
