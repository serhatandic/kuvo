//! OpenCode launch and recovery through the real supervisor, with disposable stand-ins.
#![cfg(unix)]

#[path = "../../../test/program.rs"]
mod test_program;

use kuvo_agents::opencode::{
    OpenCodeProgram,
    server::{Kind, Server},
};
use std::{
    env, fs,
    io::{BufRead, BufReader, Write},
    net::{TcpListener, TcpStream},
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    process::Command,
    time::Duration,
};

#[tokio::test]
async fn opencode_reports_an_exit_to_the_active_feed() {
    let home = tempfile::tempdir().unwrap();
    let root = home.path();
    let launcher = root.join("opencode");
    test_program::write(&launcher, format!(
        "#!/bin/sh\nexec '{}' --exact opencode_server_fixture --ignored --nocapture --quiet -- \"$@\"\n",
        env::current_exe().unwrap().display().to_string().replace('\'', "'\\''"),
    )).unwrap();
    fs::set_permissions(&launcher, fs::Permissions::from_mode(0o700)).unwrap();
    let environment = ["HOME", "USERPROFILE", "TMPDIR", "TEMP", "TMP"]
        .into_iter()
        .map(|name| (name.into(), root.as_os_str().into()))
        .chain([("FIXTURE_ROOT".into(), root.as_os_str().into())])
        .collect();
    let server = Server::legacy_private(
        root,
        OpenCodeProgram {
            executable: launcher,
            env: environment,
        },
    );
    let mut events = server.events();
    let used = server.use_it().await.unwrap();
    let pid = server.pid().await.unwrap();
    let fed = tokio::time::timeout(Duration::from_secs(5), async {
        while !root.join("feed-opened").exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    if fed.is_err() {
        server.stop().await;
    }
    fed.expect("fixture never opened the event feed");
    // This is the process the test server owns, not a system-wide process lookup.
    assert!(
        Command::new("/bin/kill")
            .args(["-KILL", &pid.to_string()])
            .status()
            .unwrap()
            .success()
    );
    let exited = tokio::time::timeout(Duration::from_secs(5), async {
        while events.recv().await.unwrap().kind != Kind::Exited {}
    })
    .await;
    drop(used);
    server.stop().await;
    exited.expect("no exit event until another operation touched the dead server");
}

#[test]
#[ignore = "OpenCode stand-in launched in a private home"]
fn opencode_server_fixture() {
    let root = PathBuf::from(env::var_os("FIXTURE_ROOT").unwrap());
    let args = env::args().collect::<Vec<_>>();
    assert!(!args.iter().any(|arg| arg == "--service"));
    let password = env::var("OPENCODE_PASSWORD").unwrap();
    assert!(password.starts_with("kuvo-") && password.len() > 40);
    assert!(env::var("OPENCODE_SERVER_PASSWORD").is_ok_and(|legacy| legacy == password));
    assert_eq!(args.iter().filter(|arg| *arg == "--hostname").count(), 1);
    assert_eq!(args[args.iter().position(|arg| arg == "--hostname").unwrap() + 1], "127.0.0.1");
    let port = args[args.iter().position(|s| s == "--port").unwrap() + 1]
        .parse::<u16>()
        .unwrap();
    for stream in TcpListener::bind(("127.0.0.1", port)).unwrap().incoming() {
        let root = root.clone();
        std::thread::spawn(move || answer(stream.unwrap(), root));
    }
}

fn answer(mut stream: TcpStream, root: PathBuf) {
    let mut request = String::new();
    let mut lines = BufReader::new(stream.try_clone().unwrap());
    lines.read_line(&mut request).unwrap();
    loop {
        let mut line = String::new();
        if lines.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
            break;
        }
    }
    if request.starts_with("GET /api/event ") {
        stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\ndata: {\"type\":\"server.heartbeat\"}\n\n").unwrap();
        fs::write(root.join("feed-opened"), "").unwrap();
        // Stay in the feed until the test kills this process.
        loop {
            std::thread::park();
        }
    } else {
        // (Kuvo's own plugin has run, which its start waits for.)
        let body = if request.starts_with("GET /api/plugin ") {
            r#"{"data":[{"id":"kuvo-code.withheld","state":{"status":"active"}}]}"#
        } else {
            r#"{"data":[]}"#
        };
        write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
    }
}

#[tokio::test]
async fn startup_retires_only_recorded_auxiliary_servers() {
    use kuvo_os::process::{ProcessIdentity, Spawn};
    use serde_json::json;

    let home = tempfile::tempdir().unwrap();
    let root = home.path();
    let executable = root.join("run/agents/programs/opencode/test/opencode");
    fs::create_dir_all(executable.parent().unwrap()).unwrap();
    // An executable alias in the private program directory. Do not copy an
    // Apple platform binary: a copy may be rejected by macOS code signing.
    std::os::unix::fs::symlink("/bin/sleep", &executable).unwrap();
    let mut launch = Spawn::new("/bin/sleep", Default::default());
    launch.args = vec!["60".into()];
    let owned = launch.spawn().unwrap();
    // Same executable, but a different process from the one in a reused PID record.
    let unrelated = launch.spawn().unwrap();
    assert!(!owned.has_exited().unwrap(), "owned fixture must be alive before recovery");
    assert!(!unrelated.has_exited().unwrap(), "unrelated fixture must be alive before recovery");
    let identity = owned.identity().clone();
    let stale = ProcessIdentity {
        pid: unrelated.identity().pid,
        start_identity: format!("{}-old", unrelated.identity().start_identity),
    };
    let record = |identity: &ProcessIdentity, executable: &std::path::Path| json!({
        "pid": identity.pid, "startIdentity": identity.start_identity,
        "port": 12345, "password": "kuvo-test", "version": "2.5.1",
        "nativeExecutable": executable
    });
    let write = |name: &str, value: serde_json::Value| {
        let folder = root.join("run/agents").join(name);
        fs::create_dir_all(&folder).unwrap();
        let file = folder.join("server.json");
        fs::write(&file, value.to_string()).unwrap();
        file
    };
    let sign_in = write("opencode-sign-ins", record(&identity, &executable));
    let migration = write("opencode-migration-private", record(&stale, &executable));
    let probe = write("opencode-probe", record(&stale, &executable));
    // A current PID but wrong executable must not be adopted or stopped.
    let uncertain = write("opencode-migration-native", record(unrelated.identity(), &root.join("engine/2.5.1/opencode")));
    let server = Server::new(root, OpenCodeProgram {
        executable, env: Default::default(),
    });
    let active = kuvo_store::locks::try_file_lock(&sign_in.with_file_name("service.lock")).unwrap();
    server.recover().await;
    assert!(sign_in.exists(), "an active auxiliary service must be left alone");
    assert!(!owned.has_exited().unwrap());
    drop(active);

    server.recover().await;
    assert!(!sign_in.exists(), "startup must retire the interrupted sign-in service");
    assert!(owned.has_exited().unwrap());
    assert!(!migration.exists(), "a reused PID record must be removed");
    assert!(!probe.exists(), "an interrupted compatibility probe must also be retired");
    assert!(uncertain.exists(), "unverified ownership must be left alone");
    assert!(!unrelated.has_exited().unwrap());
}
