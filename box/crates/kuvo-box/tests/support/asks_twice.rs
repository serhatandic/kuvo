//! An agent asks twice in one turn, always under the same number: its answer to the first is
//! never the second's. The test binary is the agent.
#![allow(dead_code)]

#[cfg(unix)]
#[path = "../../../../test/program.rs"]
mod test_program;

use kuvo_agents::{
    accounts::AgentKind,
    hold::Record,
    inbox::{Delivery, InboxEvent, Input},
    live_asks::{Ask, AskKey, LiveAsks, PendingAsk, Reply},
    permissions::ConfigLocation,
    resident::ResidentAgents,
    roster::Factory,
    runtime::Runtime,
    session::{Answer, Decision, Outcome},
    session_runs::{Handover, SessionRuns, Update},
    session_store::{MessageOrder, SessionStore},
};
use kuvo_store::home::Home;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    env, fs,
    io::Write,
    mem::ManuallyDrop,
    net::Shutdown,
    os::{
        fd::FromRawFd,
        unix::{fs::PermissionsExt, net::UnixStream},
    },
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
    time::Duration,
};

const SESSION: &str = "ses_interrupted";

/// `scenario` in a private environment, where the agent's `program` is this binary's `stand_in`
/// and its home holds `files`.
pub fn run(
    scenario: &str,
    (program, stand_in): (&str, &str),
    files: &[(&str, &str)],
    variables: &[(&str, &str)],
) {
    let root = tempfile::Builder::new()
        .prefix("kr-")
        .tempdir_in("/tmp")
        .unwrap();
    let bin = root.path().join("bin");
    fs::create_dir(&bin).unwrap();
    let launcher = bin.join(program);
    test_program::write(
        &launcher,
        format!(
            "#!/bin/sh\nexec '{}' --exact {stand_in} --ignored --nocapture --quiet\n",
            env::current_exe()
                .unwrap()
                .display()
                .to_string()
                .replace('\'', "'\\''")
        ),
    )
    .unwrap();
    fs::set_permissions(&launcher, fs::Permissions::from_mode(0o700)).unwrap();
    for (name, text) in files {
        let file = root.path().join(name);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    }

    let mut command = Command::new(env::current_exe().unwrap());
    command.env_clear();
    for name in ["HOME", "USERPROFILE", "TMPDIR", "TEMP", "TMP"] {
        command.env(name, root.path());
    }
    let output = command
        .env("PATH", bin)
        .env("CODEX_HOME", root.path().join(".codex"))
        .env("KUVO_TEST_PATH_ONLY", "1")
        .env("FIXTURE_ROOT", root.path())
        .envs(variables.iter().copied())
        .env("FIXTURE_BOX", env!("CARGO_BIN_EXE_kuvo-box"))
        .args(["--exact", scenario, "--ignored", "--nocapture"])
        .output()
        .unwrap();
    if !output.status.success() {
        stop_holders(root.path());
    }
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

pub fn stop_holders(root: &Path) {
    let runtime = Runtime::for_home(&Home::new(root.to_owned()).unwrap());
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let _ = tokio::time::timeout(Duration::from_secs(5), async {
                for record in runtime.holders().records().await.unwrap_or_default() {
                    if let Ok(mut controller) = runtime
                        .holders()
                        .adopt(&record, kuvo_agents::hold::Replay::Idle)
                        .await
                    {
                        let _ = controller.input.unpin().await;
                        let _ = controller.input.end().await;
                        let _ = controller.input.signal("SIGKILL").await;
                        let _ = controller.input.bye().await;
                    }
                }
            })
            .await;
        });
}

/// The agent under test, and what its asks are weighed by.
#[derive(Clone, Copy)]
pub struct Asking {
    pub kind: AgentKind,
    pub provider: &'static str,
    /// What your rules ask about.
    pub action: &'static str,
    pub factory: fn(Home, PathBuf) -> Arc<dyn Factory>,
}

struct Resident {
    agents: ResidentAgents,
    runtime: Runtime,
    store: SessionStore,
    runs: SessionRuns,
}

impl Resident {
    async fn start(asking: Asking, root: &Path, binary: &Path, handover: Option<Handover>) -> Self {
        let home = Home::new(root.to_owned()).unwrap();
        let runtime = Runtime::for_home(&home);
        let store = runtime.sessions().clone();
        let factories = HashMap::from([(asking.kind, (asking.factory)(home, binary.to_owned()))]);
        let (agents, failures) = ResidentAgents::start(runtime.clone(), factories)
            .await
            .unwrap();
        assert!(failures.is_empty(), "{failures:?}");
        let runs = SessionRuns::start_after(
            agents.clone(),
            store.clone(),
            root.to_owned(),
            ConfigLocation::Machine,
            Update {
                adopted: agents.adopted_turns().to_vec(),
                handover,
            },
        );
        Self {
            agents,
            runtime,
            store,
            runs,
        }
    }

    /// The one ask waiting, and its words.
    async fn asked(&self) -> (AskKey, PendingAsk, String) {
        let mut pending = self.runs.asks().pending();
        let asks = BTreeMap::<AskKey, PendingAsk>::clone(
            &pending.wait_for(|asks| !asks.is_empty()).await.unwrap(),
        );
        assert_eq!(asks.len(), 1);
        let (key, asked) = asks.into_iter().next().unwrap();
        let words = match &asked.ask {
            Ask::Permission(ask) => ask.resources.join(" "),
            Ask::Question(ask) => ask.fields[0].description.clone().unwrap(),
        };
        (key, asked, words)
    }

    async fn reply(&self, key: AskKey, reply: Reply) {
        self.runs.asks().reply(key, reply).await.unwrap();
    }

    /// Makes way for the next, as the box does.
    async fn makes_way(&self) -> Handover {
        let held = self.runtime.held_sessions().await.unwrap();
        let handover = self.runs.hand_over(held).await.unwrap();
        if env::var("ASK_PATH").as_deref() == Ok("during") {
            let root = PathBuf::from(env::var_os("FIXTURE_ROOT").unwrap());
            fs::write(root.join("kept"), "").unwrap();
            while answers(&root).len() < 2 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
        let failures = self.agents.prepare_replacement().await;
        assert!(failures.is_empty(), "{failures:?}");
        handover
    }
}

/// Runs `scenario` with the agent's stand-in asking for `kind`. `reply`: once, always, or an
/// answer ("yes"). `path`: the agent restarts after the first answer (retry), and the resident
/// makes way meanwhile (handover); or only the resident does, and the same agent goes on (replay);
/// or only the connection between them drops, and you answer before it's back (drop).
pub fn ask_case(
    scenario: &str,
    agent: (&str, &str),
    files: &[(&str, &str)],
    [kind, reply, path]: [&str; 3],
) {
    // (The resident making way is still waiting to start it again, however slow the computer.)
    let wait = if path == "handover" { "600000" } else { "1" };
    run(
        scenario,
        agent,
        files,
        &[
            ("ASK_KIND", kind),
            ("ASK_REPLY", reply),
            ("ASK_PATH", path),
            ("KUVO_TEST_RETRY_MS", wait),
        ],
    );
}

/// In the scenario's process: what was asked about `words`, and what the agent heard to each. The
/// first is answered as `ask_case` says; the second declined, or answered "no".
pub fn asks_twice(asking: Asking, words: [String; 2]) -> [(Ask, Value); 2] {
    let root = PathBuf::from(env::var_os("FIXTURE_ROOT").unwrap());
    let binary = PathBuf::from(env::var_os("FIXTURE_BOX").unwrap());
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            tokio::time::timeout(Duration::from_secs(20), asks(asking, root, binary, words))
                .await
                .expect("the second ask wasn't put to you, or the turn didn't end")
        })
}

async fn asks(
    asking: Asking,
    root: PathBuf,
    binary: PathBuf,
    words: [String; 2],
) -> [(Ask, Value); 2] {
    let path = env::var("ASK_PATH").unwrap();
    let sessions = root.join("agents/sessions");
    fs::create_dir_all(sessions.join(SESSION)).unwrap();
    fs::write(
        sessions.join(SESSION).join("session.json"),
        json!({
            "id":SESSION,"projectID":"fixture","agent":"build",
            "location":{"directory":root},
            "model":{"providerID":asking.provider,"id":"one"},
            "permissions":[{"action":asking.action,"resource":"*","effect":"ask"}],
            "time":{"created":1,"updated":1}
        })
        .to_string(),
    )
    .unwrap();
    let mut resident = Resident::start(asking, &root, &binary, None).await;
    let message = Input::new(
        "msg_test00000001".into(),
        "Finish my work".into(),
        vec![],
        Delivery::Steer,
    );
    resident
        .runs
        .prompt(SESSION.into(), message, None)
        .await
        .unwrap();
    if matches!(env::var("ASK_KIND").as_deref(), Ok("question" | "choice")) {
        // The agent can now ask both before either is answered, including across
        // a process retry or an attachment to the same holder.
        let mut pending = resident.runs.asks().pending();
        let first = pending.wait_for(|asks| !asks.is_empty()).await.unwrap()
            .keys().next().unwrap().clone();
        let _before = if matches!(path.as_str(), "handover" | "replay" | "during") {
            if path == "handover" {
                loop {
                    let page = resident.store.message_page(SESSION, None, 500, MessageOrder::OldestFirst)
                        .await.unwrap().unwrap();
                    if page.messages.iter().any(|row| row["metadata"]["kuvo"]["nativeAttempt"] == true) {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }
            let handover = resident.makes_way().await;
            let next = Resident::start(asking, &root, &binary, Some(handover)).await;
            Some(std::mem::replace(&mut resident, next))
        } else {
            None
        };
        let mut pending = resident.runs.asks().pending();
        let cards = pending.wait_for(|asks| asks.len() >= 2).await.unwrap().clone();
        assert_eq!(cards.len(), 2);
        let second = cards.keys().find(|key| **key != first).unwrap();
        while answers(&root).len() < 2 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let heard = answers(&root);
        assert_eq!(heard.len(), 2);
        let result = [0, 1].map(|i| {
            let key = if i == 0 { &first } else { second };
            let Ask::Question(question) = &cards[key].ask else { panic!() };
            assert_eq!(question.fields[0].description.as_ref(), Some(&words[i]));
            assert_eq!(heard[i]["asked"], words[i]);
            (cards[key].ask.clone(), heard[i]["heard"].clone())
        });
        let _ = resident.agents.roster().all()[0].agent.shutdown().await;
        return result;
    }
    let (first, asked, said) = resident.asked().await;
    assert_eq!(said, words[0]);
    let yes = match env::var("ASK_REPLY").unwrap().as_str() {
        "always" => Reply::Permission(Decision::Always.into()),
        "once" => Reply::Permission(Decision::Once.into()),
        words => submitted(&asked.ask, words),
    };
    let _before = match path.as_str() {
        "replay" => {
            let handover = resident.makes_way().await;
            assert!(handover.retries.is_empty());
            answered_unheard(&sessions, &first, &asked.ask, yes).await;
            assert!(answers(&root).is_empty());
            let next = Resident::start(asking, &root, &binary, Some(handover)).await;
            Some(std::mem::replace(&mut resident, next))
        }
        "handover" => {
            resident.reply(first.clone(), yes).await;
            // (Its exit is saved: the turn waits to start it again.)
            loop {
                let page = resident
                    .store
                    .message_page(SESSION, None, 500, MessageOrder::OldestFirst)
                    .await
                    .unwrap()
                    .unwrap();
                if page
                    .messages
                    .iter()
                    .any(|row| row["metadata"]["kuvo"]["nativeAttempt"] == true)
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            let handover = resident.makes_way().await;
            assert!(handover.retries.contains_key(SESSION));
            let next = Resident::start(asking, &root, &binary, Some(handover)).await;
            Some(std::mem::replace(&mut resident, next))
        }
        "drop" => {
            let gone = Gone::drop_connection(&resident, &root).await;
            resident.reply(first.clone(), yes).await;
            assert!(answers(&root).is_empty());
            gone.is_back();
            None
        }
        _ => {
            resident.reply(first.clone(), yes).await;
            None
        }
    };
    let mut events = resident.runs.events();
    let (second, again, said) = resident.asked().await;
    assert_eq!(said, words[1]);
    assert_ne!(second, first);
    // It has heard the one answer, to what it was given for.
    let heard = answers(&root);
    assert_eq!(heard.len(), 1, "{heard:?}");
    assert_eq!(heard[0]["asked"], words[0]);
    if path == "drop" {
        // The same agent asked both, each on a line of its own, and was prompted once.
        let holder = only_holder(&resident).await.id;
        let line = |key: &AskKey| {
            let (name, line) = key.id.rsplit_once('-').unwrap();
            assert!(name.ends_with(&holder), "{name}");
            line.parse::<u64>().unwrap()
        };
        assert!(line(&second) > line(&first));
        assert_eq!(attached(&root), 2);
    }
    let no = match &again.ask {
        Ask::Permission(_) => Reply::Permission(Decision::Reject.into()),
        Ask::Question(_) => submitted(&again.ask, "no"),
    };
    resident.reply(second, no).await;
    loop {
        if let InboxEvent::Ended {
            session, outcome, ..
        } = events.recv().await.unwrap()
            && session == SESSION
        {
            assert!(matches!(outcome, Some(Outcome::Succeeded)), "{outcome:?}");
            break;
        }
    }
    let _ = resident.agents.roster().all()[0].agent.shutdown().await;
    let heard = answers(&root);
    assert_eq!(heard.len(), 2, "{heard:?}");
    assert_eq!(heard[1]["asked"], words[1]);
    if path == "drop" {
        let prompts = fs::read_to_string(root.join("prompts")).unwrap();
        assert_eq!(prompts.lines().count(), 1, "{prompts}");
    }
    [
        (asked.ask, heard[0]["heard"].clone()),
        (again.ask, heard[1]["heard"].clone()),
    ]
}

async fn only_holder(resident: &Resident) -> Record {
    let mut records = resident.runtime.holders().records().await.unwrap();
    assert_eq!(records.len(), 1, "one agent process was started");
    records.remove(0)
}

fn holders(root: &Path) -> PathBuf {
    let home = Home::new(root.to_owned()).unwrap();
    home.run().join("agents/hold")
}

/// How often the resident attached to a holder.
fn attached(root: &Path) -> usize {
    fs::read_to_string(holders(root).join("lifecycle.log"))
        .unwrap()
        .matches(r#""event":"controller attached""#)
        .count()
}

/// The resident's connection to its agent's holder dropped, and none can be made.
struct Gone {
    socket: PathBuf,
    away: PathBuf,
}

impl Gone {
    /// Both keep running: only their socket goes.
    async fn drop_connection(resident: &Resident, root: &Path) -> Self {
        // (What's noted after the prompt shows the holder has it: else the turn ends as lost.)
        let holder = loop {
            let holder = only_holder(resident).await;
            if holder.turns().unwrap().values().any(|turn| {
                let state = turn.state.as_ref();
                turn.request.is_some() || state.is_some_and(|state| state["codexTurn"].is_string())
            }) {
                break holder;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        let socket = holders(root).join(format!("{}.sock", holder.id));
        let away = socket.with_extension("away");
        fs::rename(&socket, &away).unwrap();
        assert_eq!(shut(&socket), 1);
        Self { socket, away }
    }

    fn is_back(self) {
        fs::rename(self.away, self.socket).unwrap();
    }
}

/// Ends this process's own connections to `socket`, as if they broke. How many there were.
fn shut(socket: &Path) -> usize {
    (3..1024)
        .filter(|&number| {
            // SAFETY: never closed here, and only a connection to this test's own holder is ended.
            // For a number that isn't an open socket the calls fail.
            let stream = ManuallyDrop::new(unsafe { UnixStream::from_raw_fd(number) });
            stream.peer_addr().is_ok_and(|peer| {
                peer.as_pathname().and_then(Path::file_name) == socket.file_name()
            }) && stream.shutdown(Shutdown::Both).is_ok()
        })
        .count()
}

/// You answered, and the resident went before the agent heard: what's saved is all there is.
async fn answered_unheard(sessions: &Path, key: &AskKey, ask: &Ask, reply: Reply) {
    let book = LiveAsks::start_with(Some(sessions.to_owned()));
    let turn = book.for_turn(key.session.clone(), key.turn.clone());
    let ask = ask.clone();
    let waiting = tokio::spawn(async move {
        match ask {
            Ask::Permission(ask) => turn.permission(ask).await.map(drop),
            Ask::Question(ask) => turn.question(ask).await.map(drop),
        }
    });
    book.pending()
        .wait_for(|asks| asks.contains_key(key))
        .await
        .unwrap();
    book.reply(key.clone(), reply).await.unwrap();
    waiting.await.unwrap().unwrap();
}

fn submitted(ask: &Ask, words: &str) -> Reply {
    let Ask::Question(ask) = ask else {
        panic!("expected a question");
    };
    let values = [(ask.fields[0].key.clone(), Value::from(words))];
    Reply::Question(Answer::Submitted(values.into_iter().collect()))
}

/// What the agent heard to its requests, in order.
pub fn answers(root: &Path) -> Vec<Value> {
    // The agent can still be writing its last JSON record as we read.
    let records = fs::read_to_string(root.join("answers")).unwrap_or_default();
    let complete = records.rsplit_once('\n').map_or("", |(lines, _)| lines);
    complete.lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// In the agent's process: it was given a prompt.
pub fn prompted(root: &Path) {
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(root.join("prompts"))
        .unwrap();
    writeln!(file, "{}", std::process::id()).unwrap();
}

/// In the agent's process: `message` is what it heard to its ask about `words`.
pub fn hears(root: &Path, words: &str, message: &Value) {
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(root.join("answers"))
        .unwrap();
    let heard = message.get("result").unwrap_or(&message["error"]);
    writeln!(file, "{}", json!({"asked":words,"heard":heard})).unwrap();
}
