//! Upgrade and rollback with an actual setup owner. No account or relay.
use kuvo_setup::SetupRuntime;
use kuvo_store::link;
use serde_json::{Value, json};
use std::{fs, path::Path};

async fn start(home: &Path) -> Result<(), kuvo_setup::Error> {
    let prepared = SetupRuntime::prepare(home, "Studio".into(), false, None).await?;
    let _running = prepared.start(None)?;
    Ok(())
}

fn file(home: &Path) -> Value {
    serde_json::from_slice(&fs::read(home.join(link::PATH)).unwrap()).unwrap()
}

#[tokio::test]
async fn the_file_counts_until_confirmation_then_only_the_database_counts() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    fs::create_dir(home.join("run")).unwrap();
    let trial = home.join("run/test-storage-trial");
    fs::write(&trial, []).unwrap();
    start(home).await.unwrap();
    let mut before = file(home);
    assert_eq!(before["formatVersion"], 1);
    assert!(before["leadership"]["1"]["d"].is_string());
    assert!(home.join("run/setup.db").is_file());
    before["fromPrevious"] = json!({"kept":true});
    fs::write(home.join(link::PATH), before.to_string()).unwrap();
    start(home).await.unwrap();
    assert_eq!(file(home), before);
    fs::remove_file(trial).unwrap();
    start(home).await.unwrap();
    let projection = file(home);
    assert_eq!(projection["formatVersion"], 2);
    for name in ["leadership", "shared", "sharedOutcomes", "setupReplica"] {
        assert!(projection.get(name).is_none(), "{name}");
    }
    let mut from_old = before.clone();
    from_old["setup"]["primary"] = json!("somebody else");
    from_old["shared"]["membershipAndAccess"] = json!({});
    fs::write(home.join(link::PATH), from_old.to_string()).unwrap();
    start(home).await.unwrap();
    assert_eq!(file(home), projection);
    assert_eq!(
        link::read::<Value>(&home.join(link::PATH))
            .unwrap()
            .unwrap(),
        before
    );
}

#[tokio::test]
async fn a_missing_damaged_or_older_database_cannot_reset_membership() {
    for what in ["missing", "damaged", "older", "missing row"] {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        // Drop the prepared owner synchronously. A running actor would
        // still be able to checkpoint its WAL while a replacement is installed.
        drop(
            SetupRuntime::prepare(home, "Studio".into(), false, None)
                .await
                .unwrap(),
        );
        let db = home.join("run/setup.db");
        let old = fs::read(&db).unwrap();
        let path = home.join(link::PATH);
        let mut value: Value = link::read(&path).unwrap().unwrap();
        value["sharedOutcomes"]["unknown"] = json!({"kind":"later"});
        {
            let _lock = link::lock(&path).unwrap();
            link::write(&path, &value).unwrap();
        }
        match what {
            "missing" => fs::remove_file(&db).unwrap(),
            "damaged" => fs::write(&db, b"damaged").unwrap(),
            "older" => fs::write(&db, old).unwrap(),
            _ => {
                rusqlite::Connection::open(&db)
                    .unwrap()
                    .execute("DELETE FROM outcome", [])
                    .unwrap();
            }
        }
        let kept = fs::read(&db).ok();
        let small = fs::read(&path).unwrap();
        assert!(start(home).await.is_err(), "{what}");
        assert_eq!(fs::read(&db).ok(), kept);
        assert_eq!(fs::read(&path).unwrap(), small);
    }
}

#[cfg(all(unix, debug_assertions))]
#[tokio::test]
async fn stopped_anywhere_as_its_database_is_made_kuvo_starts_again_with_its_setup() {
    use kuvo_store::test_cuts::Cuts;
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    // An update on trial: the file is complete, and is what the database is made from.
    fs::create_dir(home.join("run")).unwrap();
    let trial = home.join("run/test-storage-trial");
    fs::write(&trial, []).unwrap();
    start(home).await.unwrap();
    let before = file(home);
    fs::remove_file(trial).unwrap();
    // (A copy: this one's owner may still be letting go of its database.)
    let copy = Cuts::of(home).ended().pop().unwrap();
    let home = copy.path();
    kuvo_store::sqlite::remove_derived(&home.join("run/setup.db")).unwrap();

    let cuts = Cuts::of(home);
    drop(SetupRuntime::prepare(home, "Studio".into(), false, None).await.unwrap());
    let cuts = cuts.ended();
    let mut left = 0;
    for (at, cut) in cuts.iter().enumerate() {
        let (home, db) = (cut.path(), cut.path().join("run/setup.db"));
        let journal = home.join("run/setup.db-journal");
        left += usize::from(journal.exists());
        // (It names this process, which goes on. The one that was stopped is gone.)
        let _ = fs::remove_dir_all(home.join("run/.link.lock"));
        drop(SetupRuntime::prepare(home, "Studio".into(), false, None).await.unwrap_or_else(|error| panic!("stop {at} of {}: {error}", cuts.len())));
        assert!(db.is_file() && !journal.exists(), "stop {at}");
        let kept: Value = link::read(&home.join(link::PATH)).unwrap().unwrap();
        assert_eq!(kept, before, "stop {at}");
    }
    assert!(left > 0, "none of the {} stops left a journal", cuts.len());
}
