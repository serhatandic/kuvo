//! The sender: one task that takes events, keeps failures on disk, and sends in batches. It
//! wakes only for an event, a batch that's due, or the day's summary.

use std::{
    sync::{Mutex, MutexGuard, OnceLock},
    time::Duration,
};

use serde_json::{Map, Value, json};
use tokio::{
    sync::{mpsc, oneshot, watch},
    time::{Instant, sleep_until},
};

use crate::{
    catalog::{self, AnalyticsPreferenceChanged, BOX_SCHEMA, DESKTOP_SCHEMA, Event, Surface},
    store::{self, DAY_MS, Identity, Local, Outgoing, PendingOff, Store, Taken},
    values::{Commit, Seconds, Version, Word},
};

/// Where batches go: our own ingest, which holds OpenPanel's secret (docs/architecture/telemetry.md).
pub const ENDPOINT: &str = "https://api.kuvo.run/analytics/v1/batch";
/// How long events wait to go together.
const BATCH: Duration = Duration::from_secs(180);
const BATCH_EVENTS: usize = 100;
const BATCH_BYTES: usize = 60_000;
/// Events kept in memory while sending fails.
const MEMORY_EVENTS: usize = 1000;
/// Events kept in memory while the setup's switch hasn't reached the sender yet.
const EARLY_EVENTS: usize = 100;
const FIRST_RETRY: Duration = Duration::from_secs(1);
const LAST_RETRY: Duration = Duration::from_secs(300);
/// The events that wait on disk until they're sent.
const DURABLE: &[&str] = &[
    "system_crashed",
    "system_unclean_exit",
    "system_operation_failed",
    "system_stalled",
    "agent_crashed",
    "update_step",
];

/// Why a computer doesn't send.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// The first-launch note hasn't been shown yet: nothing starts before it.
    NotShown,
    DoNotTrack,
    Ci,
    Development,
    Unreadable,
    /// The setup's main computer hasn't said how the switch stands now.
    Waiting,
}

impl Why {
    pub fn word(self) -> &'static str {
        match self {
            Self::NotShown => "notShown",
            Self::DoNotTrack => "doNotTrack",
            Self::Ci => "ci",
            Self::Development => "development",
            Self::Unreadable => "unreadable",
            Self::Waiting => "waiting",
        }
    }
}

/// The setup's switch, as its main computer keeps it for all its computers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SetupSwitch {
    /// Outside a setup or starting one. This computer's own switch holds.
    Local,
    /// The setup's value hasn't reached this computer. Its own switch still holds,
    /// but its own ID can't tell us who started the setup.
    Unconfirmed,
    /// `revision`: which of the main computer's changes to the setup's value this is.
    /// `setup_since`: the UTC date (`YYYY-MM-DD`) the setup's random ID was made, when known.
    /// `taken`: the number of this computer's last choice in that value (0: none of its own is),
    /// where the main computer keeps them. `epoch`: which main computer's value it is.
    Kept { enabled: bool, noted: bool, setup_id: String, setup_since: Option<String>, revision: u64, taken: Option<u64>, epoch: u64 },
    Unreadable,
}

impl SetupSwitch {
    /// Whether it turns sharing off here, whatever this computer's own switch says.
    fn is_off(&self) -> bool {
        matches!(self, Self::Kept { enabled: false, .. } | Self::Unreadable)
    }
}

// Both transitions advance the signed revision, including on beta main computers.
// An on that skipped an intermediate revision may have crossed an off. Discard
// that batch even if the clocks disagree or the sender restarted in between.
fn missed_off(previous: Option<&(String, u64)>, setup: &SetupSwitch) -> bool {
    matches!((previous, setup),
        (Some((id, before)), SetupSwitch::Kept { enabled: true, setup_id, revision, .. })
        if setup_id == id && *revision > before.saturating_add(1))
}

/// Whether this computer's own "off", not yet in the setup's value as it reached this computer,
/// still holds here. It holds until the main computer has said it took it and the value here is
/// that setup's and has that very choice; then the setup's value is the newer word (off, or an
/// "on" made after it). A value that doesn't say whose choices it has (an older main computer's)
/// has it from the change that took it on. No computer's clock is compared with another's.
pub fn pending_off_stands(pending: &PendingOff, setup: &SetupSwitch) -> bool {
    match (&pending.taken, setup) {
        (Some(taken), SetupSwitch::Kept { revision, setup_id, taken: here, epoch, .. }) => {
            *setup_id != taken.setup_id || match (taken.at, here) {
                (Some(at), Some(here)) => *here < at || taken.epoch == Some(*epoch) && *revision < taken.revision,
                _ => *revision < taken.revision,
            }
        }
        _ => true,
    }
}

/// Whether a pending "off" is passed on again: the value here is another setup's than took it, or
/// a main computer's that never had it (another took over before the "off" reached it).
fn pass_again(taken: &Taken, setup: &SetupSwitch) -> bool {
    let SetupSwitch::Kept { revision, setup_id, taken: here, epoch, .. } = setup else { return false };
    *setup_id != taken.setup_id
        || taken.epoch.is_some_and(|by| by < *epoch)
        || taken.at.is_some() && here.is_some() && *revision >= taken.revision
}

/// How the switch stands here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    pub enabled: bool,
    /// The first-launch note was shown, here or on another of the setup's computers.
    pub noted: bool,
    pub sending: bool,
    /// What's recorded waits here: since this computer started or connected, its setup's main
    /// computer hasn't said how the switch stands now.
    pub waiting: bool,
    pub why: Option<Why>,
    pub setup_wide: bool,
    /// Turned off here, and not yet in the setup's value here: it holds here meanwhile, and this
    /// computer passes it to the main computer until it's taken.
    pub pending_off: Option<PendingOff>,
    /// Made when sending first starts; none before.
    pub identity: Option<Identity>,
}

impl Status {
    /// Whether the app should show the first-launch note now: it hasn't been shown for the
    /// setup, analytics are on, and this computer would send once it is. Never where nothing
    /// would be sent anyway (turned off, `DO_NOT_TRACK`, CI, a development build, unreadable).
    pub fn note_due(&self) -> bool {
        self.enabled && self.why == Some(Why::NotShown)
    }
}

/// Where and whether this build sends, from its environment.
#[derive(Clone, Debug)]
pub struct Config {
    pub version: String,
    /// The commit a release was built from, for crash reports.
    pub commit: Option<String>,
    /// When this process started, for the uptime of a crash or a run that didn't stop cleanly.
    pub process_started: Option<std::time::Instant>,
    pub endpoint: Result<String, Why>,
    pub batch: Duration,
}

impl Config {
    /// Without the resident's release decision only a local capture server is available.
    pub fn from_env(version: &str, var: impl Fn(&str) -> Option<String>) -> Self {
        Self::for_resident(version, false, var)
    }

    /// The resident owns the stamp. DO_NOT_TRACK and CI win even on a release.
    pub fn for_resident(version: &str, live: bool, var: impl Fn(&str) -> Option<String>) -> Self {
        let set = |name| var(name).is_some_and(|value| !value.is_empty());
        let capture = var("KUVO_TEST_ANALYTICS_URL").filter(|url| loopback(url));
        let endpoint = if var("DO_NOT_TRACK").is_some_and(|v| matches!(v.trim(), "1" | "true" | "yes")) {
            Err(Why::DoNotTrack)
        } else if set("CI") {
            Err(Why::Ci)
        } else if !live {
            capture.ok_or(Why::Development)
        } else {
            Ok(ENDPOINT.into())
        };
        let batch = var("KUVO_TEST_ANALYTICS_BATCH_MS")
            .filter(|_| !live)
            .and_then(|ms| ms.parse().ok())
            .map_or(BATCH, Duration::from_millis);
        Self { version: version.into(), commit: None, process_started: None, endpoint, batch }
    }
}

static PHASE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// What this process is doing now, for a crash report's fixed `phase` word.
pub fn set_phase(phase: catalog::CrashPhase) {
    use catalog::CrashPhase;
    let value = match phase {
        CrashPhase::Other => 0,
        CrashPhase::Startup => 1,
        CrashPhase::Turn => 2,
        CrashPhase::Idle => 3,
        CrashPhase::Update => 4,
    };
    PHASE.store(value, std::sync::atomic::Ordering::Relaxed);
}

pub fn phase() -> catalog::CrashPhase {
    use catalog::CrashPhase;
    match PHASE.load(std::sync::atomic::Ordering::Relaxed) {
        1 => CrashPhase::Startup,
        2 => CrashPhase::Turn,
        3 => CrashPhase::Idle,
        4 => CrashPhase::Update,
        _ => CrashPhase::Other,
    }
}

fn loopback(url: &str) -> bool {
    reqwest::Url::parse(url).is_ok_and(|url| {
        url.scheme() == "http" && matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"))
    })
}

pub use kuvo_store::now_ms_u64 as now_ms;

/// What the day's inventory reads, when it's due.
pub type Inventory =
    std::sync::Arc<dyn Fn() -> std::pin::Pin<Box<dyn std::future::Future<Output = Event> + Send>> + Send + Sync>;

/// The box's own price list: a model's name as the list has it and, for these tokens (input,
/// cached, cache-written, output), what they'd cost; `None` for a model it doesn't list.
/// `reported` is `true` when the agent itself reported the model name (allowing hand-written alias
/// rules); `false` when it is only the picked id (exact price-list names only).
pub type Pricer =
    std::sync::Arc<dyn Fn(&str, bool, [u64; 4]) -> Option<(String, Option<f64>)> + Send + Sync>;

enum Msg {
    Event(Outgoing, Option<(String, bool)>),
    Pricer(Pricer),
    Pause(Duration),
    Pages(u64),
    Inventory(Inventory),
    /// The setup's switch as it's kept here, whether that's surely the main computer's now, and
    /// who waits until it holds here.
    Setup(SetupSwitch, bool, oneshot::Sender<()>),
    Change(Option<bool>, bool, oneshot::Sender<std::io::Result<()>>),
    Taken(u64, Option<Taken>, oneshot::Sender<()>),
    Flush(oneshot::Sender<()>),
}

/// The handle every part of the box records through.
#[derive(Clone)]
pub struct Analytics {
    tx: mpsc::UnboundedSender<Msg>,
    wakes: std::sync::Arc<std::sync::atomic::AtomicU64>,
    status: watch::Receiver<Status>,
    /// How many times sharing was turned off, counted before the sender's told: a send under way
    /// stops for one, rather than finish what was recorded before it.
    offs: std::sync::Arc<watch::Sender<u64>>,
    store: Store,
}

static RECORDER: OnceLock<Analytics> = OnceLock::new();
static WRITES: Mutex<()> = Mutex::new(());

/// Serializes pending-state writes with turning sharing off, so a write already under way
/// finishes before its file is cleared and no new one starts after the status turns off.
pub(crate) fn writing() -> MutexGuard<'static, ()> {
    WRITES.lock().unwrap_or_else(|error| error.into_inner())
}

/// Record an event from anywhere in the box, once its sender runs. Analytics are a concern of
/// every part, like its log, so this is the one process-wide hook rather than a handle passed
/// through each constructor.
pub fn record(event: impl Into<Event>) {
    if let Some(analytics) = RECORDER.get() {
        analytics.record(event);
    }
}

/// Kuvo's browser opened this many pages: they go as one number in the day's summary.
pub fn pages_opened(pages: u64) {
    if let Some(analytics) = RECORDER.get() {
        let _ = analytics.tx.send(Msg::Pages(pages));
    }
}

/// The sender, where one runs in this process.
pub fn current() -> Option<&'static Analytics> {
    RECORDER.get()
}

/// Whether analytics are on and this computer is sending now.
pub fn sending() -> bool {
    current().is_some_and(|analytics| analytics.status().sending)
}

fn crash_event(mark: store::CrashMark, fallback: Option<&str>, at: u64) -> Outgoing {
    let commit = mark.commit.as_deref().and_then(Commit::new).or_else(|| fallback.and_then(Commit::new));
    let phase = mark.phase.as_deref().and_then(|phase| phase.parse().ok());
    let uptime_s = mark.uptime_s.and_then(Seconds::new);
    let event = Event::from(catalog::SystemCrashed { commit, phase, uptime_s });
    Outgoing { name: event.name().into(), at, properties: event.properties() }
}

impl Analytics {
    /// Start the sender for a computer whose analytics live in `folder`.
    pub fn start(folder: std::path::PathBuf, config: Config) -> (Self, Ended) {
        let store = Store::new(folder);
        let (tx, rx) = mpsc::unbounded_channel();
        let local = store.local();
        let (offs, off) = watch::channel(0);
        let mut sender = Sender {
            offs: off,
            offs_taken: 0,
            status: watch::channel(status(&config, &local, &SetupSwitch::Local, None)).0,
            queue: Vec::new(),
            store: store.clone(),
            config,
            identity: None,
            own_setup: None,
            held: Vec::new(),
            local,
            setup: SetupSwitch::Local,
            known: false,
            waiting: false,
            early: Vec::new(),
            pending: Vec::new(),
            due: None,
            daily: store::Daily::default(),
            inventory: None,
            pricer: None,
            sampled: None,
            started: Instant::now(),
            wakes: Default::default(),
            retry: FIRST_RETRY,
            client: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(15))
                .build()
                .unwrap_or_default(),
        };
        // Nothing is read or written before sending starts: not even the computer's IDs. Nor is
        // anything cleared: until the setup's switch reaches the sender (`setup_switch`) or the
        // person changes it here, this computer's own switch may be out of date.
        sender.refresh();
        let wakes = sender.wakes.clone();
        let analytics = Self { tx, wakes, status: sender.status.subscribe(), offs: offs.into(), store };
        let (done, ended) = oneshot::channel();
        drop(tokio::spawn(async move {
            sender.run(rx).await;
            let _ = done.send(());
        }));
        (analytics, Ended(ended))
    }

    /// Resolves once this computer sends: after the note was shown, with analytics on.
    pub async fn sending_starts(&self) {
        let mut status = self.status.clone();
        let _ = status.wait_for(|status| status.sending).await;
    }

    /// Make this the box's recorder (`record`).
    pub fn install(&self) {
        let _ = RECORDER.set(self.clone());
    }

    /// Called from the panic hook, possibly inside a writer. Hold the status read guard
    /// through the write so switching off cannot finish clearing the mark before we write it.
    /// Never take WRITES here, as the panicking thread may already hold it.
    pub fn crashed(&self, mark: store::CrashMark) {
        let status = self.status.borrow();
        if !status.sending {
            return;
        }
        let at = self.store.keep_crash(&mark).ok().and_then(|_| self.store.crash_time());
        let crash = crash_event(mark, None, at.unwrap_or_else(now_ms));
        let _ = self.tx.send(Msg::Event(crash, None));
    }

    pub fn record(&self, event: impl Into<Event>) {
        let event = event.into();
        let pricing = match &event {
            Event::TurnFinished(turn) => {
                turn.model.as_ref().map(|model| (model.raw().to_owned(), model.is_reported()))
            }
            _ => None,
        };
        let at = now_ms();
        let _ = self.tx.send(Msg::Event(
            Outgoing { name: event.name().into(), at, properties: event.properties() },
            pricing,
        ));
    }

    /// Events from the app: taken only when every one is one of the app's on the list.
    pub fn record_app(&self, events: Vec<(String, Map<String, Value>)>) -> Result<usize, String> {
        for (name, properties) in &events {
            let spec = catalog::check(name, properties)?;
            if spec.surface != Surface::Desktop || properties.keys().any(|key| spec.kind_of(key).is_none()) {
                return Err(format!("{name} isn't one of the app's events"));
            }
        }
        let taken = events.len();
        for (name, mut properties) in events {
            properties.insert("surface".into(), "desktop".into());
            let _ = self.tx.send(Msg::Event(Outgoing { name, at: now_ms(), properties }, None));
        }
        Ok(taken)
    }

    /// Kuvo was unresponsive this long (from the stall watch).
    pub fn pause(&self, length: Duration) {
        let _ = self.tx.send(Msg::Pause(length));
    }

    /// How a turn's model is named and priced.
    pub fn price_with(&self, pricer: Pricer) {
        let _ = self.tx.send(Msg::Pricer(pricer));
    }

    /// How the day's inventory is read.
    pub fn inventory(&self, read: Inventory) {
        let _ = self.tx.send(Msg::Inventory(read));
    }

    /// The setup's switch as it stands now. Once this returns it holds here, and `status` says so.
    pub async fn setup_switch(&self, switch: SetupSwitch) {
        self.setup(switch, true).await;
    }

    /// The setup's switch as this computer last had it, before the main computer has said how it
    /// stands now: an "off" holds, and with an "on" nothing goes yet (a few events wait here).
    pub async fn setup_unheard(&self, switch: SetupSwitch) {
        self.setup(switch, false).await;
    }

    async fn setup(&self, switch: SetupSwitch, heard: bool) {
        if switch.is_off() {
            self.offs.send_modify(|offs| *offs += 1);
        }
        let (reply, held) = oneshot::channel();
        if self.tx.send(Msg::Setup(switch, heard, reply)).is_ok() {
            let _ = held.await;
        }
    }

    /// Turn analytics on or off here, or say the first-launch note was shown (`noted`). Off
    /// clears what waits, and then only says that it was turned off.
    pub async fn change(&self, enabled: Option<bool>, noted: bool) -> std::io::Result<()> {
        let (reply, answer) = oneshot::channel();
        if enabled == Some(false) {
            self.offs.send_modify(|offs| *offs += 1);
        }
        let _ = self.tx.send(Msg::Change(enabled, noted, reply));
        answer.await.unwrap_or_else(|_| Err(std::io::Error::other("analytics stopped")))
    }

    /// The main computer took the pending "off" `id`, in this setup and change of its value. Once
    /// this returns, `status` says so.
    pub async fn taken(&self, id: u64, taken: Taken) {
        let (reply, held) = oneshot::channel();
        if self.tx.send(Msg::Taken(id, Some(taken), reply)).is_ok() {
            let _ = held.await;
        }
    }

    /// Send what waits now (at shutdown, and in tests).
    pub async fn flush(&self) {
        let (reply, answer) = oneshot::channel();
        if self.tx.send(Msg::Flush(reply)).is_ok() {
            let _ = answer.await;
        }
    }

    pub fn status(&self) -> Status {
        self.status.borrow().clone()
    }

    /// The switch as it stands here, each time it changes.
    pub fn watch_status(&self) -> watch::Receiver<Status> {
        self.status.clone()
    }

    /// How many times the sender woke since it started.
    pub fn wakes(&self) -> u64 {
        self.wakes.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn store(&self) -> &Store {
        &self.store
    }

    /// Keeps the current uptime in `run/analytics/running` while sharing is on, so an unclean
    /// exit can say how long the previous run had been up.
    pub fn heartbeat(&self, uptime_s: u64) {
        self.while_sending(|store| store.heartbeat(uptime_s));
    }

    /// Runs `write` only while sharing is on, and never at the same time as turning it off
    /// clears what waits: a write that starts here can't leave a file behind afterwards.
    pub fn while_sending<T>(&self, write: impl FnOnce(&Store) -> T) -> Option<T> {
        let _writing = writing();
        // A panic inside write can read the status again in the panic hook.
        let sending = self.status.borrow().sending;
        sending.then(|| write(&self.store))
    }
}

/// Resolves when the sender has stopped.
pub struct Ended(oneshot::Receiver<()>);

impl Ended {
    pub async fn wait(self) {
        let _ = self.0.await;
    }
}

fn status(config: &Config, local: &Local, setup: &SetupSwitch, identity: Option<&Identity>) -> Status {
    let (mut enabled, mut noted, readable, setup_wide) = match setup {
        SetupSwitch::Kept { enabled, noted, .. } => (*enabled, *noted, true, true),
        SetupSwitch::Unreadable => (false, false, false, true),
        SetupSwitch::Local | SetupSwitch::Unconfirmed => match local {
            Local::Kept { enabled, noted, .. } => (enabled.unwrap_or(true), *noted, true, false),
            Local::Unreadable => (false, false, false, false),
        },
    };
    // This computer's own switch, unreadable: it may have held an "off", so off here too.
    if *local == Local::Unreadable {
        enabled = false;
    }
    // Turned off here and not yet taken by the setup: off here, whatever the setup said before.
    let pending_off = match local {
        Local::Kept { pending_off: Some(pending), .. } if pending_off_stands(pending, setup) => Some(pending.clone()),
        _ => None,
    };
    if pending_off.is_some() {
        enabled = false;
        // (Turned off in the note: that it was shown goes with the "off".)
        noted |= matches!(local, Local::Kept { noted: true, .. });
    }
    let why = config
        .endpoint
        .as_ref()
        .err()
        .copied()
        .or((!readable).then_some(Why::Unreadable))
        .or((!noted).then_some(Why::NotShown));
    Status {
        enabled,
        noted,
        sending: enabled && why.is_none(),
        waiting: false,
        why,
        setup_wide,
        pending_off,
        identity: identity.cloned(),
    }
}

struct Sender {
    store: Store,
    config: Config,
    identity: Option<Identity>,
    /// The setup ID from identity.json, before adopting a shared ID in memory.
    own_setup: Option<String>,
    /// What sending's start found, taken as soon as it sends.
    held: Vec<Outgoing>,
    local: Local,
    setup: SetupSwitch,
    /// The setup's switch reached the sender, or the person changed it here: until then nothing
    /// is sent, written or cleared, and events wait in memory (`early`).
    known: bool,
    /// The main computer hasn't said how the setup's switch stands now: nothing goes.
    waiting: bool,
    early: Vec<(Outgoing, Option<(String, bool)>)>,
    status: watch::Sender<Status>,
    /// The offs asked for, and how many of them reached here: a send stops while they differ.
    offs: watch::Receiver<u64>,
    offs_taken: u64,
    /// Events in memory, and the failures also kept on disk.
    pending: Vec<Outgoing>,
    queue: Vec<Outgoing>,
    due: Option<Instant>,
    daily: store::Daily,
    inventory: Option<Inventory>,
    pricer: Option<Pricer>,
    /// The last sample of processor time, to measure use since.
    sampled: Option<(Instant, Duration)>,
    started: Instant,
    /// How many times the task woke, for the idle test.
    wakes: std::sync::Arc<std::sync::atomic::AtomicU64>,
    retry: Duration,
    client: reqwest::Client,
}

impl Sender {
    async fn run(&mut self, mut rx: mpsc::UnboundedReceiver<Msg>) {
        let mut first = true;
        loop {
            if !std::mem::replace(&mut first, false) {
                self.wakes.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
            let daily = Instant::now()
                + Duration::from_millis((self.daily.last + DAY_MS).saturating_sub(now_ms()));
            let message = tokio::select! {
                message = rx.recv() => message,
                () = sleep_until(daily), if self.sending() => {
                    self.day().await;
                    continue;
                }
                () = sleep_until(self.due.unwrap_or_else(Instant::now)), if self.due.is_some() => {
                    self.due = None;
                    self.send().await;
                    continue;
                }
            };
            match message {
                None => {
                    self.send().await;
                    return;
                }
                Some(Msg::Event(event, pricing)) if !self.known => {
                    if self.early.len() < EARLY_EVENTS {
                        self.early.push((event, pricing));
                    }
                }
                Some(Msg::Event(event, pricing)) => self.take(event, pricing),
                Some(Msg::Pause(length)) => {
                    if !self.sending() {
                        continue;
                    }
                    let bucket = [100, 500, 2000, 10_000]
                        .iter()
                        .rposition(|ms| length >= Duration::from_millis(*ms));
                    if let Some(bucket) = bucket {
                        self.daily.pauses[bucket] += 1;
                    }
                }
                Some(Msg::Pages(pages)) => {
                    if self.sending() {
                        *self.daily.counts.entry("pages_opened".into()).or_default() += pages;
                    }
                }
                Some(Msg::Inventory(read)) => self.inventory = Some(read),
                Some(Msg::Pricer(pricer)) => self.pricer = Some(pricer),
                Some(Msg::Setup(switch, heard, reply)) => {
                    self.offs_taken += u64::from(switch.is_off());
                    // An older "on" of the same setup, read before a newer value reached here
                    // and sent late, never replaces it (an older "off" may: it only stops more).
                    let older_on = matches!(
                        (&switch, &self.setup),
                        (
                            SetupSwitch::Kept { enabled: true, setup_id, revision, .. },
                            SetupSwitch::Kept { setup_id: now_id, revision: now, .. },
                        ) if setup_id == now_id && revision < now
                    );
                    let waited = std::mem::replace(&mut self.waiting, !heard);
                    if !older_on {
                        self.setup = switch;
                        // (An "off" always holds. An "on" a computer starts with may be out of date.)
                        self.known |= heard || self.setup.is_off();
                    }
                    if !older_on || waited != self.waiting {
                        self.refresh();
                    }
                    if waited && heard && self.sending() && !(self.queue.is_empty() && self.pending.is_empty()) {
                        self.due.get_or_insert_with(Instant::now);
                    }
                    let _ = reply.send(());
                }
                Some(Msg::Change(enabled, noted, reply)) => {
                    self.known |= !self.waiting || enabled == Some(false);
                    self.offs_taken += u64::from(enabled == Some(false));
                    let was = self.sending() && !self.waiting;
                    // Off holds, and what waited is gone, before anything is said of it.
                    let _ = reply.send(self.change(enabled, noted));
                    if was && enabled == Some(false) {
                        self.say_off().await;
                    }
                }
                Some(Msg::Taken(id, taken, reply)) => {
                    self.taken(id, taken);
                    let _ = reply.send(());
                }
                Some(Msg::Flush(reply)) => {
                    self.send().await;
                    let _ = reply.send(());
                }
            }
        }
    }

    fn sending(&self) -> bool {
        self.status.borrow().sending
    }

    fn refresh(&mut self) {
        self.settle_pending_off();
        let mut was_sending = self.sending();
        let mut status = status(&self.config, &self.local, &self.setup, self.identity.as_ref());
        status.waiting = self.waiting && status.enabled;
        if status.waiting && status.why.is_none() {
            status.why = Some(Why::Waiting);
        }
        if !self.known {
            // Remember the last on seen before connecting, even on a beta home
            // that never saved a switch revision beside the waiting events.
            if let SetupSwitch::Kept { enabled: true, setup_id, revision, .. } = &self.setup {
                self.daily.sharing.get_or_insert_with(|| (setup_id.clone(), *revision));
            }
            status.sending = false;
            self.status.send_replace(status);
            return;
        }
        if status.sending {
            let mut unmarked = false;
            if self.identity.is_none() {
                let earlier = self.daily.sharing.take();
                self.daily = self.store.daily();
                // A beta day may predate the very first switch seen on this
                // run. Its events have no proof they were collected since off.
                unmarked = self.daily.sharing.is_none() && matches!(self.setup, SetupSwitch::Kept { revision: 2.., .. })
                    && self.store.has_unmarked_usage(&self.daily, earlier.is_some());
                self.daily.sharing = self.daily.sharing.take().or(earlier);
            }
            if unmarked || missed_off(self.daily.sharing.as_ref(), &self.setup) {
                self.status.send_modify(|status| status.sending = false);
                if let Err(error) = self.forget() {
                    // Keep the previous revision until the durable queue is gone.
                    eprintln!("analytics: couldn’t discard earlier usage: {error}");
                    status.sending = false;
                    self.status.send_replace(status);
                    return;
                }
                was_sending = false;
            }
            if let SetupSwitch::Kept { setup_id, revision, .. } = &self.setup {
                let sharing = (setup_id.clone(), *revision);
                if self.daily.sharing.as_ref() != Some(&sharing) {
                    self.daily.sharing = Some(sharing);
                    if self.daily.last != 0 && self.store.keep_daily(&self.daily).is_err() {
                        status.sending = false;
                    }
                }
            }
        }
        if status.sending && self.identity.is_none() {
            match self.begin() {
                Ok(identity) => status.identity = Some(identity),
                Err(error) => {
                    eprintln!("analytics: couldn't start: {error}");
                    status.sending = false;
                }
            }
        } else if status.sending && !was_sending && self.identity.is_some() {
            // Sharing came back on in this run: forget() ended the run and cleared its daily
            // state, so mark this run as going again and start a fresh day.
            let uptime_s = self.config.process_started.map_or(0, |at| at.elapsed().as_secs());
            if let Err(error) = self.store.began(&self.config.version, uptime_s) {
                eprintln!("analytics: couldn't mark this run as going again: {error}");
            }
            if self.daily.last == 0 {
                self.daily.last = now_ms();
                let _ = self.store.keep_daily(&self.daily);
            }
        }
        if let (Some(identity), SetupSwitch::Kept { setup_id, .. }) = (&mut self.identity, &self.setup)
            && crate::values::Id::new(setup_id).is_some()
        {
            identity.setup = setup_id.clone();
            status.identity = Some(identity.clone());
        }
        let sending = status.sending;
        // Mark the boundary synchronously, before acknowledging a local change or publishing
        // the new status. A watcher can miss an off/on pair between two reads.
        if sending && !was_sending && let Err(error) = self.store.start_updates() {
            eprintln!("analytics: couldn't mark the start of update reporting: {error}");
        }
        self.status.send_replace(status);
        if !sending {
            let _ = self.forget();
        }
        for event in std::mem::take(&mut self.held) {
            self.take(event, None);
        }
        for (event, pricing) in std::mem::take(&mut self.early) {
            self.take(event, pricing);
        }
    }

    /// An "off" made here that the setup's value here has taken stops being pending. (Where that
    /// can't be written it stays pending, so it still holds.)
    /// (Also: one the setup or main computer here now never had is passed on again.)
    fn settle_pending_off(&mut self) {
        let Local::Kept { enabled, noted, pending_off: Some(pending) } = &self.local else { return };
        let (enabled, noted) = (*enabled, *noted);
        let pending_off = match (&pending.taken, &self.setup) {
            _ if !pending_off_stands(pending, &self.setup) => None,
            (Some(taken), setup) if pass_again(taken, setup) => {
                Some(PendingOff { id: pending.id, taken: None })
            }
            _ => return,
        };
        // (Where that can't be written, memory and the file disagree only in the safe direction
        // after a restart: still pending.)
        if let Err(error) = self.store.set_local(enabled, noted, pending_off.clone()) {
            eprintln!("analytics: couldn't note the setup took this computer's off: {error}");
            if pending_off.is_none() {
                return;
            }
        }
        self.local = Local::Kept { enabled, noted, pending_off };
    }

    fn taken(&mut self, id: u64, taken: Option<Taken>) {
        let Local::Kept { enabled, noted, pending_off: Some(pending) } = &self.local else { return };
        if pending.id != id {
            return;
        }
        let (enabled, noted) = (*enabled, *noted);
        let pending_off = Some(PendingOff { id, taken });
        // (Kept in memory even where it can't be written: it's passed on again after a restart.)
        if let Err(error) = self.store.set_local(enabled, noted, pending_off.clone()) {
            eprintln!("analytics: couldn't note the setup took this computer's off: {error}");
        }
        self.local = Local::Kept { enabled, noted, pending_off };
        self.refresh();
    }

    /// Sending starts: the computer's IDs (made the first time), what waited from earlier runs,
    /// and what the last run left: an unclean end, or a crash.
    fn begin(&mut self) -> std::io::Result<Identity> {
        let (identity, new) = self.store.identity()?;
        self.queue = self.store.queue(now_ms());
        if !self.queue.is_empty() {
            self.due = Some(Instant::now());
        }
        if self.daily.last == 0 {
            self.daily.last = now_ms();
            self.store.keep_daily(&self.daily)?;
        }
        let uptime_s = self.config.process_started.map_or(0, |at| at.elapsed().as_secs());
        let previous = self.store.began(&self.config.version, uptime_s)?;
        let outgoing = |event: Event| Outgoing {
            name: event.name().into(), at: now_ms(), properties: event.properties(),
        };
        if new {
            self.held.push(outgoing(catalog::BoxInstalled {}.into()));
        }
        if let Some(mark) = self.store.crash_mark() {
            let at = self.store.crash_time();
            // The reporting build's fallback commit can change across an upgrade. Only
            // a commit recorded by the crashing build identifies the crash.
            let recorded_commit = mark.commit.is_some();
            let crash = crash_event(mark, self.config.commit.as_deref(), at.unwrap_or_else(now_ms));
            // A kill between persisting the queue and clearing the marker leaves both copies.
            // A later crash in the same phase with the same uptime still has its own time.
            if self.queue.iter().any(|queued| {
                queued.name == crash.name && Some(queued.at) == at
                    && ["phase", "uptime_s"].iter().all(|key| queued.properties.get(*key) == crash.properties.get(*key))
                    && (!recorded_commit || queued.properties.get("commit") == crash.properties.get("commit"))
            }) {
                self.store.clear_crash();
            } else {
                self.held.push(crash);
            }
        }
        if let Some((previous, uptime_s)) = previous {
            let previous_version = Version::new(previous.trim());
            let previous_uptime_s = uptime_s.and_then(Seconds::new);
            self.held.push(outgoing(catalog::SystemUncleanExit { previous_version, previous_uptime_s }.into()));
        }
        self.own_setup = Some(identity.setup.clone());
        self.identity = Some(identity.clone());
        Ok(identity)
    }

    /// Nothing waits once analytics are off.
    fn forget(&mut self) -> std::io::Result<()> {
        let _writing = writing();
        self.early.clear();
        self.held.clear();
        self.pending.clear();
        self.queue.clear();
        self.due = None;
        self.sampled = None;
        // Try every removal even if one fails. The day and its revision
        // are the receipt, so they must be the last thing to go.
        self.store.keep_queue(&[])
            .and(crate::limits::forget(&self.store))
            .and(crate::routines::forget(&self.store))
            .and(crate::tasks::forget(&self.store))
            .and(self.store.remove_named("update-seen"))
            .and(self.store.remove_named("running"))
            .and(self.store.remove_named("crashed"))
            .and(self.store.remove_named(store::VERSIONS))?;
        self.store.remove_named("daily.json")?;
        self.daily = store::Daily::default();
        Ok(())
    }

    fn take(&mut self, event: Outgoing, pricing: Option<(String, bool)>) {
        if !self.sending() {
            return;
        }
        let Some(event) = self.complete(event, pricing) else { return };
        self.count(&event);
        if DURABLE.contains(&event.name.as_str()) {
            let crash_at = (event.name == "system_crashed").then_some(event.at);
            self.queue.push(event);
            store::trim_queue(&mut self.queue, now_ms());
            match self.store.keep_queue(&self.queue) {
                Ok(()) => {
                    if let Some(at) = crash_at && self.store.crash_time().is_none_or(|time| time == at) {
                        self.store.clear_crash();
                    }
                }
                Err(error) => eprintln!("analytics: keeping a failure to send: {error}"),
            }
        } else {
            self.pending.push(event);
            let overflow = self.pending.len().saturating_sub(MEMORY_EVENTS);
            self.pending.drain(..overflow);
        }
        if self.pending.len() + self.queue.len() >= BATCH_EVENTS {
            self.due = Some(Instant::now());
        } else if self.due.is_none() {
            self.due = Some(Instant::now() + self.config.batch);
        }
    }

    /// The event with what every event carries, or none where it isn't one on the list.
    fn complete(&self, mut event: Outgoing, pricing: Option<(String, bool)>) -> Option<Outgoing> {
        let surface = event.properties.get("surface").cloned().unwrap_or_else(|| "box".into());
        let schema = if surface == "desktop" { DESKTOP_SCHEMA } else { BOX_SCHEMA };
        let platform = kuvo_os::platform::Platform::current();
        let os = match platform {
            kuvo_os::platform::Platform::Mac => catalog::Os::Mac,
            kuvo_os::platform::Platform::Linux => catalog::Os::Linux,
            kuvo_os::platform::Platform::Wsl => catalog::Os::Wsl,
            kuvo_os::platform::Platform::Windows => catalog::Os::Windows,
        };
        let cpu = match std::env::consts::ARCH {
            "aarch64" => catalog::Cpu::Arm64,
            "x86_64" => catalog::Cpu::X86_64,
            _ => catalog::Cpu::Other,
        };
        let common = [
            ("surface", surface),
            ("schema", json!(schema)),
            ("version", json!(self.config.version)),
            ("os", json!(os.text())),
            ("cpu", json!(cpu.text())),
        ];
        let identity = self.identity.as_ref()?;
        let common = common.into_iter().chain([
            ("install_id", json!(identity.install)),
            ("setup_id", json!(identity.setup)),
        ]);
        for (key, value) in common {
            event.properties.insert(key.into(), value);
        }
        if event.name == "turn_finished" {
            self.price(&mut event.properties, pricing);
        }
        // The last wall: nothing unlisted goes, whatever made it.
        if let Err(error) = catalog::check(&event.name, &event.properties) {
            eprintln!("analytics: left out {error}");
            return None;
        }
        Some(event)
    }

    /// A turn's model goes by its name on the price list, priced here; any other as `other`.
    fn price(&self, properties: &mut Map<String, Value>, input: Option<(String, bool)>) {
        let (model, reported) = match input {
            Some((raw, reported)) => (raw, reported),
            None => (
                properties.get("model").and_then(Value::as_str).unwrap_or("other").to_owned(),
                false,
            ),
        };
        let custom = properties.get("provider").and_then(Value::as_str) == Some("custom");
        let number = |key: &str| properties.get(key).and_then(Value::as_u64).unwrap_or(0);
        let tokens = ["tokens_input", "tokens_cached", "tokens_cache_written", "tokens_output"].map(number);
        let priced = self
            .pricer
            .as_ref()
            .filter(|_| !custom && model != "other")
            .and_then(|price| price(&model, reported, tokens));
        let (name, cost) = match priced {
            Some((name, cost)) if crate::values::Kind::Model.check(&json!(name)) => (name, cost),
            _ => ("other".into(), None),
        };
        properties.insert("model".into(), json!(name));
        let measured = properties.contains_key("tokens_input") || properties.contains_key("tokens_output");
        match cost.filter(|_| measured).and_then(crate::values::Usd::new) {
            Some(cost) => {
                properties.insert("cost_usd".into(), crate::values::Prop::json(&cost));
            }
            None => {
                properties.remove("cost_usd");
            }
        }
    }

    /// The day's counts, from the events that went by.
    fn count(&mut self, event: &Outgoing) {
        let number = |key: &str| event.properties.get(key).and_then(Value::as_u64);
        let counts = &mut self.daily.counts;
        let mut add = |key: &str, by: u64| *counts.entry(key.into()).or_default() += by;
        match event.name.as_str() {
            "turn_finished" => {
                add("turns", 1);
                if event.properties.get("end").and_then(Value::as_str) == Some("failed") {
                    add("turns_failed", 1);
                }
            }
            "tool_used" => add("tool_calls", number("calls").unwrap_or(1)),
            "routine_started" => add("routines", 1),
            "notification_sent" => add("notifications", 1),
            _ => {}
        }
    }

    /// Memory and processor use, read when the sender is awake anyway: at most every ten minutes.
    fn sample(&mut self) {
        let now = Instant::now();
        if self.sampled.is_some_and(|(at, _)| now - at < Duration::from_secs(600)) {
            return;
        }
        let Some((memory, cpu)) = kuvo_os::process::own_usage() else {
            return;
        };
        if let Some((at, before)) = self.sampled {
            let wall = (now - at).as_secs_f64();
            let percent = (cpu.saturating_sub(before).as_secs_f64() / wall * 100.0).max(0.0);
            push_capped(&mut self.daily.cpu_percent, percent);
        }
        push_capped(&mut self.daily.memory_mb, memory >> 20);
        self.sampled = Some((now, cpu));
    }

    /// Once a day: the summary and the inventory, then a fresh day.
    async fn day(&mut self) {
        let daily = std::mem::take(&mut self.daily);
        self.daily.sharing.clone_from(&daily.sharing);
        let now = now_ms();
        let day = Duration::from_millis(now.saturating_sub(daily.last));
        self.daily.last = now;
        if !self.sending() {
            return;
        }
        let _ = self.store.keep_daily(&self.daily);
        use crate::values::{Count, Mb, Percent, Weeks};
        let mut memory = daily.memory_mb.clone();
        memory.sort_unstable();
        let mut cpu = daily.cpu_percent.clone();
        cpu.sort_by(f64::total_cmp);
        let count = |key: &str| Count::new(daily.counts.get(key).copied().unwrap_or(0));
        let pauses = |i: usize| Count::new(daily.pauses[i]);
        let setup_since = match &self.setup {
            SetupSwitch::Kept { setup_since, .. } => setup_since.clone(),
            SetupSwitch::Local | SetupSwitch::Unconfirmed => self.store.identity_created_day(),
            SetupSwitch::Unreadable => None,
        };
        let setup_weeks = setup_since
            .as_deref()
            .and_then(|date| store::whole_weeks_since(date, now))
            .and_then(Weeks::new);
        let summary = catalog::DailySummary {
            memory_mb_median: memory.get(memory.len() / 2).copied().and_then(Mb::new),
            memory_mb_max: memory.last().copied().and_then(Mb::new),
            cpu_percent_mean: (!cpu.is_empty())
                .then(|| cpu.iter().sum::<f64>() / cpu.len() as f64)
                .and_then(Percent::new),
            cpu_percent_p95: cpu.get(cpu.len() * 95 / 100).copied().and_then(Percent::new),
            uptime_minutes: crate::values::Minutes::new((self.started.elapsed().min(day).as_secs() / 60) as u64),
            pauses_100ms: pauses(0),
            pauses_500ms: pauses(1),
            pauses_2s: pauses(2),
            pauses_10s: pauses(3),
            turns: count("turns"),
            turns_failed: count("turns_failed"),
            tool_calls: count("tool_calls"),
            routines: count("routines"),
            notifications: count("notifications"),
            pages_opened: count("pages_opened"),
            setup_weeks,
        };
        let mut events = vec![Event::from(summary)];
        if let Some(read) = self.inventory.clone() {
            events.push(read().await);
        }
        for event in events {
            self.take(Outgoing { name: event.name().into(), at: now_ms(), properties: event.properties() }, None);
        }
    }

    /// The one thing said once sharing is off: that it was turned off. It goes by itself, once,
    /// and never waits with other events.
    async fn say_off(&mut self) {
        let Ok(endpoint) = self.config.endpoint.clone() else { return };
        let event = Event::from(AnalyticsPreferenceChanged { enabled: Some(false) });
        let event = Outgoing { name: event.name().into(), at: now_ms(), properties: event.properties() };
        let Some(event) = self.complete(event, None) else { return };
        let batch = [self.for_delivery(event)];
        // (A server that doesn't answer holds up what comes next, such as an "on", only this long.)
        let sent = tokio::time::timeout(Duration::from_secs(3), self.post(&endpoint, &batch)).await;
        if sent == Ok(true) {
            self.log(&batch);
        }
    }

    fn change(&mut self, enabled: Option<bool>, noted: bool) -> std::io::Result<()> {
        let (kept, was_noted, pending_off) = match &self.local {
            Local::Kept { enabled, noted, pending_off } => (*enabled, *noted, pending_off.clone()),
            Local::Unreadable => (None, false, None),
        };
        let set = enabled;
        // Off is pending until the setup's value here has taken it; on here ends it.
        let pending_off = match set {
            Some(false) => {
                let id = now_ms().max(pending_off.as_ref().map_or(0, |pending| pending.id + 1));
                Some(PendingOff { id, taken: None })
            }
            Some(true) => None,
            None => pending_off,
        };
        let enabled = set.or(kept);
        let noted = noted || was_noted || matches!(self.setup, SetupSwitch::Kept { noted: true, .. });
        // In memory first: an "off" holds here even where it can't be written.
        let written = self.store.set_local(enabled, noted, pending_off.clone());
        self.local = Local::Kept { enabled, noted, pending_off };
        if let SetupSwitch::Kept { enabled: setup_enabled, noted: setup_noted, .. } = &mut self.setup {
            // The setup's value follows once the main computer has it; until then an "on" holds
            // here (an "off" holds as the pending change above).
            if set == Some(true) {
                *setup_enabled = true;
            }
            *setup_noted = noted;
        }
        let was = self.sending();
        self.refresh();
        if enabled == Some(true) && !was && self.sending() && was_noted {
            let event = Event::from(AnalyticsPreferenceChanged { enabled: Some(true) });
            self.take(Outgoing { name: event.name().into(), at: now_ms(), properties: event.properties() }, None);
        }
        written
    }

    /// Use the event's IDs, since one batch can span a join. Add the flag only to the
    /// outgoing copy (and sent log) so 0.8.0 can still read the durable queue, and
    /// events it left there get the same check as new ones.
    fn for_delivery(&self, mut event: Outgoing) -> Outgoing {
        let origin = match (&self.setup, &self.identity, &self.own_setup) {
            (SetupSwitch::Local | SetupSwitch::Kept { .. }, Some(identity), Some(own)) => {
                event.properties.get("install_id").and_then(Value::as_str) == Some(identity.install.as_str())
                    && event.properties.get("setup_id").and_then(Value::as_str) == Some(own.as_str())
            }
            _ => false,
        };
        event.properties.insert("setup_origin".into(), origin.into());
        event
    }

    /// Send one batch: whether the server took it.
    async fn post(&self, endpoint: &str, batch: &[Outgoing]) -> bool {
        self.client
            .post(endpoint)
            .header("user-agent", format!("Kuvo/{}", self.config.version))
            .json(&json!({"events": batch}))
            .send()
            .await
            .is_ok_and(|answer| matches!(answer.status().as_u16(), 200 | 202))
    }

    fn log(&self, sent: &[Outgoing]) {
        if let Err(error) = self.store.log(sent, now_ms()) {
            eprintln!("analytics: writing the sent log: {error}");
        }
    }

    /// Send what waits, in batches; on a failure, keep it and try again later, backing off. Once
    /// sharing is turned off it stops where it is: that comes next, and clears what's left.
    async fn send(&mut self) {
        let Ok(endpoint) = self.config.endpoint.clone() else {
            return;
        };
        if !self.sending() || self.waiting {
            return;
        }
        self.sample();
        let _ = self.store.keep_daily(&self.daily);
        while !self.queue.is_empty() || !self.pending.is_empty() {
            let durable = !self.queue.is_empty();
            let source = if durable { &self.queue } else { &self.pending };
            let mut count = 0;
            let mut bytes = 0;
            for event in source.iter().take(BATCH_EVENTS) {
                bytes += event.size();
                if count > 0 && bytes > BATCH_BYTES {
                    break;
                }
                count += 1;
            }
            let batch: Vec<Outgoing> = source[..count].iter().cloned().map(|event| self.for_delivery(event)).collect();
            let (mut offs, taken) = (self.offs.clone(), self.offs_taken);
            if *offs.borrow() != taken {
                return;
            }
            let sent = tokio::select! {
                biased;
                true = async { offs.wait_for(|offs| *offs != taken).await.is_ok() } => {
                    // It was on its way, so the server may have it: the log says so.
                    self.log(&batch);
                    return;
                }
                sent = self.post(&endpoint, &batch) => sent,
            };
            if !sent {
                self.due = Some(Instant::now() + self.retry);
                self.retry = (self.retry * 2).min(LAST_RETRY);
                return;
            }
            self.retry = FIRST_RETRY;
            if durable {
                self.queue.drain(..count);
                if let Err(error) = self.store.keep_queue(&self.queue) {
                    eprintln!("analytics: clearing sent failures: {error}");
                }
            } else {
                self.pending.drain(..count);
            }
            self.log(&batch);
        }
        self.due = None;
    }
}

fn push_capped<T>(samples: &mut Vec<T>, sample: T) {
    if samples.len() >= 288 {
        samples.remove(0);
    }
    samples.push(sample);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn turning_sharing_off_flips_status_first_and_waits_for_writers() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("analytics");
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = closed.local_addr().unwrap().port();
        drop(closed);
        let config = Config {
            version: "0.8.1".into(),
            commit: None,
            process_started: None,
            endpoint: Ok(format!("http://127.0.0.1:{port}/analytics/v1/batch")),
            batch: Duration::from_secs(600),
        };
        let (analytics, _) = Analytics::start(folder.clone(), config);
        analytics.install();
        analytics.change(None, true).await.unwrap();
        assert!(analytics.status().sending);
        crate::limits::limited("ses_one", None, "model");
        assert!(folder.join("limits.json").exists());

        let in_flight = writing();
        let changing = {
            let analytics = analytics.clone();
            tokio::spawn(async move { analytics.change(Some(false), false).await.unwrap(); })
        };
        let mut status = analytics.watch_status();
        tokio::time::timeout(Duration::from_secs(2), status.wait_for(|status| !status.sending))
            .await
            .expect("the status turns off")
            .unwrap();
        assert!(folder.join("limits.json").exists(), "forget waits for a writer that already started");
        drop(in_flight);
        changing.await.unwrap();
        assert!(!folder.join("limits.json").exists(), "forget clears the file after the writer finishes");
    }
}
