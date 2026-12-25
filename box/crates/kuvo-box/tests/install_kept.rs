//! Installing again after Remove Kuvo, Keep Data goes on with what was kept, and a Kuvo that stopped is
//! started again: in a scratch account, where nothing starts by itself. (A Mac's own is Kuvo Helper's to
//! start: what's here of it is that it's asked to, and that a start that fails changes nothing.)

mod support;

#[cfg(not(target_os = "macos"))]
use kuvo_os::process::ProcessIdentity;
use kuvo_store::home::Home;
use serde_json::Value;
#[cfg(not(target_os = "macos"))]
use serde_json::json;
use std::{
    collections::BTreeMap,
    ffi::OsStr,
    fs,
    path::{Path, PathBuf},
};

#[cfg(not(target_os = "macos"))]
const INSTALL: &str = if cfg!(windows) { "install-windows" } else { "install-linux" };

#[cfg(not(target_os = "macos"))]
fn installed(user: &Path) -> Value {
    installed_with(user, &[])
}

/// The installer's `new`, as the app runs it, with a test's own switches.
fn installed_with(user: &Path, switches: &[(&str, &OsStr)]) -> Value {
    let mut command = support::box_command_with(&user.join(".kuvo-code"), user);
    #[cfg(not(target_os = "macos"))]
    command.args([INSTALL, "new"]).arg(user.join("no-release-is-needed")).arg(".kuvo-code");
    #[cfg(target_os = "macos")]
    command.arg("install-media").arg(user.join("no-release-is-needed")).arg(".kuvo-code").arg(user.join("Fixture.app")).arg("--start");
    let output = command.envs(switches.iter().copied()).output().unwrap();
    serde_json::from_slice(&output.stdout).unwrap_or_else(|_| panic!("{output:?}"))
}

/// Kuvo as Keep Data leaves it, as it is once taking it up again was cut short, and as its removal
/// leaves it where the computer was turned off before anything went.
#[cfg(not(target_os = "macos"))]
#[test]
fn installing_again_goes_on_with_the_data_that_was_kept() {
    for (note, off) in [("removed", true), ("removed", false), ("removing", true), ("removal-asked", true)] {
        let scratch = tempfile::tempdir().unwrap();
        let user = scratch.path().canonicalize().unwrap();
        let user = kuvo_os::platform::windows_conventional_path(&user).unwrap_or(user);
        let home = kuvo_store::home::Home::new(user.join(".kuvo-code")).unwrap();
        #[cfg(windows)]
        kuvo_os::windows::private_home(home.root(), true).unwrap();
        #[cfg(unix)]
        kuvo_store::files::create_private_dirs(home.root()).unwrap();
        kuvo_store::layout::publish(&home).unwrap();
        for (file, text) in [
            (if cfg!(windows) { "bin/kuvo-box.exe" } else { "bin/kuvo-start" }, "".to_owned()),
            ("agents/sessions/ses_kept/session.json", "{}".to_owned()),
            ("run/link.json", "{}".to_owned()),
            (&format!("run/{note}.json"), json!({"choice": "keep", "after": 1, "removed": [], "signedOut": [], "kept": [], "problems": []}).to_string()),
        ] {
            fs::create_dir_all(home.root().join(file).parent().unwrap()).unwrap();
            fs::write(home.root().join(file), text).unwrap();
        }
        if off {
            fs::write(home.run().join("off"), "").unwrap();
        }
        // (What a server's installer asks before it says whether a code is needed.)
        #[cfg(target_os = "linux")]
        {
            let refused = support::box_command_with(home.root(), &user).args([INSTALL, "join"]).arg(user.join("no-release-is-needed")).arg(".kuvo-code").stdin(std::process::Stdio::null()).output().unwrap();
            assert_eq!(serde_json::from_slice::<Value>(&refused.stdout).unwrap()["result"], "refused", "{refused:?}");
            assert!(!home.root().join("trash").exists(), "a wrong code sets nothing aside");
        }
        let answer = installed(&user);
        assert_eq!(answer["result"], "done", "{answer}");
        assert!(home.root().join("agents/sessions/ses_kept/session.json").is_file(), "its sessions are where they were");
        assert!(!home.root().join("trash").exists(), "nothing was set aside");
        assert!(!home.run().join("off").exists() && !home.run().join(format!("{note}.json")).exists());
        // (It's an installed Kuvo again: another install only starts it.)
        assert_eq!(installed(&user)["result"], "done");
        assert!(!home.root().join("trash").exists());
    }
}

/// A Kuvo that's set up in a scratch account and doesn't run.
fn set_up() -> (tempfile::TempDir, PathBuf, Home) {
    let scratch = tempfile::tempdir().unwrap();
    let user = scratch.path().canonicalize().unwrap();
    let user = kuvo_os::platform::windows_conventional_path(&user).unwrap_or(user);
    let home = Home::new(user.join(".kuvo-code")).unwrap();
    #[cfg(windows)]
    kuvo_os::windows::private_home(home.root(), true).unwrap();
    #[cfg(unix)]
    kuvo_store::files::create_private_dirs(home.root()).unwrap();
    kuvo_store::layout::publish(&home).unwrap();
    for (file, text) in [(if cfg!(windows) { "bin/kuvo-box.exe" } else { "bin/kuvo-start" }, ""), ("agents/sessions/ses_kept/session.json", "{}"), ("run/link.json", "{}")] {
        fs::create_dir_all(home.root().join(file).parent().unwrap()).unwrap();
        fs::write(home.root().join(file), text).unwrap();
    }
    (scratch, user, home)
}

/// What a resident that is `process` leaves for its clients.
#[cfg(not(target_os = "macos"))]
fn record(home: &Home, process: &ProcessIdentity) {
    let record = json!({"formatVersion": 1, "pid": process.pid, "port": 1, "password": "secret", "kept": true, "startedAt": 1, "generation": "7a3cbb0e-6f0f-4a53-9d0b-0a4f0f9d4a01", "startIdentity": process.start_identity});
    fs::write(home.run().join("serve.json"), record.to_string()).unwrap();
}

#[cfg(not(target_os = "macos"))]
fn this_process() -> ProcessIdentity {
    ProcessIdentity::read(std::process::id()).unwrap().unwrap()
}

/// Quit Kuvo leaves it stopped, so opening the app (which runs the installer) starts it: with what it
/// has, and not as a new one.
#[cfg(not(target_os = "macos"))]
#[test]
fn opening_the_app_starts_a_kuvo_that_was_quit() {
    let (_scratch, user, home) = set_up();
    // (What of it is still stopping is waited for.)
    fs::write(home.run().join("box.pid"), std::process::id().to_string()).unwrap();
    fs::write(home.run().join("paused"), "").unwrap();
    let pid = home.run().join("box.pid");
    let paused = home.run().join("paused");
    let ends = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(1));
        let marked = paused.exists();
        fs::remove_file(pid).unwrap();
        marked
    });
    let answer = installed(&user);
    assert!(ends.join().unwrap(), "it stays marked until all of it has stopped");
    assert_eq!(answer["result"], "done", "{answer}");
    assert_eq!(answer["verdict"], "machine", "{answer}");
    assert!(!home.run().join("paused").exists());
    assert!(home.root().join("agents/sessions/ses_kept/session.json").is_file() && !home.root().join("trash").exists());
}

/// One that stopped without anyone asking is started just so, also where its keeper is still there, or
/// its last process number is another program's by now.
#[cfg(not(target_os = "macos"))]
#[test]
fn a_kuvo_that_stopped_is_started_with_what_it_has() {
    let (_scratch, user, home) = set_up();
    let before = fs::read(home.root().join("agents/sessions/ses_kept/session.json")).unwrap();
    let ended = ProcessIdentity { start_identity: "an earlier process".into(), ..this_process() };
    for keeper in [None, Some(std::process::id())] {
        record(&home, &ended);
        if let Some(keeper) = keeper {
            fs::write(home.run().join("box.pid"), keeper.to_string()).unwrap();
        }
        let began = std::time::Instant::now();
        let answer = installed(&user);
        assert_eq!((&answer["result"], &answer["verdict"]), (&json!("done"), &json!("machine")), "{answer}");
        assert!(began.elapsed() < std::time::Duration::from_secs(20), "a keeper that's there isn't waited for to stop");
    }
    assert_eq!(fs::read(home.root().join("agents/sessions/ses_kept/session.json")).unwrap(), before);
    assert!(!home.root().join("trash").exists() && !home.run().join("off").exists());
}

/// Never a second one: not beside one that runs, and not by two that ask at once.
#[cfg(not(target_os = "macos"))]
#[test]
fn a_kuvo_that_runs_or_is_being_started_is_never_started_again() {
    let (_scratch, user, home) = set_up();
    record(&home, &this_process());
    let answer = installed(&user);
    assert_eq!(answer["result"], "refused", "{answer}");

    fs::remove_file(home.run().join("serve.json")).unwrap();
    fs::create_dir_all(home.updates()).unwrap();
    let other = kuvo_store::locks::try_file_lock(&home.updates().join(".install-media.lock")).unwrap();
    let answer = installed(&user);
    assert_eq!((&answer["result"], &answer["verdict"]), (&json!("waits"), &json!("machine")), "{answer}");
    drop(other);
    assert_eq!(installed(&user)["result"], "done");
}

/// It says why it can't start, in words the app shows as they are.
#[cfg(not(target_os = "macos"))]
#[test]
fn a_kuvo_that_cant_write_its_files_says_so_instead_of_starting() {
    let (_scratch, user, home) = set_up();
    // (A folder where it tries whether files can be written.)
    fs::create_dir_all(home.run().join("keeper-room/in-the-way")).unwrap();
    let answer = installed(&user);
    assert_eq!(answer["result"], "failed", "{answer}");
    assert_eq!(answer["message"], "Kuvo can’t write its files on this computer. Free up some space on its disk first.");
    fs::remove_dir_all(home.run().join("keeper-room")).unwrap();
    assert_eq!(installed(&user)["result"], "done");
}

/// Everything in `folder`, by its path.
/// A Mac's own Kuvo in `home`, with an app to open it from.
#[cfg(unix)]
fn a_macs_own(user: &Path, home: &Home) {
    fs::create_dir_all(home.root().join("box")).unwrap();
    fs::write(home.root().join("box/kind"), "mac\n").unwrap();
    let program = home.bin().join("Kuvo Helper.app/Contents/MacOS/Kuvo Helper");
    fs::create_dir_all(program.parent().unwrap()).unwrap();
    fs::write(&program, "").unwrap();
    fs::create_dir_all(user.join("Fixture.app/Contents")).unwrap();
    fs::write(user.join("Fixture.app/Contents/Info.plist"), "<plist><dict><key>CFBundleIdentifier</key><string>run.kuvo.code.fixture</string></dict></plist>").unwrap();
}

/// Kept as Remove Kuvo keeps it, and as it's left where the app was deleted: a Mac's app, installed and
/// opened again, has Kuvo Helper start at login once more and starts Kuvo with all it had.
#[cfg(target_os = "macos")]
#[test]
fn a_mac_s_app_opened_again_starts_the_kuvo_that_was_kept() {
    use std::os::unix::fs::PermissionsExt as _;
    for left in [&["run/off", "run/removed.json"][..], &["run/paused"]] {
        let (_scratch, user, home) = set_up();
        a_macs_own(&user, &home);
        let tools = user.join("tools");
        fs::create_dir_all(&tools).unwrap();
        fs::create_dir_all(user.join("Library/LaunchAgents")).unwrap();
        // (Nothing of Kuvo's is known to launchd, until it's told of it.)
        fs::write(tools.join("launchctl"), format!("#!/bin/sh\necho \"$1\" >> '{0}/asked'\n[ \"$1\" = print ] && exit 1\n[ \"$1\" = bootstrap ] && [ -e '{1}/off' ] && exit 5\nexit 0\n", user.display(), home.run().display())).unwrap();
        fs::set_permissions(tools.join("launchctl"), fs::Permissions::from_mode(0o700)).unwrap();
        for mark in left {
            fs::write(home.root().join(mark), if mark.ends_with("json") { r#"{"choice":"keep","removed":[],"signedOut":[],"kept":[],"problems":[]}"# } else { "" }).unwrap();
        }
        let answer = installed_with(&user, &[("KUVO_TEST_UNINSTALL_TOOLS", tools.as_os_str())]);
        assert_eq!((&answer["verdict"], &answer["started"]), (&Value::from("ours"), &Value::from(true)), "{answer}");
        assert!(fs::read_to_string(user.join("asked")).unwrap().contains("bootstrap"));
        assert_eq!(fs::read_dir(user.join("Library/LaunchAgents")).unwrap().count(), 1, "it starts at login again");
        assert!(!home.run().join("off").exists() && !home.root().join("run/removed.json").exists());
        assert!(home.root().join("agents/sessions/ses_kept/session.json").exists());
    }
}

fn files_in(folder: &Path, found: &mut BTreeMap<PathBuf, Vec<u8>>) {
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() { files_in(&path, found) } else { found.insert(path.clone(), fs::read(path).unwrap()); }
    }
}

/// Whatever stops a start, the Kuvo that's set up here stays set up: it isn't marked off, nothing of it
/// is changed or set aside, and what starts it with the computer stays. So the next try is a start too.
#[test]
fn a_start_that_fails_leaves_the_kuvo_that_is_set_up_as_it_is() {
    let (_scratch, user, home) = set_up();
    let switches: Vec<(&str, PathBuf)>;
    #[cfg(windows)]
    let task = {
        // (A program that can't be run, and a sign-in task that's gone: making it again is part of the start.)
        fs::write(home.bin().join(kuvo_keeper::windows::STARTER), "").unwrap();
        fs::write(home.root().join(kuvo_keeper::SELECTOR), "versions/0.8.0-0123456789ab/bin").unwrap();
        switches = vec![("KUVO_TEST_WINDOWS_TASK", "1".into())];
        let task = kuvo_keeper::windows::StartupTask::for_home(home.root()).unwrap();
        assert!(!task.registered().unwrap());
        task
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let tools = user.join("tools");
        fs::create_dir_all(&tools).unwrap();
        let tool = |name: &str, body: &str| {
            fs::write(tools.join(name), format!("#!/bin/sh\n{body}\n")).unwrap();
            fs::set_permissions(tools.join(name), fs::Permissions::from_mode(0o700)).unwrap();
        };
        if cfg!(target_os = "macos") {
            a_macs_own(&user, &home);
            tool("launchctl", "echo 'Bootstrap failed: 5: Input/output error' >&2; exit 5");
            tool("open", "exit 1");
        } else {
            fs::write(home.bin().join("kuvo-start"), "exit 1\n").unwrap();
            tool("crontab", "cat >/dev/null");
        }
        switches = vec![("KUVO_TEST_UNINSTALL_TOOLS", tools)];
    }
    let mut before = BTreeMap::new();
    files_in(home.root(), &mut before);
    let switches: Vec<_> = switches.iter().map(|(name, value)| (*name, value.as_os_str())).collect();
    let answers = [installed_with(&user, &switches), installed_with(&user, &switches)];
    #[cfg(windows)]
    {
        let kept = task.registered();
        task.remove().unwrap();
        assert!(kept.unwrap(), "the sign-in task stays, and tries again each minute");
    }
    for answer in answers {
        assert_eq!(answer["result"], "failed", "{answer}");
        assert!(answer["message"].as_str().is_some_and(|message| !message.is_empty()), "{answer}");
    }
    let mut after = BTreeMap::new();
    files_in(home.root(), &mut after);
    for (file, bytes) in &before {
        assert_eq!(after.get(file), Some(bytes), "{} was changed", file.display());
    }
    assert!(!home.run().join("off").exists() && !home.root().join("trash").exists());
}

/// A disk image or a setup over data from before 0.8.0 names 0.8.0 to download, whatever version its own
/// release requires, and changes nothing.
#[cfg(unix)]
#[test]
fn a_release_that_requires_a_later_stop_still_sends_older_data_through_0_8_0() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use ed25519_dalek::Signer as _;
    use serde_json::json;

    let scratch = tempfile::tempdir().unwrap();
    let user = scratch.path().canonicalize().unwrap();
    let home = Home::new(user.join(".kuvo-code")).unwrap();
    let key = ed25519_dalek::SigningKey::from_bytes(&[7; 32]);
    let public = STANDARD.encode(key.verifying_key().as_bytes());
    let media = user.join("media");
    fs::create_dir_all(&media).unwrap();
    fs::write(media.join("pack.tar.gz"), "").unwrap();
    let pack = json!({"url": "https://example.invalid/pack.tar.gz", "sha256": "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"});
    let target = kuvo_keeper::manifest::local_target().unwrap();
    let manifest = json!({"kuvo": "box/2", "version": "1.2.0", "requires": "0.9.0", "spreads": true, "launch": "rust",
        "switchAt": "2026-01-01T00:00:00Z", "pack": pack, "packs": {target: pack}}).to_string();
    let signature = key.sign(format!("kuvo-box v1\n{manifest}").as_bytes());
    fs::write(media.join("boxes.json"), json!({"key": public, "manifest": STANDARD.encode(&manifest),
        "signature": STANDARD.encode(signature.to_bytes())}).to_string()).unwrap();
    let mut command = support::box_command_with(home.root(), &user);
    if cfg!(target_os = "macos") {
        let app = user.join("Fixture.app");
        fs::create_dir_all(app.join("Contents")).unwrap();
        fs::write(app.join("Contents/Info.plist"), "<plist><dict><key>CFBundleIdentifier</key><string>run.kuvo.code.fixture</string></dict></plist>").unwrap();
        let earlier = user.join("Library/Application Support/run.kuvo.code.fixture/opencode/data");
        fs::create_dir_all(&earlier).unwrap();
        fs::write(earlier.join("opencode.db"), "sessions").unwrap();
        command.arg("install-media").arg(&media).arg(".kuvo-code").arg(app);
    } else {
        kuvo_store::files::create_private_dirs(home.root()).unwrap();
        kuvo_store::layout::publish(&home).unwrap();
        command.args(["install-linux", "new"]).arg(&media).arg(".kuvo-code");
    }
    let mut before = BTreeMap::new();
    files_in(&user, &mut before);
    let output = command.env("KUVO_TEST_RELEASE_KEY", public).output().unwrap();
    let answer: Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|_| panic!("{output:?}"));
    assert_eq!(answer["result"], "refused", "{answer}");
    assert_eq!(answer["download"]["label"], "Download Kuvo 0.8.0", "{answer}");
    assert!(answer["download"]["url"].as_str().is_some_and(|url| url.contains("/v0.8.0")), "{answer}");
    let mut after = BTreeMap::new();
    files_in(&user, &mut after);
    for (file, bytes) in &before {
        assert_eq!(after.get(file), Some(bytes), "{} was changed", file.display());
    }
}

/// An All Data that was cut short (the computer went off) is finished by the next install, whatever comes
/// of that one.
#[test]
fn the_next_install_finishes_a_removal_that_was_cut_short() {
    let scratch = tempfile::tempdir().unwrap();
    let user = scratch.path().canonicalize().unwrap();
    let user = kuvo_os::platform::windows_conventional_path(&user).unwrap_or(user);
    let receipts = user.join(".kuvo-code-removal-receipts");
    kuvo_store::files::create_private_dirs(&receipts).unwrap();
    for file in ["box/vault/key.json", "data/opencode/auth.json", "agents/codex/accounts/c3d4e5f6/auth.json"] {
        let file = receipts.join("erase-removal-1").join(file);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, "{}").unwrap();
    }
    #[cfg(target_os = "macos")]
    {
        fs::create_dir_all(user.join("Fixture.app/Contents")).unwrap();
        fs::write(user.join("Fixture.app/Contents/Info.plist"), "<plist><dict><key>CFBundleIdentifier</key><string>run.kuvo.code.fixture</string></dict></plist>").unwrap();
    }
    let answer = installed_with(&user, &[]);
    assert!(!receipts.exists(), "{answer}");
}
