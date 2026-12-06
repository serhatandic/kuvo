//! A computer's one backup row, as its box says it (PROTOCOL.md, "Backups"), and the bell's one
//! notice once backups have missed two days in a row. Through the real routes and service, in a
//! scratch home; no backup runs.
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use kuvo_server::{Caller, DispatchRequest, Dispatcher, LocalOrigin, Transport};
use kuvo_setup::{
    SetupRuntime,
    backup::routes::{MissedNotice, Resident, Tell, missed_days},
};
use kuvo_store::home::Home;
use serde_json::{Value, json};

const DAY: i64 = 86_400_000;
const HOUR: i64 = 3_600_000;

fn now() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

fn configure(home: &Path, config: Value) {
    let path = home.join("backup/configuration.json");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, serde_json::to_vec(&config).unwrap()).unwrap();
}

/// Backups on, to a folder named "Backup Disk", with what's given. (Not a configuration the
/// daily backup can run from: it holds no key, so nothing is backed up while the test runs.)
fn on_disk(disk: &Path, more: Value) -> Value {
    let mut config = json!({
        "version": 1, "enabled": true, "dest": { "kind": "disk", "path": disk }, "disk": 0,
    });
    for (key, value) in more.as_object().unwrap() {
        config[key] = value.clone();
    }
    config
}

async fn start(home: &Path, scratch: &Path, tell: Option<Tell>) -> (Resident, Dispatcher, SetupRuntime) {
    let setup = kuvo_setup::SetupRuntime::prepare(home, "Studio".into(), false, Some("ws://127.0.0.1:1".into()))
        .await
        .unwrap()
        .start(None)
        .unwrap();
    let mut routes = kuvo_server::Registry::new();
    let resident = kuvo_setup::backup::routes::register(
        &mut routes,
        Home::new(home.to_owned()).unwrap(),
        scratch.into(),
        setup.handle(),
        None,
        None,
        None,
        tell,
    );
    (resident, routes.build(Default::default()), setup)
}

/// Asks the box as the app on this computer does; its answer held to the route's contract.
async fn ask(routes: &Dispatcher, method: http::Method, path: &str, body: Value) -> (u16, Value) {
    ask_as(routes, Caller::Local(Transport::Http { origin: LocalOrigin::App, internal: false }), method, path, body).await
}

/// Asks as one of your other devices does, over the relay.
fn paired() -> Caller {
    Caller::Paired {
        transport: Transport::Relay,
        pairing: kuvo_server::Pairing::verified([7; 32], "dev_phone".into(), "Phone".into(), false, || true),
    }
}

async fn ask_as(routes: &Dispatcher, caller: Caller, method: http::Method, path: &str, body: Value) -> (u16, Value) {
    let name = method.to_string();
    let reply = routes
        .dispatch(
            DispatchRequest {
                method,
                path: path.into(),
                headers: Default::default(),
                body: serde_json::to_vec(&body).unwrap().into(),
                caller,
            },
            Default::default(),
        )
        .await;
    let status = reply.status.as_u16();
    let body = reply.checked_body(&name, path).await;
    (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
}

async fn row(routes: &Dispatcher) -> Value {
    let (status, answer) = ask(routes, http::Method::GET, "kuvo/box/backups/status", Value::Null).await;
    assert_eq!(status, 200, "{answer}");
    answer["row"].clone()
}

fn folder(root: &Path, name: &str) -> PathBuf {
    let path = root.join(name);
    fs::create_dir_all(&path).unwrap();
    path.canonicalize().unwrap()
}

#[tokio::test]
async fn a_computers_backup_row_is_off_healthy_or_failed_in_the_boxs_words() {
    let scratch = tempfile::tempdir().unwrap();
    let home = folder(scratch.path(), "home");
    let disk = folder(scratch.path(), "Backup Disk");
    let (_resident, routes, _setup) = start(&home, scratch.path(), None).await;

    // Never set up: one muted line, nothing to start.
    assert_eq!(row(&routes).await, json!({ "tone": "off", "words": [{ "text": "Backups are off." }] }));
    let (status, started) = ask(&routes, http::Method::POST, "kuvo/box/backups/now", json!({ "start": true })).await;
    assert_eq!((status, started), (200, json!({ "started": false })), "nothing starts while they're off");
    // Healthy, made today: when, encrypted, and where; nothing to start (today's is kept).
    let at = now();
    configure(&home, on_disk(&disk, json!({ "last": { "at": at }, "lastDaily": { "at": at } })));
    assert_eq!(
        row(&routes).await,
        json!({ "tone": "calm", "words": [
            { "text": "Backup · " },
            { "text": "", "at": at, "as": "day" },
            { "text": " (encrypted, on Backup Disk)" },
        ] })
    );

    // Healthy, last made two days ago: Back Up Now, as one can start.
    let before = at - 2 * DAY;
    configure(&home, on_disk(&disk, json!({ "last": { "at": before }, "lastDaily": { "at": before } })));
    let due = row(&routes).await;
    assert_eq!((&due["tone"], &due["words"][1]["at"]), (&json!("calm"), &json!(before)));
    assert_eq!(due["action"], json!({ "id": "now", "label": "Back Up Now" }));

    // On, with none made yet: it says the first is coming.
    configure(&home, on_disk(&disk, json!({})));
    assert_eq!(row(&routes).await["words"], json!([{ "text": "Backup · the first runs soon (encrypted, on Backup Disk)" }]));

    // Failed: amber, with a plain reason and Try Again.
    configure(
        &home,
        on_disk(&disk, json!({
            "last": { "at": at }, "lastDaily": { "at": at },
            "error": "No space left on device (os error 28)", "failure": "disk-full",
        })),
    );
    assert_eq!(
        row(&routes).await,
        json!({ "tone": "warning", "words": [{ "text": "Backup failed · disk full" }], "action": { "id": "now", "label": "Try Again" } })
    );

    // Turned off again: off, whatever it said before.
    configure(&home, json!({ "version": 1, "enabled": false, "dest": { "kind": "disk", "path": disk }, "disk": 0 }));
    assert_eq!(row(&routes).await["tone"], "off");
}

#[test]
fn one_night_off_is_no_missed_day_and_two_whole_days_are_two() {
    let monday_late = 20_000 * DAY + 23 * HOUR;
    assert_eq!(missed_days(monday_late, monday_late + 9 * HOUR), 0, "the next morning");
    assert_eq!(missed_days(monday_late, monday_late + DAY + 9 * HOUR), 1, "a day missed");
    assert_eq!(missed_days(monday_late, monday_late + 2 * DAY + 9 * HOUR), 2, "two days missed");
    assert_eq!(missed_days(monday_late, monday_late - DAY), 0, "never less than none");
}

#[tokio::test]
async fn the_bell_hears_once_after_two_missed_days_and_again_after_a_new_streak() {
    let scratch = tempfile::tempdir().unwrap();
    let home = folder(scratch.path(), "home");
    let disk = folder(scratch.path(), "Backup Disk");
    let told: Arc<Mutex<Vec<MissedNotice>>> = Arc::default();
    let heard = told.clone();
    let tell: Tell = Arc::new(move |notice| heard.lock().unwrap().push(notice));
    // (The last backup a day before now: by the real clock, nothing is missed yet, so the
    // scheduler's own looks tell nothing while the test moves its clock ahead.)
    let last = now() - DAY;
    configure(
        &home,
        on_disk(&disk, json!({
            "last": { "at": last }, "lastDaily": { "at": last },
            "error": "No space left on device (os error 28)", "failure": "disk-full",
        })),
    );
    let (resident, _routes, _setup) = start(&home, scratch.path(), Some(tell)).await;
    let notices = || told.lock().unwrap().clone();
    let day = |n: i64| (last.div_euclid(DAY) + n) * DAY + 9 * HOUR;

    resident.tell_missed(day(1)).unwrap();
    resident.tell_missed(day(2)).unwrap();
    assert!(notices().is_empty(), "one missed day isn't told");

    resident.tell_missed(day(3)).unwrap();
    assert_eq!(
        notices(),
        vec![MissedNotice { title: "Backups missed 2 days".into(), body: "The last try failed: disk full.".into() }]
    );
    resident.tell_missed(day(3) + HOUR).unwrap();
    resident.tell_missed(day(5)).unwrap();
    assert_eq!(notices().len(), 1, "told once a streak");

    // Started again (the box restarting), the streak it told stays told.
    drop(resident);
    let heard = told.clone();
    let tell: Tell = Arc::new(move |notice| heard.lock().unwrap().push(notice));
    let (resident, _routes, _setup) = start(&home, scratch.path(), Some(tell)).await;
    resident.tell_missed(day(6)).unwrap();
    assert_eq!(notices().len(), 1, "not told again after a restart");

    // A new backup starts the count again; two missed days after it, the bell hears again.
    let again = day(6);
    configure(&home, on_disk(&disk, json!({ "last": { "at": again }, "lastDaily": { "at": again } })));
    resident.tell_missed(day(8)).unwrap();
    assert_eq!(notices().len(), 1, "one missed day after it");
    resident.tell_missed(day(9)).unwrap();
    assert_eq!(
        notices().last(),
        Some(&MissedNotice { title: "Backups missed 2 days".into(), body: "No backup has run here since.".into() })
    );
    assert_eq!(notices().len(), 2);

    // Off: never told.
    configure(&home, json!({ "version": 1, "enabled": false, "dest": { "kind": "disk", "path": disk }, "disk": 0 }));
    resident.tell_missed(day(30)).unwrap();
    assert_eq!(notices().len(), 2);

    // Turned on again (or onto somewhere new) long after the last backup: days count from then.
    configure(&home, on_disk(&disk, json!({ "last": { "at": day(9) }, "lastDaily": { "at": day(9) }, "enabledAt": day(40) })));
    resident.tell_missed(day(41)).unwrap();
    assert_eq!(notices().len(), 2, "not the weeks it was off");
    resident.tell_missed(day(43)).unwrap();
    assert_eq!(notices().len(), 3);
}

/// Back Up Now carries no paths or keys, so your other devices may ask it too; everything else
/// about backups stays with the app on the computer itself. Asked, it starts at once, says it's
/// under way, and its row says how it ended.
#[tokio::test]
async fn back_up_now_starts_from_any_of_your_devices_and_the_row_says_how_it_ended() {
    use kuvo_setup::backup::{RecoveryKey, Source};
    let scratch = tempfile::tempdir().unwrap();
    let home = folder(scratch.path(), "home");
    let disk = folder(scratch.path(), "Backup Disk");
    let (_resident, routes, _setup) = start(&home, scratch.path(), None).await;

    // A paired device reads the row and may start one, but nothing else.
    let (status, _) = ask_as(&routes, paired(), http::Method::GET, "kuvo/box/backups/status", Value::Null).await;
    assert_eq!(status, 200);
    let (status, started) = ask_as(&routes, paired(), http::Method::POST, "kuvo/box/backups/now", json!({ "start": true })).await;
    assert_eq!((status, started), (200, json!({ "started": false })), "off: nothing to start, but asked");
    for path in ["kuvo/box/backups/destination", "kuvo/box/backups/points", "kuvo/box/backups/restore", "kuvo/box/backups/erase", "kuvo/box/backups/vault"] {
        let (status, _) = ask_as(&routes, paired(), http::Method::POST, path, json!({ "confirm": true })).await;
        assert_eq!(status, 403, "{path} stays with this computer's app");
    }

    // On, to a disk this scratch folder isn't: Back Up Now starts, says it's under way, and its
    // row ends amber, with a reason in plain words.
    let source = Source::generate().unwrap();
    configure(
        &home,
        on_disk(&disk, json!({ "source": source, "key": RecoveryKey::generate().unwrap().expose(), "projects": [], "disk": 1 })),
    );
    let (status, started) = ask_as(&routes, paired(), http::Method::POST, "kuvo/box/backups/now", json!({ "start": true })).await;
    assert_eq!((status, started), (200, json!({ "started": true })));
    let mut ended = Value::Null;
    for _ in 0..200 {
        ended = row(&routes).await;
        if ended["running"] != true {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(ended["tone"], "warning", "{ended}");
    assert_eq!(ended["words"], json!([{ "text": "Backup failed · backup disk not connected" }]));
    // (Never backed up, from before `enabledAt`: missed days count from this first failed try.)
    let kept: Value = serde_json::from_slice(&fs::read(home.join("backup/configuration.json")).unwrap()).unwrap();
    assert!(kept["enabledAt"].is_i64(), "{kept}");

    // One backed up before keeps counting from its last backup.
    let before = now() - 3 * DAY;
    configure(
        &home,
        on_disk(&disk, json!({ "source": source, "key": RecoveryKey::generate().unwrap().expose(), "projects": [], "disk": 1,
            "last": { "id": "2026-01-01T000000.000Z-daily-0011223344556677", "at": before, "version": 1 } })),
    );
    let (_, started) = ask(&routes, http::Method::POST, "kuvo/box/backups/now", json!({ "start": true })).await;
    assert_eq!(started, json!({ "started": true }));
    for _ in 0..200 {
        if row(&routes).await["tone"] == "warning" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let kept: Value = serde_json::from_slice(&fs::read(home.join("backup/configuration.json")).unwrap()).unwrap();
    assert_eq!(kept["error"].is_string(), true, "{kept}");
    assert!(kept.get("enabledAt").is_none(), "{kept}");
    assert_eq!(ended["action"]["label"], "Try Again");
}
