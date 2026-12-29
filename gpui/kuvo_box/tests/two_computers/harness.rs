//! Two of your computers for the app's tests (docs/testing.md, "Two computers"): two real Rust
//! boxes, each in a temp home of its own, joined as a real setup joins, by the conformance bench's
//! own steps (`protocol/conformance/two-computers.mjs`: the relay stand-in, an invitation code from
//! A, `install --join` on B). The app's client connects to A as the app on A does (its box's own
//! server, as `run/serve.json` names it) and reaches B as it reaches any other of your computers:
//! paired through A, over the relay. A test drives the app on A and acts on B.
//!
//! Needs `node` on the PATH and the box built (`scripts/cargo-box.sh build -p kuvo-box`; another
//! with `KUVO_TEST_BOX_BIN`). Nothing real is reached, and no `KUVO_*` of whoever runs the tests
//! reaches the boxes. They go with the test: dropped (a panic too), or with the test's process
//! killed, the fixture's input ends and it stops them by their pids and removes their homes; the
//! fixture killed, what it started is tied to it (adapter.mjs `tied`). Each pair has its own
//! fixture, relay, listeners and homes.
//!
//! A test that stalls fails. The app's client waits for an answer for as long as the computer it
//! asked is there, so a request one never answers would hold a wait past its time, and the build
//! lane with it. A thread of the harness's own (`watch`) then stops the two computers, which ends
//! the request, and the test fails saying what it was waiting for.

#![allow(dead_code)]

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::cell::RefCell;
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Condvar, LazyLock, Mutex, MutexGuard, Weak};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use kuvo_box::BoxClient;
use kuvo_box::boxes::{Boxes, Options, Pairing, Reach};
use kuvo_box::link::{MemoryKeeper, WebSocketDial};
use kuvo_box::link::relay::{Dial, Halves, Incoming, Outgoing};
use kuvo_box::local::{LocalServer, Speaker};
use kuvo_box::transport::Request;
use serde_json::{Value, json};

/// How long the two computers may take to start and join.
const STARTING: Duration = Duration::from_secs(200);
/// How long a command to the fixture may take.
const ANSWERING: Duration = Duration::from_secs(30);
/// How long a computer's box may take to start again.
const RESTARTING: Duration = Duration::from_secs(90);
/// How long the fixture may take to stop both boxes once its input ends.
const STOPPING: Duration = Duration::from_secs(60);
/// How long past its time a wait's own request may still go unanswered.
const UNANSWERED: Duration = Duration::from_secs(20);
/// How long a test may go with no wait or command of the harness's: what it asks in between takes
/// moments, and a window's own waits (`gpui/kuvo/tests`) a minute or two. Counted again from each,
/// and from each `went_on`, so a long test isn't limited.
const BETWEEN: Duration = Duration::from_secs(600);
/// How long a stalled test may take to fail once its two computers are stopped.
const FAILING: Duration = Duration::from_secs(60);

// The window tests (including Chrome) also use this file. Keep their single pair and
// normal window lifetime. Only the client tests own every view until the test ends.
fn client_tests() -> bool {
    env!("CARGO_CRATE_NAME") == "two_computers"
}

/// One place per live fixture, from startup through cleanup. Allow a core per resident
/// and cap the total even with more test threads. Most residents use about 30 MiB on
/// the Mini, with the large archive and its readers costing several times that.
static PAIRS: LazyLock<(async_channel::Sender<()>, async_channel::Receiver<()>)> = LazyLock::new(|| {
    let cores = std::thread::available_parallelism().map_or(1, usize::from);
    let limit = if client_tests() { (cores / 2).clamp(1, 6) } else { 1 };
    async_channel::bounded(limit)
});

struct PairSlot;

impl PairSlot {
    fn take() -> Self {
        PAIRS.0.send_blocking(()).unwrap();
        Self
    }
}

impl Drop for PairSlot {
    fn drop(&mut self) {
        PAIRS.1.try_recv().unwrap();
    }
}

/// One of the two computers.
#[derive(Debug, Clone)]
pub struct Side {
    /// Its box's folder (`KUVO_HOME`).
    pub home: PathBuf,
    /// Its key, as your computers list it.
    pub key: String,
}

/// The fixture's process: its input closing ends it, and it stops both boxes; one that doesn't is
/// stopped by its pid (its tied monitor then stops what it started).
struct Process {
    child: Mutex<Child>,
    input: Mutex<Option<ChildStdin>>,
}

impl Process {
    fn kill(&self) {
        let _ = held(&self.child).kill();
    }

    /// Ends it, and waits till it has: from the test's thread, or from the one that watches it.
    fn stop(&self) {
        let deadline = Instant::now() + STOPPING;
        loop {
            // (Held by a command the fixture doesn't read: killed at the deadline, which ends that.)
            if let Ok(mut input) = self.input.try_lock() {
                drop(input.take());
            }
            if !matches!(held(&self.child).try_wait(), Ok(None)) {
                return;
            }
            if Instant::now() >= deadline {
                let mut child = held(&self.child);
                let _ = child.kill();
                let _ = child.wait();
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

fn held<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The fixture, until dropped.
struct Fixture {
    process: Arc<Process>,
    /// Its output, a line at a time, read on a thread of its own.
    lines: Receiver<String>,
}

impl Fixture {
    fn line(&mut self, within: Duration, waiting_for: &str) -> String {
        match self.lines.recv_timeout(within) {
            Ok(line) => line,
            Err(_) => {
                self.process.kill();
                panic!("the two computers' fixture said nothing for {within:?}, waiting for {waiting_for}");
            }
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.process.stop();
    }
}

/// What a test with two computers is doing, for the thread that ends one that stalls.
struct Doing {
    /// What it waits for, for how long, and when that's given up on.
    wait: Option<(String, Duration, Instant)>,
    /// Its last wait or command, and when that was over.
    last: (String, Instant),
    between: Duration,
    /// Why its two computers were stopped under it.
    stalled: Option<String>,
    over: bool,
}

struct Watched {
    doing: Mutex<Doing>,
    changed: Condvar,
}

thread_local! {
    /// The two computers of the test on this thread.
    static MINE: RefCell<Weak<Watched>> = const { RefCell::new(Weak::new()) };
}

impl Watched {
    fn change<T>(&self, change: impl FnOnce(&mut Doing) -> T) -> T {
        let changed = change(&mut held(&self.doing));
        self.changed.notify_all();
        changed
    }

    fn stalled(&self) -> Option<String> {
        held(&self.doing).stalled.clone()
    }

    /// Waits till the test is over, or stalls: then stops its two computers, so what it's blocked
    /// on ends and it fails. One that's still blocked after that ends the whole run.
    fn watch(&self, process: &Process, boxes: &Boxes) {
        let mut doing = held(&self.doing);
        let why = loop {
            if doing.over {
                return;
            }
            let (due, why) = match &doing.wait {
                Some((what, within, due)) => (*due, format!("waited {within:?} for {what}, and what it asked was still unanswered {UNANSWERED:?} later")),
                None => (doing.last.1 + doing.between, format!("nothing waited for or done for {:?} after {:?}", doing.between, doing.last.0)),
            };
            let left = due.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break why;
            }
            doing = self.changed.wait_timeout(doing, left).unwrap_or_else(|poisoned| poisoned.into_inner()).0;
        };
        drop(doing);
        let why = format!("{why}; the two computers were stopped to end it. The app reached them so: {}", reached(boxes));
        self.change(|doing| doing.stalled = Some(why.clone()));
        let test = std::thread::current().name().unwrap_or_default().to_owned();
        say(&format!("{test} stalled: {why}"));
        process.stop();
        let doing = held(&self.doing);
        let (doing, _) = self.changed.wait_timeout_while(doing, FAILING, |doing| !doing.over).unwrap_or_else(|poisoned| poisoned.into_inner());
        if !doing.over {
            say(&format!("{test} is still stuck with its two computers gone: the run ends here, its other tests not run"));
            std::process::exit(101);
        }
    }
}

/// How the app stands with each computer. (Asked on a thread of its own: what's stuck may be the app.)
fn reached(boxes: &Boxes) -> String {
    let (said, heard) = channel();
    let boxes = boxes.clone();
    std::thread::spawn(move || said.send(boxes.rows().iter().map(|row| format!("{} {:?}", row.computer.name, row.reach)).collect::<Vec<_>>().join(", ")));
    heard.recv_timeout(Duration::from_secs(2)).unwrap_or_else(|_| "it doesn't say".into())
}

/// To the run's own output, as it happens: a test's is kept back until it ends.
fn say(what: &str) {
    let _ = writeln!(std::io::stderr(), "{what}");
}

/// A wait under way on this thread, until dropped.
struct Waiting(Option<Arc<Watched>>);

impl Waiting {
    fn on(what: &str, within: Duration) -> Waiting {
        let watched = MINE.with_borrow(Weak::upgrade);
        if let Some(watched) = &watched {
            watched.change(|doing| doing.wait = Some((what.to_owned(), within, Instant::now() + within + UNANSWERED)));
        }
        Waiting(watched)
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        if let Some(watched) = &self.0 {
            watched.change(|doing| {
                if let Some((what, ..)) = doing.wait.take() {
                    doing.last = (what, Instant::now());
                }
            });
        }
    }
}

/// The app's network to the real local test relay, interrupted without stopping either resident.
#[derive(Default)]
struct FixtureDial(AtomicBool, Arc<AtomicU64>);

/// Counts what goes through it, either way.
struct Counted<T>(T, Arc<AtomicU64>);

impl Outgoing for Counted<Box<dyn Outgoing>> {
    fn send(&mut self, message: Vec<u8>) -> std::io::Result<()> {
        self.1.fetch_add(message.len() as u64, Ordering::AcqRel);
        self.0.send(message)
    }

    fn busy(&self) -> bool {
        self.0.busy()
    }
}

impl Incoming for Counted<Box<dyn Incoming>> {
    fn next(&mut self) -> std::io::Result<Vec<u8>> {
        let message = self.0.next()?;
        self.1.fetch_add(message.len() as u64, Ordering::AcqRel);
        Ok(message)
    }
}

impl Dial for FixtureDial {
    fn dial(&self, url: &str) -> std::io::Result<Halves> {
        if self.0.load(Ordering::Acquire) {
            return Err(std::io::Error::new(std::io::ErrorKind::NotConnected, "fixture relay unavailable"));
        }
        let (out, into) = WebSocketDial.dial(url)?;
        Ok((Box::new(Counted(out, self.1.clone())), Box::new(Counted(into, self.1.clone()))))
    }
}

pub struct TwoComputers {
    pub a: Side,
    pub b: Side,
    pub relay: String,
    /// The app's computers, as the app on A keeps them.
    pub boxes: Boxes,
    dial: Arc<FixtureDial>,
    fixture: Mutex<(Fixture, u64)>,
    process: Arc<Process>,
    watched: Arc<Watched>,
    _slot: PairSlot,
}

impl TwoComputers {
    pub fn start() -> TwoComputers {
        TwoComputers::with(None, false, None)
    }

    /// Both send their anonymous usage to `capture`, a test's own server on this computer.
    pub fn with_analytics(capture: &str) -> TwoComputers {
        TwoComputers::with_env(None, false, None, Some(capture), None)
    }

    /// B with a browser: a Chrome for Testing build as a box keeps one (`chromium-version` beside it).
    pub fn with_browser(build: &Path) -> TwoComputers {
        TwoComputers::with(Some(build), false, None)
    }

    /// B's browser uses a test-local search engine instead of an external service.
    pub fn with_browser_search(build: &Path, search: &str) -> TwoComputers {
        TwoComputers::with(Some(build), false, Some(search))
    }

    /// B has a newer release of its scripted Codex, from a stand-in registry.
    pub fn with_agent_update() -> TwoComputers {
        TwoComputers::with(None, true, None)
    }

    /// B's scripted agent is Claude Code, whose turn can end while a command of its goes on.
    pub fn with_claude_on_b() -> TwoComputers {
        TwoComputers::with_env(None, false, None, None, Some("claude"))
    }

    pub fn with_turns_on_b(agent: &str) -> TwoComputers {
        TwoComputers::with_env(None, false, None, None, Some(agent))
    }

    fn with(chrome: Option<&Path>, agent_update: bool, search: Option<&str>) -> TwoComputers {
        TwoComputers::with_env(chrome, agent_update, search, None, None)
    }

    /// B a sandbox A rents, awake: `sleep` puts it on standby, and each start it's asked for is
    /// counted (`starts`).
    pub fn with_sandbox() -> TwoComputers {
        TwoComputers::run("../../gpui/kuvo_box/tests/two_computers/sleeping-sandbox.mjs", None, false, None, None, None)
    }

    fn with_env(chrome: Option<&Path>, agent_update: bool, search: Option<&str>, analytics: Option<&str>, agent_on_b: Option<&str>) -> TwoComputers {
        TwoComputers::run("../../protocol/conformance/two-computers.mjs", chrome, agent_update, search, analytics, agent_on_b)
    }

    fn run(script: &str, chrome: Option<&Path>, agent_update: bool, search: Option<&str>, analytics: Option<&str>, agent_on_b: Option<&str>) -> TwoComputers {
        let slot = PairSlot::take();
        let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let script = manifest.join(script);
        let binary = std::env::var_os("KUVO_TEST_BOX_BIN").map(PathBuf::from).unwrap_or_else(|| manifest.join("../../box/target/debug/kuvo-box"));
        assert!(binary.exists(), "No box at {}: build it with scripts/cargo-box.sh build -p kuvo-box", binary.display());
        // (Only a development build sends to a test's own server; a release one would reach ours.)
        assert!(analytics.is_none() || binary.components().any(|part| part.as_os_str() == "debug"), "Analytics tests need a development build of the box, not {}", binary.display());
        let mut command = Command::new("node");
        command.arg(&script).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::inherit());
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("KUVO_") {
                command.env_remove(name);
            }
        }
        command.env("KUVO_BOX_BIN", &binary);
        // (One of the two on another build, an earlier release's say, where the run names it.)
        for name in ["KUVO_TEST_BOX_A", "KUVO_TEST_BOX_B"] {
            if let Some(other) = std::env::var_os(name) {
                command.env(name, other);
            }
        }
        if agent_update {
            command.env("KUVO_TEST_AGENT_UPDATE", "1");
        }
        if let Some(agent) = agent_on_b {
            command.env("KUVO_TEST_AGENT_ON_B", agent);
        }
        if let Some(chrome) = chrome {
            command.env("KUVO_TEST_CHROME_BUILD", chrome);
        }
        if let Some(search) = search {
            command.env("KUVO_TEST_BROWSER_SEARCH", search);
        }
        if let Some(capture) = analytics {
            command.env("KUVO_TEST_ANALYTICS_URL", capture);
        }
        let mut child = command.spawn().expect("node runs the two computers' fixture (it must be on the PATH, as for the conformance cases)");
        let output = child.stdout.take().expect("its output");
        let (said, lines) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(output).lines().map_while(Result::ok) {
                if said.send(line).is_err() {
                    return;
                }
            }
        });
        let process = Arc::new(Process { input: Mutex::new(child.stdin.take()), child: Mutex::new(child) });
        let mut fixture = Fixture { process: process.clone(), lines };
        let line = fixture.line(STARTING, "the two computers to start and join");
        let ready: Value = serde_json::from_str(&line).unwrap_or_else(|_| panic!("the two computers didn't start: {line:?}"));
        let side = |name: &str| Side { home: PathBuf::from(ready[name]["home"].as_str().expect("a home")), key: ready[name]["key"].as_str().expect("a key").to_owned() };
        let (a, b) = (side("A"), side("B"));
        // The app on A: A's box on its own server, the others over the relay, its key kept in memory.
        let nearest = LocalServer::recorded(a.home.clone(), Speaker::App, "A");
        let dial = Arc::new(FixtureDial::default());
        let boxes = Boxes::new(Options {
            nearest: Some(Arc::new(nearest)),
            keeper: Arc::new(MemoryKeeper::default()),
            dial: dial.clone(),
            name: "Kuvo test on A".into(),
            app: env!("CARGO_PKG_VERSION").into(),
            kept: None,
            timing: Default::default(),
        });
        boxes.start();
        let watched = Arc::new(Watched {
            doing: Mutex::new(Doing { wait: None, last: ("the two computers started".into(), Instant::now()), between: BETWEEN, stalled: None, over: false }),
            changed: Condvar::new(),
        });
        MINE.set(Arc::downgrade(&watched));
        let two = TwoComputers { a, b, relay: ready["relay"].as_str().unwrap_or_default().to_owned(), boxes, dial, fixture: Mutex::new((fixture, 0)), process, watched, _slot: slot };
        let (watched, process, boxes) = (two.watched.clone(), two.process.clone(), two.boxes.clone());
        let test = std::thread::current().name().unwrap_or("a two-computer test").to_owned();
        std::thread::Builder::new().name(test).spawn(move || watched.watch(&process, &boxes)).expect("a thread to watch the test");
        // Mixed versions keep the app's automatic retry path and need no
        // extra route from the older computer.
        let mut check_grant = std::env::var_os("KUVO_TEST_BOX_A").is_none()
            && std::env::var_os("KUVO_TEST_BOX_B").is_none();
        until("the app on A to reach B over the relay", Duration::from_secs(60), || {
            let row = two.boxes.rows().into_iter().find(|row| row.key() == two.b.key)?;
            // A can accept the pairing just before B hears of it. Once B has
            // the actual grant, check the link once instead of waiting for
            // the desktop's periodic retry. Never submit another pairing.
            if check_grant && matches!(row.reach, Reach::NotPaired | Reach::Waiting(_))
                && two.boxes.pairing() == Pairing::Paired
            {
                check_grant = false;
                two.command("B", "box.paired", json!([]), ANSWERING);
                let _ = two.boxes.check(&two.b.key);
            }
            (row.reach == Reach::Connected).then_some(())
        });
        two
    }

    /// The window's client: A's box, as the app on A has it.
    pub fn app(&self) -> BoxClient {
        self.boxes.nearest().expect("A's box")
    }

    /// B's box as the app on A reaches it: what a conversation, side panel or Settings page of B's
    /// uses.
    pub fn b_from_a(&self) -> BoxClient {
        self.app().peer(&self.b.key).expect("B, among your computers")
    }

    /// Simulate the app's link dropping. Restoring the network does not reset its backoff:
    /// the next user action has to reconnect itself.
    pub fn relay_down(&self) {
        self.dial.0.store(true, Ordering::Release);
        self.boxes.wake();
    }

    /// The bytes that went between the app on A and the relay so far, both ways.
    pub fn relayed(&self) -> u64 {
        self.dial.1.load(Ordering::Acquire)
    }

    pub fn relay_up(&self) {
        self.dial.0.store(false, Ordering::Release);
    }

    /// B's box as an app on B itself has it: to see what reached B.
    pub fn on_b(&self) -> BoxClient {
        BoxClient::new(LocalServer::recorded(self.b.home.clone(), Speaker::App, "B"))
    }

    /// B's new worktrees go in a folder named `trees-of-b`: a setting only B has.
    pub fn trees_of_b(&self) {
        let b = self.on_b();
        let row = until("B's Storage", Duration::from_secs(30), || b.settings_page("storage").ok()?.row("worktrees-folder").filter(|row| row.busy.is_none()).cloned());
        b.change_setting("storage", &row, serde_json::json!(self.b.home.join("trees-of-b"))).expect("B's folder for worktrees");
    }

    /// One integration on both, each with a token of its own, entered in the app on that computer
    /// (nothing answers at its address, and entering a token there asks it nothing): its id.
    pub fn integration_tokens(&self, on_a: &str, on_b: &str) -> &'static str {
        let app = "token-example";
        let path = format!("kuvo/marketplace/apps/{app}");
        let added = self.app().send(&Request::post("kuvo/marketplace/apps/custom", json!({ "title": "Token example", "url": "https://localhost:9/mcp", "auth": "token" }))).expect("added on A");
        assert!(added.is_success(), "{}: {}", added.status, String::from_utf8_lossy(&added.body));
        for (client, key, token) in [(self.app(), &self.a.key, on_a), (self.on_b(), &self.b.key, on_b)] {
            until("the integration there", Duration::from_secs(30), || client.value::<Value>(&Request::get(path.as_str())).ok().filter(|app| app["connection"] == "sign-in"));
            let kept = client.send(&Request::post(format!("{path}/connect"), json!({ "computer": key, "token": token }))).expect("its token kept");
            assert!(kept.is_success(), "{}", kept.status);
        }
        app
    }

    /// Asks computer `on`'s scripted agent (`acp.mjs` `agentsOn`): `call` is `agents.<method>`.
    /// What it answered, where it answers something (`agents.sent`, the messages its agent read).
    pub fn agents(&self, on: &str, call: &str, args: Value) -> Value {
        self.command(on, call, args, ANSWERING)
    }

    /// The sandbox (`with_sandbox`) falls asleep, and A knows.
    pub fn sleep(&self) {
        self.command("B", "sandbox.sleep", json!([]), RESTARTING);
    }

    /// How often a start of the sandbox was asked for so far.
    pub fn starts(&self) -> u64 {
        self.command("B", "sandbox.starts", json!([]), ANSWERING).as_u64().expect("a count")
    }

    /// The sandbox runs again, as after a start that was asked for.
    pub fn start_sandbox(&self) {
        self.command("B", "sandbox.start", json!([]), RESTARTING);
    }

    /// The app on A opened again: its computers are read anew, by a client that knows none yet.
    pub fn app_again(&self) -> Boxes {
        Boxes::new(Options {
            nearest: Some(Arc::new(LocalServer::recorded(self.a.home.clone(), Speaker::App, "A"))),
            keeper: Arc::new(MemoryKeeper::default()),
            dial: self.dial.clone(),
            name: "Kuvo test on A".into(),
            app: env!("CARGO_PKG_VERSION").into(),
            kept: None,
            timing: Default::default(),
        })
    }

    /// Computer `on`'s Work Queue as it's saved: `call` is `queue.<function>` of `queue-store.mjs`.
    /// Its box reads it as it starts, so one that's changed must be stopped.
    pub fn saved_queue(&self, on: &str, call: &str, args: Value) -> Value {
        self.command(on, call, args, ANSWERING)
    }

    /// Puts files made by an agent's tool in computer `on`'s list, each `(path, session)`, the later
    /// in the list the later made. Its box reads them as it starts, so it must be stopped.
    pub fn saved_outputs(&self, on: &str, made: &[(String, &str)]) {
        self.command(on, "artifacts.seedMade", json!([made]), ANSWERING);
    }

    pub fn pause_b_to_a(&self, pause: bool) {
        self.command("B", if pause { "relay.pause" } else { "relay.resume" }, json!([]), ANSWERING);
    }

    /// The bytes computer `on`'s box has sent over the relay so far, to the other one and to the app.
    pub fn carried(&self, on: &str) -> u64 {
        self.command(on, "relay.carried", json!([]), ANSWERING)["bytes"].as_u64().expect("bytes")
    }

    /// And in how many messages.
    pub fn carried_messages(&self, on: &str) -> u64 {
        self.command(on, "relay.carried", json!([]), ANSWERING)["frames"].as_u64().expect("frames")
    }

    /// Stops computer `on`'s box, as one switched off: your other computers stop reaching it.
    pub fn stop_box(&self, on: &str) {
        let _ = self.command(on, "box.stop", json!([]), STOPPING);
    }

    /// Starts computer `on`'s box again (after `stop_box`), in the same home, and waits till it's ready.
    pub fn start_box(&self, on: &str) {
        let _ = self.command(on, "box.start", json!([]), RESTARTING);
    }

    /// How long this test may go with no wait or command of its own (`BETWEEN` unless given).
    pub fn between(&self, most: Duration) {
        self.watched.change(|doing| doing.between = most);
    }

    /// The test got on, in a long run of requests with no wait or command between them.
    pub fn went_on(&self, what: &str) {
        self.watched.change(|doing| doing.last = (what.to_owned(), Instant::now()));
    }

    pub(super) fn command(&self, on: &str, call: &str, args: Value, within: Duration) -> Value {
        let mut fixture = self.fixture.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        fixture.1 += 1;
        let id = fixture.1;
        {
            let mut input = held(&self.process.input);
            let Some(input) = input.as_mut() else { panic!("{on}'s {call}: {}", self.watched.stalled().unwrap_or_else(|| "the two computers were stopped".into())) };
            writeln!(input, "{}", json!({ "id": id, "on": on, "call": call, "args": args })).expect("told");
        }
        let line = fixture.0.line(within, call);
        self.watched.change(|doing| doing.last = (format!("{on}'s {call}"), Instant::now()));
        let answer: Value = serde_json::from_str(&line).unwrap_or_else(|_| panic!("the fixture said {line:?}"));
        assert_eq!(answer["id"], id);
        assert_eq!(answer["ok"], true, "{on}'s {call} failed: {}", answer["error"]);
        answer["result"].clone()
    }
}

impl Drop for TwoComputers {
    fn drop(&mut self) {
        // The app lets go of them first; then the fixture stops them.
        self.boxes.stop();
        // No next view will use A's line. Close it now, or the resident spends its
        // entire 1.5 s shutdown grace period waiting for the app's idle stream.
        if client_tests() {
            self.app().line().set_timing(kuvo_box::line::LineTiming {
                quiet: Duration::ZERO, linger: Duration::ZERO, ..Default::default()
            });
        }
        self.process.stop();
        self.watched.change(|doing| doing.over = true);
        // (A test that took no notice of what it was blocked on being ended fails all the same.)
        if let Some(why) = self.watched.stalled() && !std::thread::panicking() {
            panic!("{why}");
        }
    }
}

/// Waits for `check` to give something, failing after `within` with what it waited for. A `check`
/// that doesn't come back is ended a little after that (`UNANSWERED`), with the two computers.
pub fn until<T>(what: &str, within: Duration, mut check: impl FnMut() -> Option<T>) -> T {
    let waiting = Waiting::on(what, within);
    let deadline = Instant::now() + within;
    loop {
        let found = check();
        // (Nothing it finds once they're stopped counts.)
        if let Some(why) = waiting.0.as_ref().and_then(|watched| watched.stalled()) {
            panic!("{why}");
        }
        if let Some(found) = found {
            return found;
        }
        assert!(Instant::now() < deadline, "waited {within:?} for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A bot that lives on B, its conversation where B keeps conversations.
pub fn a_bot_on_b(two: &TwoComputers, id: &str, session: &str) {
    let folder = two.b.home.join("bots").join(id);
    std::fs::create_dir_all(&folder).unwrap();
    let at = "2026-10-01T09:00:00Z";
    let look = json!({ "color": "sky", "shape": "gem", "face": "wink" });
    std::fs::write(folder.join("bot.json"), json!({ "kuvo": 1, "id": id, "name": "VPS Manager", "job": "Looks after the server", "look": look, "created": at, "updated": at }).to_string()).unwrap();
    std::fs::write(folder.join("session"), session).unwrap();
    std::fs::write(folder.join("MEMORY.md"), "# VPS Manager's memory\n").unwrap();
    std::fs::write(folder.join("via"), "bridge").unwrap();
    two.agents("B", "agents.seed", json!([session, { "title": "VPS Manager", "directory": folder, "metadata": { "kuvo": { "bot": id } } }]));
}
