//! Two of your computers for the app's tests (docs/testing.md, "Two computers"): two real Rust
//! boxes, each in a temp home of its own, joined as a real setup joins, by the conformance bench's
//! own steps (`protocol/conformance/two-computers.mjs`: the relay stand-in, an invitation code from
//! A, `install --join` on B). The app's client connects to A as the app on A does (its box's own
//! server, as `run/serve.json` names it) and reaches B as it reaches any other of your computers:
//! paired through A, over the relay. A test drives the app on A and acts on B.
//!
//! Needs `node` on the PATH and the box built (`scripts/cargo-box.sh build -p kuvo-box`; another
//! with `KUVO_TEST_BOX_BIN`). Nothing real is reached, no `KUVO_*` of whoever runs the tests reaches
//! the boxes, and they go with the test: dropped (a panic too), the fixture stops them by their pids
//! and removes their homes; killed, the fixture sees its input end and does the same, and what it
//! started is tied to it (adapter.mjs `tied`).

#![allow(dead_code)]

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use kuvo_box::BoxClient;
use kuvo_box::boxes::{Boxes, Options, Reach};
use kuvo_box::link::{MemoryKeeper, WebSocketDial};
use kuvo_box::local::{LocalServer, Speaker};
use serde_json::{Value, json};

/// One of the two computers.
#[derive(Debug, Clone)]
pub struct Side {
    /// Its box's folder (`KUVO_HOME`).
    pub home: PathBuf,
    /// Its key, as your computers list it.
    pub key: String,
}

/// The fixture, until dropped: its input closing ends it, and it stops both boxes.
struct Fixture {
    child: Child,
    input: Option<ChildStdin>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        drop(self.input.take());
        let _ = self.child.wait();
    }
}

pub struct TwoComputers {
    pub a: Side,
    pub b: Side,
    pub relay: String,
    /// The app's computers, as the app on A keeps them.
    pub boxes: Boxes,
    said: Mutex<(BufReader<ChildStdout>, u64)>,
    // (Last: the app lets go of the boxes before they stop.)
    fixture: Mutex<Fixture>,
}

impl TwoComputers {
    pub fn start() -> TwoComputers {
        TwoComputers::with(None)
    }

    /// B with a browser: a Chrome for Testing build as a box keeps one (`chromium-version` beside it).
    pub fn with_browser(build: &Path) -> TwoComputers {
        TwoComputers::with(Some(build))
    }

    fn with(chrome: Option<&Path>) -> TwoComputers {
        let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let script = manifest.join("../../protocol/conformance/two-computers.mjs");
        let binary = std::env::var_os("KUVO_TEST_BOX_BIN").map(PathBuf::from).unwrap_or_else(|| manifest.join("../../box/target/debug/kuvo-box"));
        assert!(binary.exists(), "No box at {}: build it with scripts/cargo-box.sh build -p kuvo-box", binary.display());
        let mut command = Command::new("node");
        command.arg(&script).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::inherit());
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("KUVO_") {
                command.env_remove(name);
            }
        }
        command.env("KUVO_BOX_BIN", &binary);
        if let Some(chrome) = chrome {
            command.env("KUVO_TEST_CHROME_BUILD", chrome);
        }
        let mut child = command.spawn().expect("node runs the two computers' fixture (it must be on the PATH, as for the conformance cases)");
        let output = child.stdout.take().expect("its output");
        let fixture = Fixture { input: child.stdin.take(), child };
        let mut said = BufReader::new(output);
        let mut line = String::new();
        said.read_line(&mut line).expect("its first line");
        let ready: Value = serde_json::from_str(&line).unwrap_or_else(|_| panic!("the two computers didn't start: {line:?}"));
        let side = |name: &str| Side { home: PathBuf::from(ready[name]["home"].as_str().expect("a home")), key: ready[name]["key"].as_str().expect("a key").to_owned() };
        let (a, b) = (side("A"), side("B"));
        // The app on A: A's box on its own server, the others over the relay, its key kept in memory.
        let nearest = LocalServer::recorded(a.home.clone(), Speaker::App, "A");
        let boxes = Boxes::new(Options {
            nearest: Some(Arc::new(nearest)),
            keeper: Arc::new(MemoryKeeper::default()),
            dial: Arc::new(WebSocketDial),
            name: "Kuvo test on A".into(),
            app: env!("CARGO_PKG_VERSION").into(),
            kept: None,
            timing: Default::default(),
        });
        boxes.start();
        let two = TwoComputers { a, b, relay: ready["relay"].as_str().unwrap_or_default().to_owned(), boxes, said: Mutex::new((said, 0)), fixture: Mutex::new(fixture) };
        until("the app on A to reach B over the relay", Duration::from_secs(60), || {
            two.boxes.rows().iter().any(|row| row.key() == two.b.key && row.reach == Reach::Connected).then_some(())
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

    /// B's box as an app on B itself has it: to see what reached B.
    pub fn on_b(&self) -> BoxClient {
        BoxClient::new(LocalServer::recorded(self.b.home.clone(), Speaker::App, "B"))
    }

    /// Asks computer `on`'s scripted agent (`acp.mjs` `agentsOn`): `call` is `agents.<method>`.
    pub fn agents(&self, on: &str, call: &str, args: Value) {
        let mut said = self.said.lock().unwrap();
        said.1 += 1;
        let id = said.1;
        {
            let mut fixture = self.fixture.lock().unwrap();
            let input = fixture.input.as_mut().expect("the fixture's input");
            writeln!(input, "{}", json!({ "id": id, "on": on, "call": call, "args": args })).expect("told");
        }
        let mut line = String::new();
        said.0.read_line(&mut line).expect("its answer");
        let answer: Value = serde_json::from_str(&line).unwrap_or_else(|_| panic!("the fixture said {line:?}"));
        assert_eq!(answer["id"], id);
        assert_eq!(answer["ok"], true, "{on}'s {call} failed: {}", answer["error"]);
    }
}

impl Drop for TwoComputers {
    fn drop(&mut self) {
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
