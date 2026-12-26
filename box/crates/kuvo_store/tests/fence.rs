//! The process-wide fence, alone in its own test process: a resident replaced by another stops
//! writing the home, and journals and records it would have touched stay as the new one left them.

use std::fs;

use kuvo_store::{fence, files, work_queue::{Database, OWN, state}};

#[test]
fn a_replaced_resident_can_no_longer_write_the_home() {
    let home = tempfile::tempdir().unwrap();
    let run = home.path().join("run");
    let record = run.join("serve.json");
    let journal = home.path().join("data/activity.log");
    fs::create_dir_all(journal.parent().unwrap()).unwrap();
    // A copy of a home whose Kuvo was stopped as it made its Work Queue, with SQLite's journal still there.
    #[cfg(all(unix, debug_assertions))]
    let cut_short = {
        let home = tempfile::tempdir().unwrap();
        let cuts = kuvo_store::test_cuts::Cuts::of(home.path());
        Database::of(home.path()).write(|tables| tables.put_state(state::LABELS, &serde_json::json!({}))).unwrap();
        let cut = |home: &std::path::Path| {
            let file = home.join(kuvo_store::work_queue::FILE);
            let (saved, journal) = (fs::read(&file).ok()?, fs::read(format!("{}-journal", file.display())).ok()?);
            (!saved.is_empty() && journal.first().is_some_and(|byte| *byte != 0)).then_some((saved, journal))
        };
        let home = cuts.ended().into_iter().find(|home| cut(home.path()).is_some()).unwrap();
        move || (home.path().to_owned(), cut(home.path()))
    };

    // Nothing is fenced before a resident claims the home.
    files::write_secret(&record, b"before").unwrap();
    fence::claim(&run, "first").unwrap();
    assert_eq!(fs::read(run.join(fence::EPOCH)).unwrap(), b"first");
    assert!(!fence::superseded());
    files::write_secret(&record, b"first").unwrap();
    files::append_journal_record(&journal, b"first\n").unwrap();
    let queue = Database::of(home.path());
    let label = |name: &str| queue.write(|tables| tables.put_state(state::LABELS, &serde_json::json!({"labels": [name]})));
    label("first").unwrap();

    // The next resident claims the same home, as it starts after this one's stop.
    fs::write(run.join(fence::EPOCH), b"second").unwrap();
    assert!(fence::superseded());
    for refused in [
        files::write_secret(&record, b"late"),
        files::write_atomic_unflushed(&record, b"late"),
        files::write_new(&run.join("new.json"), b"late"),
        files::append_journal_record(&journal, b"late\n"),
        files::remove_file_synced(&record),
        files::replace_synced(&record, &run.join("moved.json")),
    ] {
        assert_eq!(
            refused.unwrap_err().kind(),
            std::io::ErrorKind::PermissionDenied
        );
    }
    assert!(label("late").unwrap_err().to_string().contains("no longer writes"));
    #[cfg(all(unix, debug_assertions))]
    {
        let (home, before) = cut_short();
        let error = kuvo_store::work_queue::read(&home, |tables| tables.state(state::LABELS)).unwrap_err();
        assert!(error.to_string().contains("no longer writes"), "{error}");
        assert_eq!(cut_short().1, before);
    }
    let saved = queue.read(|tables| Ok::<_, kuvo_store::sqlite::Error>((tables.state(state::LABELS)?, tables.has_items(OWN)?))).unwrap();
    assert_eq!(saved, (Some(serde_json::json!({"labels": ["first"]})), false));
    assert_eq!(fs::read(&record).unwrap(), b"first");
    assert_eq!(fs::read(&journal).unwrap(), b"first\n");
    assert!(!run.join("new.json").exists());
    assert!(!run.join("moved.json").exists());

    // A home being erased fences nothing; a fresh claim writes again.
    fs::remove_file(run.join(fence::EPOCH)).unwrap();
    assert!(!fence::superseded());
    fence::claim(&run, "third").unwrap();
    files::write_secret(&record, b"third").unwrap();
    assert_eq!(fs::read(&record).unwrap(), b"third");
}
