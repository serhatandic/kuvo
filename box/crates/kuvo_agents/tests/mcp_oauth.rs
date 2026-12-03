//! The box signs in to MCP servers on the web itself (#991): against a stand-in server that you
//! sign in to (`protocol/conformance/oauth-mcp.mjs`), it finds the server's sign-in, registers
//! itself, sends the browser to the page with PKCE, exchanges the code, keeps the tokens in its own
//! store and refreshes them there; every agent reaches the server through the tools relay with the
//! token. A sign-in OpenCode made before is taken from its database (a stand-in one) once. OpenCode
//! is never asked: the stand-in for its API counts every call.

use futures_util::{FutureExt, future::BoxFuture};
use http::Method;
use kuvo_agents::{
    mcp_oauth::{Access, FileStore, McpSignIns, Settings, SignInStore},
    tool_relay::{EngineApi, ServerHost, ServerKind, SettingsServers, ToolPlaces, ToolRelay, sign_ins},
};
use serde_json::{Value, json};
use std::{
    io::BufRead,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// OpenCode's API: never to be called for a sign-in.
#[derive(Default)]
struct OpenCode {
    asked: Mutex<Vec<String>>,
}

impl EngineApi for OpenCode {
    fn call<'a>(&'a self, method: Method, path: &'a str, _: Option<Value>, _: Duration) -> BoxFuture<'a, Result<Value, String>> {
        async move {
            self.asked.lock().unwrap().push(format!("{method} {path}"));
            Err("OpenCode isn't running.".into())
        }
        .boxed()
    }
}

/// The stand-in server on the web, stopped with the test.
struct StandIn {
    child: std::process::Child,
    url: String,
    origin: String,
    http: reqwest::Client,
}

impl StandIn {
    fn start() -> Self {
        let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../protocol/conformance/oauth-mcp.mjs");
        let mut child = std::process::Command::new("node")
            .arg(script)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .expect("node runs the stand-in server");
        let mut line = String::new();
        std::io::BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).unwrap();
        let said: Value = serde_json::from_str(&line).unwrap_or_else(|_| panic!("the stand-in said {line:?}"));
        let http = reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).build().unwrap();
        StandIn { url: said["url"].as_str().unwrap().into(), origin: said["origin"].as_str().unwrap().into(), child, http }
    }

    /// The browser on the sign-in page: signed in, the code it's sent back with.
    async fn browse(&self, page: &str, state: &str) -> String {
        let answer = self.http.get(page).send().await.unwrap();
        assert_eq!(answer.status(), 302, "its sign-in page");
        let back = url::Url::parse(answer.headers()["location"].to_str().unwrap()).unwrap();
        let query = |name: &str| back.query_pairs().find(|(key, _)| key == name).map(|(_, value)| value.into_owned());
        assert_eq!(query("state").as_deref(), Some(state));
        query("code").expect("a code")
    }

    async fn read(&self, what: &str) -> Vec<Value> {
        self.http.get(format!("{}/{what}", self.origin)).send().await.unwrap().json().await.unwrap()
    }

    async fn post(&self, what: &str) {
        self.http.post(format!("{}/{what}", self.origin)).send().await.unwrap();
    }
}

impl Drop for StandIn {
    fn drop(&mut self) {
        drop(self.child.stdin.take());
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64
}

/// A computer whose settings have the stand-in as `tracker`, and a project folder.
fn computer(server: &StandIn) -> (tempfile::TempDir, PathBuf, String) {
    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(home.path().join("box")).unwrap();
    std::fs::write(home.path().join("box/opencode.json"), json!({"mcp":{"servers":{"tracker":{"type":"remote","url":server.url}}}}).to_string()).unwrap();
    let folder = home.path().join("work/project");
    std::fs::create_dir_all(&folder).unwrap();
    let integration = sign_ins::integration_id("tracker", &server.url);
    (home, folder, integration)
}

/// Signed in, as Your Servers does it: the page, the browser, the code; whether the server takes it.
async fn sign_in(sign_ins: &Arc<McpSignIns>, server: &StandIn, integration: &str) -> Option<bool> {
    let pending = sign_ins.begin(&server.url, "http://127.0.0.1:9/callback", &Settings::default()).await.expect("its sign-in starts");
    let code = server.browse(&pending.page, &pending.state).await;
    sign_ins.finish(integration, &pending, &code).await.expect("signed in");
    sign_ins.takes(integration, &server.url).await
}

/// The token the relay adds to `tracker`'s calls for the folder.
async fn token(host: &SettingsServers, folder: &Path) -> Option<String> {
    let found = host.servers(folder, true).await;
    let tracker = found.servers.iter().find(|server| server.name == "tracker")?;
    let ServerKind::Remote { headers, .. } = &tracker.kind else { panic!("a server on the web") };
    headers.iter().find(|(name, _)| name == "Authorization").map(|(_, value)| value.clone())
}

/// The stored sign-in, its time changed: as if it ran out.
fn runs_out(home: &Path, integration: &str) {
    let store = FileStore::new(home);
    let mut grant = store.get(integration).unwrap().expect("a sign-in");
    grant.expires = Some(now_ms() - 1000);
    store.put(integration, &grant).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn the_box_signs_in_itself_and_an_agent_reaches_the_server_with_its_token_through_the_relay() {
    let server = StandIn::start();
    let (home, folder, integration) = computer(&server);
    let sign_ins = McpSignIns::for_home(home.path());
    let pending = sign_ins.begin(&server.url, "http://127.0.0.1:9/callback", &Settings::default()).await.expect("its sign-in starts");
    // Discovery, then a client registered for the return.
    let asked = server.read("asked").await;
    for step in ["POST /mcp", "GET /.well-known/oauth-protected-resource", "GET /.well-known/oauth-authorization-server", "POST /register"] {
        assert!(asked.contains(&json!(step)), "{step} in {asked:?}");
    }
    let registrations = server.read("registrations").await;
    assert_eq!(registrations.len(), 1);
    assert_eq!(registrations[0]["client_name"], "Kuvo");
    assert_eq!(registrations[0]["client_uri"], "https://www.kuvo.run/");
    assert_eq!(registrations[0]["logo_uri"], "https://www.kuvo.run/code/icon.png");
    let page = url::Url::parse(&pending.page).unwrap();
    let query = |name: &str| page.query_pairs().find(|(key, _)| key == name).map(|(_, value)| value.into_owned());
    assert_eq!(query("code_challenge_method").as_deref(), Some("S256"));
    assert_eq!(query("redirect_uri").as_deref(), Some("http://127.0.0.1:9/callback"));
    assert_eq!(query("resource").as_deref(), Some(server.url.as_str()));
    assert_eq!(query("client_id").as_deref(), Some("client-1"));
    let code = server.browse(&pending.page, &pending.state).await;
    // (The stand-in checks the verifier against the challenge.)
    assert_eq!(sign_ins.finish(&integration, &pending, &code).await, Ok(()));
    assert_eq!(sign_ins.takes(&integration, &server.url).await, Some(true), "its tools listed with it");
    let initializers = server.read("initializers").await;
    assert!(initializers.len() >= 2, "discovery and the signed-in check: {initializers:?}");
    assert!(initializers.iter().all(|info| info["name"] == "Kuvo"), "{initializers:?}");
    assert_eq!(server.read("tokens").await, [json!("authorization_code")]);
    assert!(sign_ins::signed_in_at(home.path(), &integration, &server.url).is_some());

    // An agent's calls, through the relay, carry it.
    let opencode = Arc::new(OpenCode::default());
    let host = Arc::new(SettingsServers::new(home.path().to_owned(), opencode.clone()));
    let bearer = token(&host, &folder).await.expect("the relay adds the sign-in");
    let relay = ToolRelay::with_host(None, Arc::new(ToolPlaces::default()), host.clone()).unwrap();
    let found = relay.computer_servers(&folder).await;
    let relayed = relay.relayed_servers("ses_one", 1, &folder, &found, false).await.unwrap();
    let tracker = relayed.iter().find(|server| server.name == "tracker").unwrap();
    let agent = reqwest::Client::builder().no_proxy().build().unwrap();
    let call = |body: Value, session: Option<String>| {
        let mut request = agent
            .post(&tracker.url)
            .header("Authorization", &tracker.authorization)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json, text/event-stream");
        if let Some(session) = session {
            request = request.header("mcp-session-id", session);
        }
        request.body(body.to_string()).send()
    };
    let started = call(json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}), None).await.unwrap();
    assert_eq!(started.status(), 200);
    let session = started.headers().get("mcp-session-id").map(|value| value.to_str().unwrap().to_owned());
    assert_ne!(session.as_deref().map(|session| session.starts_with("unavailable-")), Some(true), "the relay reached the server itself");
    let listed: Value = call(json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}), session).await.unwrap().json().await.unwrap();
    assert_eq!(listed["result"]["tools"][0]["name"], "list_zones");
    let calls = server.read("calls").await;
    assert!(calls.iter().filter(|call| call["method"] == "tools/list").all(|call| call["authorization"] == bearer), "{calls:?}");
    relay.shutdown().await;
    assert_eq!(*opencode.asked.lock().unwrap(), Vec::<String>::new(), "OpenCode was never asked");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_token_that_runs_out_is_refreshed_once_however_many_agents_ask() {
    let server = StandIn::start();
    let (home, folder, integration) = computer(&server);
    let sign_ins = McpSignIns::for_home(home.path());
    sign_in(&sign_ins, &server, &integration).await;
    let opencode = Arc::new(OpenCode::default());
    let host = SettingsServers::new(home.path().to_owned(), opencode.clone());
    let before = token(&host, &folder).await.unwrap();
    server.post("expire").await;
    runs_out(home.path(), &integration);
    let asks = (0..4).map(|_| sign_ins.access(&integration, &server.url, false)).collect::<Vec<_>>();
    let answers = futures_util::future::join_all(asks).await;
    let Access::Token { access, expires } = &answers[0] else { panic!("refreshed: {:?}", answers[0]) };
    assert!(answers.iter().all(|answer| answer == &answers[0]), "{answers:?}");
    assert!(expires.is_some_and(|expires| expires > now_ms() + 3_000_000));
    assert_eq!(server.read("tokens").await, [json!("authorization_code"), json!("refresh_token")], "refreshed once");
    let after = token(&host, &folder).await.unwrap();
    assert_eq!(after, format!("Bearer {access}"));
    assert_ne!(after, before);
    assert_eq!(*opencode.asked.lock().unwrap(), Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_turns_down_its_token_is_refreshed_and_one_whose_refresh_is_refused_wants_signing_in() {
    let server = StandIn::start();
    let (home, folder, integration) = computer(&server);
    let sign_ins = McpSignIns::for_home(home.path());
    sign_in(&sign_ins, &server, &integration).await;
    let opencode = Arc::new(OpenCode::default());
    let host = SettingsServers::new(home.path().to_owned(), opencode.clone());
    token(&host, &folder).await.unwrap();
    // Turned down before its time (revoked): the relay asks the host again, which refreshes it.
    server.post("expire").await;
    host.reconnect(&folder, "tracker").await;
    assert!(!sign_ins::wants_sign_in(home.path(), &integration, &server.url));
    assert_eq!(server.read("tokens").await.len(), 2);
    // Its refresh refused too: Sign In, and no token for agents.
    server.post("expire-refresh").await;
    host.reconnect(&folder, "tracker").await;
    assert!(sign_ins::wants_sign_in(home.path(), &integration, &server.url));
    assert_eq!(sign_ins.access(&integration, &server.url, false).await, Access::Refused);
    assert_eq!(token(&host, &folder).await, None);
    // Signed in again: it doesn't.
    tokio::time::sleep(Duration::from_millis(5)).await;
    assert_eq!(sign_in(&sign_ins, &server, &integration).await, Some(true));
    assert!(!sign_ins::wants_sign_in(home.path(), &integration, &server.url));
    assert!(token(&host, &folder).await.is_some());
    let here = format!("POST /api/experimental/mcp/tracker/connect?location%5Bdirectory%5D={}", percent_encoding::utf8_percent_encode(&folder.to_string_lossy(), percent_encoding::NON_ALPHANUMERIC));
    let everywhere = "POST /api/experimental/mcp/tracker/connect".to_owned();
    // (OpenCode's own copy is connected again only where it already runs; it's never asked to sign in.)
    assert_eq!(*opencode.asked.lock().unwrap(), [here.clone(), everywhere.clone(), here, everywhere]);
}

/// OpenCode's credential as it keeps an MCP server's sign-in.
fn opencode_signed_in(home: &Path, integration: &str, value: &Value, updated: u64) {
    let data = home.join("data/opencode");
    std::fs::create_dir_all(&data).unwrap();
    let connection = rusqlite::Connection::open(data.join("opencode.db")).unwrap();
    connection
        .execute_batch("CREATE TABLE IF NOT EXISTS credential (id text PRIMARY KEY, integration_id text, label text NOT NULL, value text NOT NULL, connector_id text, method_id text, active integer, time_created integer NOT NULL, time_updated integer NOT NULL); DELETE FROM credential;")
        .unwrap();
    connection
        .execute("INSERT INTO credential VALUES ('crd_1', ?1, 'tracker', ?2, NULL, 'oauth', 1, 1, ?3)", rusqlite::params![integration, value.to_string(), updated as i64])
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sign_in_opencode_made_is_taken_once_and_refreshed_by_the_box() {
    let server = StandIn::start();
    let (home, folder, integration) = computer(&server);
    // OpenCode signed in before (here, a sign-in made elsewhere and kept as OpenCode keeps it), and
    // its token has run out since.
    let elsewhere = tempfile::tempdir().unwrap();
    let theirs = McpSignIns::for_home(elsewhere.path());
    sign_in(&theirs, &server, &integration).await;
    let made = FileStore::new(elsewhere.path()).get(&integration).unwrap().unwrap();
    let client = made.client.clone().unwrap();
    let value = json!({"type":"oauth","methodID":"oauth","access":made.access,"refresh":made.refresh,"expires":now_ms() - 1000,
        "metadata":{"serverUrl":server.url,"tokenType":"Bearer","client":{"client_id":client.id,"redirect_uris":["http://127.0.0.1/callback"]}}});
    opencode_signed_in(home.path(), &integration, &value, now_ms() - 60_000);
    server.post("expire").await;

    let opencode = Arc::new(OpenCode::default());
    let host = SettingsServers::new(home.path().to_owned(), opencode.clone());
    let bearer = token(&host, &folder).await.expect("OpenCode's sign-in, taken and refreshed");
    assert_ne!(bearer, format!("Bearer {}", made.access));
    assert_eq!(server.read("tokens").await.last(), Some(&json!("refresh_token")));
    let kept = FileStore::new(home.path()).get(&integration).unwrap().unwrap();
    assert_eq!(format!("Bearer {}", kept.access), bearer);
    assert!(kept.from_open_code.is_some() && kept.token_endpoint.is_some(), "{kept:?}");
    // Taken once: OpenCode's older sign-in isn't taken again.
    assert_eq!(token(&host, &folder).await, Some(bearer.clone()));
    assert!(!sign_ins::wants_sign_in(home.path(), &integration, &server.url));
    // Removed: its tokens go, and OpenCode's aren't taken again.
    McpSignIns::for_home(home.path()).forget(&integration, &server.url).await;
    assert!(!FileStore::new(home.path()).get(&integration).unwrap().unwrap().usable());
    assert!(!std::fs::read_to_string(home.path().join("keys/mcp-oauth.json")).unwrap().contains(&kept.access));
    assert_eq!(token(&host, &folder).await, None);
    assert_eq!(*opencode.asked.lock().unwrap(), Vec::<String>::new(), "OpenCode was never asked");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_answers_without_a_sign_in_or_cant_be_reached_asks_for_none() {
    // (The stand-in's own sign-in page answers without one.)
    let server = StandIn::start();
    let home = tempfile::tempdir().unwrap();
    let sign_ins = McpSignIns::for_home(home.path());
    let calls = format!("{}/calls", server.origin);
    let answer = sign_ins.begin(&calls, "http://127.0.0.1:9/callback", &Settings::default()).await;
    assert_eq!(answer.err(), Some(kuvo_agents::mcp_oauth::OAuthError::NotAsked));
    // Nor one that can't be reached.
    let down = sign_ins.begin("http://127.0.0.1:1/mcp", "http://127.0.0.1:9/callback", &Settings::default()).await;
    assert_eq!(down.err(), Some(kuvo_agents::mcp_oauth::OAuthError::NotAsked));
}
