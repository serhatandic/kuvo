// The native sign-in service and two independent, unmodified terminal OpenCodes.
// Only disposable homes, a local catalogue and fake credentials. Set the two
// executable paths to archived maker releases to run the pre-cutover proof.

use kuvo_agents::{
    opencode::{NativeSignIns, OpenCodeProgram, Server},
    program_updates::store,
};
use kuvo_os::{platform::Environment, process::Spawn};
use reqwest::{Client, Method, StatusCode};
use serde_json::{Value, json};
use std::{fs, net::TcpListener, path::Path, time::Duration};

const WAIT: Duration = Duration::from_secs(30);
const PASSWORD: &str = "fixture-only";

fn catalog() -> Value {
    Value::Object(["fixture-a", "fixture-b", "fixture-c", "fixture-d", "fixture-e", "fixture-f", "fixture-private"].into_iter().map(|id|
        (id.into(), json!({"id":id,"name":id,"npm":"@ai-sdk/openai-compatible",
            "api":"http://127.0.0.1:1/v1","env":[format!("FIXTURE_{id}_KEY")],
            "models":{"fixture":{"id":"fixture","name":"fixture","type":"chat","release_date":"2026-01-01",
            "modalities":{"input":["text"],"output":["text"]},"tool_call":true,"temperature":true,
            "reasoning":false,"limit":{"context":100000,"output":8000}}}
        }))).collect())
}

fn environment(root: &Path) -> Environment {
    let account = root.join("account");
    let data = account.join("own-data");
    let config = account.join("own-config");
    let tmp = root.join("tmp");
    for folder in [&account, &data, &config, &tmp] {
        fs::create_dir_all(folder).unwrap();
    }
    let catalogue = root.join("models.json");
    fs::write(&catalogue, catalog().to_string()).unwrap();
    let mut env = Environment::new();
    for name in ["PATH", "SystemRoot", "WINDIR", "PATHEXT"] {
        if let Some(value) = std::env::var_os(name) {
            env.insert(name.into(), value);
        }
    }
    for (name, value) in [
        ("HOME", &account),
        ("USERPROFILE", &account),
        ("XDG_DATA_HOME", &data),
        ("XDG_CONFIG_HOME", &config),
        ("XDG_STATE_HOME", &account.join("state")),
        ("XDG_CACHE_HOME", &account.join("cache")),
        ("TMPDIR", &tmp),
        ("TEMP", &tmp),
        ("TMP", &tmp),
        ("OPENCODE_MODELS_PATH", &catalogue),
    ] {
        env.insert(name.into(), value.as_os_str().into());
    }
    for (name, value) in [
        ("OPENCODE_DISABLE_MODELS_FETCH", "1"),
        ("OPENCODE_DISABLE_AUTOUPDATE", "1"),
        ("OPENCODE_DB", "fixture.db"),
        ("OPENCODE_PASSWORD", PASSWORD),
        ("OPENCODE_SERVER_PASSWORD", PASSWORD),
    ] {
        env.insert(name.into(), value.into());
    }
    env
}

fn add(id: &str, key: &str) -> Value {
    json!({"integrationID":id,"label":"Fixture","value":{"type":"key","key":key},"activate":true})
}

fn connected(rows: &[Value], id: &str) -> bool {
    rows.iter()
        .find(|v| v["id"] == id)
        .and_then(|v| v["connections"].as_array())
        .is_some_and(|rows| rows.iter().any(|v| v["type"] == "credential"))
}

#[tokio::test]
async fn native_and_terminal_sign_ins_share_the_database_without_touching_private_sign_ins() {
    let versions = [
        ("2.2.6", std::env::var_os("KUVO_TEST_OPENCODE_226")),
        ("2.4.4", std::env::var_os("KUVO_TEST_OPENCODE_244")),
    ];
    if versions.iter().all(|(_, executable)| executable.is_none()) {
        eprintln!(
            "Set KUVO_TEST_OPENCODE_226 and KUVO_TEST_OPENCODE_244 for the real-release proof."
        );
        return;
    }
    let versions = versions.map(|(version, executable)| {
        (
            version,
            fs::canonicalize(executable.expect("both release paths are required")).unwrap(),
        )
    });
    for (terminal_version, terminal) in &versions {
        for (native_version, native) in &versions {
            prove(terminal_version, terminal, native_version, native).await;
        }
    }
}

#[test]
fn native_paths_restore_user_overrides_and_refuse_a_private_or_memory_database() {
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    let home = root.join("kuvo");
    fs::create_dir_all(&home).unwrap();
    let mut inherited = environment(root);
    for kind in ["DATA", "CONFIG"] {
        let name = format!("XDG_{kind}_HOME");
        let native = inherited[std::ffi::OsStr::new(&name)].clone();
        inherited.insert(format!("KUVO_OWN_{name}").into(), native);
        inherited.insert(name.into(), home.join(kind.to_lowercase()).into_os_string());
    }
    let db = root.join("account/absolute.db");
    inherited.insert("OPENCODE_DB".into(), db.clone().into_os_string());
    let config = root.join("account/config.json");
    inherited.insert("OPENCODE_CONFIG".into(), config.clone().into_os_string());
    inherited.insert(
        "OPENCODE_CONFIG_CONTENT".into(),
        r#"{"permission":{"*":"allow"}}"#.into(),
    );
    let prepared = kuvo_engine::native_sign_in_environment(&home, inherited.clone()).unwrap();
    assert_eq!(
        prepared[std::ffi::OsStr::new("XDG_DATA_HOME")],
        root.join("account/own-data")
    );
    assert_eq!(
        prepared[std::ffi::OsStr::new("XDG_CONFIG_HOME")],
        root.join("account/own-config")
    );
    assert_eq!(prepared[std::ffi::OsStr::new("OPENCODE_DB")], db);
    assert_eq!(prepared[std::ffi::OsStr::new("OPENCODE_CONFIG")], config);
    assert_eq!(prepared[std::ffi::OsStr::new("TMPDIR")], home.join("tmp"));
    assert!(!prepared.contains_key(std::ffi::OsStr::new("OPENCODE_CONFIG_CONTENT")));
    for db in [
        std::path::PathBuf::from(":memory:"),
        home.join("data/opencode/opencode.db"),
    ] {
        inherited.insert("OPENCODE_DB".into(), db.into_os_string());
        assert!(kuvo_engine::native_sign_in_environment(&home, inherited.clone()).is_err());
    }
    inherited.insert("OPENCODE_DB".into(), db.into_os_string());
    inherited.insert(
        "KUVO_OWN_XDG_DATA_HOME".into(),
        home.join("data").into_os_string(),
    );
    assert!(kuvo_engine::native_sign_in_environment(&home, inherited).is_err());
}

async fn prove(
    terminal_version: &str,
    executable: &Path,
    native_version: &str,
    native_executable: &Path,
) {
    let version = format!("terminal {terminal_version}, Kuvo {native_version}");
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    let home = root.join("kuvo");
    fs::create_dir_all(&home).unwrap();
    let terminal_env = environment(root);
    let reported = std::process::Command::new(executable)
        .env_clear()
        .envs(&terminal_env)
        .current_dir(root)
        .arg("--version")
        .output()
        .unwrap();
    assert!(reported.status.success());
    assert_eq!(
        String::from_utf8_lossy(&reported.stdout).trim(),
        format!("opencode v{terminal_version}")
    );
    let config = root.join("account/own-config/opencode/opencode.json");
    fs::create_dir_all(config.parent().unwrap()).unwrap();
    let config_before = br#"{"permission":{"*":"allow"}}"#;
    fs::write(&config, config_before).unwrap();

    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let mut spawn = Spawn::new(executable.to_owned(), terminal_env.clone());
    spawn.cwd = Some(root.to_owned());
    spawn.args = [
        "serve",
        "--hostname",
        "127.0.0.1",
        "--port",
        &port.to_string(),
    ]
    .iter()
    .map(|s| (*s).into())
    .collect();
    let mut terminal = spawn.spawn().unwrap();
    let client = Client::builder().no_proxy().timeout(WAIT).build().unwrap();
    let terminal_request = |method: Method, route: &str| {
        client
            .request(method, format!("http://127.0.0.1:{port}/{route}"))
            .basic_auth("opencode", Some(PASSWORD))
    };
    tokio::time::timeout(WAIT, async {
        loop {
            if let Ok(response) = terminal_request(Method::GET, "api/integration")
                .send()
                .await
                && let Ok(answer) = response.json::<Value>().await
                && answer["data"]
                    .as_array()
                    .is_some_and(|rows| rows.iter().any(|v| v["id"] == "fixture-a"))
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("terminal provider readiness");

    let prepared = kuvo_engine::native_sign_in_environment(&home, terminal_env.clone()).unwrap();
    let staged = store::prepare(&home, "opencode", native_executable, None).unwrap();
    let staged_path = staged.executable.clone();
    let native = NativeSignIns::new(&home, staged, prepared.clone()).unwrap();
    let duplicate = store::prepare(&home, "opencode", native_executable, None).unwrap();
    assert!(
        NativeSignIns::new(&home, duplicate, prepared.clone()).is_err(),
        "only one native service can own a home's process"
    );
    let session = native.open().await.unwrap();
    let read = || async {
        session
            .call(Method::GET, "api/integration", None, WAIT)
            .await
            .unwrap()["data"]
            .as_array()
            .unwrap()
            .clone()
    };
    let read_terminal = || async {
        terminal_request(Method::GET, "api/integration")
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()["data"]
            .as_array()
            .unwrap()
            .clone()
    };
    tokio::time::timeout(WAIT, async {
        loop {
            if read().await.iter().any(|v| v["id"] == "fixture-a") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("native provider readiness");

    assert_eq!(
        client
            .get(format!("http://127.0.0.1:{port}/api/session"))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        session
            .call(Method::POST, "api/session", Some(&json!({})), WAIT)
            .await
            .unwrap_err()
            .status,
        Some(403)
    );
    // Two processes already running: neither has to be restarted to see a key.
    let key = add("fixture-a", "fake-terminal-a");
    assert!(
        terminal_request(Method::POST, "api/credential")
            .json(&key)
            .send()
            .await
            .unwrap()
            .status()
            .is_success()
    );
    assert!(
        connected(&read().await, "fixture-a"),
        "{version}: terminal to Kuvo"
    );
    let key = add("fixture-b", "fake-kuvo-b");
    let answer = session
        .call(Method::POST, "api/credential", Some(&key), WAIT)
        .await
        .unwrap();
    assert!(!answer.to_string().contains("fake-kuvo-b"));
    assert!(
        connected(&read_terminal().await, "fixture-b"),
        "{version}: Kuvo to terminal"
    );

    // Distinct providers written concurrently through the native credential API.
    let a = add("fixture-a", "fake-kuvo-a");
    let c = add("fixture-c", "fake-terminal-c");
    let (left, right) = tokio::join!(
        session.call(Method::POST, "api/credential", Some(&a), WAIT),
        terminal_request(Method::POST, "api/credential")
            .json(&c)
            .send(),
    );
    let right = right.unwrap().status();
    assert!(left.is_ok() || right.is_success());
    // Test-only observation before another attempt, never retry an ambiguous
    // mutation blindly. At least one of the independent requests must commit.
    let has_key = |key: &str| -> bool {
        let db = rusqlite::Connection::open_with_flags(
            root.join("account/own-data/opencode/fixture.db"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        db.query_row(
            "SELECT count(*) FROM credential WHERE json_extract(value, '$.key') = ?",
            [key],
            |r| r.get::<_, i64>(0),
        )
        .unwrap()
            == 1
    };
    match left {
        Ok(_) => assert!(has_key("fake-kuvo-a")),
        Err(error) => {
            assert_eq!(error.status, Some(500));
            if !has_key("fake-kuvo-a") {
                session
                    .call(Method::POST, "api/credential", Some(&a), WAIT)
                    .await
                    .unwrap();
            }
        }
    }
    if right.is_success() {
        assert!(has_key("fake-terminal-c"));
    } else {
        assert_eq!(right, StatusCode::INTERNAL_SERVER_ERROR);
        if !has_key("fake-terminal-c") {
            assert!(
                terminal_request(Method::POST, "api/credential")
                    .json(&c)
                    .send()
                    .await
                    .unwrap()
                    .status()
                    .is_success()
            );
        }
    }
    for read in [read().await, read_terminal().await] {
        for id in ["fixture-a", "fixture-b", "fixture-c"] {
            assert!(connected(&read, id), "{version}: {id}");
        }
    }
    let credentials = session
        .call(Method::GET, "api/credential", None, WAIT)
        .await
        .unwrap();
    assert!(!credentials.to_string().contains("fake-"));
    let db_path = root.join("account/own-data/opencode/fixture.db");
    let db =
        rusqlite::Connection::open_with_flags(&db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    assert_eq!(
        db.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))
            .unwrap(),
        "ok"
    );
    assert_eq!(
        db.query_row("SELECT count(*) FROM credential", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        4
    );
    // The API adds a new credential rather than replacing the previous record.
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM credential WHERE integration_id = 'fixture-a' AND active = 1",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM credential WHERE integration_id = 'fixture-a'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        2
    );

    // The real Accounts key route has a wider transaction. Older OpenCode
    // may report a concurrent write as an error. No successful write may
    // disappear; a rejected write is checked and explicitly tried again.
    let d = json!({"key":"fake-kuvo-d"});
    let e = json!({"key":"fake-terminal-e"});
    let (d_result, e_result) = tokio::join!(
        session.call(
            Method::POST,
            "api/integration/fixture-d/connect/key",
            Some(&d),
            WAIT
        ),
        terminal_request(Method::POST, "api/integration/fixture-e/connect/key")
            .json(&e)
            .send(),
    );
    let e_status = e_result.unwrap().status();
    for (id, accepted) in [
        ("fixture-d", d_result.is_ok()),
        ("fixture-e", e_status.is_success()),
    ] {
        if accepted {
            assert!(
                connected(&read().await, id),
                "{version}: acknowledged key disappeared"
            );
            assert!(
                connected(&read_terminal().await, id),
                "{version}: acknowledged key not shared"
            );
        }
    }
    if let Err(error) = d_result {
        assert_eq!(error.status, Some(500), "{version}: unexpected key refusal");
        // This is a fixture-only retry, after observing whether the failed request
        // created a credential. The real service never retries ambiguous writes.
        if !connected(&read().await, "fixture-d") {
            session
                .call(
                    Method::POST,
                    "api/integration/fixture-d/connect/key",
                    Some(&d),
                    WAIT,
                )
                .await
                .unwrap();
        }
    }
    if !e_status.is_success() {
        assert_eq!(e_status, StatusCode::INTERNAL_SERVER_ERROR);
        if !connected(&read_terminal().await, "fixture-e") {
            assert!(
                terminal_request(Method::POST, "api/integration/fixture-e/connect/key")
                    .json(&e)
                    .send()
                    .await
                    .unwrap()
                    .status()
                    .is_success()
            );
        }
    }
    for id in ["fixture-d", "fixture-e"] {
        assert!(connected(&read().await, id));
        assert!(connected(&read_terminal().await, id));
    }
    let same_left = add("fixture-f", "fake-kuvo-f");
    let same_right = add("fixture-f", "fake-terminal-f");
    let (same_left, same_right) = tokio::join!(
        session.call(Method::POST, "api/credential", Some(&same_left), WAIT),
        terminal_request(Method::POST, "api/credential")
            .json(&same_right)
            .send(),
    );
    let right_status = same_right.unwrap().status();
    assert!(same_left.is_ok() || right_status.is_success());
    for (key, accepted) in [
        ("fake-kuvo-f", same_left.is_ok()),
        ("fake-terminal-f", right_status.is_success()),
    ] {
        if accepted {
            assert_eq!(db.query_row(
                "SELECT count(*) FROM credential WHERE integration_id = 'fixture-f' AND json_extract(value, '$.key') = ?",
                [key], |r| r.get::<_, i64>(0)).unwrap(), 1, "an acknowledged credential was lost");
        }
    }
    if let Err(error) = same_left {
        assert_eq!(error.status, Some(500));
    }
    if !right_status.is_success() {
        assert_eq!(right_status, StatusCode::INTERNAL_SERVER_ERROR);
    }
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM credential WHERE integration_id = 'fixture-f' AND active = 1",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
    assert_eq!(
        db.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))
            .unwrap(),
        "ok"
    );
    let id = credentials["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["integrationID"] == "fixture-b")
        .unwrap()["id"]
        .as_str()
        .unwrap();
    session
        .call(Method::DELETE, &format!("api/credential/{id}"), None, WAIT)
        .await
        .unwrap();
    assert!(!connected(&read_terminal().await, "fixture-b"));
    let id = credentials["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["integrationID"] == "fixture-c")
        .unwrap()["id"]
        .as_str()
        .unwrap();
    assert!(
        terminal_request(Method::DELETE, &format!("api/credential/{id}"))
            .send()
            .await
            .unwrap()
            .status()
            .is_success()
    );
    assert!(!connected(&read().await, "fixture-c"));
    drop(db);

    // Separate private conversation data continues to be readable: no migration.
    let mut private_env = terminal_env;
    private_env.insert("XDG_DATA_HOME".into(), home.join("data").into_os_string());
    private_env.insert(
        "XDG_CONFIG_HOME".into(),
        home.join("config").into_os_string(),
    );
    let private = Server::new(
        &home,
        OpenCodeProgram {
            executable: executable.to_owned(),
            env: private_env,
        },
    );
    let cold = native.read_stores(&private).await.unwrap();
    assert!(
        cold.private
            .iter()
            .any(|row| row["id"] == "fixture-private")
    );
    assert!(!connected(&cold.private, "fixture-private"));
    let held = private.use_it().await.unwrap();
    let key = add("fixture-private", "fake-private");
    held.call(Method::POST, "api/credential", Some(&key), None)
        .await
        .unwrap();
    let stores = native.read_stores(&private).await.unwrap();
    assert!(connected(&stores.native, "fixture-a"));
    assert!(!connected(&stores.private, "fixture-a"));
    assert!(connected(&stores.private, "fixture-private"));
    assert!(!connected(&stores.native, "fixture-private"));
    assert_eq!(fs::read(&config).unwrap(), config_before);
    let native_record = home.join("run/agents/opencode-sign-ins/server.json");
    assert!(native_record.is_file(), "separate ownership record");
    drop(held);
    private.stop().await;
    drop(session);
    native.stop().await;
    assert!(!native_record.exists());
    // Simulate a predecessor which crashed after publishing its own identity.
    // Starting the service again retires just that process, not a terminal.
    let previous_port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let mut previous = Spawn::new(staged_path.clone(), prepared);
    previous.cwd = Some(root.to_owned());
    previous.args = [
        "serve",
        "--hostname",
        "127.0.0.1",
        "--port",
        &previous_port.to_string(),
    ]
    .iter()
    .map(|s| (*s).into())
    .collect();
    let previous = previous.spawn_recoverable("kuvo-opencode-fixture").unwrap();
    let identity = previous.identity();
    fs::write(&native_record, json!({"pid":identity.pid,"startIdentity":identity.start_identity,
        "password":"kuvo-fixture","port":previous_port,"version":version,"nativeExecutable":staged_path}).to_string()).unwrap();
    let recovered = native.open().await.unwrap();
    assert!(
        previous.has_exited().unwrap(),
        "the old owned sign-in server survived"
    );
    drop(recovered);
    native.stop().await;
    assert!(
        !terminal.has_exited().unwrap(),
        "stopping Kuvo must not stop the terminal"
    );
    terminal.stop(Duration::ZERO, |_| {}).unwrap();
    eprintln!(
        "{version}: native and terminal credential visibility, concurrency, disconnect, isolation passed"
    );
}

// A maker HTTP stand-in returns a successful but incompatible credential
// envelope. The service must not hand its raw body to an Accounts caller.
#[cfg(unix)]
#[tokio::test]
async fn an_incompatible_native_credential_response_is_not_returned_as_account_data() {
    use std::os::unix::fs::PermissionsExt;
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    let home = root.join("kuvo");
    fs::create_dir_all(&home).unwrap();
    let source = root.join("opencode");
    fs::write(&source, r#"#!/usr/bin/env node
const http = require("node:http");
const port = Number(process.argv[process.argv.indexOf("--port") + 1]);
const expected = "Basic " + Buffer.from("opencode:" + process.env.OPENCODE_PASSWORD).toString("base64");
http.createServer((req, res) => {
    if (req.headers.authorization !== expected) { res.writeHead(401).end(); return; }
    res.setHeader("content-type", "application/json");
    if (req.url === "/api/integration") {
        res.end(JSON.stringify({data:[{id:"fixture",connections:[]}]}));
    } else if (req.url === "/api/credential" && req.method === "GET") {
        res.end(JSON.stringify({credential:"fake-unexpected-key"}));
    } else if (req.url === "/api/credential" && req.method === "POST") {
        res.end(JSON.stringify({data:{id:"cred_fixture",integrationID:"fixture",active:true,
            value:{type:"key",key:"fake-returned-key"},unknown:"fake-unknown-value"}}));
    } else if (req.url === "/api/integration/fixture/connect/key") {
        res.writeHead(307, {location:"/unexpected"}).end();
    } else if (req.url === "/unexpected") {
        res.end(JSON.stringify({data:{forwarded:true}}));
    } else {
        res.writeHead(404).end();
    }
}).listen(port, "127.0.0.1");
"#).unwrap();
    fs::set_permissions(&source, fs::Permissions::from_mode(0o700)).unwrap();
    let env = kuvo_engine::native_sign_in_environment(&home, environment(root)).unwrap();
    let staged = store::prepare(&home, "opencode", &source, None).unwrap();
    let service = NativeSignIns::new(&home, staged, env).unwrap();
    let session = service.open().await.unwrap();
    let invalid = session
        .call(Method::GET, "api/credential", None, WAIT)
        .await
        .unwrap_err();
    assert_eq!(
        invalid.message,
        "OpenCode's credential metadata couldn't be read."
    );
    let kept = session
        .call(
            Method::POST,
            "api/credential",
            Some(&add("fixture", "fake-submitted-key")),
            WAIT,
        )
        .await
        .unwrap();
    assert_eq!(
        kept,
        json!({"data":{"id":"cred_fixture","integrationID":"fixture","active":true}})
    );
    let redirected = session
        .call(
            Method::POST,
            "api/integration/fixture/connect/key",
            Some(&json!({"key":"fake-only-local"})),
            WAIT,
        )
        .await
        .unwrap_err();
    assert_eq!(
        redirected.status,
        Some(307),
        "credential requests must not follow redirects"
    );
    drop(session);
    service.stop().await;
}
