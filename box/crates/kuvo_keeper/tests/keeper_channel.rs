//! The real keeper checks its channel's feed: a beta the fixed `beta` tag (GitHub's `latest` skips
//! prereleases), a release `latest`, and the other of the two once a person chose it. A scratch home, a stand-in for the releases that
//! answers nothing, nothing outside the test's own folder.
#![cfg(unix)]

use std::{
    fs,
    io::{BufRead as _, BufReader, Write as _},
    net::TcpListener,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

/// The path the keeper asks the stand-in for, running `version` where `betas` was chosen.
fn feed_checked_by(version: &str, betas: Option<bool>) -> String {
    feeds_checked_by(version, betas, None).remove(0)
}

/// As the running Kuvo has it written.
fn choose(home: &Path, betas: Option<bool>) {
    let file = home.join(kuvo_store::kuvo_updates::FILE);
    match betas {
        Some(betas) => kuvo_store::files::write_atomic(&file, format!(r#"{{"betas":{betas},"chosen_elsewhere":true}}"#).as_bytes()).unwrap(),
        None => kuvo_store::files::remove_file_synced(&file).unwrap(),
    }
}

/// Those it asks for, the last once `then` is chosen while it runs.
fn feeds_checked_by(version: &str, betas: Option<bool>, then: Option<bool>) -> Vec<String> {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join("profile");
    let home = dir.path().join("state");
    fs::create_dir_all(&profile).unwrap();
    fs::create_dir_all(home.join("run")).unwrap();
    fs::create_dir_all(home.join("bin")).unwrap();
    fs::write(home.join("bin/box-version"), format!("{version}\n")).unwrap();

    choose(&home, betas);

    // GitHub's releases, stood in: every request's path, answered "not found".
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let releases = format!("http://{}/releases", listener.local_addr().unwrap());
    let (asked, paths) = mpsc::channel();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let mut line = String::new();
            let _ = BufReader::new(&stream).read_line(&mut line);
            let path = line.split(' ').nth(1).unwrap_or_default().to_owned();
            let _ = stream.write_all(
                b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            );
            if asked.send(path).is_err() {
                return;
            }
        }
    });

    let mut keeper = Command::new(PathBuf::from(env!("CARGO_BIN_EXE_kuvo-keeper")))
        .args(["keep", "updates"])
        .env_clear()
        .env("HOME", &profile)
        .env("PATH", "/usr/bin:/bin")
        .env("KUVO_HOME", &home)
        .env("KUVO_TEST_RELEASES", &releases)
        .env(
            "KUVO_TEST_RELEASE_KEY",
            "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
        )
        .current_dir(&home)
        .stdin(Stdio::null())
        .spawn()
        .unwrap();
    let mut checked = vec![paths.recv_timeout(Duration::from_secs(60))];
    if then.is_some() && checked[0].is_ok() {
        // (Its next look by the clock is five minutes away.)
        choose(&home, then);
        checked.push(paths.recv_timeout(Duration::from_secs(60)));
    }
    // It stops when its home is turned off; else it's ended by its own PID.
    fs::write(home.join("run/off"), "").unwrap();
    let end = Instant::now() + Duration::from_secs(20);
    while keeper.try_wait().unwrap().is_none() {
        if Instant::now() >= end {
            let _ = keeper.kill();
            let _ = keeper.wait();
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }
    checked.into_iter().map(|path| path.expect("the keeper checks a feed")).collect()
}

#[test]
fn a_beta_computer_checks_the_beta_tag() {
    assert_eq!(
        feed_checked_by("0.8.0-beta.57", None),
        "/releases/download/beta/boxes.json"
    );
}

#[test]
fn a_stable_computer_checks_the_latest_release() {
    assert_eq!(
        feed_checked_by("0.8.0", None),
        "/releases/latest/download/boxes.json"
    );
}

#[test]
fn what_a_person_chose_counts_over_the_version_it_runs() {
    assert_eq!(
        feed_checked_by("0.8.0-beta.57", Some(false)),
        "/releases/latest/download/boxes.json"
    );
    assert_eq!(
        feed_checked_by("0.8.0", Some(true)),
        "/releases/download/beta/boxes.json"
    );
}

#[test]
fn a_choice_made_while_it_runs_is_checked_at_once() {
    assert_eq!(
        feeds_checked_by("0.8.0", None, Some(true)),
        ["/releases/latest/download/boxes.json", "/releases/download/beta/boxes.json"]
    );
}
