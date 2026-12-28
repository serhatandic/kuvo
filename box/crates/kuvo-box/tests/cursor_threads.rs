//! Cursor holder adoption, `let_go`, idle worker reuse, and handed-over sink retention.

#[cfg(unix)]
#[path = "../../../test/program.rs"]
mod test_program;

use std::{
    env, fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use kuvo_agents::{
    accounts::AgentKind,
    cursor::{CursorFactory, SDK_VERSION},
    hold::{Output, Replay},
    roster::Factory,
    runtime::{AdapterCall, Runtime},
    session::{
        Answer, Decision, EventEnvelope, ModelRef, Outcome, PermissionAsk, PermissionMode,
        PermissionReply, Preflight, Prompt, QuestionAsk, SessionContext, TurnEvent, TurnInput,
        TurnKind, TurnSink, VendorState,
    },
};
use kuvo_store::home::Home;
use tokio::sync::Notify;

const SESSION: &str = "ses_cursor_holder";

struct FakeSink {
    events: Mutex<Vec<TurnEvent>>,
    state: Mutex<VendorState>,
    notify: Notify,
}

impl FakeSink {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            events: Mutex::new(Vec::new()),
            state: Mutex::new(VendorState::new()),
            notify: Notify::new(),
        })
    }

    async fn wait_for<F>(&self, check: F)
    where
        F: Fn(&[TurnEvent]) -> bool,
    {
        loop {
            let notified = self.notify.notified();
            {
                let events = self.events.lock().unwrap();
                if check(&events) {
                    return;
                }
            }
            notified.await;
        }
    }
}

impl TurnSink for FakeSink {
    fn event(&self, event: EventEnvelope) -> AdapterCall<'_, ()> {
        self.events.lock().unwrap().push(event.event);
        self.notify.notify_waiters();
        Box::pin(async { Ok(()) })
    }

    fn save_state(&self, state: VendorState) -> AdapterCall<'_, ()> {
        *self.state.lock().unwrap() = state;
        Box::pin(async { Ok(()) })
    }
}
impl kuvo_agents::session::AskSink for FakeSink {
    fn preflight(&self, _: PermissionAsk, _: bool) -> AdapterCall<'_, Preflight> {
        Box::pin(async { Ok(Preflight::NoOverride) })
    }

    fn permission(&self, _: PermissionAsk) -> AdapterCall<'_, PermissionReply> {
        Box::pin(async { Ok(Decision::Once.into()) })
    }

    fn question(&self, _: QuestionAsk) -> AdapterCall<'_, Answer> {
        Box::pin(async { Ok(Answer::Dismissed { reason: None }) })
    }

    fn cancel_ask<'a>(&'a self, _: &'a str) -> AdapterCall<'a, ()> {
        Box::pin(async { Ok(()) })
    }
}

/// Write a tiny cross-platform Bun-compatible launcher that forwards to `bun` (or `node` stripping
/// Bun flags) so this holder integration test works on every OS without network downloads.
fn write_fake_bun(dir: &Path) -> PathBuf {
    let runner = find_bun().or_else(find_node).expect("bun or node required");
    let is_bun = runner
        .file_stem()
        .and_then(|s| s.to_str())
        .is_some_and(|s| s.eq_ignore_ascii_case("bun"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let script = dir.join("fake-bun");
        let body = if is_bun {
            format!("#!/bin/sh\nexec '{}' \"$@\"\n", runner.display())
        } else {
            // Strip --config=... and --no-env-file for node.
            format!(
                "#!/bin/sh\nwhile [ $# -gt 0 ]; do case \"$1\" in --config=*|--no-env-file) shift ;; *) break ;; esac; done\nexec '{}' \"$@\"\n",
                runner.display()
            )
        };
        test_program::write(&script, body).unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        script
    }
    #[cfg(windows)]
    {
        let script = dir.join("fake-bun.cmd");
        let body = if is_bun {
            format!("@\"{}\" %*\r\n", runner.display())
        } else {
            format!(
                "@echo off\r\n:loop\r\nif \"%~1\"==\"\" goto run\r\necho %~1 | findstr /B /C:\"--config=\" /C:\"--no-env-file\" >nul && (shift & goto loop)\r\n:run\r\n\"{}\" %1 %2 %3 %4 %5\r\n",
                runner.display()
            )
        };
        fs::write(&script, body).unwrap();
        script
    }
}

fn find_bun() -> Option<PathBuf> {
    if let Some(path) = env::var_os("KUVO_CURSOR_BUN").map(PathBuf::from)
        && path.is_file()
    {
        return Some(path);
    }
    if let Some(home) = env::var_os("HOME").or_else(|| env::var_os("USERPROFILE")) {
        let p = PathBuf::from(home).join(".bun/bin").join(if cfg!(windows) {
            "bun.exe"
        } else {
            "bun"
        });
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

fn find_node() -> Option<PathBuf> {
    let env: kuvo_os::platform::Environment = env::vars_os().collect();
    kuvo_os::platform::which(std::ffi::OsStr::new("node"), &env, &[])
        .map(|exe| exe.path().to_owned())
}

fn write_standin_sdk(home: &Path, gate_dir: &Path) {
    let sdk = home.join(format!(
        "agents/runtime/cursor-{SDK_VERSION}/node_modules/@cursor/sdk"
    ));
    fs::create_dir_all(&sdk).unwrap();
    fs::write(home.join(format!("agents/runtime/cursor-{SDK_VERSION}/bun.lock")), kuvo_agents::cursor::SDK_LOCK).unwrap();
    fs::write(
        sdk.join("package.json"),
        serde_json::to_string(&serde_json::json!({"name":"@cursor/sdk","version":SDK_VERSION,"type":"module","main":"index.js"})).unwrap(),
    )
    .unwrap();
    let gate = serde_json::to_string(&gate_dir.to_string_lossy().into_owned()).unwrap();
    let body = format!(
        r#"import {{ appendFileSync, existsSync, mkdirSync, readFileSync }} from "node:fs"
import {{ homedir }} from "node:os"
import {{ dirname, join }} from "node:path"
const gate = {gate}
appendFileSync(join(gate, "pids"), process.pid + "\n")
// It keeps its agents and what's said to them where the real one does.
const keep = (file, line) => {{ mkdirSync(dirname(file), {{ recursive: true }}); appendFileSync(file, line + "\n") }}
const project = (cwd) => cwd.split(/[^A-Za-z0-9]+/).filter(Boolean).join("-")
export class JsonlLocalAgentStore {{
  constructor(root) {{ this.root = root }}
  add(agentId) {{ keep(join(this.root, "agents.ndjson"), JSON.stringify({{ agentId }})) }}
  has(agentId) {{
    const file = join(this.root, "agents.ndjson")
    return existsSync(file) && readFileSync(file, "utf8").split("\n").some((line) => line && JSON.parse(line).agentId === agentId)
  }}
  said(agentId, message) {{ keep(join(this.root, "run_events.ndjson"), JSON.stringify({{ agentId, message }})) }}
}}
// The real worker validates the picked model through this SDK catalog before every prompt.
export const Cursor = {{
  me: async () => ({{ userEmail: "fixture@example.invalid" }}),
  models: {{ list: async () => [{{ id: "composer-2", displayName: "Composer 2", parameters: [] }}, planned] }},
}}
// A plan runs this model only with one of its full sets of settings.
const setting = (id, value) => ({{ id, value }})
const planned = {{
  id: "grok-4.7", displayName: "Grok 4.7", aliases: ["grok-latest"],
  parameters: [
    {{ id: "context", values: [{{ value: "256k" }}] }},
    {{ id: "reasoning_effort", values: [{{ value: "low" }}, {{ value: "medium" }}] }},
    {{ id: "fast", values: [{{ value: "false" }}] }},
  ],
  variants: ["low", "medium"].map((effort) => ({{
    params: [setting("context", "256k"), setting("reasoning_effort", effort), setting("fast", "false")],
    displayName: effort, ...(effort === "medium" && {{ isDefault: true }}),
  }})),
}}
const allowed = (model) => model.id !== planned.id || planned.variants.some((v) => JSON.stringify(v.params) === JSON.stringify(model.params))
let runs = 0
const wait = (file) => new Promise((resolve) => {{
  const check = () => (existsSync(join(gate, file)) ? resolve() : setTimeout(check, 20))
  check()
}})
const agent = (agentId, options) => ({{
  agentId,
  close() {{}},
  async send(message, {{ onDelta, model }}) {{
    const {{ store, cwd }} = options.local
    store.said(agentId, message)
    const data = join(process.env.CURSOR_DATA_DIR || join(homedir(), ".cursor"), "projects", project(cwd))
    keep(join(data, "agent-transcripts", agentId, agentId + ".jsonl"), JSON.stringify({{ message }}))
    // One that doesn't stop when it's told to, and writes until it's ended by force.
    if (typeof message === "string" && message.includes("write on")) {{
      process.on("SIGTERM", () => {{}})
      process.exit = () => {{}}
      setInterval(() => store.said(agentId, "still writing"), 20)
    }}
    if (message === "one-off") {{
      appendFileSync(join(gate, "one-off.jsonl"), JSON.stringify(model) + "\n")
      const refused = !allowed(model) || existsSync(join(gate, "refuse"))
      return {{ wait: async () => refused
        ? {{ status: "error", error: {{ code: "RATE_LIMITED_CHANGEABLE", message: "Model unavailable on Plus Plus includes other models with fixed settings." }} }}
        : {{ status: "finished", result: "ok" }} }}
    }}
    const n = ++runs
    appendFileSync(join(gate, "sent.jsonl"), JSON.stringify({{ pid: process.pid, agentId, n, message }}) + "\n")
    await onDelta({{ update: {{ type: "text-delta", text: "started " + n + " " }} }})
    let cancelled = false
    const done = wait("go-" + n).then(async () => {{
      if (cancelled) return {{ status: "cancelled" }}
      await onDelta({{ update: {{ type: "text-delta", text: "done " + n }} }})
      return {{ status: "finished" }}
    }})
    return {{ wait: () => done, cancel: async () => {{ cancelled = true }} }}
  }},
}})
let next = 1
export const Agent = {{
  create: async (options) => {{
    const id = "agent-" + process.pid + "-" + next++
    options.local.store.add(id)
    return agent(id, options)
  }},
  resume: async (id, options) => {{
    if (!options.local.store.has(id)) throw new Error("Agent " + id + " not found")
    appendFileSync(join(gate, "resumes"), id + "\n")
    return agent(id, options)
  }},
}}
export const createAgentPlatform = async ({{ workspaceRef, stateRoot }}) => {{
  keep(join(stateRoot ?? join(homedir(), ".cursor/projects", project(workspaceRef), "sdk-agent-store"), "index.db"), "")
  return {{ prewarmLocalWorkspace: async () => undefined }}
}}
"#
    );
    fs::write(sdk.join("index.js"), body).unwrap();
}

#[test]
fn cursor_holder_survives_handover_and_let_go_stops_stale_recovery() {
    isolated(false, "run_cursor_holder_scenario");
}

#[test]
fn cursor_update_finishes_the_old_held_turn_before_resuming_with_the_new_sdk() {
    isolated(true, "run_cursor_holder_scenario");
}

#[test]
fn a_one_off_answer_runs_every_model_the_plan_allows_even_from_an_older_list() {
    isolated(false, "run_cursor_one_off_answers");
}

#[test]
fn each_conversation_keeps_a_folder_of_its_own_that_goes_with_it() {
    isolated(false, "run_cursor_own_folders");
}

#[test]
fn a_worker_that_doesnt_stop_never_brings_back_what_was_removed() {
    isolated(false, "run_cursor_removed_mid_turn");
}

fn isolated(previous_sdk: bool, scenario: &str) {
    #[cfg(unix)]
    let root = tempfile::Builder::new()
        .prefix("kcur-")
        .tempdir_in("/tmp")
        .unwrap();
    #[cfg(windows)]
    let root = tempfile::Builder::new().prefix("kcur-").tempdir().unwrap();
    let home = root.path().join("home");
    let gate = root.path().join("gate");
    let bin = root.path().join("bin");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&gate).unwrap();
    fs::create_dir_all(&bin).unwrap();
    #[cfg(windows)]
    kuvo_store::files::write_atomic(&home.join("run/socket.key"), "cd".repeat(32).as_bytes())
        .unwrap();
    let fake_bun = write_fake_bun(&bin);
    write_standin_sdk(&home, &gate);
    kuvo_store::files::private_folder(&home.join("agents/cursor")).unwrap();
    fs::write(
        home.join("agents/cursor/auth.json"),
        r#"{"version":1,"apiKey":"cursor_test_key"}"#,
    )
    .unwrap();

    let binary = env::var_os("KUVO_TEST_BIN")
        .or_else(|| env::var_os("KUVO_BOX_BIN"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_kuvo-box")))
        .canonicalize()
        .unwrap();

    let mut cmd = std::process::Command::new(env::current_exe().unwrap());
    cmd.env_clear();
    for name in ["SystemRoot", "WINDIR", "PATH"] {
        if let Some(value) = env::var_os(name) {
            cmd.env(name, value);
        }
    }
    for name in ["HOME", "USERPROFILE", "TMPDIR", "TEMP", "TMP"] {
        cmd.env(name, root.path());
    }
    let output = cmd
        .env("KUVO_CURSOR_TEST_BOX", binary)
        .env("KUVO_CURSOR_TEST_HOME", &home)
        .env("KUVO_CURSOR_TEST_GATE", &gate)
        .env(
            "KUVO_CURSOR_TEST_PREVIOUS_SDK",
            if previous_sdk { "1" } else { "0" },
        )
        .env("KUVO_CURSOR_BUN", &fake_bun)
        .env("KUVO_TEST_PATH_ONLY", "1")
        .args([
            "--exact",
            scenario,
            "--ignored",
            "--nocapture",
        ])
        .output()
        .unwrap();
    if !output.status.success() {
        let home = Home::new(home).unwrap();
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(kuvo_agents::hold::Directory::for_home(&home).stop_all())
            .unwrap();
    }
    assert!(
        output.status.success(),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
#[ignore = "Runs inside isolated env spawned by cursor_holder_survives_handover_and_let_go_stops_stale_recovery"]
fn run_cursor_holder_scenario() {
    let binary = PathBuf::from(env::var_os("KUVO_CURSOR_TEST_BOX").unwrap());
    let home_path = PathBuf::from(env::var_os("KUVO_CURSOR_TEST_HOME").unwrap());
    let gate = PathBuf::from(env::var_os("KUVO_CURSOR_TEST_GATE").unwrap());
    let previous_sdk = env::var("KUVO_CURSOR_TEST_PREVIOUS_SDK").unwrap() == "1";
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        tokio::time::timeout(Duration::from_secs(30), async {
            let home = Home::new(home_path.clone()).unwrap();
            let workdir = home_path.join("work");
            fs::create_dir_all(&workdir).unwrap();

            // 1. Resident A starts a Cursor turn and hands it over mid-turn.
            let runtime_a = Runtime::for_home(&home);
            let factories_a = std::collections::HashMap::from([(
                AgentKind::Cursor,
                Arc::new(CursorFactory::new(home.clone(), binary.clone(), None)) as Arc<dyn Factory>,
            )]);
            let (roster_a, failures_a) = runtime_a.activate(&factories_a).await.unwrap();
            assert!(failures_a.is_empty());
            let agent_a = roster_a
                .find(&kuvo_agents::accounts::Provider::parse("cursor").unwrap())
                .unwrap()
                .agent
                .clone();
            let thread_a = agent_a
                .open_thread(SessionContext {
                    session_id: SESSION.into(),
                    directory: workdir.clone(),
                    state: VendorState::new(),
                    background: Default::default(),
                    person_waits: Default::default(),
                    own_turns: Default::default(),
                    completion_inbox: None,
                })
                .await
                .unwrap();
            let sink_a = FakeSink::new();
            let _active_a = thread_a
                .start(
                    TurnInput {
                        id: "t1".into(),
                        kind: TurnKind::Prompt(Prompt {
                            id: "m1".into(),
                            text: "first".into(),
                            files: vec![],
                            synthetic: false,
                            card_answer: None,
                        }),
                        model: ModelRef {
                            provider: "cursor".into(),
                            id: "composer-2".into(),
                            variant: None,
                        },
                        instructions: String::new(),
                        permissions: PermissionMode::ApproveAll,
                        plan: false,
                        start_cancel: Default::default(),
                        bot: false,
                    },
                    sink_a.clone(),
                )
                .await
                .unwrap();
            sink_a
                .wait_for(|events| {
                    events.iter().any(|e| {
                        matches!(e, TurnEvent::TextDelta { delta, .. } if delta.contains("started 1"))
                    })
                })
                .await;

            // Prepare replacement: resident A keeps sink_a open (no false Finished/Failed!).
            agent_a.prepare_replacement().await.unwrap();

            if previous_sdk {
                // Simulate an older release having started the same wire-compatible worker.
                // Use the real holder note and prepare protocol, rather than editing its record.
                let record = runtime_a.holders().records().await.unwrap().pop().unwrap();
                let note = record.turns().unwrap().into_values().next().unwrap();
                let mut old = runtime_a.holders().adopt(&record, Replay::Complete(note.from)).await.unwrap();
                old.input.note(serde_json::Map::from_iter([("sdk".into(), serde_json::json!("1.5.3"))])).await.unwrap();
                old.input.prepare(note.from).await.unwrap();
                loop {
                    if let Output::Prepared { prepared } = old.output.next().await.unwrap() {
                        assert!(prepared);
                        break;
                    }
                }
                old.input.bye().await.unwrap();
            }

            // 2. Resident B adopts the running holder, replays, and finishes turn 1 on the SAME PID.
            let runtime_b = Runtime::for_home(&home);
            let factories_b = std::collections::HashMap::from([(
                AgentKind::Cursor,
                Arc::new(CursorFactory::new(home.clone(), binary.clone(), None)) as Arc<dyn Factory>,
            )]);
            let (roster_b, failures_b) = runtime_b.activate(&factories_b).await.unwrap();
            assert!(failures_b.is_empty());
            let agent_b = roster_b
                .find(&kuvo_agents::accounts::Provider::parse("cursor").unwrap())
                .unwrap()
                .agent
                .clone();

            // Verify resident A did NOT emit a false failure when fenced.
            tokio::time::sleep(Duration::from_millis(150)).await;
            assert!(
                !sink_a
                    .events
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|e| matches!(e, TurnEvent::Finished(_))),
                "Handed-over turn on resident A must not emit a false Finished event"
            );

            // Find adopted turn note from holder record.
            let records = runtime_b.holders().records().await.unwrap();
            assert_eq!(records.len(), 1);
            let note = records[0].turns().unwrap().into_values().next().unwrap();
            // A recovery can send a fresh native prompt ID under the same logical turn.
            assert_eq!(note.turn.as_deref(), Some("t1"));

            let state = sink_a.state.lock().unwrap().clone();
            let thread_b = agent_b
                .open_thread(SessionContext {
                    session_id: SESSION.into(),
                    directory: workdir.clone(),
                    state,
                    background: Default::default(),
                    person_waits: Default::default(),
                    own_turns: Default::default(),
                    completion_inbox: None,
                })
                .await
                .unwrap();
            let sink_b = FakeSink::new();
            let _active_b = thread_b
                .start(
                    TurnInput {
                        id: "t1".into(),
                        kind: TurnKind::Recover { note },
                        model: ModelRef {
                            provider: "cursor".into(),
                            id: "composer-2".into(),
                            variant: None,
                        },
                        instructions: String::new(),
                        permissions: PermissionMode::ApproveAll,
                        plan: false,
                        start_cancel: Default::default(),
                        bot: false,
                    },
                    sink_b.clone(),
                )
                .await
                .unwrap();

            // Let turn 1 finish.
            fs::write(gate.join("go-1"), "").unwrap();
            sink_b
                .wait_for(|events| {
                    events.iter().any(|e| {
                        matches!(
                            e,
                            TurnEvent::Finished(res) if matches!(res.outcome, Outcome::Succeeded)
                        )
                    })
                })
                .await;

            // 3. Turn 2 resumes the same agent: on a new worker only when the SDK changed.
            let sink_b2 = FakeSink::new();
            let _active_b2 = thread_b
                .start(
                    TurnInput {
                        id: "t2".into(),
                        kind: TurnKind::Prompt(Prompt {
                            id: "m2".into(),
                            text: "second".into(),
                            files: vec![],
                            synthetic: false,
                            card_answer: None,
                        }),
                        model: ModelRef {
                            provider: "cursor".into(),
                            id: "composer-2".into(),
                            variant: None,
                        },
                        instructions: String::new(),
                        permissions: PermissionMode::ApproveAll,
                        plan: false,
                        start_cancel: Default::default(),
                        bot: false,
                    },
                    sink_b2.clone(),
                )
                .await
                .unwrap();
            if !previous_sdk {
                fs::write(gate.join("go-2"), "").unwrap();
            }
            sink_b2
                .wait_for(|events| {
                    events.iter().any(|e| {
                        matches!(
                            e,
                            TurnEvent::Finished(res) if matches!(res.outcome, Outcome::Succeeded)
                        )
                    })
                })
                .await;

            let pids: Vec<String> = fs::read_to_string(gate.join("pids"))
                .unwrap()
                .lines()
                .map(str::to_owned)
                .collect();
            assert_eq!(pids.len(), if previous_sdk { 2 } else { 1 }, "unexpected worker count across handover and turn 2: {pids:?}");
            let sends: Vec<serde_json::Value> = fs::read_to_string(gate.join("sent.jsonl")).unwrap().lines()
                .map(|line| serde_json::from_str(line).unwrap()).collect();
            assert_eq!(sends[0]["agentId"], sends[1]["agentId"]);
            assert_eq!(sends[0]["pid"] == sends[1]["pid"], !previous_sdk);
            if previous_sdk {
                assert_eq!(fs::read_to_string(gate.join("resumes")).unwrap().trim(), sends[0]["agentId"].as_str().unwrap());
            } else {
                assert!(!gate.join("resumes").exists());
            }

            // 4. Test `let_go`: start turn 3, prepare replacement, then resident C calls `let_go`
            //    instead of recovering, and sends turn 4 which starts a fresh worker cleanly.
            let sink_b3 = FakeSink::new();
            let _active_b3 = thread_b
                .start(
                    TurnInput {
                        id: "t3".into(),
                        kind: TurnKind::Prompt(Prompt {
                            id: "m3".into(),
                            text: "third".into(),
                            files: vec![],
                            synthetic: false,
                            card_answer: None,
                        }),
                        model: ModelRef {
                            provider: "cursor".into(),
                            id: "composer-2".into(),
                            variant: None,
                        },
                        instructions: String::new(),
                        permissions: PermissionMode::ApproveAll,
                        plan: false,
                        start_cancel: Default::default(),
                        bot: false,
                    },
                    sink_b3.clone(),
                )
                .await
                .unwrap();
            sink_b3
                .wait_for(|events| {
                    events.iter().any(|e| {
                        matches!(e, TurnEvent::TextDelta { delta, .. } if delta.contains(if previous_sdk { "started 2" } else { "started 3" }))
                    })
                })
                .await;
            agent_b.prepare_replacement().await.unwrap();

            let runtime_c = Runtime::for_home(&home);
            let factories_c = std::collections::HashMap::from([(
                AgentKind::Cursor,
                Arc::new(CursorFactory::new(home.clone(), binary.clone(), None)) as Arc<dyn Factory>,
            )]);
            let (roster_c, _) = runtime_c.activate(&factories_c).await.unwrap();
            let agent_c = roster_c
                .find(&kuvo_agents::accounts::Provider::parse("cursor").unwrap())
                .unwrap()
                .agent
                .clone();
            let records_c = runtime_c.holders().records().await.unwrap();
            let note_c = records_c[0].turns().unwrap().into_values().next().unwrap();
            agent_c.let_go(&note_c).await.unwrap();

            // Next message starts a fresh worker and succeeds (no "recovered turn" error).
            fs::write(gate.join("go-1"), "").unwrap(); // fresh worker starts at run 1
            let state = sink_a.state.lock().unwrap().clone();
            let thread_c = agent_c
                .open_thread(SessionContext {
                    session_id: SESSION.into(),
                    directory: workdir.clone(),
                    state,
                    background: Default::default(),
                    person_waits: Default::default(),
                    own_turns: Default::default(),
                    completion_inbox: None,
                })
                .await
                .unwrap();
            let sink_c = FakeSink::new();
            let _active_c = thread_c
                .start(
                    TurnInput {
                        id: "t4".into(),
                        kind: TurnKind::Prompt(Prompt {
                            id: "m4".into(),
                            text: "fourth".into(),
                            files: vec![],
                            synthetic: false,
                            card_answer: None,
                        }),
                        model: ModelRef {
                            provider: "cursor".into(),
                            id: "composer-2".into(),
                            variant: None,
                        },
                        instructions: String::new(),
                        permissions: PermissionMode::ApproveAll,
                        plan: false,
                        start_cancel: Default::default(),
                        bot: false,
                    },
                    sink_c.clone(),
                )
                .await
                .unwrap();
            sink_c
                .wait_for(|events| {
                    events.iter().any(|e| {
                        matches!(
                            e,
                            TurnEvent::Finished(res) if matches!(res.outcome, Outcome::Succeeded)
                        )
                    })
                })
                .await;

            agent_c.shutdown().await.unwrap();
            let pids_after: Vec<String> = fs::read_to_string(gate.join("pids"))
                .unwrap()
                .lines()
                .map(str::to_owned)
                .collect();
            assert_eq!(pids_after.len(), if previous_sdk { 3 } else { 2 }, "let_go should have stopped old worker and started a new one");

            // No resident follows this one, so the holder of the replacement worker is stopped here
            // and must be gone before the home is deleted.
            runtime_c.holders().stop_all().await.unwrap();
            for _ in 0..100 {
                if runtime_c.holders().records().await.unwrap().is_empty() {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
            assert!(
                runtime_c.holders().records().await.unwrap().is_empty(),
                "a holder was left running after the scenario"
            );
        })
        .await
        .unwrap();
    });
}

/// Also runs against the real SDK: with `KUVO_CURSOR_TEST_HOME` a home that has it and a
/// sign-in, `KUVO_CURSOR_TEST_GATE` any empty folder and `KUVO_CURSOR_TEST_REAL=1`.
#[test]
#[ignore = "Runs inside isolated env spawned by a_one_off_answer_runs_every_model_the_plan_allows_even_from_an_older_list"]
fn run_cursor_one_off_answers() {
    let binary = PathBuf::from(env::var_os("KUVO_CURSOR_TEST_BOX").unwrap());
    let home_path = PathBuf::from(env::var_os("KUVO_CURSOR_TEST_HOME").unwrap());
    let gate = PathBuf::from(env::var_os("KUVO_CURSOR_TEST_GATE").unwrap());
    let real = env::var_os("KUVO_CURSOR_TEST_REAL").is_some();
    let prompt = if real { "Reply with only the word ok." } else { "one-off" };
    let model = |id: &str, variant: Option<&str>| ModelRef {
        provider: "cursor".into(),
        id: id.into(),
        variant: variant.map(str::to_owned),
    };
    tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap().block_on(async {
        let home = Home::new(home_path).unwrap();
        let runtime = Runtime::for_home(&home);
        let factories = std::collections::HashMap::from([(
            AgentKind::Cursor,
            Arc::new(CursorFactory::new(home.clone(), binary, None)) as Arc<dyn Factory>,
        )]);
        let (roster, _) = runtime.activate(&factories).await.unwrap();
        let agent = roster
            .find(&kuvo_agents::accounts::Provider::parse("cursor").unwrap())
            .unwrap()
            .agent
            .clone();

        // The list as an earlier version kept it: no settings, and an effort since withdrawn.
        agent.models(true).await.unwrap();
        let file = home.run().join("agents/cursor/catalogs/cursor.json");
        let mut kept: serde_json::Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        kept["version"] = 1.into();
        for row in kept["models"].as_array_mut().unwrap() {
            *row = serde_json::json!({ "id": row["id"], "name": row["name"], "aliases": [], "efforts": ["withdrawn"], "effort_param": "effort" });
        }
        fs::write(&file, serde_json::to_vec(&kept).unwrap()).unwrap();

        let mut choices = Vec::new();
        for listed in agent.models(false).await.unwrap().models {
            assert!(!listed.efforts.contains(&"withdrawn".to_owned()), "{listed:?}");
            choices.push(model(&listed.id, None));
            choices.extend(listed.efforts.iter().map(|effort| model(&listed.id, Some(effort))));
        }
        for choice in &choices {
            let answer = agent.generate(prompt, Some(choice)).await;
            if real {
                println!("{} {:?}: {answer:?}", choice.id, choice.variant);
            }
            assert!(answer.as_ref().is_ok_and(|answer| answer.text.to_lowercase().contains("ok")), "{choice:?}: {answer:?}");
        }
        if real {
            return;
        }

        agent.generate(prompt, Some(&model("grok-latest", Some("low")))).await.unwrap();
        let sent = fs::read_to_string(gate.join("one-off.jsonl")).unwrap();
        let last: serde_json::Value = serde_json::from_str(sent.lines().last().unwrap()).unwrap();
        assert_eq!(last["id"], "grok-4.7", "its other name keeps its settings");
        assert_eq!(last["params"][1]["value"], "low");

        let folder = home.run().join("agents/tmp/answers");
        fs::create_dir_all(folder.join(".claude")).unwrap();
        fs::write(folder.join("AGENTS.md"), "Left here.").unwrap();
        agent.generate(prompt, Some(&model("grok-4.7", Some("high")))).await.unwrap();
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 0, "every answer runs in one folder, and leaves nothing there");
        assert_eq!(files_saying(home.root(), prompt), Vec::<PathBuf>::new(), "nor anywhere else");

        fs::write(gate.join("refuse"), "").unwrap();
        let refused = agent.generate(prompt, Some(&model("grok-4.7", None))).await.unwrap_err();
        assert!(refused.to_string().contains("Pick another of its models"), "{refused}");
    });
}

/// (What never comes fails the test here, rather than holding up all others.)
async fn within_two_minutes(scenario: impl Future<Output = ()>) {
    tokio::time::timeout(Duration::from_secs(120), scenario).await.expect("something never came");
}

/// The files under `folder` that have `words` in them.
fn files_saying(folder: &Path, words: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = entry.path();
        // (The stand-in SDK's own program is there too, and what the holders heard.)
        if path.ends_with("agents/runtime") || path.ends_with("run/agents/hold") {
            continue;
        }
        if entry.file_type().unwrap().is_dir() {
            found.extend(files_saying(&path, words));
        } else if fs::read(&path).is_ok_and(|bytes| bytes.windows(words.len()).any(|at| at == words.as_bytes())) {
            found.push(path);
        }
    }
    found
}

fn names(folder: &Path) -> std::collections::BTreeSet<String> {
    fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.file_name().into_string().unwrap())
        .collect()
}

#[test]
#[ignore = "Runs inside isolated env spawned by each_conversation_keeps_a_folder_of_its_own_that_goes_with_it"]
fn run_cursor_own_folders() {
    const FIRST: &str = "ses_first";
    const SECOND: &str = "ses_second";
    let binary = PathBuf::from(env::var_os("KUVO_CURSOR_TEST_BOX").unwrap());
    let home_path = PathBuf::from(env::var_os("KUVO_CURSOR_TEST_HOME").unwrap());
    let gate = PathBuf::from(env::var_os("KUVO_CURSOR_TEST_GATE").unwrap());
    // Every turn ends as soon as it has begun.
    for run in 1..=9 {
        fs::write(gate.join(format!("go-{run}")), "").unwrap();
    }
    tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap().block_on(within_two_minutes(async {
        let home = Home::new(home_path.clone()).unwrap();
        let workdir = home_path.join("work");
        fs::create_dir_all(&workdir).unwrap();
        let grok = home.root().join("agents/cursor");
        let sessions = kuvo_agents::session_store::SessionStore::new(home.root().join("agents/sessions"));
        for id in [FIRST, SECOND] {
            let header = serde_json::json!({"id":id,"location":{"directory":workdir},
                "model":{"providerID":"cursor","id":"composer-2"},"time":{"created":1,"updated":1}});
            sessions.create(header.as_object().unwrap().clone()).await.unwrap();
        }
        // What the version before kept: one store and one data folder for all.
        let before = [
            (grok.join("agents/agents.ndjson"), "{\"agentId\":\"agent-before\"}\n"),
            (grok.join("data/projects/work/agent-transcripts/agent-before/agent-before.jsonl"), "{}\n"),
        ];
        for (file, words) in &before {
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, words).unwrap();
        }
        let state = |agent: &str| VendorState::from_iter([
            ("cursorAgent".to_owned(), serde_json::json!(agent)),
            ("cursorInstructions".to_owned(), serde_json::json!("As before.")),
        ]);

        let activate = || async {
            let runtime = Runtime::for_home(&home);
            let factories = std::collections::HashMap::from([(
                AgentKind::Cursor,
                Arc::new(CursorFactory::new(home.clone(), binary.clone(), None)) as Arc<dyn Factory>,
            )]);
            let (roster, _) = runtime.activate(&factories).await.unwrap();
            let agent = roster.find(&kuvo_agents::accounts::Provider::parse("cursor").unwrap()).unwrap().agent.clone();
            (runtime, agent)
        };
        let say = |agent: Arc<dyn kuvo_agents::roster::Agent>, session: &'static str, state: VendorState, words: &'static str| {
            let workdir = workdir.clone();
            async move {
                let thread = agent
                    .open_thread(SessionContext {
                        session_id: session.into(),
                        directory: workdir,
                        state: state.clone(),
                        background: Default::default(),
                        person_waits: Default::default(),
                        own_turns: Default::default(),
                        completion_inbox: None,
                    })
                    .await
                    .unwrap();
                let sink = FakeSink::new();
                *sink.state.lock().unwrap() = state;
                let _turn = thread
                    .start(
                        TurnInput {
                            id: words.into(),
                            kind: TurnKind::Prompt(Prompt {
                                id: words.into(),
                                text: words.into(),
                                files: vec![],
                                synthetic: false,
                                card_answer: None,
                            }),
                            model: ModelRef { provider: "cursor".into(), id: "composer-2".into(), variant: None },
                            instructions: "As before.".into(),
                            permissions: PermissionMode::ApproveAll,
                            plan: false,
                            start_cancel: Default::default(),
                            bot: false,
                        },
                        sink.clone(),
                    )
                    .await
                    .unwrap();
                sink.wait_for(|events| events.iter().any(|event| {
                    matches!(event, TurnEvent::Finished(done) if matches!(done.outcome, Outcome::Succeeded))
                }))
                .await;
                let state = sink.state.lock().unwrap().clone();
                state
            }
        };

        // One from before starts fresh in its own folder, and is told its instructions again.
        let (runtime, agent) = activate().await;
        let first = say(agent.clone(), FIRST, state("agent-before"), "words of the first").await;
        assert_ne!(first["cursorAgent"], "agent-before");
        assert!(!gate.join("resumes").exists());
        let sent = fs::read_to_string(gate.join("sent.jsonl")).unwrap();
        assert!(sent.lines().next().unwrap().contains("As before."), "{sent}");
        let second = say(agent.clone(), SECOND, VendorState::new(), "words of the second").await;
        for (file, words) in &before {
            assert_eq!(fs::read_to_string(file).unwrap(), *words, "the version before finds it as it was");
        }
        let (own, others) = (grok.join("sessions").join(FIRST), grok.join("sessions").join(SECOND));
        for (folder, words, not) in [(&own, "words of the first", "words of the second"), (&others, "words of the second", "words of the first")] {
            assert_eq!(files_saying(folder, words).len(), 2, "its store and its transcript");
            assert!(files_saying(folder, not).is_empty());
        }
        assert_eq!(files_saying(home.root(), "words of the").len(), 4, "and nowhere else");
        assert!(!home_path.parent().unwrap().join(".cursor").exists(), "nothing in the user's own");

        // From then on it goes on with the same agent, on another worker too.
        agent.close_thread(FIRST).await.unwrap();
        let again = say(agent.clone(), FIRST, first.clone(), "more of the first").await;
        assert_eq!(again["cursorAgent"], first["cursorAgent"]);
        assert_eq!(fs::read_to_string(gate.join("resumes")).unwrap().trim(), first["cursorAgent"].as_str().unwrap());

        // An older version that had it meanwhile made its agent elsewhere: it isn't taken for this one's.
        agent.close_thread(SECOND).await.unwrap();
        let mut meanwhile = second.clone();
        meanwhile.insert("cursorAgent".into(), "agent-meanwhile".into());
        let second = say(agent.clone(), SECOND, meanwhile, "more of the second").await;
        assert_ne!(second["cursorAgent"], "agent-meanwhile");

        // A worker at rest from the version before stops, so what it shared can go.
        agent.close_thread(SECOND).await.unwrap();
        agent.prepare_replacement().await.unwrap();
        // (The other's record may still be there: its holder is about to go.)
        let of_first = || async {
            let records = runtime.holders().records().await.unwrap();
            records.into_iter().find(|record| record.meta["session"] == FIRST && record.exited.is_none()).unwrap()
        };
        let record = of_first().await;
        let mut old = runtime.holders().adopt(&record, Replay::Idle).await.unwrap();
        old.input.note(serde_json::Map::from_iter([("cursorAdapter".into(), 3.into())])).await.unwrap();
        while of_first().await.meta["cursorAdapter"] != 3 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(!kuvo_agents::cursor::folders::retire_shared(&home).await.unwrap());
        old.input.bye().await.unwrap();
        let (runtime, agent) = activate().await;
        while runtime.holders().records().await.unwrap().iter().any(|record| record.exited.is_none()) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(kuvo_agents::cursor::folders::retire_shared(&home).await.unwrap());
        assert!(!grok.join("agents").exists() && !grok.join("data").exists());

        // Deleted while its worker runs: nothing of it is left, and the other goes on.
        say(agent.clone(), FIRST, again, "last of the first").await;
        agent.close_thread(FIRST).await.unwrap();
        assert!(sessions.delete(FIRST).await.unwrap());
        while own.exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(files_saying(home.root(), "of the first"), Vec::<PathBuf>::new());
        assert_eq!(names(&grok.join("sessions")), [SECOND.to_owned()].into());
        let last = say(agent.clone(), SECOND, second.clone(), "last of the second").await;
        assert_eq!(last["cursorAgent"], second["cursorAgent"]);

        agent.shutdown().await.unwrap();
        runtime.holders().stop_all().await.unwrap();
    }));
}

#[test]
#[ignore = "Runs inside isolated env spawned by a_worker_that_doesnt_stop_never_brings_back_what_was_removed"]
fn run_cursor_removed_mid_turn() {
    let binary = PathBuf::from(env::var_os("KUVO_CURSOR_TEST_BOX").unwrap());
    let home_path = PathBuf::from(env::var_os("KUVO_CURSOR_TEST_HOME").unwrap());
    let gate = PathBuf::from(env::var_os("KUVO_CURSOR_TEST_GATE").unwrap());
    tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap().block_on(within_two_minutes(async {
        let home = Home::new(home_path.clone()).unwrap();
        let grok = home.root().join("agents/cursor");
        // An account added beside the default one.
        fs::write(home.root().join("agents/accounts.json"), r#"[{"kind":"cursor","id":"work"}]"#).unwrap();
        let added = grok.join("accounts/work");
        kuvo_store::files::private_folder(&added).unwrap();
        fs::copy(grok.join("auth.json"), added.join("auth.json")).unwrap();
        let sessions = kuvo_agents::session_store::SessionStore::new(home.root().join("agents/sessions"));
        for id in ["ses_deleted", "ses_account"] {
            let header = serde_json::json!({"id":id,"location":{"directory":home_path},
                "model":{"providerID":"cursor","id":"composer-2"},"time":{"created":1,"updated":1}});
            sessions.create(header.as_object().unwrap().clone()).await.unwrap();
        }
        let runtime = Runtime::for_home(&home);
        let factories = std::collections::HashMap::from([(
            AgentKind::Cursor,
            Arc::new(CursorFactory::new(home.clone(), binary, None)) as Arc<dyn Factory>,
        )]);
        let (agents, _) = kuvo_agents::resident::ResidentAgents::start(Runtime::for_home(&home), factories).await.unwrap();
        let roster = agents.roster();
        let of = |id: &str| {
            let entry = roster.all().iter().find(|entry| entry.account.id == id).unwrap();
            (entry.account.provider(), entry.agent.clone())
        };
        let ((_, default), (work, other)) = (of("default"), of("work"));
        for (agent, session) in [(&default, "ses_deleted"), (&other, "ses_account")] {
            let thread = agent
                .open_thread(SessionContext {
                    session_id: session.into(),
                    directory: home_path.clone(),
                    state: Default::default(),
                    background: Default::default(),
                    person_waits: Default::default(),
                    own_turns: Default::default(),
                    completion_inbox: None,
                })
                .await
                .unwrap();
            let sink = FakeSink::new();
            let _turn = thread
                .start(
                    TurnInput {
                        id: session.into(),
                        kind: TurnKind::Prompt(Prompt {
                            id: session.into(),
                            text: "write on".into(),
                            files: vec![],
                            synthetic: false,
                            card_answer: None,
                        }),
                        model: ModelRef { provider: "cursor".into(), id: "composer-2".into(), variant: None },
                        instructions: String::new(),
                        permissions: PermissionMode::ApproveAll,
                        plan: false,
                        start_cancel: Default::default(),
                        bot: false,
                    },
                    sink.clone(),
                )
                .await
                .unwrap();
            sink.wait_for(|events| !events.is_empty()).await;
        }
        let deleted = grok.join("sessions/ses_deleted");
        assert!(deleted.join("store/run_events.ndjson").is_file());
        assert!(added.join("sessions/ses_account/store/run_events.ndjson").is_file());

        // Both in the middle of a turn.
        let delete = async {
            default.close_thread("ses_deleted").await.unwrap();
            let asked = std::time::Instant::now();
            assert!(sessions.delete("ses_deleted").await.unwrap());
            assert!(asked.elapsed() < Duration::from_secs(5), "the deletion doesn't wait for the worker");
            while deleted.exists() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        let (_, removed) = tokio::join!(delete, agents.remove(work, false));
        removed.unwrap();
        // Gone for good: whatever still ran would have written again by now.
        while runtime.holders().records().await.unwrap().iter().any(|record| record.exited.is_none()) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(!deleted.exists() && !added.exists());
        assert_eq!(files_saying(&grok, "write on"), Vec::<PathBuf>::new());
        assert_eq!(files_saying(&grok, "still writing"), Vec::<PathBuf>::new());
        runtime.holders().stop_all().await.unwrap();
    }));
}
