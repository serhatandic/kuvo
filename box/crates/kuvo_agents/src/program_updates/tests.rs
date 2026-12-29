#[cfg(unix)]
#[path = "../../../../test/program.rs"]
mod test_program;

use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;

#[test]
fn opencode_2_4_4_reports_a_v_prefixed_version() {
    assert_eq!(version_in("opencode v2.4.4\n").as_deref(), Some("2.4.4"));
}

#[test]
fn versions_are_read_and_compared_part_by_part() {
    assert_eq!(
        version_in("2.1.156 (Claude Code)").as_deref(),
        Some("2.1.156")
    );
    assert_eq!(
        version_in("codex-cli 0.159.3-alpha.2\n").as_deref(),
        Some("0.159.3-alpha.2")
    );
    assert_eq!(version_in("no version"), None);
    assert!(compare_versions("0.9.0", "0.10.0").is_lt());
    assert!(compare_versions("1.2", "1.2.0").is_eq());
    assert!(compare_versions("1.0.0-beta", "1.0.0").is_lt());
    assert!(compare_versions("1.0.0-beta", "1.0.0-alpha").is_gt());
    assert!(compare_versions("0.160.0-alpha.19", "0.160.0-alpha.9").is_gt());
    assert!(compare_versions("0.160.0-alpha.2", "0.160.0-alpha.2.1").is_lt());
    assert!(compare_versions("0.160.0-alpha.19", "0.160.0").is_lt());
    assert!(compare_versions("1.0.0-rc-1.2", "1.0.0-rc-1.10").is_lt());
    assert!(compare_versions("1.0.0+5", "1.0.0+6").is_eq());
    let outdated = |installed: &str, latest: &str| Maintenance {
        installed: Some(installed.into()),
        latest: Some(latest.into()),
        ..Maintenance::default()
    };
    assert!(outdated("0.158.0", "0.159.3").is_outdated());
    assert!(!outdated("0.159.3", "0.159.3").is_outdated());
    assert!(!Maintenance::default().is_outdated());
}

#[test]
fn only_a_version_written_as_one_reaches_an_installers_command() {
    for version in ["0.180.0-alpha.19", "1.0.0+build.7"] {
        assert!(versions::is_written_plainly(version));
    }
    for version in ["", "1.0.0; rm -rf ~", "1.0.0'", "$(id)", "--help", "1.0.0\n2"] {
        assert!(!versions::is_written_plainly(version), "{version}");
    }
}

#[test]
fn an_install_is_owned_by_where_it_really_is() {
    let prefix = |path: &str| npm_global_prefix(path, "@openai/codex");
    assert_eq!(
        prefix("/opt/homebrew/lib/node_modules/@openai/codex/bin/codex.js").as_deref(),
        Some("/opt/homebrew")
    );
    assert_eq!(
        prefix("/lib/node_modules/@openai/codex/bin/codex.js").as_deref(),
        Some("/")
    );
    // Someone else's node_modules (a project's) is yours to update.
    assert_eq!(
        prefix("/work/app/node_modules/x/lib/node_modules/@openai/codex/bin/codex.js"),
        None
    );
    // Mise's npm backend lays out its tools the same way; its Node's globals are npm's.
    assert_eq!(
        prefix(
            "/home/me/.local/share/mise/installs/npm-openai-codex/1.0/lib/node_modules/@openai/codex/bin/codex.js"
        ),
        None
    );
    assert_eq!(
        prefix("/home/me/.local/share/mise/installs/node/22/lib/node_modules/@openai/codex/bin/codex.js").as_deref(),
        Some("/home/me/.local/share/mise/installs/node/22"),
    );
    assert_eq!(
        homebrew_keg("/opt/homebrew/Cellar/codex/0.159.3/bin/codex"),
        Some(versions::Keg {
            cask: false,
            name: "codex".into(),
            prefix: "/opt/homebrew".into()
        }),
    );
    assert_eq!(
        homebrew_keg("/opt/homebrew/Caskroom/codex/0.159.3/codex"),
        Some(versions::Keg {
            cask: true,
            name: "codex".into(),
            prefix: "/opt/homebrew".into()
        }),
    );
    assert_eq!(homebrew_keg("/usr/local/bin/codex"), None);
    let formula = r#"{"formulae":[{"versions":{"stable":"0.159.3"}}]}"#;
    assert_eq!(
        versions::homebrew_latest(formula, false).as_deref(),
        Some("0.159.3")
    );
    let cask = r#"{"casks":[{"version":"0.160.0,abc"}]}"#;
    assert_eq!(
        versions::homebrew_latest(cask, true).as_deref(),
        Some("0.160.0")
    );
    assert_eq!(
        versions::homebrew_latest(r#"{"casks":[{"version":"latest"}]}"#, true),
        None
    );
}

#[test]
fn a_program_is_shown_as_you_type_it() {
    assert_eq!(shown_name(Path::new("/home/me/.local/bin/codex")), "codex");
    assert_eq!(shown_name(Path::new("/home/me/bin/codex.CMD")), "codex");
    assert_eq!(shown_name(Path::new("/home/me/bin/codex.exe")), "codex");
    assert_eq!(shown_name(Path::new("/opt/tools/codex.js")), "codex.js");
}

#[test]
fn what_an_installer_printed_is_read_as_words() {
    let printed = "\x1b[1;31merror\x1b[0m:\x1b[3Cfailed\x1b]0;title\x07\x1b(B\x1b[2Hnext";
    assert_eq!(versions::plain(printed), "error:   failed\nnext");
}

/// A stand-in account whose program a test updates, counting what it's told.
struct Stand {
    definition: Option<Definition>,
    told: AtomicUsize,
}

impl Program for Stand {
    fn program(&self) -> &str {
        "stand"
    }
    fn provider(&self) -> String {
        "stand-cli".into()
    }
    fn name(&self) -> String {
        "Stand".into()
    }
    fn definition(&self) -> Option<Definition> {
        self.definition.clone()
    }
    fn updated(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {
            self.told.fetch_add(1, Ordering::SeqCst);
        })
    }
}

fn updates(home: &tempfile::TempDir, account: Arc<Stand>) -> (ProgramUpdates, Arc<AtomicUsize>) {
    let changes = Arc::new(AtomicUsize::new(0));
    let counted = changes.clone();
    let accounts: Accounts = Arc::new(move || vec![account.clone() as Arc<dyn Program>]);
    let changed = Arc::new(move |_: &str, _: Option<&UpdateResult>| {
        counted.fetch_add(1, Ordering::SeqCst);
    });
    (ProgramUpdates::at(home.path(), accounts, changed), changes)
}

#[tokio::test]
async fn one_its_installer_cant_update_says_so_and_can_be_forgotten() {
    let home = tempfile::tempdir().unwrap();
    let account = Arc::new(Stand {
        definition: None,
        told: AtomicUsize::new(0),
    });
    let (updates, changes) = updates(&home, account.clone());
    let result = updates.update(account.clone()).await;
    assert_eq!(result.message.as_deref(), Some("Stand isn't installed."));
    let Some(ProgramUpdate::Failed { at, .. }) = updates.update_of("stand", None) else {
        panic!("It didn't fail.");
    };
    assert!(!updates.is_updating("stand"));
    // Told as it started and as it ended.
    assert_eq!(changes.load(Ordering::SeqCst), 2);
    assert_eq!(account.told.load(Ordering::SeqCst), 0);
    // Seen as an older one, it stays; seen as itself, it's gone for every client.
    assert!(!updates.forget("stand", Some(at + 1)));
    assert!(updates.forget("stand", Some(at)));
    assert_eq!(updates.update_of("stand", None), None);
}

#[test]
fn side_by_side_keeps_leased_old_version_until_last_release_and_deletes_it() {
    let home = tempfile::tempdir().unwrap();
    let bin = home.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let source = bin.join("stand");
    std::fs::write(&source, b"version-1-binary-payload").unwrap();

    let staged_v1 = store::prepare(home.path(), "stand", &source, None).unwrap();
    let v1_dir = staged_v1.version_dir.clone().unwrap();
    let v1_exe = staged_v1.executable.clone();
    assert!(v1_exe.is_file());
    assert!(!store::is_outdated_executable(home.path(), "stand", &v1_exe));

    // Two concurrent holders take leases on v1; the launch helper drops its own.
    let holder_a = store::Lease::acquire_for_executable(&v1_exe).unwrap();
    let holder_b = store::Lease::acquire_for_executable(&v1_exe).unwrap();
    drop(staged_v1);

    // Update replaces the user's binary and stages v2 beside v1.
    std::fs::write(&source, b"version-2-binary-payload-updated").unwrap();
    store::stage_current(home.path(), "stand", &source, None).unwrap();
    let staged_v2 = store::prepare(home.path(), "stand", &source, None).unwrap();
    let v2_dir = staged_v2.version_dir.clone().unwrap();
    let v2_exe = staged_v2.executable.clone();
    drop(staged_v2);

    assert_ne!(v1_dir, v2_dir);
    assert!(v1_dir.is_dir(), "v1 must stay while holders lease it");
    assert!(v2_dir.is_dir(), "v2 must be staged beside v1");
    assert!(store::is_outdated_executable(home.path(), "stand", &v1_exe));
    assert!(!store::is_outdated_executable(home.path(), "stand", &v2_exe));

    // Releasing the first holder keeps v1 alive for the second.
    drop(holder_a);
    assert!(v1_dir.is_dir(), "v1 must stay until the last holder drops");

    // Releasing the last holder deletes v1 right away while v2 remains.
    drop(holder_b);
    assert!(!v1_dir.exists(), "v1 must be removed once nothing uses it");
    assert!(v2_dir.is_dir(), "current v2 must remain");
}

#[cfg(unix)]
#[test]
fn a_fork_waiting_to_exec_does_not_keep_a_released_program_version() {
    use std::{
        io::{Read, Write},
        os::unix::{net::UnixStream, process::CommandExt},
        process::Command,
        time::Duration,
    };

    let home = tempfile::tempdir().unwrap();
    let source = home.path().join("stand");
    std::fs::write(&source, b"v1").unwrap();
    let v1 = store::prepare(home.path(), "stand", &source, None).unwrap();
    let v1_dir = v1.version_dir.clone().unwrap();
    std::fs::write(&source, b"v2").unwrap();
    let v2 = store::prepare(home.path(), "stand", &source, None).unwrap();
    let v2_dir = v2.version_dir.clone().unwrap();
    assert!(v1_dir.is_dir(), "the active lease must keep v1");

    // A different worker is starting a process: between fork and exec it has
    // copies of the parent's file descriptors, including the old version's
    // close-on-exec lease. Keep that interval open until the parent drops it.
    let (mut parent, mut child) = UnixStream::pair().unwrap();
    parent
        .set_read_timeout(Some(Duration::from_secs(15)))
        .unwrap();
    child
        .set_read_timeout(Some(Duration::from_secs(30)))
        .unwrap();
    let directory = home.path().to_owned();
    let starter = std::thread::spawn(move || {
        let mut command = Command::new("/bin/sh");
        command
            .args(["-c", "exit 0"])
            .current_dir(directory)
            .env_clear();
        // SAFETY: the pre-exec closure only reads and writes fixed bytes on an
        // already opened Unix socket; no allocation, locks or other Rust work.
        unsafe {
            command.pre_exec(move || {
                child.write_all(b"r")?;
                child.read_exact(&mut [0])?;
                Ok(())
            });
        }
        command.status()
    });
    let started = parent.read_exact(&mut [0]);
    drop(v1);
    let removed = !v1_dir.exists();
    // Always release and wait for the spawned process before asserting.
    let released = parent.write_all(b"g");
    let status = starter.join().unwrap().unwrap();
    started.unwrap();
    released.unwrap();
    assert!(status.success());
    assert!(
        removed,
        "v1 must be deleted at its last lease drop, even before the child execs"
    );
    assert!(v2_dir.is_dir(), "current v2 must remain");
}

#[test]
fn startup_sweeps_unused_versions_retired_dirs_and_legacy_markers() {
    let home = tempfile::tempdir().unwrap();
    let bin = home.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let source = bin.join("stand");

    std::fs::write(&source, b"v1").unwrap();
    let v1 = store::prepare(home.path(), "stand", &source, None).unwrap();
    let v1_dir = v1.version_dir.clone().unwrap();
    let leased_v1 = store::Lease::acquire_for_executable(&v1.executable).unwrap();
    drop(v1);

    std::fs::write(&source, b"v2").unwrap();
    let v2 = store::prepare(home.path(), "stand", &source, None).unwrap();
    let v2_dir = v2.version_dir.clone().unwrap();
    // Hold v2 during v3 staging, then drop v2 AFTER v3 without triggering another sweep —
    // simulate a leftover unleased dir by creating a third stale version directly.
    drop(v2);

    std::fs::write(&source, b"v3").unwrap();
    let v3 = store::prepare(home.path(), "stand", &source, None).unwrap();
    let v3_dir = v3.version_dir.clone().unwrap();
    drop(v3);

    let program_dir = store::program_root(home.path(), "stand");
    let stale_dir = program_dir.join("v_deadbeef00000000");
    std::fs::create_dir_all(&stale_dir).unwrap();
    std::fs::write(stale_dir.join(".ready"), b"").unwrap();
    let retired_dir = program_dir.join(".retired-leftover");
    std::fs::create_dir_all(&retired_dir).unwrap();
    let staging_dir = program_dir.join(".staging-aborted");
    std::fs::create_dir_all(&staging_dir).unwrap();
    let legacy_draining = home.path().join("agents/program-draining");
    let legacy_installing = home.path().join("agents/program-installing");
    std::fs::create_dir_all(&legacy_draining).unwrap();
    std::fs::create_dir_all(&legacy_installing).unwrap();
    std::fs::write(legacy_draining.join("stand.json"), b"{}").unwrap();

    // Creating ProgramUpdates runs the startup sweep.
    let account = Arc::new(Stand {
        definition: None,
        told: AtomicUsize::new(0),
    });
    let _ = updates(&home, account);

    assert!(v1_dir.is_dir(), "actively leased v1 must survive startup sweep");
    assert!(v3_dir.is_dir(), "current v3 must survive startup sweep");
    assert!(!v2_dir.exists(), "unused v2 was already cleaned");
    assert!(!stale_dir.exists(), "unleased stale version must be swept");
    assert!(!retired_dir.exists(), "retired dir must be swept");
    assert!(!staging_dir.exists(), "aborted staging dir must be swept");
    assert!(!legacy_draining.exists(), "legacy drain markers must be swept");
    assert!(!legacy_installing.exists(), "legacy install markers must be swept");

    drop(leased_v1);
    assert!(!v1_dir.exists(), "v1 is removed as soon as its lease drops");
}

#[test]
#[ignore = "helper spawned by running_native_executable_does_not_block_side_by_side_update"]
fn hold_open_helper() {
    let started = std::env::var_os("KUVO_STORE_TEST_STARTED").unwrap();
    let gate = std::env::var_os("KUVO_STORE_TEST_GATE").unwrap();
    std::fs::write(&started, b"ready").unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !Path::new(&gate).exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

#[test]
fn running_native_executable_does_not_block_side_by_side_update() {
    let home = tempfile::tempdir().unwrap();
    let bin = home.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let current_exe = std::env::current_exe().unwrap();
    let name = if cfg!(windows) { "stand.exe" } else { "stand" };
    let source = bin.join(name);
    std::fs::copy(&current_exe, &source).unwrap();

    let staged_v1 = store::prepare(home.path(), "stand", &source, None).unwrap();
    let v1_dir = staged_v1.version_dir.clone().unwrap();
    let v1_exe = staged_v1.executable.clone();
    let holder_lease = store::Lease::acquire_for_executable(&v1_exe).unwrap();
    drop(staged_v1);

    let started = home.path().join("started");
    let gate = home.path().join("gate");
    let mut child = std::process::Command::new(&v1_exe)
        .args([
            "--exact",
            "program_updates::tests::hold_open_helper",
            "--ignored",
            "--nocapture",
        ])
        .env("KUVO_STORE_TEST_STARTED", &started)
        .env("KUVO_STORE_TEST_GATE", &gate)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while !started.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "staged native executable did not start in time"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }

    // While v1 is actively running, overwrite the user's binary in place (on Windows this fails
    // with sharing violation if the child ran directly from `source`) and stage v2 beside v1.
    let mut v2_bytes = std::fs::read(&current_exe).unwrap();
    v2_bytes.extend_from_slice(b"kuvo-v2-marker");
    std::fs::write(&source, &v2_bytes).unwrap();
    store::stage_current(home.path(), "stand", &source, None).unwrap();

    let staged_v2 = store::prepare(home.path(), "stand", &source, None).unwrap();
    let v2_dir = staged_v2.version_dir.clone().unwrap();
    drop(staged_v2);
    assert_ne!(v1_dir, v2_dir);
    assert!(v1_dir.is_dir(), "v1 must stay while running process holds lease");
    assert!(v2_dir.is_dir(), "v2 must be staged side by side");

    // Let the running v1 process exit, wait for it, then drop the holder lease.
    std::fs::write(&gate, b"go").unwrap();
    let status = child.wait().unwrap();
    assert!(status.success(), "v1 child exited with {status}");
    drop(holder_lease);

    assert!(!v1_dir.exists(), "v1 must be deleted after the running executable exits");
    assert!(v2_dir.is_dir(), "v2 must remain after v1 cleanup");
}

#[test]
fn news_of_a_version_moved_past_is_none() {
    let home = tempfile::tempdir().unwrap();
    let account = Arc::new(Stand {
        definition: None,
        told: AtomicUsize::new(0),
    });
    let (updates, _) = updates(&home, account);
    let at = now_ms();
    lock(&updates.kept).insert(
        "stand".into(),
        ProgramUpdate::Updated {
            version: "1.1.0".into(),
            at,
        },
    );
    assert!(updates.update_of("stand", Some("1.1.0")).is_some());
    assert_eq!(updates.update_of("stand", Some("1.2.0")), None);
    lock(&updates.kept).insert(
        "stand".into(),
        ProgramUpdate::Current {
            version: "1.1.0".into(),
            at: at - NEWS_KEPT - 1,
        },
    );
    assert_eq!(updates.update_of("stand", None), None);
}

#[cfg(unix)]
mod programs {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    /// A program at `<home>/.codex/bin/stand` (its own installer's), whose `update` moves it to
    /// `to` (or leaves it, saying why).
    fn program(home: &Path, to: Option<&str>) -> Definition {
        let bin = home.join(".codex/bin");
        std::fs::create_dir_all(&bin).unwrap();
        let version = home.join("version");
        std::fs::write(&version, "1.0.0").unwrap();
        let update = match to {
            Some(to) => format!(
                "printf {to} > '{}'; printf '\\n' >> \"$0\"",
                version.display()
            ),
            None => "echo 'no network' >&2; exit 1".into(),
        };
        let script = format!(
            "#!/bin/sh\nif [ \"$1\" = update ]; then {update}; else printf 'stand %s\\n' \"$(cat '{}')\"; fi\n",
            version.display()
        );
        let executable = bin.join("stand");
        super::test_program::write(&executable, script).unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755)).unwrap();
        Definition {
            name: "Stand".into(),
            executable,
            npm_package: None,
            native: Some(Native {
                args: vec!["update".into()],
                markers: vec!["/.codex/".into()],
                dist_tag: None,
            }),
            early: None,
        }
    }

    #[tokio::test]
    async fn an_update_that_moves_the_version_is_updated_and_every_account_runs_it() {
        let home = tempfile::tempdir().unwrap();
        let account = Arc::new(Stand {
            definition: Some(program(home.path(), Some("1.1.0"))),
            told: AtomicUsize::new(0),
        });
        let (updates, _) = updates(&home, account.clone());
        let found = updates
            .maintenance(account.definition.as_ref().unwrap(), Newest::Read)
            .await;
        assert_eq!(found.installed.as_deref(), Some("1.0.0"));
        assert_eq!(found.shown.as_deref(), Some("stand update"));
        let running = updates.update(account.clone());
        assert!(updates.is_updating("stand"));
        assert!(matches!(
            updates.update_of("stand", None),
            Some(ProgramUpdate::Updating { .. })
        ));
        let result = running.await;
        assert_eq!(
            (result.updated, result.version.as_deref()),
            (true, Some("1.1.0"))
        );
        assert!(matches!(
            updates.update_of("stand", Some("1.1.0")),
            Some(ProgramUpdate::Updated { .. })
        ));
        assert_eq!(account.told.load(Ordering::SeqCst), 1);
        // The updated version is staged under run/agents/programs/stand.
        assert!(store::program_root(home.path(), "stand").join("current").is_file());
    }

    #[tokio::test]
    async fn stalled_download_retries_once_and_failure_keeps_the_installed_program() {
        for (error, attempts) in [("StallTimeoutError: Download stalled", 2), ("permission denied", 1)] {
            let home = tempfile::tempdir().unwrap();
            let definition = program(home.path(), None);
            let executable = definition.executable.clone();
            let count = home.path().join("attempts");
            let script = std::fs::read_to_string(&executable).unwrap().replace(
                "echo 'no network'",
                &format!("echo x >> '{}'; echo 'TOKEN=private_fixture'; echo 'Token: private_fixture'; echo 'npm_private_fixture ghp_private_fixture github_pat_private_fixture'; echo '{error}'", count.display()),
            );
            super::test_program::write(&executable, script).unwrap();
            let account = Arc::new(Stand { definition: Some(definition), told: AtomicUsize::new(0) });
            let (updates, _) = updates(&home, account.clone());
            let result = updates.update(account).await;
            assert_eq!(std::fs::read_to_string(count).unwrap().lines().count(), attempts);
            assert_eq!(installed_version(&executable).await.as_deref(), Some("1.0.0"));
            assert_eq!(result.version.as_deref(), Some("1.0.0"));
            assert!(!result.updated);
            let Some(ProgramUpdate::Failed { message, reason, .. }) = updates.update_of("stand", None) else {
                panic!("expected a recorded failure");
            };
            assert!(!message.contains("private_fixture"));
            assert_eq!(reason.unwrap().lines().count(), 1);
        }
    }

    #[tokio::test]
    async fn a_second_download_can_finish_without_publishing_a_failure() {
        let home = tempfile::tempdir().unwrap();
        let definition = program(home.path(), Some("1.1.0"));
        let executable = &definition.executable;
        let script = std::fs::read_to_string(executable).unwrap().replace(
            "then printf 1.1.0",
            "then if [ ! -f started ]; then touch started; echo 'Download stalled' >&2; exit 1; fi; printf 1.1.0",
        );
        std::fs::write(executable, script).unwrap();
        let account = Arc::new(Stand { definition: Some(definition), told: AtomicUsize::new(0) });
        let (updates, _) = updates(&home, account.clone());
        let result = updates.update(account.clone()).await;
        assert_eq!(result.version.as_deref(), Some("1.1.0"));
        assert!(matches!(updates.update_of("stand", None), Some(ProgramUpdate::Updated { .. })));
        assert_eq!(account.told.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn one_left_as_it_was_says_why_in_the_installers_words() {
        let home = tempfile::tempdir().unwrap();
        let account = Arc::new(Stand {
            definition: Some(program(home.path(), None)),
            told: AtomicUsize::new(0),
        });
        let (updates, _) = updates(&home, account.clone());
        let result = updates.update(account.clone()).await;
        assert!(!result.updated);
        assert_eq!(
            result.message.as_deref(),
            Some("Stand is still 1.0.0 after “stand update”.\n\nno network")
        );
        // What the person may be shown is made with it, and holds none of what the program printed.
        assert_eq!(result.reason.as_deref(), Some("Stand is still 1.0.0 after “stand update”."));
        let Some(ProgramUpdate::Failed { message, reason, .. }) = updates.update_of("stand", None) else {
            panic!("its failure is kept");
        };
        assert_eq!((Some(message), reason), (result.message.clone(), result.reason.clone()));
        assert_eq!(account.told.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn an_updater_that_finds_nothing_newer_leaves_it_up_to_date() {
        let home = tempfile::tempdir().unwrap();
        let definition = program(home.path(), None);
        let script = std::fs::read_to_string(&definition.executable).unwrap().replace("exit 1", "exit 0");
        std::fs::write(&definition.executable, script).unwrap();
        let account = Arc::new(Stand { definition: Some(definition), told: AtomicUsize::new(0) });
        let (updates, _) = updates(&home, account.clone());
        assert!(!updates.update(account).await.updated);
        assert!(matches!(updates.update_of("stand", None), Some(ProgramUpdate::Current { .. })));
    }

    #[tokio::test]
    async fn one_update_per_program_runs_at_a_time() {
        let home = tempfile::tempdir().unwrap();
        let count_file = home.path().join("invocations");
        let bin = home.path().join(".codex/bin");
        std::fs::create_dir_all(&bin).unwrap();
        let version = home.path().join("version");
        std::fs::write(&version, "1.0.0").unwrap();
        let script = format!(
            "#!/bin/sh\nif [ \"$1\" = update ]; then echo x >> '{}'; sleep 0.15; printf 1.1.0 > '{}'; printf '\\n' >> \"$0\"; else printf 'stand %s\\n' \"$(cat '{}')\"; fi\n",
            count_file.display(),
            version.display(),
            version.display()
        );
        let executable = bin.join("stand");
        super::test_program::write(&executable, script).unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755)).unwrap();
        let account = Arc::new(Stand {
            definition: Some(Definition {
                name: "Stand".into(),
                executable,
                npm_package: None,
                native: Some(Native {
                    args: vec!["update".into()],
                    markers: vec!["/.codex/".into()],
                    dist_tag: None,
                }),
                early: None,
            }),
            told: AtomicUsize::new(0),
        });
        let (updates, _) = updates(&home, account.clone());
        let (first, second) = tokio::join!(
            updates.update(account.clone()),
            updates.update(account.clone()),
        );
        assert!(first.updated);
        assert!(second.updated);
        assert_eq!(
            std::fs::read_to_string(&count_file).unwrap().lines().count(),
            1
        );
        assert_eq!(account.told.load(Ordering::SeqCst), 1);
    }
}

/// Writes `text` at `root/relative`, a program where `run`.
fn put(root: &Path, relative: &str, text: &str) -> PathBuf {
    let path = root.join(relative);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, text).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    path
}

/// What a staged version holds, as paths in it (its marker left out).
fn staged_files(dir: &Path) -> Vec<String> {
    fn walk(root: &Path, dir: &Path, found: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if entry.file_type().unwrap().is_dir() {
                walk(root, &path, found);
            } else if entry.file_name() != ".ready" {
                let relative = path.strip_prefix(root).unwrap();
                found.push(relative.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    let mut found = Vec::new();
    walk(dir, dir, &mut found);
    found.sort();
    found
}

/// 11-29: Codex from its own installer ran from a copy of `bin/codex` alone, and every command
/// failed for want of the `codex-code-mode-host` beside it.
#[cfg(unix)]
#[test]
fn codex_from_its_own_installer_is_staged_with_every_program_its_release_has() {
    let home = tempfile::tempdir().unwrap();
    let you = home.path().join("you");
    let standalone = you.join(".codex/packages/standalone");
    let release = standalone.join("releases/0.172.0-aarch64-apple-darwin");
    put(&release, "bin/codex", "codex 0.172.0");
    put(&release, "bin/codex-code-mode-host", "host");
    put(&release, "bin/codex-exec-server", "exec server");
    put(&release, "codex-path/rg", "rg");
    put(&release, "codex-resources/voice/manifest.json", "{}");
    put(
        &release,
        "codex-package.json",
        r#"{"layoutVersion":1,"version":"0.172.0","entrypoint":"bin/codex","execServer":"bin/codex-exec-server","resourcesDir":"codex-resources","pathDir":"codex-path"}"#,
    );
    std::os::unix::fs::symlink("bin/codex", release.join("codex")).unwrap();
    std::os::unix::fs::symlink(&release, standalone.join("current")).unwrap();
    let link = you.join(".local/bin/codex");
    std::fs::create_dir_all(link.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(standalone.join("current/bin/codex"), &link).unwrap();

    let staged = store::prepare(home.path(), "codex", &link, Some("@openai/codex")).unwrap();
    let dir = staged.version_dir.clone().unwrap();
    assert_eq!(staged.executable, dir.join("bin/codex"));
    assert_eq!(
        staged_files(&dir),
        [
            "bin/codex",
            "bin/codex-code-mode-host",
            "bin/codex-exec-server",
            "codex",
            "codex-package.json",
            "codex-path/rg",
            "codex-resources/voice/manifest.json",
        ]
    );
    assert_eq!(
        std::fs::read_link(dir.join("codex")).unwrap(),
        Path::new("bin/codex")
    );
    // Its next release is staged beside it, whole.
    let next = standalone.join("releases/0.173.0-aarch64-apple-darwin");
    std::fs::rename(&release, &next).unwrap();
    std::fs::write(next.join("bin/codex"), "codex 0.173.0").unwrap();
    std::fs::remove_file(standalone.join("current")).unwrap();
    std::os::unix::fs::symlink(&next, standalone.join("current")).unwrap();
    let newer = store::prepare(home.path(), "codex", &link, Some("@openai/codex")).unwrap();
    assert_ne!(newer.version_dir, staged.version_dir);
    assert!(newer.executable.with_file_name("codex-code-mode-host").is_file());
}

/// Codex's desktop app on Windows keeps its program beside the ones it runs, with no manifest.
#[test]
fn a_windows_program_is_staged_with_the_helpers_named_after_it() {
    let home = tempfile::tempdir().unwrap();
    let copy = home.path().join("app/OpenAI/Codex/bin/0a1b2c");
    put(&copy, "codex.exe", "codex");
    put(&copy, "codex-windows-sandbox-setup.exe", "helper");
    put(&copy, "rg.exe", "another program");
    let staged = store::prepare(home.path(), "codex", &copy.join("codex.exe"), Some("@openai/codex")).unwrap();
    let dir = staged.version_dir.clone().unwrap();
    assert_eq!(staged.executable, dir.join("codex.exe"));
    assert_eq!(staged_files(&dir), ["codex-windows-sandbox-setup.exe", "codex.exe"]);
}

/// Claude Code's and Antigravity's own installers put each version in one file, beside
/// older ones: only the one it runs is staged.
#[cfg(unix)]
#[test]
fn a_program_in_one_file_is_staged_alone_without_the_versions_beside_it() {
    for (program, current, beside) in [
        (
            "claude",
            "you/.local/share/claude/versions/2.1.332",
            "you/.local/share/claude/versions/2.1.330",
        ),
        (
            "antigravity",
            "you/.local/bin/agy",
            "you/.local/bin/agy.1795937560548314000.old",
        ),
    ] {
        let home = tempfile::tempdir().unwrap();
        let source = put(home.path(), current, program);
        put(home.path(), beside, "older");
        let staged = store::prepare(home.path(), program, &source, None).unwrap();
        let dir = staged.version_dir.clone().unwrap();
        let name = source.file_name().unwrap().to_string_lossy().into_owned();
        assert_eq!(staged_files(&dir), [name.clone()], "{program}");
        assert_eq!(staged.executable, dir.join(name), "{program}");
    }
}

/// One installed by npm is its whole package.
#[test]
fn an_npm_program_is_staged_with_its_whole_package() {
    let home = tempfile::tempdir().unwrap();
    let package = home.path().join("prefix/lib/node_modules/@openai/codex");
    put(&package, "package.json", r#"{"version":"0.172.0"}"#);
    let entry = put(&package, "bin/codex.js", "require('../vendor/codex')");
    put(&package, "vendor/aarch64-apple-darwin/codex/codex", "codex");
    put(&package, "vendor/aarch64-apple-darwin/path/rg", "rg");
    let staged = store::prepare(home.path(), "codex", &entry, Some("@openai/codex")).unwrap();
    let dir = staged.version_dir.clone().unwrap();
    assert_eq!(
        staged_files(&dir),
        [
            "node_modules/@openai/codex/bin/codex.js",
            "node_modules/@openai/codex/package.json",
            "node_modules/@openai/codex/vendor/aarch64-apple-darwin/codex/codex",
            "node_modules/@openai/codex/vendor/aarch64-apple-darwin/path/rg",
        ]
    );
}

fn keep_codex_version(cache: &Path, entry: &Path, version: &str) {
    let checked = Checked {
        probe_revision: PROBE_REVISION,
        file: file_stamp(entry).unwrap(),
        stage_key: store::codex_key(entry),
        at: now_ms(),
        value: Maintenance { installed: Some(version.into()), ..Default::default() },
        retry_probe: false,
        unsaid: 0,
    };
    files::write_atomic(&check_file(cache, entry), &serde_json::to_vec(&checked).unwrap()).unwrap();
}

#[test]
fn the_same_launcher_can_start_a_different_codex_package() {
    let home = tempfile::tempdir().unwrap();
    let cache = home.path().join("cache");
    let package = home.path().join("prefix/lib/node_modules/@openai/codex");
    let entry = put(&package, "bin/codex.js", "require('../vendor/codex')");
    put(&package, "package.json", r#"{"version":"0.173.0"}"#);
    put(&package, "vendor/codex", "new");
    keep_codex_version(&cache, &entry, "0.173.0");
    let stage = || store::prepare(home.path(), "codex", &entry, Some("@openai/codex")).unwrap();
    assert_eq!(stage().known_version(&entry, &cache).as_deref(), Some("0.173.0"));
    put(&package, "package.json", r#"{"version":"0.172.0"}"#);
    put(&package, "vendor/codex", "old");
    assert_eq!(stage().known_version(&entry, &cache), None);
}

/// A newer version that can't be staged leaves the one serving to serve on.
#[cfg(unix)]
#[test]
fn a_newer_program_that_cant_be_staged_leaves_the_one_serving() {
    use std::os::unix::fs::PermissionsExt;
    let home = tempfile::tempdir().unwrap();
    let release = home.path().join("you/.codex/packages/standalone/releases/1");
    let entry = put(&release, "bin/codex", "codex 1");
    put(&release, "bin/codex-code-mode-host", "host 1");
    put(&release, "codex-package.json", r#"{"entrypoint":"bin/codex"}"#);
    let first = store::prepare(home.path(), "codex", &entry, None).unwrap();
    let serving = first.executable.clone();
    drop(first);

    // Version 2 has a companion that can't be read: no copy of it is whole.
    std::fs::write(&entry, "codex 2").unwrap();
    let host = put(&release, "bin/codex-code-mode-host", "host 2");
    std::fs::set_permissions(&host, std::fs::Permissions::from_mode(0o000)).unwrap();
    let unreadable = std::fs::read(&host).is_err();
    let cache = home.path().join("cache");
    keep_codex_version(&cache, &entry, "2.0.0");
    let second = store::prepare(home.path(), "codex", &entry, None);
    std::fs::set_permissions(&host, std::fs::Permissions::from_mode(0o755)).unwrap();
    if !unreadable {
        return; // (Run as root: every file reads.)
    }
    let second = second.unwrap();
    assert_eq!(second.executable, serving);
    assert!(second.source_key.is_none(), "the serving copy cannot share the install's version read");
    assert_eq!(second.known_version(&entry, &cache), None);
    assert_eq!(std::fs::read_to_string(&second.executable).unwrap(), "codex 1");
    assert!(second.executable.with_file_name("codex-code-mode-host").is_file());
    drop(second);
    // Readable again, version 2 is staged whole and serves.
    let third = store::prepare(home.path(), "codex", &entry, None).unwrap();
    assert_ne!(third.executable, serving);
    assert_eq!(third.source_key, store::codex_key(&entry));
    assert_eq!(third.known_version(&entry, &cache).as_deref(), Some("2.0.0"));
    assert_eq!(std::fs::read_to_string(&third.executable).unwrap(), "codex 2");
}

#[test]
fn open_code_only_stages_the_checked_program_and_retires_it_after_its_lease() {
    let home = tempfile::tempdir().unwrap();
    let source = home.path().join("opencode");
    std::fs::write(&source, b"OpenCode 2.2.6").unwrap();
    let checked = file_stamp(&source).unwrap();
    let first = store::stage_checked(home.path(), "opencode", &source, None, &checked).unwrap();
    let holder = store::Lease::acquire_for_executable(&first.join("opencode")).unwrap();
    std::fs::write(&source, b"OpenCode 2.4.4 new binary").unwrap();

    // A terminal update between inspection and staging cannot publish a binary
    // that hasn't been checked; the existing version remains current.
    assert!(store::stage_checked(home.path(), "opencode", &source, None, &checked).is_err());
    assert!(!store::is_outdated_executable(home.path(), "opencode", &first.join("opencode")));
    let next = store::stage_checked(home.path(), "opencode", &source, None, &file_stamp(&source).unwrap()).unwrap();
    assert_ne!(first, next);
    assert_eq!(std::fs::read(first.join("opencode")).unwrap(), b"OpenCode 2.2.6");
    assert_eq!(std::fs::read(next.join("opencode")).unwrap(), b"OpenCode 2.4.4 new binary");
    drop(holder);
    assert!(!first.exists());
    assert!(next.is_dir());
}

#[test]
fn a_program_under_a_projects_node_modules_or_mise_is_told_by_its_folders() {
    assert!(someone_elses(Path::new("/work/app/node_modules/.bin/codex")));
    assert!(someone_elses(Path::new("/home/me/.local/share/mise/installs/codex/1.0/bin/codex")));
    // Folders whose names only start or end like them are someone's own.
    assert!(!someone_elses(Path::new("/work/node_modules-old/bin/codex")));
    assert!(!someone_elses(Path::new("/opt/premise/bin/codex")));
    assert!(!someone_elses(Path::new("/home/me/.codex/bin/codex")));
}

// Windows and sandbox installs share this downloader. Serve real registry
// metadata and the start of an archive, then stop sending bytes.
#[tokio::test]
async fn a_native_download_that_stands_still_ends_with_why() {
    use tokio::{io::{AsyncReadExt, AsyncWriteExt}, net::TcpListener};
    let home = tempfile::tempdir().unwrap();
    let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let registry = format!("http://{}", server.local_addr().unwrap());
    let root = home.path().to_owned();
    let install = tokio::spawn(async move {
        releases::download_from(&root, &root, "@opencode/cli-windows-x64", "2.4.6", Some(&registry)).await
    });
    let mut buffer = [0; 2048];
    let (mut metadata, _) = server.accept().await.unwrap();
    let _ = metadata.read(&mut buffer).await.unwrap();
    let body = serde_json::json!({
        "version": "2.4.6",
        "dist": {
            "tarball": format!("http://{}/archive", server.local_addr().unwrap()),
            "integrity": format!("sha512-{}==", "A".repeat(86))
        }
    }).to_string();
    metadata.write_all(format!("HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
    let (mut socket, _) = server.accept().await.unwrap();
    let n = socket.read(&mut buffer).await.unwrap();
    assert!(buffer[..n].starts_with(b"GET /archive "));
    socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n\r\nx").await.unwrap();
    let part = || std::fs::read_dir(home.path()).unwrap().filter_map(|file| std::fs::read(file.unwrap().path()).ok()).any(|bytes| bytes == b"x");
    while !part() { tokio::time::sleep(Duration::from_millis(5)).await; }
    // The clock moves only as it's told to (never while something blocks): the next try's connection
    // takes real time, and mustn't run out of made-up time.
    let (held, holds) = std::sync::mpsc::channel::<()>();
    let _holds = tokio::task::spawn_blocking(move || holds.recv());
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(31)).await;
    let mut kept = Vec::new();
    // Two more tries, each going on from what's there, that bring nothing.
    for _ in 0..2 {
        let (mut again, _) = loop {
            tokio::select! {
                biased;
                next = server.accept() => break next.unwrap(),
                () = tokio::task::yield_now() => {
                    std::thread::sleep(Duration::from_millis(5));
                    tokio::time::advance(Duration::from_millis(50)).await;
                }
            }
        };
        let n = again.read(&mut buffer).await.unwrap();
        assert!(String::from_utf8_lossy(&buffer[..n]).to_lowercase().contains("range: bytes=1-"));
        kept.push(again);
        tokio::time::advance(Duration::from_secs(31)).await;
    }
    let result = tokio::select! {
        ended = install => ended.unwrap(),
        () = async { loop { tokio::task::yield_now().await; tokio::time::advance(Duration::from_millis(50)).await; std::thread::sleep(Duration::from_millis(1)); } } => unreachable!(),
    };
    drop(held);
    assert_eq!(crate::why::Why::of(&result.unwrap_err()), Some(crate::why::Why::Stalled));
    // Only what it loaded stays, for the next try.
    let left = std::fs::read_dir(home.path()).unwrap().map(|file| file.unwrap().path()).collect::<Vec<_>>();
    assert_eq!(left.iter().map(|file| std::fs::read(file).unwrap()).collect::<Vec<_>>(), [b"x"]);
}

/// The three ways the agents pack a release: a program, a folder with its helpers, and a program
/// that's compressed. Nothing gets out of its folder.
#[test]
fn a_release_is_unpacked_as_its_agent_packs_it() {
    use base64::Engine as _;
    let home = tempfile::tempdir().unwrap();
    // (`tar` itself refuses to write a path that climbs out, so its name goes in by hand.)
    let archive = |files: &[(&str, &[u8])]| {
        let path = home.path().join("release.tgz");
        let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(std::fs::File::create(&path).unwrap(), flate2::Compression::fast()));
        for (name, bytes) in files {
            let mut header = tar::Header::new_gnu();
            header.as_old_mut().name[..name.len()].copy_from_slice(name.as_bytes());
            header.set_size(bytes.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            tar.append(&header, *bytes).unwrap();
        }
        tar.into_inner().unwrap().finish().unwrap();
        path
    };
    let build = |part: &str, entry: &str| Build { package: "stand".into(), suffix: String::new(), part: part.into(), entry: entry.into() };
    let unpack = |name: &str, build: &Build, files: &[(&str, &[u8])]| {
        let folder = home.path().join(name);
        std::fs::create_dir(&folder).unwrap();
        releases::unpack(&archive(files), build, &folder).map(|()| folder)
    };

    let one = unpack("one", &build("package/stand", "stand"), &[("package/README.md", b"no"), ("package/stand", b"program"), ("package/stand-else", b"no")]).unwrap();
    assert_eq!(std::fs::read(one.join("stand")).unwrap(), b"program");
    assert_eq!(std::fs::read_dir(&one).unwrap().count(), 1);

    let whole = unpack("whole", &build("package/vendor/here", "bin/stand"), &[
        ("package/vendor/here/bin/stand", b"program"),
        ("package/vendor/here/path/helper", b"helper"),
        ("package/vendor/there/bin/stand", b"another computer's"),
    ]).unwrap();
    assert_eq!(std::fs::read(whole.join("bin/stand")).unwrap(), b"program");
    assert_eq!(std::fs::read(whole.join("path/helper")).unwrap(), b"helper");

    let compressed = base64::engine::general_purpose::STANDARD.decode("CwaAZ3JvayBwcm9ncmFtCgM=").unwrap();
    let small = unpack("small", &build("package/bin/stand.br", "stand"), &[("package/bin/stand.br", &compressed)]).unwrap();
    assert_eq!(std::fs::read(small.join("stand")).unwrap(), b"grok program\n");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for program in [one.join("stand"), whole.join("bin/stand"), small.join("stand")] {
            assert_eq!(std::fs::metadata(program).unwrap().permissions().mode() & 0o777, 0o700);
        }
    }

    let climbing = unpack("climbing", &build("package/vendor", "stand"), &[("package/vendor/stand", b"program"), ("package/vendor/../../../out", b"out")]);
    assert!(climbing.is_err());
    assert!(!home.path().join("out").exists() && !home.path().parent().unwrap().join("out").exists());
    assert!(unpack("missing", &build("package/stand", "stand"), &[("package/else", b"no")]).is_err());
}

#[cfg(unix)]
fn program_at(path: &std::path::Path, text: &str) {
    let next = path.with_extension("next");
    test_program::write(&next, format!("#!/bin/sh\n{text}\n")).unwrap();
    std::fs::set_permissions(&next, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    std::fs::rename(&next, path).unwrap();
}

/// The system also kills a whole program, when memory runs out: found wanting then, it's there again
/// once it says its version to whoever needs it.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_program_killed_as_it_was_looked_at_counts_again_once_it_says_its_version() {
    let home = tempfile::tempdir().unwrap();
    let (program, short) = (home.path().join("agy"), home.path().join("memory-is-short"));
    let counts = || whole::counts("agy", &program, &kuvo_os::platform::Environment::new());
    std::fs::write(&short, "").unwrap();
    program_at(&program, &format!("[ ! -f '{}' ] || kill -9 $$; echo 2.0.0", short.display()));
    assert!(!whole::look(home.path(), &program).await);
    assert!(whole::look_again(home.path(), None).await.is_empty() && !counts(), "Still killed.");
    std::fs::remove_file(&short).unwrap();
    assert!(whole::look_again(home.path(), Some(AgentKind::Codex)).await.is_empty() && !counts(), "Another agent's.");
    assert_eq!(whole::look_again(home.path(), Some(AgentKind::Antigravity)).await, [AgentKind::Antigravity]);
    assert!(counts());
    assert!(!home.path().join("run/agents/installs/halves.json").exists());
}

/// What was found wanting is the file that ran, not a whole one put in its place meanwhile.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_program_replaced_as_it_was_looked_at_isnt_found_wanting() {
    for asked in ["look", "version"] {
        let home = tempfile::tempdir().unwrap();
        let (program, better) = (home.path().join("agy"), home.path().join("better"));
        let at = home.path().display();
        let last = if asked == "look" { 2 } else { 1 };
        program_at(&better, "echo 3.0.0");
        program_at(&program, &format!("echo >>'{at}/tries'; [ $(wc -l <'{at}/tries') -lt {last} ] || mv '{at}/better' '{at}/agy'; kill -9 $$"));
        match asked {
            "look" => _ = whole::look(home.path(), &program).await,
            _ => assert_eq!(whole::version(home.path(), &program, None).await, None),
        }
        assert!(!better.exists(), "{asked}: it was never replaced.");
        assert!(whole::counts("agy", &program, &kuvo_os::platform::Environment::new()), "{asked}");
    }
}
