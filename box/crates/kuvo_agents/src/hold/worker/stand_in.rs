//! A real holder with no process under it: its agent is two channels in the test, and its socket
//! is reached through a wire the test can cut. The record names the test's own process as the
//! holder and its agent, so both are alive whatever happens to the wire.

use super::*;
use crate::hold::Directory;
use kuvo_os::process::ProcessIdentity;
use std::sync::{Arc, Mutex};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::watch,
};

const ID: &str = "0123456789ab";

#[test]
fn a_cut_lifecycle_log_cannot_swallow_the_next_report() {
    let temp = tempfile::tempdir().unwrap();
    let held = state(temp.path(), "test".into(), protocol::HoldKind::JsonRpc);
    let log = temp.path().join("lifecycle.log");
    for damage in [None, Some(""), Some(r#"{"event":"sta"#)] {
        if let Some(bytes) = damage {
            fs::write(&log, bytes).unwrap();
        }
        held.report("ready", serde_json::json!({}));
        let lines = fs::read_to_string(&log).unwrap();
        let last: serde_json::Value = serde_json::from_str(lines.lines().last().unwrap()).unwrap();
        assert_eq!(last["event"], "ready");
    }
}

#[test]
fn repeated_holder_metadata_leaves_the_published_record_in_place() {
    let temp = tempfile::tempdir().unwrap();
    let mut held = state(temp.path(), "test".into(), protocol::HoldKind::JsonRpc);
    let stamp = || kuvo_store::files::file_stamp(&temp.path().join(format!("{ID}.json"))).unwrap().unwrap();
    held.publish().unwrap();
    let first = stamp();
    held.publish().unwrap();
    assert_eq!(stamp(), first);
    held.record.generation += 1;
    held.publish().unwrap();
    assert_ne!(stamp(), first);
}

/// The agent's side of its stdio.
pub(crate) struct StandIn {
    pub heard: mpsc::Receiver<String>,
    says: mpsc::Sender<String>,
    _stderr: mpsc::Sender<String>,
    folder: PathBuf,
    /// Dropped with it: then the holder goes.
    _quit: oneshot::Sender<()>,
}

impl StandIn {
    /// Holds a stand-in agent: its record in `folder`, its socket in `at`.
    pub async fn start(folder: &Path, at: &Path, key: &str, kind: protocol::HoldKind) -> Self {
        let (stdin, heard) = mpsc::channel(32);
        let (says, stdout) = mpsc::channel(1);
        let (stderr_kept, stderr) = mpsc::channel(1);
        let (quit, gone) = oneshot::channel::<()>();
        let (ready, started) = oneshot::channel();
        let (own, at, key) = (folder.to_owned(), at.to_owned(), key.to_owned());
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(async move {
                kuvo_store::files::private_folder(&own).unwrap();
                let listener = endpoint(&at, ID).unwrap().bind().unwrap();
                let mut state = state(&own, key, kind);
                state.publish().unwrap();
                let agent = Agent {
                    group: None,
                    stdin: Some(stdin),
                    stdout,
                    stderr,
                    status: None,
                    diagnostic: String::new(),
                };
                ready.send(()).unwrap();
                tokio::select! {
                    served = state.serve(listener, agent, std::future::pending()) => served.unwrap(),
                    _ = gone => {}
                }
            });
        });
        started.await.unwrap();
        Self {
            heard,
            says,
            _stderr: stderr_kept,
            folder: folder.to_owned(),
            _quit: quit,
        }
    }

    /// Let the holder finish writing before the test removes its folder.
    pub async fn finish(self) {
        drop(self._quit);
        self.says.closed().await;
    }

    pub async fn say(&self, line: &str) {
        self.says.send(line.into()).await.unwrap();
    }

    pub async fn hear(&mut self) -> serde_json::Value {
        let line = timeout(Duration::from_secs(10), self.heard.recv())
            .await
            .expect("the agent heard nothing")
            .expect("the holder let go of its agent");
        serde_json::from_str(&line).unwrap()
    }

    pub fn record(&self) -> Record {
        let bytes = fs::read(self.folder.join(format!("{ID}.json"))).unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    /// Whether the holder has taken in a line of the agent's with `text` in it.
    pub fn journaled(&self, text: &str) -> bool {
        fs::read_to_string(self.folder.join(format!("{ID}.journal")))
            .unwrap_or_default()
            .contains(text)
    }

    /// How often the holder told its log of `event`.
    pub fn reported(&self, event: &str) -> usize {
        fs::read_to_string(self.folder.join("lifecycle.log"))
            .unwrap_or_default()
            .lines()
            .filter(|line| line.contains(&format!("\"event\":\"{event}\"")))
            .count()
    }

    /// The record as if `identity`'s process held the agent.
    pub fn record_held_by(&self, identity: ProcessIdentity) {
        let mut record = self.record();
        record.pid = identity.pid;
        record.identity.process = identity;
        let bytes = serde_json::to_vec(&record).unwrap();
        kuvo_store::files::write_atomic(&self.folder.join(format!("{ID}.json")), &bytes).unwrap();
    }

    /// Asked to stop for good, as `Directory::stop` leaves word of it (with no signal: the
    /// recorded process is the test's own).
    pub fn ask_to_stop(&self) {
        fs::write(super::super::client::stop_request(&self.folder, ID), b"").unwrap();
    }
}

/// A holder nobody serves yet, its agent, what that hears, and what keeps the agent's output open.
pub(super) fn unserved(folder: &Path) -> (State, Agent, mpsc::Receiver<String>, (mpsc::Sender<String>, mpsc::Sender<String>)) {
    let (stdin, heard) = mpsc::channel(32);
    let (says, stdout) = mpsc::channel(1);
    let (errs, stderr) = mpsc::channel(1);
    let agent = Agent { group: None, stdin: Some(stdin), stdout, stderr, status: None, diagnostic: String::new() };
    (state(folder, "key".into(), protocol::HoldKind::JsonRpc), agent, heard, (says, errs))
}

fn state(folder: &Path, key: String, kind: protocol::HoldKind) -> State {
    let pid = std::process::id();
    let mut meta = serde_json::json!({ "askAnswerReceipts": {}, "turns": {} });
    // (A Claude Code holder this version starts names its asks by itself too.)
    if kind == protocol::HoldKind::ControlJson {
        meta["claudeAsksByHolder"] = true.into();
    }
    let journal_path = folder.join(format!("{ID}.journal"));
    let _ = fs::remove_file(&journal_path);
    State {
        published: Vec::new(),
        record: Record {
            proto: PROTOCOL.into(),
            holder: RUST_HOLDER.into(),
            id: ID.into(),
            kind,
            pid,
            child: Some(pid),
            program: "stand-in".into(),
            cwd: None,
            started: 0,
            bridge: None,
            generation: 0,
            journal_policy: BOUNDED_JOURNAL,
            exited: None,
            meta: meta.as_object().unwrap().clone(),
            key,
            identity: Identity {
                process: ProcessIdentity::read(pid).unwrap().unwrap(),
            },
        },
        journal: Journal::open(journal_path.clone(), kind, 1_000_000).unwrap(),
        files: Files {
            record: folder.join(format!("{ID}.json")),
            journal: journal_path,
            stop: super::super::client::stop_request(folder, ID),
        },
        controller: None,
        acked: 0,
        pin_from: None,
        stderr: String::new(),
        orphan: WAIT_FOR_CONTROLLER,
        linger: WAIT_FOR_CONTROLLER,
        departure: None,
        run: folder.parent().and_then(Path::parent).map(Path::to_owned),
        next: None,
        stopping: None,
        connection_id: 0,
        portable_requests: None,
        lifecycle: folder.join("lifecycle.log"),
        sessions: BTreeSet::new(),
        ask_answer_requests: BTreeMap::new(),
        ask_answer_replies: BTreeMap::new(),
        ask_answer_waiters: BTreeMap::new(),
    }
}

/// What one connection carries.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Carries {
    Both,
    /// What the controller writes is taken and never reaches the holder.
    FromHolder,
    /// What the holder says never reaches the controller.
    ToHolder,
    Nothing,
    Cut,
}

/// The socket controllers connect to, with the holder's own behind it.
pub(crate) struct Wire {
    _home: tempfile::TempDir,
    pub folder: PathBuf,
    pub holders: Directory,
    behind: Arc<Mutex<PathBuf>>,
    connections: Arc<Mutex<Vec<watch::Sender<Carries>>>>,
    open: watch::Sender<bool>,
    lost: mpsc::UnboundedReceiver<String>,
}

impl Wire {
    /// A wire, and the stand-in holder of a JSON-RPC agent behind it.
    pub async fn start() -> (Self, StandIn) {
        Self::start_as(protocol::HoldKind::JsonRpc).await
    }

    /// A wire, and the stand-in holder of a `kind` agent behind it.
    pub async fn start_as(kind: protocol::HoldKind) -> (Self, StandIn) {
        let home = tempfile::Builder::new()
            .prefix("kw-")
            .tempdir_in("/tmp")
            .unwrap();
        let root = kuvo_store::home::Home::new(home.path().to_owned()).unwrap();
        let folder = root.run().join("agents/hold");
        let behind = home.path().join("behind");
        let agent = StandIn::start(&folder, &behind, "the holder's own key", kind).await;
        let mut listener = endpoint(&folder, ID).unwrap().bind().unwrap();
        let behind = Arc::new(Mutex::new(behind));
        let connections = Arc::new(Mutex::new(Vec::new()));
        let (open, opened) = watch::channel(true);
        let (swallowed, lost) = mpsc::unbounded_channel();
        let (to, all) = (behind.clone(), connections.clone());
        tokio::spawn(async move {
            while let Ok(stream) = listener.accept().await {
                if !*opened.borrow() {
                    continue;
                }
                let at = to.lock().unwrap().clone();
                let Ok(holder) = endpoint(&at, ID).unwrap().connect().await else {
                    continue;
                };
                let (carries, state) = watch::channel(Carries::Both);
                all.lock().unwrap().push(carries);
                tokio::spawn(carry(stream, holder, state, swallowed.clone()));
            }
        });
        let wire = Self {
            holders: Directory::for_home(&root),
            _home: home,
            folder,
            behind,
            connections,
            open,
            lost,
        };
        (wire, agent)
    }

    /// Connections made so far.
    pub fn connected(&self) -> usize {
        self.connections.lock().unwrap().len()
    }

    fn set(&self, connection: usize, carries: Carries) {
        self.connections.lock().unwrap()[connection].send_replace(carries);
    }

    pub fn cut(&self, connection: usize) {
        self.set(connection, Carries::Cut);
    }

    /// From here on what's written never arrives, though writing it goes well.
    pub fn lose_writes(&self, connection: usize) {
        self.set(connection, Carries::FromHolder);
    }

    /// Just the first complete frame, even if the OS coalesced two writes.
    pub async fn first_lost_frame(&mut self) -> serde_json::Value {
        self.first_lost_matching(|_| true).await
    }

    /// Ignore acknowledgements of the agent's own control responses.
    pub async fn first_lost_input(&mut self) -> serde_json::Value {
        self.first_lost_matching(|frame| frame["i"].is_string() || frame["meta"]["turns"].is_object()).await
    }

    async fn first_lost_matching(&mut self, matches: impl Fn(&serde_json::Value) -> bool) -> serde_json::Value {
        let mut bytes = String::new();
        timeout(Duration::from_secs(15), async {
            loop {
                bytes.push_str(&self.lost.recv().await.unwrap());
                while let Some(end) = bytes.find('\n') {
                    let frame = serde_json::from_str(&bytes[..end]).unwrap();
                    if matches(&frame) {
                        return frame;
                    }
                    bytes.drain(..=end);
                }
            }
        }).await.expect("the RPC sent no matching frame")
    }

    pub fn lose_everything(&self, connection: usize) {
        self.set(connection, Carries::Nothing);
    }

    pub fn lose_output(&self, connection: usize) {
        self.set(connection, Carries::ToHolder);
    }

    /// Waits until something written that has `text` in it was lost.
    pub async fn lost(&mut self, text: &str) {
        let mut all = String::new();
        timeout(Duration::from_secs(10), async {
            while !all.contains(text) {
                all.push_str(&self.lost.recv().await.unwrap());
            }
        })
        .await
        .expect("nothing like it was lost");
    }

    /// Whether new connections reach the holder.
    pub fn open(&self, open: bool) {
        self.open.send_replace(open);
    }

    /// New connections reach the holder at `at` instead.
    pub fn lead_to(&self, at: &Path) {
        *self.behind.lock().unwrap() = at.to_owned();
    }
}

async fn carry(
    controller: LocalStream,
    holder: LocalStream,
    mut state: watch::Receiver<Carries>,
    swallowed: mpsc::UnboundedSender<String>,
) {
    let (mut from_controller, mut to_controller) = tokio::io::split(controller);
    let (mut from_holder, mut to_holder) = tokio::io::split(holder);
    let carries = state.clone();
    let inward = async {
        let mut bytes = [0; 8192];
        while let Ok(n @ 1..) = from_controller.read(&mut bytes).await {
            let now = *carries.borrow();
            if matches!(now, Carries::Both | Carries::ToHolder) {
                if to_holder.write_all(&bytes[..n]).await.is_err() {
                    return;
                }
            } else {
                let _ = swallowed.send(String::from_utf8_lossy(&bytes[..n]).into_owned());
            }
        }
    };
    let carries = state.clone();
    let outward = async {
        let mut bytes = [0; 8192];
        while let Ok(n @ 1..) = from_holder.read(&mut bytes).await {
            let now = *carries.borrow();
            if matches!(now, Carries::Both | Carries::FromHolder)
                && to_controller.write_all(&bytes[..n]).await.is_err()
            {
                return;
            }
        }
    };
    let cut = async {
        let _ = state.wait_for(|carries| *carries == Carries::Cut).await;
    };
    tokio::select! {
        () = inward => {}
        () = outward => {}
        () = cut => {}
    }
}
