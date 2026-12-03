//! The box raises the open-files limit it starts with (launchd's 256), for itself and what it starts.
#![cfg(unix)]

use kuvo_os::process::{OPEN_FILES_WANTED, raise_open_files, raised_open_files};
use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};

#[test]
fn the_limit_rises_to_the_hard_limit_or_the_cap_and_only_upward() {
    assert_eq!(raised_open_files(Some(256), None, 10_240), Some(10_240));
    assert_eq!(raised_open_files(Some(256), Some(4_096), 10_240), Some(4_096));
    assert_eq!(raised_open_files(Some(256), Some(1_000_000), 10_240), Some(10_240));
    assert_eq!(raised_open_files(Some(20_000), Some(1_000_000), 10_240), None);
    assert_eq!(raised_open_files(Some(256), Some(256), 10_240), None);
    assert_eq!(raised_open_files(None, None, 10_240), None);
}

#[test]
fn a_process_at_launchds_256_is_raised_and_what_it_starts_inherits_it() {
    let before = getrlimit(Resource::Nofile);
    let launchd = Rlimit {
        current: Some(256),
        maximum: before.maximum,
    };
    setrlimit(Resource::Nofile, launchd).expect("lower the soft limit to launchd's");
    let hard = before.maximum;
    let expected = hard.map_or(OPEN_FILES_WANTED, |hard| hard.min(OPEN_FILES_WANTED));
    if expected > 256 {
        assert_eq!(raise_open_files(), Some(expected));
    }
    assert_eq!(getrlimit(Resource::Nofile).current, Some(expected.max(256)));
    // A program it starts (as the agent servers are) starts with the raised limit.
    let output = std::process::Command::new("/bin/sh")
        .args(["-c", "ulimit -n"])
        .output()
        .expect("run a shell");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        expected.max(256).to_string()
    );
    setrlimit(Resource::Nofile, before).expect("put the limit back");
}
