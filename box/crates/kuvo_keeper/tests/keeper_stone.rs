//! The stops on the way to the newest release, as the real keeper keeps them. 0.8.0 is the first: a
//! computer before it reads the feed every older version reads and never takes a box/2 release from
//! it, and only a signed, selected release counts as past it. A later release can name a later stop,
//! which a computer behind it takes first. And both from the releases' second address, where the first
//! has them no more. A scratch home, a stand-in for GitHub's releases, nothing
//! outside the test's folder.
#![cfg(unix)]

use std::{
    collections::HashMap,
    fs,
    io::{BufRead as _, BufReader, Write as _},
    net::TcpListener,
    path::Path,
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex, mpsc},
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
    releases_now(Arc::new(Mutex::new(files)))
}

/// The same, with files that change.
fn releases_now(files: Arc<Mutex<HashMap<String, String>>>) -> (String, mpsc::Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/releases", listener.local_addr().unwrap());
    let (asked, paths) = mpsc::channel();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let mut line = String::new();
            let _ = BufReader::new(&stream).read_line(&mut line);
            let path = line.split(' ').nth(1).unwrap_or_default().to_owned();
            let answer = match files.lock().unwrap().get(&path) {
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
    updater(program, dir, home, releases).spawn().unwrap()
}

fn updater(program: &Path, dir: &Path, home: &Path, releases: &str) -> Command {
    let profile = dir.join("profile");
    fs::create_dir_all(&profile).unwrap();
    let mut updater = Command::new(program);
    updater
        .args(["keep", "updates"])
        .env_clear()
        .env("HOME", &profile)
        .env("PATH", "/usr/bin:/bin")
        .env("KUVO_HOME", home)
        .env("KUVO_TEST_RELEASES", releases)
        .env("KUVO_TEST_RELEASE_KEY", STANDARD.encode(key().verifying_key().as_bytes()))
        .current_dir(home)
        .stdin(Stdio::null());
    updater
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

/// A public release after 0.8.0 that requires `requires` first.
fn requiring(version: &str, digest: &str, requires: &str) -> String {
    needs(public("box/2", version, digest), requires)
}

/// One whose pack can't be had, so nothing asks GitHub for it.
fn no_pack(version: &str, digest: &str, requires: &str) -> String {
    needs(release("box/2", version, digest), requires)
}

fn needs(mut release: Value, requires: &str) -> String {
    release["requires"] = requires.into();
    signed(&release)
}

/// A release that's on this computer already, made ready to switch to: the real updater selects it
/// without downloading a pack.
fn made_ready(home: &Path, version: &str, digest: &str) -> String {
    let release = format!("versions/{version}-{}", &digest.repeat(32)[..12]);
    let folder = home.join(&release);
    fs::create_dir_all(folder.join("bin")).unwrap();
    fs::write(folder.join("bin/kuvo-box"), "").unwrap();
    fs::write(folder.join("box.json"), public("box/1", version, digest).to_string()).unwrap();
    fs::write(home.join("run/fleet-ready.json"), json!({"version": version, "sha256": digest.repeat(32)}).to_string()).unwrap();
    format!("{release}/bin")
}

fn until(what: &str, mut holds: impl FnMut() -> bool) -> Result<(), String> {
    let end = Instant::now() + Duration::from_secs(60);
    while !holds() {
        if Instant::now() >= end {
            return Err(format!("not within a minute: {what}"));
        }
        thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

/// The feed offers 1.2.0, which requires 0.9.0 first, to a computer on 0.8.0: it takes 0.9.0, from
/// 0.9.0's own signed record, and only once that's confirmed is 1.2.0 its offer, at once, and taken.
/// Where 0.9.0 fails here it goes back to 0.8.0 and stays: 0.9.0 isn't tried again, and 1.2.0 isn't
/// taken instead. A repaired stop, 0.9.1, which requires what 0.9.0 did, is.
#[test]
fn a_computer_takes_a_later_stop_before_the_release_that_requires_it() {
    for confirm in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("state");
        let run = home.join("run");
        fs::create_dir_all(&run).unwrap();
        let old = format!("versions/0.8.0-{}/bin", &"ab".repeat(32)[..12]);
        let folder = home.join(old.trim_end_matches("/bin"));
        fs::create_dir_all(folder.join("bin")).unwrap();
        fs::write(folder.join("boxes.json"), signed(&public("box/1", "0.8.0", "ab"))).unwrap();
        let selector = home.join(kuvo_keeper::SELECTOR);
        fs::write(&selector, &old).unwrap();
        kuvo_store::layout::publish(&kuvo_store::home::Home::new(home.clone()).unwrap()).unwrap();
        let stop_release = made_ready(&home, "0.9.0", "cd");
        let live = "/releases/latest/download/boxes-current.json";
        let record = "/releases/download/v0.9.0/boxes-release.json";
        let stop_envelope = requiring("0.9.0", "cd", "0.8.0");
        let newest = no_pack("1.2.0", "ef", "0.9.0");
        let files = Arc::new(Mutex::new(HashMap::from([
            (live.to_owned(), newest.clone()),
            (record.to_owned(), stop_envelope.clone()),
        ])));
        let (address, _paths) = releases_now(files.clone());
        let offer = || fs::read(run.join("keeper-feed.json")).ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .and_then(|offer| offer["envelope"].as_str().map(str::to_owned));

        let keeper = keeper(dir.path(), &home, &address);
        let result = (|| {
            until("0.9.0 is on trial", || fs::read_to_string(&selector).unwrap_or_default() == stop_release)?;
            let previous = run.join("previous");
            until("0.8.0 is kept", || previous.exists())?;
            // On trial 0.8.0 is still what's confirmed: 1.2.0 is no offer yet.
            fs::write(run.join("keeper-check-now"), "").unwrap();
            until("it looked", || !run.join("keeper-check-now").exists() && !run.join("keeper-checking").exists())?;
            if offer().as_deref() != Some(stop_envelope.as_str()) {
                return Err("on trial, 0.9.0 is no longer its offer".into());
            }
            // Stand in for the resident supervisor's verdict.
            if confirm {
                fs::remove_file(&previous).unwrap();
                until("1.2.0 is its offer", || offer().as_deref() == Some(newest.as_str()))?;
                let release = made_ready(&home, "1.2.0", "ef");
                fs::write(run.join("keeper-check-now"), "").unwrap();
                until("1.2.0 is on trial", || fs::read_to_string(&selector).unwrap_or_default() == release)?;
            } else {
                fs::write(run.join("update-cannot"), "1 0.9.0 cdcdcdcdcdcd\n").unwrap();
                fs::write(&selector, &old).unwrap();
                fs::remove_file(&previous).unwrap();
                fs::write(run.join("keeper-check-now"), "").unwrap();
                until("it looked again", || !run.join("keeper-check-now").exists() && !run.join("keeper-checking").exists())?;
                thread::sleep(Duration::from_secs(3));
                if fs::read_to_string(&selector).unwrap() != old || previous.exists() {
                    return Err("0.9.0 was tried again".into());
                }
                if offer().as_deref() == Some(newest.as_str()) {
                    return Err("1.2.0 was offered past the stop".into());
                }
                let repaired = made_ready(&home, "0.9.1", "aa");
                files.lock().unwrap().extend([
                    (live.to_owned(), no_pack("1.2.1", "bb", "0.9.1")),
                    ("/releases/download/v0.9.1/boxes-release.json".to_owned(), requiring("0.9.1", "aa", "0.8.0")),
                ]);
                fs::write(run.join("keeper-check-now"), "").unwrap();
                until("0.9.1 is on trial", || fs::read_to_string(&selector).unwrap_or_default() == repaired)?;
            }
            Ok(())
        })();
        let said = fs::read_to_string(run.join("update.json")).unwrap_or_default();
        stop(keeper, &home);
        result.unwrap_or_else(|why: String| panic!("confirm {confirm}: {why}. It says: {said}"));
    }
}

/// A later release than the stop that this computer was offered before, and that it could take, but
/// can't get: the stop is its offer all the same. Else it would wait for that one for good.
#[test]
fn an_earlier_offer_that_never_gets_ready_doesnt_keep_the_stop_away() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("state");
    let run = home.join("run");
    fs::create_dir_all(&run).unwrap();
    let old = format!("versions/0.8.0-{}", &"ab".repeat(32)[..12]);
    fs::create_dir_all(home.join(&old).join("bin")).unwrap();
    fs::write(home.join(&old).join("boxes.json"), signed(&public("box/1", "0.8.0", "ab"))).unwrap();
    fs::write(home.join(kuvo_keeper::SELECTOR), format!("{old}/bin")).unwrap();
    kuvo_store::layout::publish(&kuvo_store::home::Home::new(home.clone()).unwrap()).unwrap();
    let stop_envelope = requiring("0.9.0", "cd", "0.8.0");
    let (address, _paths) = releases(HashMap::from([
        ("/releases/latest/download/boxes-current.json".into(), no_pack("1.2.0", "ef", "0.9.0")),
        ("/releases/download/v0.9.0/boxes-release.json".into(), stop_envelope.clone()),
    ]));
    let feed = run.join("keeper-feed.json");
    let offered = json!({"channel": format!("{address}/latest/download/boxes-current.json"),
        "envelope": signed(&release("box/2", "1.0.0", "aa"))});
    fs::write(&feed, offered.to_string()).unwrap();
    let keeper = keeper(dir.path(), &home, &address);
    let result = until("0.9.0 is its offer", || {
        fs::read(&feed).ok().and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok()).is_some_and(|offer| offer["envelope"] == *stop_envelope)
    });
    let said = fs::read_to_string(run.join("update.json")).unwrap_or_default();
    stop(keeper, &home);
    result.unwrap_or_else(|why| panic!("{why}. It says: {said}"));
}

/// A computer on a private channel, which holds only betas, takes a stop from its public tag. While
/// it's on trial the private channel stays its own; once it's confirmed the public one is.
#[test]
fn a_private_channels_computer_takes_the_public_stop() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("state");
    let run = home.join("run");
    fs::create_dir_all(&run).unwrap();
    let files = Arc::new(Mutex::new(HashMap::new()));
    let (address, paths) = releases_now(files.clone());
    let private = address.replace("/releases", "/private");
    let old = format!("versions/0.8.1-beta.1-{}", &"ab".repeat(32)[..12]);
    fs::create_dir_all(home.join(&old).join("bin")).unwrap();
    fs::write(home.join(&old).join("boxes.json"), signed(&release_at("box/2", "0.8.1-beta.1", "ab", &private))).unwrap();
    let selector = home.join(kuvo_keeper::SELECTOR);
    fs::write(&selector, format!("{old}/bin")).unwrap();
    kuvo_store::layout::publish(&kuvo_store::home::Home::new(home.clone()).unwrap()).unwrap();
    let stop_release = made_ready(&home, "0.9.0", "cd");
    files.lock().unwrap().extend([
        ("/private/boxes-current.json".to_owned(), needs(release_at("box/2", "1.2.0-beta.1", "ef", &private), "0.9.0")),
        ("/releases/download/v0.9.0/boxes-release.json".to_owned(), requiring("0.9.0", "cd", "0.8.0")),
    ]);
    let asked = |path: &str| paths.try_iter().any(|asked| asked == path);
    let keeper = keeper(dir.path(), &home, &address);
    let result = (|| {
        until("0.9.0 is on trial", || fs::read_to_string(&selector).unwrap_or_default() == stop_release)?;
        until("0.8.1-beta.1 is kept", || run.join("previous").exists())?;
        while paths.try_recv().is_ok() {}
        fs::write(run.join("keeper-check-now"), "").unwrap();
        until("on trial it reads the private feed", || asked("/private/boxes-current.json"))?;
        fs::remove_file(run.join("previous")).unwrap();
        until("confirmed, it reads the public one", || asked("/releases/latest/download/boxes-current.json"))
    })();
    let said = fs::read_to_string(run.join("update.json")).unwrap_or_default();
    stop(keeper, &home);
    result.unwrap_or_else(|why| panic!("{why}. It says: {said}"));
}

/// A computer past 0.8.0 on a public release of `version`.
fn on(home: &Path, version: &str, digest: &str, envelope: &str) -> String {
    let release = format!("versions/{version}-{}", &digest.repeat(32)[..12]);
    fs::create_dir_all(home.join("run")).unwrap();
    fs::create_dir_all(home.join(&release).join("bin")).unwrap();
    fs::write(home.join(&release).join("boxes.json"), envelope).unwrap();
    fs::write(home.join(kuvo_keeper::SELECTOR), format!("{release}/bin")).unwrap();
    kuvo_store::layout::publish(&kuvo_store::home::Home::new(home.to_owned()).unwrap()).unwrap();
    format!("{release}/bin")
}

fn keeper_with_second(dir: &Path, home: &Path, first: &str, second: &str) -> Child {
    updater(Path::new(env!("CARGO_BIN_EXE_kuvo-keeper")), dir, home, first).env("KUVO_TEST_SECOND_RELEASES", second).spawn().unwrap()
}

/// GitHub has no feed any more, or a feed and no longer the stop it names: the second address has them.
/// The computer takes the stop, and once that's confirmed the newest, checked as from GitHub.
#[test]
fn a_release_and_its_stop_come_from_the_second_address_where_the_first_has_them_no_more() {
    let live = "/releases/latest/download/boxes-current.json";
    let record = "/releases/download/v0.9.0/boxes-release.json";
    for first_has_feed in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("state");
        let run = home.join("run");
        on(&home, "0.8.0", "ab", &signed(&public("box/1", "0.8.0", "ab")));
        let stop_release = made_ready(&home, "0.9.0", "cd");
        let newest = no_pack("1.2.0", "ef", "0.9.0");
        let feed = (live.to_owned(), newest.clone());
        let (first, _asked) = releases(HashMap::from_iter(first_has_feed.then(|| feed.clone())));
        let (second, second_asked) = releases(HashMap::from([feed, (record.to_owned(), requiring("0.9.0", "cd", "0.8.0"))]));
        let selected = || fs::read_to_string(home.join(kuvo_keeper::SELECTOR)).unwrap_or_default();
        let offer = || fs::read(run.join("keeper-feed.json")).ok().and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok()).unwrap_or_default();
        let keeper = keeper_with_second(dir.path(), &home, &first, &second);
        let result = (|| {
            until("0.9.0 is on trial", || selected() == stop_release)?;
            until("0.8.0 is kept", || run.join("previous").exists())?;
            // Stand in for the resident supervisor's verdict.
            fs::remove_file(run.join("previous")).unwrap();
            until("1.2.0 is its offer", || offer()["envelope"] == *newest)?;
            let release = made_ready(&home, "1.2.0", "ef");
            fs::write(run.join("keeper-check-now"), "").unwrap();
            until("1.2.0 is on trial", || selected() == release)
        })();
        let said = fs::read_to_string(run.join("update.json")).unwrap_or_default();
        stop(keeper, &home);
        result.unwrap_or_else(|why| panic!("{why}. It says: {said}"));
        assert_eq!(offer()["channel"], format!("{first}/latest/download/boxes-current.json"), "its channel is the first's");
        assert_eq!(second_asked.try_iter().any(|asked| asked == live), !first_has_feed);
        assert!(!run.join("keeper-feed-failure.json").exists());
    }
}

#[test]
fn the_installed_release_counts_on_its_own_channel_from_the_first_check() {
    for (installed, path) in [
        ("0.9.0", "/releases/latest/download/boxes-current.json"),
        ("0.9.0-beta.2", "/releases/download/beta/boxes-current.json"),
    ] {
        for release in [Some("0.8.1"), None] {
            let dir = tempfile::tempdir().unwrap();
            let home = dir.path().join("state");
            let selected = on(&home, installed, "ab", &requiring(installed, "ab", "0.8.0"));
            let (address, _asked) = releases(release.into_iter().map(|v| (path.to_owned(), requiring(v, "cd", "0.8.0"))).collect());
            let keeper = keeper(dir.path(), &home, &address);
            let status = || fs::read(home.join("run/update.json")).ok()
                .and_then(|b| serde_json::from_slice::<Value>(&b).ok()).unwrap_or(Value::Null);
            let checked = until("the first check", || status()["last"]["result"].is_string());
            stop(keeper, &home);
            checked.unwrap();
            assert_eq!(status()["last"]["result"], "failed", "{installed}, {release:?}");
            assert_eq!(fs::read_to_string(home.join(kuvo_keeper::SELECTOR)).unwrap(), selected);
        }
    }
}

fn takes_release_with_bad_status(problem: &str) {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("state");
    on(&home, "0.8.1", "ab", &requiring("0.8.1", "ab", "0.8.0"));
    let next = made_ready(&home, "0.9.0", "cd");
    let path = home.join("run/update.json");
    match problem {
        "damaged" => fs::write(&path, "{").unwrap(),
        "newer" => fs::write(&path, r#"{"formatVersion":999}"#).unwrap(),
        "unreadable" => {
            fs::write(&path, "{}").unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0)).unwrap();
        }
        // Reads still work. Only saving this record fails.
        "cannot save" => fs::create_dir(home.join("run/.update-state.lock")).unwrap(),
        _ => unreachable!(),
    }
    let (address, _asked) = releases(HashMap::from([
        ("/releases/latest/download/boxes-current.json".into(), requiring("0.9.0", "cd", "0.8.0")),
    ]));
    let log = dir.path().join("updater.log");
    let keeper = updater(Path::new(env!("CARGO_BIN_EXE_kuvo-keeper")), dir.path(), &home, &address)
        .stderr(fs::File::create(&log).unwrap()).spawn().unwrap();
    let selected = until("the release was selected", || fs::read_to_string(home.join(kuvo_keeper::SELECTOR)).unwrap() == next);
    stop(keeper, &home);
    let said = fs::read_to_string(log).unwrap();
    selected.unwrap_or_else(|why| panic!("{why}: {said}"));
    // Only failed release checks get the longer retry interval.
    assert!(!said.contains("Checking Kuvo's release:"), "{said}");
    if problem != "cannot save" {
        let state: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        assert_eq!(state["formatVersion"], 1);
        assert_eq!(state["seen"]["stable"], "0.9.0");
    }
}

#[test]
fn update_status_damaged() { takes_release_with_bad_status("damaged"); }
#[test]
fn update_status_newer_format() { takes_release_with_bad_status("newer"); }
#[test]
fn update_status_unreadable() { takes_release_with_bad_status("unreadable"); }
#[test]
fn update_status_cannot_save() { takes_release_with_bad_status("cannot save"); }

#[test]
fn a_signed_feed_counts_even_if_the_required_stop_cannot_be_used() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("state");
    let selected = on(&home, "0.8.1", "ab", &requiring("0.8.1", "ab", "0.8.0"));
    let (address, _paths) = releases(HashMap::from([
        ("/releases/latest/download/boxes-current.json".into(), requiring("0.10.0", "cd", "0.9.0")),
        ("/releases/download/v0.9.0/boxes-release.json".into(), requiring("0.9.1", "ef", "0.8.0")),
    ]));
    let keeper = keeper(dir.path(), &home, &address);
    let status = || fs::read(home.join("run/update.json")).ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok()).unwrap_or(Value::Null);
    let checked = until("the required stop was refused", || status()["last"]["result"] == "failed");
    stop(keeper, &home);
    checked.unwrap();
    assert_eq!(status()["seen"]["stable"], "0.10.0");
    assert_eq!(fs::read_to_string(home.join(kuvo_keeper::SELECTOR)).unwrap(), selected);
}

#[test]
fn a_beta_can_follow_stable_and_each_channel_remembers_its_own_highest_version() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("state");
    let run = home.join("run");
    let version = "0.9.0-beta.2";
    let selected = on(&home, version, "ab", &requiring(version, "ab", "0.8.0"));
    fs::create_dir_all(home.join("box")).unwrap();
    let check = |beta: bool, found: Option<&str>, expect: &str| {
        fs::write(home.join("box/kuvo-updates.json"), json!({"betas":beta}).to_string()).unwrap();
        let path = if beta { "/releases/download/beta/boxes-current.json" } else { "/releases/latest/download/boxes-current.json" };
        let (address, requests) = releases(found.into_iter().map(|v| (path.to_owned(), requiring(v, "cd", "0.8.0"))).collect());
        let status = || fs::read(run.join("update.json")).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()).unwrap_or(Value::Null);
        let before = status()["last"]["at"].clone();
        let keeper = keeper(dir.path(), &home, &address);
        let looked = until("the new channel was checked", || status()["last"]["at"] != before);
        stop(keeper, &home);
        fs::remove_file(run.join("off")).unwrap();
        looked.unwrap();
        assert_eq!(requests.try_recv().unwrap(), path);
        assert_eq!(status()["last"]["result"], expect, "{:?} beta={beta}: {}", found, status());
        assert_eq!(fs::read_to_string(home.join(kuvo_keeper::SELECTOR)).unwrap(), selected);
    };
    check(true, Some(version), "current");
    check(false, None, "current");
    check(false, Some("0.8.2"), "current");
    check(true, Some("0.9.0-beta.1"), "failed");
    check(false, Some("0.8.1"), "failed");
    check(false, None, "failed");
    check(false, Some("0.8.2"), "current");
}

/// A signed but older release fails the check on either address. An unusable second
/// address leaves the first address's result alone. None changes the selected release.
#[test]
fn nothing_at_the_second_address_takes_a_computer_back() {
    let live = "/releases/latest/download/boxes-current.json";
    let forged = signed(&public("box/2", "0.9.1", "ef")).replacen(&STANDARD.encode(key().verifying_key().as_bytes()), &STANDARD.encode([9; 32]), 1);
    let closed = || format!("http://{}/releases", TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap());
    let empty = || releases(HashMap::new()).0;
    for (first, there, unreachable) in [
        (empty(), Some(requiring("0.8.1", "cd", "0.8.0")), false),
        (empty(), Some(forged), false),
        (empty(), None, false),
        (closed(), Some(requiring("0.8.1", "cd", "0.8.0")), false),
        (closed(), None, true),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("state");
        let run = home.join("run");
        let selected = on(&home, "0.9.0", "ab", &requiring("0.9.0", "ab", "0.8.0"));
        made_ready(&home, "0.8.1", "cd");
        let second = there.map_or_else(closed, |there| releases(HashMap::from([(live.to_owned(), there)])).0);
        let keeper = keeper_with_second(dir.path(), &home, &first, &second);
        let last = || fs::read(run.join("update.json")).ok().and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok()).map(|status| status["last"].clone()).filter(|last| !last.is_null());
        let result = until("it looked", || last().is_some());
        thread::sleep(Duration::from_secs(1));
        let last = last();
        stop(keeper, &home);
        result.unwrap();
        let last = last.unwrap();
        assert_eq!(last["result"], "failed", "{last}");
        assert!(!last.to_string().contains(&second), "{last}");
        assert_eq!(fs::read_to_string(home.join(kuvo_keeper::SELECTOR)).unwrap(), selected);
        assert!(!run.join("keeper-feed.json").exists() && !run.join("previous").exists());
        assert_eq!(run.join("keeper-feed-failure.json").exists(), unreachable);
    }
}

/// A signed release that names no time is switched to at once; one whose time can't be read isn't taken.
#[test]
fn a_release_without_a_switch_time_is_taken_at_once() {
    let live = "/releases/latest/download/boxes-current.json";
    for (time, taken) in [(None, true), (Some(json!("soon")), false), (Some(Value::Null), false)] {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("state");
        let run = home.join("run");
        let old = on(&home, "0.8.0", "ab", &signed(&public("box/1", "0.8.0", "ab")));
        let new = made_ready(&home, "0.9.0", "cd");
        let mut release = public("box/2", "0.9.0", "cd");
        match time {
            Some(time) => release["switchAt"] = time,
            None => drop(release.as_object_mut().unwrap().remove("switchAt")),
        }
        let (address, _asked) = releases(HashMap::from([(live.to_owned(), signed(&release))]));
        let keeper = keeper(dir.path(), &home, &address);
        let selected = || fs::read_to_string(home.join(kuvo_keeper::SELECTOR)).unwrap_or_default();
        let result = if taken {
            until("0.9.0 is on trial", || selected() == new)
        } else {
            until("it looked", || run.join("update.json").exists())
        };
        let said = fs::read_to_string(run.join("update.json")).unwrap_or_default();
        stop(keeper, &home);
        result.unwrap_or_else(|why| panic!("{why}. It says: {said}"));
        if !taken {
            assert_eq!(selected(), old);
            assert!(said.contains("\"failed\""), "{said}");
        }
    }
}
