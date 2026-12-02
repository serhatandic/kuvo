//! OpenSSH's local KnownHostsCommand reads Kuvo's confirmed host keys without contacting a host.

mod support;

#[test]
fn openssh_can_read_only_the_confirmed_host_keys_in_the_named_home() {
    let scratch = tempfile::tempdir().unwrap();
    let home = scratch.path().join("home with spaces");
    let known = home.join("ssh/known_hosts");
    let invoke = || {
        support::box_command(&home)
            .arg("ssh-known-hosts")
            .output()
            .unwrap()
    };
    // A first add has not yet saved any keys; this must not cause OpenSSH to fail.
    let empty = invoke();
    assert!(empty.status.success(), "{:?}", empty.stderr);
    assert!(empty.stdout.is_empty());

    std::fs::create_dir_all(known.parent().unwrap()).unwrap();
    let confirmed = b"lab ssh-ed25519 fixture\nother ssh-ed25519 fixture\n";
    std::fs::write(&known, confirmed).unwrap();
    let result = invoke();
    assert!(result.status.success(), "{:?}", result.stderr);
    assert_eq!(result.stdout, confirmed);
    assert_eq!(std::fs::read(known).unwrap(), confirmed);
}

#[cfg(unix)]
#[test]
fn the_configured_known_hosts_command_runs_with_its_original_arguments() {
    let scratch = tempfile::tempdir().unwrap();
    let home = scratch.path().join("home");
    let known = home.join("ssh/known_hosts");
    std::fs::create_dir_all(known.parent().unwrap()).unwrap();
    std::fs::write(&known, b"private ssh-ed25519 fixture\n").unwrap();
    let output = support::box_command(&home)
        .args(["ssh-known-hosts", "/usr/bin/printf", "%s\n", "custom ssh-ed25519 fixture"])
        .output().unwrap();
    assert!(output.status.success());
    assert_eq!(output.stdout, b"private ssh-ed25519 fixture\ncustom ssh-ed25519 fixture\n");
    let failed = support::box_command(&home).args(["ssh-known-hosts", "/usr/bin/false"])
        .output().unwrap();
    assert!(!failed.status.success());
}
