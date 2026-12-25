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
