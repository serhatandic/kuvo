//! The run_in_background tool, through its real command runner, log files, persisted records and
//! Kuvo's wake delivery to a stand-in coding agent's conversation.

use std::{
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use http::{HeaderMap, Method};
use kuvo_agents::background::Background;
use kuvo_engine::{
    AgentCall, AgentLinePrompt, AgentSessionRead, AgentSessionSource, Engine,
};
use kuvo_server::{
    Caller, DispatchRequest, Dispatcher, LineTiming, LocalOrigin, Registry, Transport,
};
use kuvo_work::work::background_commands::BackgroundCommands;
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

#[derive(Default)]
struct Agent {
    line: Mutex<Vec<Value>>,
    prompts: Mutex<Vec<Value>>,
    approvals: Mutex<Vec<Value>>,
    allow: AtomicBool,
    /// While set, the conversation isn't here (moved away a moment, say): each read of it counts.
    away: AtomicBool,
    misses: AtomicUsize,
    turn: AtomicUsize,
}

impl Agent {
    fn new() -> Arc<Self> {
        let agent = Self::default();
        agent.allow.store(true, Ordering::SeqCst);
        Arc::new(agent)
    }

    fn denying() -> Arc<Self> {
        let agent = Self::default();
        agent.allow.store(false, Ordering::SeqCst);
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
    fn current_turn<'a>(&'a self, _id: &'a str) -> AgentCall<'a, Option<String>> {
        Box::pin(async move {
            let turn = self.turn.load(Ordering::SeqCst);
            Ok((turn > 0).then(|| format!("msg_{turn}")))
        })
    }

    fn inventory(&self) -> AgentSessionRead<'_> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn session<'a>(&'a self, id: &'a str) -> AgentCall<'a, Option<Map<String, Value>>> {
        Box::pin(async move {
            if self.away.load(Ordering::SeqCst) {
                self.misses.fetch_add(1, Ordering::SeqCst);
                return Ok(None);
            }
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
        folder: Option<&'a str>,
        outside: Option<&'a str>,
        _call: Option<&'a str>,
        _ask: Option<&'a str>,
        _cancel: CancellationToken,
    ) -> AgentCall<'a, bool> {
        Box::pin(async move {
            self.approvals.lock().unwrap().push(json!({
                "session": session,
                "caller": caller,
                "command": command,
                "folder": folder,
                "outside": outside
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
async fn background_commands_allow_more_time_only_for_the_turn_that_started_them() {
    let home = tempfile::tempdir().unwrap();
    let agent = Agent::new();
    let engine = Engine::new(home.path().to_owned(), Default::default())
        .unwrap()
        .with_agent_sessions(agent.clone());
    let commands = BackgroundCommands::new(home.path());
    commands.attach(Background::default());
    let data = full_access_data(home.path());
    let cancel = CancellationToken::new();
    let run = async |command: &str| {
        commands.run_tool(&engine, &args(command, "Check"), "ses_test", "ses_test", &data, false, &cancel)
            .await.unwrap()
    };
    // The preview never exits on its own during the checks.
    agent.turn.store(1, Ordering::SeqCst);
    let server = run("sleep 300").await;
    let mut ends = Vec::new();
    for (turn, shell) in [(1, "echo built"), (1, "exit 2"), (2, "echo another")] {
        agent.turn.store(turn, Ordering::SeqCst);
        let check = run(shell).await;
        until(|| settled(home.path(), &check.id, "done"), "the command never reached the queue").await;
        let kept = record(home.path(), &check.id);
        ends.push(kept["started"].as_u64().unwrap() + kept["durationMs"].as_u64().unwrap());
    }
    commands.stop_session("ses_test");
    until(|| settled(home.path(), &server.id, "stopped"), "preview still running").await;
    let prompts = agent.prompts();
    assert_eq!(prompts.len(), 3);
    let due = |i: usize| prompts[i]["metadata"]["kuvo"]["routineAt"].as_u64().unwrap();
    assert_eq!(due(0), ends[0] + 180_000);
    assert!(due(1) <= ends[1], "a failure should go at once");
    assert!(due(2) <= kuvo_agents::background::now() + 45_000, "an unrelated preview kept a result waiting");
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
            .map(|work| work.commands.iter().map(|row| (row.id.clone(), row.title.clone())).collect::<Vec<_>>()),
        Some(vec![(started.id.clone(), Some("Run the tests".to_owned()))]),
        "running work is listed under the tool's id, called by its note"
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
    let wake = &prompts[0]["metadata"]["kuvo"];
    assert!(wake["routineAt"].as_u64().unwrap() <= kuvo_agents::background::now());
    assert_eq!(wake["wake"]["occurrence"], format!("background-command:{}", started.id));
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
async fn a_stopped_commands_pending_wake_survives_a_restart_once() {
    let home = tempfile::tempdir().unwrap();
    let agent = Agent::new();
    let engine = Engine::new(home.path().to_owned(), Default::default())
        .unwrap()
        .with_agent_sessions(agent.clone());
    let background = Background::default();
    let commands = BackgroundCommands::new(home.path());
    commands.attach(background.clone());
    let started = commands.run_tool(
        &engine, &args("sleep 30", "Build"), "ses_test", "ses_test",
        &full_access_data(home.path()), false, &CancellationToken::new(),
    ).await.unwrap();
    // Stop just this command through the background work list while delivery is unavailable.
    agent.away.store(true, Ordering::SeqCst);
    assert!(background.stop(&started.id).await);
    until(|| agent.misses.load(Ordering::SeqCst) > 0, "no wake attempted").await;
    let kept = record(home.path(), &started.id);
    assert_eq!(kept["state"], "stopped");
    assert_eq!(kept["woken"], false);
    assert!(agent.prompts().is_empty());

    agent.away.store(false, Ordering::SeqCst);
    let restarted = BackgroundCommands::new(home.path());
    restarted.expect_wakes();
    assert!(restarted.wake_comes(&engine, "ses_test").await);
    restarted.recover(&engine).await;
    BackgroundCommands::new(home.path()).recover(&engine).await;
    assert!(settled(home.path(), &started.id, "stopped"));
    let prompts = agent.prompts();
    assert_eq!(prompts.len(), 1, "{prompts:?}");
    assert_eq!(prompts[0]["metadata"]["kuvo"]["wake"]["occurrence"], format!("background-command:{}", started.id));
    assert!(prompts[0]["text"].as_str().unwrap().contains("stopped"), "{prompts:?}");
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
    #[cfg(unix)]
    let mut leftover = {
        let mut spec = kuvo_os::process::Spawn::new("/bin/sleep", Default::default());
        spec.args.push("30".into());
        spec.spawn().unwrap()
    };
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
    #[cfg(unix)]
    let kept = {
        let mut kept = kept;
        kept["pid"] = json!(leftover.identity().pid);
        kept["startIdentity"] = json!(leftover.identity().start_identity);
        kept
    };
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
    #[cfg(unix)]
    {
        assert!(leftover.has_exited().unwrap());
        leftover.wait().unwrap();
    }

    assert!(
        !background.work(false).contains_key("ses_restarted"),
        "an interrupted command stayed listed as running"
    );
    let prompts = agent.prompts();
    assert_eq!(prompts.len(), 1, "{prompts:?}");
    let wake = &prompts[0]["metadata"]["kuvo"];
    assert!(wake["routineAt"].as_u64().unwrap() <= kuvo_agents::background::now());
    assert_eq!(wake["wake"]["occurrence"], "background-command:bg_interrupted");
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
        vec![json!({
            "session": "ses_test",
            "caller": "ses_test",
            "command": "echo ok",
            "folder": null,
            "outside": null
        })]
    );

    // A denied Settings rule refuses the command before anything is asked or run.
    let kept = agent.approvals().len();
    std::fs::create_dir_all(home.path().join("box")).unwrap();
    kuvo_store::settings::save(home.path(), json!({"policies":[{"action":"tool.use","resource":"shell:rm -rf *","effect":"deny"}]}).as_object().unwrap()).unwrap();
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


#[tokio::test]
async fn a_blocked_command_is_refused_even_with_folder_set_to_another_directory() {
    let home = tempfile::tempdir().unwrap();
    let project = home.path().join("project");
    let other = home.path().join("other");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(
        project.join("opencode.json"),
        json!({"policies":[{"action":"tool.use","resource":"shell:echo forbidden*","effect":"deny"}]})
            .to_string(),
    )
    .unwrap();
    let agent = Agent::new();
    let engine = Engine::new(home.path().to_owned(), Default::default())
        .unwrap()
        .with_agent_sessions(agent.clone());
    let commands = BackgroundCommands::new(home.path());
    commands.attach(Background::default());
    let mut with_folder = args("echo forbidden", "Blocked elsewhere");
    with_folder.insert("folder".into(), json!(other));
    let refused = commands
        .run_tool(
            &engine,
            &with_folder,
            "ses_test",
            "ses_test",
            &full_access_data(&project),
            false,
            &CancellationToken::new(),
        )
        .await
        .unwrap_err();
    assert!(refused.contains("Permissions"), "{refused}");
    assert!(agent.approvals().is_empty(), "a blocked command must not ask");
}

#[tokio::test]
async fn a_folder_outside_the_conversations_goes_by_external_directory_rules() {
    let home = tempfile::tempdir().unwrap();
    let project = home.path().join("project");
    let other = home.path().join("other");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::create_dir_all(&other).unwrap();
    let agent = Agent::new();
    let engine = Engine::new(home.path().to_owned(), Default::default())
        .unwrap()
        .with_agent_sessions(agent.clone());
    let commands = BackgroundCommands::new(home.path());
    commands.attach(Background::default());
    let asking = json!({
        "id": "ses_test",
        "location": { "directory": project },
        "permissions": [
            { "action": "shell", "resource": "*", "effect": "allow" },
            { "action": "external_directory", "resource": "*", "effect": "ask" }
        ],
        "metadata": { "kuvo": { "applied": "fullAccess" } }
    });
    let mut with_folder = args("echo ok", "Outside folder");
    with_folder.insert("folder".into(), json!(other));
    let started = commands
        .run_tool(
            &engine,
            &with_folder,
            "ses_test",
            "ses_test",
            &asking,
            false,
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    let expected = kuvo_agents::permissions::external_directory_pattern(&other);
    assert_eq!(
        agent.approvals(),
        vec![json!({
            "session": "ses_test",
            "caller": "ses_test",
            "command": "echo ok",
            "folder": other.to_string_lossy(),
            "outside": expected
        })]
    );

    // An external_directory Block refuses before anything is asked or run.
    let kept = agent.approvals().len();
    std::fs::create_dir_all(home.path().join("box")).unwrap();
    kuvo_store::settings::save(home.path(), json!({"policies":[{
            "action":"tool.use",
            "resource": format!("external_directory:{}", expected),
            "effect":"deny"
        }]}).as_object().unwrap()).unwrap();
    let mut with_folder = args("echo second", "Denied outside");
    with_folder.insert("folder".into(), json!(other));
    let refused = commands
        .run_tool(
            &engine,
            &with_folder,
            "ses_test",
            "ses_test",
            &asking,
            false,
            &CancellationToken::new(),
        )
        .await
        .unwrap_err();
    assert!(refused.contains("Permissions"), "{refused}");
    assert_eq!(agent.approvals().len(), kept, "a blocked folder must not ask");
    until(
        || agent.prompts().len() == 1 && settled(home.path(), &started.id, "done"),
        "the outside command did not wake",
    )
    .await;
}

#[tokio::test]
async fn a_shell_denied_subagent_role_is_refused_in_full_access() {
    let home = tempfile::tempdir().unwrap();
    let project = home.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    let agent = Agent::denying();
    let engine = Engine::new(home.path().to_owned(), Default::default())
        .unwrap()
        .with_agent_sessions(agent.clone());
    let commands = BackgroundCommands::new(home.path());
    commands.attach(Background::default());
    let refused = commands
        .run_tool(
            &engine,
            &args("echo ok", "Denied role"),
            "ses_test",
            "ses_child",
            &full_access_data(&project),
            false,
            &CancellationToken::new(),
        )
        .await
        .unwrap_err();
    assert!(refused.contains("didn’t let"), "{refused}");
    assert_eq!(
        agent.approvals(),
        vec![json!({
            "session": "ses_test",
            "caller": "ses_child",
            "command": "echo ok",
            "folder": null,
            "outside": null
        })],
        "full access still asks the conversation's source, which refuses by the role's rules"
    );
}

#[tokio::test]
async fn a_wake_during_a_limit_pause_is_delivered_after_the_conversation_resumes() {
    let home = tempfile::tempdir().unwrap();
    let project = home.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    kuvo_store::test_queue::save(home.path(), "ses_test", json!({ "paused": true, "limitStop": { "message": "Usage limit reached." } }));
    let agent = Agent::new();
    let engine = Engine::new(home.path().to_owned(), Default::default())
        .unwrap()
        .with_agent_sessions(agent.clone());
    let mut routes = Registry::new();
    engine.register(&mut routes);
    let dispatcher: Dispatcher = routes.build(LineTiming::default());
    let background = Background::default();
    let commands = BackgroundCommands::new(home.path());
    commands.attach(background.clone());
    let started = commands
        .run_tool(
            &engine,
            &args("echo ok", "Limit paused"),
            "ses_test",
            "ses_test",
            &full_access_data(&project),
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
    assert!(agent.prompts().is_empty(), "a wake at a limit pause was sent anyway");
    let queue = kuvo_store::test_queue::saved(home.path(), "ses_test");
    let waiting = queue["waiting"].as_array().cloned().unwrap_or_default();
    assert_eq!(waiting.len(), 1, "{queue}");
    let payload = &waiting[0]["message"];
    assert!(payload["text"].as_str().unwrap_or_default().contains("Note: Limit paused"), "{payload}");
    assert!(payload["text"].as_str().unwrap_or_default().contains("Background command ended"), "{payload}");

    let answer = dispatcher
        .dispatch(
            DispatchRequest {
                method: Method::POST,
                path: "kuvo/sessions/ses_test/queue/resume".into(),
                headers: HeaderMap::new(),
                body: json!({}).to_string().into(),
                caller: Caller::Local(Transport::Http {
                    origin: LocalOrigin::App,
                    internal: false,
                }),
            },
            CancellationToken::new(),
        )
        .await;
    let status = answer.status;
    let body = answer.checked_body("POST", "kuvo/sessions/ses_test/queue/resume").await;
    assert_eq!(status, http::StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    until(|| agent.prompts().len() == 1, "the held wake was not delivered after resume").await;
    let prompts = agent.prompts();
    let text = prompts[0]["text"].as_str().unwrap_or_default();
    assert!(text.contains("Note: Limit paused"), "{text}");
    assert!(text.contains("Background command ended"), "{text}");
}

/// A wake that can't be delivered when the command ends (its conversation away a moment) is tried
/// again while the box runs, not only on its next start.
#[tokio::test]
async fn a_wake_that_could_not_be_delivered_is_tried_again() {
    let home = tempfile::tempdir().unwrap();
    let folder = home.path().join("project");
    std::fs::create_dir_all(&folder).unwrap();
    let agent = Agent::new();
    let engine = Engine::new(home.path().to_owned(), Default::default())
        .unwrap()
        .with_agent_sessions(agent.clone());
    let commands = BackgroundCommands::new(home.path());
    commands.attach(Background::default());
    agent.away.store(true, Ordering::SeqCst);
    let started = commands
        .run_tool(
            &engine,
            &args("exit 0", "Build it"),
            "ses_test",
            "ses_test",
            &full_access_data(&folder),
            false,
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    until(
        || agent.misses.load(Ordering::SeqCst) > 0 && record(home.path(), &started.id)["state"] == "done",
        "the command never ended and tried to wake its conversation",
    )
    .await;
    assert!(agent.prompts().is_empty());
    agent.away.store(false, Ordering::SeqCst);
    until(
        || agent.prompts().len() == 1 && settled(home.path(), &started.id, "done"),
        "the wake was never tried again",
    )
    .await;
}

/// A command that ended and was told about more than a week ago goes at the next start, with its
/// log; a recent one stays, and an old one its conversation was never told about is told first.
#[tokio::test]
async fn records_told_about_over_a_week_ago_go_with_their_logs() {
    let home = tempfile::tempdir().unwrap();
    let folder = home.path().join("project");
    std::fs::create_dir_all(&folder).unwrap();
    let dir = home.path().join("run/background-commands");
    std::fs::create_dir_all(&dir).unwrap();
    let day = 24 * 60 * 60 * 1000;
    let now = kuvo_agents::background::now();
    for (id, started, woken) in [("bg_old", now - 10 * day, true), ("bg_recent", now - day, true), ("bg_untold", now - 10 * day, false)] {
        std::fs::write(dir.join(format!("{id}.log")), "output\n").unwrap();
        let kept = json!({
            "id": id, "session": "ses_test", "command": "make", "note": "Build", "folder": folder,
            "log": dir.join(format!("{id}.log")), "started": started, "durationMs": 1000,
            "state": "done", "exit": 0, "woken": woken
        });
        std::fs::write(dir.join(format!("{id}.json")), serde_json::to_vec(&kept).unwrap()).unwrap();
    }
    let agent = Agent::new();
    let engine = Engine::new(home.path().to_owned(), Default::default())
        .unwrap()
        .with_agent_sessions(agent.clone());
    BackgroundCommands::new(home.path()).recover(&engine).await;
    assert!(!dir.join("bg_old.json").exists() && !dir.join("bg_old.log").exists(), "a week-old record stayed");
    assert!(dir.join("bg_recent.json").exists() && dir.join("bg_recent.log").exists());
    assert_eq!(agent.prompts().len(), 1, "the untold one is told");
    assert_eq!(record(home.path(), "bg_untold")["woken"], true);
    assert!(dir.join("bg_untold.log").exists());
}


#[cfg(unix)]
#[tokio::test]
async fn a_wrapped_listener_releases_the_starter_and_marks_its_exit() {
    let home = tempfile::tempdir().unwrap();
    let agent = Agent::new();
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap()
        .with_agent_sessions(agent.clone());
    let background = Background::default();
    let commands = BackgroundCommands::new(home.path());
    commands.attach(background.clone());
    let mut changes = background.changes();
    let _unrelated = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let command = r#"cd . && python3 -c 'import errno, socket
with socket.socket() as s:
    for port in range(20000, 20100):
        try:
            s.bind(("127.0.0.1", port))
            break
        except OSError as e:
            if e.errno != errno.EADDRINUSE:
                raise
    else:
        raise RuntimeError("no free preview port")
    s.listen(1)
    print(s.getsockname()[1], flush=True)
    s.settimeout(30)
    s.accept()'
exit $?"#;
    let job = commands.run_tool(&engine, &args(command, "Preview"), "ses_test", "ses_test",
        &full_access_data(home.path()), false, &CancellationToken::new()).await.unwrap();
    until(|| std::fs::read_to_string(&job.log).unwrap().trim().parse::<u16>().is_ok(), "preview never opened").await;
    let port: u16 = std::fs::read_to_string(&job.log).unwrap().trim().parse().unwrap();
    let observed = tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            changes.changed().await.unwrap();
            let work = serde_json::to_value(background.left_running("ses_test")).unwrap();
            if work["commands"][0]["ports"] == json!([port]) {
                assert!(!background.command_waits(kuvo_agents::background::now()).contains_key("ses_test"));
                break;
            }
        }
    }).await;
    let _ = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    until(|| settled(home.path(), &job.id, "done"), "preview never ended").await;
    observed.expect("the job's own listener never reached the work record");
    assert_eq!(agent.prompts()[0]["metadata"]["kuvo"]["serviceResult"], true);
}
