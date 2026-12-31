//! Scenarios against a stand-in box on this computer: finding it by its record, the update gate,
//! the session lists and a conversation followed live, and sending what a composer sends.

mod support;

use std::time::Duration;

use kuvo_box::follow::{ConversationUpdate, ListUpdate, Timing};
use kuvo_box::messages::{Content, Message};
use kuvo_box::{BoxClient, Delivery, Draft, Error, Gate, Sent, Where};
use serde_json::{Value, json};
use support::{Answer, Seen, ServeProcess, StandInBox, app_box, current_features, held, home, mac_info, write_record};

/// No waiting between tries: each one follows from what the stand-in does.
fn at_once() -> Timing {
    Timing { retry_after: Duration::ZERO, most: Duration::ZERO, ..Timing::default() }
}

/// This Mac's box, as the app's keeper leaves it: its record in the app's folder, naming a process
/// that runs as its server.
fn this_mac(stand_in: &StandInBox) -> (tempfile::TempDir, ServeProcess, BoxClient) {
    let home = home();
    let serve = ServeProcess::start();
    write_record(&app_box(home.path()), serve.pid(), stand_in.port, &stand_in.password);
    let client = BoxClient::this_mac(home.path()).expect("this Mac's box is found");
    (home, serve, client)
}

fn session(kind: &str, directory: &str, updated: f64) -> Value {
    json!({ "kind": kind, "project": directory, "directory": directory, "created": updated - 1.0, "updated": updated })
}

#[test]
fn this_macs_box_is_found_by_its_record_and_lists_its_sessions() {
    let stand_in = StandInBox::start(|seen| match seen.route() {
        // (Held a moment first, as a box holds a request: the interim answer is skipped.)
        "kuvo/info" => Answer::Whole { status: 200, body: mac_info(current_features()), interim: true },
        "kuvo/sessions/list" => Answer::json(200, json!({
            "archivedGroups": [], "unreadSessions": [], "needsYou": [], "at": "7",
            "full": true,
            "sessions": { "ses_a": session("project", "/home/me/web", 10.0), "ses_b": session("project", "/home/me/api", 20.0), "ses_sub": { "kind": "subagent", "directory": "/home/me/web", "created": 1, "updated": 30, "parent": "ses_a" } },
            "projects": { "/home/me/web": { "shown": ["ses_a"], "total": 1, "name": "Website", "updated": 10, "asking": 0, "working": 0 }, "/home/me/api": { "shown": ["ses_b"], "total": 1, "updated": 20, "asking": 0, "working": 0 } }
        })),
        _ => Answer::json(404, json!({"message": "Not found."})),
    });
    let (_home, _serve, client) = this_mac(&stand_in);

    let info = client.connect().expect("kuvo/info");
    assert_eq!(info.name, "Stand-in Mac");
    assert!(info.is_mac());
    assert_eq!(client.gate(), Gate::Open);

    let line = client.session_list(None).expect("the list");
    let mut listing = kuvo_box::Listing::new();
    listing.take(line);
    let sidebar = listing.sidebar();
    let projects: Vec<(&str, &str)> = sidebar.projects.iter().map(|group| (group.directory.as_str(), group.name.as_str())).collect();
    assert_eq!(projects, vec![("/home/me/api", "api"), ("/home/me/web", "Website")]);
    assert_eq!(sidebar.projects[1].sessions, vec!["ses_a"]);

    // As the app is to its own box: its password, and who's asking.
    let seen = stand_in.seen();
    assert_eq!(seen.iter().map(|seen| seen.route()).collect::<Vec<_>>(), vec!["kuvo/info", "kuvo/sessions/list"]);
    assert!(seen.iter().all(|seen| seen.headers.get("x-kuvo-from").map(String::as_str) == Some("app")));
    assert!(seen.iter().all(|seen| seen.headers.get("x-kuvo-route-version").map(String::as_str) == Some("1")));
}

#[test]
fn a_record_naming_another_process_is_never_sent_the_password() {
    let stand_in = StandInBox::start(|_| Answer::json(200, mac_info(current_features())));
    let home = home();
    // A record a crash left: its pid is now some other process (this test's own).
    write_record(&app_box(home.path()), std::process::id(), stand_in.port, &stand_in.password);
    match BoxClient::this_mac(home.path()) {
        Err(Error::NotRunning(_)) => {}
        Err(other) => panic!("not running, not {other:?}"),
        Ok(_) => panic!("a record naming another process was taken"),
    }
    // No record at all, the same.
    let empty = support::home();
    std::fs::create_dir_all(app_box(empty.path())).unwrap();
    assert!(matches!(BoxClient::this_mac(empty.path()), Err(Error::NotRunning(_))));
    assert!(stand_in.seen().is_empty(), "nothing reached the port");
}

// Only macOS moved from the app bundle’s Application Support folder to a separate home.
#[cfg(target_os = "macos")]
#[test]
fn this_macs_box_in_a_home_of_its_own_is_the_one_used() {
    let moved = StandInBox::start(|_| Answer::json(200, mac_info(current_features())));
    let old = StandInBox::start(|_| Answer::json(200, mac_info(current_features())));
    let home = home();
    let serve = ServeProcess::start();
    // The app's folder still has a record; the box moved out and says it's this Mac's.
    write_record(&app_box(home.path()), serve.pid(), old.port, &old.password);
    let own = home.path().join(".kuvo-code");
    std::fs::create_dir_all(own.join("box")).unwrap();
    std::fs::write(own.join("box/kind"), "mac\n").unwrap();
    write_record(&own, serve.pid(), moved.port, &moved.password);

    BoxClient::this_mac(home.path()).unwrap().connect().unwrap();
    assert_eq!(moved.seen().len(), 1);
    assert!(old.seen().is_empty());

    // A machine's box in that home isn't this Mac's own.
    std::fs::write(own.join("box/kind"), "machine\n").unwrap();
    BoxClient::this_mac(home.path()).unwrap().connect().unwrap();
    assert_eq!(old.seen().len(), 1);
}

/// A box that says it's held for this client (its `compatibility`) is held as it says, never by
/// this client's own reading of its features; what it's asked still goes to it.
#[test]
fn a_box_held_as_it_says_is_still_asked_until_it_updates() {
    let stand_in = StandInBox::start(|seen| match seen.route() {
        "kuvo/info" => Answer::json(200, held(mac_info(json!(["sessions.list", "git.status"])), &["typed"])),
        _ => Answer::json(200, json!({ "data": [] })),
    });
    let (_home, _serve, client) = this_mac(&stand_in);

    // Its first request reads what it is first, then goes to it.
    assert!(client.messages("ses_1", Where::Engine, 10).is_ok());
    assert_eq!(client.gate(), Gate::Held { missing: vec!["typed".into()] });
    let _ = client.messages("ses_1", Where::Engine, 10);
    assert_eq!(stand_in.seen_routes().len(), 3, "{:?}", stand_in.seen_routes());
    assert_eq!(stand_in.seen_routes()[..2], ["GET kuvo/info", "GET api/session/ses_1/message?limit=10&order=desc"]);

    // Updated, it's let go once it's read again.
    stand_in.answer(|seen| match seen.route() {
        "kuvo/info" => Answer::json(200, mac_info(current_features())),
        _ => Answer::json(200, json!({ "data": [] })),
    });
    client.connect().unwrap();
    assert_eq!(client.gate(), Gate::Open);
    assert!(client.messages("ses_1", Where::Engine, 10).is_ok());

    // One that answers no kuvo/info at all is held.
    stand_in.answer(|_| Answer::json(404, json!({"message": "Not found."})));
    assert!(matches!(client.connect(), Err(Error::NeedsUpdating { .. })));
    assert!(client.gate().is_held());
}

#[test]
fn the_session_list_follows_the_box_and_resumes_where_it_was() {
    let stand_in = StandInBox::start(|seen| match seen.route() {
        "kuvo/info" => Answer::json(200, mac_info(current_features())),
        _ => Answer::json(500, json!({"message": "Not available."})),
    });
    let first = stand_in.stream_for("kuvo/sessions/list/events");
    let second = stand_in.stream_for("kuvo/sessions/list/events");
    let (_home, _serve, client) = this_mac(&stand_in);
    let follow = client.follow_sessions(at_once());

    let projects = json!({ "/home/me/web": { "shown": ["ses_b", "ses_a"], "total": 2, "updated": 20, "asking": 0, "working": 0 } });
    first.send(json!({ "archivedGroups": [], "unreadSessions": [], "needsYou": [], "at": "1", "full": true, "sessions": { "ses_a": session("project", "/home/me/web", 10.0), "ses_b": session("project", "/home/me/web", 20.0) }, "projects": projects }).to_string()).unwrap();
    let ListUpdate::Listing(listing) = follow.next_blocking().unwrap() else { panic!("the list") };
    assert_eq!(listing.sidebar().projects[0].sessions, vec!["ses_b", "ses_a"]);

    // A change: one renamed and moved to the top, one deleted.
    let mut renamed = session("project", "/home/me/web", 30.0);
    renamed["title"] = json!("Renamed");
    let projects = json!({ "/home/me/web": { "shown": ["ses_a"], "total": 1, "updated": 30, "asking": 0, "working": 0 } });
    first.send(json!({ "archivedGroups": [], "unreadSessions": [], "needsYou": [], "at": "2", "sessions": { "ses_a": renamed }, "gone": ["ses_b"], "projects": projects }).to_string()).unwrap();
    let ListUpdate::Listing(listing) = follow.next_blocking().unwrap() else { panic!("the change") };
    assert_eq!(listing.sidebar().projects[0].sessions, vec!["ses_a"]);
    assert_eq!(listing.facts("ses_a").unwrap().title.as_deref(), Some("Renamed"));

    // The list's own stream ends: the box opens it again, and the line goes on.
    drop(first);
    second.send(json!({ "archivedGroups": [], "unreadSessions": [], "needsYou": [], "at": "3", "sessions": { "ses_c": { "kind": "chat", "directory": "/home/me/.kuvo-code/chats", "created": 1, "updated": 40 } }, "projects": projects }).to_string()).unwrap();
    let ListUpdate::Listing(listing) = follow.next_blocking().unwrap() else { panic!("the list again") };
    assert_eq!(listing.sidebar().chats, vec!["ses_c"]);
    assert_eq!(listing.sidebar().projects[0].sessions, vec!["ses_a"]);
    let opened: Vec<String> = stand_in.seen().iter().filter(|seen| seen.route() == "kuvo/sessions/list/events").map(|seen| seen.path.clone()).collect();
    assert_eq!(opened, vec!["kuvo/sessions/list/events", "kuvo/sessions/list/events"]);

    // Stopped, it says nothing more and closes what it had open.
    follow.stop();
    drop(second);
    assert!(follow.next_blocking().is_none());
}

#[test]
fn a_list_the_box_cant_read_yet_waits() {
    let stand_in = StandInBox::start(|seen| match seen.route() {
        "kuvo/info" => Answer::json(200, mac_info(current_features())),
        _ => Answer::json(503, json!({ "message": "The engine isn't answering yet." })),
    });
    let (_home, _serve, client) = this_mac(&stand_in);
    let follow = client.follow_sessions(at_once());
    assert_eq!(follow.next_blocking(), Some(ListUpdate::Waiting("The engine isn't answering yet.".into())));
}

fn user(id: &str, text: &str, at: f64) -> Value {
    json!({ "type": "user", "id": id, "time": { "created": at }, "text": text })
}

fn assistant(id: &str, text: &str, at: f64) -> Value {
    json!({ "type": "assistant", "id": id, "time": { "created": at, "completed": at + 1.0 }, "agent": "build", "model": { "providerID": "p", "id": "m" }, "content": [{ "type": "text", "text": text }], "finish": "stop" })
}

fn event(kind: &str, session: &str, data: Value) -> String {
    let mut data = data;
    data["sessionID"] = json!(session);
    json!({ "id": "evt", "type": kind, "created": 5, "data": data }).to_string()
}

/// The words of the conversation's last step, if it's a step.
fn last_words(update: &ConversationUpdate) -> Option<String> {
    let ConversationUpdate::Conversation(conversation) = update else { return None };
    match conversation.messages.last()? {
        Message::Assistant(step) => Some(step.content.iter().filter_map(|content| if let Content::Text(text) = content { Some(text.as_str()) } else { None }).collect()),
        _ => None,
    }
}

/// The time a request to another computer takes there and back, through the relay, in these
/// scenarios (as #5295 measured opening a conversation: 100 ms).
const TRIP: Duration = Duration::from_millis(100);

/// A message sent from the phone, as its words reach the agent.
const PHONED: &str = "Hello\n\n<from-phone>\nThe user sent this from Kuvo Code on their iPhone.\n</from-phone>";

// A box from before `sessions.open` (or one that doesn't say it): a conversation on another
// computer still opens, as it did, where it is asked first, then where it runs and its page there.
// Each of those is a trip there; the time to its first showing is said for comparison.
#[test]
fn a_conversation_opens_from_another_computer() {
    let computer = "a".repeat(43);
    let base = format!("kuvo/peer-session/{computer}/ses_codex");
    let peer = base.clone();
    let stand_in = StandInBox::start(move |seen| {
        let route = seen.route();
        if route == format!("{peer}/location") {
            std::thread::sleep(TRIP);
            return Answer::json(200, json!({ "place": "agents", "running": false }));
        }
        if route == format!("{peer}/messages") {
            std::thread::sleep(TRIP);
            return Answer::json(200, json!({ "data": [assistant("msg_remote", "From the Mini.", 2.0)] }));
        }
        match route {
            "kuvo/info" => Answer::json(200, mac_info(current_features())),
            "kuvo/sessions/ses_codex/location" => Answer::json(200, json!({
                "on": { "id": computer, "name": "Mini", "away": false, "actions": ["open", "manage"] }
            })),
            _ => Answer::json(404, json!({"message": "Not found."})),
        }
    });
    let _events = stand_in.stream_for(&format!("{base}/events"));
    let (_home, _serve, client) = this_mac(&stand_in);
    client.connect().unwrap();
    let began = std::time::Instant::now();
    let follow = client.follow_conversation("ses_codex", at_once());
    let update = follow.next_blocking().unwrap();
    eprintln!("Opened from a box before sessions.open, at {} ms a trip: shown in {} ms.", TRIP.as_millis(), began.elapsed().as_millis());
    assert_eq!(last_words(&update).as_deref(), Some("From the Mini."), "{update:?}");
    assert!(matches!(update, ConversationUpdate::Conversation(chat) if chat.place == Where::Agents));
    assert!(!stand_in.seen_routes().iter().any(|route| route.contains("/open")), "a box that doesn't say it opens in one answer isn't asked to");
}

// A conversation on another computer opens in one trip there: its box says where it is, whether
// it runs, its newest page and the parts of your messages in one answer, and it's shown from that.
// No other trip there comes first: one asked before it showed waits until it has (or the run ends).
// Read again from then on, it's asked the same way, never where it runs and its page one by one.
#[test]
fn a_conversation_on_another_computer_opens_in_one_trip() {
    use std::sync::{Arc, Condvar, Mutex};
    let computer = "a".repeat(43);
    let base = format!("kuvo/peer-session/{computer}/ses_codex");
    // Whether it's been shown: until then, a second trip there waits.
    let shown = Arc::new((Mutex::new(false), Condvar::new()));
    let trips = Arc::new(Mutex::new(0));
    let (gate, counted) = (shown.clone(), trips.clone());
    let stand_in = StandInBox::start(move |seen| {
        let route = seen.route();
        if route == "kuvo/sessions/ses_codex/open" || route.starts_with("kuvo/peer-session/") && !route.ends_with("/events") {
            let first = {
                let mut trips = counted.lock().unwrap();
                *trips += 1;
                *trips == 1
            };
            if !first {
                let (shown, told) = &*gate;
                drop(told.wait_while(shown.lock().unwrap(), |shown| !*shown).unwrap());
            }
            std::thread::sleep(TRIP);
        }
        match route {
            "kuvo/info" => Answer::json(200, mac_info(json!([current_features().as_array().unwrap().clone(), vec![json!("sessions.open")]].concat()))),
            "kuvo/sessions/ses_codex/open" => {
                assert!(seen.path == "kuvo/sessions/ses_codex/open?limit=100&since=&takes=1" || seen.path == format!("kuvo/sessions/ses_codex/open?limit=100&since=&takes=1&computer={computer}"));
                Answer::json(200, json!({
                    "on": { "id": computer, "name": "Mini", "away": false, "actions": ["open", "manage"] },
                    "workingTitle": "Working…", "place": "agents", "running": true, "cursor": {},
                    "data": [assistant("msg_remote", "From the Mini.", 2.0), user("msg_phone", PHONED, 1.0)],
                    "parts": [{ "id": "msg_phone", "text": PHONED, "parts": { "words": "Hello", "phone": true } }],
                }))
            }
            _ => Answer::json(404, json!({"message": "Not found."})),
        }
    });
    let _events = stand_in.stream_for(&format!("{base}/events"));
    let (_home, _serve, client) = this_mac(&stand_in);
    client.connect().unwrap();
    let guard = guard("it wasn't shown until a second trip to its computer");
    let began = std::time::Instant::now();
    let follow = client.follow_conversation("ses_codex", at_once());
    let update = follow.next_blocking().unwrap();
    eprintln!("Opened in one answer, at {} ms a trip: shown in {} ms.", TRIP.as_millis(), began.elapsed().as_millis());
    *shown.0.lock().unwrap() = true;
    shown.1.notify_all();
    let ConversationUpdate::Conversation(chat) = update else { panic!("the conversation, at once: {update:?}") };
    assert_eq!(last_words(&ConversationUpdate::Conversation(chat.clone())).as_deref(), Some("From the Mini."));
    assert_eq!((chat.place, chat.running), (Where::Agents, true));
    // Your message as its box read it: its words, sent from the phone, without asking again.
    let Some(Message::User(phoned)) = chat.messages.first() else { panic!("your message first: {:?}", chat.messages) };
    assert_eq!((phoned.parts().words.as_str(), phoned.parts().phone), ("Hello", true));

    // Read again (as its events are watched), in one answer too: shown once that read is done,
    // whatever it asked.
    follow.next_blocking().unwrap();
    drop(guard);
    assert_eq!(*trips.lock().unwrap(), 2);
    let asked: Vec<_> = stand_in.seen().into_iter().map(|seen| seen.route().to_owned()).filter(|route| route.contains("ses_codex") && !route.ends_with("/events")).collect();
    assert!(asked.iter().all(|route| route == "kuvo/sessions/ses_codex/open"), "{asked:?}");
}

// Its computer away, the one answer is the last copy its nearest box kept, with `away`: that's
// shown meanwhile, saying so, and it's opened again until its computer answers.
#[test]
fn a_conversation_on_a_computer_thats_away_opens_at_its_last_copy() {
    let computer = "a".repeat(43);
    let opened = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let asked = opened.clone();
    let given = std::sync::Mutex::new(kuvo_wire::page::Given::default());
    let stand_in = StandInBox::start(move |seen| match seen.route() {
        "kuvo/info" => Answer::json(200, mac_info(json!([current_features().as_array().unwrap().clone(), vec![json!("sessions.open")]].concat()))),
        "kuvo/sessions/ses_codex/open" => {
            asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let mut answer = json!({
                "workingTitle": "Working…",
                "on": { "id": computer, "name": "Mini", "away": true, "actions": [] },
                "data": [assistant("msg_kept", "Kept from before.", 2.0)],
                "away": { "computer": { "id": computer, "name": "Mini" }, "lastSeen": 1.0 },
                "parts": [],
            });
            given.lock().unwrap().answer(&mut answer, "ses_codex", had_by(seen));
            Answer::json(200, answer)
        }
        _ => Answer::json(404, json!({"message": "Not found."})),
    });
    let (_home, _serve, client) = this_mac(&stand_in);
    let follow = client.follow_conversation("ses_codex", at_once());
    let update = follow.next_blocking().unwrap();
    assert_eq!(last_words(&update).as_deref(), Some("Kept from before."), "{update:?}");
    let ConversationUpdate::Conversation(chat) = update else { unreachable!() };
    assert_eq!(chat.away.map(|away| away.computer.name).as_deref(), Some("Mini"));
    assert!(!chat.running);
    // Opened again, as its computer may answer now.
    while opened.load(std::sync::atomic::Ordering::SeqCst) < 4 {
        assert_eq!(last_words(&follow.next_blocking().unwrap()).as_deref(), Some("Kept from before."));
    }
    assert!(stand_in.seen_routes().iter().all(|route| !route.contains("peer-session")), "{:?}", stand_in.seen_routes());
    // Only the first time whole: after that its box is told which page is here already.
    let had = pages_had(&stand_in);
    assert!(had[0].is_empty() && !had[1].is_empty() && had[1..].iter().all(|page| *page == had[1]), "{had:?}");
}

// The app only reaches the owner through its nearest computer. The first copy has the parts
// of an older phone message. Later copies name the rows they have in common with it.
#[test]
fn a_computer_coming_back_keeps_the_parts_of_unchanged_messages() {
    let computer = "a".repeat(43);
    let events = format!("kuvo/peer-session/{computer}/ses_codex/events");
    let given = std::sync::Mutex::new(kuvo_wire::page::Given::default());
    let reads = std::sync::atomic::AtomicUsize::new(0);
    let stand_in = StandInBox::start(move |seen| match seen.route() {
        "kuvo/info" => Answer::json(200, mac_info(json!([current_features().as_array().unwrap().clone(), vec![json!("sessions.open")]].concat()))),
        "kuvo/sessions/ses_codex/open" => {
            let n = reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let away = n < 2;
            let mut answer = json!({
                "workingTitle": "Working…",
                "on": { "id": computer, "name": "Mini", "away": away, "actions": ["open"] },
                "data": [user("msg_edit", if away { PHONED } else { "Edited" }, 2.0), user("msg_phone", PHONED, 1.0)],
                "parts": [],
            });
            // This row disappears from the saved page. On its return the parts lookup is
            // unavailable, so it must fall back to its text, as any new message would.
            if n != 1 {
                answer["data"].as_array_mut().unwrap().push(user("msg_back", PHONED, 0.5));
            }
            if away {
                answer["away"] = json!({ "computer": { "id": computer, "name": "Mini" }, "lastSeen": 1.0 });
            } else {
                answer["place"] = json!("agents");
                answer["running"] = json!(false);
            }
            given.lock().unwrap().answer(&mut answer, "ses_codex", had_by(seen));
            if n == 0 {
                answer["parts"] = json!(["msg_phone", "msg_edit", "msg_back"].map(|id| json!({
                    "id": id, "text": PHONED, "parts": { "words": "Hello", "phone": true }
                })));
            }
            Answer::json(200, answer)
        }
        _ => Answer::json(404, json!({"message": "Not found."})),
    });
    let _events = stand_in.stream_for(&events);
    let (_home, _serve, client) = this_mac(&stand_in);
    client.connect().unwrap();
    let _guard = guard("the conversation didn't come back");
    let follow = client.follow_conversation("ses_codex", at_once());
    loop {
        let ConversationUpdate::Conversation(chat) = follow.next_blocking().unwrap() else { panic!("the conversation") };
        if chat.away.is_some() {
            continue;
        }
        let [Message::User(back), Message::User(phone), Message::User(edited)] = chat.messages.as_slice() else { panic!("the three messages") };
        assert_eq!((phone.parts().words.as_str(), phone.parts().phone), ("Hello", true));
        assert_eq!((edited.parts().words.as_str(), edited.parts().phone), ("Edited", false));
        assert_eq!((back.parts().words.as_str(), back.parts().phone), (PHONED, false));
        break;
    }
    assert!(pages_had(&stand_in)[1..].iter().all(|page| !page.is_empty()));
}

/// The page a read of a conversation says it has.
fn had_by(seen: &Seen) -> &str {
    seen.path.split("since=").nth(1).unwrap_or_default().split('&').next().unwrap_or_default()
}

/// The page each opening of a conversation said it had, in order.
fn pages_had(stand_in: &StandInBox) -> Vec<String> {
    stand_in.seen().iter().filter(|seen| seen.route().ends_with("/open")).map(|seen| had_by(seen).to_owned()).collect()
}

// What changed put together wrong is told by the page's name: it's read whole at once, and never
// shown.
#[test]
fn a_page_that_comes_together_wrong_is_read_whole_and_shown_right() {
    let given = std::sync::Mutex::new(kuvo_wire::page::Given::default());
    let stand_in = StandInBox::start(move |seen| match seen.route() {
        "kuvo/info" => Answer::json(200, mac_info(json!([current_features().as_array().unwrap().clone(), vec![json!("sessions.open")]].concat()))),
        "kuvo/sessions/ses_codex/open" => {
            let mut answer = json!({
                "workingTitle": "Working…", "place": "agents", "running": true, "cursor": {}, "parts": [],
                "data": [assistant("msg_2", "Then this.", 2.0), assistant("msg_1", "First this.", 1.0)],
            });
            given.lock().unwrap().answer(&mut answer, "ses_codex", had_by(seen));
            if answer.get("since").is_some() {
                assert_eq!(answer["data"], json!([[0, 1]]));
                answer["data"] = json!([[1, 1], [0, 0]]);
            }
            Answer::json(200, answer)
        }
        _ => Answer::json(404, json!({"message": "Not found."})),
    });
    let _events = stand_in.stream_for(&Where::Agents.events_route());
    let (_home, _serve, client) = this_mac(&stand_in);
    client.connect().unwrap();
    let _guard = guard("the conversation wasn't read again");
    let follow = client.follow_conversation("ses_codex", at_once());
    // As it opens, then as it's read again once its events are watched.
    for _ in 0..2 {
        let ConversationUpdate::Conversation(chat) = follow.next_blocking().unwrap() else { panic!("the conversation") };
        assert_eq!(chat.messages.iter().map(Message::id).collect::<Vec<_>>(), ["msg_1", "msg_2"]);
    }
    let had = pages_had(&stand_in);
    assert!(had.len() >= 3 && had[0].is_empty() && !had[1].is_empty() && had[2].is_empty(), "{had:?}");
}

/// Ends the run, saying `what`, unless it's dropped within a minute: a guard against a follow that
/// would wait for good, not a clock the test leans on.
fn guard(what: &'static str) -> std::sync::mpsc::Sender<()> {
    let (done, guard) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        if guard.recv_timeout(Duration::from_secs(60)) == Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
            eprintln!("{what}: the test stops here");
            std::process::exit(101);
        }
    });
    done
}

#[test]
fn a_missed_turn_end_is_repaired_while_four_started_sessions_are_still_busy() {
    use std::sync::{Arc, atomic::{AtomicBool, Ordering}};
    let _guard = guard("the runtime ended but the lead stayed busy");
    let running = Arc::new(AtomicBool::new(true));
    let live = running.clone();
    let stand_in = StandInBox::start(move |seen| match seen.route() {
        "kuvo/info" => Answer::json(200, mac_info(current_features())),
        "kuvo/sessions/ses_lead/location" => Answer::json(200, json!({"place":"agents","running":true})),
        "kuvo/agents/api/session/active" => {
            let mut active = json!({"ses_a":{}, "ses_b":{}, "ses_c":{}, "ses_d":{}});
            if live.load(Ordering::SeqCst) {
                active["ses_lead"] = json!({});
            }
            Answer::json(200, json!({"data":active}))
        }
        "kuvo/agents/api/session/ses_lead/message" =>
            Answer::json(200, json!({"data":[assistant("msg_1", "Handed on.", 1.0)],"cursor":{}})),
        _ => Answer::json(404, json!({"message":"Not found."})),
    });
    let events = stand_in.stream_for(&Where::Agents.events_route());
    let (_home, _serve, client) = this_mac(&stand_in);
    let chat = client.follow_conversation("ses_lead", at_once());
    let ConversationUpdate::Conversation(first) = chat.next_blocking().unwrap() else { panic!("the lead") };
    assert!(first.running);
    running.store(false, Ordering::SeqCst);
    events.send(json!({"type":"server.heartbeat","data":{}}).to_string()).unwrap();
    loop {
        let ConversationUpdate::Conversation(now) = chat.next_blocking().unwrap() else { panic!("the lead") };
        if !now.running {
            assert_eq!(now.messages.len(), 1);
            break;
        }
    }
}

#[test]
fn a_conversation_streams_its_words_and_is_read_again_as_steps_end() {
    let stored = std::sync::Arc::new(std::sync::Mutex::new(json!([user("msg_1", "Hi", 1.0)])));
    let messages = stored.clone();
    let stand_in = StandInBox::start(move |seen| match seen.route() {
        "kuvo/info" => Answer::json(200, mac_info(current_features())),
        "kuvo/sessions/ses_1/location" => Answer::json(200, json!({ "place": "engine", "running": false })),
        // Newest first, as asked.
        "api/session/ses_1/message" => {
            let mut newest: Vec<Value> = messages.lock().unwrap().as_array().unwrap().clone();
            newest.reverse();
            Answer::json(200, json!({ "data": newest, "cursor": {} }))
        }
        _ => Answer::json(404, json!({"message": "Not found."})),
    });
    let events = stand_in.stream_for("api/event");
    let (_home, _serve, client) = this_mac(&stand_in);
    let follow = client.follow_conversation("ses_1", at_once());

    // Read once it listens.
    let ConversationUpdate::Conversation(read) = follow.next_blocking().unwrap() else { panic!("the messages") };
    assert_eq!(read.place, Where::Engine);
    assert!(matches!(&read.messages[..], [Message::User(user)] if user.text == "Hi"));

    // A step streams its words as they come; another conversation's events change nothing.
    events.send(event("session.execution.started", "ses_1", json!({}))).unwrap();
    events.send(event("session.step.started", "ses_1", json!({ "assistantMessageID": "msg_2", "agent": "build" }))).unwrap();
    events.send(event("session.text.delta", "ses_other", json!({ "assistantMessageID": "msg_9", "delta": "no" }))).unwrap();
    events.send(event("session.text.started", "ses_1", json!({ "assistantMessageID": "msg_2", "ordinal": 0 }))).unwrap();
    events.send(event("session.text.delta", "ses_1", json!({ "assistantMessageID": "msg_2", "ordinal": 0, "delta": "Hel" }))).unwrap();
    events.send(event("session.text.delta", "ses_1", json!({ "assistantMessageID": "msg_2", "ordinal": 0, "delta": "lo" }))).unwrap();
    let mut words = Vec::new();
    while words.last().map(String::as_str) != Some("Hello") {
        let update = follow.next_blocking().unwrap();
        if let ConversationUpdate::Conversation(conversation) = &update {
            assert!(conversation.running);
        }
        words.extend(last_words(&update));
    }
    // (Only the latest is handed on: some of these may have gone by unseen, never out of order.)
    assert!(words.windows(2).all(|pair| pair[1].starts_with(&pair[0])), "{words:?}");

    // The step ends: what the engine kept is read again, whole.
    *stored.lock().unwrap() = json!([user("msg_1", "Hi", 1.0), assistant("msg_2", "Hello there.", 2.0)]);
    events.send(event("session.step.ended", "ses_1", json!({ "assistantMessageID": "msg_2", "finish": "stop" }))).unwrap();
    loop {
        let update = follow.next_blocking().unwrap();
        if last_words(&update).as_deref() == Some("Hello there.") {
            break;
        }
    }
    // A turn's end is the end of the run.
    events.send(event("session.execution.succeeded", "ses_1", json!({}))).unwrap();
    loop {
        if let ConversationUpdate::Conversation(conversation) = follow.next_blocking().unwrap()
            && !conversation.running
        {
            break;
        }
    }
    drop(follow);
}

// Opened again, a conversation shows what it showed last at once, as its box is read again: a long
// one on a busy or far computer isn't "Loading the conversation…" each time it's opened. What its
// box says then goes on from it: a row changed since is drawn again, as changed.
#[test]
fn a_conversation_opened_again_shows_what_it_showed_at_once_as_its_box_is_read_again() {
    use std::sync::{Arc, Condvar, Mutex};
    // Whether its box answers a read of its messages now; one asked meanwhile waits.
    let open = Arc::new((Mutex::new(true), Condvar::new()));
    let stored = Arc::new(Mutex::new(json!([assistant("msg_2", "Hello there.", 2.0), user("msg_1", "Hi", 1.0)])));
    let (gate, messages) = (open.clone(), stored.clone());
    let stand_in = StandInBox::start(move |seen| match seen.route() {
        "kuvo/info" => Answer::json(200, mac_info(current_features())),
        "kuvo/sessions/ses_1/location" => Answer::json(200, json!({ "place": "engine", "running": false })),
        "api/session/ses_1/message" => {
            let (answers, opened) = &*gate;
            drop(opened.wait_while(answers.lock().unwrap(), |answers| !*answers).unwrap());
            Answer::json(200, json!({ "data": messages.lock().unwrap().clone(), "cursor": {} }))
        }
        _ => Answer::json(404, json!({"message": "Not found."})),
    });
    let _events = stand_in.stream_for("api/event");
    let (_home, _serve, client) = this_mac(&stand_in);
    let first = client.follow_conversation("ses_1", at_once());
    assert_eq!(last_words(&first.next_blocking().unwrap()).as_deref(), Some("Hello there."));
    drop(first);

    // Its box slow to answer now: what it showed comes first, at once. (Its events are followed
    // again, as a box answers every follow of them: one left unanswered would be refused, and that
    // refusal, coming after the read, would be the last thing said.)
    *open.0.lock().unwrap() = false;
    let _events_again = stand_in.stream_for("api/event");
    let again = client.follow_conversation("ses_1", at_once());
    // (A guard, not a clock the test leans on: a follow that shows nothing until its box answers
    // would leave it waiting for good, so the run ends, saying so.)
    let (shown_now, guard) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        if guard.recv_timeout(Duration::from_secs(60)) == Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
            eprintln!("nothing was shown until its box answered: the test stops here");
            std::process::exit(101);
        }
    });
    let ConversationUpdate::Conversation(shown) = again.next_blocking().unwrap() else { panic!("what it showed, at once") };
    drop(shown_now);
    assert_eq!(shown.messages.iter().map(Message::id).collect::<Vec<_>>(), ["msg_1", "msg_2"]);
    let before = shown.revision("msg_2");

    // Its box answers, with what changed since: that goes on from it.
    *stored.lock().unwrap() = json!([assistant("msg_3", "And more.", 3.0), assistant("msg_2", "Hello there, again.", 2.0), user("msg_1", "Hi", 1.0)]);
    *open.0.lock().unwrap() = true;
    open.1.notify_all();
    // (The same guard: a follow that never says what its box answered ends the run, saying so.)
    let (answered, guard) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        if guard.recv_timeout(Duration::from_secs(60)) == Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
            eprintln!("what its box answered was never shown: the test stops here");
            std::process::exit(101);
        }
    });
    let now = (0..20)
        .find_map(|_| match again.next_blocking().unwrap() {
            ConversationUpdate::Conversation(now) if now.messages.len() == 3 => Some(now),
            ConversationUpdate::Conversation(_) => None,
            other => panic!("only the conversation is said, not {other:?}"),
        })
        .expect("what its box says now");
    drop(answered);
    assert_eq!(now.messages.iter().map(Message::id).collect::<Vec<_>>(), ["msg_1", "msg_2", "msg_3"]);
    assert!(now.revision("msg_2") > before, "a row changed since is drawn again");
}

#[test]
fn a_running_conversation_keeps_delivery_and_live_steps_across_reconnect() {
    use kuvo_box::follow::Followed;
    use std::sync::{Arc, Mutex};

    for place in [Where::Agents, Where::Engine] {
        let queued = |first: usize| json!({ "paused": false, "bar": { "idle": {}, "running": {} }, "held": [], "items": (first..=3).map(|n| json!({
            "id": format!("msg_user_{n}"), "words": format!("message {n}"), "on": "engine", "delivery": "steer", "held": false, "files": [], "from": null,
        })).collect::<Vec<_>>() });
        let session = "ses_live";
        let stored = Arc::new(Mutex::new(vec![user("msg_start", "Start", 0.0)]));
        let messages = stored.clone();
        let stand_in = StandInBox::start(move |seen| {
            let route = seen.route();
            if route == "kuvo/info" {
                Answer::json(200, mac_info(current_features()))
            } else if route == "kuvo/sessions/ses_live/location" {
                let side = if place == Where::Engine { "engine" } else { "agents" };
                Answer::json(200, json!({ "place": side, "running": true }))
            } else if route == place.session_route("active", "") {
                Answer::json(200, json!({ "data": { (session): {} } }))
            } else if route == place.session_route(session, "/message") {
                let messages = messages.lock().unwrap();
                let skip = if seen.path.contains("cursor=older") { 100 } else { 0 };
                let page: Vec<Value> = messages.iter().rev().skip(skip).take(100).cloned().collect();
                let next = (messages.len() > skip + 100).then_some("older");
                Answer::json(200, json!({ "data": page, "cursor": next.map_or_else(|| json!({}), |next| json!({"next": next})) }))
            } else {
                Answer::json(404, json!({"message": "Not found."}))
            }
        });
        let event_route = place.events_route();
        let queue_route = format!("kuvo/sessions/{session}/queue/events");
        let mut events = stand_in.stream_for(&event_route);
        let mut queues = stand_in.stream_for(&queue_route);
        let (_home, _serve, client) = this_mac(&stand_in);
        let chat = client.follow_conversation(session, at_once());
        let queue = client.follow_queue(session);
        let expected = |first: usize| (first..=3).map(|n| format!("msg_user_{n}")).collect::<Vec<_>>();
        let check_queue = |first| {
            let Followed::Now(snapshot) = queue.next_blocking().unwrap() else { panic!("queue snapshot") };
            assert_eq!(snapshot.items.unwrap().into_iter().map(|item| item.id).collect::<Vec<_>>(), expected(first));
        };
        let next_chat = || loop {
            if let ConversationUpdate::Conversation(shown) = chat.next_blocking().unwrap() {
                assert!(shown.running);
                return shown;
            }
        };
        queues.send(queued(1).to_string()).unwrap();
        check_queue(1);
        assert_eq!(next_chat().messages[0].id(), "msg_start");

        for n in 1..=3 {
            let id = format!("msg_user_{n}");
            let step = format!("msg_step_{n}");
            let words = format!("reply {n}");
            stored.lock().unwrap().push(user(&id, &format!("message {n}"), f64::from(n) * 2.0));
            let fire = |kind: &str, body: Value| events.send(event(kind, session, body)).unwrap();
            fire("session.inbox.delivered", json!({ "inboxID": id }));
            queues.send(queued(n as usize + 1).to_string()).unwrap();
            check_queue(n as usize + 1);
            loop {
                if next_chat().messages.last().unwrap().id() == id {
                    break;
                }
            }

            // These parts must reach the client while the box still has only the user row on its
            // paged endpoint. The following text delta is the witness for prior tool input events.
            fire("session.step.started", json!({ "assistantMessageID": step }));
            fire("session.tool.input.started", json!({ "assistantMessageID": step, "id": "call", "name": "shell" }));
            fire("session.tool.input.delta", json!({ "assistantMessageID": step, "id": "call", "delta": "{\"command\":", "at": 0 }));
            fire("session.text.started", json!({ "assistantMessageID": step, "ordinal": 0 }));
            fire("session.text.delta", json!({ "assistantMessageID": step, "ordinal": 0, "delta": words, "at": 0 }));
            let shown = loop {
                let shown = next_chat();
                if last_words(&ConversationUpdate::Conversation(shown.clone())).as_deref() == Some(words.as_str()) {
                    break shown;
                }
            };
            let Some(Message::Assistant(live)) = shown.messages.last() else { panic!("streamed step") };
            assert_eq!(live.id, step);
            assert!(matches!(&live.content[0], Content::Tool { state, .. } if state["input"] == "{\"command\":"));
            let missed_steps = 101;
            assert_eq!(shown.messages.len(), 1 + 2 * n as usize + if n == 3 { missed_steps } else { 0 });

            let mut recorded = assistant(&step, &words, f64::from(n) * 2.0 + 1.0);
            recorded["content"].as_array_mut().unwrap().insert(0, json!({ "type": "tool", "name": "shell", "id": "call", "state": { "status": "completed" } }));
            stored.lock().unwrap().push(recorded);
            if n == 2 {
                // The bridge answered while this client was away for more than a full page.
                let missed: Vec<_> = (0..missed_steps).map(|step| format!("msg_missed_{step}")).collect();
                stored.lock().unwrap().extend(missed.iter().map(|id| assistant(id, "While the stream was down", 6.0)));
                let next_events = stand_in.stream_for(&event_route);
                let next_queues = stand_in.stream_for(&queue_route);
                events = next_events;
                queues = next_queues;
                queues.send(queued(3).to_string()).unwrap();
                check_queue(3);
                loop {
                    let shown = next_chat();
                    if shown.messages.last().unwrap().id() == missed.last().unwrap() && shown.messages.first().unwrap().id() == "msg_start" {
                        assert_eq!(shown.messages.len(), 5 + missed_steps);
                        let Message::Assistant(current) = &shown.messages[4] else { panic!("the last reply before reconnect") };
                        assert_eq!(current.id, step);
                        assert!(matches!(&current.content[0], Content::Tool { state, .. } if state["status"] == "completed"));
                        assert_eq!(shown.messages[5..].iter().map(Message::id).collect::<Vec<_>>(), missed);
                        break;
                    }
                }
            }
        }
    }
}

/// A coding agent's reply as the box tells it on the agents' feed (the events and fields the
/// conformance case `agents-streaming` holds both boxes to): its words show piece by piece while
/// the agent writes them, each from its event alone, with no read of the conversation between.
#[test]
fn a_reply_grows_as_its_agent_writes_it() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    let session = "ses_grows";
    let reads = Arc::new(AtomicUsize::new(0));
    let counted = reads.clone();
    let stand_in = StandInBox::start(move |seen| match seen.route() {
        "kuvo/info" => Answer::json(200, mac_info(current_features())),
        "kuvo/sessions/ses_grows/location" => Answer::json(200, json!({ "place": "agents", "running": true })),
        "kuvo/agents/api/session/active" => Answer::json(200, json!({ "data": { "ses_grows": { "type": "busy" } } })),
        "kuvo/agents/api/session/ses_grows/message" => {
            counted.fetch_add(1, Ordering::SeqCst);
            Answer::json(200, json!({ "data": [user("msg_ask", "Say hello slowly.", 1.0)], "cursor": {} }))
        }
        _ => Answer::json(404, json!({"message": "Not found."})),
    });
    let events = stand_in.stream_for(&Where::Agents.events_route());
    let (_home, _serve, client) = this_mac(&stand_in);
    let chat = client.follow_conversation(session, at_once());
    let waiting = Arc::new(Mutex::new(String::from("the first read with one message")));
    let guard_waiting = waiting.clone();
    let (done, guard) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        if guard.recv_timeout(Duration::from_secs(60)) == Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
            let what = guard_waiting.lock().unwrap_or_else(|e| e.into_inner()).clone();
            eprintln!("the reply stopped growing while waiting for {what}: the test stops here");
            std::process::exit(101);
        }
    });
    let shown = |what: &str, wanted: &dyn Fn(&ConversationUpdate) -> bool| loop {
        *waiting.lock().unwrap_or_else(|e| e.into_inner()) = what.to_owned();
        let update = chat.next_blocking().expect("the conversation followed");
        if wanted(&update) {
            return update;
        }
        *waiting.lock().unwrap_or_else(|e| e.into_inner()) = format!("{what}; the last update was {update:?}");
    };
    shown("the first read with one message", &|update| matches!(update, ConversationUpdate::Conversation(now) if now.messages.len() == 1));
    let fire = |kind: &str, data: Value| events.send(event(kind, session, data)).unwrap();
    let step = "msg_turn_1";
    fire("session.step.started", json!({ "assistantMessageID": step, "agent": "build", "model": { "providerID": "codex", "id": "gpt-test" }, "started": 2 }));
    fire("session.text.started", json!({ "assistantMessageID": step, "ordinal": 0 }));
    let before = reads.load(Ordering::SeqCst);

    let mut written = String::new();
    for piece in ["Hello ", "from the agent, ", "still writing."] {
        fire("session.text.delta", json!({ "assistantMessageID": step, "ordinal": 0, "delta": piece, "at": written.encode_utf16().count() }));
        written.push_str(piece);
        let what = format!("the words to reach {:?} ({} chars)", written, written.len());
        let now = shown(&what, &|update| last_words(update).is_some_and(|words| words.len() >= written.len()));
        assert_eq!(last_words(&now).as_deref(), Some(written.as_str()), "each piece shows as it comes, once");
        let ConversationUpdate::Conversation(now) = now else { unreachable!() };
        assert!(now.running, "still writing");
    }
    assert_eq!(reads.load(Ordering::SeqCst), before, "the words came from the feed, not from reading the conversation again");

    fire("session.text.ended", json!({ "assistantMessageID": step, "ordinal": 0, "text": written }));
    fire("session.step.ended", json!({ "assistantMessageID": step, "finish": "stop" }));
    fire("session.execution.succeeded", json!({}));
    shown("the turn to end (running false)", &|update| matches!(update, ConversationUpdate::Conversation(now) if !now.running));
    drop(done);
}

#[test]
fn a_coding_agents_conversation_is_read_from_its_bridge() {
    let stand_in = StandInBox::start(|seen| match seen.route() {
        "kuvo/info" => Answer::json(200, mac_info(current_features())),
        "kuvo/sessions/ses_cc/location" => Answer::json(200, json!({ "place": "agents", "running": false })),
        "kuvo/agents/api/session/ses_cc/message" => Answer::json(200, json!({ "data": [assistant("msg_2", "From Claude Code.", 2.0), user("msg_1", "Hi", 1.0)], "cursor": {} })),
        "kuvo/sessions/ses_none/location" => Answer::json(404, json!({ "message": "That conversation isn’t there any more." })),
        _ => Answer::json(500, json!({"message": "Not available."})),
    });
    let (_home, _serve, client) = this_mac(&stand_in);
    let location = client.where_is("ses_cc").unwrap();
    let place = client.conversation_runtime("ses_cc", &location).unwrap().place;
    assert_eq!(place, Where::Agents);
    let messages = client.messages("ses_cc", place, 50).unwrap();
    assert_eq!(messages.iter().map(Message::id).collect::<Vec<_>>(), vec!["msg_1", "msg_2"]);
    assert_eq!(client.where_is("ses_none").unwrap_err().status(), Some(404));
}

#[test]
fn a_composer_sends_its_fields_and_slash_or_bang_is_just_text() {
    use kuvo_box::parts::{Comment, File, Notes, Side};
    let stand_in = StandInBox::start(|seen| match (seen.method.as_str(), seen.route()) {
        (_, "kuvo/info") => Answer::json(200, mac_info(current_features())),
        ("POST", "kuvo/sessions/ses_1/send") => Answer::json(200, json!({})),
        _ => Answer::json(404, json!({"message": "Not found."})),
    });
    let (_home, _serve, client) = this_mac(&stand_in);
    let quote = |words: &str| format!("> the line\n\n{words}");

    // A plain message goes to its box as fields, under its id, which the box takes once: the
    // words with what they reply to, the files, the comments, the agents named and the widget.
    let id = BoxClient::new_id();
    assert!(id.starts_with("msg_") && id.len() == 4 + 26);
    let mut draft = Draft::new(id.clone(), "fix the tests");
    draft.files = vec![File { uri: "file:///Users/me/shot.png".into(), name: Some("shot.png".into()) }];
    draft.notes = Notes { paths: vec!["/Users/me/big.zip".into()], ..Notes::default() };
    draft.comments = vec![Comment { file: "a.js".into(), line: 4, side: Side::New, snippet: "x()".into(), text: "Why?".into() }];
    draft.named = vec!["ses_mira".into()];
    draft.widget = Some("Pick one".into());
    assert_eq!(client.send_draft("ses_1", &draft, Some(&quote)).unwrap(), Sent::Message { id: id.clone() });
    let sent = stand_in.seen().pop().unwrap();
    assert_eq!(sent.route(), "kuvo/sessions/ses_1/send");
    assert_eq!(sent.body.unwrap(), json!({
        "id": id, "words": "> the line\n\nfix the tests", "delivery": "steer",
        "files": [{ "uri": "file:///Users/me/shot.png", "name": "shot.png" }],
        "notes": { "paths": ["/Users/me/big.zip"] },
        "comments": [{ "file": "a.js", "line": 4, "side": "new", "snippet": "x()", "text": "Why?" }],
        "named": ["ses_mira"], "widget": "Pick one"
    }));
    assert_eq!(sent.headers.get("idempotency-key"), Some(&id));

    // One for after the run says so; the box puts it in the queue.
    let mut later = Draft::new("msg_q", "then this");
    later.delivery = Delivery::Queue;
    client.send_draft("ses_1", &later, None).unwrap();
    assert_eq!(stand_in.seen().pop().unwrap().body.unwrap(), json!({ "id": "msg_q", "words": "then this", "delivery": "queue" }));

    // With a model that can't run, it's kept, saying why: nothing goes.
    let before = stand_in.seen().len();
    let mut refused = Draft::new("msg_k", "fix it");
    refused.refusal = Some("Sign in to Anthropic again.".into());
    let Sent::Typed { answer, message: None } = client.send_draft("ses_1", &refused, None).unwrap() else { panic!("kept") };
    assert_eq!((answer.error.as_deref(), answer.restore.unwrap().text.as_str()), (Some("Sign in to Anthropic again."), "fix it"));
    assert_eq!(stand_in.seen().len(), before);

    // What starts with "/" or "!" is a message like any other: sent as written, nothing asked
    // of the box about what it means and nothing run.
    for (id, text) in [("msg_p", "/plan sketch it"), ("msg_s", "!ls"), ("msg_c", "  /init now")] {
        assert_eq!(client.send_draft("ses_1", &Draft::new(id, text), None).unwrap(), Sent::Message { id: id.into() });
        let sent = stand_in.seen().pop().unwrap();
        assert_eq!(sent.route(), "kuvo/sessions/ses_1/send");
        assert_eq!(sent.body.unwrap(), json!({ "id": id, "words": text, "delivery": "steer" }));
    }
    assert!(stand_in.seen().iter().all(|seen| !seen.route().ends_with("/typed") && !seen.route().ends_with("/shell") && !seen.route().ends_with("/command")));
}

fn queue_item(id: &str, status: &str) -> Value {
    json!({"id": id, "owner": "you", "title": id, "status": status, "order": 0,
        "priority": "normal", "labels": [], "sessions": [], "noteCount": 0, "fileCount": 0,
        "linkCount": 0, "created": {"at": 0, "by": {"user": true}},
        "updated": {"at": 0, "by": {"user": true}}})
}

#[test]
fn the_work_and_ask_counts() {
    let stand_in = StandInBox::start(|seen| match seen.route() {
        "kuvo/info" => Answer::json(200, mac_info(current_features())),
        // (The count of what's open is the box's, whatever its list says.)
        "kuvo/work-queue" => Answer::json(200, json!({ "owner": "all", "statuses": [], "priorities": [], "labels": [], "colors": [], "new": {"status":"todo","priority":"normal"}, "today":"2026-01-01", "assignees": [], "owners": [], "removed": [], "computers": [], "items": [
            queue_item("a", "todo"), queue_item("b", "done"), queue_item("c", "backlog")
        ], "counts": { "open": 2, "statuses": {}, "priorities": {}, "labels": {}, "sources": {}, "computers": {}, "removed": 0 } })),
        "kuvo/asks" => Answer::json(200, json!({ "asks": [{ "id": "1", "kind": "signIn", "host": "x.com" }] })),
        _ => Answer::json(404, json!({"message": "Not found."})),
    });
    let (_home, _serve, client) = this_mac(&stand_in);
    assert_eq!(client.work_counts().unwrap(), kuvo_box::WorkCounts { open: 2, all: 3 });
    assert_eq!(client.asks_count().unwrap(), 1);
    // Asked to list none: the counts are all it needs.
    assert!(stand_in.seen().iter().any(|seen| seen.path == "kuvo/work-queue?owner=all&glance=1&counts=1&rows=0"));
}

#[test]
fn the_work_counts_from_a_box_that_lists_none() {
    let stand_in = StandInBox::start(|seen| match seen.route() {
        "kuvo/info" => Answer::json(200, mac_info(current_features())),
        // As a box that pages answers `rows=0`: nothing listed, every status counted.
        "kuvo/work-queue" => Answer::json(200, json!({ "owner": "all", "statuses": [], "priorities": [], "labels": [], "colors": [], "new": {"status":"todo","priority":"normal"}, "today":"2026-01-01", "assignees": [], "owners": [], "removed": [], "computers": [], "items": [],
            "counts": { "open": 2, "statuses": { "todo": 1, "backlog": 1, "done": 3 }, "priorities": {}, "labels": {}, "sources": {}, "computers": {}, "removed": 0 },
            "more": { "todo": 1, "backlog": 1, "done": 3 } })),
        _ => Answer::json(404, json!({"message": "Not found."})),
    });
    let (_home, _serve, client) = this_mac(&stand_in);
    assert_eq!(client.work_counts().unwrap(), kuvo_box::WorkCounts { open: 2, all: 5 });
}

#[test]
fn a_box_whose_server_started_again_is_found_at_its_new_place_and_read_again() {
    let first = StandInBox::start(|_| Answer::json(200, mac_info(current_features())));
    let (home, first_serve, client) = this_mac(&first);
    client.connect().unwrap();
    assert_eq!(client.gate(), Gate::Open);

    // It starts again (an update, say): a new process, port and password, and it's an older one.
    let again = StandInBox::start(|seen| match seen.route() {
        "kuvo/info" => Answer::json(200, held(mac_info(json!(["sessions.list"])), &["messages.send"])),
        _ => Answer::json(200, json!({ "archivedGroups": [], "unreadSessions": [], "needsYou": [], "at": "1", "sessions": {}, "projects": {} })),
    });
    let second_serve = ServeProcess::start();
    write_record(&app_box(home.path()), second_serve.pid(), again.port, &again.password);
    drop(first_serve);

    // What it is is read again there before anything else is asked, and it's asked.
    let _ = client.session_list(None);
    assert!(client.gate().is_held());
    assert_eq!(again.seen_routes()[0], "GET kuvo/info");
    assert_eq!(again.seen_routes().len(), 2, "{:?}", again.seen_routes());
    assert_eq!(first.seen().len(), 1);

    // Its record left behind by a server that's gone: the port it names is never sent anything.
    drop(second_serve);
    assert!(matches!(client.connect(), Err(Error::NotRunning(_))));
    assert_eq!(again.seen().len(), 2, "nothing more than it was asked before");
}

#[test]
fn a_read_landing_mid_reply_keeps_the_words_streamed_so_far() {
    // After the initial page, hold the delivery-triggered read. (Its events are on the line before
    // that page is read, so nothing between them is missed and no catch-up read is needed.)
    let (release, held) = std::sync::mpsc::channel::<()>();
    let (reading, started) = std::sync::mpsc::channel::<()>();
    let held = std::sync::Mutex::new(held);
    let reads = std::sync::atomic::AtomicUsize::new(0);
    let stand_in = StandInBox::start(move |seen| match seen.route() {
        "kuvo/info" => Answer::json(200, mac_info(current_features())),
        "kuvo/sessions/ses_1/location" => Answer::json(200, json!({ "place": "engine", "running": false })),
        "api/session/active" => Answer::json(200, json!({ "data": { "ses_1": {} } })),
        "api/session/ses_1/message" => {
            match reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst) {
                0 => return Answer::json(200, json!({ "data": [user("msg_1", "Hi", 1.0)] })),
                1 => {
                    reading.send(()).unwrap();
                    held.lock().unwrap().recv().unwrap();
                }
                _ => {}
            }
            // As the engine keeps a step mid-reply: its block, with none of its words yet.
            let step = json!({ "type": "assistant", "id": "msg_2", "time": { "created": 2 }, "agent": "build", "model": {}, "content": [{ "type": "text", "text": "" }] });
            Answer::json(200, json!({ "data": [step, user("msg_1", "Hi", 1.0), user("msg_0", "Before", 0.5)] }))
        }
        _ => Answer::json(404, json!({"message": "Not found."})),
    });
    let events = stand_in.stream_for("api/event");
    let (_home, _serve, client) = this_mac(&stand_in);
    let follow = client.follow_conversation("ses_1", at_once());
    let ConversationUpdate::Conversation(read) = follow.next_blocking().unwrap() else { panic!() };
    assert!(read.running, "the box says a run is under way");
    events.send(event("session.step.started", "ses_1", json!({ "assistantMessageID": "msg_2" }))).unwrap();
    events.send(event("session.text.started", "ses_1", json!({ "assistantMessageID": "msg_2", "ordinal": 0 }))).unwrap();
    events.send(event("session.text.delta", "ses_1", json!({ "assistantMessageID": "msg_2", "ordinal": 0, "delta": "Hel" }))).unwrap();
    // A message delivered asks for a read, which the stand-in holds.
    events.send(event("session.inbox.delivered", "ses_1", json!({ "inboxID": "msg_x" }))).unwrap();
    started.recv_timeout(Duration::from_secs(3)).expect("delivery started a read");
    events.send(event("session.text.delta", "ses_1", json!({ "assistantMessageID": "msg_2", "ordinal": 0, "delta": "lo" }))).unwrap();
    while last_words(&follow.next_blocking().expect("the follow goes on")).as_deref() != Some("Hello") {}

    // The read comes back with none of the words: those shown stay, and nothing is doubled.
    release.send(()).unwrap();
    let after = loop {
        if let ConversationUpdate::Conversation(conversation) = follow.next_blocking().expect("the follow goes on")
            && conversation.messages.len() == 3
        {
            break conversation;
        }
    };
    assert_eq!(last_words(&ConversationUpdate::Conversation(after)).as_deref(), Some("Hello"));
    events.send(event("session.text.delta", "ses_1", json!({ "assistantMessageID": "msg_2", "ordinal": 0, "delta": "!" }))).unwrap();
    while last_words(&follow.next_blocking().expect("the follow goes on")).as_deref() != Some("Hello!") {}
    // Only the initial and delivery reads were made: streamed words ask for none, and the line
    // needs no catch-up read.
    let reads: Vec<_> = stand_in.seen().into_iter().filter(|seen| seen.route() == "api/session/ses_1/message").collect();
    assert_eq!(reads.len(), 2);
}

#[test]
fn a_conversation_that_isnt_there_ends_its_follow_saying_so() {
    let stand_in = StandInBox::start(|seen| match seen.route() {
        "kuvo/info" => Answer::json(200, mac_info(current_features())),
        "kuvo/sessions/ses_gone/location" => Answer::json(404, json!({ "message": "That conversation isn’t there any more." })),
        _ => Answer::json(500, json!({"message": "Not available."})),
    });
    let (_home, _serve, client) = this_mac(&stand_in);
    let follow = client.follow_conversation("ses_gone", at_once());
    match follow.next_blocking() {
        Some(ConversationUpdate::Gone(refusal)) => assert_eq!(refusal.message, "That conversation isn’t there any more."),
        other => panic!("gone, not {other:?}"),
    }
    assert!(follow.next_blocking().is_none(), "the follow ended");
}

#[test]
fn a_password_the_box_doesnt_take_is_said_plainly() {
    let stand_in = StandInBox::start(|_| Answer::json(200, mac_info(current_features())));
    let home = home();
    let serve = ServeProcess::start();
    write_record(&app_box(home.path()), serve.pid(), stand_in.port, "not-its-password");
    match BoxClient::this_mac(home.path()).unwrap().connect() {
        Err(Error::NotRunning(why)) => assert!(why.contains("password"), "{why}"),
        other => panic!("not taken, not {other:?}"),
    }
    assert!(stand_in.seen().is_empty());
}

#[test]
fn a_conversation_shows_each_message_by_its_parts_and_pages_back() {
    // The newest 100, newest first: one keeps its parts, one is the box's note, the rest are from
    // before; then 3 older ones before them.
    let user_with = |n: usize, metadata: Value| json!({ "type": "user", "id": format!("msg_{n:03}"), "time": { "created": n }, "text": format!("text {n}"), "metadata": metadata });
    let newest: Vec<Value> = (100..200)
        .rev()
        .map(|n| match n {
            199 => user_with(n, json!({ "kuvo": { "parts": { "words": "kept words", "widget": "Build" } } })),
            198 => user_with(n, json!({ "kuvo": { "note": { "from": "Wake-up", "line": "x" } } })),
            _ => user_with(n, json!(null)),
        })
        .collect();
    let older: Vec<Value> = (1..4).rev().map(|n| user_with(n, json!(null))).collect();
    let stand_in = StandInBox::start(move |seen| match (seen.method.as_str(), seen.path.as_str()) {
        (_, "kuvo/info") => Answer::json(200, mac_info(current_features())),
        (_, "kuvo/sessions/ses_1/location") => Answer::json(200, json!({ "place": "engine", "running": false })),
        (_, "api/session/ses_1/message?limit=100&order=desc") => Answer::json(200, json!({ "data": newest, "cursor": { "next": "c1" } })),
        (_, "api/session/ses_1/message?limit=100&cursor=c1") => Answer::json(200, json!({ "data": older, "cursor": { "next": "c2" } })),
        // The box reads each text from before.
        ("POST", "kuvo/messages/parts") => {
            let texts: Vec<String> = serde_json::from_value(seen.body.as_ref().unwrap()["texts"].clone()).unwrap();
            Answer::json(200, json!({ "parts": texts.iter().map(|text| json!({ "words": format!("read {text}") })).collect::<Vec<_>>() }))
        }
        _ => Answer::json(404, json!({"message": "Not found."})),
    });
    let events = stand_in.stream_for("api/event");
    let (_home, _serve, client) = this_mac(&stand_in);
    let follow = client.follow_conversation("ses_1", at_once());
    let ConversationUpdate::Conversation(shown) = follow.next_blocking().unwrap() else { panic!() };
    assert_eq!(shown.messages.len(), 100);
    assert_eq!(shown.earlier.as_deref(), Some("c1"));
    let parts = |conversation: &kuvo_box::Conversation, id: &str| {
        let Some(Message::User(user)) = conversation.messages.iter().find(|message| message.id() == id) else { panic!("{id}") };
        user.parts()
    };
    // Kept with it; read by its box; the box's note as it is.
    assert_eq!((parts(&shown, "msg_199").words.as_str(), parts(&shown, "msg_199").widget.as_deref()), ("kept words", Some("Build")));
    assert_eq!(parts(&shown, "msg_150").words, "read text 150");
    assert_eq!(parts(&shown, "msg_198").words, "text 198");
    let asked = |stand_in: &StandInBox| -> Vec<Vec<String>> {
        stand_in.seen().iter().filter(|seen| seen.route() == "kuvo/messages/parts").map(|seen| serde_json::from_value(seen.body.as_ref().unwrap()["texts"].clone()).unwrap()).collect()
    };
    assert_eq!(asked(&stand_in), vec![(100..198).rev().map(|n| format!("text {n}")).collect::<Vec<_>>()]);

    // Back past the first page: the 3 before, with theirs read, and nothing more before them.
    follow.load_earlier();
    let ConversationUpdate::Conversation(shown) = follow.next_blocking().unwrap() else { panic!() };
    assert_eq!(shown.messages.len(), 103);
    assert_eq!(shown.messages[..4].iter().map(Message::id).collect::<Vec<_>>(), vec!["msg_001", "msg_002", "msg_003", "msg_100"]);
    assert_eq!(shown.earlier, None);
    assert_eq!(parts(&shown, "msg_002").words, "read text 2");

    // Read again (a message delivered): the earlier ones stay ahead, their parts with them, and
    // nothing is asked twice.
    events.send(event("session.inbox.delivered", "ses_1", json!({ "inboxID": "msg_x" }))).unwrap();
    let ConversationUpdate::Conversation(shown) = follow.next_blocking().unwrap() else { panic!() };
    assert_eq!(shown.messages.len(), 103);
    assert_eq!(shown.messages[0].id(), "msg_001");
    assert_eq!(parts(&shown, "msg_150").words, "read text 150");
    assert_eq!(asked(&stand_in).len(), 2);
}

/// A bot's page its box left quiet work out of: short or empty, and still with the way back it says.
#[test]
fn a_page_short_of_what_its_box_left_out_still_pages_back() {
    let user = |n: usize| json!({ "type": "user", "id": format!("msg_{n}"), "time": { "created": n }, "text": format!("text {n}"), "metadata": { "kuvo": { "parts": { "words": "x" } } } });
    let stand_in = StandInBox::start(move |seen| match (seen.method.as_str(), seen.path.as_str()) {
        (_, "kuvo/info") => Answer::json(200, mac_info(current_features())),
        (_, "kuvo/sessions/ses_1/location") => Answer::json(200, json!({ "place": "engine", "running": false })),
        (_, "api/session/ses_1/message?limit=100&order=desc") => Answer::json(200, json!({ "data": [user(9)], "cursor": { "next": "c1", "more": true } })),
        (_, "api/session/ses_1/message?limit=100&cursor=c1") => Answer::json(200, json!({ "data": [], "cursor": { "next": "c2", "more": true } })),
        (_, "api/session/ses_1/message?limit=100&cursor=c2") => Answer::json(200, json!({ "data": [user(1)], "cursor": { "next": "c3" } })),
        _ => Answer::json(404, json!({"message": "Not found."})),
    });
    let _events = stand_in.stream_for("api/event");
    let (_home, _serve, client) = this_mac(&stand_in);
    let follow = client.follow_conversation("ses_1", at_once());
    for (earlier, first) in [(Some("c1"), "msg_9"), (Some("c2"), "msg_9"), (None, "msg_1")] {
        let ConversationUpdate::Conversation(shown) = follow.next_blocking().unwrap() else { panic!() };
        assert_eq!((shown.earlier.as_deref(), shown.messages[0].id()), (earlier, first));
        follow.load_earlier();
    }
}

#[test]
fn after_a_gap_a_conversation_starts_again_from_its_newest() {
    // First the newest are 1–3; then (the stream down while more came than a read holds) 7–9.
    let user = |n: usize| json!({ "type": "user", "id": format!("msg_{n}"), "time": { "created": n }, "text": format!("text {n}") });
    let newest = std::sync::Mutex::new(vec![user(3), user(2), user(1)]);
    let gap = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let later = gap.clone();
    let stand_in = StandInBox::start(move |seen| match seen.route() {
        "kuvo/info" => Answer::json(200, mac_info(current_features())),
        "kuvo/sessions/ses_1/location" => Answer::json(200, json!({ "place": "engine", "running": false })),
        "api/session/ses_1/message" if seen.path.contains("cursor=") => Answer::json(200, json!({ "data": [user(6), user(5), user(4)] })),
        "api/session/ses_1/message" => {
            if later.load(std::sync::atomic::Ordering::SeqCst) {
                *newest.lock().unwrap() = vec![user(9), user(8), user(7)];
            }
            Answer::json(200, json!({ "data": newest.lock().unwrap().clone(), "cursor": { "next": "c" } }))
        }
        "kuvo/messages/parts" => Answer::json(503, json!({ "message": "Not now." })),
        _ => Answer::json(404, json!({"message": "Not found."})),
    });
    let events = stand_in.stream_for("api/event");
    let (_home, _serve, client) = this_mac(&stand_in);
    let follow = client.follow_conversation("ses_1", at_once());
    let ConversationUpdate::Conversation(shown) = follow.next_blocking().unwrap() else { panic!() };
    assert_eq!(shown.messages.iter().map(Message::id).collect::<Vec<_>>(), vec!["msg_1", "msg_2", "msg_3"]);
    // (Its box couldn't read the parts: each shows as written.)
    assert!(matches!(&shown.messages[0], Message::User(user) if user.parts().words == "text 1"));

    gap.store(true, std::sync::atomic::Ordering::SeqCst);
    events.send(event("session.inbox.delivered", "ses_1", json!({ "inboxID": "msg_x" }))).unwrap();
    let ConversationUpdate::Conversation(shown) = follow.next_blocking().unwrap() else { panic!() };
    // Not 1–3 then 7–9, with 4–6 missing: the newest, and the way back from them.
    assert_eq!(shown.messages.iter().map(Message::id).collect::<Vec<_>>(), vec!["msg_7", "msg_8", "msg_9"]);
    assert_eq!(shown.earlier, None, "a page that wasn't full has nothing before it");
}


/// What waits on you is followed as the box says it: its counts now, and again as they change
/// (`kuvo/setup/waiting/counts/events`), with nothing counted here.
#[test]
fn what_waits_on_you_follows_the_boxs_counts() {
    use kuvo_box::areas::Waiting;
    use kuvo_box::follow::Followed;
    let stand_in = StandInBox::start(|seen| match seen.route() {
        "kuvo/info" => Answer::json(200, mac_info(current_features())),
        _ => Answer::json(404, json!({"message": "Not found."})),
    });
    let lines = stand_in.stream_for("kuvo/setup/waiting/counts/events");
    let (_home, _serve, client) = this_mac(&stand_in);
    let follow = client.follow_waiting();
    lines.send(json!({ "sessions": 2, "bots": 1, "queue": 0 }).to_string()).unwrap();
    assert_eq!(follow.next_blocking(), Some(Followed::Now(Waiting { sessions: 2, bots: 1, queue: 0, ..Waiting::default() })));
    // An ask is answered: the box says its counts again.
    lines.send(json!({ "sessions": 1, "bots": 1, "queue": 0 }).to_string()).unwrap();
    assert_eq!(follow.next_blocking(), Some(Followed::Now(Waiting { sessions: 1, bots: 1, queue: 0, ..Waiting::default() })));
}

#[test]
fn usage_follows_changes_and_skips_heartbeats() {
    use kuvo_box::follow::Followed;
    let stand_in = StandInBox::start(|_| Answer::json(404, json!({"message": "Not found."})));
    let lines = stand_in.stream_for("kuvo/agents/api/kuvo/limits/events");
    let (_home, _serve, client) = this_mac(&stand_in);
    let follow = client.follow_usage();
    // Older boxes send an empty object when the stream opens or limits change.
    lines.send("{}".into()).unwrap();
    assert_eq!(follow.next_blocking(), Some(Followed::Now(json!({}))));

    let updates = follow.updates().clone();
    let (sent, received) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || sent.send(updates.recv_blocking()));
    lines.send(r#"{"heartbeat":true}"#.into()).unwrap();
    assert!(matches!(received.recv_timeout(Duration::from_millis(100)), Err(std::sync::mpsc::RecvTimeoutError::Timeout)));
    lines.send(r#"{"changed":true}"#.into()).unwrap();
    assert_eq!(received.recv_timeout(Duration::from_secs(5)).unwrap().unwrap(), Followed::Now(json!({ "changed": true })));
    reader.join().unwrap().unwrap();
}

/// A session's menu, done by its box (PROTOCOL.md, "A session's actions"): what it offers is read as
/// the box says it, each change goes to the box's route (never the engine's metadata), and one the
/// box refuses (moving to another computer) says why in the box's words.
#[test]
fn a_sessions_menu_is_what_its_box_says_and_does() {
    let moving = "It’s moving to another computer. Try again once it’s there.";
    let stand_in = StandInBox::start(move |seen| match (seen.method.as_str(), seen.route()) {
        (_, "kuvo/info") => Answer::json(200, mac_info(current_features())),
        ("GET", "kuvo/sessions/ses_a/actions") => Answer::json(200, json!({ "session": "ses_a", "actions": [
            { "id": "pin", "label": "Pin" }, { "id": "rename", "label": "Rename" }, { "id": "archive", "label": "Archive" },
            { "id": "delete", "label": "Delete", "destructive": true, "confirm": { "title": "Delete “Trip”?", "message": "This can’t be undone.", "label": "Delete" } }
        ] })),
        ("POST", "kuvo/sessions/ses_a/pin" | "kuvo/sessions/ses_a/archive" | "kuvo/sessions/ses_a/rename") => {
            Answer::json(200, json!({ "session": "ses_a", "info": { "id": "ses_a", "title": "Trip", "metadata": seen.body.clone().unwrap_or_default() } }))
        }
        ("DELETE", "kuvo/sessions/ses_a") => Answer::json(200, json!({ "session": "ses_a" })),
        ("POST", "kuvo/sessions/deletes") => Answer::json(200, json!({ "title": "Delete 2 sessions?", "message": "Their messages and undo snapshots go too. This can’t be undone.", "label": "Delete" })),
        (_, route) if route.starts_with("kuvo/sessions/ses_moving") => Answer::json(409, json!({ "message": moving })),
        _ => Answer::json(404, json!({"message": "Not found."})),
    });
    let (_home, _serve, client) = this_mac(&stand_in);
    client.connect().expect("kuvo/info");

    let menu = client.session_actions("ses_a").expect("its menu");
    assert_eq!(menu.actions.iter().map(|action| action.label.as_str()).collect::<Vec<_>>(), vec!["Pin", "Rename", "Archive", "Delete"]);
    assert_eq!(menu.actions[3].confirm.as_ref().map(|confirm| confirm.title.as_str()), Some("Delete “Trip”?"));
    assert!(menu.held.is_none());

    assert_eq!(client.pin_session("ses_a", true).expect("pinned")["id"], "ses_a");
    client.archive_session("ses_a", true).expect("archived");
    client.rename_session("ses_a", "Ship it").expect("renamed");
    // An older owner omits seen. Return its confirmation without adding a body.
    client.delete_session("ses_a", menu.actions[3].confirm.as_ref()).expect("deleted");
    let sent: Vec<(String, String, Option<Value>)> = stand_in.seen().into_iter().filter(|seen| seen.route() != "kuvo/info").map(|seen| (seen.method.clone(), seen.route().to_owned(), seen.body.clone())).collect();
    assert_eq!(sent[1..], [
        ("POST".into(), "kuvo/sessions/ses_a/pin".into(), Some(json!({ "pinned": true }))),
        ("POST".into(), "kuvo/sessions/ses_a/archive".into(), Some(json!({ "archived": true }))),
        ("POST".into(), "kuvo/sessions/ses_a/rename".into(), Some(json!({ "title": "Ship it" }))),
        ("DELETE".into(), "kuvo/sessions/ses_a".into(), None),
    ]);

    let all = client.deletes_confirm(&["ses_a", "ses_b"]).expect("Delete All's question");
    assert_eq!(all.title, "Delete 2 sessions?");
    assert_eq!(stand_in.seen().last().and_then(|seen| seen.body.clone()), Some(json!({ "sessions": ["ses_a", "ses_b"] })));

    match client.archive_session("ses_moving", true) {
        Err(Error::Refused(refusal)) => assert_eq!((refusal.status, refusal.message.as_str()), (409, moving)),
        other => panic!("refused in the box's words, not {other:?}"),
    }
}

/// What a first run reads from the box (#733), as the box says it: the folders worth starting in
/// and whether you've been welcomed, and saying the first run is done.
#[test]
fn a_first_run_reads_the_boxs_folders_and_says_when_its_done() {
    let stand_in = StandInBox::start(|seen| match seen.route() {
        "kuvo/info" => Answer::json(200, mac_info(current_features())),
        "kuvo/folders/suggested" => Answer::json(200, json!({ "home": "/Users/sam", "folders": [
            { "path": "/Users/sam/Projects/website", "name": "website", "repository": true, "seen": 1_794_000_000_000_u64 },
            { "path": "/Users/sam/Documents/notes", "name": "notes", "seen": 1_793_000_000_000_u64 },
            { "path": "/Users/sam/Developer/dotfiles", "name": "dotfiles", "repository": true, "seen": null },
        ] })),
        "kuvo/setup" => Answer::json(200, json!({ "setup": null, "epoch": null, "primary": null, "you": { "key": null, "role": null }, "computers": [], "startsFromOthers": { "value": null, "default": "off" }, "heldBy": [], "welcomed": false })),
        "kuvo/setup/welcomed" => Answer::json(200, json!({ "welcomed": true })),
        _ => Answer::json(404, json!({"message": "Not found."})),
    });
    let (_home, _serve, client) = this_mac(&stand_in);
    client.connect().unwrap();
    let suggested = client.suggested_folders().unwrap();
    assert_eq!(suggested.home, "/Users/sam");
    assert_eq!(suggested.folders.iter().map(|folder| (folder.name.as_str(), folder.repository, folder.seen)).collect::<Vec<_>>(), vec![("website", true, Some(1_794_000_000_000)), ("notes", false, Some(1_793_000_000_000)), ("dotfiles", true, None)]);
    assert!(!client.welcomed().unwrap());
    assert!(client.set_welcomed(true).unwrap());
    let said: Vec<_> = stand_in.seen().into_iter().filter(|seen| seen.route() == "kuvo/setup/welcomed").collect();
    assert_eq!((said[0].method.as_str(), said[0].body.clone()), ("POST", Some(json!({ "welcomed": true }))));
}

/// A box's settings as it describes them (PROTOCOL.md, "A box's settings", #727): its sections
/// and a page read as the box says them, a change sent with the row's own revision, one the box
/// finds stale answered with its page now, one it refuses said in its words, what a row does, and
/// the page followed as it changes. Nothing about any setting is known here.
#[test]
fn a_boxs_settings_are_read_changed_and_followed_as_the_box_says_them() {
    use kuvo_box::follow::Followed;
    use kuvo_box::settings_pages::{Can, Changed, Kind};
    let page = |offers: bool, revision: &str| json!({ "id": "browser", "title": "Browser", "groups": [
        { "id": "browser", "rows": [
            { "id": "search-engine", "title": "Search engine", "kind": "choice", "value": "google", "choices": [{ "id": "google", "title": "Google" }, { "id": "kagi", "title": "Kagi" }], "can": true, "revision": "se1" },
            { "id": "offers", "title": "Offer to save sign-ins", "kind": "switch", "value": offers, "can": true, "revision": revision }
        ] },
        { "id": "never", "rows": [{ "id": "never", "title": "Never Offered", "kind": "list", "revision": "nv1", "empty": "None yet.", "items": [
            { "id": "never-localhost:3000", "title": "localhost:3000", "kind": "actions", "revision": "lh1", "actions": [{ "id": "offer-again", "title": "Offer Again" }] }
        ] }] }
    ] });
    let held = "Turn it on in a conversation: pick Full Access in its mode menu, and confirm it there.";
    let stand_in = StandInBox::start(move |seen| match (seen.method.as_str(), seen.route()) {
        (_, "kuvo/info") => Answer::json(200, mac_info(current_features())),
        ("GET", "kuvo/settings") => Answer::json(200, json!({ "sections": [
            { "id": "permissions", "title": "Permissions", "group": "Agents & Tools", "icon": "shield", "line": "What agents may do without asking.", "keywords": ["approval"] },
            { "id": "browser", "title": "Browser", "group": "System", "icon": "globe", "line": "The browser's search engine.", "keywords": [] }
        ] })),
        ("GET", "kuvo/settings/browser") => Answer::json(200, page(true, "of1")),
        ("PATCH", "kuvo/settings/browser") => match seen.body.as_ref().and_then(|body| body["was"].as_str()) {
            Some("of1") => Answer::json(200, page(false, "of2")),
            _ => Answer::json(409, json!({ "message": "It changed since you read it.", "page": page(false, "of2") })),
        },
        ("PATCH", "kuvo/settings/permissions") => Answer::json(403, json!({ "message": held })),
        ("PATCH", "kuvo/settings/engine") => Answer::json(409, json!({ "message": "The engine's settings file can't be changed from here: line 2." })),
        ("POST", "kuvo/settings/browser/never-localhost%3A3000/offer-again") => Answer::json(200, page(true, "of1")),
        _ => Answer::json(404, json!({"message": "Not found."})),
    });
    let lines = stand_in.stream_for("kuvo/settings/browser/events");
    let (_home, _serve, client) = this_mac(&stand_in);
    client.connect().expect("kuvo/info");

    let sections = client.settings_sections().expect("the sections");
    assert_eq!(sections.iter().map(|section| (section.id.as_str(), section.icon.as_str())).collect::<Vec<_>>(), vec![("permissions", "shield"), ("browser", "globe")]);

    let read = client.settings_page("browser").expect("the page");
    let offers = read.row("offers").expect("its row").clone();
    assert_eq!((offers.kind, offers.is_on(), offers.can.clone()), (Kind::Switch, true, Some(Can::Yes)));
    assert_eq!(read.row("search-engine").and_then(|row| row.chosen()).map(|choice| choice.title.as_str()), Some("Google"));

    // Changed from the revision it was read at: the box's page after it.
    match client.change_setting("browser", &offers, json!(false)).expect("changed") {
        Changed::Done(now) => assert!(!now.row("offers").unwrap().is_on()),
        other => panic!("done, not {other:?}"),
    }
    assert_eq!(stand_in.seen().last().and_then(|seen| seen.body.clone()), Some(json!({ "row": "offers", "value": false, "was": "of1" })));
    // From a reading made before: the box says so, with the page as it is now.
    let stale = kuvo_box::settings_pages::Row { revision: "of0".into(), ..offers.clone() };
    match client.change_setting("browser", &stale, json!(true)).expect("answered") {
        Changed::Stale { message, page } => {
            assert_eq!(message, "It changed since you read it.");
            assert_eq!(page.row("offers").map(|row| row.revision.as_str()), Some("of2"));
        }
        other => panic!("stale, not {other:?}"),
    }
    // One it can't change from here: refused in the box's words.
    match client.change_setting("permissions", &offers, json!(true)) {
        Err(Error::Refused(refusal)) => assert_eq!((refusal.status, refusal.message.as_str()), (403, held)),
        other => panic!("refused, not {other:?}"),
    }
    // A 409 of the route underneath (no page): a refusal in its words, not a stale reading.
    match client.change_setting("engine", &offers, json!(true)) {
        Err(Error::Refused(refusal)) => assert_eq!(refusal.status, 409),
        other => panic!("refused, not {other:?}"),
    }
    // What a list's row offers, sent to its own route, its id kept one part of the path.
    let site = read.row("never-localhost:3000").expect("the site").clone();
    assert!(matches!(client.setting_action("browser", &site, &site.actions[0]).expect("done"), Changed::Done(_)));
    assert_eq!(stand_in.seen().last().and_then(|seen| seen.body.clone()), Some(json!({ "was": "lh1" })));

    let follow = client.follow_settings_page("browser");
    lines.send(page(true, "of1").to_string()).unwrap();
    match follow.next_blocking() {
        Some(Followed::Now(now)) => assert!(now.row("offers").unwrap().is_on()),
        other => panic!("the page, not {other:?}"),
    }
    lines.send(page(false, "of2").to_string()).unwrap();
    match follow.next_blocking() {
        Some(Followed::Now(now)) => assert!(!now.row("offers").unwrap().is_on()),
        other => panic!("the page again, not {other:?}"),
    }
}

/// The nearest computer hasn't heard of the session yet. An old missing answer arrives both
/// on first open and on the read after subscribing. The owner still has the conversation.
#[test]
fn a_late_missing_answer_cannot_end_a_new_remote_conversation() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let reads = AtomicUsize::new(0);
    let computer = "a".repeat(43);
    let peer = format!("kuvo/peer-session/{computer}/ses_new");
    let owner = computer.clone();
    let stand_in = StandInBox::start(move |seen| {
        let gone = || Answer::json(404, json!({"message": "That conversation isn’t there any more."}));
        match seen.route() {
            "kuvo/info" => Answer::json(200, mac_info(json!([current_features().as_array().unwrap().clone(), vec![json!("sessions.open")]].concat()))),
            "kuvo/sessions/ses_new/open" if seen.path.contains(&format!("computer={owner}")) => {
                let n = reads.fetch_add(1, Ordering::SeqCst);
                if matches!(n, 0 | 2) { return gone(); }
                Answer::json(200, json!({
                    "workingTitle": "Working…",
                    "on": { "id": owner, "name": "Mini", "away": false, "actions": ["open"] },
                    "place": "agents", "running": n == 1, "parts": [],
                    "data": if n == 1 { vec![] } else { vec![assistant("msg_reply", "Hello from B.", 2.0)] }
                }))
            }
            "kuvo/sessions/ses_new/location" if seen.path.contains(&format!("computer={owner}")) => {
                Answer::json(200, json!({"on":{"id":owner, "name":"Mini", "away":false, "actions":["open"]}}))
            }
            _ => gone(),
        }
    });
    let _events = stand_in.stream_for(&format!("{peer}/events"));
    let (_home, _serve, client) = this_mac(&stand_in);
    let _guard = guard("the reply did not reach the open conversation");
    let follow = client.follow_conversation_on("ses_new", Some(&computer), at_once());
    loop {
        let update = follow.next_blocking().expect("still following");
        assert!(matches!(update, ConversationUpdate::Conversation(_)), "{update:?}");
        if last_words(&update).as_deref() == Some("Hello from B.") { break; }
    }
}

/// B's event stream drops after the next turn starts. The newest page is
/// available on reconnect even when the older page across the gap isn't.
#[test]
fn a_remote_conversation_gets_new_turns_even_when_earlier_history_fails() {
    use std::sync::{Arc, Mutex, atomic::{AtomicBool, Ordering}, mpsc};
    let _guard = guard("a failed earlier page hid the newest remote messages");
    let computer = "a".repeat(43);
    let peer = format!("kuvo/peer-session/{computer}/ses_history");
    let (first, old) = mpsc::channel();
    let (second, new) = mpsc::channel();
    let feeds = Mutex::new([old, new].into_iter());
    let changed = Arc::new(AtomicBool::new(false));
    let later = changed.clone();
    let stand_in = StandInBox::start(move |seen| match seen.route() {
        "kuvo/info" => Answer::json(200, mac_info(json!([current_features().as_array().unwrap().clone(), vec![json!("sessions.open")]].concat()))),
        "kuvo/sessions/ses_history/open" => {
            let mut page = json!({
                "workingTitle": "Working…", "place": "agents", "running": false,
                "on": { "id": computer, "name": "Mini", "away": false, "actions": ["open"] },
                "parts": [], "data": [{"id":"msg_failed", "type":"idle", "outcome":"failed", "time":{"created":1}}],
            });
            if later.load(Ordering::SeqCst) {
                page["data"] = Value::Array((2..102).rev().map(|n| assistant(&format!("msg_{n}"), "done", n as f64)).collect());
                page["cursor"] = json!({"next":"older"});
            }
            Answer::json(200, page)
        }
        path if path == format!("{peer}/events") => Answer::Stream {
            content_type: "text/event-stream", lines: feeds.lock().unwrap().next().unwrap(),
        },
        path if path == format!("{peer}/messages") && seen.path.contains("cursor=older") =>
            Answer::json(503, json!({"message":"Earlier history unavailable."})),
        _ => Answer::json(404, json!({"message":"Not found."})),
    });
    let (_home, _serve, client) = this_mac(&stand_in);
    let follow = client.follow_conversation("ses_history", Timing { silent_after: Duration::ZERO, ..Timing::default() });
    // The first open and the read after subscribing both end at the failed turn.
    for _ in 0..2 {
        let ConversationUpdate::Conversation(shown) = follow.next_blocking().unwrap() else { panic!("expected the failed turn") };
        assert!(matches!(shown.messages.last(), Some(Message::Idle { outcome, .. }) if outcome == "failed"));
    }
    first.send(event("session.execution.started", "ses_history", json!({}))).unwrap();
    assert!(matches!(follow.next_blocking(), Some(ConversationUpdate::Conversation(shown)) if shown.running));
    changed.store(true, Ordering::SeqCst);
    drop(first);
    loop {
        match follow.next_blocking().unwrap() {
            ConversationUpdate::Conversation(shown) if !shown.running => {
                assert_eq!(shown.messages.last().unwrap().id(), "msg_101");
                assert_eq!(shown.earlier.as_deref(), Some("older"));
                break;
            }
            ConversationUpdate::Conversation(_) => {}
            other => panic!("the latest page should be shown before earlier history: {other:?}"),
        }
    }
    assert!(matches!(follow.next_blocking(), Some(ConversationUpdate::EarlierFailed(_))));
    second.send(event("session.execution.started", "ses_history", json!({}))).unwrap();
    assert!(matches!(follow.next_blocking(), Some(ConversationUpdate::Conversation(shown)) if shown.running));
}

/// The combined open can fail while the owner's separate page and
/// runtime routes still work. Keep the live result of the fallback read.
#[test]
fn a_remote_conversation_replaces_the_failed_turn_when_the_combined_open_fails() {
    use std::sync::{Arc, atomic::{AtomicBool, Ordering}};
    let _guard = guard("the latest page from the owner was dropped");
    let computer = "a".repeat(43);
    let peer = format!("kuvo/peer-session/{computer}/ses_reopen");
    let events = format!("{peer}/events");
    let changed = Arc::new(AtomicBool::new(false));
    let newer = changed.clone();
    let on = json!({"id":computer, "name":"Mini", "away":false, "actions":["open"]});
    let failed = json!({"id":"msg_failed","type":"idle","time":{"created":1},"outcome":"failed"});
    let stand_in = StandInBox::start(move |seen| match seen.route() {
        "kuvo/info" => Answer::json(200, mac_info(json!([current_features().as_array().unwrap().clone(), vec![json!("sessions.open")]].concat()))),
        "kuvo/sessions/ses_reopen/open" if newer.load(Ordering::SeqCst) =>
            Answer::json(503, json!({"message":"Couldn’t check whether this conversation is working."})),
        "kuvo/sessions/ses_reopen/open" => Answer::json(200, json!({
            "workingTitle":"Working…", "on":on, "place":"agents", "running":false, "data":[failed], "parts":[],
        })),
        "kuvo/sessions/ses_reopen/location" => Answer::json(200, json!({"on":on})),
        path if path == format!("{peer}/location") => Answer::json(200, json!({"place":"agents","running":false})),
        path if path == format!("{peer}/messages") => Answer::json(200, json!({"data":[assistant("msg_new", "Done", 2.0), failed]})),
        _ => Answer::json(404, json!({"message":"Not found."})),
    });
    let _events = stand_in.stream_for(&events);
    let (_home, _serve, client) = this_mac(&stand_in);
    let open = || client.follow_conversation_on("ses_reopen", Some(&computer), Timing { retry_after: Duration::from_secs(60), ..Timing::default() });
    let first = open();
    for _ in 0..2 {
        assert!(matches!(first.next_blocking(), Some(ConversationUpdate::Conversation(shown)) if shown.messages.last().unwrap().id() == "msg_failed"));
    }
    drop(first);
    changed.store(true, Ordering::SeqCst);
    let _next = stand_in.stream_for(&events);
    let follow = open();
    assert!(matches!(follow.next_blocking(), Some(ConversationUpdate::Conversation(shown)) if shown.cached));
    let fresh = loop {
        match follow.next_blocking().unwrap() {
            ConversationUpdate::Failed(_) => continue,
            ConversationUpdate::Conversation(shown) => break shown,
            other => panic!("expected the latest page: {other:?}"),
        }
    };
    assert!(!fresh.cached);
    assert_eq!(fresh.messages.iter().map(Message::id).collect::<Vec<_>>(), ["msg_failed", "msg_new"]);
}
