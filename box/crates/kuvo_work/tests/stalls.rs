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
use kuvo_agents::background::{Background, CommandProcess, CommandSource, Helper, Printed, WorkOrder};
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
    wakes::{Taken, Wakes},
    work::{
        Work, WorkSettings,
        stalls::{
            ALMOST_NO_CPU_PERCENT, IDLE_COMMAND_STALL, MIN_SAMPLE_GAP, NO_OUTPUT_STALL, ProcessProbe,
            SILENT_TURN, STOP_SETTLE,
        },
        watch::tools::Said,
    },
};
use serde_json::{Map, Value, json};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

struct Agent {
    sessions: Mutex<HashMap<String, Map<String, Value>>>,
    running: watch::Sender<Arc<BTreeSet<String>>>,
    recent: Mutex<Vec<Value>>,
    lines: Mutex<HashMap<String, Vec<Value>>>,
    prompts: Mutex<HashMap<String, Vec<Value>>>,
}

impl Default for Agent {
    fn default() -> Self {
        Self {
            sessions: Mutex::default(),
            running: watch::channel(Arc::new(BTreeSet::new())).0,
            recent: Mutex::default(),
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
    fn recent<'a>(&'a self, _: &'a str, _: u32) -> AgentCall<'a, Vec<Value>> {
        let rows = self.recent.lock().unwrap().clone();
        Box::pin(async move { Ok(rows) })
    }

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

    fn approve_command<'a>(
        &'a self, _: &'a str, _: &'a str, _: &'a str, _: Option<&'a str>,
        _: Option<&'a str>, _: Option<&'a str>, _: Option<&'a str>, _: CancellationToken,
    ) -> AgentCall<'a, bool> {
        Box::pin(async { Ok(true) })
    }
}

struct TestCommand {
    output: Mutex<String>,
    stopped: Arc<AtomicBool>,
    process: CommandProcess,
}

impl TestCommand {
    /// A command whose agent says nothing of its process (Claude Code's, Cursor's).
    fn new(output: &str) -> (Arc<Self>, Arc<AtomicBool>) {
        Self::build(output, CommandProcess::default())
    }

    /// A command whose agent names its shell's process and follows its output (OpenCode's).
    fn named(output: &str, pid: u32, started: Option<u64>) -> (Arc<Self>, Arc<AtomicBool>) {
        Self::build(output, CommandProcess { pid: Some(pid), started, follows_output: true, ..Default::default() })
    }

    fn build(output: &str, process: CommandProcess) -> (Arc<Self>, Arc<AtomicBool>) {
        let stopped = Arc::new(AtomicBool::new(false));
        (
            Arc::new(Self {
                output: Mutex::new(output.to_owned()),
                stopped: stopped.clone(),
                process,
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

    fn process(&self) -> BoxFuture<'_, CommandProcess> {
        let process = self.process.clone();
        Box::pin(async move { process })
    }
}

struct FakeProcesses {
    rows: Mutex<Vec<ProcessInfo>>,
    stopped: Mutex<Vec<ProcessIdentity>>,
    allow_stop: AtomicBool,
    end: Mutex<Option<(Background, String)>>,
    /// The shell exits but its descendant stays.
    stubborn: AtomicBool,
}

impl FakeProcesses {
    fn new(rows: Vec<ProcessInfo>) -> Arc<Self> {
        Arc::new(Self {
            rows: Mutex::new(rows),
            stopped: Mutex::new(Vec::new()),
            allow_stop: AtomicBool::new(true),
            end: Mutex::default(),
            stubborn: AtomicBool::new(false),
        })
    }

    fn set(&self, rows: Vec<ProcessInfo>) {
        *self.rows.lock().unwrap() = rows;
    }

    fn set_cpu(&self, pid: u32, cpu_ms: u64) {
        if let Some(row) = self.rows.lock().unwrap().iter_mut().find(|row| row.pid == pid) {
            row.cpu_ms = Some(cpu_ms);
        }
    }

    fn stopped(&self) -> Vec<ProcessIdentity> {
        self.stopped.lock().unwrap().clone()
    }

    fn deny_stop(&self) {
        self.allow_stop.store(false, Ordering::SeqCst);
    }

    fn allow_stop(&self) {
        self.allow_stop.store(true, Ordering::SeqCst);
    }
}

impl ProcessProbe for FakeProcesses {
    fn table(&self) -> io::Result<Vec<ProcessInfo>> {
        if let Some((background, id)) = self.end.lock().unwrap().take() {
            background.end(&id, Some(0));
        }
        Ok(self.rows.lock().unwrap().clone())
    }

    fn stop(&self, identities: &[ProcessIdentity], _grace: Duration) -> io::Result<()> {
        if !self.allow_stop.load(Ordering::SeqCst) {
            return Err(io::Error::other("none of the command's processes could be opened"));
        }
        if self.stubborn.load(Ordering::SeqCst) {
            // Only the descendant survives, reparented after the shell ended.
            self.rows.lock().unwrap().retain(|row| row.identity != identities[0]);
            return Ok(());
        }
        let mut rows = self.rows.lock().unwrap();
        let mut removed = Vec::new();
        rows.retain(|row| {
            if identities.contains(&row.identity) {
                removed.push(row.identity.clone());
                false
            } else {
                true
            }
        });
        if removed.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "none of the command's processes was running",
            ));
        }
        self.stopped.lock().unwrap().extend(removed);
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
        Wakes::new(home.path(), engine.clone(), Taken::at_start(home.path()).await.unwrap()),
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

/// A holder whose agent process (`agent`) runs `session` alone, as Claude Code's or Cursor's does.
/// `started`: when its holder started the agent, as its process says.
fn holder(home: &Path, session: &str, agent: u32, started: u64) {
    holder_record(home, &format!("{session}-{agent}"), agent, started, json!({ "session": session }));
}

fn holder_record(home: &Path, name: &str, agent: u32, started: u64, meta: Value) {
    let folder = home.join("run/agents/hold");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join(format!("{name}.json")),
        json!({
            "pid": agent + 100_000,
            "process": proc(agent + 100_000, 1, started - 1, 0).identity,
            "child": agent,
            "started": started,
            "meta": meta,
            "exited": null
        })
        .to_string(),
    )
    .unwrap();
}

fn proc(pid: u32, ppid: u32, started_ms: u64, cpu_ms: u64) -> ProcessInfo {
    ProcessInfo {
        pid,
        ppid,
        cpu_ms: Some(cpu_ms),
        started_ms: Some(started_ms),
        identity: ProcessIdentity {
            pid,
            start_identity: format!("{started_ms}:{pid}"),
        },
    }
}

/// An agent process `root` (started long before), the command's shell under it, and what the
/// shell runs: the busy process is `root + 2`.
fn command_tree(root: u32, started_ms: u64) -> Vec<ProcessInfo> {
    vec![
        proc(root, root + 100_000, started_ms - 3_600_000, 0),
        proc(root + 1, root, started_ms + 10, 0),
        proc(root + 2, root + 1, started_ms + 20, 0),
        proc(root + 100_000, 1, started_ms - 3_600_001, 0),
    ]
}

async fn stop(fixture: &Fixture, lead: &str, session: &str, command: &str) -> Said {
    let mut args = Map::new();
    args.insert("session".into(), json!(session));
    args.insert("command".into(), json!(command));
    fixture
        .work
        .agent_tool("stop_command", &args, Some(lead), None, None, &CancellationToken::new())
        .await
        .unwrap()
}

#[cfg(unix)]
async fn run_background(fixture: &Fixture, session: &str, command: &str) -> String {
    {
        let mut sessions = fixture.agent.sessions.lock().unwrap();
        let header = sessions.get_mut(session).unwrap();
        header["location"]["directory"] = json!(fixture._home.path());
        header["metadata"]["kuvo"]["applied"] = json!("fullAccess");
    }
    let args = json!({ "command": command });
    let answer = fixture.work.agent_tool(
        "run_in_background", args.as_object().unwrap(), Some(session), None, None,
        &CancellationToken::new(),
    ).await.unwrap();
    assert!(!answer.refused, "{}", answer.text);
    answer.text.split_whitespace().find(|word| word.starts_with("bg_")).unwrap().to_owned()
}

#[cfg(unix)]
#[tokio::test]
async fn stop_background_checks_the_session_and_id_and_wakes_only_its_owner_once() {
    let fixture = fixture(None).await;
    led(&fixture, "ses_worker", "Worker");
    fixture.agent.add_session("ses_other", "Other", None);
    let id = run_background(&fixture, "ses_worker", "sleep 30").await;
    let second = run_background(&fixture, "ses_worker", "sleep 30").await;
    let foreign = stop(&fixture, "ses_other", "ses_worker", &id).await;
    let fake = stop(&fixture, "ses_other", "ses_other", &id).await;
    let still_running = fixture.background.command(&id).unwrap().running;
    let own = stop(&fixture, "ses_worker", "ses_worker", &id).await;
    let ended = stop(&fixture, "ses_worker", "ses_worker", &id).await;
    let left = fixture.background.running("ses_worker", false);
    let delegated = stop(&fixture, "ses_lead", "ses_worker", &second).await;
    // Clean up even on a build that refuses to stop the commands.
    fixture.background.stop(&id).await;
    fixture.background.stop(&second).await;
    assert!(foreign.refused && fake.refused && still_running);
    assert!(!own.refused, "{}", own.text);
    assert!(ended.refused, "{}", ended.text);
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].id, second);
    assert!(!delegated.refused, "{}", delegated.text);
    assert!(fixture.agent.is_running("ses_worker"));
    tokio::time::timeout(Duration::from_secs(5), async {
        while fixture.agent.prompts_for("ses_worker").len() < 2 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }).await.unwrap();
    fixture.work.recover_background_commands().await;
    let prompts = fixture.agent.prompts_for("ses_worker");
    assert_eq!(prompts.len(), 2, "{prompts:?}");
    for event in [id, second] {
        assert!(prompts.iter().any(|prompt| {
            prompt["metadata"]["kuvo"]["wake"]["occurrence"] == format!("background-command:{event}")
                && prompt["text"].as_str().unwrap().contains("stopped")
        }), "{prompts:?}");
    }
    assert!(fixture.agent.prompts_for("ses_lead").is_empty());
    assert!(fixture.agent.prompts_for("ses_other").is_empty());

    let completed = run_background(&fixture, "ses_worker", "exit 0").await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while fixture.agent.prompts_for("ses_worker").len() < 3 {
            // The third wake comes when the command has ended: looked for again until then.
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }).await.unwrap();
    assert!(stop(&fixture, "ses_worker", "ses_worker", &completed).await.refused);
    assert_eq!(fixture.agent.prompts_for("ses_worker").len(), 3);
}

#[cfg(unix)]
#[tokio::test]
async fn stop_background_by_a_bot_reaches_a_child_in_its_own_group() {
    use kuvo_os::process::{ProcessState, stop_processes};
    let fixture = fixture(None).await;
    let bot = fixture._home.path().join("bots/bot_builder");
    std::fs::create_dir_all(&bot).unwrap();
    std::fs::write(bot.join("session"), "ses_bot").unwrap();
    std::fs::write(bot.join("bot.json"), r#"{"kuvo":1,"id":"bot_builder","name":"Builder"}"#).unwrap();
    fixture.agent.add_session("ses_bot", "Builder", None);
    assert!(fixture.work.is_bot_session("ses_bot").await);
    // As in a build script, the job has its own process group under the shell.
    let id = run_background(&fixture, "ses_bot",
        r#"/bin/bash -c 'set -m; /bin/sleep 30 & echo $! > child; wait'"#).await;
    let child = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(text) = std::fs::read_to_string(fixture._home.path().join("child"))
                && let Ok(pid) = text.trim().parse()
                && let Some(child) = ProcessIdentity::read(pid).unwrap()
            {
                break child;
            }
            // The build writes its child's number once it has started: looked for again until then.
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }).await.unwrap();
    let answer = stop(&fixture, "ses_bot", "ses_bot", &id).await;
    fixture.background.stop(&id).await;
    let state = child.state();
    if state == ProcessState::Live {
        stop_processes(&[child], Duration::ZERO).unwrap();
    }
    assert_eq!(state, ProcessState::Stale, "child outlived the command");
    assert!(!answer.refused, "{}", answer.text);
    assert!(fixture.background.running("ses_bot", false).is_empty());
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


const MIN: u64 = 60_000;

fn ms(duration: Duration) -> u64 {
    duration.as_millis() as u64
}

/// A session `ses` started by the lead `ses_lead`, with a turn running.
fn led(fixture: &Fixture, session: &str, title: &str) {
    fixture.agent.add_session(session, title, Some("ses_lead"));
    fixture.agent.add_session("ses_lead", "Lead", None);
    fixture.agent.set_running(&[session]);
}

fn texts(prompts: &[Value]) -> Vec<String> {
    prompts.iter().map(|prompt| prompt["text"].as_str().unwrap_or_default().to_owned()).collect()
}

#[tokio::test]
async fn a_silent_command_with_almost_no_cpu_wakes_its_overseer_once_with_its_facts() {
    let probe = FakeProcesses::new(Vec::new());
    let fixture = fixture(Some(probe.clone())).await;
    let home = fixture._home.path();
    led(&fixture, "ses_stuck", "Stuck one");
    let t0 = 1_700_000_000_000u64;
    holder(home, "ses_stuck", 900, t0 - 3_600_000);
    let command = "find /tmp -name needle";
    probe.set(command_tree(900, t0));
    let (source, _stopped) = TestCommand::new("searching...\n");
    let id = add_foreground(&fixture, "ses_stuck", command, &source, t0);

    fixture.work.stalls().check_at(t0).await;
    fixture.work.stalls().check_at(t0 + 5 * MIN).await;
    assert!(fixture.agent.prompts_for("ses_lead").is_empty(), "not stalled before the threshold");

    let detected = t0 + ms(NO_OUTPUT_STALL) + MIN;
    probe.set_cpu(902, 500);
    fixture.work.stalls().check_at(detected).await;

    let visible = stalls_file(home);
    assert_eq!(visible["ses_stuck"]["reason"], "noOutput", "{visible}");
    assert_eq!(visible["ses_stuck"]["commandId"], id.as_str());
    assert_eq!(visible["ses_stuck"]["command"], command);
    // (Its work may run where Kuvo can't see: the row says it's quiet, not stuck.)
    assert_eq!(visible["ses_stuck"]["warning"], false, "{visible}");
    assert_eq!(visible["ses_stuck"]["words"], "No new output", "{visible}");

    let texts = texts(&fixture.agent.prompts_for("ses_lead"));
    assert_eq!(texts.len(), 1, "{texts:?}");
    let text = &texts[0];
    assert!(text.starts_with("[Wake-up] "), "{text}");
    for part in ["ses_stuck", command, "11 min", "CPU so far: 0.5 s", "searching...", &id, "stop_command", "may be a legitimate wait"] {
        assert!(text.contains(part), "{part:?} missing from {text}");
    }
    assert!(fixture.work.notices.read().is_empty(), "the overseer was woken, not the user");

    // Sampling again while it stays stuck says nothing more.
    for step in 1..=10 {
        fixture.work.stalls().check_at(detected + step * MIN).await;
    }
    assert_eq!(fixture.agent.prompts_for("ses_lead").len(), 1);
}

#[tokio::test]
async fn a_busy_long_build_that_prints_output_is_never_flagged_for_silence() {
    let probe = FakeProcesses::new(Vec::new());
    let fixture = fixture(Some(probe.clone())).await;
    let home = fixture._home.path();
    led(&fixture, "ses_build", "Long build");
    let t0 = 1_700_100_000_000u64;
    holder(home, "ses_build", 800, t0 - 3_600_000);
    probe.set(command_tree(800, t0));
    let (source, _stopped) = TestCommand::new("compiling crate\n");
    add_foreground(&fixture, "ses_build", "cargo test --workspace", &source, t0);
    for step in 0..=11u64 {
        if step > 0 {
            source.print(&format!("step {step}\n"));
        }
        // Quiet on CPU between bursts of output: output alone keeps it unflagged.
        fixture.work.stalls().check_at(t0 + step * 5 * MIN).await;
        assert_eq!(stalls_file(home).get("ses_build"), None, "flagged at step {step}");
    }
    assert!(fixture.agent.prompts_for("ses_lead").is_empty());
}

#[tokio::test]
async fn a_busy_command_with_no_output_is_not_flagged_while_it_uses_cpu() {
    let probe = FakeProcesses::new(Vec::new());
    let fixture = fixture(Some(probe.clone())).await;
    let home = fixture._home.path();
    led(&fixture, "ses_quiet_build", "Quiet build");
    let t0 = 1_700_200_000_000u64;
    holder(home, "ses_quiet_build", 700, t0 - 3_600_000);
    probe.set(command_tree(700, t0));
    let (source, _stopped) = TestCommand::named("", 701, Some(t0 + 10));
    add_foreground(&fixture, "ses_quiet_build", "make -j8", &source, t0);
    for step in 0..=11u64 {
        probe.set_cpu(702, step * 5 * MIN * (ALMOST_NO_CPU_PERCENT as u64 + 20) / 100);
        fixture.work.stalls().check_at(t0 + step * 5 * MIN).await;
    }
    assert_eq!(stalls_file(home).get("ses_quiet_build"), None);
    assert!(fixture.agent.prompts_for("ses_lead").is_empty());
}

/// However long a command runs, it isn't stuck while it keeps working: a three-hour build using
/// CPU with no new output is never flagged, and its overseer never woken.
#[tokio::test]
async fn a_busy_command_is_never_flagged_however_long_it_runs() {
    let probe = FakeProcesses::new(Vec::new());
    let fixture = fixture(Some(probe.clone())).await;
    let home = fixture._home.path();
    led(&fixture, "ses_long", "Long command");
    let t0 = 1_700_300_000_000u64;
    holder(home, "ses_long", 600, t0 - 3_600_000);
    probe.set(command_tree(600, t0));
    let (source, _stopped) = TestCommand::new("still going\n");
    add_foreground(&fixture, "ses_long", "cargo build --release", &source, t0);
    for step in 0..=36u64 {
        probe.set_cpu(602, step * 5 * MIN * 8 / 10);
        fixture.work.stalls().check_at(t0 + step * 5 * MIN).await;
        assert_eq!(stalls_file(home).get("ses_long"), None, "flagged after {} min", step * 5);
    }
    assert!(fixture.agent.prompts_for("ses_lead").is_empty());
    assert!(fixture.work.notices.read().is_empty());
}

#[tokio::test]
async fn an_agent_producing_nothing_with_no_command_is_flagged_and_clears_on_activity() {
    let fixture = fixture(Some(FakeProcesses::new(Vec::new()))).await;
    let home = fixture._home.path();
    led(&fixture, "ses_silent", "Hung model");
    let t0 = 1_700_400_000_000u64;
    fixture.work.stalls().check_at(t0).await;
    assert_eq!(stalls_file(home).get("ses_silent"), None);
    let silent_at = t0 + ms(SILENT_TURN) + MIN;
    fixture.work.stalls().check_at(silent_at).await;
    assert_eq!(stalls_file(home)["ses_silent"]["reason"], "silent");
    assert_eq!(stalls_file(home)["ses_silent"]["warning"], true);
    let texts = texts(&fixture.agent.prompts_for("ses_lead"));
    assert_eq!(texts.len(), 1, "{texts:?}");
    assert!(texts[0].contains("no tokens or tool calls"), "{}", texts[0]);
    assert!(texts[0].contains("ses_silent"), "{}", texts[0]);
    fixture.work.stalls().check_at(silent_at + MIN).await;
    assert_eq!(fixture.agent.prompts_for("ses_lead").len(), 1);
    fixture.work.stalls().note_event("ses_silent", "session.step.ended", silent_at + 2 * MIN);
    fixture.work.stalls().check_at(silent_at + 2 * MIN).await;
    assert_eq!(stalls_file(home).get("ses_silent"), None);
}

/// One that goes quiet again soon after is the same trouble: it isn't news again until the quiet
/// stretch has grown a lot.
#[tokio::test]
async fn a_session_going_quiet_again_does_not_wake_its_overseer_each_time() {
    let fixture = fixture(Some(FakeProcesses::new(Vec::new()))).await;
    led(&fixture, "ses_flaky", "Flaky model");
    let t0 = 1_700_450_000_000u64;
    let stalls = fixture.work.stalls();
    stalls.check_at(t0).await;
    stalls.check_at(t0 + 11 * MIN).await;
    assert_eq!(fixture.agent.prompts_for("ses_lead").len(), 1);
    let mut at = t0 + 11 * MIN;
    for _ in 0..3 {
        at += MIN;
        stalls.note_event("ses_flaky", "session.step.ended", at);
        stalls.check_at(at).await;
        at += 11 * MIN;
        stalls.check_at(at).await;
        assert_eq!(stalls_file(fixture._home.path())["ses_flaky"]["reason"], "silent");
    }
    assert_eq!(fixture.agent.prompts_for("ses_lead").len(), 1, "told once, not on every return");
    // Quiet four times as long as when told: worth telling again.
    stalls.check_at(at + 34 * MIN).await;
    assert_eq!(fixture.agent.prompts_for("ses_lead").len(), 2);
}

#[tokio::test]
async fn a_session_the_user_started_tells_the_user_instead() {
    let fixture = fixture(Some(FakeProcesses::new(Vec::new()))).await;
    fixture.agent.add_session("ses_user", "User work", None);
    fixture.agent.set_running(&["ses_user"]);
    let t0 = 1_700_500_000_000u64;
    fixture.work.stalls().check_at(t0).await;
    fixture.work.stalls().check_at(t0 + ms(SILENT_TURN) + MIN).await;
    let notices = fixture.work.notices.read();
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert_eq!(notices[0].notice.category, "blocked");
    assert_eq!(notices[0].notice.thread.as_deref(), Some("ses_user"));
    assert_eq!(notices[0].notice.data["session"], "ses_user");
    assert_eq!(notices[0].notice.title, "User work is stuck");
}

#[tokio::test]
async fn a_session_a_bot_runs_wakes_that_bot() {
    let fixture = fixture(Some(FakeProcesses::new(Vec::new()))).await;
    let home = fixture._home.path();
    let header_bot = "bot_watch";
    std::fs::create_dir_all(home.join("bots").join(header_bot)).unwrap();
    std::fs::write(home.join("bots").join(header_bot).join("session"), "ses_bot\n").unwrap();
    fixture.agent.add_session("ses_bot", "The bot", None);
    fixture.agent.add_session("ses_worker", "Bot's work", None);
    fixture.agent.sessions.lock().unwrap().get_mut("ses_worker").unwrap()["metadata"]["kuvo"]["by"] =
        json!({ "bot": header_bot });
    fixture.agent.set_running(&["ses_worker"]);
    let t0 = 1_700_550_000_000u64;
    fixture.work.stalls().check_at(t0).await;
    fixture.work.stalls().check_at(t0 + ms(SILENT_TURN) + MIN).await;
    assert_eq!(fixture.agent.prompts_for("ses_bot").len(), 1);
    assert!(fixture.work.notices.read().is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn the_stop_tool_ends_only_the_stuck_command_while_the_session_continues() {
    let fixture = fixture(None).await;
    let home = fixture._home.path();
    led(&fixture, "ses_stuck", "Stuck one");
    let started = now_ms_u64().saturating_sub(10 * MIN + 30_000);
    let unique = format!("sleep 41.7 && echo kuvo-stall-test-{}", std::process::id());
    let mut child = std::process::Command::new("/bin/sh").arg("-c").arg(&unique).spawn().unwrap();
    let shell_pid = child.id();
    let sleep_pid = {
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        loop {
            let table = kuvo_os::process::process_table().unwrap();
            if let Some(row) = table.iter().find(|row| row.ppid == shell_pid) {
                break row.pid;
            }
            assert!(std::time::Instant::now() < deadline, "the shell has its sleep child");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let birth = kuvo_os::process::process_table().unwrap().into_iter()
        .find(|row| row.pid == shell_pid).unwrap().started_ms;
    let (source, stopped) = TestCommand::named("working\n", shell_pid, birth);
    let id = add_foreground(&fixture, "ses_stuck", &unique, &source, started);
    let now = now_ms_u64();
    fixture.work.stalls().check_at(now).await;
    fixture.work.stalls().check_at(now + ms(NO_OUTPUT_STALL) + MIN).await;
    assert_eq!(stalls_file(home)["ses_stuck"]["reason"], "noOutput");
    assert_eq!(fixture.agent.prompts_for("ses_lead").len(), 1);

    let answer = stop(&fixture, "ses_lead", "ses_stuck", &id).await;
    assert!(!answer.refused, "{}", answer.text);
    assert!(answer.text.contains("Stopped the command"), "{}", answer.text);
    let _ = child.wait();
    let deadline = std::time::Instant::now() + Duration::from_secs(8);
    while kuvo_os::process::process_table().unwrap().iter().any(|row| row.pid == sleep_pid) {
        assert!(std::time::Instant::now() < deadline, "the command's sleep still runs");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(!stopped.load(Ordering::SeqCst), "stopping the command must not stop the turn");
    assert!(fixture.agent.is_running("ses_stuck"), "the session continues");
    assert_eq!(stalls_file(home).get("ses_stuck"), None, "the stalled row clears");

    let texts = texts(&fixture.agent.prompts_for("ses_stuck"));
    assert_eq!(texts.len(), 1, "{texts:?}");
    for part in ["stopped the command", "22 minutes without output", "Carry on"] {
        assert!(texts[0].contains(part), "{part:?} missing from {}", texts[0]);
    }
    assert_eq!(fixture.agent.prompts_for("ses_stuck")[0]["queue"], json!(false), "the note steers into the turn");
}

#[tokio::test]
async fn a_command_is_its_agents_one_new_process_whatever_that_process_runs() {
    let probe = FakeProcesses::new(Vec::new());
    let fixture = fixture(Some(probe.clone())).await;
    let home = fixture._home.path();
    led(&fixture, "ses_origin", "Origin");
    let t0 = 1_700_600_000_000u64;
    holder(home, "ses_origin", 900, t0 - 3_600_000);
    probe.set(vec![
        proc(100_900, 1, t0 - 3_600_001, 0),
        proc(900, 100_900, t0 - 3_600_000, 0),
        proc(905, 900, t0 - 3_000_000, 0), // a tool server started long before
        proc(901, 900, t0 + 10, 0),
        proc(902, 901, t0 + 20, 0),
    ]);
    let (source, _stopped) = TestCommand::new("searching...\n");
    let id = add_foreground(&fixture, "ses_origin", "sh -c 'find ~'", &source, t0);
    fixture.work.stalls().check_at(t0).await;
    probe.set_cpu(902, 100);
    fixture.work.stalls().check_at(t0 + ms(NO_OUTPUT_STALL) + MIN).await;
    assert_eq!(stalls_file(home)["ses_origin"]["reason"], "noOutput");

    let answer = stop(&fixture, "ses_lead", "ses_origin", &id).await;
    assert!(!answer.refused, "{}", answer.text);
    let stopped: BTreeSet<u32> = probe.stopped().iter().map(|id| id.pid).collect();
    assert_eq!(stopped, BTreeSet::from([901, 902]), "only the command's own tree is stopped");
    let table = probe.table().unwrap();
    assert!(table.iter().any(|row| row.pid == 900), "the agent process stays");
    assert!(table.iter().any(|row| row.pid == 905), "its tool server stays");
    assert!(fixture.agent.is_running("ses_origin"));
    assert_eq!(stalls_file(home).get("ses_origin"), None);
}

#[tokio::test]
async fn two_sessions_running_the_same_command_stop_only_their_own_tree() {
    let probe = FakeProcesses::new(Vec::new());
    let fixture = fixture(Some(probe.clone())).await;
    let home = fixture._home.path();
    fixture.agent.add_session("ses_a", "First", Some("ses_lead"));
    fixture.agent.add_session("ses_b", "Second", Some("ses_lead"));
    fixture.agent.add_session("ses_lead", "Lead", None);
    fixture.agent.set_running(&["ses_a", "ses_b"]);
    let t0 = 1_700_700_000_000u64;
    holder(home, "ses_a", 900, t0 - 3_600_000);
    holder(home, "ses_b", 950, t0 - 3_600_000);
    let mut rows = command_tree(900, t0);
    rows.extend(command_tree(950, t0));
    probe.set(rows);
    let command = "cargo test -p x";
    let (source_a, _) = TestCommand::new("running a\n");
    let (source_b, _) = TestCommand::new("running b\n");
    let id_a = add_foreground(&fixture, "ses_a", command, &source_a, t0);
    add_foreground(&fixture, "ses_b", command, &source_b, t0);
    fixture.work.stalls().check_at(t0).await;
    fixture.work.stalls().check_at(t0 + ms(NO_OUTPUT_STALL) + MIN).await;
    let visible = stalls_file(home);
    assert_eq!(visible["ses_a"]["reason"], "noOutput", "{visible}");
    assert_eq!(visible["ses_b"]["reason"], "noOutput", "{visible}");

    let answer = stop(&fixture, "ses_lead", "ses_a", &id_a).await;
    assert!(!answer.refused, "{}", answer.text);
    let stopped: BTreeSet<u32> = probe.stopped().iter().map(|id| id.pid).collect();
    assert_eq!(stopped, BTreeSet::from([901, 902]));
    let table = probe.table().unwrap();
    for pid in [900, 950, 951, 952] {
        assert!(table.iter().any(|row| row.pid == pid), "process {pid} stays");
    }
    let visible = stalls_file(home);
    assert_eq!(visible.get("ses_a"), None, "{visible}");
    assert_eq!(visible["ses_b"]["reason"], "noOutput", "{visible}");
}

/// OpenCode runs every conversation's shells in one shared daemon: a command's processes are only
/// the shell its agent names, never the daemon's other children.
#[tokio::test]
async fn a_command_its_agent_names_a_process_for_stops_only_that_shell() {
    let probe = FakeProcesses::new(Vec::new());
    let fixture = fixture(Some(probe.clone())).await;
    let home = fixture._home.path();
    fixture.agent.add_session("ses_shell", "Shell command", Some("ses_lead"));
    fixture.agent.add_session("ses_other", "Other", Some("ses_lead"));
    fixture.agent.add_session("ses_lead", "Lead", None);
    fixture.agent.set_running(&["ses_shell", "ses_other"]);
    let t0 = 1_700_800_000_000u64;
    probe.set(vec![
        proc(500, 1, t0 - MIN, 50_000), // the shared pty daemon
        proc(600, 500, t0 + 10, 0),     // this conversation's shell
        proc(601, 600, t0 + 20, 0),
        proc(610, 500, t0 + 15, 0), // another conversation's shell, started alongside
        proc(611, 610, t0 + 25, 0),
    ]);
    let (source, _) = TestCommand::named("", 600, Some(t0 + 10));
    let (other, _) = TestCommand::named("", 610, Some(t0 + 15));
    let id = add_foreground(&fixture, "ses_shell", "sh -c 'find ~'", &source, t0);
    add_foreground(&fixture, "ses_other", "sleep 1000", &other, t0);
    fixture.work.stalls().check_at(t0).await;
    probe.set_cpu(611, 2 * 3_600_000);
    fixture.work.stalls().check_at(t0 + ms(NO_OUTPUT_STALL) + MIN).await;
    // It printed nothing, but its agent follows what it prints: no output is known to be none.
    let visible = stalls_file(home);
    assert_eq!(visible["ses_shell"]["reason"], "noOutput", "{visible}");
    assert_eq!(visible.get("ses_other"), None, "the busy one isn't stuck: {visible}");

    let answer = stop(&fixture, "ses_lead", "ses_shell", &id).await;
    assert!(!answer.refused, "{}", answer.text);
    let stopped: BTreeSet<u32> = probe.stopped().iter().map(|id| id.pid).collect();
    assert_eq!(stopped, BTreeSet::from([600, 601]));
    let table = probe.table().unwrap();
    for pid in [500, 610, 611] {
        assert!(table.iter().any(|row| row.pid == pid), "process {pid} stays");
    }
}

/// A shared app-server's holder (Codex's: its turns name two conversations) can't say whose its
/// processes are: their CPU is unknown, so the command isn't called quiet, and stop_command refuses.
#[tokio::test]
async fn a_command_under_a_shared_server_is_never_stopped() {
    let probe = FakeProcesses::new(Vec::new());
    let fixture = fixture(Some(probe.clone())).await;
    let home = fixture._home.path();
    fixture.agent.add_session("ses_a", "First", Some("ses_lead"));
    fixture.agent.add_session("ses_b", "Second", Some("ses_lead"));
    fixture.agent.add_session("ses_lead", "Lead", None);
    fixture.agent.set_running(&["ses_a"]);
    holder_record(
        home,
        "codex",
        700,
        1_600_000_000_000,
        json!({
            "provider": "codex@x", "fence": "", "fenced": false,
            "turns": {
                "thr_a": { "session": "ses_a", "turn": "t1" },
                "thr_b": { "session": "ses_b", "turn": "t2" }
            }
        }),
    );
    let t0 = 1_700_900_000_000u64;
    probe.set(vec![
        proc(700, 1, t0 - 3_600_000, 0),
        proc(701, 700, t0 + 10, 0),
        proc(702, 701, t0 + 20, 0),
    ]);
    let (source, _) = TestCommand::new("compiling...\n");
    let id = add_foreground(&fixture, "ses_a", "make release", &source, t0);
    fixture.work.stalls().check_at(t0).await;
    for minutes in [11, 30, 61, 120] {
        fixture.work.stalls().check_at(t0 + minutes * MIN).await;
        assert_eq!(stalls_file(home).get("ses_a"), None, "no output-and-CPU stall without its processes");
    }
    assert!(fixture.agent.prompts_for("ses_lead").is_empty());

    let answer = stop(&fixture, "ses_lead", "ses_a", &id).await;
    assert!(answer.refused, "{}", answer.text);
    assert!(answer.text.contains("Nothing was stopped"), "{}", answer.text);
    assert!(answer.text.contains("stop_session"), "{}", answer.text);
    assert!(probe.stopped().is_empty(), "nothing is stopped when unsure");
    assert_eq!(probe.table().unwrap().len(), 3);
}

#[tokio::test]
async fn a_command_its_agent_reports_no_output_for_is_not_flagged_for_silence() {
    let probe = FakeProcesses::new(Vec::new());
    let fixture = fixture(Some(probe.clone())).await;
    let home = fixture._home.path();
    led(&fixture, "ses_quiet", "Quiet");
    let t0 = 1_701_000_000_000u64;
    holder(home, "ses_quiet", 700, t0 - 3_600_000);
    probe.set(command_tree(700, t0));
    // (Its agent tells its output only at the end: nothing seen yet says nothing of it.)
    let (source, _stopped) = TestCommand::new("");
    add_foreground(&fixture, "ses_quiet", "sleep 100", &source, t0);
    fixture.work.stalls().check_at(t0).await;
    fixture.work.stalls().check_at(t0 + ms(NO_OUTPUT_STALL) + MIN).await;
    assert_eq!(stalls_file(home).get("ses_quiet"), None);
    assert!(fixture.agent.prompts_for("ses_lead").is_empty());
}

#[tokio::test]
async fn a_busy_sample_in_the_last_five_minutes_keeps_the_stall_cleared() {
    let probe = FakeProcesses::new(Vec::new());
    let fixture = fixture(Some(probe.clone())).await;
    let home = fixture._home.path();
    led(&fixture, "ses_quiet", "Quiet");
    let t0 = 1_701_100_000_000u64;
    holder(home, "ses_quiet", 700, t0 - 3_600_000);
    probe.set(command_tree(700, t0));
    let (source, _stopped) = TestCommand::new("compiling\n");
    add_foreground(&fixture, "ses_quiet", "cargo build", &source, t0);
    for minute in [0, 1, 6, 7] {
        fixture.work.stalls().check_at(t0 + minute * MIN).await;
    }
    probe.set_cpu(702, 60_000);
    for minute in [8, 9, 11] {
        fixture.work.stalls().check_at(t0 + minute * MIN).await;
    }
    assert_eq!(stalls_file(home).get("ses_quiet"), None, "a busy minute in the last five");
    fixture.work.stalls().check_at(t0 + 13 * MIN).await;
    assert_eq!(stalls_file(home)["ses_quiet"]["reason"], "noOutput");
    assert_eq!(fixture.agent.prompts_for("ses_lead").len(), 1);
}

#[tokio::test]
async fn samples_taken_less_than_ten_seconds_apart_are_skipped() {
    let probe = FakeProcesses::new(Vec::new());
    let fixture = fixture(Some(probe.clone())).await;
    let home = fixture._home.path();
    led(&fixture, "ses_stuck", "Stuck");
    let t0 = 1_701_200_000_000u64;
    holder(home, "ses_stuck", 700, t0 - 3_600_000);
    probe.set(command_tree(700, t0));
    let (source, _stopped) = TestCommand::new("searching\n");
    add_foreground(&fixture, "ses_stuck", "find /", &source, t0);
    fixture.work.stalls().check_at(t0).await;
    let detected = t0 + ms(NO_OUTPUT_STALL) + MIN;
    fixture.work.stalls().check_at(detected).await;
    assert_eq!(stalls_file(home)["ses_stuck"]["reason"], "noOutput");
    probe.set_cpu(702, 100_000_000);
    fixture.work.stalls().check_at(detected + ms(MIN_SAMPLE_GAP) / 2).await;
    assert_eq!(stalls_file(home)["ses_stuck"]["reason"], "noOutput", "a sample too soon is skipped");
    fixture.work.stalls().check_at(detected + ms(MIN_SAMPLE_GAP)).await;
    assert_eq!(stalls_file(home).get("ses_stuck"), None, "the next one counts");
}

#[tokio::test]
async fn a_silent_turn_with_an_open_tool_call_is_not_flagged_until_it_ends() {
    let fixture = fixture(None).await;
    let home = fixture._home.path();
    led(&fixture, "ses_silent", "Waiting tool");
    let t0 = 1_701_300_000_000u64;
    let stalls = fixture.work.stalls();
    stalls.check_at(t0).await;
    stalls.note_agent_event("ses_silent", "session.tool.called", &json!({ "id": "call_1" }), t0 + MIN);
    let later = t0 + ms(SILENT_TURN) + MIN;
    stalls.check_at(later).await;
    assert_eq!(stalls_file(home).get("ses_silent"), None);
    stalls.note_agent_event("ses_silent", "session.tool.success", &json!({ "id": "call_1" }), later);
    stalls.check_at(later).await;
    assert_eq!(stalls_file(home).get("ses_silent"), None);
    stalls.check_at(later + ms(SILENT_TURN) + MIN).await;
    assert_eq!(stalls_file(home)["ses_silent"]["reason"], "silent");
    assert_eq!(fixture.agent.prompts_for("ses_lead").len(), 1);
}

/// A task, or a command its agent waits on, at work for long: no silence while it works, and none
/// the moment it ends; the quiet counts from its end.
#[tokio::test]
async fn a_silent_turn_with_a_task_or_command_at_work_is_not_flagged_until_long_after_it_ends() {
    let fixture = fixture(None).await;
    let home = fixture._home.path();
    led(&fixture, "ses_silent", "Waiting task");
    let t0 = 1_701_400_000_000u64;
    let stalls = fixture.work.stalls();
    fixture.background.set_tasks("ses_silent", vec![Helper { id: "task1".into(), since: t0, order: None }]);
    stalls.check_at(t0).await;
    let later = t0 + ms(SILENT_TURN) + MIN;
    stalls.check_at(later).await;
    assert_eq!(stalls_file(home).get("ses_silent"), None);
    fixture.background.set_tasks("ses_silent", Vec::new());
    stalls.check_at(later + 15_000).await;
    assert_eq!(stalls_file(home).get("ses_silent"), None, "the task just ended");
    assert!(fixture.agent.prompts_for("ses_lead").is_empty());
    stalls.check_at(later + ms(SILENT_TURN) + MIN).await;
    assert_eq!(stalls_file(home)["ses_silent"]["reason"], "silent");
    assert_eq!(fixture.agent.prompts_for("ses_lead").len(), 1);

    // A command its agent waited on for fifteen quiet minutes, just ended: not silence either.
    led(&fixture, "ses_cmd", "Waiting command");
    let t1 = later + 2 * ms(SILENT_TURN);
    let (source, _stopped) = TestCommand::new("");
    let id = add_foreground(&fixture, "ses_cmd", "sleep 900", &source, t1);
    stalls.check_at(t1).await;
    stalls.check_at(t1 + 15 * MIN).await;
    fixture.background.end(&id, Some(0));
    stalls.check_at(t1 + 15 * MIN + 15_000).await;
    assert_eq!(stalls_file(home).get("ses_cmd"), None, "the command just ended");
}

/// A follow-up turn (a bot's periodic wake-up, say) starting long after the last one: its quiet
/// counts from its own start, not the earlier turn's activity.
#[tokio::test]
async fn a_follow_up_turn_counts_its_quiet_from_its_own_start() {
    let fixture = fixture(None).await;
    let home = fixture._home.path();
    led(&fixture, "ses_bot", "Daily check");
    let t0 = 1_702_100_000_000u64;
    let stalls = fixture.work.stalls();
    stalls.check_at(t0).await;
    stalls.note_event("ses_bot", "session.step.ended", t0 + MIN);
    stalls.note_streamed("ses_bot", t0 + 2 * MIN);
    stalls.check_at(t0 + 2 * MIN).await;
    fixture.agent.set_running(&[]);
    stalls.check_at(t0 + 3 * MIN).await;
    // Thirty minutes later the next turn starts: its own events haven't come yet.
    let next = t0 + 33 * MIN;
    fixture.agent.set_running(&["ses_bot"]);
    stalls.check_at(next).await;
    assert_eq!(stalls_file(home).get("ses_bot"), None, "silent at its first second");
    stalls.check_at(next + 5 * MIN).await;
    assert_eq!(stalls_file(home).get("ses_bot"), None);
    assert!(fixture.agent.prompts_for("ses_lead").is_empty());
    stalls.check_at(next + ms(SILENT_TURN) + MIN).await;
    assert_eq!(stalls_file(home)["ses_bot"]["reason"], "silent");
}

/// The notice history the box tells its clients of is the one stalls are told into.
#[tokio::test]
async fn a_stall_told_to_the_user_reaches_the_notices_clients_follow() {
    let mut fixture = fixture(Some(FakeProcesses::new(Vec::new()))).await;
    let home = fixture._home.path().to_owned();
    let pushed = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let notices = kuvo_work::notices::Notices::new(&home);
    let count = pushed.clone();
    notices.attach_told(Arc::new(move || {
        count.fetch_add(1, Ordering::SeqCst);
    }));
    fixture.work = fixture.work.clone().with_notices(notices);
    fixture.agent.add_session("ses_user", "User work", None);
    fixture.agent.set_running(&["ses_user"]);
    let t0 = 1_702_200_000_000u64;
    fixture.work.stalls().check_at(t0).await;
    fixture.work.stalls().check_at(t0 + ms(SILENT_TURN) + MIN).await;
    assert_eq!(pushed.load(Ordering::SeqCst), 1, "its clients are told of it as it's made");
}

/// One told long ago and gone, returning later on the same session, is news again: its overseer is
/// woken a second time.
#[tokio::test]
async fn a_second_stall_on_the_same_session_wakes_its_overseer_again() {
    let fixture = fixture(Some(FakeProcesses::new(Vec::new()))).await;
    led(&fixture, "ses_again", "Again");
    let t0 = 1_702_300_000_000u64;
    let stalls = fixture.work.stalls();
    stalls.check_at(t0).await;
    stalls.check_at(t0 + 11 * MIN).await;
    assert_eq!(fixture.agent.prompts_for("ses_lead").len(), 1);
    // Busy for well over an hour, then quiet again.
    let mut at = t0 + 11 * MIN;
    while at < t0 + 90 * MIN {
        at += 5 * MIN;
        stalls.note_event("ses_again", "session.step.ended", at);
        stalls.check_at(at).await;
    }
    assert_eq!(fixture.agent.prompts_for("ses_lead").len(), 1);
    stalls.check_at(at + 11 * MIN).await;
    assert_eq!(stalls_file(fixture._home.path())["ses_again"]["reason"], "silent");
    assert_eq!(fixture.agent.prompts_for("ses_lead").len(), 2, "the new stall wakes it again");
}

/// Claude Code tells a command's output only when it ends; its processes are its own agent's new
/// child. Idle for half an hour, it's noticed: on the row as quiet, not stuck, and its overseer told.
#[tokio::test]
async fn a_command_whose_output_is_unseen_is_noticed_after_a_long_idle_stretch() {
    let probe = FakeProcesses::new(Vec::new());
    let fixture = fixture(Some(probe.clone())).await;
    let home = fixture._home.path();
    led(&fixture, "ses_claude", "Hung command");
    let t0 = 1_702_400_000_000u64;
    holder(home, "ses_claude", 700, t0 - 3_600_000);
    probe.set(command_tree(700, t0));
    let (source, _stopped) = TestCommand::new("");
    add_foreground(&fixture, "ses_claude", "npm install", &source, t0);
    let mut at = t0;
    while at < t0 + ms(IDLE_COMMAND_STALL) - MIN {
        fixture.work.stalls().check_at(at).await;
        assert_eq!(stalls_file(home).get("ses_claude"), None, "{} min", (at - t0) / MIN);
        at += 5 * MIN;
    }
    fixture.work.stalls().check_at(t0 + ms(IDLE_COMMAND_STALL) + MIN).await;
    let visible = stalls_file(home);
    assert_eq!(visible["ses_claude"]["reason"], "noOutput", "{visible}");
    assert_eq!(visible["ses_claude"]["warning"], false, "{visible}");
    let texts = texts(&fixture.agent.prompts_for("ses_lead"));
    assert_eq!(texts.len(), 1, "{texts:?}");
    for part in ["may be stuck", "doesn't show what it prints", "call stop_command"] {
        assert!(texts[0].contains(part), "{part:?} missing from {}", texts[0]);
    }
}

#[tokio::test]
async fn a_stall_that_clears_and_returns_does_not_repeat_its_notice() {
    let probe = FakeProcesses::new(Vec::new());
    let fixture = fixture(Some(probe.clone())).await;
    let home = fixture._home.path();
    fixture.agent.add_session("ses_user", "User work", None);
    fixture.agent.set_running(&["ses_user"]);
    let t0 = 1_701_500_000_000u64;
    holder(home, "ses_user", 700, t0 - 3_600_000);
    probe.set(command_tree(700, t0));
    let (source, _stopped) = TestCommand::new("running\n");
    add_foreground(&fixture, "ses_user", "cargo test", &source, t0);
    fixture.work.stalls().check_at(t0).await;
    fixture.work.stalls().check_at(t0 + 11 * MIN).await;
    assert_eq!(stalls_file(home)["ses_user"]["reason"], "noOutput");
    assert_eq!(fixture.work.notices.read().len(), 1);
    // A line of output and a busy moment clear it; quiet again, it returns.
    source.print("one more line\n");
    probe.set_cpu(702, 30_000);
    fixture.work.stalls().check_at(t0 + 12 * MIN).await;
    assert_eq!(stalls_file(home).get("ses_user"), None);
    fixture.work.stalls().check_at(t0 + 18 * MIN).await;
    fixture.work.stalls().check_at(t0 + 23 * MIN).await;
    assert_eq!(stalls_file(home)["ses_user"]["reason"], "noOutput");
    assert_eq!(fixture.work.notices.read().len(), 1, "the same command returning isn't news again");
}

#[tokio::test]
async fn the_stop_tool_says_so_when_nothing_was_stopped() {
    let probe = FakeProcesses::new(Vec::new());
    let fixture = fixture(Some(probe.clone())).await;
    let home = fixture._home.path();
    led(&fixture, "ses_stuck", "Stuck");
    let t0 = 1_701_600_000_000u64;
    holder(home, "ses_stuck", 700, t0 - 3_600_000);
    probe.set(command_tree(700, t0));
    let (source, _stopped) = TestCommand::new("working\n");
    let id = add_foreground(&fixture, "ses_stuck", "make", &source, t0);
    fixture.work.stalls().check_at(t0).await;
    fixture.work.stalls().check_at(t0 + 11 * MIN).await;
    assert_eq!(stalls_file(home)["ses_stuck"]["reason"], "noOutput");

    probe.deny_stop();
    let answer = stop(&fixture, "ses_lead", "ses_stuck", &id).await;
    assert!(answer.refused, "{}", answer.text);
    assert!(answer.text.contains("couldn’t stop the command"), "{}", answer.text);

    // The shell exits but a descendant stays: that isn't stopped either.
    probe.allow_stop();
    probe.stubborn.store(true, Ordering::SeqCst);
    let answer = stop(&fixture, "ses_lead", "ses_stuck", &id).await;
    assert!(answer.refused, "{}", answer.text);
    assert!(answer.text.contains("still running"), "{}", answer.text);
    assert_eq!(stalls_file(home)["ses_stuck"]["reason"], "noOutput", "a failed stop doesn't hide the stall");
    assert!(fixture.agent.prompts_for("ses_stuck").is_empty(), "its agent isn't told of a stop that didn't happen");

    probe.set(command_tree(700, t0));
    probe.stubborn.store(false, Ordering::SeqCst);
    let answer = stop(&fixture, "ses_lead", "ses_stuck", &id).await;
    assert!(!answer.refused, "{}", answer.text);
    assert_eq!(stalls_file(home).get("ses_stuck"), None);
}

/// Stopped, but its agent still lists the command a while later: it's stuck again, and told.
#[tokio::test]
async fn a_command_still_listed_after_its_stop_is_flagged_again() {
    let probe = FakeProcesses::new(Vec::new());
    let fixture = fixture(Some(probe.clone())).await;
    let home = fixture._home.path();
    led(&fixture, "ses_stuck", "Stuck");
    let t0 = 1_701_700_000_000u64;
    holder(home, "ses_stuck", 700, t0 - 3_600_000);
    probe.set(command_tree(700, t0));
    let (source, _stopped) = TestCommand::new("working\n");
    let id = add_foreground(&fixture, "ses_stuck", "make", &source, t0);
    fixture.work.stalls().check_at(t0).await;
    let detected = t0 + 11 * MIN;
    fixture.work.stalls().check_at(detected).await;
    assert_eq!(fixture.agent.prompts_for("ses_lead").len(), 1);
    let answer = stop(&fixture, "ses_lead", "ses_stuck", &id).await;
    assert!(!answer.refused, "{}", answer.text);

    fixture.work.stalls().check_at(detected + ms(STOP_SETTLE) / 2).await;
    assert_eq!(stalls_file(home).get("ses_stuck"), None, "its agent gets a moment to let go");
    fixture.work.stalls().check_at(detected + ms(STOP_SETTLE) + 30_000).await;
    assert_eq!(stalls_file(home)["ses_stuck"]["reason"], "noOutput");
    assert_eq!(stalls_file(home)["ses_stuck"]["warning"], true, "still waited on after its stop: stuck");
    let texts = texts(&fixture.agent.prompts_for("ses_lead"));
    assert_eq!(texts.len(), 2, "{texts:?}");
    assert!(texts[1].contains("still waits on the command"), "{}", texts[1]);
    assert!(texts[1].contains("stop_session"), "{}", texts[1]);
}

/// Time the computer slept is no time stuck: a laptop opened in the morning doesn't flag the
/// command it was running when closed.
#[tokio::test]
async fn time_asleep_counts_toward_no_stall() {
    let probe = FakeProcesses::new(Vec::new());
    let fixture = fixture(Some(probe.clone())).await;
    let home = fixture._home.path();
    led(&fixture, "ses_wait", "Wait");
    let t0 = 1_701_800_000_000u64;
    holder(home, "ses_wait", 700, t0 - 3_600_000);
    probe.set(command_tree(700, t0));
    let (source, _stopped) = TestCommand::new("waiting for the lock\n");
    add_foreground(&fixture, "ses_wait", "flock /tmp/x true", &source, t0);
    let stalls = fixture.work.stalls();
    let awake0 = 5_000_000i64;
    stalls.check(t0, Some(awake0)).await;
    stalls.check(t0 + MIN, Some(awake0 + MIN as i64)).await;
    // Ten hours pass on the wall clock, fifteen seconds awake.
    let woke = t0 + MIN + 10 * 60 * MIN;
    let mut awake = awake0 + MIN as i64 + 15_000;
    stalls.check(woke, Some(awake)).await;
    assert_eq!(stalls_file(home).get("ses_wait"), None);
    // Awake again, quiet and idle, it counts: about ten minutes more and it's flagged.
    let mut at = woke;
    for _ in 0..7 {
        at += MIN;
        awake += MIN as i64;
        stalls.check(at, Some(awake)).await;
        assert_eq!(stalls_file(home).get("ses_wait"), None, "{} min after waking", (at - woke) / MIN);
    }
    assert!(fixture.agent.prompts_for("ses_lead").is_empty());
    for _ in 0..3 {
        at += MIN;
        awake += MIN as i64;
        stalls.check(at, Some(awake)).await;
    }
    assert_eq!(stalls_file(home)["ses_wait"]["reason"], "noOutput");
}

/// A subagent's activity reaches its parent's feed, not its own events: one at work for long is
/// never flagged for producing nothing, nor its parent woken, nor the parent while it waits on it.
#[tokio::test]
async fn a_working_subagent_is_never_flagged_as_producing_nothing() {
    let fixture = fixture(Some(FakeProcesses::new(Vec::new()))).await;
    let home = fixture._home.path();
    fixture.agent.add_session("ses_parent", "Parent", Some("ses_lead"));
    fixture.agent.add_session("ses_sub", "Explore the code", None);
    fixture.agent.sessions.lock().unwrap().get_mut("ses_sub").unwrap().insert("parentID".into(), json!("ses_parent"));
    fixture.agent.add_session("ses_lead", "Lead", None);
    fixture.agent.set_running(&["ses_parent", "ses_sub"]);
    let t0 = 1_701_900_000_000u64;
    for background in [false, true] {
        let child = fixture.background.begin_child("ses_parent", "ses_sub", background);
        for minutes in [0, 11, 30, 60] {
            fixture.work.stalls().check_at(t0 + minutes * MIN).await;
            let visible = stalls_file(home);
            assert_eq!(visible.get("ses_sub"), None, "{visible}");
            assert_eq!(visible.get("ses_parent"), None, "{visible}");
        }
        drop(child);
    }
    assert!(fixture.agent.prompts_for("ses_parent").is_empty(), "its parent isn't woken");
    assert!(fixture.agent.prompts_for("ses_lead").is_empty());
    assert!(fixture.work.notices.read().is_empty());
}

/// A turn waiting for the build it sent to the background, in a step of its own, is no silence
/// however long the build waits for a compiler slot; once that step ends its quiet counts, though
/// the build still runs.
#[tokio::test]
async fn a_turn_waiting_in_a_step_for_its_background_build_does_not_wake_the_overseer() {
    let t0 = 1_701_930_000_000u64;
    let fixture = fixture(Some(FakeProcesses::new(command_tree(900, t0)))).await;
    led(&fixture, "ses_build", "Build");
    let (source, _) = TestCommand::named("Waiting", 901, Some(t0 + 10));
    fixture.background.add(
        "ses_build", "/work", "cargo build", source, t0, WorkOrder::next(), false,
    );
    let stalls = fixture.work.stalls();
    stalls.check_at(t0).await;
    stalls.note_agent_event("ses_build", "session.tool.called", &json!({"id": "wait"}), t0 + 1);
    let done = t0 + 90 * MIN;
    stalls.check_at(done).await;
    assert_eq!(stalls_file(fixture._home.path()).get("ses_build"), None);
    assert!(fixture.agent.prompts_for("ses_lead").is_empty());
    stalls.note_agent_event("ses_build", "session.tool.success", &json!({"id": "wait"}), done);
    stalls.check_at(done + ms(SILENT_TURN)).await;
    assert_eq!(fixture.agent.prompts_for("ses_lead").len(), 1);
}

/// A command left running says nothing of the turn: one whose agent went quiet beside it is as
/// stuck as any.
#[tokio::test]
async fn a_background_command_does_not_hide_a_silent_turn() {
    let t0 = 1_701_935_000_000u64;
    let fixture = fixture(Some(FakeProcesses::new(command_tree(900, t0)))).await;
    led(&fixture, "ses_quiet", "Quiet");
    let (source, _) = TestCommand::named("Serving", 901, Some(t0 + 10));
    fixture.background.add(
        "ses_quiet", "/work", "npm run dev", source, t0, WorkOrder::next(), false,
    );
    let stalls = fixture.work.stalls();
    stalls.check_at(t0).await;
    stalls.check_at(t0 + ms(SILENT_TURN) - MIN).await;
    assert_eq!(stalls_file(fixture._home.path()).get("ses_quiet"), None);
    stalls.check_at(t0 + ms(SILENT_TURN)).await;
    assert_eq!(stalls_file(fixture._home.path())["ses_quiet"]["reason"], "silent");
    assert_eq!(fixture.agent.prompts_for("ses_lead").len(), 1);
}

/// A step its agent never began, with nothing asked about it, is said to be stuck; one that waits
/// for the person isn't.
#[tokio::test]
async fn a_command_its_agent_never_started_is_said_to_be_stuck() {
    let fixture = fixture(Some(FakeProcesses::new(Vec::new()))).await;
    led(&fixture, "ses_never", "Never");
    let t0 = 1_701_937_000_000u64;
    let (source, _) = TestCommand::build("", CommandProcess { unstarted: true, ..Default::default() });
    add_foreground(&fixture, "ses_never", "git status", &source, t0);
    let stalls = fixture.work.stalls();
    stalls.check_at(t0).await;
    stalls.check_at(t0 + ms(NO_OUTPUT_STALL) - MIN).await;
    assert_eq!(stalls_file(fixture._home.path()).get("ses_never"), None);
    stalls.check_at(t0 + ms(NO_OUTPUT_STALL)).await;
    assert_eq!(stalls_file(fixture._home.path())["ses_never"]["words"], "Stuck: command never started");
    let told = fixture.agent.prompts_for("ses_lead");
    assert_eq!(told.len(), 1);
    let text = told[0]["text"].as_str().unwrap();
    assert!(text.contains("git status") && text.contains("never started"), "{text}");
    assert!(!text.contains("CPU") && !text.contains("output"), "{text}");
}

/// A stale parent must not mask the bot the session reports to.
#[tokio::test]
async fn an_unavailable_parent_falls_back_to_the_reporting_bot() {
    let fixture = fixture(Some(FakeProcesses::new(Vec::new()))).await;
    let bot = fixture._home.path().join("bots/bot_watch");
    std::fs::create_dir_all(&bot).unwrap();
    std::fs::write(bot.join("session"), "ses_bot\n").unwrap();
    fixture.agent.add_session("ses_bot", "Bot", None);
    fixture.agent.add_session("ses_sub", "Child", None);
    {
        let mut sessions = fixture.agent.sessions.lock().unwrap();
        let header = sessions.get_mut("ses_sub").unwrap();
        header.insert("parentID".into(), json!("ses_gone"));
        header["metadata"]["kuvo"]["by"] = json!({ "bot": "bot_watch" });
    }
    fixture.agent.set_running(&["ses_sub"]);
    let t0 = 1_701_940_000_000u64;
    fixture.work.stalls().check_at(t0).await;
    fixture.work.stalls().check_at(t0 + ms(SILENT_TURN)).await;
    assert_eq!(fixture.agent.prompts_for("ses_bot").len(), 1);
    assert!(fixture.work.notices.read().is_empty());
}

/// A subagent has no parent in its header. Only the session running it
/// can act on the wake, even if a different session is named in stale metadata.
#[tokio::test]
async fn a_subagent_with_no_saved_parent_wakes_its_live_parent_to_stop_the_command() {
    let t0 = 1_701_950_000_000u64;
    let probe = FakeProcesses::new(command_tree(900, t0));
    let fixture = fixture(Some(probe.clone())).await;
    fixture.agent.add_session("ses_parent", "Parent", None);
    fixture.agent.add_session("ses_other", "Other", None);
    fixture.agent.add_session("ses_sub", "Child", None);
    fixture.agent.set_running(&["ses_parent", "ses_sub"]);
    let _child = fixture.background.begin_child("ses_parent", "ses_sub", false);
    let (source, _) = TestCommand::named("", 901, Some(t0 + 10));
    let id = add_foreground(&fixture, "ses_sub", "find .", &source, t0);
    fixture.work.stalls().check_at(t0).await;
    fixture.work.stalls().check_at(t0 + ms(NO_OUTPUT_STALL)).await;
    assert_eq!(fixture.agent.prompts_for("ses_parent").len(), 1);
    assert!(fixture.work.notices.read().is_empty());

    fixture.agent.sessions.lock().unwrap().get_mut("ses_sub").unwrap()
        .insert("parentID".into(), json!("ses_other"));
    assert!(stop(&fixture, "ses_other", "ses_sub", &id).await.refused);
    assert!(probe.stopped().is_empty());
    assert!(!stop(&fixture, "ses_parent", "ses_sub", &id).await.refused);
    assert_eq!(probe.stopped().iter().map(|p| p.pid).collect::<BTreeSet<_>>(), [901, 902].into());
}

/// Long thinking or a large write streams pieces of text, which come as no event: activity all
/// the same, and only once they stop does the quiet count.
#[tokio::test]
async fn streamed_thinking_or_writing_is_not_silence() {
    let fixture = fixture(Some(FakeProcesses::new(Vec::new()))).await;
    let home = fixture._home.path();
    led(&fixture, "ses_think", "Thinking");
    let t0 = 1_702_000_000_000u64;
    let stalls = fixture.work.stalls();
    stalls.check_at(t0).await;
    for minutes in (1..=30).step_by(3) {
        stalls.note_streamed("ses_think", t0 + minutes * MIN);
        stalls.check_at(t0 + minutes * MIN + 30_000).await;
        assert_eq!(stalls_file(home).get("ses_think"), None, "flagged at {minutes} min");
    }
    assert!(fixture.agent.prompts_for("ses_lead").is_empty());
    stalls.check_at(t0 + 28 * MIN + ms(SILENT_TURN) + MIN).await;
    assert_eq!(stalls_file(home)["ses_think"]["reason"], "silent");
}

/// A command whose output its agent doesn't show, busy for its first 25 minutes and idle since:
/// its half hour counts from when its CPU fell, never from its start, so five idle minutes after a
/// long busy stretch flag nothing.
#[tokio::test]
async fn a_command_whose_output_is_unseen_needs_a_whole_idle_half_hour() {
    let probe = FakeProcesses::new(Vec::new());
    let fixture = fixture(Some(probe.clone())).await;
    let home = fixture._home.path();
    led(&fixture, "ses_claude", "Long install");
    let t0 = 1_702_500_000_000u64;
    holder(home, "ses_claude", 700, t0 - 3_600_000);
    probe.set(command_tree(700, t0));
    let (source, _stopped) = TestCommand::new("");
    add_foreground(&fixture, "ses_claude", "npm install", &source, t0);
    let busy_until = t0 + 25 * MIN;
    let mut at = t0;
    while at <= busy_until {
        // Half a core while it works.
        probe.set_cpu(702, (at - t0) / 2);
        fixture.work.stalls().check_at(at).await;
        at += 5 * MIN;
    }
    for minutes in [30, 31, 40, 50, 54] {
        fixture.work.stalls().check_at(t0 + minutes * MIN).await;
        assert_eq!(stalls_file(home).get("ses_claude"), None, "flagged at {minutes} min");
    }
    assert!(fixture.agent.prompts_for("ses_lead").is_empty());
    fixture.work.stalls().check_at(busy_until + ms(IDLE_COMMAND_STALL) + MIN).await;
    let visible = stalls_file(home);
    assert_eq!(visible["ses_claude"]["reason"], "noOutput", "{visible}");
    assert_eq!(visible["ses_claude"]["since"], busy_until, "quiet since its CPU fell: {visible}");
    assert_eq!(fixture.agent.prompts_for("ses_lead").len(), 1);
}

/// Where its agent doesn't show a command's output, nothing says it printed nothing: the row and
/// the user's notice say how long it has been idle, never "No new output".
#[tokio::test]
async fn a_command_whose_output_is_unseen_is_never_said_to_have_no_new_output() {
    let probe = FakeProcesses::new(Vec::new());
    let fixture = fixture(Some(probe.clone())).await;
    let home = fixture._home.path();
    fixture.agent.add_session("ses_user", "User work", None);
    fixture.agent.set_running(&["ses_user"]);
    let t0 = 1_702_600_000_000u64;
    holder(home, "ses_user", 700, t0 - 3_600_000);
    probe.set(command_tree(700, t0));
    let (source, _stopped) = TestCommand::new("");
    add_foreground(&fixture, "ses_user", "npm install", &source, t0);
    let mut at = t0;
    while at <= t0 + ms(IDLE_COMMAND_STALL) + MIN {
        fixture.work.stalls().check_at(at).await;
        at += 5 * MIN;
    }
    let visible = stalls_file(home);
    assert_eq!(visible["ses_user"]["reason"], "noOutput", "{visible}");
    assert_eq!(visible["ses_user"]["words"], "Low activity", "{visible}");
    let told = fixture.work.notices.read();
    assert_eq!(told.len(), 1);
    let notice = &told[0].notice;
    let said = format!("{} / {:?} / {:?}", notice.title, notice.subtitle, notice.body);
    assert!(!said.to_lowercase().contains("no new output"), "{said}");
    assert!(said.contains("Low activity for 30 min"), "{said}");
}

/// Activity heard after the computer woke, before the next check, stays when it happened: the sleep
/// doesn't push it into the future, and a turn quiet since is flagged on time.
#[tokio::test]
async fn activity_heard_just_after_waking_is_not_moved_into_the_future() {
    let fixture = fixture(Some(FakeProcesses::new(Vec::new()))).await;
    let home = fixture._home.path();
    led(&fixture, "ses_wake", "Woke");
    let t0 = 1_702_700_000_000u64;
    let stalls = fixture.work.stalls();
    let awake0 = 5_000_000i64;
    stalls.check(t0, Some(awake0)).await;
    stalls.check(t0 + MIN, Some(awake0 + MIN as i64)).await;
    // Ten hours asleep; it wakes, its agent does something, and the next check is 15 s later.
    let woke = t0 + MIN + 10 * 60 * MIN;
    stalls.note_event("ses_wake", "session.step.ended", woke + 5_000);
    let checked = woke + 15_000;
    let mut awake = awake0 + MIN as i64 + 15_000;
    stalls.check(checked, Some(awake)).await;
    assert_eq!(stalls_file(home).get("ses_wake"), None);
    let late = checked + ms(SILENT_TURN) + MIN;
    awake += (late - checked) as i64;
    stalls.check(late, Some(awake)).await;
    let visible = stalls_file(home);
    assert_eq!(visible["ses_wake"]["reason"], "silent", "{visible}");
    assert!(visible["ses_wake"]["since"].as_u64().unwrap() <= checked, "{visible}");
    assert_eq!(fixture.agent.prompts_for("ses_lead").len(), 1);
}

#[tokio::test]
async fn a_command_never_inherits_another_child_or_a_reused_pid() {
    let t0 = 1_701_951_000_000;
    let probe = FakeProcesses::new(command_tree(700, t0));
    let fixture = fixture(Some(probe.clone())).await;
    led(&fixture, "ses_cmd", "Command");
    holder(fixture._home.path(), "ses_cmd", 700, t0 - 3_600_000);
    let (source, _) = TestCommand::new("working");
    let id = add_foreground(&fixture, "ses_cmd", "make", &source, t0);
    fixture.work.stalls().check_at(t0).await;
    let mut changed = command_tree(700, t0);
    changed[1].identity.start_identity.push_str("-new");
    probe.set(changed);
    fixture.work.stalls().check_at(t0 + MIN).await;
    assert!(stop(&fixture, "ses_lead", "ses_cmd", &id).await.refused);
    assert!(probe.stopped().is_empty());
}

#[tokio::test]
async fn a_live_child_session_makes_an_unnamed_shell_ambiguous() {
    let t0 = 1_701_952_000_000;
    let probe = FakeProcesses::new(command_tree(700, t0));
    let fixture = fixture(Some(probe.clone())).await;
    led(&fixture, "ses_cmd", "Command");
    holder_record(fixture._home.path(), "agent", 700, t0 - 3_600_000, json!({"session":"ses_cmd"}));
    let (source, _) = TestCommand::new("working");
    let id = add_foreground(&fixture, "ses_cmd", "make", &source, t0);
    fixture.work.stalls().check_at(t0).await;
    holder_record(fixture._home.path(), "agent", 700, t0 - 3_600_000,
        json!({"session":"ses_cmd","claudeChildren":[{"id":"ses_sub","background":true}]}));
    assert!(stop(&fixture, "ses_lead", "ses_cmd", &id).await.refused);
    assert!(probe.stopped().is_empty());
}

#[tokio::test]
async fn a_command_that_ends_during_the_table_read_cannot_be_stopped() {
    let t0 = 1_701_953_000_000;
    let probe = FakeProcesses::new(command_tree(700, t0));
    let fixture = fixture(Some(probe.clone())).await;
    led(&fixture, "ses_cmd", "Command");
    holder(fixture._home.path(), "ses_cmd", 700, t0 - 3_600_000);
    let (source, _) = TestCommand::new("working");
    let id = add_foreground(&fixture, "ses_cmd", "make", &source, t0);
    fixture.work.stalls().check_at(t0).await;
    *probe.end.lock().unwrap() = Some((fixture.background.clone(), id.clone()));
    assert!(stop(&fixture, "ses_lead", "ses_cmd", &id).await.refused);
    assert!(probe.stopped().is_empty());
}

#[tokio::test]
async fn a_command_never_counts_a_tool_still_open_after_missed_events_as_silence() {
    let fixture = fixture(None).await;
    led(&fixture, "ses_tool", "Tool");
    let t0 = 1_701_954_000_000;
    let stalls = fixture.work.stalls();
    stalls.check_at(t0).await;
    *fixture.agent.recent.lock().unwrap() = vec![
        json!({"type":"assistant","content":[{"type":"tool","id":"live","state":{"status":"running"}}]}),
        json!({"type":"idle"}),
        json!({"type":"assistant","content":[{"type":"tool","id":"old","state":{"status":"running"}}]}),
    ];
    stalls.note_missed(t0 + MIN);
    stalls.check_at(t0 + MIN).await;
    stalls.check_at(t0 + 12 * MIN).await;
    assert!(fixture.agent.prompts_for("ses_lead").is_empty());
    stalls.note_agent_event("ses_tool", "session.tool.success", &json!({"id":"live"}), t0 + 13 * MIN);
    stalls.check_at(t0 + 24 * MIN).await;
    assert_eq!(fixture.agent.prompts_for("ses_lead").len(), 1);
}
