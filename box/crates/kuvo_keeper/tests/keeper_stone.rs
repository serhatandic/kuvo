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
    path::Path,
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
    release_at(format, version, digest, "http://127.0.0.1:9")
}

fn release_at(format: &str, version: &str, digest: &str, base: &str) -> Value {
    let here = kuvo_keeper::manifest::local_target().unwrap();
    let pack = |name: &str| json!({"url": format!("{base}/{name}.tar.gz"), "sha256": digest.repeat(32)});
    let mut body = json!({"kuvo": format, "version": version, "spreads": true, "launch": "rust",
        "switchAt": "2026-01-01T00:00:00Z", "pack": pack("box"), "packs": {here: pack(here)}});
    if format == "box/2" {
        body["requires"] = "0.8.0".into();
    }
    body
}

fn public(format: &str, version: &str, digest: &str) -> Value {
    release_at(format, version, digest, &format!("https://github.com/serhatandic/kuvo/releases/download/v{version}"))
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
    keeper_from(Path::new(env!("CARGO_BIN_EXE_kuvo-keeper")), dir, home, releases)
}

fn keeper_from(program: &Path, dir: &Path, home: &Path, releases: &str) -> Child {
    let profile = dir.join("profile");
    fs::create_dir_all(&profile).unwrap();
    Command::new(program)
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

/// A keeper as released before 0.8.0 (`KUVO_TEST_RELEASED_KEEPER` names its program, for example
/// beta.66's kuvo-keeper for this system) refuses a box/2 release outright: a publisher's mistake on
/// the frozen feed never reaches it. Skipped where none is named.
#[test]
fn a_released_keeper_before_0_8_0_refuses_a_box2_release() {
    let Some(program) = std::env::var_os("KUVO_TEST_RELEASED_KEEPER") else {
        eprintln!("Skipped: KUVO_TEST_RELEASED_KEEPER names no released keeper.");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("state");
    fs::create_dir_all(home.join("run")).unwrap();
    fs::create_dir_all(home.join("bin")).unwrap();
    fs::write(home.join("bin/box-version"), "0.8.0-beta.66\n").unwrap();
    let feed = "/releases/download/beta/boxes.json".to_owned();
    let (address, paths) = releases(HashMap::from([(feed.clone(), signed(&release("box/2", "0.8.1", "cd")))]));
    let keeper = keeper_from(Path::new(&program), dir.path(), &home, &address);
    let asked = paths.recv_timeout(Duration::from_secs(60)).ok();
    // (Its check is noted once it's done: what it says isn't this test's, only that nothing came of it.)
    let end = Instant::now() + Duration::from_secs(30);
    while !fs::read(home.join("run/update.json")).is_ok_and(|bytes| {
        serde_json::from_slice::<Value>(&bytes).is_ok_and(|status| status.get("last").is_some())
    }) && Instant::now() < end
    {
        thread::sleep(Duration::from_millis(100));
    }
    thread::sleep(Duration::from_secs(2));
    stop(keeper, &home);
    assert_eq!(asked, Some(feed));
    assert!(!home.join("run/keeper-feed.json").exists(), "it's no offer");
    assert!(!home.join("run/fleet-ready.json").exists(), "nothing was prepared");
}

/// A private feed serves the public beta's signed manifest unchanged. The public pack is
/// already prepared locally, so the real updater can select it without contacting GitHub.
#[test]
fn a_private_beta_moves_to_the_public_channel_only_on_confirmation() {
    for confirm in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("state");
        let run = home.join("run");
        fs::create_dir_all(&run).unwrap();
        let private = "/private/boxes.json";
        let beta = "/releases/download/beta/boxes.json";
        let version = "0.8.0-beta.68";
        let envelope = signed(&public("box/1", version, "cd"));
        let (address, paths) = releases(HashMap::from([
            (private.into(), envelope.clone()),
            (beta.into(), envelope.clone()),
        ]));
        let base = address.replace("/releases", "/private");
        let old = "versions/0.8.0-beta.67-abababababab";
        let new = "versions/0.8.0-beta.68-cdcdcdcdcdcd";
        fs::create_dir_all(home.join(old).join("bin")).unwrap();
        fs::write(home.join(old).join("boxes.json"), signed(&release_at("box/1", "0.8.0-beta.67", "ab", &base))).unwrap();
        let selector = home.join(kuvo_keeper::SELECTOR);
        fs::write(&selector, format!("{old}/bin")).unwrap();
        let staged = home.join(new);
        fs::create_dir_all(staged.join("bin")).unwrap();
        fs::write(staged.join("bin/kuvo-box"), "").unwrap();
        fs::write(staged.join("box.json"), public("box/1", version, "cd").to_string()).unwrap();
        fs::write(run.join("fleet-ready.json"), json!({"version": version, "sha256": "cd".repeat(32)}).to_string()).unwrap();

        let keeper = keeper(dir.path(), &home, &address);
        let request = || paths.recv_timeout(Duration::from_secs(60)).ok();
        let first = request();
        let end = Instant::now() + Duration::from_secs(30);
        while fs::read_to_string(&selector).unwrap_or_default() != format!("{new}/bin") {
            if Instant::now() >= end {
                stop(keeper, &home);
                panic!("the keeper did not select the public beta via {first:?}");
            }
            thread::sleep(Duration::from_millis(100));
        }
        let previous = run.join("previous");
        let before = fs::read_to_string(&previous).unwrap();
        fs::write(run.join("keeper-check-now"), "").unwrap();
        let trial = request();
        // Stand in for the resident supervisor's verdict, including its refusal on rollback.
        if !confirm {
            fs::write(run.join("update-cannot"), format!("1 {version} cdcdcdcdcdcd\n")).unwrap();
            fs::write(&selector, &before).unwrap();
        }
        fs::remove_file(previous).unwrap();
        if !confirm {
            fs::write(run.join("keeper-check-now"), "").unwrap();
        }
        let after = request();
        stop(keeper, &home);
        assert_eq!(first.as_deref(), Some(private));
        assert_eq!(before, format!("{old}/bin"));
        assert_eq!(fs::read_to_string(staged.join("boxes.json")).unwrap(), envelope);
        assert_eq!(trial.as_deref(), Some(private));
        assert_eq!(after.as_deref(), Some(if confirm { beta } else { private }));
        assert_eq!(fs::read_to_string(selector).unwrap(), format!("{}/bin", if confirm { new } else { old }));
    }
}

/// The second update: 0.8.0 on trial reads the frozen feed; the moment it's confirmed, the keeper
/// looks at the live one, well before its next regular check (five minutes on), and keeps what's
/// newer there as its offer. (Here the confirmed release's keeper is the one already running.)
#[test]
fn once_0_8_0_is_confirmed_the_keeper_looks_at_the_live_feed_at_once() {
    live_after(true);
}

#[test]
fn finishing_the_folder_move_also_switches_the_feed_at_once() {
    live_after(false);
}

fn live_after(trial: bool) {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("state");
    let digest = "ab";
    let selected = format!("versions/0.8.0-{}/bin", &digest.repeat(32)[..12]);
    let folder = home.join(selected.trim_end_matches("/bin"));
    fs::create_dir_all(folder.join("bin")).unwrap();
    fs::create_dir_all(home.join("run")).unwrap();
    fs::write(folder.join("boxes.json"), signed(&public("box/1", "0.8.0", digest))).unwrap();
    fs::write(home.join(kuvo_keeper::SELECTOR), &selected).unwrap();
    let layout = || kuvo_store::layout::publish(&kuvo_store::home::Home::new(home.clone()).unwrap()).unwrap();
    let frozen = if trial {
        layout();
        fs::write(home.join("run/previous"), format!("versions/0.8.0-beta.66-{}/bin", &"cd".repeat(32)[..12])).unwrap();
        "/releases/download/beta/boxes.json"
    } else {
        "/releases/latest/download/boxes.json"
    }.to_owned();
    let live = "/releases/latest/download/boxes-current.json".to_owned();
    let (address, paths) = releases(HashMap::from([
        (frozen.clone(), signed(&public("box/1", "0.8.0", digest))),
        (live.clone(), signed(&public("box/2", "0.8.1", "ef"))),
    ]));
    let keeper = keeper(dir.path(), &home, &address);
    let asked = |path: &str, within: Duration| {
        let end = Instant::now() + within;
        let mut before = Vec::new();
        while let Ok(each) = paths.recv_timeout(end.saturating_duration_since(Instant::now())) {
            if each == path {
                return Ok(before);
            }
            before.push(each);
        }
        Err(before)
    };
    let first = asked(&frozen, Duration::from_secs(60));
    let confirmed = Instant::now();
    if trial {
        fs::remove_file(home.join("run/previous")).unwrap();
    } else {
        layout();
    }
    let second = asked(&live, Duration::from_secs(90));
    let took = confirmed.elapsed();
    let offer = (|| {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(offer) = fs::read(home.join("run/keeper-feed.json")).ok().and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok()) {
                return Some(offer);
            }
            if Instant::now() >= end {
                return None;
            }
            thread::sleep(Duration::from_millis(100));
        }
    })();
    stop(keeper, &home);
    let first = first.expect("on trial it reads the frozen feed");
    assert!(!first.contains(&live), "not the live feed while on trial: {first:?}");
    second.expect("confirmed, it reads the live feed well before its next regular check");
    eprintln!("The live feed was read {took:?} after the confirmation.");
    let offer = offer.expect("the newer release is its offer");
    assert!(offer["channel"].as_str().is_some_and(|channel| channel.ends_with(&live)), "{offer}");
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
