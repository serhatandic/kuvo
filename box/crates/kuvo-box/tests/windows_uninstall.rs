//! Run stopped uninstall against the real Windows Task Scheduler.

#![cfg(windows)]

mod support;

use kuvo_store::{home::Home, layout};
use std::fs;

#[test]
fn a_stopped_home_without_a_sign_in_task_can_be_uninstalled() {
    let scratch = tempfile::tempdir().unwrap();
    let home = Home::new(scratch.path().join("home")).unwrap();
    kuvo_os::windows::private_home(home.root(), true).unwrap();
    layout::open(&home).unwrap();
    fs::create_dir(home.run()).unwrap();

    for _ in 0..2 {
        let result = support::box_command_with(home.root(), &scratch.path().join("user"))
            .arg("uninstall")
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let answer: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(answer["result"], "uninstalled");
        assert_eq!(answer["stopped"], true);
        assert!(home.run().join("off").is_file());
    }
}
