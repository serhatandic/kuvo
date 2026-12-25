//! COMPAT(2027-02-28): the list of artifacts a beta kept, in the first Kuvo with a database of
//! them. Real: the store and its files. Goes with `artifacts/beta_log.rs`.

use std::{collections::BTreeMap, fs, io::Write, path::Path, sync::Arc};

use kuvo_services::artifacts::{
    ArtifactStore, StoreError, StoreOptions,
    policy::DiskSpace,
    store::{Artifact, ArtifactHeader, Made, PinBy, Version},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

fn open(home: &Path) -> Result<ArtifactStore, StoreError> {
    ArtifactStore::open(home.join("artifacts"), StoreOptions {
        disk: Some(Arc::new(|| DiskSpace { free: 1 << 40, total: 1 << 40 })),
        ..Default::default()
    })
}

fn header(path: &str, updated: &str) -> Value {
    json!({"id": ArtifactStore::id_of(path), "path": path, "name": path.rsplit('/').next(), "kind": "document", "type": "text/plain",
        "where": {"bots": ["bot_ada"], "project": "/scratch", "sessions": ["ses_one"], "groups": []},
        "pinned": null, "gone": null, "updated": updated})
}

fn version(n: u64, text: &str) -> Value {
    json!({"n": n, "at": format!("2026-11-20T10:{n:02}:00.000Z"), "by": {"kind": "agent", "session": "ses_one"}, "via": ["write"],
        "status": if n == 1 { "added" } else { "modified" }, "edits": 1, "size": text.len(),
        "hash": format!("sha256:{:x}", Sha256::digest(text)), "kept": true})
}

/// Adds lines to a month of the log as a beta did, and keeps the copies they name.
fn log(home: &Path, month: &str, lines: &[Value]) {
    let root = home.join("artifacts");
    fs::create_dir_all(root.join("log")).unwrap();
    let mut file = fs::OpenOptions::new().create(true).append(true).open(root.join("log").join(month)).unwrap();
    for line in lines {
        let mut line = line.clone();
        line["formatVersion"] = json!(1);
        writeln!(file, "{line}").unwrap();
    }
}

fn copy(home: &Path, text: &str) {
    let hash = format!("{:x}", Sha256::digest(text));
    let folder = home.join("artifacts/copies").join(&hash[..2]);
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join(hash), text).unwrap();
}

/// What the log says, folded as the betas folded it.
fn folded(lines: &[Value]) -> Vec<Artifact> {
    let mut all = BTreeMap::<String, (ArtifactHeader, BTreeMap<u64, Version>)>::new();
    for line in lines {
        let header: ArtifactHeader = serde_json::from_value(line["a"].clone()).unwrap();
        let entry = all.entry(header.id.clone()).or_insert_with(|| (header.clone(), BTreeMap::new()));
        entry.0 = header;
        if let Some(version) = line.get("v") {
            let version: Version = serde_json::from_value(version.clone()).unwrap();
            entry.1.insert(version.n, version);
        }
    }
    all.into_values().map(|(header, versions)| Artifact::from_header(header, versions.into_values().collect())).collect()
}

fn files(folder: &Path) -> BTreeMap<String, Vec<u8>> {
    fs::read_dir(folder).unwrap().map(|entry| {
        let entry = entry.unwrap();
        (entry.file_name().into_string().unwrap(), fs::read(entry.path()).unwrap())
    }).collect()
}

/// Whether the update can still be gone back from.
fn on_trial(home: &Path, trial: bool) {
    fs::create_dir_all(home.join("run")).unwrap();
    if trial { fs::write(home.join("run/previous"), "versions/before/bin").unwrap(); }
    else { fs::remove_file(home.join("run/previous")).unwrap(); }
}

/// Two files over two months: a version replaced later, an entry of the file alone, and a
/// conversation only an earlier entry named.
fn history(home: &Path) -> Vec<Value> {
    let (one, two) = ("/scratch/one.txt", "/scratch/two.txt");
    let mut first = header(one, "2026-10-20T10:00:00.000Z");
    first["where"]["sessions"] = json!(["ses_earlier"]);
    let mut replaced = version(1, "alpha");
    replaced["edits"] = json!(2);
    let mut pinned = header(one, "2026-11-20T10:02:00.000Z");
    pinned["pinned"] = json!({"by": "you", "at": "2026-11-20T10:03:00.000Z", "note": "Keep"});
    let october = vec![json!({"a": first, "v": version(1, "alpha")}), json!({"a": header(two, "2026-10-21T10:00:00.000Z"), "v": version(1, "alpha")})];
    let november = vec![
        json!({"a": header(one, "2026-11-20T10:02:00.000Z"), "v": version(2, "beta")}),
        json!({"a": header(one, "2026-11-20T10:02:00.000Z"), "v": replaced}),
        json!({"a": pinned}),
    ];
    for text in ["alpha", "beta"] { copy(home, text); }
    log(home, "2026-10.jsonl", &october);
    log(home, "2026-11.jsonl", &november);
    [october, november].concat()
}

fn all(store: &ArtifactStore) -> Vec<Artifact> {
    let mut all: Vec<Artifact> = store.list(&Default::default(), 1000, None).0.into_iter().map(|row| store.get(&row.header.id).unwrap()).collect();
    all.sort_by(|a, b| a.id.cmp(&b.id));
    all
}

#[tokio::test]
async fn a_betas_list_comes_along_whole_and_its_files_stay_as_they_are() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let lines = history(home);
    on_trial(home, true);
    // (Cut off while it was written: it never counted.)
    fs::OpenOptions::new().append(true).open(home.join("artifacts/log/2026-11.jsonl")).unwrap().write_all(b"{\"a\":").unwrap();
    let before = files(&home.join("artifacts/log"));

    let store = open(home).unwrap();
    assert_eq!(all(&store), folded(&lines));
    let earlier = kuvo_services::artifacts::store::Scope { bot: Some("bot_ada".into()), ..Default::default() };
    assert_eq!(store.list(&earlier, 10, None).0.len(), 2);
    assert_eq!(store.session_outputs(Some(&["ses_earlier".into()])).len(), 1);
    assert_eq!(files(&home.join("artifacts/log")), before);

    // It's brought once: what's changed since isn't undone by the log.
    let one = ArtifactStore::id_of("/scratch/one.txt");
    store.pin(&one, None).await.unwrap();
    drop(store);
    let store = open(home).unwrap();
    assert!(store.get(&one).unwrap().pinned.is_none());
    assert_eq!(files(&home.join("artifacts/log")), before);
}

#[tokio::test]
async fn what_a_beta_added_after_an_update_went_back_comes_along_too() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let mut lines = history(home);
    on_trial(home, true);
    let store = open(home).unwrap();
    let new = home.join("new.txt");
    fs::write(&new, "made during the trial").unwrap();
    store.change(&new.to_string_lossy(), Made::outside("write")).await.unwrap();
    drop(store);

    let more = [
        json!({"a": header("/scratch/two.txt", "2026-11-21T10:00:00.000Z"), "v": version(2, "beta")}),
        json!({"a": header("/scratch/three.txt", "2026-11-22T10:00:00.000Z"), "v": version(1, "alpha")}),
    ];
    log(home, "2026-11.jsonl", &more);
    lines.extend(more);
    let store = open(home).unwrap();
    let made = store.at(&new.to_string_lossy()).expect("made during the trial");
    let rest: Vec<Artifact> = all(&store).into_iter().filter(|artifact| artifact.id != made.id).collect();
    assert_eq!(rest, folded(&lines));
}

#[tokio::test]
async fn a_list_that_cant_be_read_whole_brings_nothing_and_is_tried_again() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let lines = history(home);
    let file = home.join("artifacts/log/2026-11.jsonl");
    let whole = fs::read(&file).unwrap();
    for broken in ["{not json}\n", "{\"formatVersion\":2}\n"] {
        fs::write(&file, [&whole, broken.as_bytes()].concat()).unwrap();
        let refused = open(home).err().expect(broken);
        assert_eq!(matches!(refused, StoreError::UnsupportedFormat(_)), broken.contains("formatVersion"));
        let kept: i64 = rusqlite::Connection::open(home.join("artifacts/artifacts.db")).unwrap()
            .query_row("SELECT (SELECT count(*) FROM artifact) + (SELECT count(*) FROM version)", [], |row| row.get(0)).unwrap();
        assert_eq!(kept, 0);
    }
    fs::write(&file, whole).unwrap();
    let store = open(home).unwrap();
    assert_eq!(all(&store), folded(&lines));
    store.pin(&ArtifactStore::id_of("/scratch/two.txt"), Some((PinBy::You, None))).await.unwrap();
}

#[tokio::test]
async fn the_betas_files_go_at_the_first_start_after_the_update_was_confirmed() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let lines = history(home);
    let root = home.join("artifacts");
    for name in ["index-v1.sqlite", "index-v1.sqlite-wal", "tidied-v1.json"] { fs::write(root.join(name), "old").unwrap(); }
    let names = || files_named(&root);
    let old = ["index-v1.sqlite", "index-v1.sqlite-wal", "log", "tidied-v1.json"];

    // Kept through the trial, and by the start that brings the list.
    on_trial(home, true);
    for _ in 0..2 { drop(open(home).unwrap()); }
    assert!(old.iter().all(|name| names().contains(&(*name).to_owned())), "{:?}", names());

    on_trial(home, false);
    let store = open(home).unwrap();
    assert_eq!(all(&store), folded(&lines));
    drop(store);
    assert_eq!(names(), ["artifacts.db", "copies", "key"]);

    // Cut off on the way: the rest goes at the next start, and nothing is brought again.
    fs::create_dir_all(root.join("log.brought")).unwrap();
    fs::write(root.join("log.brought/2026-10.jsonl"), "half of it\n").unwrap();
    fs::write(root.join("index-v1.sqlite"), "old").unwrap();
    let store = open(home).unwrap();
    assert_eq!(all(&store), folded(&lines));
    drop(store);
    assert_eq!(names(), ["artifacts.db", "copies", "key"]);
}

#[tokio::test]
async fn an_empty_log_goes_too_and_one_brought_before_stays_brought_when_the_folder_moves() {
    let home = tempfile::tempdir().unwrap();
    let root = home.path().join("artifacts");
    fs::create_dir_all(root.join("log")).unwrap();
    fs::write(root.join("index-v1.sqlite"), "old").unwrap();
    drop(open(home.path()).unwrap());
    assert_eq!(files_named(&root), ["artifacts.db", "copies", "key"]);

    let home = tempfile::tempdir().unwrap();
    let (before, after) = (home.path().join("before"), home.path().join("after"));
    history(&before);
    on_trial(&before, true);
    let store = open(&before).unwrap();
    let one = ArtifactStore::id_of("/scratch/one.txt");
    store.pin(&one, None).await.unwrap();
    drop(store);
    fs::rename(&before, &after).unwrap();
    for file in fs::read_dir(after.join("artifacts/log")).unwrap() {
        fs::File::options().append(true).open(file.unwrap().path()).unwrap().set_modified(std::time::SystemTime::now()).unwrap();
    }
    assert!(open(&after).unwrap().get(&one).unwrap().pinned.is_none());
}

#[tokio::test]
async fn whats_made_after_an_update_went_back_comes_along_though_the_beta_had_nothing_before() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    fs::create_dir_all(home.join("artifacts/log")).unwrap();
    on_trial(home, true);
    let store = open(home).unwrap();
    let new = home.join("new.txt");
    fs::write(&new, "made during the trial").unwrap();
    store.change(&new.to_string_lossy(), Made::outside("write")).await.unwrap();
    drop(store);

    let lines = history(home);
    let store = open(home).unwrap();
    let made = store.at(&new.to_string_lossy()).expect("made during the trial");
    let rest: Vec<Artifact> = all(&store).into_iter().filter(|artifact| artifact.id != made.id).collect();
    assert_eq!(rest, folded(&lines));
}

/// Nobody asks for the artifacts, and Kuvo isn't started again.
#[tokio::test(start_paused = true)]
async fn a_betas_list_comes_along_by_itself_and_its_files_go_as_the_trial_ends() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let lines = history(home);
    let root = home.join("artifacts");
    fs::write(root.join("index-v1.sqlite"), "old").unwrap();
    on_trial(home, true);
    let store = ArtifactStore::deferred(&root, StoreOptions::default(), None);
    let settled = tokio::spawn(kuvo_services::artifacts::beta_log::settle(store.clone(), home.to_owned()));
    tokio::time::sleep(std::time::Duration::from_secs(60)).await;
    assert!(root.join("artifacts.db").exists() && root.join("log").exists() && root.join("index-v1.sqlite").exists());
    on_trial(home, false);
    settled.await.unwrap();
    assert_eq!(all(&store), folded(&lines));
    drop(store);
    assert_eq!(files_named(&root), ["artifacts.db", "copies", "key"]);
}

fn files_named(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
    names.sort();
    names
}
