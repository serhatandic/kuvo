//! The real box in a fresh home, sending to a capture server on this computer (never ours): it
//! sends nothing until the app has shown the first-launch note, then its events and the app's go;
//! and the note is due once, on a fresh install and on one from before the note.

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::{Child, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};

mod support;

struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Every batch sent to it, answered 202.
#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<Value>>>);

impl Capture {
    fn start() -> (Self, String) {
        let capture = Self::default();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let url = format!("http://127.0.0.1:{}/analytics/v1/batch", listener.local_addr().unwrap().port());
        let kept = capture.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let mut bytes = Vec::new();
                let mut buffer = [0u8; 8192];
                let body = loop {
                    let Ok(read) = stream.read(&mut buffer) else { break None };
                    if read == 0 {
                        break None;
                    }
                    bytes.extend_from_slice(&buffer[..read]);
                    let text = String::from_utf8_lossy(&bytes).to_string();
                    if let Some((head, body)) = text.split_once("\r\n\r\n") {
                        let length: usize = head
                            .lines()
                            .find_map(|line| line.to_ascii_lowercase().strip_prefix("content-length:").map(|n| n.trim().parse().unwrap()))
                            .unwrap_or(0);
                        if body.len() >= length {
                            break Some(body[..length].to_owned());
                        }
                    }
                };
                if let Some(body) = body {
                    kept.0.lock().unwrap().push(serde_json::from_str(&body).unwrap());
                }
                let _ = stream.write_all(b"HTTP/1.1 202 Accepted\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}");
            }
        });
        (capture, url)
    }

    fn events(&self) -> Vec<Value> {
        self.0.lock().unwrap().iter().flat_map(|batch| batch["events"].as_array().unwrap().clone()).collect()
    }
}

fn names(events: &[Value]) -> Vec<&str> {
    events.iter().map(|event| event["name"].as_str().unwrap()).collect()
}

struct Box {
    _server: Server,
    port: u16,
    password: String,
}

impl Box {
    /// The box in `home`, sending to `capture` at once (no batching wait).
    fn start(home: &Path, capture: &str) -> Self {
        let mut command = support::box_command_with(home, &home.with_file_name("user"));
        command
            .env("KUVO_TEST_ANALYTICS_URL", capture)
            .env("KUVO_TEST_ANALYTICS_BATCH_MS", "0");
        let mut server = Server(command.arg("serve").stdin(Stdio::null()).stdout(Stdio::piped()).spawn().unwrap());
        let stdout = server.0.stdout.take().unwrap();
        let (ready_line, readiness) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut line = String::new();
            let read = BufReader::new(stdout).read_line(&mut line);
            let _ = ready_line.send(read.map(|_| line));
        });
        readiness.recv_timeout(Duration::from_secs(10)).expect("serve reports readiness").unwrap();
        let record: Value = serde_json::from_slice(&std::fs::read(home.join("run/serve.json")).unwrap()).unwrap();
        let port = record["port"].as_u64().unwrap().try_into().unwrap();
        let password = record["password"].as_str().unwrap().to_owned();
        let started = Self { _server: server, port, password };
        let suggested = started.call("GET", "kuvo/folders/suggested", None).1;
        support::assert_own_user_folder(&home.with_file_name("user"), &suggested);
        started
    }

    /// A route's status and JSON answer, asked as the app.
    fn call(&self, method: &str, route: &str, body: Option<Value>) -> (u16, Value) {
        let mut socket = TcpStream::connect((Ipv4Addr::LOCALHOST, self.port)).unwrap();
        socket.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let token = STANDARD.encode(format!("opencode:{}", self.password));
        let body = body.map(|body| body.to_string()).unwrap_or_default();
        write!(
            socket,
            "{method} /{route} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nx-kuvo-route-version: 1\r\nx-kuvo-from: app\r\nAuthorization: Basic {token}\r\ncontent-type: application/json\r\ncontent-length: {length}\r\n\r\n{body}",
            port = self.port,
            length = body.len(),
        )
        .unwrap();
        let mut reply = String::new();
        socket.read_to_string(&mut reply).unwrap();
        let (headers, body) = reply.split_once("\r\n\r\n").unwrap();
        let status = headers.split(' ').nth(1).unwrap().parse().unwrap();
        (status, serde_json::from_str(body).unwrap_or(Value::Null))
    }
}

/// A release box sends to our own server whatever it's told: these run only against a development
/// build, whose sends go to the capture alone.
fn development_box() -> bool {
    let ours = cfg!(debug_assertions) && std::env::var_os("KUVO_TEST_BIN").is_none();
    if !ours {
        eprintln!("skipped: only a development build sends to a capture server instead of ours");
    }
    ours
}

fn scratch() -> (tempfile::TempDir, PathBuf) {
    let scratch = tempfile::tempdir().unwrap();
    let home = scratch.path().join("home");
    (scratch, home)
}

fn until(what: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !what() {
        assert!(Instant::now() < deadline, "timed out");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn nothing_goes_before_the_note_then_the_box_and_the_app_send() {
    if !development_box() {
        return;
    }
    let (_scratch, home) = scratch();
    let (capture, url) = Capture::start();
    let kuvo = Box::start(&home, &url);

    let (status, said) = kuvo.call("GET", "kuvo/analytics", None);
    assert_eq!(status, 200);
    assert_eq!((said["noted"].clone(), said["noteDue"].clone(), said["sending"].clone()), (json!(false), json!(true), json!(false)), "{said}");
    assert_eq!(said["why"], "notShown");
    assert!(said["list"].as_str().is_some_and(|list| list == "https://kuvo.run/privacy#usage-data"), "what's sent, for the note's link: {said}");
    assert_eq!(said["note"]["title"], "Anonymous usage data", "the note's words are the box's: {said}");
    assert_eq!(said["note"]["closesAfterMs"], 120_000);
    assert_eq!((said["note"]["keepOn"].clone(), said["note"]["turnOff"].clone()), (json!("Keep On"), json!("Turn Off")));

    // The app's events before the note are taken and dropped, as the box's own are.
    let early = json!({"events": [{"name": "update_now_shown", "properties": {}}]});
    assert_eq!(kuvo.call("POST", "kuvo/analytics/events", Some(early)).0, 202);
    assert!(!home.join("run/analytics").exists(), "nothing written before the note: no IDs, queue or log");

    // The app showed the note.
    let (status, said) = kuvo.call("PUT", "kuvo/analytics", Some(json!({"noted": true})));
    assert_eq!(status, 200);
    assert_eq!((said["noted"].clone(), said["noteDue"].clone(), said["sending"].clone()), (json!(true), json!(false), json!(true)), "{said}");

    let acted = json!({"events": [{"name": "notification_acted", "properties": {"kind": "turn_done"}}]});
    assert_eq!(kuvo.call("POST", "kuvo/analytics/events", Some(acted)).0, 202);
    until(|| names(&capture.events()).contains(&"notification_acted"));

    let events = capture.events();
    assert_eq!(names(&events)[0], "box_installed", "the first thing sent is the install, after the note");
    assert!(!names(&events).contains(&"update_now_shown"), "what came before the note never goes: {events:?}");
    let acted = events.iter().find(|event| event["name"] == "notification_acted").unwrap();
    assert_eq!(acted["properties"]["kind"], "turn_done");
    assert_eq!(acted["properties"]["surface"], "desktop");
    for event in &events {
        let properties = event["properties"].as_object().unwrap();
        kuvo_telemetry::check(event["name"].as_str().unwrap(), properties).unwrap();
    }
    assert!(home.join("run/analytics/sent.log").exists());

    // Shown once: not due again after a restart.
    drop(kuvo);
    let kuvo = Box::start(&home, &url);
    let said = kuvo.call("GET", "kuvo/analytics", None).1;
    assert_eq!((said["noted"].clone(), said["noteDue"].clone()), (json!(true), json!(false)), "{said}");
}

#[test]
fn turned_off_from_the_note_nothing_is_ever_sent() {
    if !development_box() {
        return;
    }
    let (_scratch, home) = scratch();
    let (capture, url) = Capture::start();
    let kuvo = Box::start(&home, &url);
    let said = kuvo.call("PUT", "kuvo/analytics", Some(json!({"enabled": false, "noted": true}))).1;
    assert_eq!((said["enabled"].clone(), said["noteDue"].clone(), said["sending"].clone()), (json!(false), json!(false), json!(false)), "{said}");
    let acted = json!({"events": [{"name": "notification_acted", "properties": {"kind": "ask"}}]});
    assert_eq!(kuvo.call("POST", "kuvo/analytics/events", Some(acted)).0, 202);
    // A restart reads the switch kept off, and still sends nothing.
    drop(kuvo);
    let kuvo = Box::start(&home, &url);
    let said = kuvo.call("GET", "kuvo/analytics", None).1;
    assert_eq!((said["enabled"].clone(), said["noted"].clone(), said["noteDue"].clone()), (json!(false), json!(true), json!(false)), "{said}");
    assert!(capture.events().is_empty(), "{:?}", capture.events());
    assert!(!home.join("run/analytics/identity.json").exists(), "no IDs made");
}

#[test]
fn an_install_from_before_the_note_is_due_it_once_unless_it_was_turned_off() {
    if !development_box() {
        return;
    }
    // From before the note: a home a box ran in and nothing ever said the note was shown, now
    // started again (as after an update to a version with the note).
    let (_scratch, home) = scratch();
    let (capture, url) = Capture::start();
    drop(Box::start(&home, &url));
    let kuvo = Box::start(&home, &url);
    assert_eq!(kuvo.call("GET", "kuvo/analytics", None).1["noteDue"], true, "an updated install that never saw the note is due it");
    drop(kuvo);

    // One that turned sharing off in Settings › General before the note existed isn't told it's on.
    let (_scratch, home) = scratch();
    let kuvo = Box::start(&home, &url);
    assert_eq!(kuvo.call("PUT", "kuvo/analytics", Some(json!({"enabled": false}))).0, 200);
    drop(kuvo);
    let kuvo = Box::start(&home, &url);
    let said = kuvo.call("GET", "kuvo/analytics", None).1;
    assert_eq!((said["enabled"].clone(), said["noted"].clone(), said["noteDue"].clone()), (json!(false), json!(false), json!(false)), "{said}");
    // Turned back on there: the note is due before anything is sent.
    let said = kuvo.call("PUT", "kuvo/analytics", Some(json!({"enabled": true}))).1;
    assert_eq!((said["sending"].clone(), said["noteDue"].clone()), (json!(false), json!(true)), "{said}");
    assert!(capture.events().is_empty(), "{:?}", capture.events());
}

/// The browser's visits, read into its history, go only as one number in the day's summary:
/// never which sites they were.
#[test]
fn the_browsers_visits_go_as_one_number_a_day() {
    if !development_box() {
        return;
    }
    let (_scratch, home) = scratch();
    let (capture, url) = Capture::start();
    let kuvo = Box::start(&home, &url);
    assert_eq!(kuvo.call("PUT", "kuvo/analytics", Some(json!({"noted": true}))).0, 200);
    until(|| names(&capture.events()).contains(&"box_installed"));

    let visits = [
        json!({"url": "https://docs.zq7site.com/guide?q=zq7query", "title": "zq7title", "at": 1}),
        json!({"url": "https://zq7other.co.uk/", "title": "Other", "at": 2}),
        json!({"url": "https://zq7other.co.uk/", "icon": "iVBORw0KGgo=", "at": 3}),
        json!({"url": "about:blank", "title": "Blank", "at": 4}),
    ];
    std::fs::create_dir_all(home.join("browser")).unwrap();
    std::fs::write(home.join("browser/visits.jsonl"), visits.map(|visit| format!("{visit}\n")).concat()).unwrap();
    let (status, history) = kuvo.call("GET", "kuvo/browser/history", None);
    assert_eq!((status, history["sites"].as_array().map(Vec::len)), (200, Some(2)), "{history}");
    // Read again, nothing's counted twice.
    assert_eq!(kuvo.call("GET", "kuvo/browser/history", None).0, 200);

    // The day's state is kept when something goes; a day later its summary does.
    let used = json!({"events": [{"name": "update_now_shown", "properties": {}}]});
    assert_eq!(kuvo.call("POST", "kuvo/analytics/events", Some(used)).0, 202);
    let kept = home.join("run/analytics/daily.json");
    let daily = || serde_json::from_slice::<Value>(&std::fs::read(&kept).unwrap_or_default()).unwrap_or_default();
    until(|| names(&capture.events()).contains(&"update_now_shown"));
    drop(kuvo);
    let mut day = daily();
    day["last"] = json!(1);
    std::fs::write(&kept, day.to_string()).unwrap();
    let _kuvo = Box::start(&home, &url);
    until(|| names(&capture.events()).contains(&"daily_summary"));

    let events = capture.events();
    let summary = events.iter().find(|event| event["name"] == "daily_summary").unwrap();
    assert_eq!(summary["properties"]["pages_opened"], 2, "{summary}");
    let log = std::fs::read_to_string(home.join("run/analytics/sent.log")).unwrap();
    for text in [json!(events).to_string(), log] {
        assert!(!text.contains("zq7") && !text.contains("site_visited"), "{text}");
    }
}
