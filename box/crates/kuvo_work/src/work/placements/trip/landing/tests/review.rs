//! Regressions from the independent landing review. These use the public
//! capture, pack, import and landing operations with real work directories.
use super::*;
use std::io::Write;

struct Trip {
    root: tempfile::TempDir,
    home: PathBuf,
    away: PathBuf,
    cache: PathBuf,
    base: Snapshot,
    job: Landing,
}

impl Trip {
    fn new(tracked: bool, setup: impl FnOnce(&Path)) -> Self {
        let root = tempdir().unwrap();
        let home = if tracked {
            repo(root.path())
        } else {
            let here = root.path().join("plain");
            fs::create_dir(&here).unwrap();
            put(&here, "page", Some(b"old"));
            here
        };
        setup(&home);
        let cache = root.path().join("cache");
        let base = capture(&home, &cache, &Disk::default()).unwrap();
        let archive = root.path().join("pack");
        base.pack(&home, &cache, None, &archive).unwrap();
        let away = root.path().join("away");
        receive(&archive, &away, None).unwrap();
        let job = Landing::new(&home, &cache, &root.path().join("journal"));
        Self {
            root,
            home,
            away,
            cache,
            base,
            job,
        }
    }
    fn incoming(&self) -> Snapshot {
        let away_cache = self.root.path().join("other");
        let shot = capture(&self.away, &away_cache, &Disk::default()).unwrap();
        let file = self.root.path().join("return");
        shot.pack(&self.away, &away_cache, Some(&self.base), &file)
            .unwrap();
        import(&self.home, &self.cache, &self.base, &file).unwrap()
    }
    fn plan(&self) -> Report {
        let here = capture(&self.home, &self.cache, &Disk::default()).unwrap();
        self.job
            .prepare(&self.base, &here, &self.incoming(), Action::Land, "Mini")
            .unwrap()
    }
    fn land(&self) -> Report {
        self.plan();
        self.job.finish().unwrap()
    }
    fn changed() -> Self {
        let trip = Self::new(false, |_| {});
        put(&trip.away, "page", Some(b"new"));
        trip.plan();
        trip
    }
}

#[test]
fn a_nested_checkout_in_a_plain_project_is_one_exclusion() {
    let trip = Trip::new(false, |home| {
        let _ = repo(home);
    });
    assert!(trip.base.left.contains("website"));
    assert!(!trip.away.join("website").exists());
}

#[test]
fn a_private_replacement_is_never_saved_on_check_or_undo() {
    for removal in [false, true] {
        let trip = Trip::new(true, |home| {
            if removal {
                put(home, ".env", Some(b"template"));
                git(home, &["add", ".env"]);
            }
        });
        if removal {
            git(&trip.away, &["rm", "-f", ".env"]);
        } else {
            put(&trip.away, ".env", Some(b"template"));
            git(&trip.away, &["add", ".env"]);
        }
        trip.plan();
        if removal {
            trip.job.finish().unwrap();
        }
        put(&trip.home, ".env", Some(b"private replacement"));
        if removal {
            let _ = trip.job.action(Action::Undo);
        } else {
            assert!(trip.job.finish().is_err());
        }
        let digest = hex::encode(Sha256::digest(b"private replacement"));
        assert!(!trip.job.journal.join("contents").join(digest).exists());
        assert_eq!(
            fs::read(trip.home.join(".env")).unwrap(),
            b"private replacement"
        );
    }
}

#[cfg(unix)]
#[test]
fn omitted_is_never_a_deletion() {
    for mode in ["ignored", "hidden", "link"] {
        let trip = Trip::new(mode != "link", |path| {
            put(
                path,
                if mode == "ignored" { "note" } else { "page" },
                Some(b"draft"),
            )
        });
        let name = if mode == "ignored" { "note" } else { "page" };
        match mode {
            "ignored" => put(&trip.away, ".gitignore", Some(b"note\n")),
            "hidden" => {
                git(&trip.away, &["update-index", "--assume-unchanged", "page"]);
            }
            _ => {
                put(&trip.away, "page", None);
                std::os::unix::fs::symlink("another", trip.away.join("page")).unwrap();
            }
        }
        let report = trip.land();
        assert_eq!(fs::read(trip.home.join(name)).unwrap(), b"draft");
        assert!(report.left.iter().any(|s| s == name));
    }
}

#[test]
fn stage_only_file_cannot_evict_a_home_directory() {
    let trip = Trip::new(true, |_| {});
    fs::create_dir(trip.home.join("thing")).unwrap();
    for (where_, name) in [(&trip.home, "thing/draft"), (&trip.away, "thing")] {
        put(where_, name, Some(b"only in index"));
        git(where_, &["add", name]);
        put(where_, name, None);
    }
    let before = git(&trip.home, &["write-tree"]);
    trip.land();
    assert_eq!(git(&trip.home, &["write-tree"]), before);
}

#[test]
fn replacement_root_is_never_written() {
    let trip = Trip::changed();
    let moved = trip.root.path().join("old");
    let mut changed = false;
    let result = trip.job.start_writing(&mut || {
        if !changed && !trip.home.join("page").exists() {
            fs::rename(&trip.home, &moved)?;
            fs::create_dir(&trip.home)?;
            changed = true;
        }
        Ok(())
    });
    assert!(changed && result.is_err());
    assert!(trip.job.recover().is_err());
    assert!(!trip.home.join("page").exists());
    fs::remove_dir(&trip.home).unwrap();
    fs::rename(moved, &trip.home).unwrap();
    trip.job.recover().unwrap();
    assert!(trip.home.join("page").exists());
}

#[cfg(unix)]
#[test]
fn an_open_descriptor_can_save_after_its_name_was_moved() {
    let trip = Trip::changed();
    let mut f = fs::OpenOptions::new()
        .append(true)
        .open(trip.home.join("page"))
        .unwrap();
    trip.job.finish().unwrap();
    f.write_all(b"-autosave").unwrap();
    f.sync_all().unwrap();
    let undo = trip.job.action(Action::Undo).unwrap();
    assert!(
        undo.left
            .iter()
            .any(|p| fs::read(trip.home.join(p)).is_ok_and(|b| b == b"old-autosave"))
    );
}

#[cfg(unix)]
#[test]
fn replacement_does_not_open_a_private_directory_or_file() {
    use std::os::unix::fs::PermissionsExt;
    let trip = Trip::new(false, |dir| {
        fs::create_dir(dir.join("private")).unwrap();
        put(dir, "private/file", Some(b"old"));
        fs::set_permissions(dir.join("private"), fs::Permissions::from_mode(0o700)).unwrap();
    });
    put(&trip.away, "private/file", Some(b"new"));
    trip.plan();
    fs::set_permissions(
        trip.home.join("private/file"),
        fs::Permissions::from_mode(0o600),
    )
    .unwrap();
    trip.job.finish().unwrap();
    for (name, mode) in [("private", 0o700), ("private/file", 0o600)] {
        assert_eq!(
            fs::metadata(trip.home.join(name))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            mode
        );
    }
}

#[test]
fn binary_copy_reserves_later_incoming_names_too() {
    let t = Trip::new(false, |_| {});
    put(&t.home, "page", Some(b"here\0"));
    put(&t.away, "page", Some(b"there\0"));
    put(&t.away, "page (from Mini)", Some(b"other"));
    let report = t.land();
    assert_eq!(
        fs::read(t.home.join(&report.beside[0])).unwrap(),
        b"there\0"
    );
    assert_eq!(fs::read(t.home.join("page (from Mini)")).unwrap(), b"other");
}

#[test]
fn identical_bytes_do_not_prove_publication() {
    let t = Trip::new(false, |_| {});
    put(&t.away, "mine", Some(b"same"));
    t.plan();
    let _ = t.job.start_writing(&mut || {
        if t.job.state()?.is_some_and(|s| s.phase == Phase::Writing) {
            put(&t.home, "mine", Some(b"same"));
            return Err(io::Error::other("stop"));
        }
        Ok(())
    });
    let _ = t.job.recover();
    let _ = t.job.action(Action::Undo);
    assert_eq!(fs::read(t.home.join("mine")).unwrap(), b"same");
}

#[test]
fn scratch_locks_do_not_block_recovery_or_strand_the_real_one() {
    let t = Trip::new(true, |_| {});
    put(&t.away, "page", Some(b"changed"));
    git(&t.away, &["add", "page"]);
    t.plan();
    let lock = t.home.join(".git/index.lock");
    assert!(
        t.job
            .start_writing(&mut || {
                if lock.exists() {
                    put(&t.home, "page", Some(b"edit"));
                    put(&t.cache, "index.lock", Some(b"stale"));
                    return Err(io::Error::other("stop"));
                }
                Ok(())
            })
            .is_err()
    );
    let _ = t.job.recover();
    t.job.recover().unwrap();
    assert!(!lock.exists());
    assert_eq!(fs::read(t.home.join("page")).unwrap(), b"edit");
}

#[test]
fn retry_compares_again_from_departure() {
    let t = Trip::changed();
    put(&t.home, "page", Some(b"newer"));
    assert!(t.job.finish().is_err());
    assert_eq!(t.plan().conflicts, ["page"]);
}

#[test]
fn a_hidden_flag_changed_after_planning_protects_index_only_entries() {
    let t = Trip::new(true, |_| {});
    put(&t.away, "page", Some(b"new"));
    git(&t.away, &["add", "page"]);
    put(&t.away, "page", Some(b"one\ntwo\nthree\n"));
    t.plan();
    git(&t.home, &["update-index", "--assume-unchanged", "page"]);
    put(&t.home, "page", Some(b"private"));
    let _ = t.job.finish();
    assert_eq!(git(&t.home, &["ls-files", "-v", "page"]), "h page");
    assert_eq!(git(&t.home, &["show", ":page"]), "one\ntwo\nthree");
}

#[test]
fn rewinding_home_is_not_consent_to_advance() {
    let t = Trip::new(true, |home| {
        put(home, "second", Some(b"2"));
        git(home, &["add", "second"]);
        git(home, &["commit", "-qm", "second"]);
    });
    git(&t.away, &["commit", "--allow-empty", "-qm", "third"]);
    git(&t.home, &["checkout", "-q", "-B", "main", "HEAD~1"]);
    let head = git(&t.home, &["rev-parse", "HEAD"]);
    assert!(t.land().uncommitted);
    assert_eq!(git(&t.home, &["rev-parse", "HEAD"]), head);
}

#[test]
fn undo_never_follows_a_checkout() {
    let t = Trip::new(true, |_| {});
    put(&t.away, "feature", Some(b"yes"));
    git(&t.away, &["add", "feature"]);
    git(&t.away, &["commit", "-qm", "feature"]);
    t.land();
    git(&t.home, &["checkout", "-qb", "other"]);
    assert!(t.job.action(Action::Undo).is_err());
    assert_eq!(fs::read(t.home.join("feature")).unwrap(), b"yes");
}

#[test]
fn git_cleaning_cannot_prune_undo() {
    let t = Trip::new(true, |home| {
        put(home, "page", Some(b"unique staged"));
        git(home, &["add", "page"]);
        put(home, "page", Some(b"work"));
    });
    put(&t.away, "page", Some(b"away staged"));
    git(&t.away, &["add", "page"]);
    t.land();
    git(&t.home, &["gc", "--prune=now"]);
    t.job.action(Action::Undo).unwrap();
    assert_eq!(git(&t.home, &["show", ":page"]), "unique staged");
}

#[test]
fn all_replacement_data_is_prepared_before_moving_an_original() {
    let t = Trip::changed();
    let plan = t.job.plan(Action::Land).unwrap();
    let content = t
        .job
        .content(plan.edits["page"].after.as_ref().unwrap())
        .unwrap();
    let mut cut = false;
    let outcome = t.job.start_writing(&mut || {
        if !cut && !t.home.join("page").exists() {
            cut = true;
            fs::remove_file(&content)?;
        }
        Ok(())
    });
    assert!(cut && outcome.is_ok());
    assert_eq!(fs::read(t.home.join("page")).unwrap(), b"new");
}

#[test]
fn untouched_reversal_is_exact_for_mixed_endings() {
    let t = Trip::new(false, |home| put(home, "page", Some(b"a\r\nb\nc\r\n")));
    put(&t.away, "page", Some(b"A\r\nb\nc\r\n"));
    t.land();
    t.job.action(Action::Undo).unwrap();
    assert_eq!(fs::read(t.home.join("page")).unwrap(), b"a\r\nb\nc\r\n");
}

#[cfg(unix)]
#[test]
fn a_skipped_link_does_not_move_the_index() {
    let t = Trip::new(true, |home| {
        std::os::unix::fs::symlink("old", home.join("link")).unwrap();
        git(home, &["add", "link"]);
    });
    fs::remove_file(t.away.join("link")).unwrap();
    std::os::unix::fs::symlink("new", t.away.join("link")).unwrap();
    git(&t.away, &["add", "link"]);
    t.land();
    assert_eq!(git(&t.home, &["show", ":link"]), "old");
}

#[test]
fn intent_to_add_travels_as_an_untracked_file() {
    let t = Trip::new(true, |home| {
        put(home, "intent", Some(b"new"));
        git(home, &["add", "-N", "intent"]);
    });
    assert_eq!(git(&t.away, &["ls-files", "intent"]), "");
    assert_eq!(fs::read(t.away.join("intent")).unwrap(), b"new");
    put(&t.away, "page", Some(b"staged"));
    git(&t.away, &["add", "page"]);
    t.land();
    assert_eq!(git(&t.home, &["show", ":page"]), "staged");
}

#[test]
fn a_staged_addition_cannot_claim_an_ignored_file() {
    let t = Trip::new(true, |home| {
        put(home, ".gitignore", Some(b"scratch\n"));
        put(home, "scratch", Some(b"ignored local work"));
    });
    put(&t.away, "scratch", Some(b"new"));
    git(&t.away, &["add", "-f", "scratch"]);
    put(&t.away, "scratch", None);
    t.land();
    assert_eq!(git(&t.home, &["ls-files", "scratch"]), "");
    assert_eq!(
        fs::read(t.home.join("scratch")).unwrap(),
        b"ignored local work"
    );
}

#[test]
fn a_binary_against_a_deletion_is_kept_and_named() {
    let t = Trip::new(false, |_| {});
    put(&t.home, "page", Some(b"local\0"));
    put(&t.away, "page", None);
    let report = t.land();
    assert_eq!(report.left, ["page"]);
    assert_eq!(fs::read(t.home.join("page")).unwrap(), b"local\0");
}

#[test]
fn the_attempt_that_lost_a_race_cannot_supply_proof_on_retry() {
    let t = Trip::new(false, |home| put(home, "z", Some(b"old")));
    for path in ["page", "z"] {
        put(&t.away, path, Some(b"new"));
    }
    t.plan();
    let _ = t.job.start_writing(&mut || {
        if fs::read(t.home.join("page")).is_ok_and(|b| b == b"new") {
            put(&t.home, "z", Some(b"later"))
        }
        Ok(())
    });
    assert_eq!(fs::read(t.home.join("page")).unwrap(), b"old");
    put(&t.home, "z", Some(b"old"));
    t.plan();
    assert!(
        t.job
            .start_writing(&mut || {
                if t.job.state()?.is_some_and(|s| s.phase == Phase::Writing) {
                    put(&t.home, "page", None);
                }
                Ok(())
            })
            .is_err()
    );
    assert!(!t.home.join("page").exists());
}

#[test]
fn a_foreign_lock_ends_preflight_before_a_work_file_moves() {
    let t = Trip::new(true, |_| {});
    put(&t.away, "page", Some(b"updated"));
    git(&t.away, &["add", "page"]);
    t.plan();
    put(&t.home, ".git/index.lock", Some(b"foreign"));
    assert!(t.job.preflight().is_err());
    assert_eq!(
        fs::read(t.home.join(".git/index.lock")).unwrap(),
        b"foreign"
    );
    assert_eq!(fs::read(t.home.join("page")).unwrap(), b"one\ntwo\nthree\n");
    put(&t.home, ".git/index.lock", None);
    t.job.preflight().unwrap();
    t.job.finish().unwrap();
    assert_eq!(git(&t.home, &["show", ":page"]), "updated");
}
