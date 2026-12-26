//! The copy of a beta's home made before the switch to the Rust box, over scratch homes.
use std::{
    fs,
    path::{Path, PathBuf},
};

use kuvo_setup::backup::{Backups, ready_for_rust};
use kuvo_store::home::Home;

fn directory(root: &Path, name: &str) -> PathBuf {
    let path = root.join(name);
    fs::create_dir_all(&path).unwrap();
    path.canonicalize().unwrap()
}

fn write(root: &Path, file: &str, contents: &[u8]) {
    let path = root.join(file);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
}

fn service(home: &Path) -> Backups {
    Backups::new(Home::new(home.to_owned()).unwrap())
}

#[test]
fn the_beta_copy_is_complete_before_publication_and_unchanged_on_retry() {
    let scratch = tempfile::tempdir().unwrap();
    let home = directory(scratch.path(), "source");
    write(&home, "folder-version.json", br#"{"version":23}"#);
    let beta_archive = "backups/beta/archive.kuvo";
    let beta_config = "backup/configuration.json";
    let wrapped_key = "box/vault/key.json";
    write(&home, beta_archive, b"the beta ciphertext");
    write(&home, beta_config, b"the beta recovery configuration");
    write(&home, wrapped_key, b"the beta wrapped key");
    let stale = "backups/.before-rust-stage-interrupted/incomplete";
    write(&home, stale, b"no published copy");
    #[cfg(unix)]
    std::os::unix::fs::symlink("configuration.json", home.join("backup/current")).unwrap();

    let backup = service(&home);
    let copy = backup.preserve_before_rust().unwrap();
    assert_eq!(copy, home.join("backups/before-rust"));
    for file in [beta_archive, beta_config, wrapped_key] {
        assert_eq!(
            fs::read(copy.join(file)).unwrap(),
            fs::read(home.join(file)).unwrap(),
            "{file}"
        );
    }
    #[cfg(unix)]
    assert_eq!(
        fs::read_link(copy.join("backup/current")).unwrap(),
        Path::new("configuration.json")
    );
    assert!(!copy.join("backups/before-rust").exists());
    assert!(!home.join(stale).exists());
    assert!(!copy.join(stale).exists());
    write(&home, beta_config, b"the Rust configuration");
    assert_eq!(backup.preserve_before_rust().unwrap(), copy);
    assert_eq!(
        fs::read(copy.join(beta_config)).unwrap(),
        b"the beta recovery configuration"
    );
}

#[test]
fn a_beta_home_the_rust_box_cannot_open_is_neither_copied_nor_switched() {
    let scratch = tempfile::tempdir().unwrap();
    let home = directory(scratch.path(), "source");
    let setup = |managed: bool, checkpointed: bool| {
        serde_json::to_vec(&serde_json::json!({"setup": {
            "id": "set_beta", "epoch": 1, "primary": "key", "sign": "sign", "role": "primary",
            "managed": managed, "checkpointed": checkpointed,
        }}))
        .unwrap()
    };
    let refused = |home: &Path| {
        let message = ready_for_rust(&Home::new(home.to_owned()).unwrap())
            .unwrap_err()
            .to_string();
        assert!(message.contains("tries again on its own"), "{message}");
        let copy = service(home).preserve_before_rust().unwrap_err().to_string();
        assert_eq!(copy, message);
        assert!(!home.join("backups/before-rust").exists());
    };
    // A setup the beta hasn't converted yet: the beta converts it, the update comes back.
    write(&home, "folder-version.json", br#"{"version":23}"#);
    write(&home, "run/link.json", &setup(true, false));
    refused(&home);
    write(&home, "run/link.json", &setup(false, false));
    refused(&home);
    // A layout step the beta has under way.
    write(&home, "run/link.json", &setup(true, true));
    write(&home, "folder-version.json", br#"{"version":22,"upgradingTo":23}"#);
    refused(&home);
    write(&home, "folder-version.json", br#"{"version":23}"#);
    ready_for_rust(&Home::new(home.clone()).unwrap()).unwrap();
    assert!(service(&home).preserve_before_rust().unwrap().is_dir());
}

/// Every entry under `root` but the home's backups, temporary files and caches: its bytes or
/// where it links.
fn tree(root: &Path) -> std::collections::BTreeMap<PathBuf, Result<Vec<u8>, PathBuf>> {
    fn walk(
        root: &Path,
        folder: &Path,
        seen: &mut std::collections::BTreeMap<PathBuf, Result<Vec<u8>, PathBuf>>,
    ) {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            let relative = path.strip_prefix(root).unwrap().to_owned();
            if ["backups", "tmp", "cache"].iter().any(|left| relative == Path::new(left)) {
                continue;
            }
            let kind = fs::symlink_metadata(&path).unwrap().file_type();
            if kind.is_symlink() {
                seen.insert(relative, Err(fs::read_link(&path).unwrap()));
            } else if kind.is_dir() {
                seen.insert(relative, Ok(b"folder".to_vec()));
                walk(root, &path, seen);
            } else {
                seen.insert(relative, Ok(fs::read(&path).unwrap()));
            }
        }
    }
    let mut seen = std::collections::BTreeMap::new();
    walk(root, root, &mut seen);
    seen
}

/// The bulk of the switch's copy is made while the beta still runs; with it stopped, only what
/// changed since that copy began is copied again, and the copy is the home exactly.
#[test]
fn the_switch_copy_made_while_the_beta_runs_finishes_with_what_changed() {
    let scratch = tempfile::tempdir().unwrap();
    let home = directory(scratch.path(), "source");
    write(&home, "folder-version.json", br#"{"version":23}"#);
    write(&home, "engine/2.2.6/opencode", &vec![7; 300_000]);
    write(&home, "data/opencode/opencode.db", b"page one, page two");
    write(&home, "agents/sessions/ses_a/messages.json", b"[1]");
    write(&home, "agents/sessions/ses_b/todo.json", b"[]");
    write(&home, "agents/sessions/ses_c", b"a file, then a folder");
    write(&home, "backup/configuration.json", b"beta configuration");
    // Temporary files (a worktree's build output among them) and caches: left out.
    write(&home, "tmp/worktree/target/debug/build.o", &vec![1; 100_000]);
    write(&home, "cache/bun/package.tgz", b"cached");
    #[cfg(unix)]
    std::os::unix::fs::symlink("configuration.json", home.join("backup/current")).unwrap();
    // (Written a while before the switch, as a home's files are: the file system's clock, which
    // may count in coarse steps, has moved on since.)
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let changed = |path: &Path| {
            let meta = fs::symlink_metadata(path).unwrap();
            (meta.ctime(), meta.ctime_nsec())
        };
        let written = changed(&home.join("backup/current"));
        let probe = scratch.path().join("probe");
        while {
            fs::write(&probe, b"").unwrap();
            changed(&probe) <= written
        } {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }
    let backup = service(&home);
    backup.prepare_before_rust().unwrap();
    #[cfg(unix)]
    let prepared = home.join("backups/.before-rust-stage-prepared/before-rust");
    #[cfg(unix)]
    let inode = |path: &Path| std::os::unix::fs::MetadataExt::ino(&fs::metadata(path).unwrap());
    // A Mac too: it clones the copy while the beta runs, not once it has stopped.
    #[cfg(unix)]
    let engine = inode(&prepared.join("engine/2.2.6/opencode"));
    // A try cut short after its copy began: the next one carries on from it.
    backup.prepare_before_rust().unwrap();
    #[cfg(unix)]
    assert_eq!(inode(&prepared.join("engine/2.2.6/opencode")), engine);

    // The beta writes on: the same size in place, a removal, a new one, a link, a file made a folder.
    write(&home, "data/opencode/opencode.db", b"page one, page TWO");
    fs::remove_file(home.join("agents/sessions/ses_b/todo.json")).unwrap();
    write(&home, "agents/sessions/ses_d/session.json", b"{}");
    fs::remove_file(home.join("agents/sessions/ses_c")).unwrap();
    write(&home, "agents/sessions/ses_c/session.json", b"{}");
    #[cfg(unix)]
    {
        fs::remove_file(home.join("backup/current")).unwrap();
        std::os::unix::fs::symlink("elsewhere.json", home.join("backup/current")).unwrap();
    }

    let copy = backup.preserve_before_rust().unwrap();
    assert_eq!(tree(&copy), tree(&home));
    assert!(!copy.join("tmp").exists(), "temporary files are left out");
    assert!(!copy.join("cache").exists(), "caches are left out");
    assert!(!home.join("backups/.before-rust-stage-prepared").exists());
    #[cfg(unix)]
    assert_eq!(inode(&copy.join("engine/2.2.6/opencode")), engine, "unchanged: not copied again");
    // Published: kept as it is on every later try, and nothing is prepared again.
    write(&home, "agents/sessions/ses_a/messages.json", b"[1, 2]");
    backup.prepare_before_rust().unwrap();
    assert!(!home.join("backups/.before-rust-stage-prepared").exists());
    assert_eq!(backup.preserve_before_rust().unwrap(), copy);
    assert_eq!(fs::read(copy.join("agents/sessions/ses_a/messages.json")).unwrap(), b"[1]");
}

/// A disk without room for the copy: said in plain words before anything is copied (or the
/// beta stopped), and the copy goes ahead once there's room.
#[test]
fn a_disk_without_room_for_the_switch_copy_says_what_to_free_and_copies_nothing() {
    let scratch = tempfile::tempdir().unwrap();
    let home = directory(scratch.path(), "source");
    write(&home, "folder-version.json", br#"{"version":23}"#);
    write(&home, "data/opencode/opencode.db", &vec![3; 3 << 20]);
    let backup = service(&home);
    let prepared = home.join("backups/.before-rust-stage-prepared");
    let message = backup
        .prepare_before_rust_within(Some(100 << 20))
        .unwrap_err()
        .to_string();
    assert!(message.contains("There isn’t room on this computer to update Kuvo"), "{message}");
    assert!(message.contains("GB free, and 0 GB is"), "{message}");
    assert!(message.contains("carries on by itself"), "{message}");
    assert!(!prepared.exists(), "nothing copied");
    backup.prepare_before_rust_within(Some(u64::MAX)).unwrap();
    #[cfg(unix)]
    assert!(prepared.join("done").is_file());
}

/// The switch copy of a home of over a million small files (KUVO_TEST_SWITCH_FILES of them):
/// with the beta stopped, only what changed is copied and flushed. Its seconds are printed.
/// Run on its own: `cargo test -p kuvo_setup --test backups -- --ignored --nocapture million`.
#[test]
#[ignore = "minutes and a million files"]
#[cfg(unix)]
fn the_switch_copy_of_a_million_files_stops_the_beta_only_for_what_changed() {
    use std::time::Instant;
    let count: usize = std::env::var("KUVO_TEST_SWITCH_FILES")
        .ok()
        .and_then(|count| count.parse().ok())
        .unwrap_or(1_100_000);
    let scratch = tempfile::tempdir().unwrap();
    let home = directory(scratch.path(), "source");
    write(&home, "folder-version.json", br#"{"version":23}"#);
    let started = Instant::now();
    for folder in 0..count.div_ceil(1000) {
        let path = home.join(format!("agents/snapshots/{:03}/objects/{folder:04}", folder % 600));
        fs::create_dir_all(&path).unwrap();
        for file in 0..1000.min(count - folder * 1000) {
            fs::write(path.join(format!("{file:038x}")), format!("object {folder} {file}")).unwrap();
        }
    }
    write(&home, "tmp/build/output.o", &vec![1; 1 << 20]);
    println!("made {count} files in {:.1}s", started.elapsed().as_secs_f64());
    std::thread::sleep(std::time::Duration::from_millis(20));
    let backup = service(&home);
    let started = Instant::now();
    backup.prepare_before_rust().unwrap();
    let prepared = started.elapsed().as_secs_f64();
    let inode = |path: &Path| std::os::unix::fs::MetadataExt::ino(&fs::metadata(path).unwrap());
    let sample = "agents/snapshots/007/objects/0007/0000000000000000000000000000000000000a";
    let kept = inode(&home.join("backups/.before-rust-stage-prepared/before-rust").join(sample));
    // The beta writes on while it runs, then stops.
    for file in 0..100 {
        write(&home, &format!("agents/sessions/ses_{file}/messages.json"), b"[1]");
    }
    write(&home, "agents/snapshots/000/objects/0000/changed", b"after the copy began");
    let started = Instant::now();
    let copy = backup.preserve_before_rust().unwrap();
    let stopped = started.elapsed().as_secs_f64();
    println!("copied while the beta runs in {prepared:.1}s; with it stopped, {stopped:.1}s");
    assert_eq!(
        fs::read(copy.join("agents/snapshots/000/objects/0000/changed")).unwrap(),
        b"after the copy began"
    );
    assert!(copy.join("agents/sessions/ses_99/messages.json").is_file());
    assert!(!copy.join("tmp").exists());
    assert_eq!(inode(&copy.join(sample)), kept, "the stopped part copies only what changed");
}

#[tokio::test]
async fn an_interrupted_restore_cannot_mix_a_backups_setup_with_a_later_one() {
    use kuvo_setup::SetupRuntime;
    use kuvo_store::link;
    use serde_json::{Value, json};

    let scratch = tempfile::tempdir().unwrap();
    let home = directory(scratch.path(), "source");
    write(&home, "folder-version.json", br#"{"version":23}"#);
    let open = || SetupRuntime::prepare(&home, "Studio".into(), false, None);
    drop(open().await.unwrap());
    let path = home.join(link::PATH);
    let before: Value = link::read(&path).unwrap().unwrap();
    let backup = service(&home).preserve_before_rust().unwrap();
    let mut later = before.clone();
    later["name"] = json!("Renamed");
    {
        let _lock = link::lock(&path).unwrap();
        link::write(&path, &later).unwrap();
    }
    let restore = |file| fs::copy(backup.join(file), home.join(file)).unwrap();

    // Restoring only the pre-start file can't override the owner.
    restore(link::PATH);
    drop(open().await.unwrap());
    assert_eq!(link::read::<Value>(&path).unwrap().unwrap(), later);
    let kept = fs::read(&path).unwrap();

    // Restoring the database but not its receipt stops the owner. Finishing
    // the restore brings back the whole saved setup, even the pre-start file.
    restore(link::FILE);
    assert!(open().await.is_err());
    assert_eq!(fs::read(&path).unwrap(), kept);
    restore(link::RECEIPT);
    drop(open().await.unwrap());
    assert_eq!(link::read::<Value>(&path).unwrap().unwrap(), before);
    assert_eq!(fs::read(&path).unwrap(), fs::read(backup.join(link::PATH)).unwrap());
}
