//! Passes must carry the original arrival even if the receiver supplies
//! an older checkout to save traffic, or the source is restarted.
#![cfg(unix)]
use super::*;
use crate::work::placements::WorkSettings;
use crate::work::placements::trip::tests::{git, repo};

#[test]
fn onward_passes_keep_arrival_entries_or_fail_closed_without_the_record() {
    for (tracked, seeded) in [(false, false), (true, false), (true, true)] {
        let tmp = tempfile::tempdir().unwrap();
        let root_dir = tmp.path();
        let middle = root_dir.join("middle");
        let at = root(&middle, "mov_arrived").unwrap();
        files::create_private_dirs(&at).unwrap();
        let a = if tracked {
            let a = repo(root_dir);
            fs::write(a.join(".env"), "template").unwrap();
            git(&a, &["add", ".env"]);
            git(&a, &["commit", "-qm", "template"]);
            fs::write(a.join("page"), "stage").unwrap();
            git(&a, &["add", "page"]);
            fs::write(a.join("page"), "draft").unwrap();
            a
        } else {
            let a = root_dir.join("plain");
            fs::create_dir_all(a.join("nested")).unwrap();
            fs::write(a.join("nested/file"), "original").unwrap();
            fs::write(a.join("page"), "draft").unwrap();
            a
        };
        let cache = root_dir.join("cache");
        let archive = root_dir.join("first");
        let disk = Disk::default();
        let base = capture(&a, &cache, &disk).unwrap();
        base.pack(&a, &cache, None, &archive).unwrap();
        let b = at.join("work");
        let arrival = receive(&archive, &b, None).unwrap();
        capture(&b, &at.join("base"), &disk).unwrap();
        write(&at.join("base.json"), &arrival).unwrap();
        let t = ProjectTrip {
            id: "mov_onward".into(),
            peer: encode(&[3; 32]),
            sessions: vec!["ses_trip".into()],
            folder: b.clone(),
            home: false,
            env: None,
        };
        let row = Record {
            version: 1,
            peer: encode(&[1; 32]),
            origin: Some(Origin::example()),
            identity: home::identity(&b).unwrap(),
            from: String::new(),
            stays: None,
            sessions: t.sessions.clone(),
            folder: b.clone(),
            created: now(),
            source: false,
            ready: true,
            home: false,
        };
        write(&at.with_extension("json"), &row).unwrap();
        write(
            &at.join("visitor"),
            &home::Point::Departure(Origin::example().trip),
        )
        .unwrap();
        if tracked {
            git(&b, &["rm", "--cached", ".env"]);
            fs::write(b.join(".env"), "private").unwrap();
            fs::write(b.join("page"), "hidden stage").unwrap();
            git(&b, &["add", "page"]);
            git(&b, &["update-index", "--skip-worktree", "page"]);
            fs::write(b.join("page"), "hidden work").unwrap();
        } else {
            fs::remove_file(b.join("page")).unwrap();
            std::os::unix::fs::symlink("elsewhere", b.join("page")).unwrap();
            git(&b.join("nested"), &["init", "-q"]);
            fs::write(b.join("nested/file"), "nested").unwrap();
        }
        let owner = Placements::new(
            &middle,
            WorkSettings::new(&middle, &middle.join("account"), false),
        );
        let seed = seeded.then(|| Seed {
            placement: "plc_copy".into(),
            head: git(&a, &["rev-parse", "HEAD"]),
        });
        let prior = seed.as_ref().map(|s| committed(&a, &s.head).unwrap());
        let check = |folder: &Path| {
            assert_eq!(fs::read(folder.join("page")).unwrap(), b"draft");
            if tracked {
                assert_eq!(git(folder, &["show", ":page"]), "stage");
                assert_eq!(fs::read(folder.join(".env")).unwrap(), b"template");
            } else {
                assert_eq!(fs::read(folder.join("nested/file")).unwrap(), b"original");
            }
        };
        owner.freeze(&t, None, None).unwrap();
        let first = owner.build_pass(&t, false, 0, &disk, seed).unwrap();
        assert_eq!(first.seed.is_some(), seeded);
        let first_dir = root_dir.join("first-pass");
        let first_tree = receive(
            &pack::pack_path(&middle, &first.pack.id),
            &first_dir,
            prior.as_ref().map(|p| (a.as_path(), p)),
        )
        .unwrap();
        check(&first_dir);
        fs::write(b.join("late"), "edit").unwrap();
        // A missing or damaged arrival must not turn a visitor into a local project.
        let path = at.with_extension("json");
        let stored = fs::read(&path).unwrap();
        fs::remove_file(&path).unwrap();
        assert!(owner.build_pass(&t, true, 1, &disk, None).is_err());
        fs::write(path, stored).unwrap();
        let last = owner.build_pass(&t, true, 1, &disk, None).unwrap();
        let c = root_dir.join("third");
        let origin = root_dir.join("original.json");
        let delivered = receive_with_base(
            &pack::pack_path(&middle, &last.pack.id),
            &c,
            Some((&first_dir, &first_tree)),
            Some(&origin),
        )
        .unwrap();
        check(&c);
        let saved = root_dir.join("third-cache");
        let mut send = capture(&c, &saved, &disk).unwrap();
        send.carry(&c, &saved, &delivered, &saved).unwrap();
        // Return relative to the original departure, including the late edit.
        send.encode(
            &c,
            &saved,
            Some(&read::<Snapshot>(&origin).unwrap()),
            &archive,
        )
        .unwrap();
        let incoming = landing::import(&a, &cache, &base, &archive).unwrap();
        let job = landing::Landing::new(&a, &cache, &root_dir.join("journal"));
        job.prepare(&base, &base, &incoming, landing::Action::Land, "Third")
            .unwrap();
        job.finish().unwrap();
        check(&a);
        assert_eq!(fs::read(a.join("late")).unwrap(), b"edit");
    }
}
