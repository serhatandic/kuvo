//! Regressions from the independent landing review. These use the public
//! capture, pack, import and landing operations with real work directories.
use super::*;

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
            assert_eq!(trip.job.finish().unwrap().left, [".env"]);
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
        trip.land();
        assert_eq!(fs::read(trip.home.join(name)).unwrap(), b"draft");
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
    fs::rename(&trip.home, &moved).unwrap();
    fs::create_dir(&trip.home).unwrap();
    assert!(trip.job.finish().is_err());
    assert!(!trip.home.join("page").exists());
    fs::remove_dir(&trip.home).unwrap();
    fs::rename(moved, &trip.home).unwrap();
    trip.job.finish().unwrap();
    assert_eq!(fs::read(trip.home.join("page")).unwrap(), b"new");
}

#[test]
fn a_late_edit_stays_on_the_initial_run_too() {
    let t = Trip::changed();
    put(&t.home, "page", Some(b"newer"));
    assert_eq!(t.job.finish().unwrap().left, ["page"]);
    t.job.action(Action::Undo).unwrap();
    assert_eq!(fs::read(t.home.join("page")).unwrap(), b"newer");
}

#[test]
fn undo_preserves_an_edit_between_checkout_and_observation() {
    let t = Trip::new(false, |_| {});
    put(&t.away, "page", Some(b"away"));
    put(&t.away, "extra", Some(b"added"));
    t.plan();

    // Split publication at the last point an editor can save before
    // Kuvo records what landed. Neither file was skipped at checkout.
    let mut plan = t.job.plan(Action::Land).unwrap();
    let git = t.job.git(plan.plain).unwrap();
    t.job.record(Action::Land, Phase::Writing).unwrap();
    let skipped = t.job.checkout(&plan, &git, false, false, None).unwrap();
    assert!(skipped.is_empty());
    assert_eq!(fs::read(t.home.join("page")).unwrap(), b"away");
    assert_eq!(fs::read(t.home.join("extra")).unwrap(), b"added");
    put(&t.home, "page", Some(b"saved by the editor"));
    t.job.observe(&mut plan, &git, false).unwrap();
    t.job.save(&plan).unwrap();
    let report = t.job.finish().unwrap();

    t.job.action(Action::Undo).unwrap();
    assert_eq!(
        fs::read(t.home.join("page")).unwrap(),
        b"saved by the editor"
    );
    assert!(!t.home.join("extra").exists());
    assert_eq!(report.left, ["page"]);
    assert_eq!(report.files, 1);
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
fn undo_refuses_a_later_commit_even_with_the_same_branch_index_and_files() {
    let t = Trip::new(true, |_| {});
    put(&t.away, "page", Some(b"from away"));
    git(&t.away, &["commit", "-qam", "away"]);
    assert_eq!(t.land().commits, 1);
    let head = || git(&t.home, &["rev-parse", "HEAD"]);
    assert_eq!(head(), git(&t.away, &["rev-parse", "HEAD"]));

    // Only HEAD changes. A different tree could trip the staging guard.
    git(&t.home, &["commit", "--allow-empty", "-qm", "later"]);
    let later = head();
    let undo = t.job.action(Action::Undo);
    assert_eq!(head(), later);
    assert!(undo.is_err());
    assert_eq!(git(&t.home, &["status", "--porcelain"]), "");
    assert_eq!(fs::read(t.home.join("page")).unwrap(), b"from away");
    assert_eq!(t.job.report().unwrap().unwrap().0, Action::Land);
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
fn an_interrupted_combine_finishes_from_the_saved_trees() {
    let t = Trip::new(false, |home| put(home, "second", Some(b"old")));
    for name in ["page", "second"] {
        put(&t.home, name, Some(b"mine"));
        put(&t.away, name, Some(b"theirs"));
    }
    put(&t.away, "clean", Some(b"addition"));
    assert_eq!(t.land().conflicts, ["page", "second"]);
    put(&t.home, "page", Some(b"newer"));
    let attempt = t.job.attempt("msg_started").unwrap();
    let result = attempt.folder.join("result");
    for name in ["page", "second"] {
        put(&result, name, Some(b"both"));
    }
    t.job.prepare_combination(attempt).unwrap();
    // Git wrote the first file, then the resident stopped. The old
    // turn has no authority to change the rest of the checkout.
    put(&t.home, "page", Some(b"both"));
    put(&result, "second", Some(b"late"));
    let resumed = Landing::new(&t.home, &t.cache, &t.job.journal);
    assert_eq!(resumed.finish().unwrap().combined, ["page", "second"]);
    assert_eq!(resumed.finish().unwrap().files, 3);
    assert_eq!(fs::read(t.home.join("second")).unwrap(), b"both");
    put(&t.home, "page", Some(b"even later"));
    assert!(resumed.action(Action::Undo).is_err());
    assert_eq!(fs::read(t.home.join("page")).unwrap(), b"even later");
    put(&t.home, "page", Some(b"both"));
    resumed.action(Action::Undo).unwrap();
    assert_eq!(fs::read(t.home.join("page")).unwrap(), b"newer");
    assert_eq!(fs::read(t.home.join("second")).unwrap(), b"mine");
    assert!(!t.home.join("clean").exists());
    resumed.action(Action::PutBack).unwrap();
    assert_eq!(fs::read(t.home.join("second")).unwrap(), b"both");
}

#[test]
fn combine_only_uses_named_regular_results_and_rechecks_omissions() {
    let t = Trip::new(false, |home| put(home, "second", Some(b"old")));
    for name in ["page", "second"] {
        put(&t.home, name, Some(b"mine"));
        put(&t.away, name, Some(b"theirs"));
    }
    assert_eq!(t.land().conflicts, ["page", "second"]);
    let attempt = t.job.attempt("msg_first").unwrap();
    put(&attempt.folder.join("result"), "page", Some(b"both"));
    put(&t.home, "second", Some(b"edited meanwhile"));
    assert!(t.job.combined(attempt).is_err());
    assert_eq!(fs::read(t.home.join("page")).unwrap(), b"mine");

    let retry = t.job.attempt("msg_retry").unwrap();
    let result = retry.folder.join("result");
    put(&result, "page", Some(b"both"));
    fs::hard_link(result.join("page"), result.join("second")).unwrap();
    assert!(t.job.combined(retry).is_err());
    assert_eq!(fs::read(t.home.join("page")).unwrap(), b"mine");
    t.job.action(Action::Undo).unwrap();
    assert_eq!(
        fs::read(t.home.join("second")).unwrap(),
        b"edited meanwhile"
    );
}

#[test]
fn combine_uses_untracked_work_in_dist_but_never_its_private_settings() {
    let t = Trip::new(true, |home| {
        fs::create_dir(home.join("dist")).unwrap();
        put(home, "dist/code", Some(b"before"));
        put(home, "dist/.env", Some(b"private"));
    });
    assert_eq!(fs::read(t.away.join("dist/code")).unwrap(), b"before");
    assert!(!t.away.join("dist/.env").exists());
    put(&t.away, "dist/code", Some(b"away"));
    put(&t.home, "dist/code", Some(b"here"));
    assert_eq!(t.land().conflicts, ["dist/code"]);
    let attempt = t.job.attempt("msg_code").unwrap();
    assert_eq!(attempt.names(), ["dist/code"]);
    assert_eq!(
        fs::read(attempt.folder.join("here/dist/code")).unwrap(),
        b"here"
    );
}

#[test]
fn combine_never_offers_newly_private_settings_to_an_agent() {
    let t = Trip::new(true, |home| {
        for name in [".env", ".env.local"] {
            put(home, name, Some(b"template"));
            git(home, &["add", "-f", name]);
        }
        git(home, &["commit", "-qm", "template"]);
    });
    for name in [".env", ".env.local"] {
        put(&t.away, name, Some(b"away"));
        put(&t.home, name, Some(b"mine"));
    }
    assert_eq!(t.land().conflicts, [".env", ".env.local"]);
    // Intent to add names a path in the index but stages no contents.
    git(&t.home, &["rm", "--cached", "-f", ".env.local"]);
    git(&t.home, &["add", "-N", "-f", ".env.local"]);
    put(&t.home, ".env.local", Some(b"private"));
    let first = t.job.attempt("msg_first").unwrap();
    assert!(!first.folder.join("here/.env.local").exists());
    assert_eq!(first.names(), [".env"]);
    put(&first.folder.join("result"), ".env", Some(b"both"));
    git(&t.home, &["rm", "--cached", "-f", ".env"]);
    assert_eq!(t.job.combined(first).unwrap().left, [".env.local", ".env"]);
    put(&t.home, ".env", Some(b"local settings"));
    assert!(t.job.offer(|| panic!("no inputs")).unwrap().is_none());
    assert!(!t.job.journal.join("combine/msg_again/here/.env").exists());
    assert_eq!(fs::read(t.home.join(".env")).unwrap(), b"local settings");
}

#[test]
fn combine_checks_current_exclusions_before_sharing_and_publishing() {
    let t = Trip::new(true, |home| {
        for name in ["config.local.json", "later", "last"] {
            put(home, name, Some(b"old"));
        }
    });
    for name in ["config.local.json", "later", "last", "page"] {
        put(&t.home, name, Some(b"here"));
        put(&t.away, name, Some(b"away"));
    }
    assert_eq!(t.land().conflicts.len(), 4);
    put(
        &t.home,
        ".git/info/exclude",
        Some(b"config.local.json\npage\n"),
    );
    put(&t.home, "config.local.json", Some(b"private"));
    let attempt = t.job.attempt("msg_again").unwrap();
    assert!(!attempt.folder.join("here/config.local.json").exists());
    // An ignore pattern does not hide a tracked file.
    assert_eq!(fs::read(attempt.folder.join("here/page")).unwrap(), b"here");
    for name in ["config.local.json", "later", "last", "page"] {
        put(&attempt.folder.join("result"), name, Some(b"combined"));
    }
    // Even a choice to keep the home version must be rechecked on replay.
    put(&attempt.folder.join("result"), "last", Some(b"here"));
    put(&t.home, ".gitignore", Some(b"later\n"));
    put(&t.home, "later", Some(b"also private"));
    t.job.prepare_combination(attempt).unwrap();
    put(&t.home, ".gitignore", Some(b"later\nlast\n"));
    let report = t.job.finish().unwrap();
    assert_eq!(report.combined, ["page"]);
    assert_eq!(report.left.len(), 3);
    for name in ["config.local.json", "later", "last"] {
        assert!(report.left.iter().any(|s| s == name));
        assert_eq!(
            fs::read(t.job.journal.join("away").join(name)).unwrap(),
            b"away"
        );
    }
    assert_eq!(fs::read(t.home.join("page")).unwrap(), b"combined");
    assert_eq!(
        fs::read(t.home.join("config.local.json")).unwrap(),
        b"private"
    );
    assert_eq!(fs::read(t.home.join("later")).unwrap(), b"also private");
    assert_eq!(fs::read(t.home.join("last")).unwrap(), b"here");
}

#[test]
fn combine_rechecks_exclusions_while_preparing_the_attempt() {
    let t = Trip::new(true, |home| put(home, "settings", Some(b"old")));
    for name in ["page", "settings"] {
        put(&t.home, name, Some(b"mine"));
        put(&t.away, name, Some(b"theirs"));
    }
    assert_eq!(t.land().conflicts, ["page", "settings"]);
    let attempt = t
        .job
        .offer(|| {
            put(&t.home, ".gitignore", Some(b"settings\n"));
            put(&t.home, "settings", Some(b"private"));
            Ok("msg_first".into())
        })
        .unwrap()
        .unwrap();
    assert_eq!(attempt.names(), ["page"]);
    assert!(!attempt.folder.join("here/settings").exists());
}

#[test]
fn combine_retry_remembers_a_move_even_if_another_file_changed() {
    let t = Trip::new(false, |home| put(home, "second", Some(b"old")));
    for name in ["page", "second"] {
        put(&t.home, name, Some(b"home"));
        put(&t.away, name, Some(b"away"));
    }
    assert_eq!(t.land().conflicts, ["page", "second"]);
    let first = t.job.attempt("msg_first").unwrap();
    fs::rename(t.home.join("second"), t.home.join("moved")).unwrap();
    put(&t.home, "page", Some(b"edited"));
    assert!(t.job.combined(first).is_err());
    put(&t.home, "second", Some(b"unrelated"));
    let retry = t.job.attempt("msg_retry").unwrap();
    assert!(!retry.folder.join("here/second").exists());
    put(&retry.folder.join("result"), "page", Some(b"combined"));
    assert_eq!(t.job.combined(retry).unwrap().left, ["second"]);
    assert_eq!(fs::read(t.home.join("second")).unwrap(), b"unrelated");
}

#[test]
fn combine_leaves_a_missing_file_and_a_replacement_directory_alone() {
    let t = Trip::new(false, |home| put(home, "other", Some(b"old")));
    for name in ["page", "other"] {
        put(&t.home, name, Some(b"home"));
        put(&t.away, name, Some(b"away"));
    }
    assert_eq!(t.land().conflicts.len(), 2);
    fs::rename(t.home.join("other"), t.home.join("moved")).unwrap();
    let attempt = t.job.attempt("msg_one").unwrap();
    assert!(!attempt.folder.join("here/other").exists());
    put(&attempt.folder.join("result"), "page", Some(b"both"));
    fs::remove_file(t.home.join("page")).unwrap();
    fs::create_dir(t.home.join("page")).unwrap();
    let report = t.job.combined(attempt).unwrap();
    assert_eq!(report.left, ["other", "page"]);
    assert!(report.combined.is_empty());
    assert!(t.home.join("page").is_dir());
    assert_eq!(fs::read(t.home.join("moved")).unwrap(), b"home");
}

#[test]
#[cfg(unix)]
fn combine_retry_uses_the_new_home_mode() {
    let t = Trip::new(false, |_| {});
    put(&t.home, "page", Some(b"mine"));
    put(&t.away, "page", Some(b"theirs"));
    assert_eq!(t.land().conflicts, ["page"]);
    let page = t.home.join("page");
    let first = t.job.attempt("msg_first").unwrap();
    put(&first.folder.join("result"), "page", Some(b"both"));
    kuvo_os::files::set_mode_at(&page, 0o755).unwrap();
    assert!(t.job.combined(first).is_err());
    let retry = t.job.attempt("msg_retry").unwrap();
    put(&retry.folder.join("result"), "page", Some(b"both"));
    t.job.combined(retry).unwrap();
    assert!(pack::executable(&page));
    t.job.action(Action::Undo).unwrap();
    assert!(pack::executable(&page));
    assert_eq!(fs::read(page).unwrap(), b"mine");
}

#[test]
fn a_change_beats_a_deletion_on_either_computer() {
    for tracked in [false, true] {
        let t = Trip::new(tracked, |dir| put(dir, "picture", Some(b"old\0")));
        put(&t.home, "picture", Some(b"local\0"));
        put(&t.away, "picture", None);
        put(&t.home, "page", None);
        put(&t.away, "page", Some(b"remote"));
        #[cfg(unix)]
        kuvo_os::files::set_mode_at(&t.away.join("page"), 0o755).unwrap();
        let result = t.land();
        assert!(result.conflicts.is_empty());
        assert_eq!(result.files, 2);
        assert_eq!(fs::read(t.home.join("picture")).unwrap(), b"local\0");
        assert_eq!(fs::read(t.home.join("page")).unwrap(), b"remote");
        #[cfg(unix)]
        assert!(pack::executable(&t.home.join("page")));
        t.job.action(Action::Undo).unwrap();
        assert_eq!(fs::read(t.home.join("picture")).unwrap(), b"local\0");
        assert!(!t.home.join("page").exists());
        t.job.action(Action::PutBack).unwrap();
        assert_eq!(fs::read(t.home.join("page")).unwrap(), b"remote");
    }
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

#[test]
fn checkout_lands_clean_at_once_and_undo_refuses_overlap() {
    let t = Trip::new(false, |_| {});
    put(&t.home, "page", Some(b"home"));
    put(&t.away, "page", Some(b"there"));
    put(&t.away, "other", Some(b"added\n"));
    assert_eq!(t.land().conflicts, ["page"]);
    assert_eq!(fs::read(t.home.join("other")).unwrap(), b"added\n");
    put(&t.home, "other", Some(b"added\r\n"));
    assert!(
        t.job
            .action(Action::Undo)
            .unwrap_err()
            .to_string()
            .contains("other")
    );
    assert_eq!(fs::read(t.home.join("other")).unwrap(), b"added\r\n");
}

#[test]
fn checkout_can_add_a_tracked_template() {
    let t = Trip::new(true, |_| {});
    put(&t.away, ".env", Some(b"public"));
    git(&t.away, &["add", ".env"]);
    t.land();
    assert_eq!(git(&t.home, &["show", ":.env"]), "public");
    t.job.action(Action::Undo).unwrap();
    assert!(!t.home.join(".env").exists());
}

#[test]
fn checkout_preserves_hidden_stage_and_work_on_a_third_computer() {
    let t = Trip::new(true, |home| put(home, "page", Some(b"draft")));
    put(&t.away, "page", Some(b"hidden stage"));
    git(&t.away, &["add", "page"]);
    git(&t.away, &["update-index", "--assume-unchanged", "page"]);
    put(&t.away, "page", Some(b"hidden work"));
    let cache = t.root.path().join("other");
    let shot = capture(&t.away, &cache, &Disk::default()).unwrap();
    let file = t.root.path().join("onward");
    shot.pack(&t.away, &cache, Some(&t.base), &file).unwrap();
    let third = t.root.path().join("third");
    let seed = t.root.path().join("seed");
    receive(&t.root.path().join("pack"), &seed, None).unwrap();
    receive(&file, &third, Some((&seed, &t.base))).unwrap();
    assert_eq!(fs::read(third.join("page")).unwrap(), b"draft");
    assert_eq!(git(&third, &["show", ":page"]), "one\ntwo\nthree");
}

#[test]
fn checkout_excludes_nested_projects_even_over_tracked_names() {
    let t = Trip::new(true, |home| {
        fs::create_dir(home.join("vendor")).unwrap();
        put(home, "vendor/text", Some(b"original"));
        git(home, &["add", "vendor"]);
        git(home, &["commit", "-qm", "outer"]);
        git(&home.join("vendor"), &["init", "-q"]);
        put(home, "vendor/text", Some(b"inner"));
    });
    assert_eq!(fs::read(t.away.join("vendor/text")).unwrap(), b"original");
    assert!(t.base.left.contains("vendor"));
}

#[test]
fn a_late_deletion_and_ignored_addition_leave_clean_files_free_to_land() {
    for deleted in [false, true] {
        let t = Trip::new(true, |home| put(home, ".gitignore", Some(b"build\n")));
        put(&t.away, "page", Some(b"new"));
        put(&t.away, "build", Some(b"built"));
        git(&t.away, &["add", "-f", "build"]);
        put(&t.away, "clean", Some(b"clean"));
        t.plan();
        if deleted {
            put(&t.home, "page", None);
        } else {
            put(&t.home, "build", Some(b"ignored"));
        }
        assert_eq!(
            t.job.finish().unwrap().left,
            [if deleted { "page" } else { "build" }]
        );
        assert_eq!(fs::read(t.home.join("clean")).unwrap(), b"clean");
        assert_eq!(git(&t.home, &["ls-files", "build"]), "");
        if deleted {
            assert_eq!(fs::read(t.home.join("build")).unwrap(), b"built");
            t.job.action(Action::Undo).unwrap();
            assert!(!t.home.join("build").exists());
            assert!(!t.home.join("page").exists());
        } else {
            assert_eq!(fs::read(t.home.join("build")).unwrap(), b"ignored");
        }
    }
}

#[test]
fn recovery_names_a_later_save_and_never_claims_it_for_undo() {
    let t = Trip::new(false, |_| {});
    for n in ["a", "page", "z"] {
        put(&t.away, n, Some(b"new"));
    }
    t.plan();
    t.job.record(Action::Land, Phase::Writing).unwrap();
    put(&t.home, "a", Some(b"new"));
    put(&t.home, "page", Some(b"editor"));
    t.job.recover().unwrap();
    assert_eq!(t.job.report().unwrap().unwrap().1.left, ["page"]);
    assert_eq!(fs::read(t.home.join("z")).unwrap(), b"new");
    t.job.action(Action::Undo).unwrap();
    assert_eq!(fs::read(t.home.join("page")).unwrap(), b"editor");
    assert!(!t.home.join("z").exists());
    assert!(!t.home.join("a").exists());
}

#[test]
fn resumed_checkout_never_turns_ignored_settings_into_a_tracked_file() {
    for staged_only in [false, true] {
        let t = Trip::new(true, |home| put(home, ".gitignore", Some(b".env\n")));
        put(&t.away, ".env", Some(b"template"));
        git(&t.away, &["add", "-f", ".env"]);
        git(&t.away, &["commit", "-qm", "add template"]);
        if staged_only {
            put(&t.away, ".env", None);
        }
        put(&t.away, "clean", Some(b"clean"));
        let head = git(&t.home, &["rev-parse", "HEAD"]);
        t.plan();
        t.job.record(Action::Land, Phase::Writing).unwrap();
        put(&t.home, ".env", Some(b"local settings"));
        t.job.recover().unwrap();
        t.job.recover().unwrap();
        let report = t.job.finish().unwrap();
        assert_eq!(git(&t.home, &["ls-files", ".env"]), "");
        assert_eq!(git(&t.home, &["rev-parse", "HEAD"]), head);
        assert!(report.kept_index && report.uncommitted);
        assert!(report.left.contains(&".env".into()));
        assert_eq!(fs::read(t.home.join("clean")).unwrap(), b"clean");
        let send = t.root.path().join("send");
        let pack = t.root.path().join("again");
        capture(&t.home, &send, &Disk::default())
            .unwrap()
            .pack(&t.home, &send, None, &pack)
            .unwrap();
        let other = t.root.path().join("third");
        receive(&pack, &other, None).unwrap();
        assert!(!other.join(".env").exists());
        t.job.action(Action::Undo).unwrap();
        assert_eq!(fs::read(t.home.join(".env")).unwrap(), b"local settings");
        assert!(!t.home.join("clean").exists());
    }
}

#[test]
fn resumed_checkout_keeps_a_later_index_commit_or_branch_through_undo() {
    for change in ["stage", "commit", "switch"] {
        for stage_away in [false, true] {
            let t = Trip::new(true, |_| {});
            if stage_away {
                put(&t.away, "only", Some(b"staged away"));
                git(&t.away, &["add", "only"]);
                put(&t.away, "only", None);
            }
            put(&t.away, "page", Some(b"new"));
            t.plan();
            t.job.record(Action::Land, Phase::Writing).unwrap();
            put(&t.home, "page", Some(b"new"));
            put(&t.home, "extra", Some(b"later"));
            if change == "switch" {
                git(&t.home, &["switch", "-qc", "other"]);
            } else {
                git(&t.home, &["add", "extra"]);
                if change == "commit" {
                    git(&t.home, &["commit", "-qm", "later"]);
                }
            }
            let status = || {
                (
                    git(&t.home, &["symbolic-ref", "HEAD"]),
                    git(&t.home, &["rev-parse", "HEAD"]),
                    git(&t.home, &["write-tree"]),
                )
            };
            let saved = status();
            t.job.recover().unwrap();
            t.job.recover().unwrap();
            assert_eq!(saved, status());
            if stage_away {
                assert!(t.job.finish().unwrap().kept_index);
                assert_eq!(
                    fs::read(t.job.journal.join("staged/only")).unwrap(),
                    b"staged away"
                );
            }
            t.job.action(Action::Undo).unwrap();
            assert_eq!(saved, status());
            assert_eq!(fs::read(t.home.join("extra")).unwrap(), b"later");
            assert_eq!(fs::read(t.home.join("page")).unwrap(), b"one\ntwo\nthree\n");
            t.job.action(Action::PutBack).unwrap();
            assert_eq!(saved, status());
            assert_eq!(fs::read(t.home.join("page")).unwrap(), b"new");
        }
    }
}

#[test]
fn a_stop_after_saving_the_observed_result_never_replays_the_checkout() {
    let trip = Trip::changed();
    trip.job.finish().unwrap();
    // Reopen as if the process had exited after saving the plan but
    // just before recording Done. An editor has restored the old text.
    trip.job.record(Action::Land, Phase::Writing).unwrap();
    put(&trip.home, "page", Some(b"old"));
    trip.job.recover().unwrap();
    assert_eq!(fs::read(trip.home.join("page")).unwrap(), b"old");
    assert!(trip.job.report().unwrap().unwrap().2);
}
