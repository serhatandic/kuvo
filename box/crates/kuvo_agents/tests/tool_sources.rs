//! The computer's servers as its settings files have them, with your
//! sign-ins (OpenCode's taken from its database) and a stand-in for OpenCode's
//! API, and Kuvo's tools as an agent is given them.

use futures_util::{FutureExt, future::BoxFuture};
use http::Method;
use kuvo_agents::tool_relay::{
    AgentTools, EngineApi, ServerHost, ServerKind, SettingsServers, ToolPlaces, ToolRelay, sign_ins,
};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};

/// OpenCode's name for the `linear` server's sign-in (`mcp_` and the start of
/// the SHA-1 of its name, a NUL and its URL).
const LINEAR: &str = "mcp_0e309c5c6d08d88b";

#[derive(Default)]
struct Engine {
    running: Mutex<bool>,
    database: Mutex<Option<PathBuf>>,
    asked: Mutex<Vec<String>>,
    session: Mutex<Option<Value>>,
}

impl EngineApi for Engine {
    fn call<'a>(&'a self, method: Method, path: &'a str, _: Option<Value>, _: Duration) -> BoxFuture<'a, Result<Value, String>> {
        async move {
            self.asked.lock().unwrap().push(format!("{method} {path}"));
            if !*self.running.lock().unwrap() {
                return Err("OpenCode isn't running.".into());
            }
            if method == Method::GET && path.starts_with("/api/session/") {
                return self.session.lock().unwrap().clone().ok_or_else(|| "Unknown conversation.".into());
            }
            // Connecting it again renews the sign-in.
            if let Some(database) = &*self.database.lock().unwrap() {
                sign_in(database, "fresh", now_ms() + 3_600_000.0);
            }
            Ok(json!(true))
        }
        .boxed()
    }
}

fn now_ms() -> f64 {
    kuvo_store::now_ms() as f64
}

/// OpenCode's sign-in for `linear`, as it keeps it.
fn sign_in(database: &Path, access: &str, expires: f64) {
    let connection = rusqlite::Connection::open(database).unwrap();
    connection
        .execute_batch(
            "CREATE TABLE IF NOT EXISTS credential (id text PRIMARY KEY, integration_id text, label text NOT NULL, value text NOT NULL, connector_id text, method_id text, active integer, time_created integer NOT NULL, time_updated integer NOT NULL); DELETE FROM credential;",
        )
        .unwrap();
    let value = json!({"type":"oauth","access":access,"expires":expires}).to_string();
    for (id, integration, active) in [("old", LINEAR, 0), ("other", "mcp_0000000000000000", 1), ("now", LINEAR, 1)] {
        connection
            .execute(
                "INSERT INTO credential VALUES (?1, ?2, 'linear', ?3, NULL, NULL, ?4, 1, 1)",
                rusqlite::params![id, integration, if active == 1 && id == "now" { value.clone() } else { json!({"type":"oauth","access":"not this"}).to_string() }, active],
            )
            .unwrap();
    }
}

/// A machine's home: this computer's settings as the box hands them to
/// OpenCode, a project with its own, and OpenCode's database.
fn machine() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(home.path().join("box")).unwrap();
    std::fs::write(
        home.path().join("box/opencode.json"),
        json!({"mcp":{"servers":{
            "files":{"type":"local","command":["npx","files"],"environment":{"KEY":"k1","N":1},"timeout":{"execution":5000}},
            "linear":{"type":"remote","url":"https://linear.example/mcp"},
            "kuvo":{"type":"local","command":["kuvo"]},
            "kuvo-browser":{"type":"local","command":["kuvo"]},
            "off":{"type":"local","command":["x"],"enabled":false},
            "bad.name":{"type":"local","command":["x"]},
            "marketplace-left":{"type":"remote","url":"https://left.example"},
            "marketplace-kept":{"type":"remote","url":"https://kept.example","oauth":false},
        }}})
        .to_string(),
    )
    .unwrap();
    let folder = home.path().join("work/project");
    std::fs::create_dir_all(folder.join(".git")).unwrap();
    std::fs::write(
        folder.join("opencode.jsonc"),
        "{\n  // The folder's own.\n  \"mcp\": {\"servers\": {\"files\": {\"type\": \"local\", \"command\": [\"files-here\"], \"cwd\": \"relative\"},},},\n}",
    )
    .unwrap();
    std::fs::write(
        folder.join(".kuvo-marketplace.json"),
        json!({"request":"r","agent":"a","version":"1","apps":["kept"],"skills":[]}).to_string(),
    )
    .unwrap();
    let data = home.path().join("data/opencode");
    std::fs::create_dir_all(&data).unwrap();
    (home, folder, data.join("opencode.db"))
}

#[tokio::test]
async fn the_computers_servers_for_a_folder_reach_agents_while_opencode_isnt_running() {
    let (home, folder, database) = machine();
    sign_in(&database, "kept", now_ms() + 3_600_000.0);
    let engine = Arc::new(Engine::default());
    let host = SettingsServers::new(home.path().to_owned(), engine.clone());
    let found = host.servers("ses_one", &folder, false).await;
    assert_eq!(found.key, "files linear marketplace-kept");
    let names = found.servers.iter().map(|server| server.name.as_str()).collect::<Vec<_>>();
    assert_eq!(names, ["files", "linear", "marketplace-kept"]);
    // The computer's, whatever the folder has under that name.
    let ServerKind::Local { command, cwd, env } = &found.servers[0].kind else { panic!() };
    assert_eq!(command, &["npx", "files"].map(std::ffi::OsString::from));
    assert_eq!((cwd, env.len()), (&None, 1));
    assert_eq!(found.servers[0].timeout, Duration::from_secs(5));
    // Your sign-in, as OpenCode keeps it; a server that signs in no way has none.
    let ServerKind::Remote { headers, expires, .. } = &found.servers[1].kind else { panic!() };
    assert_eq!(headers, &[("Authorization".to_owned(), "Bearer kept".to_owned())]);
    assert!(expires.is_some_and(|at| at > SystemTime::now() + Duration::from_secs(3000)));
    let ServerKind::Remote { headers, .. } = &found.servers[2].kind else { panic!() };
    assert!(headers.is_empty());
    // OpenCode isn't asked, nor started.
    assert!(engine.asked.lock().unwrap().is_empty());
}

/// The person's yes to all the project brings.
fn yes(home: &std::path::Path, folder: &std::path::Path) {
    use kuvo_agents::project_starts::{Answer, answer, read};
    let answers: Vec<_> = read(home, folder, None).entries.into_iter().map(|entry| (entry.digest, Answer::Yes)).collect();
    answer(home, folder, None, &answers, now_ms() as i64).unwrap();
}

/// OpenCode's sign-in, taken by the box: one it can't refresh (no refresh token) is used until it
/// runs out, and OpenCode isn't asked to renew it, even while it runs (#991).
#[tokio::test]
async fn a_sign_in_opencode_made_is_used_until_it_runs_out_and_opencode_isnt_asked() {
    let (home, folder, database) = machine();
    sign_in(&database, "stale", now_ms() + 10_000.0);
    let engine = Arc::new(Engine::default());
    *engine.database.lock().unwrap() = Some(database.clone());
    *engine.running.lock().unwrap() = true;
    let host = SettingsServers::new(home.path().to_owned(), engine.clone());
    let found = host.servers("ses_one", &folder, true).await;
    let ServerKind::Remote { headers, expires, .. } = &found.servers[1].kind else { panic!() };
    assert_eq!(headers, &[("Authorization".to_owned(), "Bearer stale".to_owned())]);
    assert!(expires.is_some_and(|at| at < SystemTime::now() + Duration::from_secs(11)));
    assert!(engine.asked.lock().unwrap().is_empty(), "OpenCode was asked: {:?}", engine.asked.lock().unwrap());
    // Read again only every few seconds; the last known while a file can't be read.
    host.servers("ses_one", &folder, false).await;
    std::fs::write(folder.join("opencode.jsonc"), "{ not json").unwrap();
    assert_eq!(host.servers("ses_one", &folder, true).await.key, "files linear marketplace-kept");
}

#[tokio::test]
async fn opencodes_variables_in_the_settings_are_filled_in() {
    let (home, folder, _) = machine();
    std::fs::write(folder.join("token.txt"), " from a file\n").unwrap();
    std::fs::write(
        folder.join("opencode.json"),
        "{\"mcp\":{\"servers\":{\"docs\":{\"type\":\"remote\",\"url\":\"https://docs.example/mcp\",\"oauth\":false,\"headers\":{\"Authorization\":\"Bearer {file:token.txt}\",\"X-Unset\":\"[{env:KUVO_TEST_SURELY_UNSET}]\"}}}}}",
    )
    .unwrap();
    yes(home.path(), &folder);
    let host = SettingsServers::new(home.path().to_owned(), Arc::new(Engine::default()));
    let found = host.servers("ses_one", &folder, false).await;
    let docs = found.servers.iter().find(|server| server.name == "docs").expect("the folder's server");
    let ServerKind::Remote { headers, .. } = &docs.kind else { panic!() };
    assert_eq!(
        headers,
        &[("Authorization".to_owned(), "Bearer from a file".to_owned()), ("X-Unset".to_owned(), "[]".to_owned())]
    );
}

// Both readers resolve ~/ against the same user folder as the rest of the box.
// Run in a child so every test has a private HOME/USERPROFILE and no inherited Kuvo variables.
#[test]
fn tilde_server_settings_use_the_boxes_user_folder() {
    let root = tempfile::tempdir().unwrap();
    let mut child = std::process::Command::new(std::env::current_exe().unwrap());
    child.env_clear().current_dir(root.path());
    for name in ["SystemRoot", "WINDIR"] {
        if let Some(value) = std::env::var_os(name) {
            child.env(name, value);
        }
    }
    for name in ["HOME", "USERPROFILE", "TMPDIR", "TEMP", "TMP"] {
        child.env(name, root.path());
    }
    child.env("TEST_ROOT", root.path());
    let output = child
        .args(["--exact", "read_tilde_settings", "--ignored", "--nocapture"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    // The shared Windows resolver rejects a non-absolute profile instead of reading
    // a file relative to the process's current directory.
    #[cfg(windows)]
    {
        let output = child
            .env("USERPROFILE", "invalid-profile")
            .env("TEST_INVALID_PROFILE", "1")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[tokio::test]
#[ignore = "Private fixture child only"]
async fn read_tilde_settings() {
    let root = PathBuf::from(std::env::var_os("TEST_ROOT").unwrap());
    let folder = root.join("project");
    std::fs::create_dir_all(folder.join(".git")).unwrap();
    let invalid = std::env::var_os("TEST_INVALID_PROFILE").is_some();
    let personal = if invalid {
        root.join("invalid-profile")
    } else {
        root.clone()
    };
    std::fs::create_dir_all(&personal).unwrap();
    std::fs::write(personal.join("fictional-token"), "fixture-token").unwrap();
    let entry = json!({"type":"remote","url":"https://example.invalid/mcp","headers":{"X-Test":"{file:~/fictional-token}"},"oauth":false});
    std::fs::write(
        folder.join("opencode.json"),
        json!({"mcp":{"servers":{"fixture":entry}}}).to_string(),
    )
    .unwrap();
    std::fs::create_dir_all(root.join("box-home/box")).unwrap();
    yes(&root.join("box-home"), &folder);
    let host = SettingsServers::new(root.join("box-home"), Arc::new(Engine::default()));
    let found = host.servers("ses_one", &folder, true).await;
    let oauth = kuvo_agents::mcp_oauth::Settings::of(
        &json!({"oauth":{"clientId":"{file:~/fictional-token}"}}),
        &folder,
    );
    if invalid {
        assert!(
            found.servers.is_empty(),
            "an invalid profile read a relative file"
        );
        assert_eq!(oauth.client_id, None);
    } else {
        let [server] = found.servers.as_slice() else {
            panic!("the server wasn't found")
        };
        let ServerKind::Remote { headers, .. } = &server.kind else {
            panic!()
        };
        assert_eq!(headers, &[("X-Test".to_owned(), "fixture-token".to_owned())]);
        assert_eq!(oauth.client_id.as_deref(), Some("fixture-token"));
    }
}

#[tokio::test]
async fn a_server_that_turns_down_its_sign_in_is_connected_again_for_the_folder_and_the_engine() {
    let engine = Arc::new(Engine::default());
    *engine.running.lock().unwrap() = true;
    let host = SettingsServers::new(PathBuf::from("/nowhere"), engine.clone());
    host.reconnect("ses_one", &PathBuf::from("/work/a b"), "linear").await;
    assert_eq!(
        *engine.asked.lock().unwrap(),
        [
            "POST /api/experimental/mcp/linear/connect?location%5Bdirectory%5D=%2Fwork%2Fa%20b",
            "POST /api/experimental/mcp/linear/connect",
        ]
    );
}

/// A server you sign in to that turned its sign-in down for an agent wants signing in (Your Servers
/// offers it, #5310) until you sign in again;
/// one with its own key doesn't.
#[tokio::test]
async fn a_server_that_turns_down_its_sign_in_wants_one_until_you_sign_in_again() {
    let (home, folder, _) = machine();
    let host = SettingsServers::new(home.path().to_owned(), Arc::new(Engine::default()));
    host.servers("ses_one", &folder, false).await;
    assert_eq!(sign_ins::integration_id("linear", "https://linear.example/mcp"), LINEAR);
    assert!(!sign_ins::wants_sign_in(home.path(), LINEAR, "https://linear.example/mcp"));
    host.reconnect("ses_one", &folder, "linear").await;
    host.reconnect("ses_one", &folder, "marketplace-kept").await;
    assert!(sign_ins::wants_sign_in(home.path(), LINEAR, "https://linear.example/mcp"));
    assert_eq!(sign_ins::turned_down(home.path()).keys().collect::<Vec<_>>(), [LINEAR], "only one you sign in to through OpenCode");
    // Signed in since: it doesn't any more.
    use kuvo_agents::mcp_oauth::store::{FileStore, Grant, SignInStore};
    let grant = Grant { server: "https://linear.example/mcp".into(), access: "new".into(), signed_at: now_ms() as u64 + 1, ..Grant::default() };
    FileStore::new(home.path()).put(LINEAR, &grant).unwrap();
    assert!(!sign_ins::wants_sign_in(home.path(), LINEAR, "https://linear.example/mcp"));
}

#[tokio::test]
async fn kuvo_codes_tools_as_an_agent_is_given_them() {
    let places = Arc::new(ToolPlaces::default());
    let home = tempfile::tempdir().unwrap();
    let run = home.path().join("run");
    std::fs::create_dir_all(run.join("agents")).unwrap();
    std::fs::write(run.join("socket.key"), "ab".repeat(32)).unwrap();
    let relay = ToolRelay::new(run.join("agents/relay.json"), places.clone()).unwrap();
    assert!(relay.agent_tools("ses_one", 1, false).await.unwrap().is_none());
    // On a computer: the program its engine's settings name.
    // (Settings an older box wrote name the server as it was then.)
    places.set_program_settings(Some(
        &json!({"mcp":{"servers":{"kuvo-browser":{"command":["/opt/older","mcp"]}}}}).to_string(),
    ));
    let Some(AgentTools { command, .. }) = relay.agent_tools("ses_one", 1, false).await.unwrap() else {
        panic!("the older program");
    };
    assert_eq!(command, PathBuf::from("/opt/older"));
    places.set_program_settings(Some(
        &json!({"mcp":{"servers":{"kuvo":{"command":["/opt/kuvo","mcp"],"environment":{"A":"1"},"timeout":{"execution":5000}}}}}).to_string(),
    ));
    let Some(AgentTools { command, args, env, timeout, .. }) = relay.agent_tools("ses_one", 1, false).await.unwrap() else {
        panic!("the program");
    };
    assert_eq!((command, args), (PathBuf::from("/opt/kuvo"), vec!["mcp".into()]));
    assert_eq!(env.get(std::ffi::OsStr::new("KUVO_SESSION")).unwrap(), "ses_one");
    assert_eq!(env.get(std::ffi::OsStr::new("A")).unwrap(), "1");
    assert_eq!(timeout, Duration::from_secs(5));
    // In the sandbox: the forwarder, which waits for the relay at its socket, with the
    // conversation's key.
    relay.set_forwarder(Some(PathBuf::from("/opt/kuvo-box")));
    let Some(AgentTools { command, args, env, timeout, .. }) = relay.agent_tools("ses_one", 1, true).await.unwrap() else {
        panic!("the forwarder");
    };
    assert_eq!((command, args), (PathBuf::from("/opt/kuvo-box"), vec!["mcp".into()]));
    let given = |name: &str| env.get(std::ffi::OsStr::new(name)).map(|value| value.to_str().unwrap());
    if cfg!(unix) {
        assert_eq!(given("KUVO_TOOL_SOCKET"), run.join("agents/tools.sock").to_str());
    } else {
        assert!(given("KUVO_TOOL_SOCKET").unwrap().starts_with(r"\\.\pipe\kuvo-"));
    }
    assert_eq!(given("KUVO_TOOL_RELAY"), None);
    assert_eq!(given("KUVO_TOOL_RELAY_KEY"), Some(format!("Bearer {}", relay.hold("ses_one", 1).await.unwrap()).as_str()));
    assert_eq!(env.get(std::ffi::OsStr::new("KUVO_TOOL_TIMEOUT")).unwrap(), "5000");
    assert_eq!(timeout, Duration::from_secs(85));
    relay.shutdown().await;
}

#[tokio::test]
async fn a_missing_credential_file_never_becomes_an_empty_credential() {
    let (home, folder, _) = machine();
    std::fs::write(
        folder.join("opencode.json"),
        r#"{"mcp":{"servers":{"docs":{"type":"remote","url":"https://docs.example/mcp","oauth":false,"headers":{"Authorization":"Bearer {file:missing-token}"}}}}}"#,
    ).unwrap();
    yes(home.path(), &folder);
    let host = SettingsServers::new(home.path().to_owned(), Arc::new(Engine::default()));
    assert!(host.servers("ses_one", &folder, true).await.servers.is_empty());
    std::fs::write(folder.join("missing-token"), "readable-token").unwrap();
    // (What a file it names has is part of what the yes was to.)
    yes(home.path(), &folder);
    let found = host.servers("ses_one", &folder, true).await;
    let docs = found.servers.iter().find(|server| server.name == "docs").unwrap();
    let ServerKind::Remote { headers, .. } = &docs.kind else { panic!() };
    assert_eq!(headers, &[("Authorization".to_owned(), "Bearer readable-token".to_owned())]);
}

#[tokio::test]
async fn the_shared_opencode_tool_connection_resolves_the_native_sessions_integration_scope() {
    let (home, folder, _) = machine();
    let index = home.path().join("box/marketplace/mcp-tools-v1.json");
    std::fs::create_dir_all(index.parent().unwrap()).unwrap();
    std::fs::write(&index, json!({
        "marketplace-kept":{"type":"remote","url":"http://127.0.0.1:1/marketplace/mcp/kept","oauth":false},
        "marketplace-left":{"type":"remote","url":"http://127.0.0.1:1/marketplace/mcp/left","oauth":false}
    }).to_string()).unwrap();
    let engine = Arc::new(Engine::default());
    *engine.running.lock().unwrap() = true;
    *engine.session.lock().unwrap() = Some(json!({"data":{"id":"ses_native","location":{"directory":folder}}}));
    let host = SettingsServers::new(home.path().to_owned(), engine.clone());
    let resolved = host.integration_directory("ses_native", true).await.unwrap();
    assert_eq!(resolved, folder);
    assert_eq!(host.integrations(&resolved).await.key, "marketplace-kept");
    assert_eq!(*engine.asked.lock().unwrap(), vec!["GET /api/session/ses%5Fnative"]);
    assert!(host.integration_directory("ses_unknown", true).await.is_none(), "another conversation's scope is not used");
    *engine.session.lock().unwrap() = Some(json!({"data":{"id":"ses_native","location":{"directory":"relative"}}}));
    assert!(host.integration_directory("ses_native", true).await.is_none(), "unresolved folders cannot open the scope");
}

#[tokio::test]
async fn a_subagents_long_answers_are_its_conversations() {
    let (home, folder, _) = machine();
    let engine = Arc::new(Engine::default());
    *engine.running.lock().unwrap() = true;
    *engine.session.lock().unwrap() = Some(json!({"data":{"id":"ses_child","parentID":"ses_parent","location":{"directory":folder}}}));
    let host = SettingsServers::new(home.path().to_owned(), engine);
    assert_eq!(host.conversation("ses_child").await.as_deref(), Some("ses_parent"));
    assert_eq!(host.conversation("ses_unknown").await, None);
}
