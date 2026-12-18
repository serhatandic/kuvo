//! 0.8.0 is the one stepping stone, as the real keeper keeps it: a computer before 0.8.0 reads the
//! feed every older version reads and never takes a box/2 release from it, and only a signed,
//! selected release counts as past it. A scratch home, a stand-in for GitHub's releases, nothing
//! outside the test's folder.
#![cfg(unix)]

use std::{
    collections::HashMap,
    fs,
    io::{BufRead as _, BufReader, Write as _},
    net::TcpListener,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use ed25519_dalek::{Signer as _, SigningKey};
use serde_json::{Value, json};

fn key() -> SigningKey {
    SigningKey::from_bytes(&[7; 32])
}

fn signed(body: &Value) -> String {
    let manifest = serde_json::to_vec(body).unwrap();
    let mut message = b"kuvo-box v1\n".to_vec();
    message.extend_from_slice(&manifest);
    json!({
        "key": STANDARD.encode(key().verifying_key().as_bytes()),
        "manifest": STANDARD.encode(&manifest),
        "signature": STANDARD.encode(key().sign(&message).to_bytes()),
    })
    .to_string()
}

fn release(format: &str, version: &str, digest: &str) -> Value {
    let here = kuvo_keeper::manifest::local_target().unwrap();
    let pack = |name: &str| json!({"url": format!("http://127.0.0.1:9/{name}.tar.gz"), "sha256": digest.repeat(32)});
    let mut body = json!({"kuvo": format, "version": version, "spreads": true, "launch": "rust",
        "switchAt": "2026-01-01T00:00:00Z", "pack": pack("box"), "packs": {here: pack(here)}});
    if format == "box/2" {
        body["requires"] = "0.8.0".into();
    }
    body
}

/// GitHub's releases, stood in: `files` by path, anything else "not found"; every path asked.
fn releases(files: HashMap<String, String>) -> (String, mpsc::Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/releases", listener.local_addr().unwrap());
    let (asked, paths) = mpsc::channel();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let mut line = String::new();
            let _ = BufReader::new(&stream).read_line(&mut line);
            let path = line.split(' ').nth(1).unwrap_or_default().to_owned();
            let answer = match files.get(&path) {
                Some(body) => format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                ),
                None => "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into(),
            };
            let _ = stream.write_all(answer.as_bytes());
            if asked.send(path).is_err() {
                return;
            }
        }
    });
    (address, paths)
}

fn keeper(dir: &Path, home: &Path, releases: &str) -> Child {
    let profile = dir.join("profile");
    fs::create_dir_all(&profile).unwrap();
    Command::new(PathBuf::from(env!("CARGO_BIN_EXE_kuvo-keeper")))
        .args(["keep", "updates"])
        .env_clear()
        .env("HOME", &profile)
        .env("PATH", "/usr/bin:/bin")
        .env("KUVO_HOME", home)
        .env("KUVO_TEST_RELEASES", releases)
        .env("KUVO_TEST_RELEASE_KEY", STANDARD.encode(key().verifying_key().as_bytes()))
        .current_dir(home)
        .stdin(Stdio::null())
        .spawn()
        .unwrap()
}

/// It stops when its home is turned off; else it's ended by its own PID.
fn stop(mut keeper: Child, home: &Path) {
    fs::write(home.join("run/off"), "").unwrap();
    let end = Instant::now() + Duration::from_secs(20);
    while keeper.try_wait().unwrap().is_none() {
        if Instant::now() >= end {
            let _ = keeper.kill();
            let _ = keeper.wait();
            return;
        }
        thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn a_computer_before_0_8_0_never_takes_a_box2_release_from_its_feed() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("state");
    fs::create_dir_all(home.join("run")).unwrap();
    fs::create_dir_all(home.join("bin")).unwrap();
    fs::write(home.join("bin/box-version"), "0.8.0-beta.66\n").unwrap();
    // (A publisher's mistake: a release past 0.8.0 where the computers before it read.)
    let feed = "/releases/download/beta/boxes.json".to_owned();
    let (address, paths) = releases(HashMap::from([(feed.clone(), signed(&release("box/2", "0.8.1", "cd")))]));
    let keeper = keeper(dir.path(), &home, &address);
    assert_eq!(paths.recv_timeout(Duration::from_secs(60)).ok(), Some(feed));
    let end = Instant::now() + Duration::from_secs(30);
    let last = loop {
        let status: Option<Value> = fs::read(home.join("run/update.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok());
        if let Some(last) = status.as_ref().and_then(|status| status.get("last")).filter(|last| last["result"] == "blocked") {
            break last.clone();
        }
        assert!(Instant::now() < end, "the check says nothing: {status:?}");
        thread::sleep(Duration::from_millis(100));
    };
    stop(keeper, &home);
    assert_eq!(last["message"], "This computer updates to Kuvo 0.8.0 first, then to this release.");
    assert!(!home.join("run/keeper-feed.json").exists(), "it's no offer");
    assert!(!home.join("run/fleet-ready.json").exists(), "nothing was prepared");
}

#[test]
fn a_copy_nobody_selected_reads_the_frozen_feed_whatever_its_unsigned_record_says() {
    // (A plain `bin` saying 0.8.0, an unsigned box.json beside it, its folder moved: nothing signed
    // and selected says it runs 0.8.0. A selected, signed release reading the live feed, with its own
    // keeper taking updates over, is in the unit tests: kuvo_keeper::stone and kuvo_keeper::updater.)
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("state");
    fs::create_dir_all(home.join("run")).unwrap();
    fs::create_dir_all(home.join("bin")).unwrap();
    fs::write(home.join("bin/box-version"), "0.8.0\n").unwrap();
    fs::write(home.join("box.json"), json!({"kuvo": "box/1", "version": "0.8.0", "launch": "rust"}).to_string()).unwrap();
    fs::write(home.join("folder-version.json"), format!("{{\"version\":{}}}\n", kuvo_store::layout::VERSION)).unwrap();
    let (address, paths) = releases(HashMap::new());
    let keeper = keeper(dir.path(), &home, &address);
    let asked = paths.recv_timeout(Duration::from_secs(60));
    stop(keeper, &home);
    assert_eq!(asked.ok().as_deref(), Some("/releases/latest/download/boxes.json"));
}
