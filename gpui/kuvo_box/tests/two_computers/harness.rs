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
//! fixture killed, what it started is tied to it (adapter.mjs `tied`). One pair runs at a time.

#![allow(dead_code)]

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use kuvo_box::BoxClient;
use kuvo_box::boxes::{Boxes, Options, Reach};
use kuvo_box::link::{MemoryKeeper, WebSocketDial};
use kuvo_box::link::relay::{Dial, Halves};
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

/// Eight processes and two relays a pair: one pair at a time, whatever the test threads.
static ONE_PAIR: Mutex<()> = Mutex::new(());

/// One of the two computers.
#[derive(Debug, Clone)]
pub struct Side {
    /// Its box's folder (`KUVO_HOME`).
    pub home: PathBuf,
    /// Its key, as your computers list it.
    pub key: String,
}

/// The fixture, until dropped: its input closing ends it, and it stops both boxes; one that
/// doesn't is stopped by its pid (its tied monitor then stops what it started).
struct Fixture {
    child: Child,
    input: Option<ChildStdin>,
    /// Its output, a line at a time, read on a thread of its own.
    lines: Receiver<String>,
}

impl Fixture {
    fn line(&mut self, within: Duration, waiting_for: &str) -> String {
        match self.lines.recv_timeout(within) {
            Ok(line) => line,
            Err(_) => {
                let _ = self.child.kill();
                panic!("the two computers' fixture said nothing for {within:?}, waiting for {waiting_for}");
            }
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        drop(self.input.take());
        let deadline = Instant::now() + STOPPING;
        while matches!(self.child.try_wait(), Ok(None)) {
            if Instant::now() >= deadline {
                let _ = self.child.kill();
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = self.child.wait();
    }
}

/// The app's network to the real local test relay, interrupted without stopping either resident.
#[derive(Default)]
struct FixtureDial(AtomicBool);

impl Dial for FixtureDial {
    fn dial(&self, url: &str) -> std::io::Result<Halves> {
        if self.0.load(Ordering::Acquire) {
            return Err(std::io::Error::new(std::io::ErrorKind::NotConnected, "fixture relay unavailable"));
        }
        WebSocketDial.dial(url)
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
    _one: MutexGuard<'static, ()>,
}

impl TwoComputers {
    pub fn start() -> TwoComputers {
        TwoComputers::with(None, false, None)
    }

    /// Both send their anonymous usage to `capture`, a test's own server on this computer.
    pub fn with_analytics(capture: &str) -> TwoComputers {
        TwoComputers::with_env(None, false, None, Some(capture))
    }

    /// B with a browser: a Chrome for Testing build as a box keeps one (`chromium-version` beside it).
    pub fn with_browser(build: &Path) -> TwoComputers {
        TwoComputers::with(Some(build), false, None)
    }

    /// B's browser uses a test-local search engine instead of an external service.
    pub fn with_browser_search(build: &Path, search: &str) -> TwoComputers {
        TwoComputers::with(Some(build), false, Some(search))
    }

    /// B has a newer release of its scripted Grok, from a stand-in registry.
    pub fn with_agent_update() -> TwoComputers {
        TwoComputers::with(None, true, None)
    }

    fn with(chrome: Option<&Path>, agent_update: bool, search: Option<&str>) -> TwoComputers {
        TwoComputers::with_env(chrome, agent_update, search, None)
    }

    fn with_env(chrome: Option<&Path>, agent_update: bool, search: Option<&str>, analytics: Option<&str>) -> TwoComputers {
        let one = ONE_PAIR.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let script = manifest.join("../../protocol/conformance/two-computers.mjs");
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
        if agent_update {
            command.env("KUVO_TEST_AGENT_UPDATE", "1");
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
        let mut fixture = Fixture { input: child.stdin.take(), child, lines };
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
        let two = TwoComputers { a, b, relay: ready["relay"].as_str().unwrap_or_default().to_owned(), boxes, dial, fixture: Mutex::new((fixture, 0)), _one: one };
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let row = two.boxes.rows().into_iter().find(|row| row.key() == two.b.key);
            if row.as_ref().is_some_and(|row| row.reach == Reach::Connected) {
                break;
            }
            assert!(Instant::now() < deadline, "the app on A never reached B over the relay: {:?}; pairing {:?}", row.map(|row| row.reach), two.boxes.pairing());
            std::thread::sleep(Duration::from_millis(20));
        }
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

    pub fn relay_up(&self) {
        self.dial.0.store(false, Ordering::Release);
    }

    /// B's box as an app on B itself has it: to see what reached B.
    pub fn on_b(&self) -> BoxClient {
        BoxClient::new(LocalServer::recorded(self.b.home.clone(), Speaker::App, "B"))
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

    pub fn pause_b_to_a(&self, pause: bool) {
        self.command("B", if pause { "relay.pause" } else { "relay.resume" }, json!([]), ANSWERING);
    }

    /// Stops computer `on`'s box, as one switched off: your other computers stop reaching it.
    pub fn stop_box(&self, on: &str) {
        let _ = self.command(on, "box.stop", json!([]), STOPPING);
    }

    /// Starts computer `on`'s box again (after `stop_box`), in the same home, and waits till it's ready.
    pub fn start_box(&self, on: &str) {
        let _ = self.command(on, "box.start", json!([]), RESTARTING);
    }

    fn command(&self, on: &str, call: &str, args: Value, within: Duration) -> Value {
        let mut fixture = self.fixture.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        fixture.1 += 1;
        let id = fixture.1;
        let input = fixture.0.input.as_mut().expect("the fixture's input");
        writeln!(input, "{}", json!({ "id": id, "on": on, "call": call, "args": args })).expect("told");
        let line = fixture.0.line(within, call);
        let answer: Value = serde_json::from_str(&line).unwrap_or_else(|_| panic!("the fixture said {line:?}"));
        assert_eq!(answer["id"], id);
        assert_eq!(answer["ok"], true, "{on}'s {call} failed: {}", answer["error"]);
        answer["result"].clone()
    }
}

impl Drop for TwoComputers {
    fn drop(&mut self) {
        // The app lets go of them first; then the fixture (dropped after) stops them.
        self.boxes.stop();
    }
}

/// Waits for `check` to give something, failing after `within` with what it waited for.
pub fn until<T>(what: &str, within: Duration, mut check: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + within;
    loop {
        if let Some(found) = check() {
            return found;
        }
        assert!(Instant::now() < deadline, "waited {within:?} for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}
