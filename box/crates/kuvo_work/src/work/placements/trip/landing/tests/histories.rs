//! A seeded file-history model independent of the journal. One-line
//! files make the only overlap an edit to the same line.
use super::*;

#[test]
fn generated_histories_preserve_home_and_later_edits() {
    let mut seed = 7255u64;
    let mut draw = |n: u64| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        (seed >> 32) % n
    };
    let mut cases = 0;
    for _ in 0..16 {
        let temp = tempdir().unwrap();
        let folder = temp.path().join("plain");
        let cache = temp.path().join("cache");
        fs::create_dir(&folder).unwrap();
        let mut base = BTreeMap::new();
        let mut home = BTreeMap::new();
        let mut away = BTreeMap::new();
        let mut merged = BTreeMap::new();
        let mut conflicts = Vec::new();
        for i in 0..16 {
            let name = format!("f{i}");
            let mut state = || match draw(4) {
                0 => None,
                1 => Some("a"),
                2 => Some("b"),
                _ => Some("c"),
            };
            let a = state();
            let mut b = a;
            let mut c = a;
            for _ in 0..3 {
                let edit = state();
                if edit == Some("a") {
                    continue;
                }
                if state().is_some() {
                    c = edit
                } else {
                    b = edit
                }
            }
            base.insert(name.clone(), a);
            home.insert(name.clone(), b);
            away.insert(name.clone(), c);
            let expected = if a == c || b == c {
                b
            } else if a == b {
                c
            } else if b.is_none() || c.is_none() {
                b.or(c)
            } else {
                conflicts.push(name.clone());
                Some("combined")
            };
            merged.insert(name, expected);
            cases += 1;
        }
        let apply = |files: &BTreeMap<String, Option<&str>>| {
            for (name, value) in files {
                put(&folder, name, value.map(str::as_bytes));
            }
            capture(&folder, &cache, &Disk::default()).unwrap()
        };
        let check = |files: &BTreeMap<String, Option<&str>>| {
            for (name, value) in files {
                assert_eq!(
                    fs::read_to_string(folder.join(name)).ok().as_deref(),
                    *value,
                    "{name}"
                );
            }
        };
        let first = apply(&base);
        let incoming = apply(&away);
        let here = apply(&home);
        let job = Landing::new(&folder, &cache, &temp.path().join("journal"));
        let report = job
            .prepare(&first, &here, &incoming, Action::Land, "Mini")
            .unwrap();
        conflicts.sort();
        assert_eq!(report.conflicts, conflicts);
        check(&home);
        job.finish().unwrap();
        if !conflicts.is_empty() {
            let attempt = job.attempt("msg_history").unwrap();
            for name in conflicts {
                put(&attempt.folder.join("result"), &name, Some(b"combined"));
            }
            job.combined(attempt).unwrap();
        }
        check(&merged);
        let key = format!("f{}", draw(16));
        put(&folder, &key, Some(b"later"));
        if home[&key] != merged[&key] {
            assert!(
                job.action(Action::Undo)
                    .unwrap_err()
                    .to_string()
                    .contains(&key)
            );
            check(&{
                let mut after = merged.clone();
                after.insert(key.clone(), Some("later"));
                after
            });
            put(&folder, &key, merged[&key].map(str::as_bytes));
        } else {
            home.insert(key.clone(), Some("later"));
            merged.insert(key, Some("later"));
        }
        job.action(Action::Undo).unwrap();
        check(&home);
        job.action(Action::PutBack).unwrap();
        check(&merged);
        job.retire().unwrap();
    }
    eprintln!("independent histories: {cases}");
}

#[cfg(unix)]
#[test]
fn three_states_through_real_packs_and_interrupted_checkouts() {
    type Expected = BTreeMap<String, String>;
    fn contents(at: &Path) -> Expected {
        fs::read_dir(at)
            .unwrap()
            .map(Result::unwrap)
            .filter(|f| f.file_name() != ".git")
            .map(|f| {
                (
                    f.file_name().into_string().unwrap(),
                    fs::read_to_string(f.path()).unwrap(),
                )
            })
            .collect()
    }
    fn stage(at: &Path) -> Expected {
        git(at, &["ls-files"])
            .lines()
            .map(|name| (name.into(), git(at, &["show", &format!(":{name}")])))
            .collect()
    }
    let mut stops = 0;
    let mut interleaved = 0;
    for tracked in [false, true] {
        for onward in [false, true] {
            let tmp = tempdir().unwrap();
            let root = tmp.path();
            let home = if tracked {
                repo(root)
            } else {
                fs::create_dir(root.join("home")).unwrap();
                root.join("home")
            };
            for name in ["a", "b", "c", "d", "e", "f", "g"] {
                put(&home, name, Some(b"arrived"));
            }
            if tracked {
                git(&home, &["add", "."]);
            }
            put(&home, "c", Some(b"working on departure"));
            let mut old = contents(&home);
            let previous = tracked.then(|| stage(&home));
            let cache = root.join("cache");
            let base = capture(&home, &cache, &Disk::default()).unwrap();
            let pack = root.join("pack");
            base.pack(&home, &cache, None, &pack).unwrap();
            let second = root.join("second");
            let arrival = receive(&pack, &second, None).unwrap();
            let saved = root.join("saved");
            capture(&second, &saved, &Disk::default()).unwrap();
            let mut expected = old.clone();
            let mut index = previous.clone();
            if tracked {
                for name in ["a", "c", "d", "e", "f"] {
                    put(&second, name, Some(b"staged"));
                }
                put(&second, "b", None);
                git(&second, &["add", "-A"]);
                git(&second, &["update-index", "--skip-worktree", "c"]);
                put(&second, "c", Some(b"local edit"));
                let entries = index.as_mut().unwrap();
                entries.remove("b");
                for name in ["a", "d", "e", "f"] {
                    entries.insert(name.into(), "staged".into());
                }
            } else {
                put(&second, "c", None);
                std::os::unix::fs::symlink("a", second.join("c")).unwrap();
            }
            for name in ["a", "g", "new"] {
                put(&second, name, Some(b"working"));
                expected.insert(name.into(), "working".into());
            }
            for name in ["b", "d"] {
                put(&second, name, None);
                expected.remove(name);
            }
            for name in ["e", "f"] {
                put(&second, name, Some(b"arrived"));
            }
            let other = root.join("other");
            let mut next = capture(&second, &other, &Disk::default()).unwrap();
            next.carry(&second, &other, &arrival, &saved).unwrap();
            assert_eq!(
                next.left_behind(&second, &other).unwrap(),
                (vec!["c".to_owned()], 1)
            );
            if onward {
                let third = root.join("third");
                next.encode(&second, &other, None, &pack).unwrap();
                let third_base = receive(&pack, &third, None).unwrap();
                assert_eq!(contents(&third), expected);
                if tracked {
                    assert_eq!(stage(&third), index.clone().unwrap());
                }
                let saved = root.join("third-cache");
                next = capture(&third, &saved, &Disk::default()).unwrap();
                next.carry(&third, &saved, &third_base, &saved).unwrap();
                next.encode(&third, &saved, Some(&base), &pack).unwrap();
            } else {
                next.encode(&second, &other, Some(&base), &pack).unwrap();
            }
            let incoming = import(&home, &cache, &base, &pack).unwrap();
            put(&home, "unrelated", Some(b"extra"));
            for map in [&mut old, &mut expected] {
                map.insert("unrelated".into(), "extra".into());
            }
            let here = capture(&home, &cache, &Disk::default()).unwrap();
            let journal = root.join("journal");
            let job = Landing::new(&home, &cache, &journal);
            job.prepare(&base, &here, &incoming, Action::Land, "Other")
                .unwrap();
            job.finish().unwrap();
            job.action(Action::Undo).unwrap();
            job.action(Action::PutBack).unwrap();
            for action in [Action::Land, Action::Undo, Action::PutBack] {
                let mut plan = job.plan(action).unwrap();
                // Simulate an interruption before the observed outcome is saved.
                plan.reverse = None;
                let (from, to, prior, target) = if action == Action::Undo {
                    (&expected, &old, &index, &previous)
                } else {
                    (&old, &expected, &previous, &index)
                };
                let names = ["a", "b", "d", "g", "new"];
                for cut in 0..=names.len() + usize::from(tracked) {
                    for change in ["none", "stage", "commit", "switch"] {
                        if !tracked && change != "none" {
                            continue;
                        }
                        job.save(&plan).unwrap();
                        job.record(action, Phase::Writing).unwrap();
                        // Simulate Git exiting after an arbitrary prefix, and
                        // separately after it has changed the real index.
                        for (i, n) in names.iter().enumerate() {
                            put(
                                &home,
                                n,
                                if i < cut { to } else { from }
                                    .get(*n)
                                    .map(String::as_bytes),
                            );
                        }
                        if tracked {
                            let tree = if cut > names.len() {
                                &plan.after.index
                            } else {
                                &plan.before.index
                            };
                            git(&home, &["read-tree", tree]);
                            assert_eq!(
                                &Some(stage(&home)),
                                if cut > names.len() { target } else { prior }
                            );
                        }
                        let mutate = change != "none";
                        if mutate {
                            match change {
                                "stage" => {
                                    git(&home, &["add", "unrelated"]);
                                }
                                "commit" => {
                                    git(
                                        &home,
                                        &["commit", "--only", "--allow-empty", "-qm", "separate"],
                                    );
                                }
                                "switch" => {
                                    git(&home, &["switch", "-qc", "other"]);
                                }
                                _ => unreachable!(),
                            }
                        }
                        let status = || {
                            (
                                git(&home, &["symbolic-ref", "HEAD"]),
                                git(&home, &["rev-parse", "HEAD"]),
                                git(&home, &["write-tree"]),
                            )
                        };
                        let kept = mutate.then(status);
                        let restart = Landing::new(&home, &cache, &journal);
                        restart.recover().unwrap();
                        restart.recover().unwrap();
                        assert_eq!(&contents(&home), to, "{action:?}, cut {cut}");
                        if let Some(kept) = kept {
                            assert_eq!(status(), kept, "{action:?}, cut {cut}, {change}");
                            let result = restart.plan(action).unwrap();
                            let reverse = result.reverse.unwrap();
                            assert_eq!(result.after.head, reverse.head);
                            assert_eq!(result.after.branch, reverse.branch);
                            assert_eq!(result.after.index, reverse.index);
                            interleaved += 1;
                            match change {
                                "commit" => {
                                    git(
                                        &home,
                                        &[
                                            "update-ref",
                                            "refs/heads/main",
                                            plan.before.head.as_deref().unwrap(),
                                        ],
                                    );
                                }
                                "switch" => {
                                    git(&home, &["symbolic-ref", "HEAD", "refs/heads/main"]);
                                    git(&home, &["branch", "-D", "other"]);
                                }
                                _ => {}
                            }
                        } else {
                            if tracked {
                                assert_eq!(&Some(stage(&home)), target);
                            }
                            stops += 1;
                        }
                    }
                }
            }
        }
    }
    eprintln!("Three states, two or three computers, Land/Undo/Put Back: {stops} restart points");
    assert_eq!(stops, 78);
    eprintln!("Stage, commit, switch after each Git prefix: {interleaved}");
    assert_eq!(interleaved, 126);
}
