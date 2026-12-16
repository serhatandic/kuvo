//! The run_in_background tool, through its real command runner, log files, persisted records and
//! Kuvo's wake delivery to a stand-in coding agent's conversation.

use std::{
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use kuvo_engine::{
    AgentCall, AgentLinePrompt, AgentSessionRead, AgentSessionSource, Engine,
};
use kuvo_agents::background::Background;
use kuvo_work::work::background_commands::BackgroundCommands;
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

#[derive(Default)]
struct Agent {
    line: Mutex<Vec<Value>>,
    prompts: Mutex<Vec<Value>>,
    approvals: Mutex<Vec<Value>>,
    allow: AtomicBool,
}

impl Agent {
    fn new() -> Arc<Self> {
        let agent = Self::default();
        agent.allow.store(true, Ordering::SeqCst);
        Arc::new(agent)
    }

    fn prompts(&self) -> Vec<Value> {
        self.prompts.lock().unwrap().clone()
    }

    fn approvals(&self) -> Vec<Value> {
        self.approvals.lock().unwrap().clone()
    }
}

impl AgentSessionSource for Agent {
    fn inventory(&self) -> AgentSessionRead<'_> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn session<'a>(&'a self, id: &'a str) -> AgentCall<'a, Option<Map<String, Value>>> {
        Box::pin(async move {
            Ok(json!({
                "id": id,
                "model": { "providerID": "opencode-go", "id": "test" }
            })
            .as_object()
            .cloned())
        })
    }

    fn line<'a>(&'a self, _id: &'a str) -> AgentCall<'a, Option<Vec<Value>>> {
        Box::pin(async move { Ok(Some(self.line.lock().unwrap().clone())) })
    }

    fn put_in_line<'a>(&'a self, _id: &'a str, prompt: AgentLinePrompt) -> AgentCall<'a, ()> {
        Box::pin(async move {
            self.line.lock().unwrap().push(json!({
                "id": prompt.id,
                "text": prompt.text,
                "queue": prompt.queue
            }));
            self.prompts.lock().unwrap().push(json!({
                "id": prompt.id,
                "text": prompt.text,
                "queue": prompt.queue,
                "metadata": prompt.metadata
            }));
            Ok(())
        })
    }

    fn approve_command<'a>(
        &'a self,
        session: &'a str,
        caller: &'a str,
        command: &'a str,
        _call: Option<&'a str>,
        _ask: Option<&'a str>,
        _cancel: CancellationToken,
    ) -> AgentCall<'a, bool> {
        Box::pin(async move {
            self.approvals.lock().unwrap().push(json!({
                "session": session,
                "caller": caller,
                "command": command
            }));
            Ok(self.allow.load(Ordering::SeqCst))
        })
    }
}

fn full_access_data(folder: &Path) -> Value {
    json!({
        "id": "ses_test",
        "location": { "directory": folder },
        "permissions": [],
        "metadata": { "kuvo": { "applied": "fullAccess" } }
    })
}

fn args(command: &str, note: &str) -> Map<String, Value> {
    let mut args = Map::new();
    args.insert("command".into(), json!(command));
    args.insert("note".into(), json!(note));
    args
}

async fn until(mut check: impl FnMut() -> bool, what: &str) {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if check() {
            return;
        }
        assert!(Instant::now() < deadline, "{what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn record(home: &Path, id: &str) -> Value {
    let path = home
        .join("run/background-commands")
        .join(format!("{id}.json"));
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

fn settled(home: &Path, id: &str, state: &str) -> bool {
    let kept = record(home, id);
    kept["state"] == state && kept["woken"] == true
}

#[tokio::test]
async fn a_command_started_through_the_tool_wakes_the_conversation_once_with_exit_status_and_output_tail() {
    let home = tempfile::tempdir().unwrap();
    let folder = home.path().join("project");
    std::fs::create_dir_all(&folder).unwrap();
    let agent = Agent::new();
    let engine = Engine::new(home.path().to_owned(), Default::default())
        .unwrap()
        .with_agent_sessions(agent.clone());
    let background = Background::default();
    let commands = BackgroundCommands::new(home.path());
    commands.attach(background.clone());

    let started = commands
        .run_tool(
            &engine,
            &args(
                "i=1; while [ \"$i\" -le 50 ]; do echo \"line-$i\"; i=$((i+1)); done; echo \"to-stderr\" >&2; exit 7",
                "Run the tests",
            ),
            "ses_test",
            "ses_test",
            &full_access_data(&folder),
            false,
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(started.id.starts_with("bg_"), "{}", started.id);
    assert!(started.log.is_file(), "{}", started.log.display());
    assert_eq!(
        background
            .work(false)
            .get("ses_test")
            .map(|work| work.commands.iter().map(|row| row.id.clone()).collect::<Vec<_>>()),
        Some(vec![started.id.clone()]),
        "running work is listed under the tool's id"
    );

    until(
        || {
            !agent.prompts().is_empty()
                && !background.work(false).contains_key("ses_test")
                && settled(home.path(), &started.id, "done")
        },
        "the background command did not end and wake the conversation",
    )
    .await;
    let prompts = agent.prompts();
    assert_eq!(prompts.len(), 1, "{prompts:?}");
    let text = prompts[0]["text"].as_str().unwrap_or_default();
    assert!(text.starts_with("[Wake-up] "), "{text}");
    assert!(text.contains("Note: Run the tests"), "{text}");
    assert!(text.contains("Exit status: 7"), "{text}");
    assert!(text.contains("Duration: "), "{text}");
    assert!(text.contains(&format!("Log: {}", started.log.display())), "{text}");
    assert!(!text.contains("\nline-1\n"), "the tail starts after line 11: {text}");
    assert!(!text.contains("\nline-11\n"), "the tail starts after line 11: {text}");
    assert!(text.contains("\nline-12\n"), "{text}");
    assert!(text.contains("\nline-50\n"), "{text}");
    assert!(text.contains("\nto-stderr\n"), "{text}");

    let log = std::fs::read_to_string(&started.log).unwrap();
    assert!(log.contains("line-1\n") && log.contains("line-50\n") && log.contains("to-stderr\n"));

    let kept = record(home.path(), &started.id);
    assert_eq!(kept["state"], "done");
    assert_eq!(kept["woken"], true);
    assert_eq!(kept["exit"], 7);
    assert!(kept["durationMs"].is_u64(), "{kept}");

    // A later start finds the command done and woken: one wake for it, never another.
    let restarted = BackgroundCommands::new(home.path());
    restarted.recover(&engine).await;
    assert_eq!(agent.prompts().len(), 1);
}

#[tokio::test]
async fn a_stopped_conversation_gets_no_wake() {
    let home = tempfile::tempdir().unwrap();
    let folder = home.path().join("project");
    std::fs::create_dir_all(&folder).unwrap();

    // Stopped before its command ended: the queue is paused, as Stop pauses it.
    let agent = Agent::new();
    let engine = Engine::new(home.path().to_owned(), Default::default())
        .unwrap()
        .with_agent_sessions(agent.clone());
    assert!(engine.pause_for_user("ses_test", false).await.is_ok(), "paused");
    let background = Background::default();
    let commands = BackgroundCommands::new(home.path());
    commands.attach(background.clone());
    let started = commands
        .run_tool(
            &engine,
            &args("echo finished", "Check the build"),
            "ses_test",
            "ses_test",
            &full_access_data(&folder),
            false,
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    until(
        || !background.work(false).contains_key("ses_test") && settled(home.path(), &started.id, "done"),
        "the command did not end",
    )
    .await;
    assert!(agent.prompts().is_empty(), "a stopped conversation was woken");
    let kept = record(home.path(), &started.id);
    assert_eq!(kept["state"], "done");
    assert_eq!(kept["woken"], true);

    // Stopped while its command runs: the command ends, marked stopped, with no wake.
    let agent = Agent::new();
    let engine = Engine::new(home.path().to_owned(), Default::default())
        .unwrap()
        .with_agent_sessions(agent.clone());
    let background = Background::default();
    let commands = BackgroundCommands::new(home.path());
    commands.attach(background.clone());
    let started = commands
        .run_tool(
            &engine,
            &args("sleep 30", "Long build"),
            "ses_test",
            "ses_test",
            &full_access_data(&folder),
            false,
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    commands.stop_session("ses_test");
    until(
        || !background.work(false).contains_key("ses_test") && settled(home.path(), &started.id, "stopped"),
        "the stopped command did not end",
    )
    .await;
    assert!(agent.prompts().is_empty(), "a stopped command's conversation was woken");
    let kept = record(home.path(), &started.id);
    assert_eq!(kept["state"], "stopped");
    assert_eq!(kept["woken"], true);
}

#[tokio::test]
async fn an_interrupted_command_after_a_restart_wakes_once_and_is_not_listed_as_running() {
    let home = tempfile::tempdir().unwrap();
    let folder = home.path().join("project");
    std::fs::create_dir_all(&folder).unwrap();
    let dir = home.path().join("run/background-commands");
    std::fs::create_dir_all(&dir).unwrap();
    let log = dir.join("bg_interrupted.log");
    std::fs::write(&log, "old output\n").unwrap();
    let started = kuvo_agents::background::now().saturating_sub(5_000);
    let kept = json!({
        "id": "bg_interrupted",
        "session": "ses_restarted",
        "command": "cargo build",
        "note": "Build the app",
        "folder": folder,
        "log": log,
        "started": started,
        "state": "running",
        "woken": false
    });
    std::fs::write(
        dir.join("bg_interrupted.json"),
        serde_json::to_vec(&kept).unwrap(),
    )
    .unwrap();

    let agent = Agent::new();
    let engine = Engine::new(home.path().to_owned(), Default::default())
        .unwrap()
        .with_agent_sessions(agent.clone());
    let background = Background::default();
    let commands = BackgroundCommands::new(home.path());
    commands.attach(background.clone());
    commands.recover(&engine).await;

    assert!(
        !background.work(false).contains_key("ses_restarted"),
        "an interrupted command stayed listed as running"
    );
    let prompts = agent.prompts();
    assert_eq!(prompts.len(), 1, "{prompts:?}");
    let text = prompts[0]["text"].as_str().unwrap_or_default();
    assert!(text.starts_with("[Wake-up] "), "{text}");
    assert!(text.contains("interrupted by a restart"), "{text}");
    assert!(text.contains("Note: Build the app"), "{text}");
    assert!(text.contains("Command: cargo build"), "{text}");
    assert!(text.contains(&format!("Log: {}", log.display())), "{text}");

    let after = record(home.path(), "bg_interrupted");
    assert_eq!(after["state"], "interrupted");
    assert_eq!(after["woken"], true);
    assert!(after.get("exit").is_none());

    // Starting again finds it settled: no second wake.
    let restarted = BackgroundCommands::new(home.path());
    restarted.recover(&engine).await;
    assert_eq!(agent.prompts().len(), 1);
}

#[tokio::test]
async fn run_in_background_asks_as_the_conversations_shell_commands_do() {
    let home = tempfile::tempdir().unwrap();
    let folder = home.path().join("project");
    std::fs::create_dir_all(&folder).unwrap();
    let agent = Agent::new();
    let engine = Engine::new(home.path().to_owned(), Default::default())
        .unwrap()
        .with_agent_sessions(agent.clone());
    let commands = BackgroundCommands::new(home.path());
    commands.attach(Background::default());

    let asking = json!({
        "id": "ses_test",
        "location": { "directory": folder },
        "permissions": [{ "action": "shell", "resource": "*", "effect": "ask" }],
        "metadata": { "kuvo": { "applied": "askFirst" } }
    });
    let started = commands
        .run_tool(
            &engine,
            &args("echo ok", "Ask first"),
            "ses_test",
            "ses_test",
            &asking,
            false,
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        agent.approvals(),
        vec![json!({ "session": "ses_test", "caller": "ses_test", "command": "echo ok" })]
    );

    // A denied Settings rule refuses the command before anything is asked or run.
    let kept = agent.approvals().len();
    std::fs::create_dir_all(home.path().join("box")).unwrap();
    std::fs::write(
        home.path().join("box/kuvo-settings-v1.json"),
        json!({"policies":[{"action":"tool.use","resource":"shell:rm -rf *","effect":"deny"}]})
            .to_string(),
    )
    .unwrap();
    let refused = commands
        .run_tool(
            &engine,
            &args("rm -rf /tmp/example", "Denied"),
            "ses_test",
            "ses_test",
            &asking,
            false,
            &CancellationToken::new(),
        )
        .await
        .unwrap_err();
    assert!(refused.contains("Permissions"), "{refused}");
    assert_eq!(agent.approvals().len(), kept, "a blocked command must not ask");
    // Let the approved command finish before the test ends.
    until(
        || agent.prompts().len() == 1 && settled(home.path(), &started.id, "done"),
        "the approved command did not wake",
    )
    .await;
}
