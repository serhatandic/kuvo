//! A conversation's pasted pictures through the outputs routes, while they wait to be recorded.
//! Hold writes or block a destination on disk to exercise interruptions deterministically.
use std::collections::BTreeSet;

use http::{HeaderMap, Method, StatusCode};
use kuvo_server::{Caller, DispatchRequest, Dispatcher, LineTiming, LocalOrigin, Registry, Transport};
use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::artifacts::{ArtifactHandle, policy::DiskSpace};

const ROUTE: &str = "kuvo/setup/outputs?session=ses_pasted";

async fn open(home: &Path) -> (ArtifactStore, Dispatcher) {
    let disk: DiskProbe = Arc::new(|| DiskSpace { free: 1 << 40, total: 1 << 40 });
    // Keep interrupted writes and their retries in the same monthly journal.
    let clock: Clock = Arc::new(|| Timestamp::from_second(1_780_000_000).unwrap());
    let store = ArtifactStore::open(home.join("artifacts"), StoreOptions { disk: Some(disk), clock: Some(clock), ..Default::default() }).unwrap();
    store.tidied().await;
    let mut routes = Registry::new();
    crate::artifacts::register(&mut routes, ArtifactHandle::Ready(store.clone()), None);
    (store, routes.build(LineTiming::default()))
}

fn paste(home: &Path, n: usize) -> String {
    let file = home.join(format!("attachments/ses_pasted/paste-{n}/picture.png"));
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, format!("picture {n}")).unwrap();
    file.to_string_lossy().into_owned()
}

/// A request's answer. (The limit only ends a request that waits for the held writes.)
async fn ask(routes: &Dispatcher, method: Method, path: &str, body: Option<Value>) -> (StatusCode, Vec<u8>) {
    let request = DispatchRequest {
        method: method.clone(),
        path: path.to_owned(),
        headers: HeaderMap::new(),
        body: body.map(|body| serde_json::to_vec(&body).unwrap()).unwrap_or_default().into(),
        caller: Caller::Local(Transport::Http { origin: LocalOrigin::Direct, internal: false }),
    };
    let reply = tokio::time::timeout(std::time::Duration::from_secs(20), routes.dispatch(request, CancellationToken::new())).await
        .unwrap_or_else(|_| panic!("{method} {path} waited for the pictures to be recorded"));
    let status = reply.status;
    (status, reply.checked_body(method.as_str(), path).await.to_vec())
}

/// Every row of the conversation's outputs, page after page.
async fn outputs(routes: &Dispatcher, total: usize) -> Vec<Value> {
    let (mut rows, mut cursor) = (Vec::new(), String::new());
    loop {
        let (status, body) = ask(routes, Method::GET, &format!("{ROUTE}{cursor}"), None).await;
        assert_eq!(status, StatusCode::OK);
        let page: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!((&page["total"], &page["imageTotal"]), (&json!(total), &json!(total)));
        rows.extend(page["artifacts"].as_array().unwrap().iter().cloned());
        let Some(next) = page["next"].as_str() else { return rows };
        cursor = format!("&before={next}");
    }
}

fn ids(rows: &[Value]) -> Vec<String> {
    rows.iter().map(|row| row["artifactId"].as_str().unwrap().to_owned()).collect()
}

async fn bytes_of(routes: &Dispatcher, id: &str) -> (StatusCode, Vec<u8>) {
    ask(routes, Method::GET, &format!("kuvo/artifacts/{id}/versions/1?preview=1"), None).await
}

fn journal_lines(home: &Path) -> usize {
    fs::read_dir(home.join("artifacts/log")).unwrap()
        .map(|file| fs::read_to_string(file.unwrap().path()).unwrap().lines().count()).sum()
}

#[tokio::test]
async fn the_first_list_has_every_pasted_picture_before_any_is_recorded() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let (store, routes) = open(home).await;
    let made = home.join("agent.png");
    fs::write(&made, "agent").unwrap();
    let by_agent = Made { where_: MadeWhere { session: Some("ses_pasted".into()), ..Default::default() }, ..Made::outside("write") };
    store.change(&made.to_string_lossy(), by_agent).await.unwrap();
    let pasted: Vec<String> = (0..305).map(|n| paste(home, n)).collect();
    let lines = journal_lines(home);
    let mut told = store.subscribe();

    // Two views open at once, and nothing can be written.
    let writes = store.write_lock.clone().lock_owned().await;
    let (first, second) = tokio::join!(outputs(&routes, 306), outputs(&routes, 306));
    let expected: BTreeSet<String> = pasted.iter().map(|path| ArtifactStore::id_of(path))
        .chain([ArtifactStore::id_of(&made.to_string_lossy())]).collect();
    assert_eq!(first.len(), 306);
    assert_eq!(ids(&first).into_iter().collect::<BTreeSet<_>>(), expected);
    assert_eq!(first, second);
    assert!(pasted.iter().all(|path| store.at(path).is_none()), "a picture was recorded first");
    for (n, path) in pasted.iter().enumerate() {
        assert_eq!(bytes_of(&routes, &ArtifactStore::id_of(path)).await, (StatusCode::OK, format!("picture {n}").into_bytes()));
    }
    assert_eq!(journal_lines(home), lines);

    // Then each is recorded once, in its place in the list, and what follows hears of it once.
    drop(writes);
    store.pictures_recorded().await;
    assert_eq!(journal_lines(home), lines + 305);
    for (n, path) in pasted.iter().enumerate() {
        let versions = store.at(path).unwrap().versions;
        assert_eq!(versions.len(), 1);
        assert_eq!(versions[0].hash, Some(format!("sha256:{}", hex::encode(Sha256::digest(format!("picture {n}"))))));
    }
    assert!(told.try_recv().is_ok());
    assert!(told.try_recv().is_err(), "told of each picture");
    assert_eq!(ids(&outputs(&routes, 306).await), ids(&first));
    assert_eq!(journal_lines(home), lines + 305);
}

#[tokio::test]
async fn a_waiting_picture_keeps_its_pin_and_one_removed_meanwhile_isnt_recorded() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let (store, routes) = open(home).await;
    let [pinned, removed, other] = [0, 1, 2].map(|n| paste(home, n));
    let writes = store.write_lock.clone().lock_owned().await;
    assert_eq!(outputs(&routes, 3).await.len(), 3);

    fs::remove_file(&removed).unwrap();
    // A link put in its place while the writer is blocked must not be previewed or recorded.
    #[cfg(unix)]
    std::os::unix::fs::symlink(&other, &removed).unwrap();
    assert_eq!(bytes_of(&routes, &ArtifactStore::id_of(&removed)).await.0, StatusCode::GONE);
    assert_eq!(outputs(&routes, 2).await.len(), 2);
    let id = ArtifactStore::id_of(&pinned);
    let pin = format!("kuvo/artifacts/{id}/pin");
    let ((status, _), ()) = tokio::join!(
        ask(&routes, Method::POST, &pin, Some(json!({ "pinned": true }))),
        async { drop(writes) },
    );
    assert_eq!(status, StatusCode::OK);
    store.pictures_recorded().await;

    let kept = store.get(&id).unwrap();
    assert!(kept.pinned.is_some());
    assert_eq!(kept.versions.len(), 1);
    assert!(store.at(&other).is_some());
    assert!(store.at(&removed).is_none());
    assert_eq!(bytes_of(&routes, &ArtifactStore::id_of(&removed)).await.0, StatusCode::GONE);
    // The pin's own copy outlives the file, as for any pinned output.
    fs::remove_file(&pinned).unwrap();
    assert_eq!(bytes_of(&routes, &id).await, (StatusCode::OK, b"picture 0".to_vec()));
    assert_eq!(outputs(&routes, 2).await.len(), 2);
}

#[tokio::test]
async fn pictures_waiting_when_kuvo_stops_are_listed_and_recorded_after_it_starts() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let (store, routes) = open(home).await;
    let mut pasted = vec![paste(home, 0)];
    outputs(&routes, 1).await;
    store.pictures_recorded().await;
    let recorded = store.at(&pasted[0]).unwrap();

    pasted.extend((1..5).map(|n| paste(home, n)));
    let writes = store.write_lock.clone().lock_owned().await;
    let before = outputs(&routes, 5).await;
    tokio::join!(store.stop_recording_pictures(), async { drop(writes) });
    assert!(pasted[1..].iter().all(|path| store.at(path).is_none()));
    drop((store, routes));

    let (store, routes) = open(home).await;
    assert_eq!(ids(&outputs(&routes, 5).await), ids(&before));
    store.pictures_recorded().await;
    assert_eq!(store.at(&pasted[0]).unwrap(), recorded);
    assert!(pasted.iter().all(|path| store.at(path).is_some_and(|picture| picture.versions.len() == 1)));
}

#[tokio::test]
async fn search_recovers_an_interrupted_picture_before_its_conversation_reopens() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let (store, routes) = open(home).await;
    let path = paste(home, 1);
    let writes = store.write_lock.clone().lock_owned().await;
    outputs(&routes, 1).await;
    tokio::join!(store.stop_recording_pictures(), async { drop(writes) });
    drop((store, routes));

    let (store, routes) = open(home).await;
    let (status, body) = ask(&routes, Method::GET, "kuvo/setup/outputs?q=picture.png", None).await;
    assert_eq!(status, StatusCode::OK);
    let page: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(ids(page["artifacts"].as_array().unwrap()), [ArtifactStore::id_of(&path)]);
    store.pictures_recorded().await;
    assert_eq!(store.at(&path).unwrap().versions.len(), 1);
}

#[tokio::test]
async fn pinning_a_waiting_picture_reports_a_failed_copy_and_can_be_retried() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let (store, routes) = open(home).await;
    let path = paste(home, 1);
    let id = ArtifactStore::id_of(&path);
    let pin = format!("kuvo/artifacts/{id}/pin");
    let writes = store.write_lock.clone().lock_owned().await;
    outputs(&routes, 1).await;
    // Block creation of the copy's directory, leaving the journal writable.
    let blocked = home.join("artifacts/copies").join(&hex::encode(Sha256::digest(b"picture 1"))[..2]);
    fs::write(&blocked, b"blocked").unwrap();
    let ((status, _), ()) = tokio::join!(
        ask(&routes, Method::POST, &pin, Some(json!({ "pinned": true }))),
        async { drop(writes) },
    );
    store.pictures_recorded().await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(store.get(&id).unwrap().pinned.is_none());
    fs::remove_file(blocked).unwrap();
    assert_eq!(ask(&routes, Method::POST, &pin, Some(json!({ "pinned": true }))).await.0, StatusCode::OK);
    fs::remove_file(path).unwrap();
    drop((store, routes));
    let (store, routes) = open(home).await;
    assert_eq!(store.get(&id).unwrap().versions.len(), 1);
    assert_eq!(bytes_of(&routes, &id).await, (StatusCode::OK, b"picture 1".to_vec()));
}

#[tokio::test]
async fn a_failed_picture_append_is_retried_after_reopening_a_torn_journal() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let (store, routes) = open(home).await;
    let first = paste(home, 1);
    outputs(&routes, 1).await;
    store.pictures_recorded().await;
    let log = home.join("artifacts/log");
    let file = fs::read_dir(&log).unwrap().next().unwrap().unwrap().path();
    let prior = fs::read(&file).unwrap();
    // Make the journal unwritable, even when tests run as root.
    fs::rename(&log, home.join("saved")).unwrap();
    fs::write(&log, b"blocked").unwrap();
    let second = paste(home, 2);
    let before = outputs(&routes, 2).await;
    store.pictures_recorded().await;
    assert!(store.at(&second).is_none());
    assert_eq!(bytes_of(&routes, &ArtifactStore::id_of(&second)).await, (StatusCode::OK, b"picture 2".to_vec()));
    drop((store, routes));

    fs::remove_file(&log).unwrap();
    fs::rename(home.join("saved"), &log).unwrap();
    // A crash can leave an incomplete last line after the last durable record.
    fs::OpenOptions::new().append(true).open(&file).unwrap().write_all(b"{\"a\":").unwrap();
    let (store, routes) = open(home).await;
    assert_eq!(ids(&outputs(&routes, 2).await), ids(&before));
    store.pictures_recorded().await;
    assert!(fs::read(file).unwrap().starts_with(&prior));
    assert_eq!(journal_lines(home), 2);
    drop((store, routes));
    let (store, _) = open(home).await;
    for path in [first, second] { assert_eq!(store.at(&path).unwrap().versions.len(), 1); }
}

#[tokio::test]
async fn moving_the_picture_while_recording_leaves_one_readable_output_at_its_destination() {
    let home = tempfile::tempdir().unwrap();
    let (from, to) = (home.path().join("from"), home.path().join("to"));
    let (source, here) = open(&from).await;
    let (destination, there) = open(&to).await;
    let path = paste(&from, 1);
    let writes = source.write_lock.clone().lock_owned().await;
    outputs(&here, 1).await;

    let target = to.join("attachments/ses_pasted/move-mov_1/picture.png");
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    fs::rename(&path, &target).unwrap();
    drop(writes);
    source.pictures_recorded().await;
    assert!(source.at(&path).is_none());
    assert!(outputs(&here, 0).await.is_empty());
    let id = ArtifactStore::id_of(&target.to_string_lossy());
    assert_eq!(ids(&outputs(&there, 1).await), [id.clone()]);
    destination.pictures_recorded().await;
    assert_eq!(destination.get(&id).unwrap().versions.len(), 1);
    assert_eq!(bytes_of(&there, &id).await, (StatusCode::OK, b"picture 1".to_vec()));
}
