//! The one line to a box (PROTOCOL.md, "The line"; docs/architecture/message-delivery.md, rule 2):
//! one stream per computer that carries everything this client follows there. Each follow is a
//! topic on it, named by the route the box already follows. The box pushes each change, numbered,
//! with a heartbeat. After a drop the line opens again from its last number, and the box sends what
//! it missed. Where the box can't (it started again), every topic starts over from its state now.
//!
//! A drop is never handed to what follows: each keeps the last state it received. Silence on the
//! line is what says a computer is away ([`Line::silence`]), never one slow or failed request.
//!
//! No GPUI here: a thread of its own reads the line, and hands each topic what it says.

mod activity;

use std::collections::BTreeMap;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::thread;
use std::time::{Duration, Instant};

use base64::Engine;
use serde_json::{Value, json};

use crate::error::Refusal;
use crate::lines;
use crate::transport::{Closer, Request, Transport};

/// How long the line waits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LineTiming {
    /// With nothing heard for this long (the box beats every 5 s), the line counts as dropped
    /// and is opened again.
    pub quiet: Duration,
    /// After a failed opening, before trying again; doubled each time, up to `most`.
    pub retry_after: Duration,
    pub most: Duration,
    /// Over a transport that can't keep a stream, how often every topic is asked again.
    pub once_again: Duration,
    /// How long the line stays open after its last topic goes, for one that comes right after.
    pub linger: Duration,
}

impl Default for LineTiming {
    fn default() -> LineTiming {
        LineTiming { quiet: Duration::from_secs(15), retry_after: Duration::from_millis(500), most: Duration::from_secs(10), once_again: Duration::from_secs(5), linger: Duration::from_secs(2) }
    }
}

/// What a topic hears.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Said {
    /// What the route said: a state, or an event.
    Data(Value),
    /// Its events may have a gap (their source dropped and came back): read what they're of again.
    Gap,
    /// The line started over: what comes next is the state now. What was missed isn't sent again.
    Fresh,
    /// The box turned the topic down.
    Refused(Refusal),
}

type Sink = Arc<dyn Fn(Said) + Send + Sync>;
type RefreshRoute = Arc<dyn Fn() -> Option<String> + Send + Sync>;

struct Topic {
    activity: Option<Arc<Mutex<activity::Feed>>>,
    route: String,
    sink: Sink,
    refresh: Option<RefreshRoute>,
    /// Reopen if a failed capability read leaves this route unconfirmed on a live line.
    unconfirmed_since: Option<Instant>,
}

#[derive(Default)]
struct State {
    recent: activity::Recent,
    topics: BTreeMap<String, Topic>,
    // One-shot waiters for a failed opening. These never start or keep a line.
    unavailable: Vec<async_channel::Sender<()>>,
    next: u64,
    /// Changed each time the topics do, and the change the box has.
    version: u64,
    told: u64,
    /// The line the box gave, and the last number heard on it.
    line: Option<String>,
    after: u64,
    running: bool,
    posting: bool,
    /// Which stream a watch POST belongs to; the resumable line id alone is not enough.
    opening: u64,
    ready: bool,
    /// What closes the stream open now.
    closer: Option<Closer>,
    /// When something last came on the line, and since when it's been tried.
    heard: Option<Instant>,
    since: Option<Instant>,
    /// Since when it has had no topics.
    empty: Option<Instant>,
    /// COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
    /// The box answered the line `404`: it's on a release from before it (mid-update, or catching
    /// up). Asked again as any drop is, and never said to what follows.
    before_the_line: bool,
    /// Each waiting to hear from the box again ([`Line::next_heard`]).
    waiting: Vec<async_channel::Sender<()>>,
}

/// The line to one box. Every client of the same transport shares it ([`Line::of`]).
pub struct Line {
    transport: Arc<dyn Transport>,
    timing: Mutex<LineTiming>,
    state: Mutex<State>,
    woken: Condvar,
}

/// Waiting to hear from a box again ([`Line::next_heard`]).
pub struct Heard {
    /// (A line nothing else holds would go, and with it what it's to tell.)
    _line: Arc<Line>,
    heard: async_channel::Receiver<()>,
}

impl Heard {
    /// Once the box next says it's there.
    pub async fn recv(&self) {
        let _ = self.heard.recv().await;
    }

    /// The same, on a thread of its own.
    pub fn recv_blocking(&self) {
        let _ = self.heard.recv_blocking();
    }
}

/// A topic followed on a line. Dropping it ends it.
pub(crate) struct Watch {
    reader: u64,
    line: Arc<Line>,
    name: String,
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.line.unwatch(&self.name, self.reader);
    }
}

type Lines = Mutex<Vec<(usize, Weak<Line>)>>;

fn lines() -> &'static Lines {
    static LINES: std::sync::OnceLock<Lines> = std::sync::OnceLock::new();
    LINES.get_or_init(Lines::default)
}

impl Line {
    /// The line to the box `transport` reaches: one for each, however many clients hold it.
    pub fn of(transport: &Arc<dyn Transport>) -> Arc<Line> {
        let key = Arc::as_ptr(transport) as *const () as usize;
        let mut all = lines().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        all.retain(|(_, line)| line.strong_count() > 0);
        if let Some(line) = all.iter().find(|(at, _)| *at == key).and_then(|(_, line)| line.upgrade())
            && Arc::ptr_eq(&line.transport, transport)
        {
            return line;
        }
        let line = Arc::new(Line { transport: transport.clone(), timing: Mutex::new(LineTiming::default()), state: Mutex::default(), woken: Condvar::new() });
        all.push((key, Arc::downgrade(&line)));
        line
    }

    /// Waits as `timing` says from now on (a test's own).
    pub fn set_timing(&self, timing: LineTiming) {
        *self.timing.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = timing;
        self.woken.notify_all();
    }

    fn timing(&self) -> LineTiming {
        *self.timing.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// How long the line has been silent while it's wanted: since it last heard anything, or, never
    /// heard yet, since it was first tried. None while nothing's followed.
    pub fn silence(&self) -> Option<Duration> {
        let state = self.state();
        if !state.running {
            return None;
        }
        state.heard.or(state.since).map(|at| at.elapsed())
    }

    /// Whether the line has been silent for `long` or more while it's wanted.
    pub fn silent_for(&self, long: Duration) -> bool {
        self.silence().is_some_and(|silence| silence >= long)
    }

    /// Whether it's been heard within `recent`.
    pub fn heard_within(&self, recent: Duration) -> bool {
        let state = self.state();
        state.running && state.heard.is_some_and(|heard| heard.elapsed() < recent)
    }

    /// A window waiting on several feeds can release the other answers
    /// if this line cannot be opened. A resumable drop alone doesn't count.
    pub fn on_opening_failure(&self, send: async_channel::Sender<()>) {
        let mut state = self.state();
        state.unavailable.retain(|sender| !sender.is_closed());
        state.unavailable.push(send);
    }

    /// Answers once the box next says it's there: the line's `hello` as it opens (again, after the
    /// box restarted or the way to it came back) or its heartbeat. A request the box never answered
    /// (one that didn't reach it, or that it couldn't take just then) is offered again then, under
    /// its own id, never on a timer of the client's own (docs/architecture/message-delivery.md,
    /// "Who retries"). A line that's running stays open while something waits on it, though
    /// nothing follows it any more; drop it to stop waiting. (A line that isn't running isn't
    /// started for it: a client's views follow what they draw, and its own box's lists always.)
    pub fn next_heard(self: &Arc<Self>) -> Heard {
        let (told, heard) = async_channel::bounded(1);
        self.state().waiting.push(told);
        Heard { _line: self.clone(), heard }
    }

    /// The box said it's there (its `hello` or a heartbeat): each waiting to hear from it is told.
    /// (A stand-in's test says it as the box it stands in for comes back.)
    pub fn heard_from_box(&self) {
        let waiting = {
            let mut state = self.state();
            // (Kept open a while after, as after its last topic goes: what's offered again may
            // need to wait on it once more.)
            if !state.waiting.is_empty() && state.topics.is_empty() {
                state.empty = Some(Instant::now());
            }
            std::mem::take(&mut state.waiting)
        };
        for told in waiting {
            let _ = told.try_send(());
        }
    }

    /// Follows `route` on the line: `sink` hears each thing it says, on the line's own thread, until
    /// the [`Watch`] goes.
    pub(crate) fn watch(self: &Arc<Self>, route: String, sink: impl Fn(Said) + Send + Sync + 'static) -> Watch {
        self.watch_topic(route, None, false, sink)
    }

    /// Refreshes a negotiated route before opening the line. A failed read keeps the last route.
    pub(crate) fn watch_negotiated(
        self: &Arc<Self>, route: String, unconfirmed: bool, refresh: impl Fn() -> Option<String> + Send + Sync + 'static,
        sink: impl Fn(Said) + Send + Sync + 'static,
    ) -> Watch {
        self.watch_topic(route, Some(Arc::new(refresh)), unconfirmed, sink)
    }

    fn watch_topic(self: &Arc<Self>, route: String, refresh: Option<RefreshRoute>, unconfirmed: bool, sink: impl Fn(Said) + Send + Sync + 'static) -> Watch {
        let (name, start, reader) = {
            let mut state = self.state();
            state.next += 1;
            let reader = state.next;
            let name = reader.to_string();
            let mut route = route;
            let mut sink: Sink = Arc::new(sink);
            let mut activity = None;
            if kuvo_protocol::activity::asked(&route) {
                for (name, topic) in &state.topics {
                    if let Some(feed) = &topic.activity {
                        let mut feed = feed.lock().unwrap();
                        if feed.route == route {
                            feed.join(reader, sink);
                            return Watch { line: self.clone(), name: name.clone(), reader };
                        }
                    }
                }
                let mut feed = activity::Feed::open(route, &mut state.recent);
                route = feed.request();
                feed.join(reader, sink);
                let feed = Arc::new(Mutex::new(feed));
                activity = Some(feed.clone());
                let line = Arc::downgrade(self);
                let key = name.clone();
                sink = Arc::new(move |said| {
                    let missed = feed.lock().unwrap().take(said).is_none();
                    let Some(line) = line.upgrade() else { return };
                    if missed {
                        let mut state = line.state();
                        state.version += 1;
                        let version = state.version;
                        let Some(topic) = state.topics.get_mut(&key) else { return };
                        topic.route = format!("{}&reset={version}", feed.lock().unwrap().route);
                        drop(state);
                        line.tell();
                    }
                    line.woken.notify_all();
                });
            }
            state.topics.insert(name.clone(), Topic {
                route, sink, activity, refresh, unconfirmed_since: unconfirmed.then(Instant::now),
            });
            state.version += 1;
            state.empty = None;
            let start = !state.running;
            if start {
                state.running = true;
                state.since = Some(Instant::now());
                state.heard = None;
            }
            (name, start, reader)
        };
        if start {
            let line = self.clone();
            if thread::Builder::new().name("kuvo-box line".into()).spawn(move || line.run()).is_err() {
                self.state().running = false;
            }
        } else {
            self.tell();
        }
        self.woken.notify_all();
        Watch { line: self.clone(), name, reader }
    }

    fn unwatch(self: &Arc<Self>, name: &str, reader: u64) {
        let mut state = self.state();
        if let Some(feed) = state.topics.get(name).and_then(|topic| topic.activity.clone())
            && !feed.lock().unwrap().leave(reader, &mut state.recent) {
            return;
        }
        if state.topics.remove(name).is_some() {
            state.version += 1;
            if state.topics.is_empty() {
                state.empty = Some(Instant::now());
            }
        }
        drop(state);
        self.woken.notify_all();
        self.tell();
    }

    /// The topics as the box is told them: `{name: route}`.
    fn topics(state: &State) -> Value {
        Value::Object(state.topics.iter().map(|(name, topic)| (name.clone(), Value::String(topic.route.clone()))).collect())
    }

    fn refresh_routes(&self) {
        let refreshers: Vec<_> = self.state().topics.iter()
            .filter_map(|(name, topic)| Some((name.clone(), topic.refresh.as_ref()?.clone())))
            .collect();
        for (name, refresh) in refreshers {
            let route = refresh();
            let mut state = self.state();
            if let Some(topic) = state.topics.get_mut(&name) {
                topic.unconfirmed_since = route.is_none().then(Instant::now);
                if let Some(route) = route && topic.route != route {
                    topic.route = route;
                    state.version += 1;
                }
            }
        }
    }

    /// Tells the box the topics as they are now, on a line it has open (`kuvo/line/watch`): one
    /// request at a time, the latest. One it doesn't take opens the line again, with them.
    fn tell(self: &Arc<Self>) {
        let mut state = self.state();
        if state.posting || !state.ready || state.line.is_none() || state.closer.is_none() || state.told == state.version || !self.transport.streams() {
            return;
        }
        state.posting = true;
        drop(state);
        let transport = self.transport.clone();
        let line = self.clone();
        let _ = thread::Builder::new().name("kuvo-box line watch".into()).spawn(move || {
            loop {
                let (id, watch, version, opening) = {
                    let mut state = line.state();
                    match state.line.clone() {
                        Some(id) if state.ready && state.told != state.version && state.closer.is_some() => (id, Self::topics(&state), state.version, state.opening),
                        _ => {
                            state.posting = false;
                            return;
                        }
                    }
                };
                let taken = transport.send(&Request::post("kuvo/line/watch", json!({ "line": id, "watch": watch }))).is_ok_and(|answer| answer.is_success());
                let mut state = line.state();
                if state.opening != opening || !state.ready || state.line.as_deref() != Some(id.as_str()) {
                    // The reply belongs to a stream that ended, not the one now opening.
                    continue;
                }
                if taken {
                    state.told = state.told.max(version);
                } else {
                    // Opened again, with every topic in its request.
                    state.posting = false;
                    if let Some(closer) = state.closer.take() {
                        drop(state);
                        closer.close();
                    }
                    return;
                }
            }
        });
    }

    fn heard(&self) {
        self.state().heard = Some(Instant::now());
    }

    fn sink(&self, name: &str) -> Option<Sink> {
        self.state().topics.get(name).map(|topic| topic.sink.clone())
    }

    fn sinks(&self) -> Vec<Sink> {
        self.state().topics.values().map(|topic| topic.sink.clone()).collect()
    }

    /// Whether nothing needs the line: no topics, and nothing waiting to hear from its box.
    fn unneeded(state: &mut State) -> bool {
        state.waiting.retain(|told| !told.is_closed());
        state.topics.is_empty() && state.waiting.is_empty()
    }

    /// Whether it's ended: no topics for a moment, and nothing waiting on it. Ends it then.
    fn ended(&self) -> bool {
        let linger = self.timing().linger;
        let mut state = self.state();
        if Self::unneeded(&mut state) && state.empty.is_none_or(|empty| empty.elapsed() >= linger) {
            state.running = false;
            state.line = None;
            state.ready = false;
            state.after = 0;
            state.closer = None;
            return true;
        }
        false
    }

    /// Waits `time`, or until a topic comes back (for an empty line).
    fn wait(&self, time: Duration) {
        let state = self.state();
        let _ = self.woken.wait_timeout(state, time);
    }

    /// Reads the line, opening it again as it drops, until it's ended.
    fn run(self: Arc<Self>) {
        let mut retry = self.timing().retry_after;
        // Reopen after silence or when a failed capability read has left a topic provisional.
        let watchdog = Arc::downgrade(&self);
        let _ = thread::Builder::new().name("kuvo-box line quiet".into()).spawn(move || {
            while let Some(line) = watchdog.upgrade() {
                let quiet = line.timing().quiet;
                let mut state = line.state();
                if !state.running {
                    return;
                }
                let last = state.heard.into_iter().chain(state.since).max();
                let route_due = state.topics.values().any(|topic| topic.unconfirmed_since.is_some_and(|since| since.elapsed() >= quiet));
                if state.closer.is_some() && (route_due || last.is_some_and(|last| last.elapsed() >= quiet)) {
                    let closer = state.closer.take();
                    // Counted from now: it's opened again before it's called quiet again.
                    state.since = Some(Instant::now());
                    drop(state);
                    if let Some(closer) = closer {
                        closer.close();
                    }
                    continue;
                }
                let next = state.topics.values().filter_map(|topic| topic.activity.as_ref()?.lock().unwrap().tick())
                    .fold(quiet / 4, Duration::min);
                let _ = line.woken.wait_timeout(state, next.max(Duration::from_millis(5)));
            }
        });
        loop {
            if self.ended() {
                self.woken.notify_all();
                return;
            }
            self.refresh_routes();
            let streams = self.transport.streams();
            let (path, resumed, version) = {
                let mut state = self.state();
                // An Activity page can advance many times between openings. A new
                // line can continue from the last revision the reader applied.
                for topic in state.topics.values_mut() {
                    if let Some(feed) = &topic.activity {
                        let feed = feed.lock().unwrap();
                        let request = feed.request();
                        // Until a repair actually arrives, keep its distinct
                        // route so the box can't reuse the broken subscription.
                        if request != feed.route || !topic.route.contains("&reset=") {
                            topic.route = request;
                        }
                    }
                }
                let watch = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Self::topics(&state).to_string());
                let mut path = format!("kuvo/line?watch={watch}");
                if !streams {
                    path.push_str("&once=1");
                } else if let Some(line) = &state.line {
                    path.push_str(&format!("&line={}&after={}", crate::paths::query_value(line), state.after));
                }
                state.since = Some(Instant::now());
                state.opening = state.opening.wrapping_add(1);
                state.ready = false;
                (path, state.line.is_some(), state.version)
            };
            let opened = self.transport.open(&Request::get(path), &|closer| {
                let mut state = self.state();
                if !state.running {
                    return false;
                }
                state.closer = Some(closer);
                true
            });
            let mut heard_any = false;
            match opened {
                Ok(mut stream) if (200..300).contains(&stream.status) => {
                    self.state().before_the_line = false;
                    loop {
                        let text = match lines::next_line(&mut *stream.reader) {
                            Ok(Some(text)) => text,
                            Ok(None) | Err(_) => break,
                        };
                        let Ok(said) = serde_json::from_str::<Value>(&text) else { continue };
                        self.heard();
                        heard_any = true;
                        retry = self.timing().retry_after;
                        self.take(&said, resumed, version, streams);
                        // (Its hello and heartbeat, not every topic's line: what waits on it is
                        // offered again at the box's pace, however busy the line is.)
                        if said.get("hello").is_some() || said.get("beat").is_some() {
                            self.heard_from_box();
                        }
                        if self.state().topics.is_empty() && self.ended_soon() {
                            stream.closer.close();
                            break;
                        }
                    }
                }
                Ok(stream) => {
                    // COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
                    // Turned down whole. A box from before the line (`404`, `405`: still on the
                    // release before, as one is while it switches to the new one) is asked again
                    // as after any drop, and nothing is said to what follows: each keeps what it
                    // had, and the computer reads as updating, never as needing a newer Kuvo. One
                    // not ready yet (`5xx`) is asked again the same way.
                    if stream.status == 404 || stream.status == 405 {
                        self.state().before_the_line = true;
                    }
                }
                Err(_) => {}
            }
            {
                let mut state = self.state();
                state.ready = false;
                state.closer = None;
                if !heard_any {
                    for waiter in state.unavailable.drain(..) {
                        let _ = waiter.try_send(());
                    }
                }
            }
            if !streams {
                self.state().line = None;
                self.wait(self.timing().once_again);
                continue;
            }
            // Dropped after it had come through: opened again at once, from where it was.
            if !heard_any {
                let timing = self.timing();
                self.wait(retry);
                retry = (retry * 2).min(timing.most).max(timing.retry_after);
            }
        }
    }

    /// Whether the topics have been gone long enough to end the line, with nothing waiting on it.
    fn ended_soon(&self) -> bool {
        let linger = self.timing().linger;
        let mut state = self.state();
        Self::unneeded(&mut state) && state.empty.is_some_and(|empty| empty.elapsed() >= linger)
    }

    /// Takes one thing the line said.
    fn take(self: &Arc<Self>, said: &Value, resumed: bool, version: u64, streams: bool) {
        if let Some(hello) = said.get("hello") {
            let fresh = hello.get("fresh").and_then(Value::as_bool).unwrap_or(true);
            {
                let mut state = self.state();
                state.line = streams.then(|| hello.get("line").and_then(Value::as_str).map(str::to_owned)).flatten();
                if fresh {
                    state.after = 0;
                }
                state.told = version;
                state.ready = true;
            }
            // Started over where it was resumed: what was missed isn't coming.
            if fresh && resumed {
                for sink in self.sinks() {
                    sink(Said::Fresh);
                }
            }
            self.tell();
            return;
        }
        if let Some(n) = said.get("n").and_then(Value::as_u64) {
            let mut state = self.state();
            state.after = state.after.max(n);
        }
        let Some(name) = said.get("t").and_then(Value::as_str) else { return };
        let Some(sink) = self.sink(name) else { return };
        if let Some(data) = said.get("d") {
            sink(Said::Data(data.clone()));
        } else if said.get("gap").and_then(Value::as_bool) == Some(true) {
            sink(Said::Gap);
        } else if let Some(refused) = said.get("refused") {
            let status = refused.get("status").and_then(Value::as_u64).and_then(|status| u16::try_from(status).ok()).unwrap_or(500);
            let body = refused.get("said").map(Value::to_string).unwrap_or_else(|| json!({ "message": refused.get("message").cloned().unwrap_or_default() }).to_string());
            sink(Said::Refused(Refusal::from_answer(status, body.as_bytes())));
        }
    }
}

/// The line for a box that answers each followed route on its own, in this process (a stand-in:
/// the app's demo copy, its shots, tests). It does what the box's `kuvo/line` does, for its routes:
/// opens each topic's route, and passes on what it says, numbered. It never resumes: a line it's
/// asked to resume starts over. A real box answers `kuvo/line` itself (`box/src/link/server/line.ts`).
pub mod by_routes {
    use std::collections::HashMap;
    use std::io::{BufReader, Read};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::mpsc::{Receiver, Sender, channel};
    use std::sync::{Arc, Mutex};
    use std::thread;
    use std::time::Duration;

    use base64::Engine;
    use serde_json::{Value, json};

    use crate::error::Result;
    use crate::lines;
    use crate::transport::{Closer, Request, Response, Stream};

    /// How a stand-in opens one of its own followed routes.
    pub type Open = Arc<dyn Fn(&Request, &dyn Fn(Closer) -> bool) -> Result<Stream> + Send + Sync>;

    struct Served {
        open: Open,
        out: Sender<Vec<u8>>,
        n: Arc<AtomicU64>,
        /// Each topic's route and what ends it.
        topics: HashMap<String, (String, Closer)>,
        ended: Arc<std::sync::atomic::AtomicBool>,
    }

    fn served() -> &'static Mutex<HashMap<String, Served>> {
        static SERVED: std::sync::OnceLock<Mutex<HashMap<String, Served>>> = std::sync::OnceLock::new();
        SERVED.get_or_init(Mutex::default)
    }

    fn watch_of(value: &Value) -> Vec<(String, String)> {
        value.as_object().map(|topics| topics.iter().filter_map(|(name, route)| Some((name.clone(), route.as_str()?.to_owned()))).collect()).unwrap_or_default()
    }

    fn query<'a>(path: &'a str, name: &str) -> Option<&'a str> {
        path.split_once('?')?.1.split('&').find_map(|pair| pair.strip_prefix(name)?.strip_prefix('='))
    }

    fn send_line(out: &Sender<Vec<u8>>, n: &AtomicU64, mut value: Value) {
        value["n"] = json!(n.fetch_add(1, Ordering::SeqCst) + 1);
        let _ = out.send(format!("{value}\n").into_bytes());
    }

    /// Starts topic `name`, reading `route` on a thread of its own.
    fn start(served: &mut Served, name: String, route: String) {
        let ended = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let kept: Arc<Mutex<Option<Closer>>> = Arc::default();
        let closer = {
            let (ended, kept) = (ended.clone(), kept.clone());
            Closer::new(move || {
                ended.store(true, Ordering::SeqCst);
                if let Some(closer) = kept.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).take() {
                    closer.close();
                }
            })
        };
        served.topics.insert(name.clone(), (route.clone(), closer));
        let (open, out, n, all) = (served.open.clone(), served.out.clone(), served.n.clone(), served.ended.clone());
        let _ = thread::Builder::new().name("stand-in line topic".into()).spawn(move || {
            let gone = || ended.load(Ordering::SeqCst) || all.load(Ordering::SeqCst);
            let hold = |closer: Closer| {
                *kept.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(closer);
                !gone()
            };
            // As the box runs a topic: one that ends is opened again (an event stream saying there may
            // be a gap), one turned down is said once, and ends unless it's only not ready (5xx).
            let mut attempt = 0;
            let mut refused_last: Option<String> = None;
            while !gone() {
                match open(&Request::get(route.clone()), &hold) {
                    Ok(mut stream) if (200..300).contains(&stream.status) => {
                        refused_last = None;
                        let events = stream.content_type.as_deref().is_some_and(|kind| kind.contains("event-stream")) || matches!(route.split('?').next(), Some("api/event" | "kuvo/agents/api/event"));
                        if events && attempt > 0 && !gone() {
                            send_line(&out, &n, json!({ "t": name, "gap": true }));
                        }
                        loop {
                            let read = if events { lines::next_event(&mut *stream.reader) } else { lines::next_line(&mut *stream.reader) };
                            let Ok(Some(text)) = read else { break };
                            if gone() {
                                return;
                            }
                            if let Ok(value) = serde_json::from_str::<Value>(&text) {
                                send_line(&out, &n, json!({ "t": name, "d": value }));
                            }
                        }
                    }
                    Ok(mut stream) => {
                        let mut body = Vec::new();
                        let _ = stream.reader.read_to_end(&mut body);
                        let said: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                        let message = said.get("message").and_then(Value::as_str).unwrap_or_default().to_owned();
                        let refused = json!({ "status": stream.status, "message": message, "said": said });
                        if !gone() && refused_last.as_deref() != Some(refused.to_string().as_str()) {
                            send_line(&out, &n, json!({ "t": name, "refused": refused }));
                        }
                        refused_last = Some(refused.to_string());
                        if stream.status < 500 {
                            return;
                        }
                    }
                    Err(_) => {}
                }
                attempt += 1;
                if gone() {
                    return;
                }
                thread::sleep(Duration::from_millis(100));
            }
        });
    }

    fn set(served: &mut Served, watch: Vec<(String, String)>) {
        let wanted: HashMap<String, String> = watch.into_iter().collect();
        served.topics.retain(|name, (route, closer)| {
            let keep = wanted.get(name) == Some(route);
            if !keep {
                closer.close();
            }
            keep
        });
        for (name, route) in wanted {
            if !served.topics.contains_key(&name) {
                start(served, name, route);
            }
        }
    }

    struct Pipe(Receiver<Vec<u8>>, Vec<u8>);

    impl Read for Pipe {
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            if self.1.is_empty() {
                match self.0.recv() {
                    Ok(bytes) => self.1 = bytes,
                    Err(_) => return Ok(0),
                }
            }
            let count = buffer.len().min(self.1.len());
            buffer[..count].copy_from_slice(&self.1[..count]);
            self.1.drain(..count);
            Ok(count)
        }
    }

    /// `GET kuvo/line`, answered from the stand-in's own routes (`open`): none for any other request.
    pub fn open(request: &Request, hold: &dyn Fn(Closer) -> bool, open: Open) -> Option<Result<Stream>> {
        if request.route() != "kuvo/line" {
            return None;
        }
        let watch = query(&request.path, "watch")
            .and_then(|given| base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(given).ok())
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .map(|value| watch_of(&value))
            .unwrap_or_default();
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = format!("stand-in-{}", NEXT.fetch_add(1, Ordering::SeqCst));
        let (out, receiver) = channel();
        let _ = out.send(format!("{}\n", json!({ "hello": { "line": id, "fresh": true, "beat": 5000 } })).into_bytes());
        let ended = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let closer = {
            let (id, ended) = (id.clone(), ended.clone());
            Closer::new(move || {
                ended.store(true, Ordering::SeqCst);
                if let Some(served) = served().lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(&id) {
                    for (_, (_, closer)) in served.topics {
                        closer.close();
                    }
                    // (Its pipe ends as the last sender goes.)
                    drop(served.out);
                }
            })
        };
        if !hold(closer.clone()) {
            closer.close();
            return Some(Err(crate::Error::Unreachable("The connection closed.".into())));
        }
        // A heartbeat, as a box's line beats while it's quiet.
        {
            let (out, ended) = (out.clone(), ended.clone());
            let _ = thread::Builder::new().name("stand-in line beat".into()).spawn(move || {
                while !ended.load(Ordering::SeqCst) {
                    thread::sleep(Duration::from_secs(5));
                    if out.send(format!("{}\n", json!({ "beat": 0 })).into_bytes()).is_err() {
                        return;
                    }
                }
            });
        }
        let mut line = Served { open, out, n: Arc::new(AtomicU64::new(0)), topics: HashMap::new(), ended };
        set(&mut line, watch);
        served().lock().unwrap_or_else(|poisoned| poisoned.into_inner()).insert(id, line);
        Some(Ok(Stream { status: 200, content_type: Some("application/x-ndjson".into()), reader: Box::new(BufReader::new(Pipe(receiver, Vec::new()))), closer }))
    }

    /// `POST kuvo/line/watch`, for a line [`open`] answered: none for any other request.
    pub fn send(request: &Request) -> Option<Result<Response>> {
        if request.route() != "kuvo/line/watch" {
            return None;
        }
        let body = request.body.clone().unwrap_or(Value::Null);
        let id = body.get("line").and_then(Value::as_str).unwrap_or_default().to_owned();
        let mut all = served().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let answer = |status: u16, value: Value| Some(Ok(Response { status, content_type: Some("application/json".into()), body: value.to_string().into_bytes() }));
        let Some(line) = all.get_mut(&id) else { return answer(404, json!({ "fresh": true, "message": "Open the line again." })) };
        set(line, watch_of(&body["watch"]));
        answer(200, json!({ "line": id }))
    }
}
