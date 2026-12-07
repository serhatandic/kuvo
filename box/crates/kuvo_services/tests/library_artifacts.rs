//! Scenario tests for Artifacts and Library (rust-box.md row 5.5a), through real components.

use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use http::{HeaderMap, Method, StatusCode};
use jiff::Timestamp;
use kuvo_server::{Caller, DispatchRequest, Dispatcher, LineTiming, LocalOrigin, Registry, Transport};
use kuvo_services::{
    artifacts::{
        ArtifactHandle, ArtifactStore, StoreError, StoreOptions,
        diff::unified,
        folders::wire_record,
        policy::DiskSpace,
        recorder::{Event, Recorder, RecorderOptions, SessionDetails, SessionFuture, SessionSource},
        store::{Made, MadeWhere, PinBy},
        turnfiles::changed_since,
    },
    library::{
        Asked, Handover, How, LibraryHandle, LibraryOptions, LibraryService, PartState,
        PeerComputer, ThumbnailPlatform, keep_part, kept_part, library_for_peer, merged,
    },
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;
use url::Url;

#[derive(Default)]
struct MemorySessions {
    sessions: Mutex<HashMap<String, SessionDetails>>,
    agent_name: String,
}

impl MemorySessions {
    fn new(agent: &str) -> Arc<Self> {
        Arc::new(Self {
            sessions: Mutex::new(HashMap::new()),
            agent_name: agent.to_owned(),
        })
    }

    fn add(&self, id: &str, directory: &Path, extra: Option<Value>, parent: Option<&str>) {
        self.sessions.lock().unwrap().insert(
            id.to_owned(),
            SessionDetails {
                parent_id: parent.map(str::to_owned),
                directory: Some(directory.to_string_lossy().into_owned()),
                metadata: extra,
            },
        );
    }
}

impl SessionSource for MemorySessions {
    fn name(&self) -> &'static str {
        "engine"
    }

    fn session<'a>(&'a self, id: &'a str) -> SessionFuture<'a> {
        let found = self.sessions.lock().unwrap().get(id).cloned();
        Box::pin(async move { found })
    }

    fn agent(&self, _id: &str) -> Option<String> {
        Some(self.agent_name.clone())
    }
}

fn build_dispatcher(store: ArtifactStore, library: LibraryService) -> Dispatcher {
    let mut reg = Registry::new();
    kuvo_services::artifacts::register(&mut reg, ArtifactHandle::Ready(store), None);
    kuvo_services::library::register(&mut reg, LibraryHandle::Ready(library), None);
    reg.build(LineTiming::default())
}

async fn call_route(
    dispatcher: &Dispatcher,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> (StatusCode, Value, Vec<u8>) {
    let raw = match body {
        Some(v) => bytes::Bytes::from(serde_json::to_vec(&v).unwrap()),
        None => bytes::Bytes::new(),
    };
    let req = DispatchRequest {
        method: method.clone(),
        path: path.to_owned(),
        headers: HeaderMap::new(),
        body: raw,
        caller: Caller::Local(Transport::Http {
            origin: LocalOrigin::Direct,
            internal: false,
        }),
    };
    let reply = dispatcher.dispatch(req, CancellationToken::new()).await;
    let status = reply.status;
    let collected = reply.checked_body(method.as_str(), path).await.to_vec();
    let val = serde_json::from_slice(&collected).unwrap_or(Value::Null);
    (status, val, collected)
}

fn tool_events(
    session_id: &str,
    msg_id: &str,
    call_id: &str,
    name: &str,
    input: Value,
    content: Value,
    metadata: Value,
) -> Vec<Event> {
    vec![
        Event {
            event_type: "session.tool.input.started".into(),
            data: json!({ "sessionID": session_id, "assistantMessageID": msg_id, "id": call_id, "name": name }),
            directory: None,
        },
        Event {
            event_type: "session.tool.called".into(),
            data: json!({ "sessionID": session_id, "assistantMessageID": msg_id, "id": call_id, "input": input }),
            directory: None,
        },
        Event {
            event_type: "session.tool.success".into(),
            data: json!({ "sessionID": session_id, "assistantMessageID": msg_id, "id": call_id, "content": content, "metadata": metadata }),
            directory: None,
        },
    ]
}

fn turn_events(session_id: &str, msg_id: &str, inner: Vec<Event>) -> Vec<Event> {
    let mut out = vec![
        Event {
            event_type: "session.execution.started".into(),
            data: json!({ "sessionID": session_id }),
            directory: None,
        },
        Event {
            event_type: "session.inbox.delivered".into(),
            data: json!({ "sessionID": session_id, "inboxID": msg_id }),
            directory: None,
        },
    ];
    out.extend(inner);
    out.push(Event {
        event_type: "session.execution.succeeded".into(),
        data: json!({ "sessionID": session_id }),
        directory: None,
    });
    out
}

async fn hear_all(recorder: &Recorder, source: &dyn SessionSource, events: Vec<Event>) {
    for ev in events {
        recorder.heard(source, ev).await;
    }
}

fn make_file(path: &Path, bytes: &[u8]) -> PathBuf {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, bytes).unwrap();
    path.to_path_buf()
}

fn plenty_disk() -> kuvo_services::artifacts::policy::DiskProbe {
    Arc::new(|| DiskSpace {
        free: 500 * 1024 * 1024 * 1024,
        total: 1000 * 1024 * 1024 * 1024,
    })
}

fn setup_bot(bots: &Path, id: &str, memory: &str, sessions: &MemorySessions) -> PathBuf {
    let folder = bots.join(id);
    fs::create_dir_all(folder.join("workspace")).unwrap();
    fs::write(folder.join("session"), format!("ses_{id}")).unwrap();
    fs::write(folder.join("MEMORY.md"), memory).unwrap();
    fs::write(
        folder.join("bot.json"),
        json!({ "name": "Ada", "look": { "color": "mint", "shape": "gem", "face": "calm" } })
            .to_string(),
    )
    .unwrap();
    sessions.add(&format!("ses_{id}"), &folder.join("workspace"), None, None);
    folder
}

#[tokio::test]
async fn bot_memory_edits_word_diff_multi_edit_turns_and_outside_edits() {
    let tmp = tempfile::tempdir().unwrap();
    let bots = tmp.path().join("bots");
    let sessions = MemorySessions::new("engine");
    let folder = setup_bot(
        &bots,
        "bot_ada",
        "# Ada's memory\n\nThe user likes tea in the morning.\nShips on Fridays.\n",
        &sessions,
    );
    let store = ArtifactStore::open(
        tmp.path().join("artifacts"),
        StoreOptions {
            bots: Some(bots.clone()),
            disk: Some(plenty_disk()),
            ..Default::default()
        },
    )
    .unwrap();
    let library = LibraryService::open(
        tmp.path().join("library"),
        LibraryOptions {
            bots: bots.clone(),
            sessions: tmp.path().join("sessions"),
            artifacts: Some(store.clone()),
            computer: Arc::new(|| "Studio".into()),
            platform: ThumbnailPlatform::Other,
            clock: None,
        },
    )
    .unwrap();
    let recorder = Recorder::new(
        store.clone(),
        RecorderOptions {
            bots: Some(bots.clone()),
            ..Default::default()
        },
    );
    let dispatcher = build_dispatcher(store.clone(), library);

    let mem = folder.join("MEMORY.md");
    let before = fs::read_to_string(&mem).unwrap();
    let after = "# Ada's memory\n\nThe user likes coffee in the morning.\nShips on Fridays.\n";
    fs::write(&mem, after).unwrap();
    let patch = unified(&before, after, 3).patch;
    hear_all(
        &recorder,
        sessions.as_ref(),
        turn_events(
            "ses_bot_ada",
            "msg_you1",
            tool_events(
                "ses_bot_ada",
                "msg_a",
                "call_1",
                "edit",
                json!({ "filePath": mem.to_string_lossy() }),
                json!([{ "type": "text", "text": "done" }]),
                json!({ "files": [{ "file": mem.to_string_lossy(), "patch": patch, "status": "modified" }] }),
            ),
        ),
    )
    .await;

    let (status, list, _) = call_route(&dispatcher, Method::GET, "kuvo/artifacts?bot=bot_ada", None).await;
    assert_eq!(status, StatusCode::OK);
    let artifacts = list["artifacts"].as_array().unwrap();
    assert_eq!(artifacts.len(), 1);
    assert_eq!(artifacts[0]["name"], "MEMORY.md");
    assert_eq!(artifacts[0]["kind"], "memory");
    assert_eq!(artifacts[0]["versions"], 1);
    assert_eq!(artifacts[0]["latest"]["lines"], json!({ "added": 1, "removed": 1 }));

    let id = artifacts[0]["id"].as_str().unwrap();
    let (st, diff, _) = call_route(
        &dispatcher,
        Method::GET,
        &format!("kuvo/artifacts/{id}/versions/1/changes"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(diff["style"], "words");
    let changed = diff["lines"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["kind"] == "changed")
        .unwrap();
    assert_eq!(
        changed["runs"],
        json!([
            { "t": " ", "text": "The user likes " },
            { "t": "-", "text": "tea" },
            { "t": "+", "text": "coffee" },
            { "t": " ", "text": " in the morning." },
        ])
    );
    let (_, _, v0_bytes) = call_route(
        &dispatcher,
        Method::GET,
        &format!("kuvo/artifacts/{id}/versions/0"),
        None,
    )
    .await;
    assert!(String::from_utf8(v0_bytes).unwrap().contains("likes tea"));

    // Outside edit becomes a new version by outside
    let after2 = format!("{after}Mine.\n");
    fs::write(&mem, &after2).unwrap();
    let mut made = Made::outside("outside");
    made.where_.bot = Some("bot_ada".into());
    store.change(&mem.to_string_lossy(), made).await;
    let (_, detail, _) = call_route(&dispatcher, Method::GET, &format!("kuvo/artifacts/{id}"), None).await;
    let versions = detail["versions"].as_array().unwrap();
    assert_eq!(versions.last().unwrap()["by"]["kind"], "outside");
    assert_eq!(versions.last().unwrap()["n"], 2);
}

#[tokio::test]
async fn queued_reads_never_hide_newer_writes() {
    let tmp = tempfile::tempdir().unwrap();
    let store = ArtifactStore::open(
        tmp.path().join("artifacts"),
        StoreOptions {
            disk: Some(plenty_disk()),
            ..Default::default()
        },
    )
    .unwrap();
    let file = make_file(&tmp.path().join("queued.md"), b"v1");
    let file_str = file.to_string_lossy().into_owned();
    let first = store.change(&file_str, Made::outside("outside"));
    fs::write(&file, b"v2").unwrap();
    first.await;
    assert!(!store.as_seen(&file_str));
    store.change_all(std::slice::from_ref(&file_str), Made::outside("outside")).await;
    let expected = format!("sha256:{}", hex::encode(Sha256::digest(b"v2")));
    assert_eq!(
        store.at(&file_str).unwrap().versions.last().unwrap().hash.as_deref(),
        Some(expected.as_str())
    );
    assert!(store.as_seen(&file_str));
}

#[tokio::test]
async fn secrets_git_policy_budget_restore_and_format_refusal() {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("project");
    fs::create_dir_all(&project).unwrap();
    let bots = tmp.path().join("bots");
    fs::create_dir_all(&bots).unwrap();
    let sessions = MemorySessions::new("engine");
    sessions.add("ses_code", &project, None, None);

    let store = ArtifactStore::open(
        tmp.path().join("artifacts"),
        StoreOptions {
            bots: Some(bots.clone()),
            budget: Some(15),
            disk: Some(plenty_disk()),
            ..Default::default()
        },
    )
    .unwrap();
    let library = LibraryService::open(
        tmp.path().join("library"),
        LibraryOptions {
            bots: bots.clone(),
            sessions: tmp.path().join("sessions"),
            artifacts: Some(store.clone()),
            computer: Arc::new(|| "Studio".into()),
            platform: ThumbnailPlatform::Other,
            clock: None,
        },
    )
    .unwrap();
    let recorder = Recorder::new(
        store.clone(),
        RecorderOptions {
            bots: Some(bots.clone()),
            ..Default::default()
        },
    );
    let dispatcher = build_dispatcher(store.clone(), library);

    // Secrets are listed but never copied or diffed
    let secret = make_file(&project.join(".env"), b"TOKEN=one\n");
    hear_all(
        &recorder,
        sessions.as_ref(),
        turn_events(
            "ses_code",
            "m1",
            tool_events(
                "ses_code",
                "ma",
                "c1",
                "write",
                json!({ "filePath": secret.to_string_lossy() }),
                json!([]),
                json!({}),
            ),
        ),
    )
    .await;
    let secret_id = ArtifactStore::id_of(&secret.to_string_lossy());
    let (st, _, _) = call_route(
        &dispatcher,
        Method::GET,
        &format!("kuvo/artifacts/{secret_id}/versions/1"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::GONE);
    let (st, _, _) = call_route(
        &dispatcher,
        Method::GET,
        &format!("kuvo/artifacts/{secret_id}/versions/1/changes"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::GONE);

    // Budget prunes oldest non-pinned versions while keeping newest
    let draft = project.join("draft.txt");
    for (idx, text) in ["draft one\n", "draft two\n", "draft three\n"].iter().enumerate() {
        fs::write(&draft, text).unwrap();
        hear_all(
            &recorder,
            sessions.as_ref(),
            turn_events(
                "ses_code",
                &format!("md{idx}"),
                tool_events(
                    "ses_code",
                    "ma",
                    &format!("cd{idx}"),
                    "write",
                    json!({ "filePath": draft.to_string_lossy() }),
                    json!([]),
                    json!({}),
                ),
            ),
        )
        .await;
    }
    let draft_id = ArtifactStore::id_of(&draft.to_string_lossy());
    let (_, draft_doc, _) = call_route(
        &dispatcher,
        Method::GET,
        &format!("kuvo/artifacts/{draft_id}"),
        None,
    )
    .await;
    let kepts: Vec<(bool, Option<&str>)> = draft_doc["versions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| (v["kept"].as_bool().unwrap(), v["reason"].as_str()))
        .collect();
    assert_eq!(
        kepts,
        vec![(false, Some("cleared")), (true, None), (true, None)]
    );

    // Restore writes version back and preserves replaced content as a new version
    fs::write(&draft, "mine\n").unwrap();
    let (st, restored, _) = call_route(
        &dispatcher,
        Method::POST,
        &format!("kuvo/artifacts/{draft_id}/restore"),
        Some(json!({ "version": 2 })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(fs::read_to_string(&draft).unwrap(), "draft two\n");
    assert_eq!(restored["versions"].as_array().unwrap().last().unwrap()["restored"], 2);

    // Settings format preservation and future formatVersion refusal
    let budget_path = tmp.path().join("artifacts/settings.json");
    fs::write(&budget_path, r#"{"budget":123,"extra":"preserved"}"#).unwrap();
    let store2 = ArtifactStore::open(
        tmp.path().join("artifacts"),
        StoreOptions {
            bots: Some(bots.clone()),
            disk: Some(plenty_disk()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(store2.storage().unwrap().budget, 123);
    assert_eq!(store2.set_budget(456, true).unwrap(), None);
    let saved_settings: Value = serde_json::from_str(&fs::read_to_string(&budget_path).unwrap()).unwrap();
    assert_eq!(saved_settings, json!({ "budget": 456, "extra": "preserved", "formatVersion": 1 }));
    let future_budget = r#"{"formatVersion":2,"budget":42}"#;
    fs::write(&budget_path, future_budget).unwrap();
    let err = store2.set_budget(777, true).unwrap_err();
    assert!(matches!(err, StoreError::UnsupportedFormat(_)));
    assert_eq!(fs::read_to_string(&budget_path).unwrap(), future_budget);

    // Future artifact index log refuses before rewriting or compacting
    let future_dir = tmp.path().join("future-artifacts");
    fs::create_dir_all(future_dir.join("log")).unwrap();
    let log_file = future_dir.join("log/2026-08.jsonl");
    let raw_future = "{\"formatVersion\":2}\n";
    fs::write(&log_file, raw_future).unwrap();
    let err = ArtifactStore::open(&future_dir, StoreOptions::default()).err().unwrap();
    assert!(matches!(err, StoreError::UnsupportedFormat(_)));
    assert_eq!(fs::read_to_string(&log_file).unwrap(), raw_future);
    assert!(!future_dir.join("log/0000-00.jsonl").exists());
}

/// The Library must own its copy, even when no artifact history is available to rescue it.
#[tokio::test]
async fn library_image_survives_deleting_the_original() {
    let tmp = tempfile::tempdir().unwrap();
    let library = image_library(tmp.path());
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let png = STANDARD.decode("iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAIAAAD91JpzAAAAEElEQVR4nGPgEpEDIgYIBQAGTgDxOGMygQAAAABJRU5ErkJggg==").unwrap();
    let image = make_file(&tmp.path().join("worktree/shot.png"), &png);
    library.handed(image_handover(&image));
    let id = kuvo_services::library::LibraryStore::id_of(&image.to_string_lossy());
    fs::remove_file(&image).unwrap();
    drop(library);

    // Reopen as if the computer had restarted after the worktree was cleaned.
    let library = image_library(tmp.path());
    let dispatcher = image_dispatcher(library);
    let (status, item, _) = call_route(&dispatcher, Method::GET, &format!("kuvo/library/{id}"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(item["there"], true, "the Library image must survive removing its original");
    assert_eq!(item["thumbnail"], true);
    assert_eq!(item["missing"], false);
    assert_eq!(item["stored"], true);
    let (status, _, bytes) = call_route(&dispatcher, Method::GET, &format!("kuvo/library/{id}/thumbnail"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(bytes, png);
    let (status, _, bytes) = call_route(&dispatcher, Method::GET, &format!("kuvo/library/{id}/file"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(bytes, png);
    assert_eq!(fs::read(item["path"].as_str().unwrap()).unwrap(), bytes);
    assert_eq!(item["originalPath"], image.to_string_lossy().as_ref());
}

/// Existing Library logs name the original files. A background pass can be interrupted
/// after any completed entry, and reopening the store does not need those originals again.
#[tokio::test]
async fn library_backfill_resumes_and_does_no_work_twice() {
    for interrupted in [false, true] {
        check_library_backfill(interrupted).await;
    }
}

async fn check_library_backfill(interrupted: bool) {
    use kuvo_services::library::LibraryStore;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("library");
    fs::create_dir_all(&root).unwrap();
    let files = [
        make_file(&tmp.path().join("first.png"), b"first image"),
        make_file(&tmp.path().join("second.png"), b"second image"),
        tmp.path().join("missing.png"),
    ];
    let mut log = String::new();
    let ids: Vec<_> = files.iter().map(|path| {
        let id = LibraryStore::id_of(&path.to_string_lossy());
        log.push_str(&json!({
            "id": id,
            "path": path,
            "name": path.file_name().unwrap().to_string_lossy(),
            "kind": "image", "type": "image/png", "how": "shown",
            "at": "2026-11-01T10:00:00.000Z", "formatVersion": 1,
        }).to_string());
        log.push('\n');
        id
    }).collect();
    let log_path = root.join("log.jsonl");
    fs::write(&log_path, log).unwrap();

    // A single completed migration, then close the store before the next item.
    let library = image_library(tmp.path());
    if interrupted {
        assert_eq!(library.store().backfill_images_batch(1), 1);
        let migrated: Vec<_> = ids[..2].iter().filter_map(|id| {
            let item = library.store().get(id).unwrap();
            item.original_path.is_some().then_some(item)
        }).collect();
        assert_eq!(migrated.len(), 1);
        let migrated = &migrated[0];
        let original = migrated.original_path.as_ref().unwrap();
        let bytes = fs::read(original).unwrap();
        fs::remove_file(original).unwrap();
        assert_eq!(fs::read(&migrated.path).unwrap(), bytes);
        drop(library);
    } else {
        assert_eq!(library.store().backfill_images(), 2);
        drop(library);
    }
    let library = image_library(tmp.path());
    assert_eq!(library.store().backfill_images(), if interrupted { 1 } else { 0 });
    let before = fs::read(&log_path).unwrap();
    assert_eq!(library.store().backfill_images(), 0);
    assert_eq!(fs::read(&log_path).unwrap(), before, "a second backfill must not rewrite the index");
    assert_eq!(library.store().store_bytes(), 23);
    for original in &files[..2] {
        if original.exists() { fs::remove_file(original).unwrap(); }
    }
    let dispatcher = image_dispatcher(library);
    for (id, expected) in ids[..2].iter().zip([b"first image".as_slice(), b"second image".as_slice()]) {
        let (status, _, raw) = call_route(&dispatcher, Method::GET, &format!("kuvo/library/{id}/file"), None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(raw, expected);
    }
    let missing = &ids[2];
    let (status, item, _) = call_route(&dispatcher, Method::GET, &format!("kuvo/library/{missing}"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(item["there"], false);
    assert_eq!(item["thumbnail"], false);
    assert_eq!(item["missing"], true);
    assert_eq!(item["stored"], false);
    let (status, deleted, _) = call_route(&dispatcher, Method::GET, &format!("kuvo/library/{missing}/file"), None).await;
    assert_eq!(status, StatusCode::GONE);
    assert_eq!(deleted["message"], "This file was deleted");
    let (status, hidden, _) = call_route(&dispatcher, Method::POST, &format!("kuvo/library/{missing}/hide"), Some(json!({}))).await;
    assert_eq!(status, StatusCode::OK);
    assert!(hidden["hidden"].is_number());
}

/// Two images with identical contents share the stored copy, and removal only frees it when
/// the last Library item using it is removed.
#[tokio::test]
async fn library_deduplicates_images_and_frees_the_last_copy() {
    let tmp = tempfile::tempdir().unwrap();
    let library = image_library(tmp.path());
    let bytes = b"same picture";
    let first = make_file(&tmp.path().join("first.png"), bytes);
    let second = make_file(&tmp.path().join("second.png"), bytes);
    let first_item = library.store().hand(image_handover(&first)).unwrap();
    let second_item = library.store().hand(image_handover(&second)).unwrap();
    assert_ne!(first_item.id, second_item.id);
    assert_eq!(first_item.path, second_item.path);
    assert_eq!(library.store().store_bytes(), bytes.len() as u64);
    fs::remove_file(first).unwrap();
    fs::remove_file(second).unwrap();

    let dispatcher = image_dispatcher(library.clone());
    let (status, listed, _) = call_route(&dispatcher, Method::GET, "kuvo/library", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(listed["computers"][0]["storeBytes"], bytes.len());
    assert_eq!(listed["computers"][0]["storeLimitBytes"], kuvo_services::library::store::IMAGE_STORE_LIMIT);
    let hide_route = |id: &str| format!("kuvo/library/{id}/hide");
    let (status, _, _) = call_route(&dispatcher, Method::POST, &hide_route(&first_item.id), Some(json!({}))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(library.store().store_bytes(), bytes.len() as u64);
    let (status, _, raw) = call_route(&dispatcher, Method::GET, &format!("kuvo/library/{}/file", second_item.id), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(raw, bytes);

    // Undoing the first removal must still work when the other item pins the
    // blob, even though neither original remains.
    let (status, restored, _) = call_route(&dispatcher, Method::POST, &hide_route(&first_item.id), Some(json!({"hidden": false}))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(restored["stored"], true);
    let (status, _, raw) = call_route(&dispatcher, Method::GET, &format!("kuvo/library/{}/file", first_item.id), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(raw, bytes);
    assert_eq!(call_route(&dispatcher, Method::POST, &hide_route(&first_item.id), Some(json!({}))).await.0, StatusCode::OK);
    let (status, _, _) = call_route(&dispatcher, Method::POST, &hide_route(&second_item.id), Some(json!({}))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(library.store().store_bytes(), 0);
    assert!(!Path::new(&second_item.path).exists(), "the final removal must reclaim the file");
    drop(dispatcher);
    drop(library);

    let library = image_library(tmp.path());
    assert_eq!(library.store().backfill_images(), 0);
    assert_eq!(library.store().store_bytes(), 0);
    let dispatcher = image_dispatcher(library);
    let (_, listed, _) = call_route(&dispatcher, Method::GET, "kuvo/library", None).await;
    assert_eq!(listed["items"].as_array().unwrap().len(), 0);
    assert_eq!(listed["computers"][0]["storeBytes"], 0);
    let (_, hidden, _) = call_route(&dispatcher, Method::GET, "kuvo/library?hidden=1", None).await;
    assert_eq!(hidden["items"].as_array().unwrap().len(), 2);
}

fn image_library(home: &Path) -> LibraryService {
    LibraryService::open(home.join("library"), LibraryOptions {
        bots: home.join("bots"),
        sessions: home.join("sessions"),
        artifacts: None,
        computer: Arc::new(|| "Studio".into()),
        platform: ThumbnailPlatform::Other,
        clock: None,
    }).unwrap()
}

fn image_handover(path: &Path) -> Handover {
    Handover {
        path: path.to_string_lossy().into_owned(),
        how: How::Shown,
        bot: None,
        session: Some("ses_image".into()),
        group: None,
        message: None,
        part: None,
        at: None,
    }
}

fn image_dispatcher(library: LibraryService) -> Dispatcher {
    let mut reg = Registry::new();
    kuvo_services::library::register(&mut reg, LibraryHandle::Ready(library), None);
    reg.build(LineTiming::default())
}

#[tokio::test]
async fn library_handovers_filtering_hiding_backfill_and_peer_merging() {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("project");
    let bots = tmp.path().join("bots");
    let sessions_dir = tmp.path().join("sessions");
    fs::create_dir_all(&project).unwrap();
    let sessions = MemorySessions::new("engine");
    setup_bot(&bots, "bot_ada", "# Notes\n", &sessions);
    sessions.add("ses_code", &project, None, None);
    sessions.add("ses_child", &project, None, Some("ses_code"));

    let store = ArtifactStore::open(
        tmp.path().join("artifacts"),
        StoreOptions {
            bots: Some(bots.clone()),
            disk: Some(plenty_disk()),
            ..Default::default()
        },
    )
    .unwrap();
    let library = LibraryService::open(
        tmp.path().join("library"),
        LibraryOptions {
            bots: bots.clone(),
            sessions: sessions_dir.clone(),
            artifacts: Some(store.clone()),
            computer: Arc::new(|| "Studio".into()),
            platform: ThumbnailPlatform::Other,
            clock: None,
        },
    )
    .unwrap();
    let lib_hook = library.clone();
    let recorder = Recorder::new(
        store.clone(),
        RecorderOptions {
            bots: Some(bots.clone()),
            handed: Some(Arc::new(move |h| lib_hook.handed(h))),
            ..Default::default()
        },
    );
    let dispatcher = build_dispatcher(store.clone(), library.clone());

    let report = make_file(&project.join("Q4 Board Brief.pdf"), b"%PDF-1.4");
    let chart = make_file(&project.join("out/chart.png"), &[0x89, 0x50, 0x4e, 0x47, 1, 2]);
    let brief = make_file(&tmp.path().join("Desktop/brief.pdf"), b"%PDF brief");
    let page = make_file(
        &project.join("pricing.html"),
        b"<html><head><title>Pricing &amp; Seats</title></head></html>",
    );
    let skill_note = make_file(
        &project.join(".codex/skills/review/references/skills/notes.md"),
        b"# Ref",
    );

    recorder
        .heard(
            sessions.as_ref(),
            Event {
                event_type: "session.inbox.enqueued".into(),
                data: json!({
                    "sessionID": "ses_code",
                    "inboxID": "msg_you",
                    "item": {
                        "type": "user",
                        "payload": {
                            "text": "Here's the brief.",
                            "files": [{ "uri": Url::from_file_path(&brief).unwrap().to_string(), "name": "brief.pdf" }]
                        }
                    }
                }),
                directory: None,
            },
        )
        .await;

    let mut events = tool_events(
        "ses_code",
        "msg_a1",
        "c1",
        "kuvo-browser_show_file",
        json!({ "path": "Q4 Board Brief.pdf" }),
        json!([{ "type": "text", "text": "done" }]),
        json!({}),
    );
    events.extend(tool_events(
        "ses_code",
        "msg_a1",
        "c2",
        "generate_image",
        json!({ "prompt": "a chart" }),
        json!([{ "type": "file", "uri": Url::from_file_path(&chart).unwrap().to_string(), "mime": "image/png" }]),
        json!({}),
    ));
    events.extend(tool_events(
        "ses_code",
        "msg_a1",
        "c3",
        "show_file",
        json!({ "path": skill_note.to_string_lossy() }),
        json!([]),
        json!({}),
    ));
    events.extend(tool_events(
        "ses_child",
        "msg_sub",
        "c4",
        "show_file",
        json!({ "path": page.to_string_lossy() }),
        json!([]),
        json!({}),
    ));
    hear_all(&recorder, sessions.as_ref(), turn_events("ses_code", "msg_you", events)).await;

    let (st, listed, _) = call_route(&dispatcher, Method::GET, "kuvo/library", None).await;
    assert_eq!(st, StatusCode::OK);
    let mut summary: Vec<(String, String, String)> = listed["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| {
            (
                i["name"].as_str().unwrap().to_owned(),
                i["kind"].as_str().unwrap().to_owned(),
                i["how"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    summary.sort();
    assert_eq!(
        summary,
        vec![
            ("Pricing & Seats".into(), "page".into(), "shown".into()),
            ("Q4 Board Brief.pdf".into(), "document".into(), "shown".into()),
            ("brief.pdf".into(), "document".into(), "attached".into()),
            ("chart.png".into(), "image".into(), "generated".into()),
        ]
    );
    assert!(report.exists());

    // Gone original picture still opens from the Library copy
    let chart_id = listed["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["name"] == "chart.png")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    fs::remove_file(&chart).unwrap();
    let (st, chart_item, _) =
        call_route(&dispatcher, Method::GET, &format!("kuvo/library/{chart_id}"), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(chart_item["there"], true);
    assert_eq!(chart_item["thumbnail"], true);
    let (st, _, raw) = call_route(
        &dispatcher,
        Method::GET,
        &format!("kuvo/library/{chart_id}/file"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(raw, vec![0x89, 0x50, 0x4e, 0x47, 1, 2]);

    // Hide removes the item from the visible Library, retaining its history
    let (st, hidden_item, _) = call_route(
        &dispatcher,
        Method::POST,
        &format!("kuvo/library/{chart_id}/hide"),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(hidden_item["hidden"].is_f64());
    let (_, hidden_list, _) =
        call_route(&dispatcher, Method::GET, "kuvo/library?hidden=1", None).await;
    assert_eq!(hidden_list["items"].as_array().unwrap().len(), 1);

    // Peer act validation
    assert_eq!(library_for_peer(&library, "GET", "../../etc/passwd", None).await.0, 404);
    assert_eq!(
        library_for_peer(&library, "GET", &format!("lib_{}/hide", "0".repeat(24)), None)
            .await
            .0,
        405
    );
    assert_eq!(library_for_peer(&library, "POST", "list", None).await.0, 405);

    // Peer keep/merge
    let peers_dir = tmp.path().join("peers");
    let key = "L".repeat(43);
    let peer_part = json!({
        "items": [{ "id": "lib_b", "name": "b.png", "kind": "image", "type": "image/png", "how": "generated", "path": "/x/b.png", "at": 20, "there": true, "thumbnail": true }],
        "sources": { "bots": [], "you": true }
    });
    keep_part(&peers_dir, &key, "kind=image", peer_part.clone(), 1_700_000_000_000);
    let kept = kept_part(&peers_dir, &key, "kind=image").unwrap();
    assert_eq!(kept.seen, 1_700_000_000_000);
    let merged_val = merged(&[
        Asked {
            computer: PeerComputer {
                key: "k_here".into(),
                name: "MacBook Pro".into(),
                here: true,
            },
            state: PartState::Here,
            part: Some(json!({ "items": [], "sources": { "bots": [], "you": false } })),
            seen: None,
        },
        Asked {
            computer: PeerComputer {
                key: key.clone(),
                name: "Laptop".into(),
                here: false,
            },
            state: PartState::Away("Laptop away".into()),
            part: Some(kept.part),
            seen: Some(kept.seen),
        },
    ]);
    assert_eq!(merged_val["items"][0]["computer"]["name"], "Laptop");
    assert_eq!(merged_val["computers"][1]["seen"], 1_700_000_000_000i64);

    // Backfill runs once from saved sessions
    let old_dir = sessions_dir.join("ses_old");
    fs::create_dir_all(&old_dir).unwrap();
    let deck = make_file(&project.join("deck.pdf"), b"%PDF");
    fs::write(
        old_dir.join("session.json"),
        json!({ "id": "ses_old", "title": "Old", "location": { "directory": project.to_string_lossy() }, "time": { "created": 1, "updated": 2 } }).to_string(),
    )
    .unwrap();
    fs::write(
        old_dir.join("messages.json"),
        json!([{
            "id": "msg_a",
            "type": "assistant",
            "time": { "created": 2000, "completed": 3000 },
            "content": [{ "type": "tool", "id": "t1", "name": "kuvo-browser_show_file", "state": { "status": "completed", "input": { "path": "deck.pdf" } } }]
        }]).to_string(),
    )
    .unwrap();
    let lib2 = LibraryService::open(
        tmp.path().join("library2"),
        LibraryOptions {
            bots,
            sessions: sessions_dir,
            artifacts: Some(store),
            computer: Arc::new(|| "Studio".into()),
            platform: ThumbnailPlatform::Other,
            clock: None,
        },
    )
    .unwrap();
    lib2.backfill();
    assert!(lib2.store().get(&kuvo_services::library::LibraryStore::id_of(&deck.to_string_lossy())).is_some());
    assert!(tmp.path().join("library2/backfill.json").exists());
}

#[tokio::test]
async fn bot_folders_and_turn_end_capture_command_files_excluding_scratch() {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("project");
    let bots = tmp.path().join("bots");
    fs::create_dir_all(&project).unwrap();
    let sessions = MemorySessions::new("engine");
    let folder = setup_bot(&bots, "bot_ada", "m\n", &sessions);
    sessions.add("ses_code", &project, None, None);

    let store = ArtifactStore::open(
        tmp.path().join("artifacts"),
        StoreOptions {
            bots: Some(bots.clone()),
            disk: Some(plenty_disk()),
            ..Default::default()
        },
    )
    .unwrap();
    let (recorder, folders) = wire_record(
        store.clone(),
        Some(bots.clone()),
        Duration::from_secs(60),
        RecorderOptions::default(),
    );
    let folders = folders.unwrap();
    folders.start(None).await;

    // Bot turn-end captures workspace CSV but ignores node_modules
    recorder
        .heard(
            sessions.as_ref(),
            Event {
                event_type: "session.execution.started".into(),
                data: json!({ "sessionID": "ses_bot_ada" }),
                directory: None,
            },
        )
        .await;
    let csv = make_file(&folder.join("workspace/weekly.csv"), b"week,sales\n1,10\n");
    make_file(&folder.join("workspace/node_modules/x/index.js"), b"x");
    recorder
        .heard(
            sessions.as_ref(),
            Event {
                event_type: "session.execution.succeeded".into(),
                data: json!({ "sessionID": "ses_bot_ada" }),
                directory: None,
            },
        )
        .await;
    assert!(store.at(&csv.to_string_lossy()).is_some());

    // Project turn-end excludes tmp/ and Temp/
    let ok_pdf = make_file(&project.join("output/moon.pdf"), b"%PDF");
    make_file(&project.join("tmp/render.png"), b"png");
    make_file(&project.join("Temp/check.png"), b"png");
    let found = changed_since(
        &project,
        Timestamp::now().as_millisecond() - 60_000,
        |_| true,
        |_| true,
        |_| true,
    )
    .await;
    assert_eq!(found, vec![ok_pdf]);
    folders.stop();
}

#[tokio::test]
async fn group_chat_handoff_and_living_document_from_wakeups() {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("project");
    let bots = tmp.path().join("bots");
    fs::create_dir_all(&project).unwrap();
    let sessions = MemorySessions::new("engine");
    let ada_dir = setup_bot(&bots, "bot_ada", "a\n", &sessions);
    setup_bot(&bots, "bot_ben", "b\n", &sessions);
    sessions.add(
        "ses_seat_ada",
        &project,
        Some(json!({ "kuvo": { "seat": { "group": "grp_team", "bot": "bot_ada" } } })),
        None,
    );
    sessions.add(
        "ses_seat_ben",
        &project,
        Some(json!({ "kuvo": { "seat": { "group": "grp_team", "bot": "bot_ben" } } })),
        None,
    );

    let store = ArtifactStore::open(
        tmp.path().join("artifacts"),
        StoreOptions {
            bots: Some(bots.clone()),
            disk: Some(plenty_disk()),
            ..Default::default()
        },
    )
    .unwrap();
    let recorder = Recorder::new(
        store.clone(),
        RecorderOptions {
            bots: Some(bots.clone()),
            ..Default::default()
        },
    );

    let plan = make_file(&project.join("plan.md"), b"Plan\n");
    hear_all(
        &recorder,
        sessions.as_ref(),
        turn_events(
            "ses_seat_ada",
            "m1",
            tool_events(
                "ses_seat_ada",
                "ma",
                "c1",
                "write",
                json!({ "filePath": plan.to_string_lossy() }),
                json!([]),
                json!({}),
            ),
        ),
    )
    .await;
    fs::write(&plan, "Plan\nBen's part\n").unwrap();
    hear_all(
        &recorder,
        sessions.as_ref(),
        turn_events(
            "ses_seat_ben",
            "m2",
            tool_events(
                "ses_seat_ben",
                "mb",
                "c2",
                "write",
                json!({ "filePath": plan.to_string_lossy() }),
                json!([]),
                json!({}),
            ),
        ),
    )
    .await;
    let plan_art = store.at(&plan.to_string_lossy()).unwrap();
    assert_eq!(plan_art.versions[1].handoff.as_ref().unwrap().from, "bot_ada");
    assert!(plan_art.where_.sessions.is_empty());

    // Two wake-ups mark a document as living
    let daily = ada_dir.join("workspace/daily.md");
    for n in [1, 2] {
        fs::write(&daily, format!("Day {n}\n")).unwrap();
        let mut evs = vec![Event {
            event_type: "session.inbox.enqueued".into(),
            data: json!({
                "sessionID": "ses_bot_ada",
                "inboxID": format!("msg_wake{n}"),
                "item": { "type": "user", "payload": { "text": "[Wake-up] Daily summary" } }
            }),
            directory: None,
        }];
        evs.extend(turn_events(
            "ses_bot_ada",
            &format!("msg_wake{n}"),
            tool_events(
                "ses_bot_ada",
                "ma",
                &format!("cw{n}"),
                "write",
                json!({ "filePath": daily.to_string_lossy() }),
                json!([]),
                json!({}),
            ),
        ));
        hear_all(&recorder, sessions.as_ref(), evs).await;
    }
    assert_eq!(store.at(&daily.to_string_lossy()).unwrap().living, Some(true));

    // Pinned code file in git keeps a copy once pinned
    let _ = store.pin(&plan_art.id, Some((PinBy::You, Some("Final".into())))).await;
    assert_eq!(
        store.get(&plan_art.id).unwrap().pinned.as_ref().unwrap().note.as_deref(),
        Some("Final")
    );
    let _ = Handover {
        path: daily.to_string_lossy().into_owned(),
        how: How::Shown,
        bot: Some("bot_ada".into()),
        session: None,
        group: None,
        message: None,
        part: None,
        at: None,
    };
}

/// A file recorded under two paths (reached through a link to its project, or recorded before
/// the record named each file one way) is one row in a conversation's Outputs: its pinned
/// record, else its latest, and the peers' copy still names every conversation it was made in.
#[cfg(unix)]
#[tokio::test]
async fn outputs_list_a_file_reached_two_ways_once() {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("project");
    fs::create_dir_all(&project).unwrap();
    let linked = tmp.path().join("linked-project");
    std::os::unix::fs::symlink(&project, &linked).unwrap();
    let store = ArtifactStore::open(
        tmp.path().join("artifacts"),
        StoreOptions { disk: Some(plenty_disk()), ..Default::default() },
    )
    .unwrap();
    let made = |session: &str, at: &str| Made {
        by: kuvo_services::artifacts::store::Who {
            kind: kuvo_services::artifacts::store::WhoKind::Agent,
            session: Some(session.into()),
            ..Default::default()
        },
        turn: Some(kuvo_services::artifacts::store::Turn { session: session.into(), message: Some(at.into()) }),
        via: "write".into(),
        where_: kuvo_services::artifacts::store::MadeWhere {
            session: Some(session.into()),
            project: Some(project.to_string_lossy().into_owned()),
            ..Default::default()
        },
        at: Some(at.parse::<Timestamp>().unwrap()),
        ..Default::default()
    };
    for name in ["a.png", "b.png"] {
        make_file(&project.join(name), name.as_bytes());
    }
    // b.png first through the link, then by its own path, later; a.png only by its own.
    let by_link = linked.join("b.png").to_string_lossy().into_owned();
    let own = project.join("b.png").to_string_lossy().into_owned();
    store.change(&by_link, made("ses_code", "2026-11-20T09:00:00Z")).await;
    store.change(&own, made("ses_code", "2026-11-20T10:00:00Z")).await;
    store.change(&project.join("a.png").to_string_lossy(), made("ses_code", "2026-11-20T10:01:00Z")).await;
    assert_ne!(store.at(&by_link).unwrap().id, store.at(&own).unwrap().id, "two records of one file");

    let mut reg = Registry::new();
    kuvo_services::artifacts::register(&mut reg, ArtifactHandle::Ready(store.clone()), None);
    let dispatcher = reg.build(LineTiming::default());
    let (status, value, _) = call_route(&dispatcher, Method::GET, "kuvo/setup/outputs?session=ses_code", None).await;
    assert_eq!(status, StatusCode::OK, "{value}");
    let paths: Vec<&str> = value["artifacts"].as_array().unwrap().iter().map(|row| row["path"].as_str().unwrap()).collect();
    assert_eq!(paths, vec![project.join("a.png").to_string_lossy(), project.join("b.png").to_string_lossy()]);
    assert_eq!(value["total"], 2);
    assert_eq!(value["imageTotal"], 2);
    // Each row says the shelf it goes on, so a client files it as told (#5196).
    assert!(value["artifacts"].as_array().unwrap().iter().all(|row| row["shelf"] == "images"), "{value}");
    let picture_route = "kuvo/setup/outputs?session=ses_code&kind=picture&limit=1";
    let (_, first, _) = call_route(&dispatcher, Method::GET, picture_route, None).await;
    assert_eq!(first["total"], 2);
    let (_, second, _) = call_route(&dispatcher, Method::GET,
        &format!("{picture_route}&before={}", first["next"].as_str().unwrap()), None).await;
    assert_eq!(second["total"], 2);
    assert_eq!(second["artifacts"][0]["path"], own);
    assert!(second["next"].is_null(), "the older alias must not reappear on another page");

    // The copy for the other computers: one row for b.png, naming both conversations it was in.
    store.change(&by_link, made("ses_other", "2026-11-20T11:00:00Z")).await;
    let copy = kuvo_services::artifacts::local_output_copy(&store, None);
    let rows: Vec<_> = copy.iter().filter(|row| row.name == "b.png").collect();
    assert_eq!(rows.len(), 1, "one row for b.png");
    let mut sessions = rows[0].sessions.clone();
    sessions.sort();
    assert_eq!(sessions, vec!["ses_code".to_owned(), "ses_other".to_owned()]);
}

/// A coding agent's conversation (Claude Code's, Codex's, OpenCode's) tells each finished tool
/// call once, with its name and input: the images it made, looked at or showed, and the files it
/// wrote, are its outputs.
#[tokio::test]
async fn a_coding_agents_finished_calls_are_its_outputs() {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("project");
    let store = ArtifactStore::open(tmp.path().join("artifacts"), StoreOptions { disk: Some(plenty_disk()), ..Default::default() }).unwrap();
    let recorder = Recorder::new(store.clone(), RecorderOptions::default());
    let sessions = MemorySessions::new("claude");
    sessions.add("ses_agent", &project, None, None);
    let made = make_file(&project.join("shots/hero.png"), b"\x89PNG made");
    let looked = make_file(&project.join("shots/before.png"), b"\x89PNG seen");
    let shown = make_file(&project.join("report.pdf"), b"%PDF");
    make_file(&project.join("notes.md"), b"# Notes");
    let done = |id: &str, name: &str, input: Value, content: Value| Event {
        event_type: "session.tool.success".into(),
        data: json!({ "sessionID": "ses_agent", "id": id, "name": name, "input": input, "content": content, "metadata": {} }),
        directory: None,
    };
    let file_uri = |path: &Path| Url::from_file_path(path).unwrap().to_string();
    let attached = make_file(&project.join("user.png"), b"picture from user");
    recorder.heard(sessions.as_ref(), Event {
        event_type: "session.inbox.enqueued".into(),
        data: json!({"sessionID":"ses_agent", "inboxID":"msg_1", "item":{"type":"user","payload":{"files":[{"uri":file_uri(&attached)}]}}}),
        directory: None,
    }).await;
    let attached_id = ArtifactStore::id_of(&attached.to_string_lossy());
    fs::remove_file(&attached).unwrap();
    assert_eq!(store.bytes(&attached_id, 1).flatten().unwrap(), b"picture from user",
        "an attachment outside Kuvo's retained folder has its own output copy");
    hear_all(&recorder, sessions.as_ref(), turn_events("ses_agent", "msg_1", vec![
        done("c1", "generate_image", json!({ "prompt": "a hero image" }), json!([{ "type": "file", "uri": file_uri(&made), "mime": "image/png" }])),
        done("c2", "Read", json!({ "file_path": looked.to_string_lossy() }), json!([{ "type": "file", "uri": "data:image/png;base64,AAAA", "mime": "image/png" }])),
        done("c3", "mcp__kuvo-browser__show_file", json!({ "path": shown.to_string_lossy() }), json!([{ "type": "text", "text": "Shown." }])),
        done("c4", "Write", json!({ "file_path": "notes.md" }), json!([{ "type": "text", "text": "Wrote it." }])),
    ])).await;

    let mut reg = Registry::new();
    kuvo_services::artifacts::register(&mut reg, ArtifactHandle::Ready(store), None);
    let dispatcher = reg.build(LineTiming::default());
    let (status, value, _) = call_route(&dispatcher, Method::GET, "kuvo/setup/outputs?session=ses_agent", None).await;
    assert_eq!(status, StatusCode::OK, "{value}");
    let mut names: Vec<&str> = value["artifacts"].as_array().unwrap().iter().map(|row| row["name"].as_str().unwrap()).collect();
    names.sort();
    assert_eq!(names, ["before.png", "hero.png", "notes.md", "report.pdf", "user.png"]);
    assert_eq!(value["total"], 5);
    assert_eq!(value["imageTotal"], 3);
}

// A file an old Codex reply made (an older bridge kept its directive as words) is shown in the
// Library as one a reply makes now: read as the reply reads now, wherever its saved words are read,
// not only once the reply was saved again.
#[tokio::test]
async fn a_file_an_older_codex_reply_made_counts_as_shown() {
    let temp = tempfile::tempdir().unwrap();
    let sessions = temp.path().join("agents/sessions");
    let folder = sessions.join("ses_cited");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("session.json"), br#"{"id":"ses_cited","location":{"directory":"/w"}}"#).unwrap();
    let store = kuvo_agents::session_store::SessionStore::new(sessions.clone());
    let reply = serde_json::json!({"id": "msg_kept", "type": "assistant", "time": {"created": 1_000, "completed": 2_000},
        "model": {"providerID": "codex-cli", "id": "gpt"},
        "content": [{"type": "text", "text": "Made :codex-file-citation{path=\"output/moon.pdf\" purpose=\"output\"} for you."}]});
    assert!(store.write_messages("ses_cited", vec![reply]).await.unwrap());

    let (shown, _) = kuvo_services::artifacts::prepare::citation_update(&sessions, &HashMap::new());
    let shown: Vec<_> = shown.into_iter().map(|cited| (cited.path, cited.at_ms)).collect();
    assert_eq!(shown, [("/w/output/moon.pdf".to_owned(), 2_000)]);
}

#[test]
fn older_conversations_keep_their_citations_when_read_one_message_at_a_time() {
    let temp = tempfile::tempdir().unwrap();
    let sessions = temp.path().join("agents/sessions");
    let now = 2_000;
    let reply = serde_json::json!({"id": "msg_kept", "type": "assistant", "time": {"completed": now},
        "model": {"providerID": "codex-cli", "id": "gpt"},
        "content": [{"type": "text", "text": "Made :codex-file-citation{path=\"output/moon.pdf\" purpose=\"output\"} for you."},
            {"type":"tool", "id":"part_1", "name":"shell", "state":{"output":"x".repeat(100_000)}}]});
    let array = serde_json::to_string(&vec![reply.clone()]).unwrap();
    let mut lossy = array.as_bytes().to_vec();
    // Bad UTF-8 in an otherwise readable tool output must not hide the citation.
    let at = lossy.windows(20).position(|w| w == b"xxxxxxxxxxxxxxxxxxxx").unwrap();
    lossy[at] = 0xff;
    let unicode = array.replace("output/moon.pdf", "output/🌙.pdf");
    let split_at = unicode.find('🌙').unwrap();
    let mut split = vec![b' '; 8191 - split_at];
    split.extend_from_slice(unicode.as_bytes());
    for (id, words) in [
        ("ses_array", array.as_bytes().to_vec()),
        ("ses_wrapper", serde_json::json!({"messages":[reply.clone()]}).to_string().into_bytes()),
        ("ses_duplicate", format!("{{\"messages\":null,\"messages\":{array}}}").into_bytes()),
        ("ses_lossy", lossy),
        ("ses_split", split),
        ("ses_incomplete", format!("{{\"messages\":{array}, \"unfinished\":").into_bytes()),
    ] {
        let folder = sessions.join(id);
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("session.json"), serde_json::json!({"id":id,"location":{"directory":format!("/{id}")}}).to_string()).unwrap();
        fs::write(folder.join("messages.json"), words).unwrap();
    }
    let (shown, _) = kuvo_services::artifacts::prepare::citation_update(&sessions, &HashMap::new());
    let mut shown: Vec<_> = shown.into_iter().map(|cited| (cited.path, cited.at_ms)).collect();
    shown.sort();
    assert_eq!(shown, [("/ses_array/output/moon.pdf".to_owned(), now), ("/ses_duplicate/output/moon.pdf".to_owned(), now), ("/ses_lossy/output/moon.pdf".to_owned(), now), ("/ses_split/output/🌙.pdf".to_owned(), now), ("/ses_wrapper/output/moon.pdf".to_owned(), now)]);
}

/// A busy output-producing agent must not rewrite the index's main pages for
/// every version. Small commits are durable in the WAL until a batched checkpoint.
#[tokio::test]
async fn output_versions_do_not_checkpoint_the_index_on_every_change() {
    let home = tempfile::tempdir().unwrap();
    let root = home.path().join("artifacts");
    let options = StoreOptions { disk: Some(plenty_disk()), ..Default::default() };
    let store = ArtifactStore::open(&root, options.clone()).unwrap();
    let path = home.path().join("output.txt");
    let path_text = path.to_string_lossy();
    fs::write(&path, "initial version").unwrap();
    let made = || Made { separate: true, via: "write".into(), ..Default::default() };
    let first = store.change(&path_text, made()).await.unwrap();
    store.tidied().await;
    let index = root.join("index-v1.sqlite");
    let before = fs::read(&index).unwrap();
    for n in 0..20 {
        fs::write(&path, format!("version {n}")).unwrap();
        assert!(store.change(&path_text, made()).await.is_some());
    }
    let expected = store.get(&first.id).unwrap();
    assert_eq!(expected.versions.len(), 21);
    assert!(fs::read(&index).unwrap() == before, "each output rewrote the main index pages");
    assert!(fs::metadata(root.join("index-v1.sqlite-wal")).unwrap().len() < 1_000_000);
    let reader = kuvo_store::sqlite::open_index(&index, Duration::from_secs(3)).unwrap();
    let committed: String = reader.query_row("SELECT body FROM artifact WHERE id=?", [&first.id], |row| row.get(0)).unwrap();
    assert_eq!(serde_json::from_str::<Value>(&committed).unwrap(), serde_json::to_value(&expected).unwrap());
    drop(reader);
    drop(store);
    let reopened = ArtifactStore::open(&root, options).unwrap();
    assert_eq!(reopened.get(&first.id).unwrap(), expected);
}

/// Repeated updates to a header don't accumulate forever in a long-running
/// store, and the compacted journal alone contains every retained version.
#[tokio::test]
async fn a_long_running_outputs_journal_compacts_without_losing_versions() {
    let home = tempfile::tempdir().unwrap();
    let root = home.path().join("artifacts");
    let options = StoreOptions { disk: Some(plenty_disk()), ..Default::default() };
    let store = ArtifactStore::open(&root, options.clone()).unwrap();
    let path = home.path().join("output.txt");
    let path_text = path.to_string_lossy();
    fs::write(&path, "first version").unwrap();
    let first = store.change(&path_text, Made { separate:true, via:"write".into(), ..Default::default() }).await.unwrap();
    fs::write(&path, "second version").unwrap();
    let second = store.change(&path_text, Made { separate:true, via:"write".into(), ..Default::default() }).await.unwrap();
    assert_eq!(second.versions.len(), 2);
    // These are header edits, not new output versions. A resident that never
    // restarts must compact the redundant entries too.
    let log_bytes = || fs::read_dir(root.join("log")).unwrap().map(|entry| entry.unwrap().metadata().unwrap().len()).sum::<u64>();
    let mut before_compaction = 0;
    for n in 0..16_400 {
        assert!(store.pin(&first.id, Some((PinBy::You, Some(format!("note {n}"))))).await.is_some());
        if n == 16_000 { before_compaction = log_bytes(); }
    }
    let expected = store.get(&first.id).unwrap();
    assert_eq!(expected.versions, second.versions);
    assert_eq!(expected.pinned.as_ref().unwrap().note.as_deref(), Some("note 16399"));
    let bytes = log_bytes();
    let lines: usize = fs::read_dir(root.join("log")).unwrap().map(|entry| fs::read_to_string(entry.unwrap().path()).unwrap().lines().count()).sum();
    eprintln!("16,003 journal entries ({before_compaction} bytes) before compaction; {lines} retained ({bytes} bytes) after 16,402 entries");
    assert!(bytes < before_compaction / 10);
    assert!(lines < 8192, "obsolete header updates were not compacted during operation");
    drop(store);
    fs::remove_file(root.join("index-v1.sqlite")).unwrap();
    let replayed = ArtifactStore::open(&root, options).unwrap();
    assert_eq!(replayed.get(&first.id).unwrap(), expected);
}

// What commands made: only useful files, never bulk (more than 50 at once), and in git only
// the commits the turn made. Real: the store, the recorder, the bots' folders, git. Stand-in:
// the coding agent's events.

async fn until(what: &str, check: impl Fn() -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while !check() {
        assert!(std::time::Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn hear_one(recorder: &Recorder, sessions: &MemorySessions, event_type: &str, data: Value) {
    recorder.heard(sessions, Event { event_type: event_type.into(), data, directory: None }).await;
}

async fn start_turn(recorder: &Recorder, sessions: &MemorySessions, session: &str, message: &str) {
    hear_one(recorder, sessions, "session.execution.started", json!({ "sessionID": session })).await;
    hear_one(recorder, sessions, "session.inbox.delivered", json!({ "sessionID": session, "inboxID": message })).await;
}

async fn end_turn(recorder: &Recorder, sessions: &MemorySessions, session: &str) {
    hear_one(recorder, sessions, "session.execution.succeeded", json!({ "sessionID": session })).await;
}

fn git(folder: &Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .arg("-C").arg(folder)
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.com", "-c", "commit.gpgsign=false"])
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null").env("GIT_CONFIG_NOSYSTEM", "1")
        .output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
}

fn recorded(store: &ArtifactStore, path: &Path) -> Option<Vec<String>> {
    store.at(&path.to_string_lossy()).map(|a| a.versions.last().unwrap().via.clone())
}

#[tokio::test]
async fn a_bot_command_copying_a_folder_records_none_of_it_while_a_few_files_are_recorded() {
    let tmp = tempfile::tempdir().unwrap();
    let bots = tmp.path().join("bots");
    let sessions = MemorySessions::new("engine");
    let ada = setup_bot(&bots, "bot_ada", "m\n", &sessions);
    let ben = setup_bot(&bots, "bot_ben", "m\n", &sessions);
    let store = ArtifactStore::open(
        tmp.path().join("artifacts"),
        StoreOptions { bots: Some(bots.clone()), disk: Some(plenty_disk()), ..Default::default() },
    ).unwrap();
    let (recorder, folders) = wire_record(store.clone(), Some(bots.clone()), Duration::from_secs(60), RecorderOptions::default());
    let folders = folders.unwrap();
    folders.start(None).await;

    // Ada's command copies a folder of 60 screenshots into her notes; she notes it in her
    // memory and writes a skill for it.
    start_turn(&recorder, &sessions, "ses_bot_ada", "msg_copy").await;
    let copied: Vec<PathBuf> = (0..60)
        .map(|n| make_file(&ada.join(format!("workspace/notes/shots-archive/1/shot-{n}.png")), format!("png {n}").as_bytes()))
        .collect();
    fs::write(ada.join("MEMORY.md"), "m\nshots are archived\n").unwrap();
    let detail = make_file(&ada.join("memory/shots.md"), b"Shots go in notes/shots-archive.\n");
    let skill = make_file(&ada.join("workspace/.opencode/skills/archive/SKILL.md"), b"# Archive\n");
    end_turn(&recorder, &sessions, "ses_bot_ada").await;
    assert_eq!(recorded(&store, &detail), Some(vec!["shell".to_owned()]));
    assert_eq!(copied.iter().filter(|p| recorded(&store, p).is_some()).count(), 0);
    assert_eq!(recorded(&store, &ada.join("MEMORY.md")), Some(vec!["shell".to_owned()]));
    assert_eq!(recorded(&store, &skill), Some(vec!["shell".to_owned()]));

    // Ben's command makes three files and a log.
    start_turn(&recorder, &sessions, "ses_bot_ben", "msg_report").await;
    let made = [
        make_file(&ben.join("workspace/report.md"), b"# Sales\n"),
        make_file(&ben.join("workspace/chart.png"), b"png"),
        make_file(&ben.join("workspace/data/weekly.csv"), b"week,sales\n"),
    ];
    let log = make_file(&ben.join("workspace/run.log"), b"ran\n");
    end_turn(&recorder, &sessions, "ses_bot_ben").await;
    for path in &made { assert_eq!(recorded(&store, path), Some(vec!["shell".to_owned()]), "{}", path.display()); }
    assert_eq!(recorded(&store, &log), None);
    folders.stop();
}

#[tokio::test]
async fn a_rescan_judges_each_bots_files_apart_and_always_finds_their_own() {
    let tmp = tempfile::tempdir().unwrap();
    let bots = tmp.path().join("bots");
    let sessions = MemorySessions::new("engine");
    let ada = setup_bot(&bots, "bot_ada", "m\n", &sessions);
    let ben = setup_bot(&bots, "bot_ben", "m\n", &sessions);
    let setup = make_file(&ada.join("memory/setup.md"), b"lokum runs the builds.\n");
    let store = ArtifactStore::open(
        tmp.path().join("artifacts"),
        StoreOptions { bots: Some(bots.clone()), disk: Some(plenty_disk()), ..Default::default() },
    ).unwrap();
    let (_recorder, folders) = wire_record(store.clone(), Some(bots.clone()), Duration::from_secs(60), RecorderOptions::default());
    let folders = folders.unwrap();
    folders.start(None).await;

    // While the watcher missed what happened: Ada copied 60 shots and edited her memory and a
    // skill; Ben made two files and a group note.
    let copied: Vec<PathBuf> = (0..60)
        .map(|n| make_file(&ada.join(format!("workspace/archive/shot-{n}.png")), format!("png {n}").as_bytes()))
        .collect();
    fs::write(ada.join("MEMORY.md"), "m\nlearned\n").unwrap();
    fs::write(&setup, "lokum and hetzner run the builds.\n").unwrap();
    let skill = make_file(&ada.join("workspace/.opencode/skills/shots/SKILL.md"), b"# Shots\n");
    let bens = [make_file(&ben.join("workspace/plan.md"), b"plan"), make_file(&ben.join("workspace/sheet.csv"), b"a,b\n")];
    let note = make_file(&ben.join("groups/team.md"), b"notes\n");
    folders.missed().await;
    folders.flush(None).await;

    assert_eq!(copied.iter().filter(|p| recorded(&store, p).is_some()).count(), 0);
    assert_eq!(store.at(&ada.join("MEMORY.md").to_string_lossy()).unwrap().versions.len(), 2);
    // Its memory's details keep their earlier versions too, so a bad edit can be taken back.
    assert_eq!(store.at(&setup.to_string_lossy()).map(|kept| kept.versions.len()), Some(2));
    for path in bens.iter().chain([&skill, &note]) {
        assert_eq!(recorded(&store, path), Some(vec!["outside".to_owned()]), "{}", path.display());
    }
    folders.stop();
}

#[tokio::test]
async fn a_burst_counts_only_files_no_tool_recorded_and_records_removed_outputs() {
    let tmp = tempfile::tempdir().unwrap();
    let bots = tmp.path().join("bots");
    let sessions = MemorySessions::new("engine");
    let ada = setup_bot(&bots, "bot_ada", "m\n", &sessions);
    let store = ArtifactStore::open(
        tmp.path().join("artifacts"),
        StoreOptions { bots: Some(bots.clone()), disk: Some(plenty_disk()), ..Default::default() },
    ).unwrap();
    let (_recorder, folders) = wire_record(store.clone(), Some(bots.clone()), Duration::from_secs(60), RecorderOptions::default());
    let folders = folders.unwrap();
    folders.start(None).await;
    let strings = |paths: &[PathBuf]| paths.iter().map(|p| p.to_string_lossy().into_owned()).collect::<Vec<_>>();
    let by_ada = |via: &str| Made { via: via.into(), where_: MadeWhere { bot: Some("bot_ada".into()), ..Default::default() }, ..Default::default() };
    let gone = |path: &PathBuf| store.at(&path.to_string_lossy()).is_some_and(|a| a.gone.is_some());

    // Three outputs recorded earlier.
    let earlier: Vec<PathBuf> = (0..3).map(|n| make_file(&ada.join(format!("workspace/out/old{n}.md")), format!("old {n}").as_bytes())).collect();
    store.change_all(&strings(&earlier), by_ada("outside")).await;
    // A command removes them and writes 55 pages; a tool recorded 10 of them as they were written.
    for path in &earlier { fs::remove_file(path).unwrap(); }
    let pages: Vec<PathBuf> = (0..55).map(|n| make_file(&ada.join(format!("workspace/pages/page{n}.md")), format!("page {n}").as_bytes())).collect();
    for page in &pages[..10] { store.change(&page.to_string_lossy(), by_ada("write")).await.unwrap(); }
    for path in earlier.iter().chain(&pages) { folders.changed(path.clone()); }
    folders.flush(Some("bot_ada")).await;
    assert!(earlier.iter().all(gone));
    assert!(pages[..10].iter().all(|p| recorded(&store, p) == Some(vec!["write".to_owned()])));
    assert!(pages[10..].iter().all(|p| recorded(&store, p) == Some(vec!["outside".to_owned()])));

    // A copy of 60 files in the same burst as a recorded page's removal: the copy isn't
    // recorded, the removal is.
    fs::remove_file(&pages[20]).unwrap();
    let copied: Vec<PathBuf> = (0..60).map(|n| make_file(&ada.join(format!("workspace/archive/shot{n}.png")), format!("png {n}").as_bytes())).collect();
    for path in copied.iter().chain([&pages[20]]) { folders.changed(path.clone()); }
    folders.flush(Some("bot_ada")).await;
    assert_eq!(copied.iter().filter(|p| recorded(&store, p).is_some()).count(), 0);
    assert!(gone(&pages[20]));
    folders.stop();
}

#[tokio::test]
async fn files_settling_together_in_a_bots_folder_are_recorded_only_when_theyre_few() {
    let tmp = tempfile::tempdir().unwrap();
    let bots = tmp.path().join("bots");
    let sessions = MemorySessions::new("engine");
    let ada = setup_bot(&bots, "bot_ada", "m\n", &sessions);
    let store = ArtifactStore::open(
        tmp.path().join("artifacts"),
        StoreOptions { bots: Some(bots.clone()), disk: Some(plenty_disk()), ..Default::default() },
    ).unwrap();
    let (_recorder, folders) = wire_record(store.clone(), Some(bots.clone()), Duration::from_millis(300), RecorderOptions::default());
    let folders = folders.unwrap();
    folders.start(None).await;
    let memory = ada.join("MEMORY.md");
    let memory_versions = || store.at(&memory.to_string_lossy()).map_or(0, |a| a.versions.len());
    assert_eq!(memory_versions(), 1);

    // 60 files land at once, with an edit to Ada's memory: the watcher tells of each.
    let copied: Vec<PathBuf> = (0..60)
        .map(|n| make_file(&ada.join(format!("workspace/archive/shot-{n}.png")), format!("png {n}").as_bytes()))
        .collect();
    fs::write(&memory, "m\nmore\n").unwrap();
    for path in copied.iter().chain([&memory]) { folders.changed(path.clone()); }
    until("the memory edit to be recorded", || memory_versions() == 2).await;
    assert_eq!(copied.iter().filter(|p| recorded(&store, p).is_some()).count(), 0);

    // Two files land together later: they're recorded.
    let few = [make_file(&ada.join("workspace/plan.md"), b"plan"), make_file(&ada.join("workspace/sheet.csv"), b"a,b\n")];
    for path in &few { folders.changed(path.clone()); }
    until("the two files to be recorded", || few.iter().all(|p| recorded(&store, p).is_some())).await;
    for path in &few { assert_eq!(recorded(&store, path), Some(vec!["outside".to_owned()])); }
    assert_eq!(copied.iter().filter(|p| recorded(&store, p).is_some()).count(), 0);
    folders.stop();
}

#[tokio::test]
async fn a_turn_that_merges_other_work_records_only_the_commits_it_made() {
    let tmp = tempfile::tempdir().unwrap();
    let (project, elsewhere) = (tmp.path().join("project"), tmp.path().join("elsewhere"));
    fs::create_dir_all(&project).unwrap();
    git(&project, &["init", "-q", "-b", "main"]);
    make_file(&project.join("README.md"), b"hello\n");
    git(&project, &["add", "."]);
    git(&project, &["commit", "-q", "-m", "start"]);
    git(&project, &["worktree", "add", "-q", "-b", "other", &elsewhere.to_string_lossy()]);
    let sessions = MemorySessions::new("engine");
    sessions.add("ses_code", &project, None, None);
    let store = ArtifactStore::open(tmp.path().join("artifacts"), StoreOptions { disk: Some(plenty_disk()), ..Default::default() }).unwrap();
    let (recorder, _) = wire_record(store.clone(), None, Duration::from_secs(60), RecorderOptions::default());

    start_turn(&recorder, &sessions, "ses_code", "msg_merge").await;
    // Someone else commits on another branch meanwhile; this turn merges it in.
    let theirs = ["lib/a.rs", "lib/b.rs", "docs/guide.md"];
    for name in theirs { make_file(&elsewhere.join(name), name.as_bytes()); }
    git(&elsewhere, &["add", "."]);
    git(&elsewhere, &["commit", "-q", "-m", "their work"]);
    git(&project, &["merge", "-q", "other"]);
    // Then it commits a report of its own, and leaves notes and a build log.
    let report = make_file(&project.join("report.md"), b"# Report\n");
    git(&project, &["add", "report.md"]);
    git(&project, &["commit", "-q", "-m", "report"]);
    let notes = make_file(&project.join("notes.txt"), b"notes\n");
    let log = make_file(&project.join("build.log"), b"built\n");
    end_turn(&recorder, &sessions, "ses_code").await;

    for name in theirs { assert_eq!(recorded(&store, &project.join(name)), None, "{name}"); }
    assert_eq!(recorded(&store, &report), Some(vec!["shell".to_owned()]));
    assert_eq!(recorded(&store, &notes), Some(vec!["shell".to_owned()]));
    assert_eq!(recorded(&store, &log), None);
}

/// A turn whose agent edits sixty files with its tools, then runs a command that writes a report:
/// the edits are its tools' (recorded as they're made), so they don't make the report one of a
/// bulk copy; the report is kept.
#[tokio::test]
async fn files_a_tool_recorded_dont_make_a_commands_report_bulk() {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("project");
    fs::create_dir_all(&project).unwrap();
    let sessions = MemorySessions::new("engine");
    sessions.add("ses_code", &project, None, None);
    let store = ArtifactStore::open(tmp.path().join("artifacts"), StoreOptions { disk: Some(plenty_disk()), ..Default::default() }).unwrap();
    let (recorder, _) = wire_record(store.clone(), None, Duration::from_secs(60), RecorderOptions::default());

    start_turn(&recorder, &sessions, "ses_code", "msg_refactor").await;
    let edited: Vec<PathBuf> = (0..60).map(|n| make_file(&project.join(format!("src/module_{n}.rs")), format!("fn f{n}() {{}}\n").as_bytes())).collect();
    let tool = Made { via: "edit".into(), where_: MadeWhere { session: Some("ses_code".into()), ..Default::default() }, ..Default::default() };
    for path in &edited { store.change(&path.to_string_lossy(), tool.clone()).await; }
    let report = make_file(&project.join("report.md"), b"# What changed\n");
    end_turn(&recorder, &sessions, "ses_code").await;

    assert!(edited.iter().all(|path| recorded(&store, path) == Some(vec!["edit".to_owned()])));
    assert_eq!(recorded(&store, &report), Some(vec!["shell".to_owned()]));
}

#[tokio::test]
async fn the_update_removes_what_commands_made_in_bulk_once() {
    use kuvo_services::artifacts::store::{MadeWhere, Turn, Who, WhoKind};
    let home = tempfile::tempdir().unwrap();
    let (root, bots, project) = (home.path().join("artifacts"), home.path().join("bots"), home.path().join("project"));
    let options = StoreOptions { bots: Some(bots.clone()), disk: Some(plenty_disk()), ..Default::default() };
    let in_turn = |message: &str, via: &str| Made {
        by: Who { kind: WhoKind::Agent, session: Some("ses_code".into()), ..Default::default() },
        turn: Some(Turn { session: "ses_code".into(), message: Some(message.into()) }),
        via: via.into(),
        where_: MadeWhere { project: Some(project.to_string_lossy().into_owned()), session: Some("ses_code".into()), ..Default::default() },
        ..Default::default()
    };
    let outside = |at: Timestamp| Made {
        via: "outside".into(),
        where_: MadeWhere { bot: Some("bot_ada".into()), ..Default::default() },
        at: Some(at),
        ..Default::default()
    };
    let strings = |paths: &[PathBuf]| paths.iter().map(|p| p.to_string_lossy().into_owned()).collect::<Vec<_>>();

    // The record as a box before the update kept it: everything commands made.
    let checkout: Vec<PathBuf> = (0..60).map(|n| make_file(&project.join(format!("src/file{n}.rs")), format!("fn f{n}() {{}}\n").as_bytes())).collect();
    let few = vec![make_file(&project.join("report.md"), b"# Report\n"), make_file(&project.join("chart.png"), b"png")];
    let log = make_file(&project.join("build.log"), b"built\n");
    let burst: Vec<PathBuf> = (0..60).map(|n| make_file(&bots.join(format!("bot_ada/workspace/archive/shot{n}.png")), format!("png {n}").as_bytes())).collect();
    let later = vec![make_file(&bots.join("bot_ada/workspace/plan.md"), b"plan")];
    let memory = make_file(&bots.join("bot_ada/MEMORY.md"), b"m\n");
    // A long turn wrote a page every ten minutes; another left a summary beside 55 logs.
    let pages: Vec<PathBuf> = (0..60).map(|n| make_file(&project.join(format!("pages/page{n}.md")), format!("page {n}").as_bytes())).collect();
    let summary = make_file(&project.join("summary.md"), b"# Summary\n");
    let logs: Vec<PathBuf> = (0..55).map(|n| make_file(&project.join(format!("logs/step{n}.log")), format!("step {n}").as_bytes())).collect();
    {
        let store = ArtifactStore::open(&root, options.clone()).unwrap();
        store.tidied().await;
        let start = Timestamp::now().checked_sub(jiff::SignedDuration::from_hours(12)).unwrap();
        for (n, page) in pages.iter().enumerate() {
            let at = start.checked_add(jiff::SignedDuration::from_mins(10 * n as i64)).unwrap();
            store.change_all(&strings(std::slice::from_ref(page)), Made { at: Some(at), ..in_turn("msg_pages", "shell") }).await;
        }
        store.change_all(&strings(&logs), in_turn("msg_logs", "shell")).await;
        store.change_all(&strings(std::slice::from_ref(&summary)), in_turn("msg_logs", "shell")).await;
        store.change_all(&strings(&checkout), in_turn("msg_merge", "shell")).await;
        store.change_all(&strings(std::slice::from_ref(&memory)), in_turn("msg_merge", "shell")).await;
        store.change_all(&strings(&few), in_turn("msg_report", "shell")).await;
        store.change_all(&strings(std::slice::from_ref(&log)), in_turn("msg_report", "shell")).await;
        let t0 = Timestamp::now();
        store.change_all(&strings(&burst), outside(t0)).await;
        store.change_all(&strings(&later), outside(t0.checked_add(jiff::SignedDuration::from_hours(1)).unwrap())).await;
        // You pinned one of the checkout's files, a bot showed you another, a tool edited a third.
        store.pin(&ArtifactStore::id_of(&checkout[0].to_string_lossy()), Some((PinBy::You, None))).await.unwrap();
        store.shown(&checkout[1].to_string_lossy(), in_turn("msg_merge", "shell")).await.unwrap();
        fs::write(&checkout[2], "fn edited() {}\n").unwrap();
        store.change(&checkout[2].to_string_lossy(), in_turn("msg_merge", "edit")).await.unwrap();
        store.settled().await;
    }
    // A record from before the update hasn't been tidied.
    let _ = fs::remove_file(root.join("tidied-v1.json"));

    let store = ArtifactStore::open(&root, options.clone()).unwrap();
    store.tidied().await;
    let kept: Vec<&PathBuf> = checkout[..3].iter().chain(&few).chain(&later).chain([&memory]).chain(&pages).chain([&summary]).collect();
    let gone: Vec<&PathBuf> = checkout[3..].iter().chain([&log]).chain(&burst).chain(&logs).collect();
    for path in &kept { assert!(recorded(&store, path).is_some(), "{} was removed", path.display()); }
    for path in &gone { assert_eq!(recorded(&store, path), None, "{} was kept", path.display()); }
    let (summaries, _) = store.list(&Default::default(), 1000, None);
    assert_eq!(summaries.len(), kept.len());
    // Their kept copies are gone too: what's left is exactly the copies of what's kept.
    let wanted: std::collections::BTreeSet<String> = kept.iter()
        .flat_map(|p| store.at(&p.to_string_lossy()).unwrap().versions)
        .filter(|v| v.kept).filter_map(|v| v.hash.map(|h| h.trim_start_matches("sha256:").to_owned())).collect();
    let copies: std::collections::BTreeSet<String> = fs::read_dir(root.join("copies")).unwrap().flatten()
        .flat_map(|d| fs::read_dir(d.path()).unwrap().flatten().map(|f| f.file_name().to_string_lossy().into_owned()))
        .collect();
    assert_eq!(copies, wanted);

    // An older box records another checkout afterwards; the tidy doesn't run again.
    let again: Vec<PathBuf> = (0..60).map(|n| make_file(&project.join(format!("vendor/file{n}.rs")), format!("fn v{n}() {{}}\n").as_bytes())).collect();
    store.change_all(&strings(&again), in_turn("msg_pull", "shell")).await;
    drop(store);
    // A rebuilt index replays the journal: what went stays gone.
    fs::remove_file(root.join("index-v1.sqlite")).unwrap();
    let store = ArtifactStore::open(&root, options).unwrap();
    store.tidied().await;
    for path in &gone { assert_eq!(recorded(&store, path), None, "{} came back", path.display()); }
    assert_eq!(again.iter().filter(|p| recorded(&store, p).is_some()).count(), 60);
    assert_eq!(store.list(&Default::default(), 1000, None).0.len(), kept.len() + 60);
}

/// A failed read must not make the inventory treat previously kept images as orphans.
#[test]
fn a_library_with_an_unreadable_or_invalid_index_preserves_saved_images() {
    use kuvo_services::library::{LibraryStore, Handover, How};
    let home = tempfile::tempdir().unwrap();
    let root = home.path().join("library");
    let original = make_file(&home.path().join("precious.png"), b"saved image");
    let store = LibraryStore::open(&root, None, None).unwrap();
    let kept = store.hand(Handover {
        path: original.to_string_lossy().into_owned(), how: How::Shown,
        bot: None, session: None, group: None, message: None, part: None, at: None,
    }).unwrap();
    drop(store);
    fs::remove_file(original).unwrap();
    let log = root.join("log.jsonl");
    let valid = fs::read(&log).unwrap();
    fs::remove_file(&log).unwrap();
    fs::create_dir(&log).unwrap();
    assert!(LibraryStore::open(&root, None, None).is_err(), "an I/O failure is not an empty Library");
    assert_eq!(fs::read(&kept.path).unwrap(), b"saved image");
    fs::remove_dir(&log).unwrap();
    fs::write(&log, b"{not an index row}\n").unwrap();
    assert!(LibraryStore::open(&root, None, None).is_err(), "a corrupt complete row is not an empty Library");
    assert_eq!(fs::read(&kept.path).unwrap(), b"saved image");
    for ambiguous in [b"".as_slice(), b"{\"id\":".as_slice()] {
        fs::write(&log, ambiguous).unwrap();
        assert!(LibraryStore::open(&root, None, None).is_err());
        assert_eq!(fs::read(&log).unwrap(), ambiguous);
        assert_eq!(fs::read(&kept.path).unwrap(), b"saved image");
    }
    fs::remove_file(&log).unwrap();
    assert!(LibraryStore::open(&root, None, None).is_err());
    assert_eq!(fs::read(&kept.path).unwrap(), b"saved image");

    // An interrupted last append is distinguishable from a corrupt complete row.
    let mut interrupted = valid.clone();
    interrupted.extend_from_slice(b"{\"id\":");
    fs::write(&log, interrupted).unwrap();
    let store = LibraryStore::open(&root, None, None).unwrap();
    assert_eq!(store.get(&kept.id).unwrap(), kept);
    let other = make_file(&home.path().join("other.png"), b"other image");
    let other = store.hand(Handover {
        path: other.to_string_lossy().into_owned(), how: How::Shown,
        bot: None, session: None, group: None, message: None, part: None, at: None,
    }).unwrap();
    drop(store);
    let store = LibraryStore::open(&root, None, None).unwrap();
    assert_eq!(store.get(&kept.id).unwrap(), kept);
    assert_eq!(store.get(&other.id).unwrap(), other);
    assert_eq!(fs::read(&kept.path).unwrap(), b"saved image");
}

/// Rebuilding a large Outputs history may need a large replay transaction, but
/// it must not leave that temporary WAL allocated throughout ordinary work.
#[tokio::test]
async fn quiet_outputs_do_not_write_the_index_among_many_sessions() {
    use std::io::Write;
    let home = tempfile::tempdir().unwrap();
    let root = home.path().join("artifacts");
    fs::create_dir_all(root.join("log")).unwrap();
    let mut journal = fs::File::create(root.join("log/0000-00.jsonl")).unwrap();
    let patch = "x".repeat(24_000);
    let at = "2026-01-01T00:00:00.000Z";
    let hash = format!("sha256:{}", hex::encode(Sha256::digest(b"first version")));
    let mut paths = Vec::new();
    for n in 0..320 {
        let path = home.path().join(format!("output-{n}.txt"));
        let id = ArtifactStore::id_of(&path.to_string_lossy());
        fs::write(&path, "first version").unwrap();
        let line = json!({
            "formatVersion": 1,
            "a": {"id": id, "path": path, "name":format!("output-{n}.txt"), "kind":"document",
                  "type":"text/plain", "where":{"sessions":[format!("ses_{n}")], "bots":[], "groups":[]},
                  "pinned":null, "gone":null, "updated":at},
            "v": {"n":1, "at":at, "by":{"kind":"agent"}, "via":["write"], "status":"added",
                  "edits":1, "size":13, "hash":hash, "kept":false, "patch":patch}
        });
        writeln!(journal, "{line}").unwrap();
        paths.push(path);
    }
    drop(journal);
    let store = ArtifactStore::open(&root, StoreOptions { disk: Some(plenty_disk()), ..Default::default() }).unwrap();
    store.tidied().await;
    let wal = root.join("index-v1.sqlite-wal");
    let index = root.join("index-v1.sqlite");
    let replay_wal = fs::metadata(&wal).unwrap().len();
    assert!(replay_wal > 4 * 1024 * 1024, "the fixture must need an oversized WAL on replay");
    let made = |n: usize| Made {
        separate: true, via: "write".into(),
        where_: MadeWhere { session: Some(format!("ses_{n}")), ..Default::default() },
        ..Default::default()
    };
    let before = fs::read(&index).unwrap();
    let before_wal = fs::read(&wal).unwrap();
    let started = std::time::Instant::now();
    for _ in 0..8 {
        for (n, path) in paths.iter().take(8).enumerate() {
            assert!(store.change(&path.to_string_lossy(), made(n)).await.is_none());
        }
    }
    let quiet_elapsed = started.elapsed();
    assert!(fs::read(&wal).unwrap() == before_wal, "unchanged output reports wrote the WAL");
    assert!(fs::read(&index).unwrap() == before, "unchanged output reports wrote the index");
    let started = std::time::Instant::now();
    for round in 0..2 {
        for (n, path) in paths.iter().take(8).enumerate() {
            fs::write(path, format!("new version {round}")).unwrap();
            assert!(store.change(&path.to_string_lossy(), made(n)).await.is_some());
        }
    }
    let retained_wal = fs::metadata(&wal).unwrap().len();
    eprintln!("320 sessions: 64 unchanged reports in {quiet_elapsed:?}, 16 genuine edits in {:?}; WAL allocated {replay_wal} bytes on replay, now {retained_wal}", started.elapsed());
    for (n, path) in paths.iter().enumerate() {
        let artifact = store.at(&path.to_string_lossy()).unwrap();
        assert_eq!(artifact.versions.len(), if n < 8 { 3 } else { 1 });
        assert_eq!(artifact.versions[0].patch.as_deref(), Some(patch.as_str()));
    }
    assert!(retained_wal <= 5 * 1024 * 1024, "an old replay holds disk space during active work");
}

/// A long conversation's stored user pictures and agent outputs are all available,
/// with whole-list counts independent of the cursor and the picture filter.
#[tokio::test]
async fn long_conversation_outputs_count_and_page_all_pictures() {
    let home = tempfile::tempdir().unwrap();
    let store = ArtifactStore::open(home.path().join("artifacts"),
        StoreOptions { disk: Some(plenty_disk()), ..Default::default() }).unwrap();
    for i in 0..305 {
        make_file(&home.path().join(format!("attachments/ses_long/paste-{i}/picture.png")), format!("picture {i}").as_bytes());
    }
    let made = Made {
        where_: kuvo_services::artifacts::store::MadeWhere { session: Some("ses_long".into()), ..Default::default() },
        ..Made::outside("write")
    };
    for name in ["agent.png", "notes.md"] {
        let path = home.path().join(name);
        make_file(&path, name.as_bytes());
        store.change(&path.to_string_lossy(), made.clone()).await;
    }
    let prior_copies = store.storage().unwrap().copies;
    let mut reg = Registry::new();
    kuvo_services::artifacts::register(&mut reg, ArtifactHandle::Ready(store.clone()), None);
    let dispatcher = reg.build(LineTiming::default());
    for (filter, total) in [("", 307), ("&kind=picture", 306)] {
        let mut cursor = String::new();
        let mut ids = std::collections::HashSet::new();
        loop {
            let route = format!("kuvo/setup/outputs?session=ses_long{filter}{cursor}");
            let (status, value, _) = call_route(&dispatcher, Method::GET, &route, None).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(value["total"], total);
            assert_eq!(value["imageTotal"], 306);
            let rows = value["artifacts"].as_array().unwrap();
            if cursor.is_empty() {
                assert_eq!(rows.len(), 200, "a page is bounded independently of its total");
                assert!(value["next"].is_string());
            }
            for row in rows {
                assert!(ids.insert(row["id"].as_str().unwrap().to_owned()), "duplicate row");
            }
            let Some(next) = value["next"].as_str() else { break };
            cursor = format!("&before={next}");
        }
        assert_eq!(ids.len(), total);
    }
    assert_eq!(store.storage().unwrap().copies, prior_copies, "attachment retention owns the image bytes");
    let original = home.path().join("attachments/ses_long/paste-0/picture.png");
    let id = ArtifactStore::id_of(&original.to_string_lossy());
    let (status, _, bytes) = call_route(&dispatcher, Method::GET, &format!("kuvo/artifacts/{id}/versions/1"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(bytes, b"picture 0");
    fs::remove_file(original).unwrap();
    let (_, value, _) = call_route(&dispatcher, Method::GET, "kuvo/setup/outputs?session=ses_long", None).await;
    assert_eq!(value["total"], 306);
    assert_eq!(value["imageTotal"], 305);
    let (status, _, _) = call_route(&dispatcher, Method::GET, &format!("kuvo/artifacts/{id}/versions/1"), None).await;
    assert_eq!(status, StatusCode::GONE);

    // An explicit pin may keep its own copy; ordinary pasted pictures do not.
    let pinned = home.path().join("attachments/ses_long/paste-1/picture.png");
    let id = ArtifactStore::id_of(&pinned.to_string_lossy());
    let (status, _, _) = call_route(&dispatcher, Method::POST, &format!("kuvo/artifacts/{id}/pin"), Some(json!({"pinned": true}))).await;
    assert_eq!(status, StatusCode::OK);
    fs::remove_file(pinned).unwrap();
    let (status, _, bytes) = call_route(&dispatcher, Method::GET, &format!("kuvo/artifacts/{id}/versions/1"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(bytes, b"picture 1");
    let (_, value, _) = call_route(&dispatcher, Method::GET, "kuvo/setup/outputs?session=ses_long", None).await;
    assert_eq!(value["imageTotal"], 305);
}
