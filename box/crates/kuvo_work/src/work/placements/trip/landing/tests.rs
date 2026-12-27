//! Real folders and Git. Each simulated crash drops all in-memory state
//! at one durable write and opens the journal as a new resident would.
use super::*;
use crate::work::placements::trip::{
    Disk, capture, receive,
    tests::{git, repo},
};
use tempfile::tempdir;

fn put(dir: &Path, name: &str, bytes: Option<&[u8]>) {
    let file = dir.join(name);
    if let Some(bytes) = bytes {
        fs::write(&file, bytes).unwrap();
    } else if file.exists() {
        fs::remove_file(file).unwrap()
    }
}

#[test]
fn all_pairs_of_single_line_edits_additions_and_deletions() {
    let versions = [None, Some("one"), Some("two"), Some("three")];
    for before in versions {
        for here in versions {
            for incoming in versions {
                let root = tempdir().unwrap();
                let path = root.path();
                let folder = path.join("project");
                fs::create_dir(&folder).unwrap();
                let caches = path.join("cache");
                let snap = |text: Option<&str>| {
                    put(&folder, "page", text.map(str::as_bytes));
                    capture(&folder, &caches, &Disk::default()).unwrap()
                };
                let base = snap(before);
                let away = snap(incoming);
                let local = snap(here);
                let job = Landing::new(&folder, &caches, &path.join("journal"));
                let result = job
                    .prepare(&base, &local, &away, Action::Land, "Mini")
                    .unwrap();
                let conflict = before != here && before != incoming && here != incoming;
                assert_eq!(
                    !result.conflicts.is_empty(),
                    conflict,
                    "{before:?} {here:?} {incoming:?}"
                );
                if !conflict {
                    job.finish().unwrap();
                }
                let expected = if before == here { incoming } else { here };
                assert_eq!(
                    fs::read_to_string(folder.join("page")).ok().as_deref(),
                    expected
                );
            }
        }
    }
}

#[test]
fn binary_edits_go_beside_the_original_and_never_over_an_existing_copy() {
    let root = tempdir().unwrap();
    let folder = root.path().join("home");
    let cache = root.path().join("cache");
    fs::create_dir(&folder).unwrap();
    let snap = |bytes: &[u8]| {
        put(&folder, "logo.png", Some(bytes));
        capture(&folder, &cache, &Disk::default()).unwrap()
    };
    let base = snap(b"a\0");
    let away = snap(b"b\0");
    put(&folder, "logo (from Mini).png", Some(b"another"));
    let local = snap(b"c\0");
    let job = Landing::new(&folder, &cache, &root.path().join("journal"));
    let plan = job
        .prepare(&base, &local, &away, Action::Land, "Mini")
        .unwrap();
    job.finish().unwrap();
    assert_eq!(fs::read(folder.join("logo.png")).unwrap(), b"c\0");
    assert_eq!(
        fs::read(folder.join("logo (from Mini).png")).unwrap(),
        b"another"
    );
    assert_eq!(fs::read(folder.join(&plan.beside[0])).unwrap(), b"b\0");
}

#[test]
fn undo_and_put_back_keep_later_changes_and_name_overlaps() {
    for same_line in [false, true] {
        let root = tempdir().unwrap();
        let folder = root.path().join("home");
        let cache = root.path().join("cache");
        fs::create_dir(&folder).unwrap();
        let snap = |text: &str| {
            put(&folder, "page", Some(text.as_bytes()));
            capture(&folder, &cache, &Disk::default()).unwrap()
        };
        let base = snap("a\nb\nc\nd\ne\n");
        let away = snap("A\nb\nc\nd\ne\n");
        let here = snap("a\nb\nc\nd\nE\n");
        let job = Landing::new(&folder, &cache, &root.path().join("journal"));
        job.prepare(&base, &here, &away, Action::Land, "Mini")
            .unwrap();
        job.finish().unwrap();
        assert_eq!(
            fs::read_to_string(folder.join("page")).unwrap(),
            "A\nb\nc\nd\nE\n"
        );
        let later = if same_line {
            "later\nb\nc\nd\nE\n"
        } else {
            "A\nb\nlater\nd\nE\n"
        };
        snap(later);
        let undone = job.action(Action::Undo).unwrap();
        assert_eq!(!undone.left.is_empty(), same_line);
        assert_eq!(
            fs::read_to_string(folder.join("page")).unwrap(),
            if same_line {
                later
            } else {
                "a\nb\nlater\nd\nE\n"
            }
        );
        job.action(Action::Undo).unwrap();
        job.action(Action::PutBack).unwrap();
        assert_eq!(fs::read_to_string(folder.join("page")).unwrap(), later);
    }
}

#[test]
fn a_crash_at_each_write_recovers_all_files_or_no_files() {
    for crash in 1..70 {
        let root = tempdir().unwrap();
        let folder = root.path().join("home");
        let cache = root.path().join("cache");
        let journal = root.path().join("journal");
        fs::create_dir(&folder).unwrap();
        let snap = |away: bool| {
            put(&folder, "old", (!away).then_some(b"renamed"));
            put(&folder, "new", away.then_some(b"renamed"));
            put(
                &folder,
                "edit",
                Some(if away { b"after" } else { b"before" }),
            );
            capture(&folder, &cache, &Disk::default()).unwrap()
        };
        let incoming = snap(true);
        let home = snap(false);
        let job = Landing::new(&folder, &cache, &journal);
        let mut writes = 0;
        let result = job.apply_with(&home, &home, &incoming, Action::Land, "Mini", &mut || {
            writes += 1;
            if writes == crash {
                Err(io::Error::other("power lost"))
            } else {
                Ok(())
            }
        });
        let restarted = Landing::new(&folder, &cache, &journal);
        restarted.recover().unwrap();
        restarted.recover().unwrap();
        let after = capture(&folder, &cache, &Disk::default()).unwrap();
        assert!(
            after == home || after == incoming,
            "write {crash}: {after:?}"
        );
        if writes < crash {
            result.unwrap();
            assert_eq!(after, incoming);
            eprintln!("plain landing stops: {writes}");
            assert!(writes >= 7);
            return;
        }
        assert!(result.is_err());
    }
    panic!("never reached the final write");
}

#[test]
fn an_edit_during_preparation_is_not_overwritten() {
    let root = tempdir().unwrap();
    let folder = root.path().join("home");
    let cache = root.path().join("cache");
    fs::create_dir(&folder).unwrap();
    let snap = |text: &str| {
        for path in ["a", "b"] {
            put(&folder, path, Some(text.as_bytes()));
        }
        capture(&folder, &cache, &Disk::default()).unwrap()
    };
    let away = snap("away");
    let here = snap("home");
    let job = Landing::new(&folder, &cache, &root.path().join("journal"));
    job.prepare(&here, &here, &away, Action::Land, "Mini")
        .unwrap();
    put(&folder, "b", Some(b"later"));
    assert!(job.finish().is_err());
    assert_eq!(fs::read(folder.join("a")).unwrap(), b"home");
    assert_eq!(fs::read(folder.join("b")).unwrap(), b"later");
}

#[test]
fn home_fast_forwards_or_keeps_its_own_commit_and_staging() {
    for diverged in [false, true] {
        let root = tempdir().unwrap();
        let folder = repo(root.path());
        let cache = root.path().join("cache");
        let base = capture(&folder, &cache, &Disk::default()).unwrap();
        let pack = root.path().join("copy");
        base.pack(&folder, &cache, None, &pack).unwrap();
        let away = root.path().join("away");
        receive(&pack, &away, None).unwrap();
        put(&away, "page", Some(b"ONE\ntwo\nthree\n"));
        git(&away, &["commit", "-qam", "away"]);
        put(&away, "extra", Some(b"staged there"));
        git(&away, &["add", "extra"]);
        put(&away, "extra", Some(b"working"));
        let away_cache = root.path().join("away-cache");
        let incoming = capture(&away, &away_cache, &Disk::default()).unwrap();
        incoming
            .pack(&away, &away_cache, Some(&base), &pack)
            .unwrap();
        import(&folder, &cache, &base, &pack).unwrap();
        if diverged {
            put(&folder, "local", Some(b"own"));
            git(&folder, &["add", "local"]);
            git(&folder, &["commit", "-qm", "home"]);
        }
        put(&folder, "page", Some(b"one\ntwo\nTHREE\n"));
        put(&folder, "delete", Some(b"home staged"));
        git(&folder, &["add", "delete"]);
        let here = capture(&folder, &cache, &Disk::default()).unwrap();
        let before = git(&folder, &["rev-parse", "HEAD"]);
        let job = Landing::new(&folder, &cache, &root.path().join("journal"));
        job.prepare(&base, &here, &incoming, Action::Land, "Mini")
            .unwrap();
        job.finish().unwrap();
        assert_eq!(git(&folder, &["rev-parse", "HEAD"]), before.clone());
        assert_eq!(git(&folder, &["ls-files", "extra"]), "");
        assert_eq!(git(&folder, &["show", ":delete"]), "home staged");
        assert_eq!(fs::read(folder.join("page")).unwrap(), b"ONE\ntwo\nTHREE\n");
        assert_eq!(fs::read(folder.join("extra")).unwrap(), b"working");
        job.action(Action::Undo).unwrap();
        assert_eq!(git(&folder, &["rev-parse", "HEAD"]), before);
        assert_eq!(capture(&folder, &cache, &Disk::default()).unwrap(), here);
        assert!(!folder.join("extra").exists());
    }
}

#[test]
fn a_conflict_holds_clean_files_until_the_agent_has_combined_everything() {
    let root = tempdir().unwrap();
    let folder = root.path().join("home");
    let cache = root.path().join("cache");
    fs::create_dir(&folder).unwrap();
    let snap = |text: &str, clean: &str| {
        put(&folder, "clean", Some(clean.as_bytes()));
        put(&folder, "conflict", Some(text.as_bytes()));
        capture(&folder, &cache, &Disk::default()).unwrap()
    };
    let base = snap("before", "before");
    let away = snap("away", "other");
    let here = snap("home", "before");
    let job = Landing::new(&folder, &cache, &root.path().join("journal"));
    let result = job
        .prepare(&base, &here, &away, Action::Land, "Mini")
        .unwrap();
    assert_eq!(result.conflicts, ["conflict"]);
    assert!(job.finish().is_err());
    assert_eq!(fs::read(folder.join("clean")).unwrap(), b"before");
    let combine = root.path().join("combine");
    job.export_conflicts(&combine).unwrap();
    assert_eq!(
        fs::read(combine.join("before/conflict")).unwrap(),
        b"before"
    );
    assert_eq!(fs::read(combine.join("away/conflict")).unwrap(), b"away");
    assert_eq!(fs::read(combine.join("home/conflict")).unwrap(), b"home");
    fs::write(
        combine.join("combined/conflict"),
        "<<<<<<< home\nold\n=======\nnew\n>>>>>>> away\n",
    )
    .unwrap();
    assert!(job.combined(&combine).is_err());
    fs::write(combine.join("combined/conflict"), "both").unwrap();
    job.combined(&combine).unwrap();
    job.finish().unwrap();
    assert_eq!(fs::read(folder.join("clean")).unwrap(), b"other");
    assert_eq!(fs::read(folder.join("conflict")).unwrap(), b"both");
    job.action(Action::Undo).unwrap();
    assert_eq!(fs::read(folder.join("conflict")).unwrap(), b"home");
}

#[test]
fn skipped_files_stay_untouched_even_when_deleted_there() {
    let root = tempdir().unwrap();
    let home = repo(root.path());
    let cache = root.path().join("cache");
    git(&home, &["update-index", "--skip-worktree", "page"]);
    put(&home, "page", Some(b"hidden"));
    let base = capture(&home, &cache, &Disk::default()).unwrap();
    let pack = root.path().join("pack");
    base.pack(&home, &cache, None, &pack).unwrap();
    let away = root.path().join("away");
    receive(&pack, &away, None).unwrap();
    git(&away, &["rm", "page"]);
    put(&away, "other", Some(b"added"));
    git(&away, &["add", "other"]);
    let away_cache = root.path().join("remote");
    let changed = capture(&away, &away_cache, &Disk::default()).unwrap();
    changed
        .pack(&away, &away_cache, Some(&base), &pack)
        .unwrap();
    let incoming = import(&home, &cache, &base, &pack).unwrap();
    let job = Landing::new(&home, &cache, &root.path().join("journal"));
    job.prepare(&base, &base, &incoming, Action::Land, "Mini")
        .unwrap();
    let report = job.finish().unwrap();
    assert_eq!(report.left, ["page"]);
    assert_eq!(git(&home, &["ls-files", "-v", "page"]), "S page");
    assert_eq!(fs::read(home.join("page")).unwrap(), b"hidden");
    assert_eq!(fs::read(home.join("other")).unwrap(), b"added");
}

#[test]
fn plain_endings_follow_home_and_no_change_preserves_the_file() {
    let root = tempdir().unwrap();
    let home = root.path().join("home");
    fs::create_dir(&home).unwrap();
    let cache = root.path().join("cache");
    let take = |bytes: &[u8]| {
        put(&home, "text", Some(bytes));
        capture(&home, &cache, &Disk::default()).unwrap()
    };
    let base = take(b"a\r\nb\r\nc\r\n");
    let incoming = take(b"A\nb\nc\n");
    let here = take(b"a\r\nb\r\nC\r\n");
    let job = Landing::new(&home, &cache, &root.path().join("journal"));
    job.prepare(&base, &here, &incoming, Action::Land, "Mini")
        .unwrap();
    job.finish().unwrap();
    assert_eq!(fs::read(home.join("text")).unwrap(), b"A\r\nb\r\nC\r\n");
    job.action(Action::Undo).unwrap();
    assert_eq!(fs::read(home.join("text")).unwrap(), b"a\r\nb\r\nC\r\n");
}

#[test]
fn a_crash_at_each_git_write_resumes_without_a_stale_index_lock() {
    for crash in 1..70 {
        let root = tempdir().unwrap();
        let folder = repo(root.path());
        let cache = root.path().join("cache");
        let base = capture(&folder, &cache, &Disk::default()).unwrap();
        let pack = root.path().join("pack");
        base.pack(&folder, &cache, None, &pack).unwrap();
        let away = root.path().join("away");
        receive(&pack, &away, None).unwrap();
        put(&away, "page", Some(b"committed"));
        git(&away, &["commit", "-qam", "next"]);
        put(&away, "page", Some(b"staged"));
        git(&away, &["add", "page"]);
        put(&away, "page", Some(b"working"));
        let there = root.path().join("there");
        let next = capture(&away, &there, &Disk::default()).unwrap();
        next.pack(&away, &there, Some(&base), &pack).unwrap();
        let incoming = import(&folder, &cache, &base, &pack).unwrap();
        let mut written = 0;
        let journal = root.path().join("journal");
        let result = Landing::new(&folder, &cache, &journal).apply_with(
            &base,
            &base,
            &incoming,
            Action::Land,
            "Mini",
            &mut || {
                written += 1;
                if written == crash {
                    Err(io::Error::other("interrupted"))
                } else {
                    Ok(())
                }
            },
        );
        Landing::new(&folder, &cache, &journal).recover().unwrap();
        assert!(!folder.join(".git/index.lock").exists());
        let after = capture(&folder, &cache, &Disk::default()).unwrap();
        assert!(
            after == base || after == next,
            "crash {crash} left {after:?}"
        );
        if written < crash {
            result.unwrap();
            assert_eq!(after, next);
            eprintln!("Git landing stops: {written}");
            assert!(written >= 10);
            return;
        }
        assert!(result.is_err());
    }
    panic!("did not reach the end of the writes");
}

#[test]
fn rollback_only_restores_files_this_landing_moved() {
    let root = tempdir().unwrap();
    let folder = root.path().join("home");
    let cache = root.path().join("cache");
    fs::create_dir(&folder).unwrap();
    let take = |bytes: &[u8]| {
        for path in ["a", "b", "c"] {
            put(&folder, path, Some(bytes));
        }
        capture(&folder, &cache, &Disk::default()).unwrap()
    };
    let incoming = take(b"away");
    let base = take(b"home");
    let job = Landing::new(&folder, &cache, &root.path().join("journal"));
    job.prepare(&base, &base, &incoming, Action::Land, "Mini")
        .unwrap();
    let mut cut = false;
    let result = job.start_writing(&mut || {
        if !cut && fs::read(folder.join("a")).ok().as_deref() == Some(&b"away"[..]) {
            cut = true;
            put(&folder, "b", Some(b"changed"));
            put(&folder, "c", None);
        }
        Ok(())
    });
    assert!(cut && result.is_err());
    assert_eq!(fs::read(folder.join("a")).unwrap(), b"home");
    assert_eq!(fs::read(folder.join("b")).unwrap(), b"changed");
    assert!(!folder.join("c").exists());
    job.recover().unwrap();
}

#[test]
fn untracked_settings_are_never_journaled_or_staged_when_a_template_is_added_away() {
    let root = tempdir().unwrap();
    let home = repo(root.path());
    let cache = root.path().join("cache");
    put(&home, ".env", Some(b"local-only"));
    let base = capture(&home, &cache, &Disk::default()).unwrap();
    let pack = root.path().join("pack");
    base.pack(&home, &cache, None, &pack).unwrap();
    let away = root.path().join("away");
    receive(&pack, &away, None).unwrap();
    put(&away, ".env", Some(b"template"));
    git(&away, &["add", ".env"]);
    let there = root.path().join("other-cache");
    let next = capture(&away, &there, &Disk::default()).unwrap();
    next.pack(&away, &there, Some(&base), &pack).unwrap();
    let incoming = import(&home, &cache, &base, &pack).unwrap();
    let job = Landing::new(&home, &cache, &root.path().join("journal"));
    let report = job
        .prepare(&base, &base, &incoming, Action::Land, "Mini")
        .unwrap();
    assert_eq!(report.left, [".env"]);
    job.finish().unwrap();
    assert_eq!(git(&home, &["ls-files", ".env"]), "");
    assert_eq!(fs::read(home.join(".env")).unwrap(), b"local-only");
    assert!(
        !job.journal
            .join("contents")
            .join(hex::encode(Sha256::digest(b"local-only")))
            .exists()
    );
}

#[test]
fn git_endings_modes_and_links_survive_both_directions() {
    for windows_home in [false, true] {
        let root = tempdir().unwrap();
        let home = repo(root.path());
        put(&home, "crlf", Some(b"one\r\ntwo\r\nthree\r\n"));
        put(&home, "mixed", Some(b"one\r\ntwo\nthree\r\n"));
        kuvo_os::files::set_permission_bits(&home.join("page"), 0o700).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("page", home.join("link")).unwrap();
        git(&home, &["add", "."]);
        git(&home, &["commit", "-qm", "modes and endings"]);
        let windows = |dir: &Path| {
            for (key, value) in [
                ("core.autocrlf", "true"),
                ("core.filemode", "false"),
                ("core.symlinks", "false"),
            ] {
                git(dir, &["config", key, value]);
            }
            for name in ["link", "page", "mixed", "crlf"] {
                put(dir, name, None);
            }
            git(dir, &["checkout-index", "--force", "--all"]);
        };
        if windows_home {
            windows(&home);
        }
        let cache = root.path().join("cache");
        let base = capture(&home, &cache, &Disk::default()).unwrap();
        let pack = root.path().join("pack");
        base.pack(&home, &cache, None, &pack).unwrap();
        let away = root.path().join("away");
        receive(&pack, &away, None).unwrap();
        if !windows_home {
            windows(&away);
        }
        let there = root.path().join("other");
        for edit in [false, true] {
            let before = fs::read(home.join("page")).unwrap();
            if edit {
                put(
                    &home,
                    "page",
                    Some(if windows_home {
                        b"one\r\ntwo\r\nTHREE\r\n"
                    } else {
                        b"one\ntwo\nTHREE\n"
                    }),
                );
                put(&away, "page", Some(b"ONE\ntwo\nthree\n"));
            }
            let next = capture(&away, &there, &Disk::default()).unwrap();
            next.pack(&away, &there, Some(&base), &pack).unwrap();
            let incoming = import(&home, &cache, &base, &pack).unwrap();
            let here = capture(&home, &cache, &Disk::default()).unwrap();
            let job = Landing::new(
                &home,
                &cache,
                &root.path().join(if edit { "edited" } else { "unchanged" }),
            );
            let report = job
                .prepare(&base, &here, &incoming, Action::Land, "Other")
                .unwrap();
            assert_eq!(report.files, usize::from(edit));
            job.finish().unwrap();
            if edit {
                let expected: &[u8] = if windows_home {
                    b"ONE\r\ntwo\r\nTHREE\r\n"
                } else {
                    b"ONE\ntwo\nTHREE\n"
                };
                assert_eq!(fs::read(home.join("page")).unwrap(), expected);
            } else {
                assert_eq!(fs::read(home.join("page")).unwrap(), before);
            }
            #[cfg(unix)]
            assert_eq!(home.join("link").is_symlink(), !windows_home);
            assert_eq!(
                fs::read(home.join("mixed")).unwrap(),
                b"one\r\ntwo\nthree\r\n"
            );
            assert_eq!(
                fs::read(home.join("crlf")).unwrap(),
                b"one\r\ntwo\r\nthree\r\n"
            );
        }
    }
}

#[test]
fn a_changed_staging_area_is_preserved_as_a_whole() {
    let root = tempdir().unwrap();
    let home = repo(root.path());
    let cache = root.path().join("cache");
    let matrix = [None, Some("old"), Some("one"), Some("two")];
    let mut cases = Vec::new();
    for a in matrix {
        for b in matrix {
            for c in matrix {
                let name = format!("staged-{}", cases.len());
                cases.push((name, a, b, c));
            }
        }
    }
    let snapshot = |side: usize| {
        for (name, a, b, c) in &cases {
            put(&home, name, [a, b, c][side].map(str::as_bytes));
        }
        git(&home, &["add", "-A"]);
        for (name, _, _, _) in &cases {
            put(&home, name, Some(b"unstaged"));
        }
        capture(&home, &cache, &Disk::default()).unwrap()
    };
    let before = snapshot(0);
    let incoming = snapshot(2);
    let here = snapshot(1);
    let job = Landing::new(&home, &cache, &root.path().join("journal"));
    job.prepare(&before, &here, &incoming, Action::Land, "Mini")
        .unwrap();
    job.finish().unwrap();
    let staged = Git::at(&home).tree(&git(&home, &["write-tree"])).unwrap();
    for (name, a, b, c) in &cases {
        let expected = *b;
        let got = staged
            .get(name)
            .map(|file| git(&home, &["cat-file", "blob", &file.digest]));
        assert_eq!(got.as_deref(), expected, "{name} {a:?} {b:?} {c:?}");
        assert_eq!(fs::read(home.join(name)).unwrap(), b"unstaged");
    }
    job.action(Action::Undo).unwrap();
    assert_eq!(capture(&home, &cache, &Disk::default()).unwrap(), here);
}

#[test]
fn renames_keep_both_versions_of_a_binary_and_undo_reverses_only_the_trip() {
    let root = tempdir().unwrap();
    let home = root.path().join("home");
    fs::create_dir(&home).unwrap();
    let cache = root.path().join("cache");
    let snapshot = |at: &str, bytes: &[u8]| {
        for name in ["original", "renamed", "moved"] {
            put(&home, name, (name == at).then_some(bytes));
        }
        capture(&home, &cache, &Disk::default()).unwrap()
    };
    let base = snapshot("original", b"original\0");
    let incoming = snapshot("renamed", b"away\0");
    let local = snapshot("moved", b"local\0");
    let job = Landing::new(&home, &cache, &root.path().join("journal"));
    job.prepare(&base, &local, &incoming, Action::Land, "Mini")
        .unwrap();
    job.finish().unwrap();
    assert_eq!(fs::read(home.join("renamed")).unwrap(), b"away\0");
    assert_eq!(fs::read(home.join("moved")).unwrap(), b"local\0");
    job.action(Action::Undo).unwrap();
    assert_eq!(capture(&home, &cache, &Disk::default()).unwrap(), local);
}

#[test]
fn a_heading_or_existing_marker_in_an_example_can_be_combined() {
    for example in [
        "Heading\n========\n",
        "<<<<<<< old example\n",
        ">>>>>>> other example\n",
    ] {
        let root = tempdir().unwrap();
        let folder = root.path().join("home");
        fs::create_dir(&folder).unwrap();
        let cache = root.path().join("cache");
        let snap = |text: &str| {
            put(&folder, "guide.md", Some(text.as_bytes()));
            capture(&folder, &cache, &Disk::default()).unwrap()
        };
        let base = snap("old");
        let away = snap("updated");
        let home = snap(example);
        let job = Landing::new(&folder, &cache, &root.path().join("journal"));
        job.prepare(&base, &home, &away, Action::Land, "Mini")
            .unwrap();
        let combine = root.path().join("combine");
        job.export_conflicts(&combine).unwrap();
        let both = format!("{example}updated\n");
        fs::write(combine.join("combined/guide.md"), &both).unwrap();
        job.combined(&combine).unwrap();
        job.finish().unwrap();
        assert_eq!(fs::read_to_string(folder.join("guide.md")).unwrap(), both);
    }
}

#[test]
#[ignore = "requires a disposable second volume in KUVO_TEST_TRIP_VOLUME"]
fn a_landing_and_undo_across_disks() {
    let disk = PathBuf::from(std::env::var_os("KUVO_TEST_TRIP_VOLUME").unwrap());
    for tracked in [false, true] {
        let temp = tempdir().unwrap();
        let work = tempfile::tempdir_in(&disk).unwrap();
        let folder = if tracked {
            repo(work.path())
        } else {
            let path = work.path().join("plain");
            fs::create_dir(&path).unwrap();
            path
        };
        assert_ne!(
            kuvo_os::files::file_stamp(temp.path()).unwrap().device,
            kuvo_os::files::file_stamp(&folder).unwrap().device
        );
        let cache = temp.path().join("cache");
        let snap = |text: &str| {
            put(&folder, "page", Some(text.as_bytes()));
            if tracked {
                git(&folder, &["add", "page"]);
            }
            capture(&folder, &cache, &Disk::default()).unwrap()
        };
        let away = snap("new");
        let base = snap("old");
        let journal = temp.path().join("landing");
        let job = Landing::new(&folder, &cache, &journal);
        job.prepare(&base, &base, &away, Action::Land, "Mini")
            .unwrap();
        job.finish().unwrap();
        assert_eq!(capture(&folder, &cache, &Disk::default()).unwrap(), away);
        let job = Landing::new(&folder, &cache, &journal);
        job.action(Action::Undo).unwrap();
        assert_eq!(capture(&folder, &cache, &Disk::default()).unwrap(), base);
        job.action(Action::PutBack).unwrap();
        assert_eq!(capture(&folder, &cache, &Disk::default()).unwrap(), away);
        job.retire().unwrap();
        assert_eq!(fs::read_dir(work.path()).unwrap().count(), 1);
        if tracked {
            assert!(!git(&folder, &["status", "--porcelain"]).contains("kuvo-"));
            assert!(!folder.join(".git/index.lock").exists());
        }
    }
}

mod review;

mod histories;
