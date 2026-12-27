//! The one line, as a client follows a conversation on it (PROTOCOL.md, "The line"): its live turn
//! keeps arriving across a box restart and while the box answers slowly, a reconnect gets what it
//! missed, and only the line's silence says the box is gone. The box is a stand-in that answers
//! `kuvo/line` as the box does (numbered, resumable, fresh after a restart).

use std::collections::HashMap;
use std::io::{BufReader, Read};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use kuvo_box::follow::{ConversationUpdate, ListUpdate, Timing};
use kuvo_box::line::LineTiming;
use kuvo_box::messages::{Content, Message};
use kuvo_box::transport::{Closer, Request, Response, Stream, Transport};
use kuvo_box::{BoxClient, Error};
use serde_json::{Value, json};

const SESSION: &str = "ses_1";
const EVENTS: &str = "api/event?session=ses_1&changes=append";

#[derive(Default)]
struct State {
    /// The line the box keeps, what it sent on it (numbered), and the topics' names by route.
    line: String,
    sent: Vec<(String, Value)>,
    names: HashMap<String, String>,
    live: Option<Sender<Vec<u8>>>,
    /// Each `kuvo/line` request's path, in order.
    opened: Vec<String>,
    /// The conversation as its engine keeps it, oldest first, and how often it was read.
    messages: Vec<Value>,
    reads: usize,
    /// How long each request takes to answer (a box under heavy load).
    slow: Duration,
    /// Off: nothing answers.
    down: bool,
    /// Still on the release before the line: `kuvo/line` isn't its route, so its engine answers it,
    /// `404` with nothing said.
    before_the_line: bool,
    restarts: usize,
    session_info: Option<(u16, Value)>,
    blocked_read: Option<(Sender<()>, Receiver<()>)>,
    blocked_watch: Option<(Sender<()>, Receiver<()>)>,
    /// Its saved items aren't open yet: the waiting counts' topic is refused (`503`) as it opens.
    counts_starting: bool,
}

#[derive(Clone, Default)]
struct StandIn(Arc<Mutex<State>>);

impl StandIn {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.lock().unwrap()
    }

    /// What the box pushes for `route`: kept to send again, and sent now if the line is open.
    fn push(&self, route: &str, data: Value) {
        let mut state = self.state();
        state.sent.push((route.to_owned(), data.clone()));
        let n = state.sent.len();
        if let (Some(live), Some(name)) = (&state.live, state.names.get(route)) {
            let _ = live.send(format!("{}\n", json!({ "t": name, "n": n, "d": data })).into_bytes());
        }
    }

    /// The connection drops; the box goes on.
    fn drop_stream(&self) {
        self.state().live = None;
    }

    /// The box starts again: its line, and what it kept to send again, are gone.
    fn restart(&self) {
        let mut state = self.state();
        state.live = None;
        state.sent.clear();
        state.restarts += 1;
        state.line = format!("line-{}", state.restarts);
    }

    fn opened(&self) -> Vec<String> {
        self.state().opened.clone()
    }
}

struct Pipe(Receiver<Vec<u8>>, Vec<u8>);

impl Read for Pipe {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        if self.1.is_empty() {
            match self.0.recv() {
                Ok(bytes) => self.1 = bytes,
                Err(_) => return Ok(0),
            }
        }
        let count = buffer.len().min(self.1.len());
        buffer[..count].copy_from_slice(&self.1[..count]);
        self.1.drain(..count);
        Ok(count)
    }
}

fn query<'a>(path: &'a str, name: &str) -> Option<&'a str> {
    path.split_once('?')?.1.split('&').find_map(|pair| pair.strip_prefix(name)?.strip_prefix('='))
}

impl Transport for StandIn {
    fn send(&self, request: &Request) -> kuvo_box::Result<Response> {
        let slow = self.state().slow;
        std::thread::sleep(slow);
        let mut state = self.state();
        if state.down {
            return Err(Error::Unreachable("It may be asleep or offline.".into()));
        }
        let json = |status: u16, value: Value| Ok(Response { status, content_type: Some("application/json".into()), body: value.to_string().into_bytes() });
        match (request.method.as_str(), request.route()) {
            ("GET", "kuvo/info") if state.session_info.is_some() => {
                let (status, value) = state.session_info.as_ref().unwrap();
                json(*status, value.clone())
            }
            ("GET", "kuvo/sessions/ses_1/location") => json(200, json!({ "place": "engine", "running": true })),
            ("GET", "api/session/active") => json(200, json!({ "data": { (SESSION): {} } })),
            ("GET", "api/session/ses_1/message") => {
                if let Some((started, release)) = state.blocked_read.take() {
                    drop(state);
                    started.send(()).unwrap();
                    let _ = release.recv();
                    state = self.state();
                }
                state.reads += 1;
                json(200, json!({ "data": state.messages.iter().rev().cloned().collect::<Vec<_>>() }))
            }
            ("POST", "kuvo/line/watch") => {
                if let Some((started, release)) = state.blocked_watch.take() {
                    drop(state);
                    started.send(()).unwrap();
                    let _ = release.recv();
                    return json(404, json!({"fresh": true, "message": "Open the line again."}));
                }
                let body = request.body.clone().unwrap_or_default();
                if body["line"].as_str() != Some(state.line.as_str()) {
                    return json(404, json!({ "fresh": true, "message": "Open the line again." }));
                }
                state.names = body["watch"].as_object().into_iter().flatten().filter_map(|(name, route)| Some((route.as_str()?.to_owned(), name.clone()))).collect();
                json(200, json!({ "line": state.line }))
            }
            _ => json(404, json!({})),
        }
    }

    fn open(&self, request: &Request, hold: &dyn Fn(Closer) -> bool) -> kuvo_box::Result<Stream> {
        let mut state = self.state();
        state.opened.push(request.path.clone());
        if state.down || request.route() != "kuvo/line" {
            return Err(Error::Unreachable("It may be asleep or offline.".into()));
        }
        if state.before_the_line {
            return Ok(Stream { status: 404, content_type: Some("application/json".into()), reader: Box::new(std::io::Cursor::new(b"{}".to_vec())), closer: Closer::nothing() });
        }
        let watch: Value = query(&request.path, "watch").and_then(|given| base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(given).ok()).and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default();
        state.names = watch.as_object().into_iter().flatten().filter_map(|(name, route)| Some((route.as_str()?.to_owned(), name.clone()))).collect();
        if state.line.is_empty() {
            state.line = "line-0".into();
        }
        let after: Option<usize> = query(&request.path, "after").and_then(|after| after.parse().ok());
        let resumed = query(&request.path, "line") == Some(state.line.as_str()) && after.is_some_and(|after| after <= state.sent.len());
        let (live, receiver) = channel();
        let _ = live.send(format!("{}\n", json!({ "hello": { "line": state.line, "fresh": !resumed, "beat": 5000 } })).into_bytes());
        // What it missed, as the box sends it again.
        if resumed {
            for (n, (route, data)) in state.sent.iter().enumerate().skip(after.unwrap_or(0)) {
                if let Some(name) = state.names.get(route) {
                    let _ = live.send(format!("{}\n", json!({ "t": name, "n": n + 1, "d": data })).into_bytes());
                }
            }
        }
        let local = "kuvo/sessions/list/events";
        let merged = "kuvo/setup/sessions/list/events";
        let changes = kuvo_box::sessions::MERGED_SESSIONS_CHANGES_ROUTE;
        if let Some(name) = state.names.get(changes).or_else(|| state.names.get(merged)).or_else(|| state.names.get(local)) {
            let mut sessions = json!({ "ses_here": { "kind": "chat", "directory": "/chats", "created": 1, "updated": 1 } });
            if state.names.contains_key(merged) || state.names.contains_key(changes) {
                sessions["ses_peer"] = json!({ "kind": "chat", "directory": "/chats", "created": 2, "updated": 2,
                    "on": { "id": "peer", "name": "Another Mac", "away": false, "actions": ["open"] } });
            }
            let _ = live.send(format!("{}\n", json!({ "t": name, "d": {
                "at": state.line, "full": true, "archivedGroups": [], "unreadSessions": [], "sessions": sessions,
            } })).into_bytes());
        }
        for (route, name) in &state.names {
            let local = route.starts_with("kuvo/library/events?");
            let merged = route.starts_with("kuvo/setup/library/events?");
            if local || merged {
                let computer = if merged { "Mac mini" } else { "MacBook" };
                let _ = live.send(format!("{}\n", json!({ "t": name, "d": {
                    "items": [], "computers": [{ "key": "mini", "name": computer, "state": "there" }],
                } })).into_bytes());
            }
        }
        for (route, name) in &state.names {
            let merged = route == "kuvo/setup/outputs/events?session=ses_root";
            if merged || route == "kuvo/artifacts/events?session=ses_root" {
                let artifacts = if merged { json!([{
                    "id": "art_peer", "name": "report.md", "path": "/reports/report.md", "kind": "document", "shelf": "docs",
                    "type": "text/markdown", "latest": {"n": 1}, "computer": {"id": "mini", "name": "Mac mini"}
                }]) } else { json!([]) };
                let _ = live.send(format!("{}\n", json!({ "t": name, "d": { "artifacts": artifacts } })).into_bytes());
            }
        }
        if let Some(name) = state.names.get("kuvo/setup/notices/events") {
            let _ = live.send(format!("{}\n", json!({ "t": name, "d": {
                "origins": [{"computer": {"id": "mini", "name": "Mac mini"}, "telling": true, "away": false}],
                "notices": [{"id": "notice_1", "at": 15, "computer": {"id": "mini", "name": "Mac mini"},
                    "notice": {"category": "finished"}}]
            } })).into_bytes());
        }
        let local_waiting = "kuvo/waiting/events";
        let setup_waiting = "kuvo/setup/waiting/counts/events";
        if let Some(name) = state.names.get(setup_waiting).or_else(|| state.names.get(local_waiting)).filter(|_| state.counts_starting) {
            let refused = json!({ "status": 503, "message": "The Work Queue is still starting." });
            let _ = live.send(format!("{}\n", json!({ "t": name, "refused": refused })).into_bytes());
        } else if let Some(name) = state.names.get(setup_waiting).or_else(|| state.names.get(local_waiting)) {
            let sessions = usize::from(state.names.contains_key(setup_waiting));
            let _ = live.send(format!("{}\n", json!({ "t": name, "d": { "sessions": sessions, "bots": 0, "queue": 0 } })).into_bytes());
        }
        state.live = Some(live);
        let opening = state.opened.len();
        drop(state);
        let box_ = self.clone();
        let closer = Closer::new(move || {
            let mut state = box_.state();
            if state.opened.len() == opening {
                state.live = None;
            }
        });
        if !hold(closer.clone()) {
            closer.close();
            return Err(Error::Unreachable("Closed".into()));
        }
        Ok(Stream { status: 200, content_type: Some("application/x-ndjson".into()), reader: Box::new(BufReader::new(Pipe(receiver, Vec::new()))), closer })
    }

    fn streams(&self) -> bool {
        true
    }

    fn describe(&self) -> String {
        "Mac mini".into()
    }
}

#[test]
fn a_session_list_picks_up_peer_sessions_after_a_failed_first_box_info_read() {
    session_list_picks_up_peer_sessions_after_reconnect(503, json!({ "message": "The box is starting." }));
}

#[test]
fn a_session_list_picks_up_peer_sessions_after_the_box_updates() {
    session_list_picks_up_peer_sessions_after_reconnect(200, json!({ "kind": "mac", "name": "Mac mini", "features": [] }));
}

fn session_list_picks_up_peer_sessions_after_reconnect(status: u16, initial_info: Value) {
    let box_ = StandIn::default();
    box_.state().session_info = Some((status, initial_info));
    let client = BoxClient::new(box_.clone());
    let follow = client.follow_sessions(at_once());
    let ListUpdate::Listing(first) = follow.next_blocking().unwrap() else { panic!("the local list") };
    assert_eq!(first.sidebar().chats, ["ses_here"]);

    // The next connection can read the capabilities of the box that now answers.
    box_.state().session_info = Some((200, json!({ "kind": "mac", "name": "Mac mini", "features": ["line.merged-sessions", "line.merged-sessions.changes"] })));
    box_.restart();
    let ListUpdate::Listing(next) = follow.next_blocking().unwrap() else { panic!("the list after reconnect") };
    assert_eq!(next.sidebar().chats, ["ses_peer", "ses_here"]);
    assert_eq!(next.computer_of("ses_peer").unwrap().name, "Another Mac");
    follow.stop();
    box_.drop_stream();
}

/// A box that can say only what changed in the merged list is asked for that: each line after the
/// first has only the sessions changed (or gone), and the list taken from them is the box's, the
/// rest as it was (#5346).
#[test]
fn the_merged_list_takes_only_the_sessions_changed_where_its_box_says_only_those() {
    let box_ = StandIn::default();
    box_.state().session_info = Some((200, json!({ "kind": "mac", "name": "Mac mini", "features": ["line.merged-sessions", "line.merged-sessions.changes"] })));
    let client = BoxClient::new(box_.clone());
    let follow = client.follow_sessions(at_once());
    let ListUpdate::Listing(first) = follow.next_blocking().unwrap() else { panic!("the merged list") };
    assert_eq!(first.sidebar().chats, ["ses_peer", "ses_here"]);
    let route = kuvo_box::sessions::MERGED_SESSIONS_CHANGES_ROUTE;
    assert!(box_.state().names.contains_key(route), "{:?}", box_.state().names);

    // One renamed: only it comes, and the other stays as it was.
    box_.push(route, json!({ "at": "line-0", "archivedGroups": [], "unreadSessions": [], "sessions": {
        "ses_here": { "kind": "chat", "directory": "/chats", "created": 1, "updated": 3, "title": "Renamed" },
    } }));
    let ListUpdate::Listing(renamed) = follow.next_blocking().unwrap() else { panic!("the list renamed") };
    assert_eq!(renamed.sidebar().chats, ["ses_here", "ses_peer"]);
    assert_eq!(renamed.facts("ses_here").unwrap().title.as_deref(), Some("Renamed"));
    assert_eq!(renamed.computer_of("ses_peer").unwrap().name, "Another Mac");

    // One gone: only it goes.
    box_.push(route, json!({ "at": "line-0", "archivedGroups": [], "unreadSessions": [], "gone": ["ses_peer"] }));
    let ListUpdate::Listing(left) = follow.next_blocking().unwrap() else { panic!("the list without it") };
    assert_eq!(left.sidebar().chats, ["ses_here"]);
    assert_eq!(left.facts("ses_here").unwrap().title.as_deref(), Some("Renamed"));
    follow.stop();
    box_.drop_stream();
}

/// A box from before `changes=rows` is asked the same route: it reads it without the query and
/// says the whole merged list on every line, each `full`, so one left out is gone from the list.
#[test]
fn the_merged_list_from_a_box_before_row_changes_is_taken_whole_on_every_line() {
    let box_ = StandIn::default();
    box_.state().session_info = Some((200, json!({ "kind": "mac", "name": "Mac mini", "features": ["line.merged-sessions"] })));
    let client = BoxClient::new(box_.clone());
    let follow = client.follow_sessions(at_once());
    let ListUpdate::Listing(first) = follow.next_blocking().unwrap() else { panic!("the merged list") };
    assert_eq!(first.sidebar().chats, ["ses_peer", "ses_here"]);
    let route = kuvo_box::sessions::MERGED_SESSIONS_CHANGES_ROUTE;
    assert!(box_.state().names.contains_key(route), "{:?}", box_.state().names);

    // The whole list again, without the other computer's: it's gone, not kept from before.
    box_.push(route, json!({ "at": "line-0", "full": true, "archivedGroups": [], "unreadSessions": [], "sessions": {
        "ses_here": { "kind": "chat", "directory": "/chats", "created": 1, "updated": 3, "title": "Renamed" },
    } }));
    let ListUpdate::Listing(whole) = follow.next_blocking().unwrap() else { panic!("the whole list") };
    assert_eq!(whole.sidebar().chats, ["ses_here"]);
    assert_eq!(whole.facts("ses_here").unwrap().title.as_deref(), Some("Renamed"));
    follow.stop();
    box_.drop_stream();
}

/// When each group chat was made is asked for only of a box that can say: one from before refuses to
/// be asked, and an app from before a list that says it.
#[test]
fn when_group_chats_were_made_is_asked_only_of_a_box_that_can_say() {
    for (features, asked) in [(json!(["group_chats", "group_chats.created"]), "?created=1"), (json!(["group_chats"]), "")] {
        let box_ = StandIn::default();
        box_.state().session_info = Some((200, json!({ "kind": "mac", "name": "Mac mini", "features": features })));
        let feed = BoxClient::new(box_.clone()).follow_group_chats();
        let route = format!("kuvo/group_chats/stream{asked}");
        for _ in 0..500 {
            if box_.state().names.contains_key(&route) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let names = box_.state().names.clone();
        assert!(names.contains_key(&route) && names.keys().filter(|name| name.starts_with("kuvo/group_chats")).count() == 1, "{names:?}");
        drop(feed);
        box_.drop_stream();
    }
}

fn at_once() -> Timing {
    Timing { retry_after: Duration::ZERO, most: Duration::ZERO, ..Timing::default() }
}

fn event(kind: &str, data: Value) -> Value {
    let mut data = data;
    data["sessionID"] = json!(SESSION);
    json!({ "id": "evt", "type": kind, "created": 5, "data": data })
}

fn user(id: &str, text: &str, at: f64) -> Value {
    json!({ "type": "user", "id": id, "time": { "created": at }, "text": text })
}

fn assistant(id: &str, text: &str, at: f64) -> Value {
    json!({ "type": "assistant", "id": id, "time": { "created": at, "completed": at + 1.0 }, "agent": "build", "model": { "providerID": "p", "id": "m" }, "content": [{ "type": "text", "text": text }], "finish": "stop" })
}

fn words(update: &ConversationUpdate) -> Option<(String, String)> {
    let ConversationUpdate::Conversation(conversation) = update else { return None };
    match conversation.messages.last()? {
        Message::Assistant(step) => Some((step.id.clone(), step.content.iter().filter_map(|content| if let Content::Text(text) = content { Some(text.as_str()) } else { None }).collect())),
        _ => None,
    }
}

/// Waits for the conversation to show step `id` saying `said`.
fn shows(follow: &kuvo_box::Follow<ConversationUpdate>, id: &str, said: &str) -> ConversationUpdate {
    loop {
        let update = follow.next_blocking().expect("the conversation goes on");
        assert!(!matches!(update, ConversationUpdate::Failed(_) | ConversationUpdate::Gone(_)), "nothing fails while the box is only restarting or slow: {update:?}");
        if words(&update).is_some_and(|(step, text)| step == id && text == said) {
            return update;
        }
    }
}

/// A step's words, streamed as the engine streams them; its engine keeps the step mid-reply, its
/// block with none of its words yet, as a read finds it.
fn stream_step(box_: &StandIn, step: &str, words: &[&str]) {
    {
        let mut state = box_.state();
        let at = state.messages.len() as f64 + 1.0;
        state.messages.push(json!({ "type": "assistant", "id": step, "time": { "created": at }, "agent": "build", "model": {}, "content": [{ "type": "text", "text": "" }] }));
    }
    box_.push(EVENTS, event("session.step.started", json!({ "assistantMessageID": step })));
    box_.push(EVENTS, event("session.text.started", json!({ "assistantMessageID": step, "ordinal": 0 })));
    // (`at`: where in the block's words each delta starts.)
    let mut at = 0;
    for word in words {
        box_.push(EVENTS, event("session.text.delta", json!({ "assistantMessageID": step, "ordinal": 0, "delta": word, "at": at })));
        at += word.chars().count();
    }
}

fn started(box_: &StandIn) -> (BoxClient, kuvo_box::Follow<ConversationUpdate>) {
    let client = BoxClient::new(box_.clone());
    let follow = client.follow_conversation(SESSION, at_once());
    // Its first read, then its events on the line.
    loop {
        if let ConversationUpdate::Conversation(shown) = follow.next_blocking().unwrap()
            && !shown.messages.is_empty()
        {
            break;
        }
    }
    while !box_.state().names.contains_key(EVENTS) {
        std::thread::yield_now();
    }
    (client, follow)
}

/// Hold the catch-up read while the line is open, then let the read and the refusal
/// arrive in either order. The view hasn't taken either update yet.
fn refused_events(refuse_first: bool) {
    let box_ = StandIn::default();
    box_.state().messages = vec![user("msg_1", "Run the tests", 1.0)];
    let (client, follow) = started(&box_);
    let counts = client.follow_waiting();
    let route = "kuvo/setup/waiting/counts/events";
    until("both topics on the line", || box_.state().names.contains_key(route));

    let (reading, started_read) = channel();
    let (release, held) = channel();
    box_.state().blocked_read = Some((reading, held));
    box_.state().messages.push(assistant("msg_2", "Passed.", 2.0));
    box_.push(EVENTS, event("session.message.updated", json!({})));
    started_read.recv_timeout(Duration::from_secs(5)).unwrap();

    let refuse = || {
        {
            let state = box_.state();
            let line = json!({ "t": state.names[EVENTS], "refused": { "status": 403, "message": "Events denied." } });
            state.live.as_ref().unwrap().send(format!("{line}\n").into_bytes()).unwrap();
        }
        // The next topic on the same line proves the refusal was processed.
        box_.push(route, json!({ "sessions": 4, "bots": 2, "queue": 1 }));
        until("the count after the refusal", || matches!(counts.updates().try_recv(), Ok(kuvo_box::follow::Followed::Now(now)) if now.sessions == 4));
    };
    if refuse_first {
        refuse();
    }
    release.send(()).unwrap();
    if !refuse_first {
        until("the unread reply", || !follow.updates().is_empty());
        refuse();
    }

    // Stop waits for no consumer. Once closed, only the final updates remain.
    follow.stop();
    until("the follow to end", || follow.updates().is_closed());
    let reply = follow.updates().try_recv().expect("the latest reply");
    assert_eq!(words(&reply), Some(("msg_2".into(), "Passed.".into())), "{reply:?}");
    if !refuse_first {
        let ConversationUpdate::Failed(Error::Refused(why)) = follow.updates().try_recv().unwrap() else { panic!("expected a refusal") };
        assert_eq!(why.status, 403);
        assert_eq!(why.message, "Events denied.");
    }
    assert_eq!(follow.next_blocking(), None);
    counts.stop();
    box_.drop_stream();
}

#[test]
fn refused_events_leave_the_unread_reply_before_the_error() {
    refused_events(false);
}

#[test]
fn a_reply_after_refused_events_supersedes_the_old_error() {
    refused_events(true);
}

#[test]
fn a_conversations_live_turn_keeps_arriving_across_a_box_restart_and_a_slow_box() {
    let box_ = StandIn::default();
    box_.state().messages = vec![user("msg_1", "Run the tests", 1.0)];
    let (_client, follow) = started(&box_);
    // The box is under heavy load: every request takes a while. What it pushes still comes.
    box_.state().slow = Duration::from_millis(150);
    stream_step(&box_, "msg_2", &["Run", "ning"]);
    shows(&follow, "msg_2", "Running");

    // It starts again (an update) while the turn goes on: what it did meanwhile is read once its
    // line is back, and the turn keeps streaming after.
    box_.restart();
    box_.state().messages = vec![user("msg_1", "Run the tests", 1.0), assistant("msg_2", "Running them now.", 2.0), user("msg_3", "Are you stuck?", 4.0)];
    loop {
        let update = follow.next_blocking().unwrap();
        assert!(!matches!(update, ConversationUpdate::Failed(_)), "a restart isn't said as a failure: {update:?}");
        if let ConversationUpdate::Conversation(shown) = &update
            && shown.messages.last().is_some_and(|message| message.id() == "msg_3")
        {
            break;
        }
    }
    while !box_.state().names.contains_key(EVENTS) || box_.state().live.is_none() {
        std::thread::yield_now();
    }
    stream_step(&box_, "msg_4", &["No, ", "done."]);
    shows(&follow, "msg_4", "No, done.");
}

#[test]
fn a_reconnect_gets_what_was_missed_from_where_it_was() {
    let box_ = StandIn::default();
    box_.state().messages = vec![user("msg_1", "Hi", 1.0)];
    let (_client, follow) = started(&box_);
    stream_step(&box_, "msg_2", &["A"]);
    shows(&follow, "msg_2", "A");
    let heard = box_.state().sent.len();
    let reads = box_.state().reads;

    // The connection drops; the box goes on, and its line keeps what it sends.
    box_.drop_stream();
    box_.push(EVENTS, event("session.text.delta", json!({ "assistantMessageID": "msg_2", "ordinal": 0, "delta": "B", "at": 1 })));
    box_.push(EVENTS, event("session.text.delta", json!({ "assistantMessageID": "msg_2", "ordinal": 0, "delta": "C", "at": 2 })));
    shows(&follow, "msg_2", "ABC");
    // Opened again from where it was, and given what it missed: nothing read again for it.
    let opened = box_.opened();
    assert!(opened.last().unwrap().contains(&format!("&line=line-0&after={heard}")), "{opened:?}");
    assert_eq!(box_.state().reads, reads);
}

#[test]
fn only_the_lines_silence_says_the_box_is_gone() {
    let box_ = StandIn::default();
    box_.state().messages = vec![user("msg_1", "Hi", 1.0)];
    let client = BoxClient::new(box_.clone());
    let line = client.line();
    line.set_timing(LineTiming { quiet: Duration::from_millis(40), retry_after: Duration::from_millis(5), most: Duration::from_millis(5), ..LineTiming::default() });
    let (_client, _follow) = (client.clone(), client.follow_conversation(SESSION, at_once()));
    while !line.heard_within(Duration::from_secs(3600)) {
        std::thread::yield_now();
    }
    assert!(!line.silent_for(Duration::from_secs(3600)), "heard: not gone");
    // Gone for real: nothing comes on its line, and it can't be opened again.
    box_.state().down = true;
    box_.drop_stream();
    while !line.silent_for(Duration::from_millis(100)) {
        std::thread::yield_now();
    }
    assert!(!line.heard_within(Duration::from_millis(100)));
}

#[test]
fn a_computer_still_on_the_release_before_the_line_is_waited_for_never_said_to_need_a_newer_kuvo() {
    // (The update to beta.44: the app was new, its computer's Kuvo still the one before, mid-switch.)
    let box_ = StandIn::default();
    box_.state().before_the_line = true;
    let client = BoxClient::new(box_.clone());
    client.line().set_timing(LineTiming { retry_after: Duration::from_millis(5), most: Duration::from_millis(5), ..LineTiming::default() });
    let follow = client.follow_computers();
    // It's asked, and turned down, more than once while it switches.
    while box_.opened().iter().filter(|path| path.starts_with("kuvo/line")).count() < 3 {
        std::thread::yield_now();
    }
    // It's on the new release now: the list comes, and it's the first thing the view hears.
    box_.state().before_the_line = false;
    while !box_.state().names.contains_key("kuvo/computers/events") || box_.state().live.is_none() {
        std::thread::yield_now();
    }
    box_.push("kuvo/computers/events", json!({ "computers": [{ "key": "mini", "name": "Mac mini", "reach": "connected" }] }));
    match follow.next_blocking().expect("the list comes") {
        kuvo_box::follow::Followed::Now(list) => assert_eq!(list.computers.iter().map(|computer| computer.name.as_str()).collect::<Vec<_>>(), ["Mac mini"]),
        kuvo_box::follow::Followed::Failed(error) => panic!("a computer that's updating is never an error: {error}"),
    }
}

#[test]
fn library_follows_a_filtered_setup_topic_on_every_connection() {
    let box_ = StandIn::default();
    let client = BoxClient::new(box_.clone());
    client.line().set_timing(LineTiming { retry_after: Duration::ZERO, ..LineTiming::default() });
    let follow = client.follow_library(&kuvo_box::library::LibraryQuery {
        source: Some("bot_ada".into()),
        kind: Some(kuvo_box::library::LibraryKind::Document),
        words: "board brief".into(),
    });
    for _ in 0..2 {
        match follow.next_blocking().expect("the Library comes") {
            kuvo_box::follow::Followed::Now(list) => assert_eq!(list.computers[0].name, "Mac mini"),
            kuvo_box::follow::Followed::Failed(error) => panic!("{error}"),
        }
        box_.restart();
    }
    let expected = "kuvo/setup/library/events?source=bot_ada&kind=document&q=board%20brief";
    for path in box_.opened().iter().take(2) {
        let watch = query(path, "watch").expect("the line takes its topics");
        let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(watch).unwrap();
        let watch: HashMap<String, String> = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(watch.values().map(String::as_str).collect::<Vec<_>>(), [expected]);
    }
}

/// A box that starts again and can't say its waiting counts yet (`503`, its saved items not open)
/// says so on the counts' follow, so what was kept isn't drawn as confirmed; the next line it
/// sends is the counts again.
#[test]
fn waiting_counts_say_a_restarted_box_is_still_starting_until_its_next_line() {
    let box_ = StandIn::default();
    let client = BoxClient::new(box_.clone());
    let follow = client.follow_waiting();
    assert!(matches!(follow.next_blocking(), Some(kuvo_box::follow::Followed::Now(waiting)) if waiting.sessions == 1));

    box_.state().counts_starting = true;
    box_.restart();
    until("the restarted box's word on the counts", || !follow.updates().is_empty());
    match follow.updates().try_recv().ok() {
        Some(kuvo_box::follow::Followed::Failed(Error::Refused(refusal))) => {
            assert_eq!(refusal.status, 503);
            assert_eq!(refusal.message, "The Work Queue is still starting.");
        }
        other => panic!("the counts unconfirmed while it starts, not {other:?}"),
    }

    box_.push("kuvo/setup/waiting/counts/events", json!({ "sessions": 4, "bots": 2, "queue": 1 }));
    assert!(matches!(follow.next_blocking(), Some(kuvo_box::follow::Followed::Now(waiting)) if (waiting.sessions, waiting.bots, waiting.queue) == (4, 2, 1)));
    follow.stop();
    box_.drop_stream();
}

#[test]
fn setup_waiting_counts_include_a_peers_ask_on_first_draw() {
    let client = BoxClient::new(StandIn::default());
    let follow = client.follow_waiting();
    match follow.next_blocking().expect("the waiting count comes") {
        kuvo_box::follow::Followed::Now(waiting) => assert_eq!(waiting.sessions, 1),
        kuvo_box::follow::Followed::Failed(error) => panic!("{error}"),
    }
}

#[test]
fn activity_outputs_follow_the_setup_topic_and_keep_the_owner() {
    let client = BoxClient::new(StandIn::default());
    let follow = client.follow_session_outputs("ses_root");
    match follow.next_blocking().expect("the outputs come") {
        kuvo_box::follow::Followed::Now(outputs) => {
            assert_eq!(outputs.artifacts.len(), 1);
            assert_eq!(outputs.artifacts[0].computer.as_ref().unwrap().id, "mini");
        }
        kuvo_box::follow::Followed::Failed(error) => panic!("{error}"),
    }
}

#[test]
fn notifications_follow_one_setup_history_with_stable_origins() {
    let box_ = StandIn::default();
    let client = BoxClient::new(box_.clone());
    client.line().set_timing(LineTiming { retry_after: Duration::ZERO, ..LineTiming::default() });
    let follow = client.follow_setup_notices();
    for _ in 0..2 {
        match follow.next_blocking().expect("the notice history comes") {
            kuvo_box::follow::Followed::Now(history) => {
                assert_eq!(history.origins[0].computer.id, "mini");
                assert_eq!(history.notices[0].computer.id, "mini");
                assert_eq!(history.notices[0].told.id, "notice_1");
            }
            kuvo_box::follow::Followed::Failed(error) => panic!("{error}"),
        }
        box_.restart();
    }
}

/// The real resident opens, resumes, and changes a line through this client's recorded HTTP
/// transport. Area fixtures above continue to exercise conversation and merged-list behavior.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
#[ignore = "set KUVO_BOX_BIN to a built Rust kuvo-box"]
fn the_desktop_reads_and_resumes_a_real_residents_line() {
    use std::io::BufRead;
    use std::process::{Child, Command, Stdio};
    use kuvo_box::local::{LocalServer, Speaker};

    struct Resident(Child);
    impl Drop for Resident {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    let binary = std::env::var_os("KUVO_BOX_BIN").expect("path to kuvo-box");
    // Its home, and a user folder of its own beside it: never this account's ~/.claude or ~/.codex.
    let scratch = tempfile::tempdir().unwrap();
    let home = scratch.path().join("home");
    let user = scratch.path().join("user");
    std::fs::create_dir(&user).unwrap();
    let mut server = Resident(Command::new(binary).arg("serve").env_clear()
        .env("KUVO_HOME", &home).env("HOME", &user).env("USERPROFILE", &user)
        .stdin(Stdio::null()).stdout(Stdio::piped()).spawn().unwrap());
    let (sent, ready) = channel();
    let mut stdout = BufReader::new(server.0.stdout.take().unwrap());
    std::thread::spawn(move || {
        let mut announcement = String::new();
        stdout.read_line(&mut announcement).unwrap();
        sent.send(announcement).unwrap();
    });
    let ready: Value = serde_json::from_str(&ready.recv_timeout(Duration::from_secs(10)).unwrap()).unwrap();
    assert!(ready["url"].as_str().unwrap().starts_with("http://127.0.0.1:"));

    let local = LocalServer::recorded(home.as_path(), Speaker::Mac, "fixture");
    let topics = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(br#"{"info":"kuvo/info"}"#);
    let mut stream = local.open(&Request::get(format!("kuvo/line?watch={topics}")), &|_| true).unwrap();
    let read = |stream: &mut Stream| -> Value {
        let mut line = String::new();
        stream.reader.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    };
    let hello = read(&mut stream);
    assert_eq!(hello["hello"]["fresh"], true);
    let id = hello["hello"]["line"].as_str().unwrap();
    let info = read(&mut stream);
    assert_eq!((info["t"].as_str(), info["n"].as_u64()), (Some("info"), Some(1)));
    let features = info["d"]["features"].as_array().unwrap();
    assert!(features.contains(&json!("info")));
    assert!(features.contains(&json!("line")));
    drop(stream);
    let mut resumed = local.open(&Request::get(format!("kuvo/line?watch={topics}&line={id}&after=0")), &|_| true).unwrap();
    assert_eq!(read(&mut resumed)["hello"], json!({"fresh":false,"line":id,"beat":5000}));
    assert_eq!(read(&mut resumed), info);
    let reply = local.send(&Request::post("kuvo/line/watch", json!({"line":id,"watch":{"missing":"kuvo/not-installed"}}))).unwrap();
    assert_eq!(reply.status, 200);
    assert_eq!(read(&mut resumed), json!({"n":2,"t":"missing","refused":{"status":404,"message":"{}","said":{}}}));
    drop(resumed);

    let client = BoxClient::new(local);
    let waiting = client.follow_waiting();
    let updates = waiting.updates().clone();
    let (send, update) = channel();
    std::thread::spawn(move || { let _ = send.send(updates.recv_blocking()); });
    // This home has no session list yet. Unlike the missing topic above,
    // the counts route is installed and says why it can't answer.
    assert!(matches!(
        update.recv_timeout(Duration::from_secs(10)).unwrap().unwrap(),
        kuvo_box::follow::Followed::Failed(Error::Refused(refusal))
            if refusal.status == 503 && refusal.message == "The waiting counts aren’t ready yet."
    ));
    assert!(client.line().heard_within(Duration::from_secs(10)));
}

/// The local transport supplies a stand-in peer without involving the network.
#[derive(Default)]
struct PeerRoutes(Mutex<Option<Arc<StandIn>>>);

impl Transport for PeerRoutes {
    fn send(&self, _: &Request) -> kuvo_box::Result<Response> { Err(Error::Unreachable("Not used".into())) }
    fn open(&self, _: &Request, _: &dyn Fn(Closer) -> bool) -> kuvo_box::Result<Stream> { Err(Error::Unreachable("Not used".into())) }
    fn streams(&self) -> bool { true }
    fn describe(&self) -> String { "MacBook".into() }
    fn peer(&self, key: &str) -> Option<Arc<dyn Transport>> {
        (key == "mini").then(|| self.0.lock().unwrap().clone()).flatten().map(|peer| peer as Arc<dyn Transport>)
    }
}

fn until(what: &str, check: impl Fn() -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !check() {
        assert!(std::time::Instant::now() < deadline, "waiting for {what}");
        std::thread::yield_now();
    }
}

#[test]
fn bot_and_sidebar_watches_share_the_line_and_keep_receiving_after_relink() {
    use kuvo_box::areas::Computer;
    use kuvo_box::boxes::{Boxes, Options};
    use kuvo_box::follow::Followed;
    use kuvo_box::link::{MemoryKeeper, stand_in::Relay};

    let routes = Arc::new(PeerRoutes::default());
    let boxes = Boxes::new(Options {
        nearest: Some(routes.clone()), keeper: Arc::new(MemoryKeeper::default()),
        dial: Relay::new().dial(), name: "MacBook".into(), app: "test".into(),
        kept: None, timing: Default::default(),
    });
    let computer = |address: &str| Computer { key: "mini".into(), name: "Mac mini".into(), address: Some(address.into()), ..Default::default() };
    let bot = boxes.nearest().unwrap().peer_for_owner("mini", "Mac mini");
    let line = bot.line();
    line.set_timing(LineTiming { retry_after: Duration::from_millis(5), most: Duration::from_millis(5), ..Default::default() });
    let first = Arc::new(StandIn::default());
    *routes.0.lock().unwrap() = Some(first.clone());
    boxes.take(&[computer("first")], true);
    let direct = boxes.client("mini").unwrap();
    let sidebar = direct.follow_waiting();
    until("sidebar's topic", || first.state().names.contains_key("kuvo/setup/waiting/counts/events"));
    let activity = bot.follow_session_background(SESSION);
    until("bot's topic", || first.state().names.contains_key("kuvo/work/background/ses_1/events?changes=fields"));
    assert_eq!(first.opened().len(), 1, "both views should watch a single event stream");

    // While the old line's watch update is in flight, replace the connection.
    let (started, on_started) = channel();
    let (release, on_release) = channel();
    first.state().blocked_watch = Some((started, on_release));
    let usage = direct.follow_usage();
    on_started.recv_timeout(Duration::from_secs(5)).expect("the old line's watch POST");
    *routes.0.lock().unwrap() = None;
    boxes.take(&[computer("unlinked")], true);
    assert!(first.state().live.is_none(), "the old event stream was closed");
    let second = Arc::new(StandIn::default());
    *routes.0.lock().unwrap() = Some(second.clone());
    boxes.take(&[computer("second")], true);
    until("both topics on the replacement", || {
        let state = second.state();
        state.names.contains_key("kuvo/setup/waiting/counts/events") && state.names.contains_key("kuvo/work/background/ses_1/events?changes=fields")
    });
    // Wait for an event actually delivered on the replacement, not merely its open request.
    second.push("kuvo/setup/waiting/counts/events", json!({"sessions": 3, "bots": 0, "queue": 0}));
    until("the replacement stream is live", || {
        matches!(sidebar.updates().try_recv(), Ok(Followed::Now(waiting)) if waiting.sessions == 3)
    });
    // The old POST's failure must not close the replacement stream. Adding a fourth
    // topic forces its response to be processed before this topic is received.
    release.send(()).unwrap();
    let computers = direct.follow_computers();
    until("the fourth topic", || second.state().names.contains_key("kuvo/computers/events"));
    second.push("kuvo/setup/waiting/counts/events", json!({"sessions": 7, "bots": 0, "queue": 0}));
    second.push("kuvo/work/background/ses_1/events?changes=fields", json!({
        "commands": [{"id": "cmd_1", "command": "run tests", "started": 1}]
    }));
    until("new bot activity", || !activity.updates().is_empty());
    let Followed::Now(background) = activity.updates().try_recv().unwrap() else { panic!("activity from replacement") };
    assert_eq!(background.commands.iter().map(|command| command.command.as_str()).collect::<Vec<_>>(), ["run tests"]);
    until("new sidebar count", || {
        matches!(sidebar.updates().try_recv(), Ok(Followed::Now(waiting)) if waiting.sessions == 7)
    });
    assert_eq!(second.opened().len(), 1);
    activity.stop();
    sidebar.stop();
    usage.stop();
    computers.stop();
    boxes.take(&[], true);
    assert!(second.state().live.is_none(), "removal closes the line as well");
}

/// What didn't reach a box waits to hear from it again (`Line::next_heard`): the line stays open
/// for it though nothing follows that box any more, and its `hello` as it comes back, or a
/// heartbeat, tells it (docs/architecture/message-delivery.md, "Who retries").
#[test]
fn a_waiter_keeps_the_line_and_hears_the_box_come_back() {
    let box_ = StandIn::default();
    box_.state().messages = vec![user("msg_1", "Hi", 1.0)];
    let client = BoxClient::new(box_.clone());
    let line = client.line();
    line.set_timing(LineTiming { quiet: Duration::from_millis(200), retry_after: Duration::from_millis(5), most: Duration::from_millis(20), linger: Duration::from_millis(5), ..LineTiming::default() });
    let follow = client.follow_conversation(SESSION, at_once());
    until("the conversation followed", || box_.state().names.contains_key(EVENTS) && box_.state().live.is_some());
    // The box goes away. What it sent before (its hello among it) may still be unread on the line:
    // something starts waiting once the line has read to the end and tries the box again, as a
    // message that didn't reach the box does. Then the conversation is closed: nothing follows it.
    box_.state().down = true;
    let before = box_.opened().len();
    box_.drop_stream();
    until("the line to try the box again", || box_.opened().len() > before);
    let heard = line.next_heard();
    drop(follow);
    let (told, hears) = channel();
    let waiting = std::thread::spawn(move || {
        heard.recv_blocking();
        let _ = told.send(());
    });
    let tries = box_.opened().len();
    until("the line to keep trying while something waits on it (not let go of)", || box_.opened().len() >= tries + 3);
    assert!(hears.try_recv().is_err(), "told while the box was away");
    // It's back: its hello says so.
    box_.state().down = false;
    hears.recv_timeout(Duration::from_secs(5)).expect("not told as the box came back");
    waiting.join().unwrap();

    // A heartbeat tells one waiting while the line is open.
    let _follow = client.follow_conversation(SESSION, at_once());
    until("the conversation followed again", || box_.state().names.contains_key(EVENTS) && box_.state().live.is_some());
    let heard = line.next_heard();
    let (told, hears) = channel();
    let waiting = std::thread::spawn(move || {
        heard.recv_blocking();
        let _ = told.send(());
    });
    let live = box_.state().live.clone().unwrap();
    live.send(format!("{}\n", json!({ "beat": 0 })).into_bytes()).unwrap();
    hears.recv_timeout(Duration::from_secs(5)).expect("not told by a heartbeat");
    waiting.join().unwrap();
}

#[test]
fn activity_catches_up_by_fields_and_repairs_just_the_page_that_missed_an_edit() {
    use kuvo_box::follow::Followed;
    use kuvo_protocol::activity::Change;
    const SUB: &str = "kuvo/work/subagents/ses_1/events?changes=fields";
    const WAKES: &str = "kuvo/wakes/ses_1/events?changes=fields";
    let source = StandIn::default();
    let client = BoxClient::new(source.clone());
    let feed = client.follow_subagents(SESSION);
    let wakes = client.follow_wake_schedule(SESSION);
    until("two sections", || source.state().names.len() == 2);
    // Beta 104 ignores the query, supplies its own words and has no revision.
    source.push(WAKES, json!({"wakes":[{"id":"w","due":100,"dueWords":"due now","summary":"Run"}],"watches":[],"paused":false}));
    until("older box", || matches!(wakes.updates().try_recv(), Ok(Followed::Now(page))
        if page.wakes[0].due_words.as_deref() == Some("due now")));

    let done: Vec<_> = (0..2000).map(|n| json!({
        "session":format!("ses_{n}"), "title":"Earlier", "ended":1000, "state":"finished"
    })).collect();
    let old = json!({"active": [], "done":done});
    source.push(SUB, json!({"revision":"a","page":old}));
    until("all rows", || matches!(feed.updates().try_recv(), Ok(Followed::Now(page))
        if page.done.len() == 2000 && page.done[0].ended_short.is_some()));
    let mut new = old.clone();
    let rows = new["done"].as_array_mut().unwrap();
    rows.remove(1);
    let mut moved = rows.pop().unwrap();
    moved["title"] = "Changed".into();
    rows.insert(0, moved);
    rows.push(json!({"session":"ses_last","ended":1200,"state":"failed"}));
    let delta = json!({"revision":"b","since":"a","changes":Change::between(&old, &new)});
    eprintln!("Activity, remove, move, rename and add in 2,000 rows: {} B", delta.to_string().len());
    assert!(delta.to_string().len() < 400);
    source.push(SUB, delta);
    until("one row added, one gone and one moved and renamed", || matches!(feed.updates().try_recv(),
        Ok(Followed::Now(page)) if page.done.len() == 2000 && page.done[0].title == "Changed"
        && page.done[0].session == "ses_1999" && page.done[2].session == "ses_2" && page.done[1999].session == "ses_last"));
    source.push(SUB, json!({"revision":"d","since":"c","changes":{"fields":{}}}));
    until("just that page requested", || {
        let state = source.state();
        state.names.contains_key(WAKES) && state.names.keys().any(|path| path.starts_with(&format!("{SUB}&reset=")))
    });
    let reset = source.state().names.keys().find(|path| path.starts_with(SUB)).unwrap().clone();
    assert_eq!(source.opened().len(), 1);
    // Lose the line while the repair is outstanding. The original subscription could
    // still be running on the box, so keep asking for the repair until a page arrives.
    source.drop_stream();
    until("reconnected during repair", || source.opened().len() >= 2);
    assert!(source.state().names.contains_key(&reset));
    source.push(&reset, json!({"revision":"e","page":old}));
    until("repaired", || matches!(feed.updates().try_recv(), Ok(Followed::Now(page))
        if page.done[0].title == "Earlier"));
    source.drop_stream();
    until("reconnected after repair", || source.opened().len() >= 3);
    assert!(source.state().names.contains_key(&format!("{SUB}&since=e")));
}

/// The line is gone, the box still has the last page. A stale opening revision
/// would either send the page again or put the wrong delta on top of it.
#[test]
fn activity_reopens_with_the_revision_drawn_just_before_the_drop() {
    use kuvo_box::follow::Followed;
    const ROUTE: &str = "kuvo/work/subagents/ses_1/events?changes=fields";
    let source = StandIn::default();
    let client = BoxClient::new(source.clone());
    let feed = client.follow_subagents(SESSION);
    until("the subagent feed", || source.state().names.contains_key(ROUTE));
    let old = json!({"active":[], "done":[{"session":"ses_task","ended":1000,"state":"finished","title":"Earlier"}]});
    let mut new = old.clone();
    new["done"][0]["title"] = "Current".into();
    source.push(ROUTE, json!({"revision":"a","page":old}));
    source.push(ROUTE, json!({"revision":"b","since":"a","changes":kuvo_protocol::activity::Change::between(&old,&new)}));
    until("changed title", || matches!(feed.updates().try_recv(), Ok(Followed::Now(page)) if page.done[0].title == "Current"));
    source.restart();
    until("fresh line", || source.opened().len() >= 2);
    let resumed = format!("{ROUTE}&since=b");
    assert!(source.state().names.contains_key(&resumed), "resume from the last edit");
    source.push(&resumed, json!({"revision":"c","since":"b","changes":{"fields":{}}}));
    source.push(&resumed, json!({"revision":"d","since":"c","changes":kuvo_protocol::activity::Change::between(&new,&old)}));
    until("the next change with no page in between", || matches!(feed.updates().try_recv(),
        Ok(Followed::Now(page)) if page.done[0].title == "Earlier"));
    source.drop_stream();
    until("resumable line", || source.opened().len() >= 3);
    assert!(source.state().names.contains_key(&format!("{ROUTE}&since=d")));
}

#[test]
fn checked_steps_stay_on_the_line_until_an_output_or_text_is_missing() {
    let source = StandIn::default();
    source.state().messages = vec![user("msg_1", "Run the tests", 1.0)];
    let (_client, follow) = started(&source);
    stream_step(&source, "msg_2", &["Ready ✓"]);
    shows(&follow, "msg_2", "Ready ✓");
    let reads = source.state().reads;
    let check = |text: &str| kuvo_wire::keys::encode(&kuvo_wire::json::digest(&json!(text)));
    let push = |kind, mut data: Value| {
        data["assistantMessageID"] = json!("msg_2");
        source.push(EVENTS, event(kind, data));
    };
    push("session.text.ended", json!({"ordinal":0,"textCheck":check("Ready ✓")}));
    push("session.tool.input.started", json!({"id":"run","name":"bash"}));
    push("session.tool.called", json!({"id":"run","tool":{
        "type":"tool","id":"run","name":"bash","title":"Ran tests","doing":"Running tests",
        "state":{"input":{},"status":"running","metadata":{"output":"a✓"}}
    }}));
    push("session.tool.progress", json!({"id":"run","metadata":{},"output":{"at":4,"check":check("a✓"),"delta":"b"}}));
    let shown = |expected: &str, title: &str| until("the tool and its label", || {
        let Ok(ConversationUpdate::Conversation(now)) = follow.updates().try_recv() else { return false };
        matches!(now.messages.last(), Some(Message::Assistant(step)) if step.content.iter().any(|part|
            matches!(part, Content::Tool { state, title: Some(label), .. } if state["metadata"]["output"] == expected && label == title)))
    });
    shown("a✓b", "Ran tests");
    push("session.tool.success", json!({"id":"run","tool":{
        "type":"tool","id":"run","name":"bash","title":"Passed",
        "state":{"input":{},"status":"completed","metadata":{},"content":[{"type":"text"}]}
    },"output":{"at":5,"check":check("a✓b"),"delta":""},"outputParts":[0]}));
    push("session.step.ended", json!({"marked":true,"finish":"stop"}));
    shown("a✓b", "Passed");
    assert_eq!(source.state().reads, reads);

    // A same-length but different block cannot be confirmed by a final mark.
    source.state().messages[1] = assistant("msg_2", "Other ✓", 2.0);
    push("session.text.ended", json!({"ordinal":0,"textCheck":check("Other ✓")}));
    shows(&follow, "msg_2", "Other ✓");
    assert_eq!(source.state().reads, reads + 1);
    assert_eq!(source.opened().len(), 1);
}
