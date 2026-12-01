//! How a test starts a box: in its own home, and with a user folder of its own beside it, so
//! nothing it reads or writes is this account's (the coding agents' `~/.claude` and `~/.codex`
//! logs above all).

use std::path::{Path, PathBuf};

/// The user folder (`HOME`, and `USERPROFILE` on Windows) a test's box at `home` is given.
pub fn user_folder(home: &Path) -> PathBuf {
    home.join("user")
}

/// `kuvo-box` (or `KUVO_TEST_BIN`), with nothing of this account's environment: its home is
/// `home`, and its user folder `user_folder(home)`.
#[allow(dead_code)]
pub fn box_command(home: &Path) -> std::process::Command {
    box_command_with(home, &user_folder(home))
}

/// As `box_command`, with the user folder `user` (in the test's own temporary folder): for a
/// home whose layout is what's tested, which a user folder inside would change.
pub fn box_command_with(home: &Path, user: &Path) -> std::process::Command {
    let binary =
        std::env::var_os("KUVO_TEST_BIN").unwrap_or_else(|| env!("CARGO_BIN_EXE_kuvo-box").into());
    std::fs::create_dir_all(user).unwrap();
    let mut command = std::process::Command::new(binary);
    command
        .env_clear()
        .env("KUVO_HOME", home)
        .env("HOME", user)
        .env("USERPROFILE", user)
        .env("KUVO_TEST_NO_POWER_ASSERTIONS", "1");
    // Winsock loads the provider DLLs through SystemRoot in a cleared environment.
    #[cfg(windows)]
    command.env(
        "SystemRoot",
        std::env::var_os("SystemRoot").expect("Windows directory"),
    );
    command
}

/// Fails unless a box took the user folder it was given, `user`, as its answer to
/// `GET kuvo/folders/suggested` names the one it took: one reading another reads this account's.
#[allow(dead_code)]
pub fn assert_own_user_folder(user: &Path, suggested: &serde_json::Value) {
    let resolved = suggested["home"]
        .as_str()
        .unwrap_or_else(|| panic!("no home in {suggested}"));
    let given = user.canonicalize().unwrap();
    assert_eq!(
        Path::new(resolved).canonicalize().ok().as_deref(),
        Some(given.as_path()),
        "the box took {resolved} for its user folder, not the {} it was given",
        given.display(),
    );
}
