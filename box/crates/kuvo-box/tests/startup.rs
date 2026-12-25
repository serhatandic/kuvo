//! A real resident answers health requests even while an old Work Queue waits for its writer, or
//! while a deleted conversation's files are still being swept. The actual files and lock are
//! used; only the resident's home is disposable.

#[path = "support/queue.rs"]
mod queue;
mod support;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
    path::Path,
    process::{Child, Stdio},
    time::{Duration, Instant},
};

struct Running(Child);
impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn answer(record: &Value, path: &str) -> (u16, Value) {
    request(record, "GET", path, "")
}

fn request(record: &Value, method: &str, path: &str, body: &str) -> (u16, Value) {
    let port = record["port"].as_u64().unwrap() as u16;
    let token = STANDARD.encode(format!("opencode:{}", record["password"].as_str().unwrap()));
    let mut socket = TcpStream::connect(("127.0.0.1", port)).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(60)))
        .unwrap();
    write!(socket, "{method} /{path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nx-kuvo-route-version: 1\r\nx-kuvo-from: app\r\nAuthorization: Basic {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
    let mut reply = String::new();
    socket.read_to_string(&mut reply).unwrap();
    let (head, body) = reply.split_once("\r\n\r\n").unwrap();
    (
        head.split_whitespace().nth(1).unwrap().parse().unwrap(),
        serde_json::from_str(body).unwrap(),
    )
}

fn put(home: &Path, name: &str, value: Value) {
    let path = home.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, serde_json::to_vec(&value).unwrap()).unwrap();
}

fn start(home: &Path, user: &Path) -> (Running, Value) {
    let mut command = support::box_command_with(home, user);
    if home.join("run/sweep.pipe").exists() {
        command.env("KUVO_TEST_HOLD_SWEEP", "1");
    }
    let mut process = Running(
        command
            .arg("serve")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let out = process.0.stdout.take().unwrap();
    let (report, ready) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut line = String::new();
        let _ = report.send(BufReader::new(out).read_line(&mut line).map(|_| line));
    });
    let line = ready
        .recv_timeout(Duration::from_secs(60))
        .expect("the resident must answer before its slower start-up work is done")
        .unwrap();
    assert!(!line.is_empty(), "the resident exited before answering");
    let record: Value =
        serde_json::from_slice(&fs::read(home.join("run/serve.json")).unwrap()).unwrap();
    assert_eq!(answer(&record, "kuvo/info").0, 200);
    (process, record)
}

#[cfg(all(unix, debug_assertions))]
fn hold_reader(pipe: std::path::PathBuf) -> fs::File {
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = send.send(fs::OpenOptions::new().write(true).open(pipe));
    });
    receive
        .recv_timeout(Duration::from_secs(60))
        .unwrap()
        .unwrap()
}

/// Hold the inventory open until a real health request returns, then verify cleanup runs.
#[cfg(all(unix, debug_assertions))]
#[test]
fn health_answers_before_attachments_are_swept() {
    let scratch = tempfile::tempdir().unwrap();
    let home = scratch.path().join("home");
    put(&home, "folder-version.json", json!({"version":23}));
    fs::create_dir_all(home.join("run")).unwrap();
    let pipe = home.join("run/sweep.pipe");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&pipe)
            .status()
            .unwrap()
            .success()
    );
    // A conversation can also contain a pasted reference without branch lineage.
    let copied = home.join("attachments/ses_copied/copy/notes.txt");
    fs::create_dir_all(copied.parent().unwrap()).unwrap();
    fs::write(&copied, b"linked").unwrap();
    put(&home, "agents/sessions/ses_other/session.json", json!({"id":"ses_other"}));
    put(&home, "agents/sessions/ses_other/messages.json",
        json!([{"id":"msg_link","type":"user","text":copied}]));
    let orphan = home.join("attachments/ses_deleted");
    fs::create_dir_all(&orphan).unwrap();
    fs::write(orphan.join("picture.png"), b"png").unwrap();

    let (_process, record) = start(&home, &scratch.path().join("user"));
    let writer = hold_reader(pipe);
    assert_eq!(answer(&record, "kuvo/info").0, 200);
    assert!(orphan.exists());

    drop(writer);
    let deadline = Instant::now() + Duration::from_secs(60);
    while orphan.exists() {
        assert!(
            Instant::now() < deadline,
            "the attachments were never swept"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(fs::read(copied).unwrap(), b"linked");
    assert_eq!(answer(&record, "kuvo/info").0, 200);
}

/// A conversation larger than the old whole-read limit is read in batches, so it
/// neither keeps unrelated orphans nor loses the files it references.
#[cfg(all(unix, debug_assertions))]
#[test]
fn an_oversized_transcript_does_not_keep_an_unrelated_orphan_attachment() {
    let scratch = tempfile::tempdir().unwrap();
    let home = scratch.path().join("home");
    put(&home, "folder-version.json", json!({"version":23}));
    let kept = home.join("attachments/ses_kept/copy/notes.txt");
    fs::create_dir_all(kept.parent().unwrap()).unwrap();
    fs::write(&kept, b"kept").unwrap();
    let orphan = home.join("attachments/ses_zgone");
    fs::create_dir_all(&orphan).unwrap();
    fs::write(orphan.join("picture.png"), b"png").unwrap();
    put(&home, "agents/sessions/ses_big/session.json", json!({"id":"ses_big"}));
    let long = "x".repeat(2 * 1024 * 1024);
    let mut transcript = String::from("[");
    for i in 0..17 {
        if i > 0 {
            transcript.push(',');
        }
        if i == 8 {
            let row = json!({
                "id":"msg_ref","type":"user","text":long,
                "metadata":{"kuvo":{"parts":{"words":"Read","paths":[kept]}}}
            });
            transcript.push_str(&serde_json::to_string(&row).unwrap());
        } else {
            transcript.push_str(&format!(
                r#"{{"id":"msg_{i}","type":"user","text":"{long}"}}"#
            ));
        }
    }
    transcript.push(']');
    assert!(transcript.len() > 32 * 1024 * 1024);
    let folder = home.join("agents/sessions/ses_big");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("messages.json"), transcript).unwrap();

    let (_process, record) = start(&home, &scratch.path().join("user"));
    assert_eq!(answer(&record, "kuvo/info").0, 200);
    let deadline = Instant::now() + Duration::from_secs(60);
    while orphan.exists() {
        assert!(
            Instant::now() < deadline,
            "the unrelated orphan was never swept"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(fs::read(&kept).unwrap(), b"kept");
}

/// The only surviving copy of a deleted parent's attachment reference moves from a
/// branch to a new branch as the user branches and edits the first conversation.
#[cfg(all(unix, debug_assertions))]
#[tokio::test]
async fn a_branch_made_during_startup_keeps_its_inherited_attachment() {
    let scratch = tempfile::tempdir().unwrap();
    let home = scratch.path().join("home");
    let chat = home.join("chats/chat_1");
    fs::create_dir_all(&chat).unwrap();
    put(&home, "folder-version.json", json!({"version":23}));
    let fifo = |name: &str| {
        let path = home.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&path)
                .status()
                .unwrap()
                .success()
        );
        path
    };
    let start_pipe = fifo("run/sweep.pipe");
    let file = home.join("attachments/ses_parent/copy/notes.txt");
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, b"kept").unwrap();
    // A later orphan lets us observe completion even when the inherited file survives.
    let orphan = home.join("attachments/ses_zgone");
    fs::create_dir_all(&orphan).unwrap();
    put(
        &home,
        "agents/sessions/ses_source/session.json",
        json!({
            "id":"ses_source","projectID":"fixture","agent":"build","location":{"directory":chat},
            "model":{"providerID":"opencode","id":"fixture"},"time":{"created":1,"updated":1},
            "metadata":{"kuvo":{"branchedFrom":"ses_parent"}}
        }),
    );
    let store = kuvo_agents::session_store::SessionStore::new(home.join("agents/sessions"));
    assert!(store.write_messages("ses_source", vec![
        json!({"id":"msg_first","type":"user","text":"Earlier","time":{"created":1}}),
        json!({"id":"msg_file","type":"user","text":"Read","metadata":{"kuvo":{"parts":{"words":"Read","paths":[file]}}},"time":{"created":2}}),
        json!({"id":"msg_last","type":"user","text":"Later","time":{"created":3}}),
        json!({"id":"msg_idle","type":"idle","outcome":"succeeded","time":{"created":4}}),
    ]).await.unwrap());

    let (_process, record) = start(&home, &scratch.path().join("user"));
    let start_writer = hold_reader(start_pipe);
    // Pause the first transcript read after the inventory, before ses_source is read.
    put(
        &home,
        "agents/sessions/ses_aaa/session.json",
        json!({
            "id":"ses_aaa","metadata":{"kuvo":{"branchedFrom":"ses_missing"}}
        }),
    );
    let gate = fifo("agents/sessions/ses_aaa/messages.json");
    drop(start_writer);
    let mut reader = hold_reader(gate.clone());
    fs::remove_file(&gate).unwrap();
    fs::write(&gate, b"[]").unwrap();

    let (status, copy) = request(
        &record,
        "POST",
        "kuvo/agents/api/kuvo/branch/ses_source",
        &json!({"before":"msg_last"}).to_string(),
    );
    assert_eq!(status, 200, "{copy}");
    let branch = copy["data"]["id"].as_str().unwrap();
    assert_eq!(
        copy["data"]["metadata"]["kuvo"]["branchedFrom"],
        "ses_source"
    );
    let (status, edit) = request(
        &record,
        "POST",
        "kuvo/agents/api/session/ses_source/edit-resend",
        &json!({"messageID":"msg_first","id":"msg_replace","text":"Replacement"}).to_string(),
    );
    assert_eq!(status, 200, "{edit}");
    assert_eq!(edit["data"]["id"], "msg_replace");
    assert!(
        !store
            .retention_transcript("ses_source")
            .await
            .unwrap()
            .unwrap()
            .iter()
            .any(|row| row["id"] == "msg_file")
    );

    reader.write_all(b"[]").unwrap();
    drop(reader);
    let deadline = Instant::now() + Duration::from_secs(60);
    while orphan.exists() {
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    let rows = store.retention_transcript(branch).await.unwrap().unwrap();
    assert_eq!(rows[1]["id"], "msg_file");
    assert_eq!(
        rows[1]["metadata"]["kuvo"]["parts"]["paths"][0],
        json!(file)
    );
    assert_eq!(fs::read(&file).ok().as_deref(), Some(&b"kept"[..]));
}

#[test]
fn health_answers_while_the_work_queue_is_still_loading() {
    let scratch = tempfile::tempdir().unwrap();
    let home = scratch.path().join("home");
    let user = scratch.path().join("user");
    put(&home, "folder-version.json", json!({"version":23}));
    queue::put_items(&home, queue::OWN, "usr_you", &json!([{
        "id":"wqi_00000000000000000001", "title":"Kept work", "number":1,
        "status":"needs-you", "created":{"at":1,"by":{"user":true}},
        "updated":{"at":1,"by":{"user":true}}
    }]));
    // Loading it waits for whatever changes it. Keep that until after the actual health and queue
    // requests have answered, rather than depending on this machine's speed.
    let held = queue::hold(&home);
    let (_process, record) = start(&home, &user);
    assert_eq!(answer(&record, "kuvo/info").0, 200);
    let (status, unavailable) = answer(&record, "kuvo/work-queue?owner=all&glance=1&counts=1");
    assert_eq!(status, 503, "{unavailable}");
    assert_eq!(
        unavailable["message"],
        "The Work Queue is still starting."
    );
    assert_eq!(answer(&record, "kuvo/work-queue/events?owner=all").0, 503);
    assert_eq!(answer(&record, "kuvo/waiting").0, 503);
    assert_eq!(answer(&record, "kuvo/box/at-work").0, 503);
    assert_eq!(answer(&record, "kuvo/setup/waiting/counts").0, 503);
    // The agent's tool catalogue is independent of the saved queue.
    assert_eq!(answer(&record, "kuvo/work-queue/tools").0, 200);
    // What a person waits for waits for the queue to open, instead of failing.
    let asked: Vec<_> = [
        ("GET", "kuvo/work-queue/labels", ""),
        ("GET", "kuvo/work-queue/items/wqi_00000000000000000001", ""),
        ("GET", "kuvo/setup/find?q=Kept", ""),
        ("GET", "kuvo/work-queue?owner=usr_you&glance=1", ""),
        ("GET", "kuvo/work-queue?owner=all&counts=1&rows=100&q=Kept", ""),
        ("POST", "kuvo/work-queue/refs", r##"{"text":"See #1"}"##),
        ("POST", "kuvo/work-queue/items", r#"{"title":"Added while it opened","operation":"added-at-the-start"}"#),
    ].map(|(method, path, body)| {
        let record = record.clone();
        (path, std::thread::spawn(move || request(&record, method, path, body)))
    }).into_iter().collect();
    // (Longer than any of them takes to be answered once it's asked.)
    std::thread::sleep(Duration::from_secs(1));
    for (path, asked) in &asked {
        assert!(!asked.is_finished(), "{path} didn't wait");
    }
    assert_eq!(answer(&record, "kuvo/info").0, 200, "nothing else waits with them");
    drop(held);
    for (path, asked) in asked {
        let (status, said) = asked.join().unwrap();
        assert!(status == 200 || status == 201, "{path}: {status} {said}");
        match path {
            "kuvo/work-queue/refs" => assert_eq!(said["mentions"][0]["number"], 1, "{said}"),
            "kuvo/setup/find?q=Kept" => assert_eq!(said["items"][0]["title"], "Kept work", "{said}"),
            _ => {}
        }
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let (status, queue) = answer(&record, "kuvo/work-queue?owner=all&glance=1&counts=1");
        if status == 200 {
            assert_eq!(queue["counts"]["open"], 2, "{queue}");
            assert!(queue["items"].as_array().unwrap().iter().any(|item| item["title"] == "Kept work"));
            break;
        }
        assert_eq!(status, 503, "{queue}");
        assert!(
            Instant::now() < deadline,
            "the Work Queue never became ready"
        );
        std::thread::yield_now();
    }
    let (status, waiting) = answer(&record, "kuvo/waiting");
    assert_eq!(status, 200, "{waiting}");
    assert_eq!(waiting["queue"], 1, "{waiting}");
    // Across the setup the count also waits for its first publication, not
    // the peer directory's initial empty placeholder.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let (status, waiting) = answer(&record, "kuvo/setup/waiting/counts");
        if status == 200 {
            assert_eq!(waiting["queue"], 1, "{waiting}");
            break;
        }
        assert_eq!(status, 503, "{waiting}");
        assert!(
            Instant::now() < deadline,
            "the waiting counts were never published"
        );
        std::thread::yield_now();
    }
}

/// The bots, the items and their links are read from the resident's own files.
#[test]
fn the_owner_filter_lists_bots_and_coding_agents_and_no_session() {
    let scratch = tempfile::tempdir().unwrap();
    let home = scratch.path().join("home");
    let user = scratch.path().join("user");
    put(&home, "folder-version.json", json!({"version":23}));
    // Two bots with the same name.
    for (bot, session, created) in [("bot_one", "ses_one", "2026-01-01T00:00:00.000Z"), ("bot_two", "ses_two", "2026-01-02T00:00:00.000Z")] {
        put(&home, &format!("bots/{bot}/bot.json"), json!({"kuvo":1, "id":bot, "name":"Mira", "created":created}));
        fs::write(home.join(format!("bots/{bot}/session")), session).unwrap();
    }
    let item = |number: u64, title: &str, sessions: &[&str], assignee: Value| {
        let sessions: Vec<_> = sessions.iter().map(|id| json!({"session":id, "since":1})).collect();
        json!({
            "id":format!("wqi_{number:020}"), "title":title, "number":number, "order":number, "status":"todo",
            "sessions":sessions, "assignee":assignee,
            "created":{"at":1,"by":{"user":true}}, "updated":{"at":1,"by":{"user":true}}
        })
    };
    queue::put_items(&home, queue::OWN, "usr_you", &json!([
            item(1, "Worked on by one", &["ses_one", "ses_unknown"], Value::Null),
            item(2, "Also worked on by one", &["ses_one"], Value::Null),
            item(3, "For two", &[], json!({"kind":"bot","id":"bot_two"})),
            item(4, "For Codex", &["ses_unknown2"], json!({"kind":"agent","id":"codex-cli"})),
    ]));
    let (_process, record) = start(&home, &user);
    let view = |filter: &str| {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let (status, queue) = answer(&record, &format!("kuvo/work-queue?owner=all{filter}"));
            if status == 200 {
                return queue;
            }
            assert_eq!(status, 503, "{queue}");
            assert!(Instant::now() < deadline, "the Work Queue never became ready");
            std::thread::yield_now();
        }
    };
    let queue = view("");
    assert_eq!(
        queue["ownerFilters"],
        json!([
            {"kind":"you", "id":"usr_you", "name":"Your own"},
            {"kind":"bot", "id":"bot_one", "name":"Mira"},
            {"kind":"bot", "id":"bot_two", "name":"Mira"},
            {"kind":"agent", "id":"codex-cli", "name":"Codex"},
        ])
    );
    // The sessions stay linked on the item, whoever they're of.
    assert_eq!(queue["items"][0]["sessions"].as_array().unwrap().len(), 2, "{queue}");
    let titles = |filter: &str| {
        let queue = view(filter);
        queue["items"].as_array().unwrap().iter().map(|item| item["title"].as_str().unwrap().to_owned()).collect::<Vec<_>>()
    };
    assert_eq!(titles("&owners=bot_one"), ["Worked on by one", "Also worked on by one"]);
    assert_eq!(titles("&owners=bot_two"), ["For two"]);
    assert_eq!(titles("&owners=codex-cli"), ["For Codex"]);
    // Narrowed to one, the filter still offers the rest.
    assert_eq!(view("&owners=bot_two")["ownerFilters"], queue["ownerFilters"]);
}

/// Waiting for a different writer must not make a resident miss the keeper's
/// shutdown grace when it switches again immediately after the first answer.
#[cfg(unix)]
#[test]
fn a_restart_does_not_wait_for_the_queue_writer() {
    let scratch = tempfile::tempdir().unwrap();
    let home = scratch.path().join("home");
    put(&home, "folder-version.json", json!({"version":23}));
    queue::put_items(&home, queue::OWN, "usr_you", &json!([]));
    let _held = queue::hold(&home);
    let (mut process, record) = start(&home, &scratch.path().join("user"));
    assert_eq!(answer(&record, "kuvo/work-queue?owner=all").0, 503);
    assert!(
        std::process::Command::new("kill")
            .args(["-TERM", &process.0.id().to_string()])
            .status()
            .unwrap()
            .success()
    );
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        if let Some(status) = process.0.try_wait().unwrap() {
            assert!(status.success(), "{status}");
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the resident missed the keeper's shutdown grace"
        );
        std::thread::yield_now();
    }
}

#[test]
fn a_queue_saved_by_a_newer_version_is_not_mistaken_for_an_empty_one() {
    let scratch = tempfile::tempdir().unwrap();
    let home = scratch.path().join("home");
    put(&home, "folder-version.json", json!({"version":23}));
    queue::put_items(&home, queue::OWN, "usr_you", &json!([{"id":"wqi_00000000000000000001","title":"Kept in a newer format"}]));
    let open = || rusqlite::Connection::open(home.join(kuvo_store::work_queue::FILE)).unwrap();
    open().pragma_update(None, "user_version", 99).unwrap();
    let (_process, record) = start(&home, &scratch.path().join("user"));
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let (status, queue) = answer(&record, "kuvo/work-queue?owner=all");
        if status == 409 {
            assert_eq!(queue["code"], "unsupportedFormatVersion", "{queue}");
            break;
        }
        assert_eq!(status, 503, "{queue}");
        assert!(
            Instant::now() < deadline,
            "the future format was never reported"
        );
        std::thread::yield_now();
    }
    assert_eq!(answer(&record, "kuvo/info").0, 200);
    assert_eq!(answer(&record, "kuvo/work-queue/labels").0, 409);
    let kept: (u32, u32) = open().query_row("SELECT (SELECT user_version FROM pragma_user_version), (SELECT count(*) FROM item)", [], |row| Ok((row.get(0)?, row.get(1)?))).unwrap();
    assert_eq!(kept, (99, 1));
}

/// Someone reuses an inherited file in a stopped conversation, then edits the
/// source branch back past the message that first showed it.
#[cfg(all(unix, debug_assertions))]
#[tokio::test]
async fn a_file_queued_during_startup_survives_an_edit_of_the_source_branch() {
    let scratch = tempfile::tempdir().unwrap();
    let home = scratch.path().join("home");
    let chat = home.join("chats/chat_1");
    fs::create_dir_all(&chat).unwrap();
    put(&home, "folder-version.json", json!({"version":23}));
    let pipe = home.join("run/sweep.pipe");
    fs::create_dir_all(pipe.parent().unwrap()).unwrap();
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&pipe)
            .status()
            .unwrap()
            .success()
    );

    let file = home.join("attachments/ses_parent/copy/notes.txt");
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, b"kept").unwrap();
    let orphan = home.join("attachments/ses_zgone");
    fs::create_dir_all(&orphan).unwrap();
    for (id, metadata) in [
        ("ses_source", json!({"kuvo":{"branchedFrom":"ses_parent"}})),
        ("ses_target", json!({})),
    ] {
        put(
            &home,
            &format!("agents/sessions/{id}/session.json"),
            json!({
                "id":id,"projectID":"fixture","agent":"build","location":{"directory":chat},
                "model":{"providerID":"opencode","id":"fixture"},"time":{"created":1,"updated":1},
                "metadata":metadata
            }),
        );
    }
    let store = kuvo_agents::session_store::SessionStore::new(home.join("agents/sessions"));
    let rows = vec![
        json!({"id":"msg_first","type":"user","text":"Earlier","time":{"created":1}}),
        json!({"id":"msg_file","type":"user","text":"Read","metadata":{"kuvo":{"parts":{"words":"Read","paths":[file]}}},"time":{"created":2}}),
        json!({"id":"msg_idle","type":"idle","outcome":"succeeded","time":{"created":3}}),
    ];
    assert!(store.write_messages("ses_source", rows).await.unwrap());
    let (_process, record) = start(&home, &scratch.path().join("user"));
    let sweep = hold_reader(pipe);
    let post = |path, body: Value| {
        let (status, data) = request(&record, "POST", path, &body.to_string());
        assert_eq!(status, 200, "{data}");
        data
    };
    post("kuvo/sessions/ses_target/stop", json!({}));
    let uri = format!("file://{}", file.display());
    let queued = post(
        "kuvo/sessions/ses_target/send",
        json!({
            "id":"msg_waiting","words":"Read this","delivery":"queue",
            "files":[{"name":"notes.txt","uri":uri}]
        }),
    );
    assert_eq!(queued["waits"], true);
    let edit = post(
        "kuvo/agents/api/session/ses_source/edit-resend",
        json!({"messageID":"msg_first","id":"msg_replace","text":"Replacement"}),
    );
    assert_eq!(edit["data"]["id"], "msg_replace");
    assert!(file.is_file());
    drop(sweep);
    let deadline = Instant::now() + Duration::from_secs(60);
    while orphan.exists() {
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    let (status, queue) = answer(&record, "kuvo/sessions/ses_target/queue");
    assert_eq!(status, 200);
    assert_eq!(queue["waiting"][0]["id"], "msg_waiting");
    let prompt: Value =
        serde_json::from_slice(&fs::read(home.join("run/waiting/msg_waiting.json")).unwrap())
            .unwrap();
    assert_eq!(prompt["files"][0]["uri"], uri);
    assert_eq!(fs::read(&file).ok().as_deref(), Some(&b"kept"[..]));
}

#[cfg(all(unix, debug_assertions))]
#[test]
fn startup_keeps_attachments_in_pending_drafts_held_inputs_and_forwarded_messages() {
    let scratch = tempfile::tempdir().unwrap();
    let home = scratch.path().join("home");
    put(&home, "folder-version.json", json!({"version":23}));
    let pipe = home.join("run/sweep.pipe");
    fs::create_dir_all(pipe.parent().unwrap()).unwrap();
    assert!(std::process::Command::new("mkfifo").arg(&pipe).status().unwrap().success());
    let (_process, _record) = start(&home, &scratch.path().join("user"));
    let writer = hold_reader(pipe);
    put(&home, "agents/sessions/ses_target/session.json", json!({"id":"ses_target"}));
    let keep = |id: &str| {
        let path = home.join(format!("attachments/ses_{id}/copy/file.txt"));
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, id).unwrap();
        json!({"uri":format!("file://{}",path.display()),"name":"file.txt"})
    };
    put(&home, "run/draft-receipts/pending.json",
        json!({"draft":{"message":{"files":[keep("draft")]}},"outcome":null}));
    put(&home, "agents/sessions/ses_target/agent.json",
        json!({"inbox":[{"id":"msg_held","files":[keep("held")]}],"inboxHeld":["msg_held"]}));
    put(&home, "run/owned-data/outbox/forward.json",
        json!({"queuedMessage":{"body":{"message":{"files":[keep("forwarded")]}}}}));
    put(&home, "run/waiting/msg_revision.2.json", json!({"files":[keep("revision")]}));
    put(&home, "run/prompt-receipts/answered.json",
        json!({"request":{"prompt":{"files":[keep("zdone")]}},"answer":{"delivered":true}}));
    drop(writer);
    let deadline = Instant::now() + Duration::from_secs(60);
    while home.join("attachments/ses_zdone").exists() {
        assert!(Instant::now() < deadline, "completed receipt prevented cleanup");
        std::thread::sleep(Duration::from_millis(20));
    }
    for id in ["draft","held","forwarded","revision"] {
        let path = home.join(format!("attachments/ses_{id}/copy/file.txt"));
        assert_eq!(fs::read_to_string(path).unwrap(), id);
    }
}

#[cfg(all(unix, debug_assertions))]
#[test]
fn startup_keeps_a_queued_attachment_whose_uri_percent_encodes_a_path_letter() {
    let scratch = tempfile::tempdir().unwrap();
    let home = scratch.path().join("home");
    put(&home, "folder-version.json", json!({"version":23}));
    let pipe = home.join("run/sweep.pipe");
    fs::create_dir_all(pipe.parent().unwrap()).unwrap();
    assert!(std::process::Command::new("mkfifo").arg(&pipe).status().unwrap().success());
    let (_process, _record) = start(&home, &scratch.path().join("user"));
    let writer = hold_reader(pipe);
    let path = home.join("attachments/ses_encoded/copy/file.txt");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, "encoded").unwrap();
    let uri = format!("file://{}", path.display()).replace("/attachments/", "/%61ttachments/");
    put(&home, "run/waiting/msg_encoded.json", json!({"files":[{"uri":uri,"name":"file.txt"}]}));
    let orphan = home.join("attachments/ses_zgone");
    fs::create_dir_all(&orphan).unwrap();
    drop(writer);
    let deadline = Instant::now() + Duration::from_secs(60);
    while orphan.exists() {
        assert!(Instant::now() < deadline, "the attachments were never swept");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(fs::read_to_string(&path).unwrap(), "encoded");
    let prompt: Value = serde_json::from_slice(&fs::read(home.join("run/waiting/msg_encoded.json")).unwrap()).unwrap();
    assert_eq!(prompt["files"][0]["uri"], uri);
}

/// A Kuvo set up again after a removal that was cut short finishes that as it starts, and keeps all
/// that's its own.
#[test]
fn a_kuvo_that_starts_finishes_an_earlier_removal_that_was_cut_short() {
    let scratch = tempfile::tempdir().unwrap();
    let user = scratch.path().canonicalize().unwrap();
    let user = kuvo_os::platform::windows_conventional_path(&user).unwrap_or(user);
    let (home, receipts) = (user.join(".kuvo-code"), user.join(".kuvo-code-removal-receipts"));
    kuvo_store::files::create_private_dirs(&receipts).unwrap();
    put(&receipts, "erase-removal-1/data/opencode/auth.json", json!({}));
    put(&receipts, "erase-removal-1/agents/codex/accounts/c3d4e5f6/auth.json", json!({}));
    put(&home, "folder-version.json", json!({"version":23}));
    put(&home, "box/kept.json", json!({}));
    let _running = start(&home, &user);
    let until = Instant::now() + Duration::from_secs(30);
    while receipts.exists() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!receipts.exists());
    assert!(home.join("box/kept.json").is_file());
}
