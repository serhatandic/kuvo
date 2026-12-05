//! The OpenCode feed reports a real process loss without a second request to the server.
#![cfg(unix)]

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
    fs::write(&launcher, format!(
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
        stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"data\":[]}").unwrap();
    }
}
