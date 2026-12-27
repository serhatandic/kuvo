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
        if !conflicts.is_empty() {
            let answers = temp.path().join("answers");
            job.export_conflicts(&answers).unwrap();
            for name in conflicts {
                put(&answers.join("combined"), &name, Some(b"combined"));
            }
            job.combined(&answers).unwrap();
        }
        job.finish().unwrap();
        check(&merged);
        let key = format!("f{}", draw(16));
        put(&folder, &key, Some(b"later"));
        home.insert(key.clone(), Some("later"));
        merged.insert(key, Some("later"));
        job.action(Action::Undo).unwrap();
        check(&home);
        job.action(Action::PutBack).unwrap();
        check(&merged);
        job.retire().unwrap();
    }
    eprintln!("independent histories: {cases}");
}

#[test]
fn interruptions_during_forward_reverse_and_rollback_preserve_unrelated_work() {
    let mut total = 0;
    for action in [Action::Land, Action::Undo, Action::PutBack] {
        for reverse in [false, true] {
            for crash in 1..=70 {
                let temp = tempdir().unwrap();
                let folder = temp.path().join("home");
                fs::create_dir(&folder).unwrap();
                let cache = temp.path().join("cache");
                let journal = temp.path().join("journal");
                let shot = |value: &[u8]| {
                    for name in ["a", "b"] {
                        put(&folder, name, Some(value));
                    }
                    capture(&folder, &cache, &Disk::default()).unwrap()
                };
                let incoming = shot(b"new");
                let base = shot(b"old");
                let job = Landing::new(&folder, &cache, &journal);
                if action != Action::Land {
                    job.prepare(&base, &base, &incoming, Action::Land, "Mini")
                        .unwrap();
                    job.finish().unwrap();
                    if action == Action::PutBack {
                        job.action(Action::Undo).unwrap();
                    }
                }
                let (before, after) = if action == Action::Undo {
                    ("new", "old")
                } else {
                    ("old", "new")
                };
                let mut count = 0;
                let mut intervened = false;
                let mut observe = || {
                    count += 1;
                    if reverse
                        && !intervened
                        && fs::read_to_string(folder.join("a")).as_deref().ok() == Some(after)
                    {
                        put(&folder, "b", Some(b"person"));
                        intervened = true;
                    }
                    if count == crash {
                        return Err(io::Error::other("power lost"));
                    }
                    Ok(())
                };
                let outcome = if action == Action::Land {
                    job.apply_with(&base, &base, &incoming, action, "Mini", &mut observe)
                } else {
                    job.action_with(action, &mut observe).map(|_| ())
                };
                put(&folder, "unrelated", Some(b"person"));
                let restart = Landing::new(&folder, &cache, &journal);
                let _ = restart.recover();
                restart.recover().unwrap();
                assert_eq!(fs::read(folder.join("unrelated")).unwrap(), b"person");
                let a = fs::read_to_string(folder.join("a")).unwrap();
                let b = fs::read_to_string(folder.join("b")).unwrap();
                if intervened {
                    assert_eq!(
                        (a.as_str(), b.as_str()),
                        (before, "person"),
                        "{action:?} {crash}"
                    );
                } else {
                    assert!(
                        a == b && (a == before || a == after),
                        "{action:?} {crash}: {a} {b}"
                    );
                }
                if count < crash {
                    assert_eq!(outcome.is_err(), reverse);
                    eprintln!("{action:?} rollback={reverse}: {count} stops");
                    total += count;
                    break;
                }
                assert!(crash < 70);
            }
        }
    }
    eprintln!("crash boundaries with unrelated edit: {total}");
}
