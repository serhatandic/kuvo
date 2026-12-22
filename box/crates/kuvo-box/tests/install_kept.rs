//! Installing again after Remove Kuvo, Keep Data goes on with what was kept, on Windows and Linux: in
//! a scratch account, where nothing starts by itself.

#![cfg(any(windows, target_os = "linux"))]

mod support;

use serde_json::{Value, json};
use std::{fs, path::Path};

const INSTALL: &str = if cfg!(windows) { "install-windows" } else { "install-linux" };

fn installed(user: &Path) -> Value {
    let home = user.join(".kuvo-code");
    let output = support::box_command_with(&home, user).args([INSTALL, "new"]).arg(user.join("no-release-is-needed")).arg(".kuvo-code").output().unwrap();
    serde_json::from_slice(&output.stdout).unwrap_or_else(|_| panic!("{output:?}"))
}

/// Kuvo as Keep Data leaves it, as it is once taking it up again was cut short, and as its removal
/// leaves it where the computer was turned off before anything went.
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
        // (It's an installed Kuvo again: another install leaves it alone.)
        assert_eq!(installed(&user)["result"], "refused");
    }
}

/// Quit Kuvo leaves it stopped, so opening the app (which runs the installer) starts it: with what it
/// has, and not as a new one. One that isn't quit is left alone.
#[test]
fn opening_the_app_starts_a_kuvo_that_was_quit() {
    let scratch = tempfile::tempdir().unwrap();
    let user = scratch.path().canonicalize().unwrap();
    let user = kuvo_os::platform::windows_conventional_path(&user).unwrap_or(user);
    let home = kuvo_store::home::Home::new(user.join(".kuvo-code")).unwrap();
    #[cfg(windows)]
    kuvo_os::windows::private_home(home.root(), true).unwrap();
    #[cfg(unix)]
    kuvo_store::files::create_private_dirs(home.root()).unwrap();
    kuvo_store::layout::publish(&home).unwrap();
    for (file, text) in [(if cfg!(windows) { "bin/kuvo-box.exe" } else { "bin/kuvo-start" }, ""), ("agents/sessions/ses_kept/session.json", "{}"), ("run/link.json", "{}")] {
        fs::create_dir_all(home.root().join(file).parent().unwrap()).unwrap();
        fs::write(home.root().join(file), text).unwrap();
    }
    assert_eq!(installed(&user)["result"], "refused", "it isn't quit");
    // (What of it is still stopping is waited for.)
    let stopping = kuvo_os::process::ProcessIdentity::read(std::process::id()).unwrap().unwrap();
    fs::write(home.run().join("box.pid"), stopping.pid.to_string()).unwrap();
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
