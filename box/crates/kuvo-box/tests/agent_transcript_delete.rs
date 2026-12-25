//! Deletion through the real box's session and bot routes, with native CLI transcripts
//! represented by stand-in files under a disposable managed agent home.

mod support;

use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
    path::{Path, PathBuf},
    process::{Child, Stdio},
    time::Duration,
};

const CLAUDE: &str = "11111111-1111-4111-8111-111111111111";
const CODEX: &str = "22222222-2222-4222-8222-222222222222";
const BOT: &str = "33333333-3333-4333-8333-333333333333";
const OTHER: &str = "44444444-4444-4444-8444-444444444444";

fn put(path: &Path, data: impl AsRef<[u8]>) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, data).unwrap();
}

fn seed(home: &Path, id: &str, directory: &Path, provider: &str, state: Value, bot: Option<&str>) {
    let folder = home.join("agents/sessions").join(id);
    let mut header = json!({
        "id": id, "title": id, "projectID": "fixture", "agent": "build",
        "location": {"directory": directory},
        "model": {"providerID": provider, "id": "fixture"},
        "time": {"created": 1, "updated": 2},
    });
    if let Some(bot) = bot {
        header["metadata"] = json!({"kuvo": {"bot": bot}});
    }
    put(&folder.join("session.json"), header.to_string());
    let mut threads = serde_json::Map::new();
    threads.insert(provider.to_owned(), json!({"state": state}));
    put(
        &folder.join("agent.json"),
        json!({"threads": threads}).to_string(),
    );
}

fn accounts(home: &Path) {
    put(
        &home.join("agents/accounts.json"),
        json!([
            {"kind":"claude","id":"fixture","folder":"claude/home"},
            {"kind":"codex","id":"fixture","folder":"codex/accounts/fixture"},
            {"kind":"antigravity","id":"fixture","folder":"antigravity/accounts/fixture"}
        ])
        .to_string(),
    );
}

fn project(home: &Path, directory: &Path) -> PathBuf {
    let slug: String = directory
        .to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    home.join("agents/claude/home/projects").join(slug)
}

fn claude_files(folder: &Path, id: &str) -> Vec<PathBuf> {
    let files = vec![
        folder.join(format!("{id}.jsonl")),
        folder.join(id).join("subagents/agent-example.jsonl"),
    ];
    for file in &files {
        put(file, json!({"sessionId": id}).to_string());
    }
    files
}

fn claude_support_files(home: &Path, id: &str) -> Vec<PathBuf> {
    let config = home.join("agents/claude/home");
    let files = [
        format!("file-history/{id}/file@v1"),
        format!("session-env/{id}/environment.sh"),
        format!("tasks/{id}/1.json"),
        format!("debug/{id}.txt"),
        format!("todos/{id}-agent-{id}.json"),
    ]
    .into_iter()
    .map(|path| config.join(path))
    .collect::<Vec<_>>();
    for file in &files {
        put(file, "native");
    }
    files
}

fn rollout_at(folder: &Path, id: &str) -> PathBuf {
    let file = folder.join(format!("rollout-2026-12-02T13-00-00-{id}.jsonl"));
    put(
        &file,
        json!({"type":"session_meta","payload":{"id": id}}).to_string(),
    );
    file
}

fn rollout(home: &Path, id: &str) -> PathBuf {
    rollout_at(
        &home.join("agents/codex/accounts/fixture/sessions/2026/12/02"),
        id,
    )
}

struct BoxProcess {
    server: Child,
    port: u16,
    password: String,
}

impl Drop for BoxProcess {
    fn drop(&mut self) {
        let _ = self.server.kill();
        let _ = self.server.wait();
    }
}

impl BoxProcess {
    fn start(home: &Path) -> Self {
        // The populated fixture represents an existing Rust-box installation, not
        // an unmarked predecessor home requiring an upgrade.
        kuvo_store::layout::publish(&kuvo_store::home::Home::new(home.to_owned()).unwrap())
            .unwrap();
        let mut server = support::box_command_with(home, &home.with_file_name("user"))
            .env("KUVO_TEST_PATH_ONLY", "1")
            .arg("serve")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdout = server.stdout.take().unwrap();
        let (send, receive) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut line = String::new();
            let read = BufReader::new(stdout).read_line(&mut line);
            let _ = send.send(read.map(|_| line));
        });
        let mut running = Self {
            server,
            port: 0,
            password: String::new(),
        };
        let line = receive
            .recv_timeout(Duration::from_secs(20))
            .unwrap()
            .unwrap();
        assert!(serde_json::from_str::<Value>(&line).is_ok(), "{line}");
        let record: Value =
            serde_json::from_slice(&fs::read(home.join("run/serve.json")).unwrap()).unwrap();
        running.port = record["port"].as_u64().unwrap().try_into().unwrap();
        running.password = record["password"].as_str().unwrap().to_owned();
        let suggested = running.request("GET", "kuvo/folders/suggested");
        let (_, body) = suggested.split_once("\r\n\r\n").unwrap();
        support::assert_own_user_folder(
            &home.with_file_name("user"),
            &serde_json::from_str(body).unwrap(),
        );
        running
    }

    fn delete(&self, route: &str) {
        self.request("DELETE", route);
    }

    fn request(&self, method: &str, route: &str) -> String {
        let reply = self.request_raw(method, route);
        assert!(reply.starts_with("HTTP/1.1 200 "), "{reply}");
        reply
    }

    fn request_raw(&self, method: &str, route: &str) -> String {
        let mut socket = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        let token = STANDARD.encode(format!("opencode:{}", self.password));
        write!(socket, "{method} /{route} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\nx-kuvo-route-version: 1\r\nx-kuvo-from: app\r\nAuthorization: Basic {token}\r\nContent-Length: 0\r\n\r\n", self.port).unwrap();
        let mut reply = String::new();
        socket.read_to_string(&mut reply).unwrap();
        reply
    }
}

#[test]
fn deleting_sessions_and_a_bot_removes_only_their_native_transcripts() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let workspace = home.join("project");
    let bot_home = home.join("bots/bot_fixture");
    let bot_workspace = bot_home.join("workspace");
    fs::create_dir_all(&workspace).unwrap();
    fs::create_dir_all(&bot_workspace).unwrap();
    accounts(&home);
    seed(
        &home,
        "ses_claude",
        &workspace,
        "claude-code@fixture",
        json!({"claudeSession": CLAUDE, "claudeStarted": true}),
        None,
    );
    seed(
        &home,
        "ses_codex",
        &workspace,
        "codex-cli@fixture",
        json!({"codexThread": CODEX}),
        None,
    );
    seed(
        &home,
        "ses_bot",
        &bot_workspace,
        "claude-code@fixture",
        json!({"claudeSession": BOT, "claudeStarted": true}),
        Some("bot_fixture"),
    );
    put(&bot_home.join("session"), "ses_bot");
    put(&bot_home.join("via"), "bridge");
    put(&bot_home.join("bot.json"), json!({"kuvo":1,"id":"bot_fixture","name":"Fixture","look":{"color":"sky","shape":"gem","face":"happy"}}).to_string());

    let mut claude = claude_files(&project(&home, &workspace), CLAUDE);
    claude.extend(claude_support_files(&home, CLAUDE));
    let mut bot = claude_files(&project(&home, &bot_workspace), BOT);
    bot.extend(claude_support_files(&home, BOT));
    let codex_home = home.join("agents/codex/accounts/fixture");
    let sessions = codex_home.join("sessions/2026/12/02");
    let archive = codex_home.join("archived_sessions");
    let mut codex = vec![rollout(&home, CODEX), rollout_at(&archive, CODEX)];
    // Compressed rollouts and fork/revert rollouts use the thread UUID before
    // a separate rollout UUID. Filename ownership is the first UUID, not the last.
    for folder in [&sessions, &archive] {
        for name in [
            format!("rollout-2026-12-02T13-00-00-{CODEX}.jsonl.zst"),
            format!("rollout-2026-12-02T13-00-00-{CODEX}_{OTHER}.jsonl"),
            format!("rollout-2026-12-02T13-00-00-{CODEX}_{OTHER}.jsonl.zst"),
        ] {
            let file = folder.join(name);
            put(&file, "native");
            codex.push(file);
        }
    }
    let snapshots = codex_home.join("shell_snapshots");
    for name in [
        format!("{CODEX}.1730000000000.sh"),
        format!("{CODEX}.1730000000001.ps1"),
        format!("{CODEX}.sh"),
        format!("{CODEX}.tmp-1730000000002"),
    ] {
        let file = snapshots.join(name);
        put(&file, "native");
        codex.push(file);
    }

    let mut other = claude_files(&project(&home, &workspace), OTHER);
    other.extend(claude_files(&project(&home, &bot_workspace), OTHER));
    other.extend(claude_support_files(&home, OTHER));
    other.extend(claude_support_files(&home, &format!("{CLAUDE}-different")));
    other.push(rollout(&home, OTHER));
    other.push(rollout_at(&archive, OTHER));
    for name in [
        format!("rollout-2026-12-02T13-00-00-{OTHER}_{CODEX}.jsonl"),
        format!("rollout-2026-12-02T13-00-00-{OTHER}_{CODEX}.jsonl.zst"),
        format!("rollout-2026-12-02T13-00-00-not-a-thread-{CODEX}.jsonl"),
        format!("rollout-2026-12-02T13-00-00-not-a-thread-{CODEX}.jsonl.bak"),
        format!("rollout-not-a-date-{CODEX}.jsonl"),
    ] {
        let file = sessions.join(name);
        put(&file, "other");
        other.push(file);
    }
    for name in [
        format!("{OTHER}.1730000000000.sh"),
        format!("{CODEX}.1730000000000.sh.backup"),
        format!("{CODEX}.not-a-nonce.ps1"),
        format!("{CODEX}.tmp-not-a-nonce"),
    ] {
        let file = snapshots.join(name);
        put(&file, "other");
        other.push(file);
    }
    let memory = project(&home, &workspace).join("memory/MEMORY.md");
    put(&memory, "shared");
    other.push(memory);
    let running = BoxProcess::start(&home);
    running.delete("kuvo/sessions/ses_claude");
    assert!(!home.join("agents/sessions/ses_claude").exists());
    for file in &claude {
        assert!(!file.exists(), "left {}", file.display());
    }
    for file in &codex {
        assert!(file.exists(), "removed {}", file.display());
    }
    for file in &bot {
        assert!(file.exists(), "removed {}", file.display());
    }
    running.delete("kuvo/sessions/ses_codex");
    assert!(!home.join("agents/sessions/ses_codex").exists());
    for file in &codex {
        assert!(!file.exists(), "left {}", file.display());
    }
    running.delete("kuvo/bots/bot_fixture");
    assert!(!home.join("agents/sessions/ses_bot").exists());
    assert!(!bot_home.exists());
    for file in &bot {
        assert!(!file.exists(), "left {}", file.display());
    }
    for file in &other {
        assert!(file.exists(), "removed {}", file.display());
    }
}

#[cfg(unix)]
#[test]
fn deleting_a_session_does_not_follow_a_project_symlink_outside_the_agent_home() {
    for root_link in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let workspace = home.join("project");
        fs::create_dir_all(&workspace).unwrap();
        accounts(&home);
        seed(
            &home,
            "ses_link",
            &workspace,
            "claude-code@fixture",
            json!({"claudeSession": CLAUDE, "claudeStarted": true}),
            None,
        );
        let outside = temp.path().join("outside");
        let project_folder = project(&home, &workspace);
        let (external_project, link) = if root_link {
            (
                outside.join(project_folder.file_name().unwrap()),
                project_folder.parent().unwrap().to_owned(),
            )
        } else {
            (outside.clone(), project_folder)
        };
        let external_files = claude_files(&external_project, CLAUDE);
        fs::create_dir_all(link.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&outside, link).unwrap();
        let running = BoxProcess::start(&home);
        running.delete("kuvo/sessions/ses_link");
        assert!(!home.join("agents/sessions/ses_link").exists());
        for file in external_files {
            assert!(file.exists(), "removed {}", file.display());
        }
    }
}

#[test]
fn a_native_thread_still_referenced_by_another_conversation_is_kept_until_the_last_delete() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let workspace = home.join("project");
    fs::create_dir_all(&workspace).unwrap();
    accounts(&home);
    for id in ["ses_first", "ses_second"] {
        seed(
            &home,
            id,
            &workspace,
            "codex-cli@fixture",
            json!({"codexThread": CODEX}),
            None,
        );
    }
    let native = rollout(&home, CODEX);
    let running = BoxProcess::start(&home);
    running.delete("kuvo/sessions/ses_first");
    assert!(!home.join("agents/sessions/ses_first").exists());
    assert!(
        native.exists(),
        "another conversation still needs this transcript"
    );
    running.delete("kuvo/sessions/ses_second");
    assert!(!home.join("agents/sessions/ses_second").exists());
    assert!(!native.exists(), "the last reference was removed");
}

#[test]
fn deleting_a_session_removes_the_threads_it_had_before_a_fresh_start() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let workspace = home.join("project");
    fs::create_dir_all(&workspace).unwrap();
    accounts(&home);
    for (id, provider, state) in [
        ("ses_fresh", "codex-cli@fixture", json!({"codexThread": OTHER})),
        ("ses_neighbor", "claude-code@fixture", json!({"claudeSession": BOT})),
    ] {
        seed(&home, id, &workspace, provider, state, None);
    }
    let record = home.join("agents/sessions/ses_fresh/agent.json");
    let mut agent: Value = serde_json::from_slice(&fs::read(&record).unwrap()).unwrap();
    agent["earlierThreads"] = json!([
        {"provider": "codex-cli@fixture", "id": CODEX},
        {"provider": "claude-code@fixture", "id": CLAUDE},
        {"provider": "claude-code@fixture", "id": BOT},
        {"provider": "claude-code@gone", "id": OTHER},
    ]);
    put(&record, agent.to_string());
    let folder = project(&home, &workspace);
    let mut removed = vec![rollout(&home, CODEX), rollout(&home, OTHER)];
    removed.extend(claude_files(&folder, CLAUDE));
    // Another session's, and one of an account that isn't here anymore.
    let mut kept = claude_files(&folder, BOT);
    kept.extend(claude_files(&folder, OTHER));
    let running = BoxProcess::start(&home);
    running.delete("kuvo/sessions/ses_fresh");
    assert!(!home.join("agents/sessions/ses_fresh").exists());
    for file in removed {
        assert!(!file.exists(), "left {}", file.display());
    }
    for file in kept {
        assert!(file.exists(), "removed {}", file.display());
    }
}

#[test]
fn deleting_an_antigravity_conversation_leaves_other_conversations_in_the_same_home() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let workspace = home.join("project");
    fs::create_dir_all(&workspace).unwrap();
    accounts(&home);
    seed(
        &home,
        "ses_antigravity",
        &workspace,
        "antigravity@fixture",
        json!({"acpSession": CODEX}),
        None,
    );
    let agy = home.join("agents/antigravity/accounts/fixture/profile/antigravity-acp");
    let agy_files = |id| {
        vec![
            agy.join("conversations").join(format!("{id}.db")),
            agy.join("conversations").join(format!("{id}.db-wal")),
            agy.join("conversations").join(format!("{id}.db-shm")),
            agy.join("conversations").join(format!("{id}.meta")),
            agy.join("brain").join(id).join("artifact.md"),
        ]
    };
    for id in [CODEX, OTHER] {
        for file in agy_files(id) {
            put(&file, "native");
        }
    }
    let running = BoxProcess::start(&home);
    running.delete("kuvo/sessions/ses_antigravity");
    assert!(!home.join("agents/sessions/ses_antigravity").exists());
    for file in agy_files(CODEX) {
        assert!(!file.exists(), "left {}", file.display());
    }
    for file in agy_files(OTHER) {
        assert!(file.exists(), "removed {}", file.display());
    }
}

#[cfg(unix)]
#[test]
fn deletion_does_not_follow_links_in_the_agent_home_or_dated_rollout_folders() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let workspace = home.join("project");
    fs::create_dir_all(&workspace).unwrap();
    accounts(&home);
    seed(
        &home,
        "ses_home_link",
        &workspace,
        "claude-code@fixture",
        json!({"claudeSession": CLAUDE, "claudeStarted": true}),
        None,
    );
    seed(
        &home,
        "ses_year_link",
        &workspace,
        "codex-cli@fixture",
        json!({"codexThread": CODEX}),
        None,
    );
    let outside = temp.path().join("outside");
    let external_claude = claude_files(&outside.join("projects/workspace"), CLAUDE);
    let claude_home = home.join("agents/claude/home");
    fs::create_dir_all(claude_home.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&outside, &claude_home).unwrap();

    let outside_year = temp.path().join("outside_year");
    let external_codex_year = rollout_at(&outside_year.join("12/02"), CODEX);
    let outside_month = temp.path().join("outside_month");
    let external_codex_month = rollout_at(&outside_month.join("02"), CODEX);
    let sessions = home.join("agents/codex/accounts/fixture/sessions");
    fs::create_dir_all(sessions.join("2025")).unwrap();
    std::os::unix::fs::symlink(&outside_year, sessions.join("2026")).unwrap();
    std::os::unix::fs::symlink(&outside_month, sessions.join("2025/12")).unwrap();
    let running = BoxProcess::start(&home);
    running.delete("kuvo/sessions/ses_home_link");
    running.delete("kuvo/sessions/ses_year_link");
    assert!(!home.join("agents/sessions/ses_home_link").exists());
    assert!(!home.join("agents/sessions/ses_year_link").exists());
    for file in external_claude
        .into_iter()
        .chain([external_codex_year, external_codex_month])
    {
        assert!(file.exists(), "removed {}", file.display());
    }
}

#[test]
fn deleting_default_agent_conversations_cleans_the_legacy_shared_homes_and_current_homes() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let user = home.with_file_name("user");
    let workspace = home.join("project");
    fs::create_dir_all(&workspace).unwrap();
    seed(
        &home,
        "ses_default_claude",
        &workspace,
        "claude-code",
        json!({"claudeSession": CLAUDE, "claudeStarted": true}),
        None,
    );
    seed(
        &home,
        "ses_default_codex",
        &workspace,
        "codex-cli",
        json!({"codexThread": CODEX}),
        None,
    );
    // Both the bridge's historical homes and the default adapters' current homes
    // have files for these exact native IDs. The latter use only the scratch user.
    let old_project = project(&home, &workspace);
    let current_project = user
        .join(".claude/projects")
        .join(old_project.file_name().unwrap());
    let mut removed = claude_files(&old_project, CLAUDE);
    removed.extend(claude_files(&current_project, CLAUDE));
    let mut kept = claude_files(&old_project, OTHER);
    kept.extend(claude_files(&current_project, OTHER));
    for codex in [
        home.join("agents/codex/home/sessions/2026/12/02"),
        user.join(".codex/sessions/2026/12/02"),
    ] {
        removed.push(rollout_at(&codex, CODEX));
        kept.push(rollout_at(&codex, OTHER));
    }
    let running = BoxProcess::start(&home);
    running.delete("kuvo/sessions/ses_default_claude");
    running.delete("kuvo/sessions/ses_default_codex");
    for file in removed {
        assert!(!file.exists(), "left {}", file.display());
    }
    for file in kept {
        assert!(file.exists(), "removed {}", file.display());
    }
}

#[cfg(unix)]
#[test]
fn deleting_a_claude_sidecar_removes_the_directory_without_following_nested_links() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let workspace = home.join("project");
    fs::create_dir_all(&workspace).unwrap();
    accounts(&home);
    seed(
        &home,
        "ses_sidecar",
        &workspace,
        "claude-code@fixture",
        json!({"claudeSession": CLAUDE, "claudeStarted": true}),
        None,
    );
    let folder = project(&home, &workspace);
    let native = claude_files(&folder, CLAUDE);
    let outside = temp.path().join("outside");
    let sentinel = outside.join("untouched.txt");
    put(&sentinel, "outside");
    let sidecar = folder.join(CLAUDE);
    std::os::unix::fs::symlink(&outside, sidecar.join("linked-directory")).unwrap();
    std::os::unix::fs::symlink(&sentinel, sidecar.join("linked-file")).unwrap();
    let running = BoxProcess::start(&home);
    running.delete("kuvo/sessions/ses_sidecar");
    assert!(!sidecar.exists(), "the sidecar remained");
    for file in native {
        assert!(!file.exists(), "left {}", file.display());
    }
    assert_eq!(fs::read_to_string(sentinel).unwrap(), "outside");
}

#[test]
fn deleting_a_session_with_an_unrecognized_native_id_does_not_remove_matching_files() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let workspace = home.join("project");
    fs::create_dir_all(&workspace).unwrap();
    accounts(&home);
    let malformed = "not-a-native-uuid";
    seed(
        &home,
        "ses_bad_claude",
        &workspace,
        "claude-code@fixture",
        json!({"claudeSession": malformed, "claudeStarted": true}),
        None,
    );
    seed(
        &home,
        "ses_bad_codex",
        &workspace,
        "codex-cli@fixture",
        json!({"codexThread": malformed}),
        None,
    );
    let mut files = claude_files(&project(&home, &workspace), malformed);
    files.push(rollout(&home, malformed));
    let running = BoxProcess::start(&home);
    running.delete("kuvo/sessions/ses_bad_claude");
    running.delete("kuvo/sessions/ses_bad_codex");
    assert!(!home.join("agents/sessions/ses_bad_claude").exists());
    assert!(!home.join("agents/sessions/ses_bad_codex").exists());
    for file in files {
        assert!(file.exists(), "removed {}", file.display());
    }
}

#[test]
fn native_uuid_references_with_different_case_keep_the_same_transcript() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let workspace = home.join("project");
    fs::create_dir_all(&workspace).unwrap();
    accounts(&home);
    let lower = "aabbccdd-aabb-4abc-8abc-aabbccddeeff";
    let upper = lower.to_ascii_uppercase();
    for (id, native) in [("ses_lower", lower), ("ses_upper", upper.as_str())] {
        seed(
            &home,
            id,
            &workspace,
            "codex-cli@fixture",
            json!({"codexThread": native}),
            None,
        );
    }
    let native = rollout(&home, lower);
    let running = BoxProcess::start(&home);
    running.delete("kuvo/sessions/ses_lower");
    assert!(!home.join("agents/sessions/ses_lower").exists());
    assert!(
        native.exists(),
        "another conversation still refers to the same UUID"
    );
    assert!(home.join("agents/sessions/ses_upper").exists());
}

#[cfg(unix)]
#[test]
fn unreadable_ownership_from_symlinked_session_records_never_deletes_native_files() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let workspace = home.join("project");
    fs::create_dir_all(&workspace).unwrap();
    accounts(&home);
    seed(
        &home,
        "ses_agent_link",
        &workspace,
        "claude-code@fixture",
        json!({"claudeSession": CLAUDE, "claudeStarted": true}),
        None,
    );
    seed(
        &home,
        "ses_header_link",
        &workspace,
        "codex-cli@fixture",
        json!({"codexThread": CODEX}),
        None,
    );
    let outside = temp.path().join("outside");
    fs::create_dir_all(&outside).unwrap();
    let records = [
        home.join("agents/sessions/ses_agent_link/agent.json"),
        home.join("agents/sessions/ses_header_link/session.json"),
    ];
    for record in records {
        let target = outside.join(record.file_name().unwrap());
        fs::rename(&record, &target).unwrap();
        std::os::unix::fs::symlink(&target, &record).unwrap();
    }
    let mut kept = claude_files(&project(&home, &workspace), CLAUDE);
    kept.push(rollout(&home, CODEX));
    let running = BoxProcess::start(&home);
    // The box can refuse the inconsistent record or remove its portable
    // conversation. In neither case did that record prove native ownership.
    for id in ["ses_agent_link", "ses_header_link"] {
        let reply = running.request_raw("DELETE", &format!("kuvo/sessions/{id}"));
        assert!(reply.starts_with("HTTP/1.1 "), "{reply}");
    }
    for file in kept {
        assert!(file.exists(), "removed {}", file.display());
    }
    assert!(outside.join("agent.json").is_file());
    assert!(outside.join("session.json").is_file());
}

/// The start of a text of `size` bytes, below 16 KB, in the SDK's records.
fn length(size: usize) -> Vec<u8> {
    match size {
        0..128 => vec![0x0a, size as u8],
        _ => vec![0x0a, size as u8 | 0x80, (size >> 7) as u8],
    }
}

fn until_gone(path: &Path) {
    for _ in 0..500 {
        if !path.exists() {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("left {}", path.display());
}

/// Grok Build keeps each conversation in a folder of its own, and output too long for it in the
/// user's own folder.
#[test]
fn deleting_a_grok_build_conversation_or_bot_leaves_nothing_of_it() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().canonicalize().unwrap().join("home");
    let tools = home.with_file_name("user").join(".cursor/projects/made-up/agent-tools");
    let workspace = home.join("project");
    let bot_home = home.join("bots/bot_fixture");
    fs::create_dir_all(&workspace).unwrap();
    fs::create_dir_all(bot_home.join("workspace")).unwrap();
    put(&bot_home.join("session"), "ses_bot");
    put(&bot_home.join("via"), "bridge");
    put(&bot_home.join("bot.json"), json!({"kuvo":1,"id":"bot_fixture","name":"Fixture","look":{"color":"sky","shape":"gem","face":"happy"}}).to_string());
    let grok = home.join("agents/cursor");
    let mut kept = std::collections::BTreeMap::new();
    for (id, output, bot) in [("ses_grok", CLAUDE, None), ("ses_bot", BOT, Some("bot_fixture")), ("ses_other", OTHER, None), ("ses_lost", CODEX, None)] {
        if id != "ses_lost" {
            let directory = if bot.is_some() { bot_home.join("workspace") } else { workspace.clone() };
            seed(&home, id, &directory, "cursor", json!({"cursorAgent": output, "cursorFolderAgent": output}), bot);
        }
        let output = tools.join(format!("{output}.txt"));
        put(&output, "long output");
        let folder = grok.join("sessions").join(id);
        // (The SDK's note of a file it wrote: its path, then its size.)
        let path = output.to_str().unwrap();
        let blob = STANDARD.encode([&length(path.len())[..], path.as_bytes(), b"\x10\x0b\x18\x01"].concat());
        put(&folder.join("store/checkpoints.ndjson"), format!("{}\n", json!({"dataBase64": blob})));
        put(&folder.join("data/projects/made-up/agent-transcripts/agent/subagents/other.jsonl"), "{}\n");
        kept.insert(id, (folder, output));
    }
    let yours = tools.join("55555555-5555-4555-8555-555555555555.txt");
    put(&yours, "the user's own");
    put(&grok.join("agents/agents.ndjson"), "{}\n");
    put(&grok.join("data/projects/made-up/agent-transcripts/agent/agent.jsonl"), "{}\n");
    put(&grok.join("auth.json"), "{}");

    let running = BoxProcess::start(&home);
    let gone = |id: &str| {
        let (folder, output) = &kept[id];
        until_gone(folder);
        assert!(!output.exists(), "left {}", output.display());
    };
    // A conversation that went before, and what all shared: they go by themselves.
    gone("ses_lost");
    until_gone(&grok.join("agents"));
    until_gone(&grok.join("data"));
    running.delete("kuvo/sessions/ses_grok");
    gone("ses_grok");
    running.delete("kuvo/bots/bot_fixture");
    gone("ses_bot");
    let (folder, output) = &kept["ses_other"];
    assert!(folder.join("store/checkpoints.ndjson").is_file() && output.is_file());
    assert!(yours.is_file() && grok.join("auth.json").is_file());
}
