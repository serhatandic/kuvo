//! The stall check through the real engine, background work, wake delivery and session list, with
//! a process source given by the test and one real process tree stopped by the stop tool.

use std::{
    collections::{BTreeSet, HashMap},
    io,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use futures_util::future::BoxFuture;
use kuvo_agents::background::{Background, CommandSource, Printed, WorkOrder};
use kuvo_engine::{AgentCall, AgentLinePrompt, AgentSessionRead, AgentSessionRow, AgentSessionSource, Engine};
use kuvo_os::process::{ProcessIdentity, ProcessInfo};
use kuvo_peers::{
    directory::Roster,
    setup_lists::{ResidentPeers, system_clock},
};
use kuvo_server::Registry;
use kuvo_store::now_ms_u64;
use kuvo_work::{
    bots::{Bots, Setting, setup::NoSetup},
    wakes::Wakes,
    work::{
        Work, WorkSettings,
        stalls::{
            ALMOST_NO_CPU_PERCENT, LONG_COMMAND, NO_OUTPUT_STALL, ProcessProbe, SILENT_TURN,
        },
    },
};
use serde_json::{Map, Value, json};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

struct Agent {
    sessions: Mutex<HashMap<String, Map<String, Value>>>,
    running: watch::Sender<Arc<BTreeSet<String>>>,
    lines: Mutex<HashMap<String, Vec<Value>>>,
    prompts: Mutex<HashMap<String, Vec<Value>>>,
}

impl Default for Agent {
    fn default() -> Self {
        Self {
            sessions: Mutex::default(),
            running: watch::channel(Arc::new(BTreeSet::new())).0,
            lines: Mutex::default(),
            prompts: Mutex::default(),
        }
    }
}

impl Agent {
    fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn add_session(&self, id: &str, title: &str, started_by: Option<&str>) {
        let mut kuvo = Map::new();
        if let Some(starter) = started_by {
            kuvo.insert("startedBy".into(), json!(starter));
        }
        let header = json!({
            "id": id,
            "title": title,
            "location": { "directory": "/work" },
            "model": { "providerID": "test-provider", "id": "test" },
            "time": { "created": 1, "updated": 1 },
            "metadata": { "kuvo": Value::Object(kuvo) },
        });
        self.sessions
            .lock()
            .unwrap()
            .insert(id.to_owned(), header.as_object().unwrap().clone());
    }

    fn set_running(&self, ids: &[&str]) {
        let set: BTreeSet<String> = ids.iter().map(|id| (*id).to_owned()).collect();
        self.running.send_replace(Arc::new(set));
    }

    fn is_running(&self, id: &str) -> bool {
        self.running.borrow().contains(id)
    }

    fn prompts_for(&self, id: &str) -> Vec<Value> {
        self.prompts
            .lock()
            .unwrap()
            .get(id)
            .cloned()
            .unwrap_or_default()
    }
}

impl AgentSessionSource for Agent {
    fn inventory(&self) -> AgentSessionRead<'_> {
        let sessions = self.sessions.lock().unwrap().clone();
        let running = self.running.borrow().clone();
        Box::pin(async move {
            Ok(sessions
                .into_iter()
                .map(|(id, header)| AgentSessionRow {
                    running: running.contains(&id),
                    header,
                })
                .collect())
        })
    }

    fn session<'a>(&'a self, id: &'a str) -> AgentCall<'a, Option<Map<String, Value>>> {
        let found = self.sessions.lock().unwrap().get(id).cloned();
        Box::pin(async move { Ok(found) })
    }

    fn line<'a>(&'a self, id: &'a str) -> AgentCall<'a, Option<Vec<Value>>> {
        let line = self.lines.lock().unwrap().get(id).cloned().unwrap_or_default();
        Box::pin(async move { Ok(Some(line)) })
    }

    fn put_in_line<'a>(&'a self, id: &'a str, prompt: AgentLinePrompt) -> AgentCall<'a, ()> {
        Box::pin(async move {
            let prompt = json!({
                "id": prompt.id,
                "text": prompt.text,
                "queue": prompt.queue,
                "metadata": prompt.metadata,
            });
            self.lines
                .lock()
                .unwrap()
                .entry(id.to_owned())
                .or_default()
                .push(json!({
                    "id": prompt["id"],
                    "text": prompt["text"],
                    "queue": prompt["queue"],
                }));
            self.prompts
                .lock()
                .unwrap()
                .entry(id.to_owned())
                .or_default()
                .push(prompt);
            Ok(())
        })
    }

    fn running_changes(&self) -> Option<watch::Receiver<Arc<BTreeSet<String>>>> {
        Some(self.running.subscribe())
    }
}

struct TestCommand {
    output: Mutex<String>,
    stopped: Arc<AtomicBool>,
}

impl TestCommand {
    fn new(output: &str) -> (Arc<Self>, Arc<AtomicBool>) {
        let stopped = Arc::new(AtomicBool::new(false));
        (
            Arc::new(Self {
                output: Mutex::new(output.to_owned()),
                stopped: stopped.clone(),
            }),
            stopped,
        )
    }

    fn print(&self, text: &str) {
        self.output.lock().unwrap().push_str(text);
    }
}

impl CommandSource for TestCommand {
    fn output(&self) -> BoxFuture<'_, Printed> {
        let text = self.output.lock().unwrap().clone();
        Box::pin(async move {
            Printed {
                total: text.len() as u64,
                output: text,
            }
        })
    }

    fn stop(&self) -> BoxFuture<'_, ()> {
        self.stopped.store(true, Ordering::SeqCst);
        Box::pin(async {})
    }
}

struct FakeProcesses {
    rows: Mutex<Vec<ProcessInfo>>,
}

impl FakeProcesses {
    fn new(rows: Vec<ProcessInfo>) -> Arc<Self> {
        Arc::new(Self {
            rows: Mutex::new(rows),
        })
    }

    fn set(&self, rows: Vec<ProcessInfo>) {
        *self.rows.lock().unwrap() = rows;
    }

    fn set_cpu(&self, pid: u32, cpu_ms: u64) {
        if let Some(row) = self.rows.lock().unwrap().iter_mut().find(|row| row.pid == pid) {
            row.cpu_ms = cpu_ms;
        }
    }
}

impl ProcessProbe for FakeProcesses {
    fn table(&self) -> io::Result<Vec<ProcessInfo>> {
        Ok(self.rows.lock().unwrap().clone())
    }

    fn stop(&self, identities: &[ProcessIdentity], _grace: Duration) -> io::Result<()> {
        let pids: BTreeSet<u32> = identities.iter().map(|id| id.pid).collect();
        self.rows
            .lock()
            .unwrap()
            .retain(|row| !pids.contains(&row.pid));
        Ok(())
    }
}

struct Fixture {
    _home: tempfile::TempDir,
    _peers: ResidentPeers,
    work: Work,
    agent: Arc<Agent>,
    background: Background,
}

async fn fixture(probe: Option<Arc<dyn ProcessProbe>>) -> Fixture {
    let home = tempfile::tempdir().unwrap();
    let agent = Agent::new();
    let engine = Engine::new(home.path().to_owned(), Default::default())
        .unwrap()
        .with_agent_sessions(agent.clone());
    let mut registry = Registry::new();
    let sessions = engine.register(&mut registry);
    let peers = ResidentPeers::start(
        home.path(),
        Roster {
            here: None,
            name: "Fixture".into(),
            main: None,
            members: Vec::new(),
        },
        None,
        None,
        Arc::new(system_clock),
    )
    .await
    .unwrap();
    let bots = Bots::new(
        Setting {
            home: home.path().to_owned(),
            account: home.path().to_owned(),
            name: "Fixture".into(),
            is_mac: false,
        },
        Wakes::new(home.path(), engine.clone()),
        peers.reader(),
        sessions.clone(),
        engine,
        Arc::new(NoSetup),
    );
    let settings = WorkSettings::new(home.path(), home.path(), false);
    let background = Background::default();
    let mut work = Work::new(
        settings,
        home.path(),
        sessions,
        peers.reader(),
        Arc::new(NoSetup),
        bots,
    );
    if let Some(probe) = probe {
        work = work.with_process_probe(probe);
    }
    let work = work.with_background(background.clone());
    Fixture {
        _home: home,
        _peers: peers,
        work,
        agent,
        background,
    }
}

fn holder(home: &Path, session: &str, pid: u32) {
    let folder = home.join("run/agents/hold");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join("test.json"),
        json!({
            "pid": pid,
            "child": null,
            "meta": { "session": session },
            "exited": null
        })
        .to_string(),
    )
    .unwrap();
}

fn proc(pid: u32, ppid: u32, command: &str, started_ms: u64, cpu_ms: u64) -> ProcessInfo {
    ProcessInfo {
        pid,
        ppid,
        cpu_ms,
        started_ms: Some(started_ms),
        command: command.to_owned(),
        identity: ProcessIdentity {
            pid,
            start_identity: format!("{started_ms}:{pid}"),
        },
    }
}

fn command_tree(
    root: u32,
    command: &str,
    started_ms: u64,
) -> Vec<ProcessInfo> {
    vec![
        proc(root, 1, "agent", started_ms, 0),
        proc(
            root + 1,
            root,
            &format!("/bin/sh -c {command}"),
            started_ms + 10,
            0,
        ),
        proc(root + 2, root + 1, command, started_ms + 20, 0),
    ]
}

fn add_foreground(
    fixture: &Fixture,
    session: &str,
    command: &str,
    source: &Arc<TestCommand>,
    started: u64,
) -> String {
    fixture.background.add(
        session,
        "/work",
        command,
        source.clone(),
        started,
        WorkOrder::next(),
        true,
    )
}

fn stalls_file(home: &Path) -> Value {
    std::fs::read_to_string(home.join("run/work/stalls.json"))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or(Value::Null)
}

#[tokio::test]
async fn a_silent_command_with_almost_no_cpu_is_reported_once_with_its_facts() {
    let probe = FakeProcesses::new(Vec::new());
    let fixture = fixture(Some(probe.clone())).await;
    let home = fixture._home.path();
    fixture.agent.add_session("ses_stuck", "Stuck one", Some("ses_lead"));
    fixture.agent.add_session("ses_lead", "Lead", None);
    fixture.agent.set_running(&["ses_stuck"]);
    holder(home, "ses_stuck", 900);
    let t0 = 1_700_000_000_000u64;
    let command = "find /tmp -name needle";
    probe.set(command_tree(900, command, t0));
    let (source, _stopped) = TestCommand::new("searching...\n");
    let id = add_foreground(&fixture, "ses_stuck", command, &source, t0);

    fixture.work.stalls().check_at(t0).await;
    assert_eq!(fixture.agent.prompts_for("ses_lead").len(), 0);
    fixture.work.stalls().check_at(t0 + 5 * 60_000).await;
    assert_eq!(fixture.agent.prompts_for("ses_lead").len(), 0, "not stalled before the threshold");

    let detected = t0 + NO_OUTPUT_STALL.as_millis() as u64 + 60_000;
    probe.set_cpu(902, 500);
    fixture.work.stalls().check_at(detected).await;

    let visible = stalls_file(home);
    assert_eq!(visible["ses_stuck"]["reason"], "noOutput", "{visible}");
    assert_eq!(visible["ses_stuck"]["commandId"], id.as_str());
    assert_eq!(visible["ses_stuck"]["command"], command);

    let prompts = fixture.agent.prompts_for("ses_lead");
    assert_eq!(prompts.len(), 1, "{prompts:?}");
    let text = prompts[0]["text"].as_str().unwrap_or_default();
    assert!(text.starts_with("[Wake-up] "), "{text}");
    assert!(text.contains("ses_stuck"), "{text}");
    assert!(text.contains(command), "{text}");
    assert!(text.contains("11 min"), "{text}");
    assert!(text.contains("CPU so far: 0.5 s"), "{text}");
    assert!(text.contains("searching..."), "{text}");
    assert!(text.contains(&id), "{text}");
    assert!(text.contains("stop_command"), "{text}");
    assert!(fixture.work.notices.read().is_empty(), "the overseer was woken, not the user");

    // Sampling again at the same age, or only a little older, says nothing more.
    fixture.work.stalls().check_at(detected + 60_000).await;
    fixture.work.stalls().check_at(detected + 5 * 60_000).await;
    assert_eq!(fixture.agent.prompts_for("ses_lead").len(), 1);
}

#[tokio::test]
async fn a_busy_long_build_that_prints_output_is_not_flagged_for_silence() {
    let probe = FakeProcesses::new(Vec::new());
    let fixture = fixture(Some(probe.clone())).await;
    let home = fixture._home.path();
    fixture.agent.add_session("ses_build", "Long build", Some("ses_lead"));
    fixture.agent.add_session("ses_lead", "Lead", None);
    fixture.agent.set_running(&["ses_build"]);
    holder(home, "ses_build", 800);
    let t0 = 1_700_100_000_000u64;
    let command = "cargo test --workspace";
    probe.set(command_tree(800, command, t0));
    let (source, _stopped) = TestCommand::new("compiling crate\n");
    add_foreground(&fixture, "ses_build", command, &source, t0);

    for step in 0..=11u64 {
        let now = t0 + step * 5 * 60_000;
        if step > 0 {
            source.print(&format!("step {step}\n"));
        }
        // It also stays busy on one core: high CPU alone is not a stall before the long limit.
        probe.set_cpu(802, step * 5 * 60_000 * 8 / 10);
        fixture.work.stalls().check_at(now).await;
        assert_eq!(
            stalls_file(home).get("ses_build"),
            None,
            "a busy build that prints output was flagged at step {step}"
        );
    }
    assert_eq!(fixture.agent.prompts_for("ses_lead").len(), 0);
    assert!(NO_OUTPUT_STALL.as_millis() < 55 * 60_000);
}

#[tokio::test]
async fn a_busy_command_with_no_output_is_not_flagged_while_it_uses_cpu() {
    let probe = FakeProcesses::new(Vec::new());
    let fixture = fixture(Some(probe.clone())).await;
    let home = fixture._home.path();
    fixture.agent.add_session("ses_quiet_build", "Quiet build", Some("ses_lead"));
    fixture.agent.add_session("ses_lead", "Lead", None);
    fixture.agent.set_running(&["ses_quiet_build"]);
    holder(home, "ses_quiet_build", 700);
    let t0 = 1_700_200_000_000u64;
    let command = "make -j8";
    probe.set(command_tree(700, command, t0));
    let (source, _stopped) = TestCommand::new("");
    add_foreground(&fixture, "ses_quiet_build", command, &source, t0);
    fixture.work.stalls().check_at(t0).await;
    let now = t0 + 55 * 60_000;
    let busy = (55.0 * 60_000.0 * (ALMOST_NO_CPU_PERCENT + 20.0) / 100.0) as u64;
    probe.set_cpu(702, busy);
    fixture.work.stalls().check_at(now).await;
    assert_eq!(stalls_file(home).get("ses_quiet_build"), None);
    assert_eq!(fixture.agent.prompts_for("ses_lead").len(), 0);
}

#[tokio::test]
async fn a_command_past_ordinary_length_is_flagged_even_while_busy() {
    let probe = FakeProcesses::new(Vec::new());
    let fixture = fixture(Some(probe.clone())).await;
    let home = fixture._home.path();
    fixture.agent.add_session("ses_long", "Long command", Some("ses_lead"));
    fixture.agent.add_session("ses_lead", "Lead", None);
    fixture.agent.set_running(&["ses_long"]);
    holder(home, "ses_long", 600);
    let t0 = 1_700_300_000_000u64;
    let command = "yes > /dev/null";
    probe.set(command_tree(600, command, t0));
    let (source, _stopped) = TestCommand::new("still going\n");
    add_foreground(&fixture, "ses_long", command, &source, t0);
    fixture.work.stalls().check_at(t0).await;
    let now = t0 + LONG_COMMAND.as_millis() as u64 + 60_000;
    source.print("more\n");
    let busy = (61.0 * 60_000.0 * 80.0 / 100.0) as u64;
    probe.set_cpu(602, busy);
    fixture.work.stalls().check_at(now).await;
    let visible = stalls_file(home);
    assert_eq!(visible["ses_long"]["reason"], "longRunning", "{visible}");
    let prompts = fixture.agent.prompts_for("ses_lead");
    assert_eq!(prompts.len(), 1, "{prompts:?}");
    let text = prompts[0]["text"].as_str().unwrap_or_default();
    assert!(text.contains("61 min"), "{text}");
    assert!(text.contains("far past ordinary length"), "{text}");
}

#[tokio::test]
async fn an_agent_producing_nothing_with_no_command_is_flagged_and_clears_on_activity() {
    let probe = FakeProcesses::new(Vec::new());
    let fixture = fixture(Some(probe)).await;
    let home = fixture._home.path();
    fixture.agent.add_session("ses_silent", "Hung model", Some("ses_lead"));
    fixture.agent.add_session("ses_lead", "Lead", None);
    fixture.agent.set_running(&["ses_silent"]);
    let t0 = 1_700_400_000_000u64;
    fixture.work.stalls().check_at(t0).await;
    assert_eq!(stalls_file(home).get("ses_silent"), None);
    let silent_at = t0 + SILENT_TURN.as_millis() as u64 + 60_000;
    fixture.work.stalls().check_at(silent_at).await;
    let visible = stalls_file(home);
    assert_eq!(visible["ses_silent"]["reason"], "silent", "{visible}");
    let prompts = fixture.agent.prompts_for("ses_lead");
    assert_eq!(prompts.len(), 1, "{prompts:?}");
    let text = prompts[0]["text"].as_str().unwrap_or_default();
    assert!(text.contains("no tokens or tool calls"), "{text}");
    assert!(text.contains("ses_silent"), "{text}");
    // Another sample while still silent says nothing else.
    fixture.work.stalls().check_at(silent_at + 60_000).await;
    assert_eq!(fixture.agent.prompts_for("ses_lead").len(), 1);
    // The model produces something: the stall clears and is no longer visible.
    fixture
        .work
        .stalls()
        .note_event("ses_silent", "session.step.ended", silent_at + 2 * 60_000);
    fixture.work.stalls().check_at(silent_at + 2 * 60_000).await;
    assert_eq!(stalls_file(home).get("ses_silent"), None);
    assert_eq!(fixture.agent.prompts_for("ses_lead").len(), 1);
}

#[tokio::test]
async fn a_session_the_user_started_tells_the_user_instead() {
    let probe = FakeProcesses::new(Vec::new());
    let fixture = fixture(Some(probe)).await;
    fixture.agent.add_session("ses_user", "User work", None);
    fixture.agent.set_running(&["ses_user"]);
    let t0 = 1_700_500_000_000u64;
    fixture.work.stalls().check_at(t0).await;
    fixture
        .work
        .stalls()
        .check_at(t0 + SILENT_TURN.as_millis() as u64 + 60_000)
        .await;
    let notices = fixture.work.notices.read();
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert_eq!(notices[0].notice.category, "blocked");
    assert_eq!(notices[0].notice.thread.as_deref(), Some("ses_user"));
    assert_eq!(notices[0].notice.data["session"], "ses_user");
    assert_eq!(notices[0].notice.title, "User work is stuck");
}

#[cfg(unix)]
#[tokio::test]
async fn the_stop_tool_ends_only_the_stuck_command_while_the_session_continues() {
    let fixture = fixture(None).await;
    let home = fixture._home.path();
    fixture.agent.add_session("ses_stuck", "Stuck one", Some("ses_lead"));
    fixture.agent.add_session("ses_lead", "Lead", None);
    fixture.agent.set_running(&["ses_stuck"]);
    holder(home, "ses_stuck", std::process::id());

    let unique = format!("sleep 41.7 && echo kuvo-stall-test-{}", std::process::id());
    let mut child = std::process::Command::new("/bin/sh")
        .arg("-c")
        .arg(&unique)
        .spawn()
        .unwrap();
    let shell_pid = child.id();
    let started = now_ms_u64().saturating_sub(10 * 60_000 + 30_000);
    let (source, stopped) = TestCommand::new("");
    let id = add_foreground(&fixture, "ses_stuck", &unique, &source, started);
    let now = now_ms_u64();
    fixture.work.stalls().check_at(now).await;
    assert_eq!(stalls_file(home)["ses_stuck"]["reason"], "noOutput");
    assert_eq!(fixture.agent.prompts_for("ses_lead").len(), 1);

    // Find the sleep child before stopping, so both the shell and its child are checked gone.
    let child_pid = {
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        loop {
            let table = kuvo_os::process::process_table().unwrap();
            if let Some(child) = table.iter().find(|row| row.ppid == shell_pid && row.pid != shell_pid) {
                break Some(child.pid);
            }
            if std::time::Instant::now() >= deadline {
                break None;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    assert!(child_pid.is_some(), "the shell has its sleep child");

    let mut args = Map::new();
    args.insert("session".into(), json!("ses_stuck"));
    args.insert("command".into(), json!(id));
    let answer = fixture
        .work
        .agent_tool("stop_command", &args, Some("ses_lead"), None, None, &CancellationToken::new())
        .await
        .unwrap();
    assert!(!answer.refused, "{}", answer.text);
    assert!(answer.text.contains("Stopped the command"), "{}", answer.text);

    let deadline = std::time::Instant::now() + Duration::from_secs(8);
    loop {
        let shell_gone = kuvo_os::process::ProcessIdentity::read(shell_pid)
            .unwrap()
            .is_none();
        let child_gone = child_pid.is_some_and(|pid| {
            kuvo_os::process::ProcessIdentity::read(pid).unwrap().is_none()
        });
        if shell_gone && child_gone {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "the command tree was not stopped");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let _ = child.wait();
    assert!(!stopped.load(Ordering::SeqCst), "stopping the command must not stop the turn");
    assert!(fixture.agent.is_running("ses_stuck"), "the session continues");
    assert_eq!(stalls_file(home).get("ses_stuck"), None, "the stalled row clears");

    let prompts = fixture.agent.prompts_for("ses_stuck");
    assert_eq!(prompts.len(), 1, "{prompts:?}");
    let text = prompts[0]["text"].as_str().unwrap_or_default();
    assert!(text.contains("stopped the command"), "{text}");
    assert!(text.contains("11 minutes"), "{text}");
    assert!(text.contains("Carry on"), "{text}");
    assert_eq!(prompts[0]["queue"], json!(false), "the note steers into the turn");
}
