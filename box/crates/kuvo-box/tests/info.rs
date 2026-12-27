//! Starts the real box in a fresh home and reads its HTTP answer as the desktop does.

#[allow(dead_code)]
#[path = "../../../../gpui/kuvo_box/src/info.rs"]
mod desktop;
#[path = "../../../../gpui/kuvo_box/src/queue/offers.rs"]
mod queue;

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, TcpStream},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::Duration,
};

use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::Value;

struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

mod support;

/// The box in `home` (a fresh one, `<scratch>/home`), with its user folder beside it.
fn box_command(home: &Path) -> Command {
    support::box_command_with(home, &home.with_file_name("user"))
}

/// A scratch folder for a test's box, and the box's home in it.
fn scratch() -> (tempfile::TempDir, PathBuf) {
    let scratch = tempfile::tempdir().unwrap();
    let home = scratch.path().join("home");
    (scratch, home)
}

/// `route`'s JSON answer from the box listening on `port`, asked as the app.
fn get(port: u16, password: &str, route: &str) -> Value {
    let mut socket = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let token = STANDARD.encode(format!("opencode:{password}"));
    write!(socket,
        "GET /{route} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nx-kuvo-route-version: 1\r\nx-kuvo-from: app\r\nAuthorization: Basic {token}\r\n\r\n"
    ).unwrap();
    let mut reply = String::new();
    socket.read_to_string(&mut reply).unwrap();
    let (headers, body) = reply.split_once("\r\n\r\n").unwrap();
    assert!(headers.starts_with("HTTP/1.1 200 "), "{reply}");
    serde_json::from_str(body).unwrap()
}

/// The program's own check, which a release runs on each system too.
#[test]
fn the_box_turns_off_sqlites_memory_count_before_it_uses_sqlite() {
    let (_scratch, home) = scratch();
    let output = box_command(&home).arg("selftest").output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(output.stdout, b"ok\n");
    assert_eq!(String::from_utf8_lossy(&output.stderr), "");
}

fn start(home: &Path, relay: Option<&str>) -> (Server, Value) {
    let mut command = box_command(home);
    if let Some(relay) = relay {
        command.env("KUVO_TEST_RELAY", relay);
    }
    let mut server = Server(
        command
            .arg("serve")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let stdout = server.0.stdout.take().unwrap();
    let (ready_line, readiness) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut line = String::new();
        let read = BufReader::new(stdout).read_line(&mut line);
        let _ = ready_line.send(read.map(|_| line));
    });
    let ready = readiness
        .recv_timeout(Duration::from_secs(10))
        .expect("serve reports readiness within the startup deadline")
        .unwrap();
    let ready: Value = serde_json::from_str(&ready).expect("serve announces readiness");
    let record = read_record(home);
    let port = record["port"].as_u64().unwrap().try_into().unwrap();
    let password = record["password"].as_str().unwrap();
    let suggested = get(port, password, "kuvo/folders/suggested");
    support::assert_own_user_folder(&home.with_file_name("user"), &suggested);
    (server, ready)
}

fn read_record(home: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(home.join("run/serve.json")).unwrap()).unwrap()
}

#[test]
fn serve_answers_info_with_the_fields_the_desktop_reads() {
    let (_scratch, home) = scratch();
    // A pairable computer advertises the pairing route. Pairing is a
    // conditional capability, so exercise a configured (loopback-only)
    // relay rather than a fresh computer with no relay configured.
    let (server, ready) = start(home.as_path(), Some("ws://127.0.0.1:1"));
    let record = read_record(home.as_path());
    let port: u16 = record["port"].as_u64().unwrap().try_into().unwrap();
    assert_eq!(ready["url"], format!("http://127.0.0.1:{port}"));
    assert_eq!(record["pid"], server.0.id());
    assert_eq!(record["formatVersion"], 1);
    assert!(record["startedAt"].as_u64().unwrap() > 0);
    assert_eq!(record["kept"], false);
    let generation = record["generation"].as_str().unwrap();
    assert_eq!(generation.len(), 36);

    let send = |authorization: &str| {
        let mut socket = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        write!(socket,
            "GET /kuvo/info HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nx-kuvo-route-version: 1\r\n{authorization}\r\n"
        ).unwrap();
        let mut reply = String::new();
        socket.read_to_string(&mut reply).unwrap();
        reply
    };

    let refused = send("");
    assert!(refused.starts_with("HTTP/1.1 401 "), "{refused}");
    let password = record["password"].as_str().unwrap();
    let wrong = format!(
        "{}{}",
        if password.starts_with('0') { '1' } else { '0' },
        &password[1..]
    );
    let wrong = STANDARD.encode(format!("opencode:{wrong}"));
    let refused = send(&format!("Authorization: Basic {wrong}\r\n"));
    assert!(refused.starts_with("HTTP/1.1 401 "), "{refused}");
    let token = STANDARD.encode(format!("opencode:{password}"));
    let reply = send(&format!("Authorization: Basic {token}\r\n"));
    let (headers, body) = reply.split_once("\r\n\r\n").unwrap();
    assert!(headers.starts_with("HTTP/1.1 200 "), "{reply}");
    assert!(
        headers.contains("\r\nx-kuvo-route-version: 1\r\n"),
        "{headers}"
    );
    let value: Value = serde_json::from_str(body).unwrap();
    assert_eq!(value["serverGeneration"], generation);
    assert_eq!(value["serverBuild"], env!("CARGO_PKG_VERSION"));
    let info: desktop::BoxInfo = serde_json::from_str(body).unwrap();
    assert_eq!(info.kind, "machine");
    // This computer in the box's words, as the desktop titles it (a machine's here: not "This Mac").
    assert_eq!(info.this_title(), if cfg!(windows) { "This PC" } else { "This computer" });
    // What the desktop draws before this box can answer, read as it reads it.
    let offer = info.sending_offer.as_ref().expect("what's offered on a message on its way");
    assert_eq!(offer.shown_in, "composer");
    assert_eq!(offer.actions.now(true).go.as_ref().map(|go| go.id.as_str()), Some("steer"));
    assert_eq!(offer.actions.now(false).go.as_ref().map(|go| go.id.as_str()), Some("now"));
    assert_eq!(info.answer_failed.as_deref(), Some("The answer didn’t go"));
    assert_eq!(info.name, hostname::get().unwrap().to_string_lossy());
    assert_eq!(info.bridge.as_deref(), Some(env!("CARGO_PKG_VERSION")));
    assert_eq!(info.engine, None);
    for feature in [
        "info",
        "line",
        "engine.restart",
        "engine.start",
        "line.setup-lists",
        "git.status",
        "names.titles",
        "sessions.mentions",
        "work.subagents",
        "agents.send-result",
        "moves.refusal-reason",
    ] {
        assert!(
            info.features.iter().any(|available| available == feature),
            "{feature}"
        );
    }
    assert_eq!(info.compatibility, desktop::Compatibility::Open);
    assert!(!info.agents);
    assert_eq!(info.started, None);
    assert_eq!(info.chats.as_deref(), home.as_path().join("chats").to_str());
    assert_eq!(info.running, Some(false));
    assert_eq!(info.stopped, Some(false));

    let via_ssh = box_command(home.as_path())
        .args(["route", "--internal", "kuvo/info"])
        .output()
        .unwrap();
    assert!(
        via_ssh.status.success(),
        "{}",
        String::from_utf8_lossy(&via_ssh.stderr)
    );
    let reply: Value = serde_json::from_slice(&via_ssh.stdout).unwrap();
    assert_eq!(reply["status"], 200);
    assert_eq!(reply["routeVersion"], "1");
    assert_eq!(reply["internal"], true);
    assert_eq!(
        serde_json::from_str::<Value>(reply["body"].as_str().unwrap()).unwrap(),
        value
    );

    let mut addressed = Server(
        box_command(home.as_path())
            .arg("route-to")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut stdin = addressed.0.stdin.take().unwrap();
    writeln!(
        stdin,
        "{}",
        serde_json::json!({"computer":"A".repeat(43),"hello":""})
    )
    .unwrap();
    let mut stdout = BufReader::new(addressed.0.stdout.take().unwrap());
    let mut answer = String::new();
    stdout.read_line(&mut answer).unwrap();
    let answer: Value = serde_json::from_str(&answer).unwrap();
    assert_eq!(answer["status"], 409);
    assert_eq!(answer["routeVersion"], "1");
    assert!(
        addressed.0.wait().unwrap().success(),
        "addressed refusal closes the command even with stdin open"
    );
}

#[test]
fn new_resident_reclaims_discovery_and_ipc_after_a_process_is_cut_off() {
    let (_scratch, home) = scratch();
    let (mut first, _) = start(home.as_path(), None);
    let previous = read_record(home.as_path());
    first.0.kill().unwrap();
    first.0.wait().unwrap();
    assert!(home.as_path().join("run/.client-owner").is_dir());

    let (second, _) = start(home.as_path(), None);
    let current = read_record(home.as_path());
    assert_eq!(current["pid"], second.0.id());
    assert_ne!(current["generation"], previous["generation"]);
    assert_ne!(current["password"], previous["password"]);
    let reply = box_command(home.as_path())
        .args(["route", "--internal", "kuvo/info"])
        .output()
        .unwrap();
    assert!(
        reply.status.success(),
        "{}",
        String::from_utf8_lossy(&reply.stderr)
    );
    let answer: Value = serde_json::from_slice(&reply.stdout).unwrap();
    assert_eq!(answer["status"], 200);
    let info: Value = serde_json::from_str(answer["body"].as_str().unwrap()).unwrap();
    assert_eq!(info["serverGeneration"], current["generation"]);
}

/// In a project of yours where Kuvo had a conversation since its last commit, with no agent there to
/// do anything yet.
#[test]
fn what_to_do_first_is_found_in_your_own_projects() {
    use serde_json::json;
    let (_scratch, home) = scratch();
    let web = home.with_file_name("user").join("Projects").join("web");
    std::fs::create_dir_all(&web).unwrap();
    let git = |args: &[&str]| {
        let ran = Command::new("git")
            .args(["-c", "user.name=Sam", "-c", "user.email=sam@example.com", "-c", "commit.gpgSign=false"])
            .args(args)
            .current_dir(&web)
            .envs([("GIT_CONFIG_GLOBAL", "/dev/null"), ("GIT_CONFIG_NOSYSTEM", "1"), ("GIT_COMMITTER_DATE", "1768478400 +0000")])
            .output()
            .unwrap();
        assert!(ran.status.success(), "{args:?}: {}", String::from_utf8_lossy(&ran.stderr));
    };
    git(&["init", "-q"]);
    git(&["commit", "-q", "--allow-empty", "-m", "Begin"]);
    std::fs::write(web.join("page.html"), "Hello\n").unwrap();
    let session = home.join("agents/sessions/ses_web");
    std::fs::create_dir_all(&session).unwrap();
    std::fs::write(session.join("session.json"), serde_json::to_vec(&json!({
        "formatVersion": 1, "id": "ses_web", "title": "A page", "location": {"directory": web},
        "time": {"created": 1_771_156_800_000_u64, "updated": 1_771_156_800_000_u64}, "model": {"providerID": "codex-cli", "id": "test"}
    })).unwrap()).unwrap();
    std::fs::write(session.join("messages.json"), "[]").unwrap();
    std::fs::create_dir_all(home.join("box")).unwrap();
    std::fs::write(home.join("box/projects.json"), serde_json::to_vec(&json!({"formatVersion": 1, "projects": [{"directory": web}]})).unwrap()).unwrap();
    kuvo_store::layout::publish(&kuvo_store::home::Home::new(home.clone()).unwrap()).unwrap();

    let (_server, _) = start(&home, None);
    let record = read_record(&home);
    let port = record["port"].as_u64().unwrap().try_into().unwrap();
    let password = record["password"].as_str().unwrap();
    assert!(get(port, password, "kuvo/info")["features"].as_array().unwrap().iter().any(|feature| feature == "first.jobs"));
    assert_eq!(get(port, password, "kuvo/sessions/list")["sessions"]["ses_web"]["kind"], "project");
    let answer = get(port, password, "kuvo/first-jobs");
    assert_eq!(answer["found"], 2, "{answer}");
    let [changes, left, folder] = &answer["jobs"].as_array().unwrap()[..] else { panic!("{answer}") };
    assert_eq!((&changes["kind"], &changes["on"], &changes["files"]), (&json!("changes"), &json!("web"), &json!([{ "name": "page.html", "added": 1 }])));
    assert_eq!(changes["message"], "Go over my uncommitted changes in ~/Projects/web and tell me what’s missing. Don’t change anything yet.");
    assert_eq!((&left["kind"], &left["commits"]), (&json!("left"), &json!([{ "words": "Begin", "at": 1_768_478_400_000_u64 }])));
    // (The commit is from January.)
    assert!(left["fact"].as_str().unwrap().starts_with("Nothing since February "), "{left}");
    assert_eq!(folder["kind"], "folder");
}

// The resident reads/writes actual saved headers and transcripts; no coding agent is started.
#[test]
fn a_chat_moves_into_a_project_with_its_history_and_folder_bound_chats_do_not() {
    use serde_json::json;
    let (_scratch, home) = scratch();
    let chat = home.join("chats");
    let project = home.join("project");
    std::fs::create_dir_all(&chat).unwrap();
    std::fs::create_dir_all(&project).unwrap();
    std::fs::create_dir_all(home.join("box")).unwrap();
    let extra = home.join("other-folder");
    let unlisted = home.join("unlisted");
    let removed = home.join("removed");
    let other = home.join("other-project");
    for folder in [&extra, &unlisted, &removed, &other] {
        std::fs::create_dir_all(folder).unwrap();
    }
    std::fs::write(home.join("box/projects.json"), serde_json::to_vec(&json!({
        "formatVersion": 1, "projects": [{"directory":project,"folders":[extra]},
            {"directory":removed,"removed":true}, {"directory":other}]
    })).unwrap()).unwrap();
    let history = json!([{"type":"user","id":"msg_1","time":{"created":1},"text":"Keep this chat."}]);
    for (id, provider) in [("ses_move", "openai"), ("ses_bound", "codex-cli")] {
        let folder = home.join("agents/sessions").join(id);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("session.json"), serde_json::to_vec(&json!({
            "formatVersion": 1, "id": id, "title": "History",
            "location": {"directory": chat}, "time": {"created":1,"updated":2},
            "model":{"providerID":provider,"id":"test"}, "metadata":{"kuvo":{"chat":chat}}
        })).unwrap()).unwrap();
        std::fs::write(folder.join("messages.json"), serde_json::to_vec(&history).unwrap()).unwrap();
    }
    kuvo_store::layout::publish(&kuvo_store::home::Home::new(home.clone()).unwrap()).unwrap();
    let (_server, _) = start(&home, None);
    let record = read_record(&home);
    let port = record["port"].as_u64().unwrap().try_into().unwrap();
    let password = record["password"].as_str().unwrap();
    assert!(get(port, password, "kuvo/info")["features"].as_array().unwrap().iter().any(|feature| feature == "sessions.move"));
    let menu = |id| get(port, password, &format!("kuvo/sessions/{id}/actions"));
    let moved = |id, directory: &Path| {
        let body = json!({"directory": directory}).to_string();
        let mut socket = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        socket.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let token = STANDARD.encode(format!("opencode:{password}"));
        write!(socket, "POST /kuvo/sessions/{id}/move HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nx-kuvo-route-version: 1\r\nx-kuvo-from: app\r\nAuthorization: Basic {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
        let mut reply = String::new();
        socket.read_to_string(&mut reply).unwrap();
        let (headers, body) = reply.split_once("\r\n\r\n").unwrap();
        (headers.split_whitespace().nth(1).unwrap().parse::<u16>().unwrap(), serde_json::from_str::<Value>(body).unwrap())
    };
    assert!(menu("ses_move")["actions"].as_array().unwrap().iter().any(|action| action["id"] == "move"));
    assert!(!menu("ses_bound")["actions"].as_array().unwrap().iter().any(|action| action["id"] == "move"));
    let denied = moved("ses_bound", &project);
    assert_eq!(denied.0, 409);
    assert_eq!(denied.1["message"], "Moving a chat into a project isn't available in sessions with this agent.");
    for invalid in [&unlisted, &removed] {
        let (status, answer) = moved("ses_move", invalid);
        assert_eq!(status, 404);
        assert_eq!(answer["message"], "That project isn't listed here.");
    }
    let (status, answer) = moved("ses_move", &project);
    assert_eq!(status, 200, "{answer}");
    assert_eq!(answer["session"], "ses_move");
    assert_eq!(answer["directory"], json!(project));
    assert_eq!(answer["info"]["location"]["directory"], json!(project));
    assert_eq!(answer["info"]["title"], "History");
    assert!(answer["info"]["metadata"]["kuvo"]["chat"].is_null());
    assert!(answer["info"]["permissions"].as_array().unwrap().iter().any(|rule|
        rule["action"] == "external_directory" && rule["resource"] == json!(extra.join("*")) && rule["effect"] == "allow"));
    let saved: Value = serde_json::from_slice(&std::fs::read(home.join("agents/sessions/ses_move/session.json")).unwrap()).unwrap();
    assert_eq!(saved["location"]["directory"], json!(project));
    let kept: Value = serde_json::from_slice(&std::fs::read(home.join("agents/sessions/ses_move/messages.json")).unwrap()).unwrap();
    assert_eq!(kept, history);
    let list = get(port, password, "kuvo/sessions/list");
    assert_eq!(list["sessions"]["ses_move"]["kind"], "project");
    assert_eq!(list["sessions"]["ses_move"]["directory"], json!(project));
    assert_eq!(list["sessions"]["ses_bound"]["kind"], "chat");
    assert!(!menu("ses_move")["actions"].as_array().unwrap().iter().any(|action| action["id"] == "move"));
    let (status, refused) = moved("ses_move", &other);
    assert_eq!(status, 409);
    assert_eq!(refused["message"], "Only an open chat of its own moves into a project.");
    // The next turn may already have started a new native thread when the
    // app retries a request whose response was lost. None of that is lost.
    let agent_file = home.join("agents/sessions/ses_move/agent.json");
    let mut agent: Value = serde_json::from_slice(&std::fs::read(&agent_file).unwrap()).unwrap();
    agent["threads"]["openai"] = json!({"state":{"native":"new"}});
    std::fs::write(&agent_file, serde_json::to_vec(&agent).unwrap()).unwrap();
    let (status, retried) = moved("ses_move", &project);
    assert_eq!(status, 200);
    assert_eq!(retried["directory"], json!(project));
    let kept: Value = serde_json::from_slice(&std::fs::read(&agent_file).unwrap()).unwrap();
    assert_eq!(kept, agent);
}
