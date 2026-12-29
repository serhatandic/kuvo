//! A draft left with this box whose handoff reached its conversation but whose answer was lost:
//! it waits in the conversation's queue and in the outbox at once. Taking it back or editing it
//! must act on the queue's copy, never hand back words that then go twice (#5107).

use std::{
    io,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use http::{HeaderMap, Method, StatusCode};
use http_body_util::BodyExt;
use kuvo_server::{Caller, DispatchRequest, Dispatcher, LineTiming, LocalOrigin, Registry, Transport};
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use crate::{
    AgentCall, AgentEdit, AgentLineEdit, AgentLinePrompt, AgentSessionRead, AgentSessionSource,
    AgentTakeBack, Engine,
};

const SESSION: &str = "ses_handoff";

/// A conversation's line that takes each message, but whose answer never comes back.
#[derive(Default)]
struct LostAnswers {
    line: Mutex<Vec<Value>>,
    took: AtomicUsize,
    /// Messages it holds open for editing (`queue.edit`).
    held: Mutex<Vec<String>>,
    /// Its line can't be read just now.
    unreadable: std::sync::atomic::AtomicBool,
}

impl AgentSessionSource for LostAnswers {
    fn inventory(&self) -> AgentSessionRead<'_> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn session<'a>(&'a self, id: &'a str) -> AgentCall<'a, Option<Map<String, Value>>> {
        Box::pin(async move {
            Ok((id == SESSION).then(|| {
                json!({ "id": id, "model": { "providerID": "stand", "id": "one" } })
                    .as_object()
                    .cloned()
                    .unwrap()
            }))
        })
    }

    fn line<'a>(&'a self, id: &'a str) -> AgentCall<'a, Option<Vec<Value>>> {
        Box::pin(async move {
            if self.unreadable.load(Ordering::SeqCst) {
                return Err(io::Error::other("The agents can't be read just now."));
            }
            Ok((id == SESSION).then(|| self.line.lock().unwrap().clone()))
        })
    }

    fn put_in_line<'a>(&'a self, _: &'a str, prompt: AgentLinePrompt) -> AgentCall<'a, ()> {
        Box::pin(async move {
            let mut line = self.line.lock().unwrap();
            if !line.iter().any(|row| row["id"] == prompt.id.as_str()) {
                let delivery = if prompt.queue { "queue" } else { "steer" };
                line.push(json!({ "id": prompt.id, "type": "user", "delivery": delivery,
                    "payload": { "text": prompt.text, "files": prompt.files } }));
            }
            self.took.fetch_add(1, Ordering::SeqCst);
            Err(io::Error::other("The answer was lost on the way."))
        })
    }

    fn take_back<'a>(&'a self, _: &'a str, item: &'a str) -> AgentCall<'a, AgentTakeBack> {
        Box::pin(async move {
            let mut line = self.line.lock().unwrap();
            let before = line.len();
            line.retain(|row| row["id"] != item);
            Ok(if line.len() < before { AgentTakeBack::Removed } else { AgentTakeBack::Missing })
        })
    }

    fn edit_waiting<'a>(&'a self, _: &'a str, item: &'a str, edit: AgentLineEdit) -> AgentCall<'a, AgentEdit> {
        Box::pin(async move {
            let mut line = self.line.lock().unwrap();
            let Some(row) = line.iter_mut().find(|row| row["id"] == item) else { return Ok(AgentEdit::Missing) };
            let revision = row["revision"].as_u64().unwrap_or(0) as u32;
            if revision != edit.revision {
                return Ok(AgentEdit::Stale(revision));
            }
            row["payload"]["text"] = json!(edit.text);
            row["revision"] = json!(revision + 1);
            self.held.lock().unwrap().retain(|held| held != item);
            Ok(AgentEdit::Changed(revision + 1))
        })
    }

    fn edit_hold<'a>(&'a self, _: &'a str, item: &'a str, hold: bool) -> AgentCall<'a, bool> {
        Box::pin(async move {
            let mut held = self.held.lock().unwrap();
            if hold {
                if !held.iter().any(|id| id == item) {
                    held.push(item.to_owned());
                }
            } else {
                held.retain(|id| id != item);
            }
            Ok(true)
        })
    }

    fn renew_edit<'a>(&'a self, _: &'a str, item: &'a str) -> AgentCall<'a, bool> {
        Box::pin(async move { Ok(self.held.lock().unwrap().iter().any(|id| id == item)) })
    }
}

async fn request(dispatcher: &Dispatcher, method: Method, path: &str, body: Value) -> (StatusCode, Value) {
    let answer = dispatcher
        .dispatch(
            DispatchRequest {
                method: method.clone(),
                path: path.into(),
                headers: HeaderMap::new(),
                body: body.to_string().into(),
                caller: Caller::Local(Transport::Http { origin: LocalOrigin::App, internal: false }),
            },
            CancellationToken::new(),
        )
        .await;
    let status = answer.status;
    let bytes = answer.checked_body(method.as_str(), path).await;
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

/// A draft sent through this box, taken by its conversation's line, its answer lost: the outbox
/// still has it pending, its handoff over.
async fn lost_handoff(id: &str) -> (tempfile::TempDir, Dispatcher, Arc<LostAnswers>, String) {
    let home = tempfile::tempdir().unwrap();
    let agents = Arc::new(LostAnswers::default());
    let engine = Engine::new(home.path().to_owned(), Default::default())
        .unwrap()
        .with_agent_sessions(agents.clone());
    let mut routes = Registry::new();
    engine.register(&mut routes);
    let dispatcher = routes.build(LineTiming::default());
    let draft = json!({ "id": id, "text": "Fix the failing test", "message": { "delivery": "queue" } });
    let (status, saved) = request(&dispatcher, Method::POST, &format!("kuvo/sessions/{SESSION}/delivery?computer=here"), draft).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{saved}");
    for _ in 0..500 {
        if agents.took.load(Ordering::SeqCst) == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(agents.took.load(Ordering::SeqCst), 1, "the handoff never reached the line");
    (home, dispatcher, agents, saved["operation"].as_str().unwrap().to_owned())
}

#[tokio::test]
async fn taking_back_a_draft_its_queue_has_takes_the_queues_copy_and_it_never_goes_twice() {
    let id = "msg_lostAnswer1";
    let (_home, dispatcher, agents, operation) = lost_handoff(id).await;
    // The outbox doesn't hand its words back: they'd be sent again while the queue's copy goes.
    // (Asked while its handoff may still be out: the answer waits for it.)
    let path = format!("kuvo/sessions/{SESSION}/delivery/{id}?computer=here&receipt=msg_receiptOne");
    let (status, answer) = request(&dispatcher, Method::DELETE, &path, json!({})).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "the outbox handed back {answer}");
    // It arrived: settled, so it isn't delivered again later.
    let (_, receipt) = request(&dispatcher, Method::GET, &format!("kuvo/data/messages/{operation}"), json!({})).await;
    assert_eq!(receipt["status"], "committed", "{receipt}");
    // The queue's copy is the one taken back, whole.
    let path = format!("kuvo/sessions/{SESSION}/queue/{id}?receipt=msg_receiptOne");
    let (status, removed) = request(&dispatcher, Method::DELETE, &path, json!({})).await;
    assert_eq!(status, StatusCode::OK, "{removed}");
    assert_eq!(removed["removed"]["words"], "Fix the failing test");
    assert!(agents.line.lock().unwrap().is_empty());
}

#[tokio::test]
async fn editing_a_draft_its_queue_has_edits_the_queues_copy_in_its_place() {
    let id = "msg_lostAnswer2";
    let (_home, dispatcher, agents, _) = lost_handoff(id).await;
    let change = json!({ "words": "Fix the failing test, then run it twice", "revision": 0 });
    let path = format!("kuvo/sessions/{SESSION}/delivery/{id}/edit?computer=here");
    let (status, answer) = request(&dispatcher, Method::POST, &path, change.clone()).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "the outbox edited its own copy: {answer}");
    let path = format!("kuvo/sessions/{SESSION}/queue/{id}/edit");
    let (status, opened) = request(&dispatcher, Method::GET, &path, json!({})).await;
    assert_eq!((status, &opened["words"], &opened["revision"]), (StatusCode::OK, &json!("Fix the failing test"), &json!(0)), "{opened}");
    assert_eq!(agents.held.lock().unwrap().as_slice(), [id], "opening the edit holds the message");
    let (status, renewed) = request(&dispatcher, Method::POST, &format!("{path}/renew"), json!({})).await;
    assert_eq!((status, renewed), (StatusCode::OK, json!({ "held": true })), "the open editor renews its hold");
    let (status, edited) = request(&dispatcher, Method::POST, &path, change.clone()).await;
    assert_eq!(status, StatusCode::OK, "{edited}");
    assert_eq!(edited["edited"], json!({ "id": id, "revision": 1 }));
    assert!(agents.held.lock().unwrap().is_empty(), "saving lets it go");
    let line = agents.line.lock().unwrap().clone();
    assert_eq!(line.len(), 1);
    assert_eq!((&line[0]["id"], &line[0]["payload"]["text"]), (&json!(id), &json!("Fix the failing test, then run it twice")));
    // An edit made from the revision before is refused, with the one it has now.
    let (status, stale) = request(&dispatcher, Method::POST, &path, change).await;
    assert_eq!((status, &stale["revision"]), (StatusCode::CONFLICT, &json!(1)), "{stale}");
    // It says what to do with the change still held, as does one whose message is gone.
    assert_eq!(stale["note"], "It was changed elsewhere meanwhile. Save again to put yours in its place.");
    agents.line.lock().unwrap().clear();
    let (status, gone) = request(&dispatcher, Method::POST, &path, json!({ "words": "Once more", "revision": 1 })).await;
    assert_eq!((status, &gone["note"]), (StatusCode::NOT_FOUND, &json!("It isn’t waiting any more · Send your change as a new message")), "{gone}");
    // (Opening one holds no change: only why.)
    let (status, unopened) = request(&dispatcher, Method::GET, &path, json!({})).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{unopened}");
    assert!(unopened["message"].is_string() && unopened["note"].is_null(), "{unopened}");
}

/// A conversation's line that takes each prompt only once the test lets its answer go.
#[derive(Default)]
struct HeldSend {
    line: Mutex<Vec<Value>>,
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
    took: AtomicUsize,
}

impl AgentSessionSource for HeldSend {
    fn inventory(&self) -> AgentSessionRead<'_> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn session<'a>(&'a self, id: &'a str) -> AgentCall<'a, Option<Map<String, Value>>> {
        Box::pin(async move {
            Ok((id == SESSION).then(|| {
                json!({ "id": id, "model": { "providerID": "stand", "id": "one" } })
                    .as_object()
                    .cloned()
                    .unwrap()
            }))
        })
    }

    fn line<'a>(&'a self, id: &'a str) -> AgentCall<'a, Option<Vec<Value>>> {
        Box::pin(async move { Ok((id == SESSION).then(|| self.line.lock().unwrap().clone())) })
    }

    fn put_in_line<'a>(&'a self, _: &'a str, prompt: AgentLinePrompt) -> AgentCall<'a, ()> {
        Box::pin(async move {
            self.took.fetch_add(1, Ordering::SeqCst);
            self.entered.notify_one();
            self.release.notified().await;
            let mut line = self.line.lock().unwrap();
            if !line.iter().any(|row| row["id"] == prompt.id.as_str()) {
                let delivery = if prompt.queue { "queue" } else { "steer" };
                line.push(json!({ "id": prompt.id, "type": "user", "delivery": delivery,
                    "payload": { "text": prompt.text, "files": prompt.files } }));
            }
            Ok(())
        })
    }
}

/// What `asked` answers once a send has kept it waiting for as long as it may, and not before.
async fn after_the_handoff_wait<T>(asked: impl std::future::Future<Output = T>) -> T {
    let mut asked = std::pin::pin!(asked);
    // (The time a thread takes for the disk isn't one the clock may be moved in.)
    assert!(tokio::time::timeout(Duration::from_millis(300), &mut asked).await.is_err(), "it didn't wait for the send");
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(19)).await;
    assert!(futures_util::poll!(&mut asked).is_pending(), "it didn't wait long enough");
    tokio::time::advance(Duration::from_secs(1)).await;
    tokio::time::resume();
    tokio::time::timeout(Duration::from_secs(10), asked).await.expect("it waited past the deadline")
}

/// Removed after the wait for a send's answer ran out: the removal says it's still on its way,
/// and the message waits unchanged.
#[tokio::test]
async fn a_removal_after_the_send_handoff_wait_leaves_the_waiting_message_as_it_was() {
    let home = tempfile::tempdir().unwrap();
    let agents = Arc::new(HeldSend::default());
    let engine = Engine::new(home.path().to_owned(), Default::default())
        .unwrap()
        .with_agent_sessions(agents.clone());
    let mut routes = Registry::new();
    engine.register(&mut routes);
    let dispatcher = routes.build(LineTiming::default());
    let queue = format!("kuvo/sessions/{SESSION}/queue");
    let id = "msg_heldSend";
    assert!(engine.pause_for_user(SESSION, false).await.is_ok(), "pause the queue");
    let prompt = crate::queue::Prompt {
        id: id.into(),
        text: "Keep my backup.".into(),
        delivery: crate::queue::Delivery::Queue,
        send_now: false,
        files: Vec::new(),
        metadata: None,
    };
    assert!(engine.queues.keep(SESSION, &prompt, Some("Keep my backup."), None, None, false).await.unwrap());
    let sending = tokio::spawn({
        let dispatcher = dispatcher.clone();
        let path = format!("{queue}/{id}/now");
        async move { request(&dispatcher, Method::POST, &path, json!({})).await }
    });
    agents.entered.notified().await;
    assert_eq!(agents.took.load(Ordering::SeqCst), 1);
    let (_, before) = request(&dispatcher, Method::GET, &queue, json!({})).await;
    let raw_before = engine.queues.get(SESSION).await.unwrap().all();

    let (status, answer) = after_the_handoff_wait(request(&dispatcher, Method::DELETE, &format!("{queue}/{id}?receipt=msg_takeBack"), json!({}))).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{answer}");
    assert_eq!(answer, json!({ "message": "The previous send may still be on its way." }));

    let (_, after) = request(&dispatcher, Method::GET, &queue, json!({})).await;
    assert_eq!(after, before, "the queue changed after the timed-out removal");
    let raw_after = engine.queues.get(SESSION).await.unwrap().all();
    assert_eq!(raw_after, raw_before, "the saved queue changed after the timed-out removal");
    assert!(agents.line.lock().unwrap().is_empty(), "the message reached the agent's line");

    agents.release.notify_one();
    let sent = tokio::time::timeout(Duration::from_secs(5), sending)
        .await.expect("the send didn't finish once answered")
        .unwrap();
    assert_eq!(sent.0, StatusCode::OK, "{}", sent.1);
}

/// Edited after the wait for a send's answer ran out: the edit says it's busy then (not once
/// the send is answered), the message waits unchanged, and it goes once, as it was.
#[tokio::test]
async fn an_edit_after_the_send_handoff_wait_leaves_the_waiting_message_as_it_was() {
    let home = tempfile::tempdir().unwrap();
    let agents = Arc::new(HeldSend::default());
    let engine = Engine::new(home.path().to_owned(), Default::default())
        .unwrap()
        .with_agent_sessions(agents.clone());
    let mut routes = Registry::new();
    engine.register(&mut routes);
    let dispatcher = routes.build(LineTiming::default());
    let queue = format!("kuvo/sessions/{SESSION}/queue");
    let id = "msg_heldEdit";
    assert!(engine.pause_for_user(SESSION, false).await.is_ok(), "pause the queue");
    let prompt = crate::queue::Prompt {
        id: id.into(),
        text: "Keep my backup.".into(),
        delivery: crate::queue::Delivery::Queue,
        send_now: false,
        files: Vec::new(),
        metadata: None,
    };
    assert!(engine.queues.keep(SESSION, &prompt, Some("Keep my backup."), None, None, false).await.unwrap());
    let sending = tokio::spawn({
        let dispatcher = dispatcher.clone();
        let path = format!("{queue}/{id}/now");
        async move { request(&dispatcher, Method::POST, &path, json!({})).await }
    });
    agents.entered.notified().await;
    assert_eq!(agents.took.load(Ordering::SeqCst), 1);
    let (_, before) = request(&dispatcher, Method::GET, &queue, json!({})).await;
    let raw_before = engine.queues.get(SESSION).await.unwrap().all();

    let (status, answer) = after_the_handoff_wait(request(&dispatcher, Method::POST, &format!("{queue}/{id}/edit"), json!({ "words": "Changed.", "revision": 0 }))).await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert_eq!(answer, json!({ "message": "It's being handed to the agent. Try again in a moment.", "busy": true }));

    let (_, after) = request(&dispatcher, Method::GET, &queue, json!({})).await;
    assert_eq!(after, before, "the queue changed after the timed-out edit");
    let raw_after = engine.queues.get(SESSION).await.unwrap().all();
    assert_eq!(raw_after, raw_before, "the saved queue changed after the timed-out edit");
    assert!(agents.line.lock().unwrap().is_empty(), "the message reached the agent's line");

    agents.release.notify_one();
    let sent = tokio::time::timeout(Duration::from_secs(5), sending)
        .await.expect("the send didn't finish once answered")
        .unwrap();
    assert_eq!(sent.0, StatusCode::OK, "{}", sent.1);
    let line = agents.line.lock().unwrap().clone();
    assert_eq!(line.len(), 1, "{line:?}");
    assert_eq!(line[0]["payload"]["text"], "Keep my backup.", "it went as it was");
    assert_eq!(agents.took.load(Ordering::SeqCst), 1, "it went once");
}

/// A message waiting in the box's paused queue: opening Edit holds it, cancelling restores it
/// queued unchanged, and saving puts the changed words in its place.
#[tokio::test]
async fn an_open_edit_holds_a_waiting_box_message_until_saved_or_cancelled() {
    let home = tempfile::tempdir().unwrap();
    let engine = Engine::new(home.path().to_owned(), Default::default())
        .unwrap()
        .with_agent_sessions(Arc::new(LostAnswers::default()));
    let mut routes = Registry::new();
    engine.register(&mut routes);
    let dispatcher = routes.build(LineTiming::default());
    assert!(engine.pause_for_user(SESSION, false).await.is_ok(), "pause the queue");
    let id = "msg_boxWait1";
    let prompt = crate::queue::Prompt {
        id: id.into(),
        text: "original".into(),
        delivery: crate::queue::Delivery::Queue,
        send_now: false,
        files: Vec::new(),
        metadata: Some(json!({ "kuvo": { "person": true } })),
    };
    assert!(engine.queues.keep(SESSION, &prompt, Some("original"), None, None, false).await.unwrap());
    let waiting = |engine: &Engine| {
        let engine = engine.clone();
        async move {
            let queue = engine.queues.get(SESSION).await.unwrap();
            queue.all()["waiting"][0].clone()
        }
    };
    let path = format!("kuvo/sessions/{SESSION}/queue/{id}/edit");
    let (status, opened) = request(&dispatcher, Method::GET, &path, json!({})).await;
    assert_eq!((status, &opened["words"], &opened["revision"]), (StatusCode::OK, &json!("original"), &json!(0)), "{opened}");
    assert_eq!(waiting(&engine).await["editHold"], true, "held open for editing");
    let lease = waiting(&engine).await["editLease"].as_u64().expect("a held edit has a lease");
    let (status, renewed) = request(&dispatcher, Method::POST, &format!("{path}/renew"), json!({})).await;
    assert_eq!((status, renewed), (StatusCode::OK, json!({ "held": true })), "the open editor renews its hold");
    assert!(waiting(&engine).await["editLease"].as_u64().unwrap() > lease, "the renewed lease runs later");
    let (status, let_go) = request(&dispatcher, Method::POST, &format!("{path}/cancel"), json!({})).await;
    assert_eq!(status, StatusCode::OK, "{let_go}");
    let row = waiting(&engine).await;
    assert_eq!((&row["text"], row.get("editHold"), row.get("revision")), (&json!("original"), None, None), "{row}");
    let (status, _) = request(&dispatcher, Method::GET, &path, json!({})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(waiting(&engine).await["editHold"], true, "open again");
    let (status, saved) = request(&dispatcher, Method::POST, &path, json!({ "words": "changed", "revision": 0 })).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["edited"], json!({ "id": id, "revision": 1 }));
    let row = waiting(&engine).await;
    assert_eq!((&row["text"], row.get("editHold"), &row["revision"]), (&json!("changed"), None, &json!(1)), "{row}");
}

/// A waiting message's open edit is held on a lease too: without renewal it lets go as Esc would.
#[tokio::test]
async fn a_waiting_box_edits_hold_lapses_without_renewal() {
    let home = tempfile::tempdir().unwrap();
    let engine = Engine::new(home.path().to_owned(), Default::default())
        .unwrap()
        .with_agent_sessions(Arc::new(LostAnswers::default()));
    let mut routes = Registry::new();
    engine.register(&mut routes);
    let dispatcher = routes.build(LineTiming::default());
    assert!(engine.pause_for_user(SESSION, false).await.is_ok(), "pause the queue");
    let id = "msg_boxLease1";
    let prompt = crate::queue::Prompt {
        id: id.into(),
        text: "original".into(),
        delivery: crate::queue::Delivery::Queue,
        send_now: false,
        files: Vec::new(),
        metadata: Some(json!({ "kuvo": { "person": true } })),
    };
    assert!(engine.queues.keep(SESSION, &prompt, Some("original"), None, None, false).await.unwrap());
    let path = format!("kuvo/sessions/{SESSION}/queue/{id}/edit");
    let (status, _) = request(&dispatcher, Method::GET, &path, json!({})).await;
    assert_eq!(status, StatusCode::OK);
    let waiting = || {
        let engine = engine.clone();
        async move {
            let queue = engine.queues.get(SESSION).await.unwrap();
            queue.all()["waiting"][0].clone()
        }
    };
    assert_eq!(waiting().await["editHold"], true);
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(61)).await;
    tokio::time::resume();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if waiting().await.get("editHold").is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the lease lapsed");
    let row = waiting().await;
    assert_eq!((&row["text"], row.get("editHold"), row.get("editLease")), (&json!("original"), None, None), "{row}");
}

/// The conversation's computer, as this one knows it from what it announced.
struct OtherComputer {
    key: crate::ComputerKey,
    features: Vec<String>,
    asked: AtomicUsize,
}

impl crate::SessionOwnership for OtherComputer {
    fn scope(&self, _: &str, _: Option<crate::ComputerKey>) -> Result<crate::OwnerScope, kuvo_server::Refusal> {
        Ok(crate::OwnerScope { setup: Some("set_one".into()), here: Some([1; 32]), owner: Some(self.owner()), receipt_issuer: None, held: false })
    }
    fn members(&self) -> Vec<crate::SessionOwner> {
        vec![self.owner()]
    }
    fn current_pairing(&self, _: &crate::ComputerKey, _: &str) -> crate::DeviceAccess {
        crate::DeviceAccess::Allowed
    }
    fn request(&self, _: crate::ComputerKey, _: crate::OwnedRequest, _: Duration) -> crate::PeerReply<'_> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Err(kuvo_server::Refusal::new(StatusCode::SERVICE_UNAVAILABLE, "Not answering.").into()) })
    }
}

impl OtherComputer {
    fn owner(&self) -> crate::SessionOwner {
        crate::SessionOwner { key: Some(self.key), name: "mini-local".into(), local: false, reachable: true, features: self.features.clone() }
    }
}

/// A message held for a conversation on a computer whose Kuvo can't take held messages yet: its
/// receipt says so plainly, and nothing is sent it meanwhile (#5160).
#[tokio::test]
async fn a_message_held_for_a_computer_that_needs_the_update_says_so() {
    let home = tempfile::tempdir().unwrap();
    let other = Arc::new(OtherComputer { key: [9; 32], features: vec!["typed.draft".into(), "bots".into()], asked: AtomicUsize::new(0) });
    let engine = Engine::new(home.path().to_owned(), Default::default())
        .unwrap()
        .with_agent_sessions(Arc::new(LostAnswers::default()))
        .with_session_ownership(other.clone());
    let mut routes = Registry::new();
    engine.register(&mut routes);
    let dispatcher = routes.build(LineTiming::default());
    let draft = json!({ "id": "msg_heldOne", "text": "For the other computer", "message": {} });
    let key = kuvo_wire::keys::encode(&other.key);
    let (status, saved) = request(&dispatcher, Method::POST, &format!("kuvo/sessions/{SESSION}/delivery?computer={key}"), draft).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{saved}");
    assert_eq!(saved["message"], "Unsent. mini-local needs the update to the new Kuvo before it can take messages held here.", "{saved}");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(other.asked.load(Ordering::SeqCst), 0, "it was sent to a computer that can't take it");
}

/// A conversation's line as the coding agents keep it: it says a message is delivered before the
/// message leaves the line (its row written first), and tells each saved change to the line.
struct Delivering {
    line: Mutex<Vec<Value>>,
    events: crate::AgentEventHub,
    lines: tokio::sync::watch::Sender<u64>,
}

impl AgentSessionSource for Delivering {
    fn inventory(&self) -> AgentSessionRead<'_> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn session<'a>(&'a self, id: &'a str) -> AgentCall<'a, Option<Map<String, Value>>> {
        Box::pin(async move { Ok((id == SESSION).then(|| json!({ "id": id }).as_object().cloned().unwrap())) })
    }

    fn line<'a>(&'a self, id: &'a str) -> AgentCall<'a, Option<Vec<Value>>> {
        Box::pin(async move { Ok((id == SESSION).then(|| self.line.lock().unwrap().clone())) })
    }

    fn events(&self) -> Option<crate::AgentEvents> {
        Some(self.events.subscribe())
    }

    fn line_changes(&self) -> Option<tokio::sync::watch::Receiver<u64>> {
        Some(self.lines.subscribe())
    }
}

/// A message leaves the agents' line after they said it was delivered, with nothing more said:
/// the line's own change has every queue a client follows read again, so it doesn't stay listed
/// as waiting (#5233, a delivered message left showing as queued).
#[tokio::test]
async fn a_message_leaving_the_line_after_it_was_said_delivered_has_the_queues_read_again() {
    let home = tempfile::tempdir().unwrap();
    let item = json!({ "id": "msg_afterRun", "type": "user", "delivery": "queue", "payload": { "text": "After this run", "files": [] } });
    let agents = Arc::new(Delivering {
        line: Mutex::new(vec![item]),
        events: crate::AgentEventHub::new(),
        lines: tokio::sync::watch::channel(0).0,
    });
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(agents.clone());
    let delivered = json!({ "sessionID": SESSION, "inboxID": "msg_afterRun" });
    agents.events.send(crate::AgentEvent { session: SESSION.into(), kind: "session.inbox.delivered", data: delivered, sequence: None });
    tokio::time::sleep(Duration::from_millis(100)).await;
    let mut queues = engine.queues.changes();
    queues.borrow_and_update();
    agents.line.lock().unwrap().clear();
    agents.lines.send_modify(|count| *count += 1);
    let told = tokio::time::timeout(Duration::from_secs(2), queues.changed()).await;
    assert!(matches!(told, Ok(Ok(()))), "the queues weren't read again as the message left the line");
}

/// How the conversation's computer answers one try.
#[derive(Clone, Copy)]
enum Answers {
    /// Stopped before anything went (or refused for now): it isn't there.
    NotNow,
    /// It went, and the answer was lost: it may be there.
    Lost,
    Custody,
    ExpiredOnceLet,
    /// No answer yet: the try stays out.
    Never,
    /// It took it.
    Takes,
    /// Not there (the relay couldn't reach it), said only once the test lets the try end.
    NotNowOnceLet,
    /// Held while the conversation's owner changes, in words other than this computer's own.
    Moving,
    /// An earlier owner only has a conflict status and human words.
    LegacyMove,
    /// Another conflict whose words happen to be the old move refusal's words.
    OtherConflict,
    /// It answered, refusing the message and giving it back (as a computer whose model is gone).
    Refuses,
}

/// The conversation's computer, answering each try as it's told (the last answer from then on),
/// and keeping which message each try was for.
struct Answering {
    answers: Mutex<std::collections::VecDeque<Answers>>,
    asked: Mutex<Vec<String>>,
    held: Mutex<Vec<String>>,
    change: tokio::sync::Notify,
    /// Lets a `NotNowOnceLet` try end.
    gate: tokio::sync::Notify,
    /// The setup's computers changed (one may be back): a waiting lane tries at once.
    setup: tokio::sync::broadcast::Sender<()>,
    /// How many tries it took.
    took: AtomicUsize,
    features: Vec<String>,
}

impl Answering {
    fn new(answers: &[Answers]) -> Arc<Self> {
        Arc::new(Self {
            answers: Mutex::new(answers.iter().copied().collect()),
            asked: Mutex::new(Vec::new()),
            held: Mutex::new(Vec::new()),
            change: tokio::sync::Notify::new(),
            gate: tokio::sync::Notify::new(),
            setup: tokio::sync::broadcast::channel(16).0,
            took: AtomicUsize::new(0),
            features: vec![crate::OWNER_REQUESTS.into(), crate::session_move::REFUSAL_REASON_FEATURE.into()],
        })
    }

    fn legacy(answers: &[Answers]) -> Arc<Self> {
        let mut other = Self::new(answers);
        Arc::get_mut(&mut other).unwrap().features.pop();
        other
    }

    /// From now on, answers each try with `answer`.
    fn answer(&self, answer: Answers) {
        *self.answers.lock().unwrap() = [answer].into();
    }

    /// Says the setup's computers changed, as the relay does when one comes back.
    fn computers_changed(&self) {
        let _ = self.setup.send(());
    }

    fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }

    fn owner(&self) -> crate::SessionOwner {
        crate::SessionOwner { key: Some([9; 32]), name: "mini-local".into(), local: false, reachable: true, features: self.features.clone() }
    }
}

impl crate::SessionOwnership for Answering {
    fn scope(&self, _: &str, _: Option<crate::ComputerKey>) -> Result<crate::OwnerScope, kuvo_server::Refusal> {
        Ok(crate::OwnerScope { setup: Some("set_one".into()), here: Some([1; 32]), owner: Some(self.owner()), receipt_issuer: None, held: false })
    }
    fn members(&self) -> Vec<crate::SessionOwner> {
        vec![self.owner()]
    }
    fn current_pairing(&self, _: &crate::ComputerKey, _: &str) -> crate::DeviceAccess {
        crate::DeviceAccess::Allowed
    }
    fn changes(&self) -> Option<crate::ownership::OwnershipChanges> {
        let told = self.setup.subscribe();
        Some(Box::pin(futures_util::stream::unfold(told, |mut told| async move {
            loop {
                match told.recv().await {
                    Ok(()) => return Some(((), told)),
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
                }
            }
        })))
    }
    fn hold(&self, _: crate::ComputerKey, request: crate::OwnedRequest, _: Option<tokio::time::Instant>) -> crate::PeerReply<'_> {
        let crate::OwnerAction::Deliver { message } = &request.action else { panic!("not a held message") };
        let id = message["draft"]["id"].as_str().unwrap_or_default().to_owned();
        self.held.lock().unwrap().push(id);
        self.change.notify_one();
        Box::pin(async { Err(crate::Unanswered::Custody(tokio::time::Instant::now() + Duration::from_secs(5))) })
    }
    fn request(&self, _: crate::ComputerKey, request: crate::OwnedRequest, _: Duration) -> crate::PeerReply<'_> {
        let crate::OwnerAction::Deliver { message } = &request.action else { panic!("not a held message") };
        let id = message["draft"]["id"].as_str().unwrap_or_default().to_owned();
        self.asked.lock().unwrap().push(id.clone());
        self.change.notify_one();
        let answer = {
            let mut answers = self.answers.lock().unwrap();
            if answers.len() > 1 { answers.pop_front().unwrap() } else { answers[0] }
        };
        let refusal = || kuvo_server::Refusal::new(StatusCode::SERVICE_UNAVAILABLE, "Not answering.");
        Box::pin(async move {
            match answer {
                Answers::NotNow => Err(crate::Unanswered::Refused(refusal())),
                Answers::NotNowOnceLet => {
                    self.gate.notified().await;
                    Err(crate::Unanswered::Refused(refusal()))
                }
                Answers::Lost => Err(crate::Unanswered::Lost(refusal())),
                Answers::Moving => Ok(crate::OwnedReply {
                    status: 409,
                    body: json!({ "message": "Wait until it has moved.", "reason": "held" }),
                }),
                Answers::LegacyMove => Ok(crate::OwnedReply {
                    status: 409,
                    body: json!({ "message": "Wait until it has moved." }),
                }),
                Answers::OtherConflict => Ok(crate::OwnedReply {
                    status: 409,
                    body: json!({ "message": "This record is held while its owner changes." }),
                }),
                Answers::ExpiredOnceLet => {
                    self.gate.notified().await;
                    Err(crate::Unanswered::Custody(tokio::time::Instant::now()))
                }
                Answers::Custody => Err(crate::Unanswered::Custody(tokio::time::Instant::now() + Duration::from_secs(5))),
                Answers::Refuses => Ok(crate::OwnedReply {
                    status: 200,
                    body: json!({ "answer": { "error": "Not taken.", "restore": { "text": "Back" } } }),
                }),
                Answers::Never => std::future::pending().await,
                Answers::Takes => {
                    self.took.fetch_add(1, Ordering::SeqCst);
                    Ok(crate::OwnedReply { status: 200, body: json!({ "message": id }) })
                }
            }
        })
    }
}

/// This box, its messages' conversation on `other`.
fn held_for(other: Arc<Answering>) -> (tempfile::TempDir, Dispatcher) {
    let home = tempfile::tempdir().unwrap();
    let dispatcher = box_at(home.path(), other);
    (home, dispatcher)
}

/// The same, started in `home` (again, as after a restart).
fn box_at(home: &std::path::Path, other: Arc<Answering>) -> Dispatcher {
    let engine = Engine::new(home.to_owned(), Default::default())
        .unwrap()
        .with_agent_sessions(Arc::new(LostAnswers::default()))
        .with_session_ownership(other);
    let mut routes = Registry::new();
    engine.register(&mut routes);
    routes.build(LineTiming::default())
}

fn other_key() -> String {
    kuvo_wire::keys::encode(&[9; 32])
}

async fn hold(dispatcher: &Dispatcher, id: &str, text: &str) -> String {
    let draft = json!({ "id": id, "text": text, "message": {} });
    let (status, saved) = request(dispatcher, Method::POST, &format!("kuvo/sessions/{SESSION}/delivery?computer={}", other_key()), draft).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{saved}");
    saved["operation"].as_str().unwrap().to_owned()
}

async fn until_asked(other: &Answering, times: usize) {
    for _ in 0..400 {
        if other.asked().len() >= times {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("asked {:?}, not {times} times", other.asked());
}

/// A try its computer refused for now waits before the next: the outbox's own writes as it
/// tries (marking it tried, then not) don't start the next at once.
#[tokio::test]
async fn a_message_refused_for_now_is_tried_again_only_after_a_wait() {
    let other = Answering::new(&[Answers::NotNow]);
    let (_home, dispatcher) = held_for(other.clone());
    hold(&dispatcher, "msg_notNow", "For later").await;
    until_asked(&other, 1).await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(other.asked().len(), 1, "tried again at once: {:?}", other.asked());
}

/// It went to its computer, and the answer was lost (the relay or that computer gone before it
/// answered): it may be there, so this computer neither changes nor takes it back, and says
/// it's waiting for that computer, by its name (#5271).
#[tokio::test]
async fn a_message_whose_answer_was_lost_is_neither_changed_nor_taken_back_here() {
    let other = Answering::new(&[Answers::Lost]);
    let (_home, dispatcher) = held_for(other.clone());
    let operation = hold(&dispatcher, "msg_lostThere", "As first written").await;
    until_asked(&other, 1).await;
    let item = format!("kuvo/sessions/{SESSION}/delivery/msg_lostThere");
    let waiting = json!({ "message": "Waiting for mini-local to answer before this can change.", "busy": true });
    let change = json!({ "words": "Changed meanwhile", "revision": 0 });
    let (status, edited) = request(&dispatcher, Method::POST, &format!("{item}/edit?computer={}", other_key()), change).await;
    assert_eq!((status, &edited), (StatusCode::CONFLICT, &waiting));
    let (status, taken) = request(&dispatcher, Method::DELETE, &format!("{item}?computer={}&receipt=lost-1", other_key()), json!({})).await;
    assert_eq!((status, &taken), (StatusCode::CONFLICT, &waiting));
    // Still waiting here as first written, for its computer to settle.
    let (_, receipt) = request(&dispatcher, Method::GET, &format!("kuvo/data/messages/{operation}"), json!({})).await;
    assert_eq!(receipt["status"], "pending", "{receipt}");
    let (status, opened) = request(&dispatcher, Method::GET, &format!("{item}/edit?computer={}", other_key()), json!({})).await;
    assert_eq!((status, &opened["words"]), (StatusCode::OK, &json!("As first written")), "{opened}");
}

/// What's offered on a message still waiting here is done on this list's own routes, by the ids
/// it's offered under: opened and saved in its place, sent now, and taken out, so it never goes.
#[tokio::test]
async fn what_the_outbox_offers_on_a_message_is_done_on_its_own_routes() {
    let other = Answering::new(&[Answers::NotNow]);
    let (_home, dispatcher) = held_for(other.clone());
    let operation = hold(&dispatcher, "msg_offered", "As first written").await;
    until_asked(&other, 1).await;
    let key = other_key();
    let route = format!("kuvo/sessions/{SESSION}/delivery");
    let listed = async || {
        let (status, shown) = request(&dispatcher, Method::GET, &format!("{route}?computer={key}"), json!({})).await;
        assert_eq!(status, StatusCode::OK, "{shown}");
        shown["items"].as_array().cloned().unwrap_or_default()
    };
    let offered = |item: &Value| -> Vec<String> {
        item["actions"]["running"]["menu"].as_array().into_iter().flatten().filter_map(|action| action["id"].as_str().map(str::to_owned)).collect()
    };
    let items = listed().await;
    assert_eq!(items.len(), 1, "{items:?}");
    assert_eq!((offered(&items[0]), &items[0]["shownIn"]), (vec!["now".to_owned(), "edit".into(), "remove".into()], &json!("composer")));
    let on = |action: &str| format!("{route}/msg_offered{action}?computer={key}");

    let (status, opened) = request(&dispatcher, Method::GET, &on("/edit"), json!({})).await;
    assert_eq!((status, &opened["words"], &opened["revision"]), (StatusCode::OK, &json!("As first written"), &json!(0)), "{opened}");
    let change = json!({ "words": "As changed", "revision": 0 });
    let (status, saved) = request(&dispatcher, Method::POST, &on("/edit"), change.clone()).await;
    assert_eq!((status, &saved["edited"]["revision"]), (StatusCode::OK, &json!(1)), "{saved}");
    let (status, stale) = request(&dispatcher, Method::POST, &on("/edit"), change).await;
    assert_eq!((status, &stale["note"]), (StatusCode::CONFLICT, &json!("It was changed elsewhere meanwhile. Save again to put yours in its place.")), "{stale}");

    let (status, now) = request(&dispatcher, Method::POST, &on("/now"), json!({})).await;
    assert_eq!(status, StatusCode::OK, "{now}");
    let items = listed().await;
    assert_eq!(items.len(), 1, "one message still: {items:?}");
    assert_eq!((&items[0]["words"], &items[0]["delivery"]), (&json!("As changed"), &json!("steer")));

    let (status, removed) = request(&dispatcher, Method::DELETE, &on(""), json!({})).await;
    assert_eq!((status, &removed["removed"]["words"]), (StatusCode::OK, &json!("As changed")), "{removed}");
    assert!(listed().await.is_empty());
    // An offer drawn before that is refused, and its computer, back, is never given it.
    let (status, late) = request(&dispatcher, Method::POST, &on("/now"), json!({})).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{late}");
    other.answer(Answers::Takes);
    other.computers_changed();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(other.took.load(Ordering::SeqCst), 0, "it went though it was taken out");
    let (_, receipt) = request(&dispatcher, Method::GET, &format!("kuvo/data/messages/{operation}"), json!({})).await;
    assert_eq!(receipt["status"], "interrupted", "{receipt}");
}

/// Opening a message for Edit while its try is out reads its words at once: opening changes
/// nothing, so it doesn't wait for that try's answer.
#[tokio::test]
async fn opening_a_message_whose_try_is_out_answers_at_once() {
    let other = Answering::new(&[Answers::Never]);
    let (_home, dispatcher) = held_for(other.clone());
    hold(&dispatcher, "msg_outNow", "On its way").await;
    until_asked(&other, 1).await;
    let path = format!("kuvo/sessions/{SESSION}/delivery/msg_outNow/edit?computer={}", other_key());
    let opened = tokio::time::timeout(Duration::from_secs(2), request(&dispatcher, Method::GET, &path, json!({}))).await;
    let (status, opened) = opened.expect("Open waited for the try's answer");
    assert_eq!((status, &opened["words"]), (StatusCode::OK, &json!("On its way")), "{opened}");
}

/// A conversation's messages go in the order they were sent, the first held back by its
/// computer (refused for now) holding back those after it.
#[tokio::test]
async fn a_conversations_messages_go_in_order_through_its_lane() {
    let other = Answering::new(&[Answers::NotNow, Answers::Takes]);
    let (_home, dispatcher) = held_for(other.clone());
    let mut operations = Vec::new();
    for (id, text) in [("msg_first", "First"), ("msg_second", "Second"), ("msg_third", "Third")] {
        operations.push(hold(&dispatcher, id, text).await);
    }
    until_asked(&other, 1).await;
    for _ in 0..1600 {
        if other.asked().len() >= 4 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(other.asked(), ["msg_first", "msg_first", "msg_second", "msg_third"]);
    // (Its computer has the last one before its receipt is saved here.)
    for operation in operations {
        let mut receipt = Followed::open(&dispatcher, &format!("kuvo/data/messages/{operation}/events")).await;
        let settled = receipt.until("the message settled", |line| line["status"] != "pending").await;
        assert_eq!(settled["status"], "committed", "{settled}");
    }
}

/// The clock was set back while messages wait, and Kuvo started again since: the next one still
/// comes after them.
#[tokio::test]
async fn a_message_sent_after_the_clock_was_set_back_waits_behind_the_earlier_ones() {
    let (home, dispatcher) = held_for(Answering::new(&[Answers::NotNow]));
    let mut waiting = Vec::new();
    for id in ["msg_first", "msg_second"] { waiting.push(hold(&dispatcher, id, id).await); }
    drop(dispatcher);
    // (As if both were sent an hour ahead of now, when the clock was.)
    for operation in &waiting {
        let file = home.path().join("run/owned-data/outbox").join(format!("{operation}.json"));
        let mut kept: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        kept["at"] = json!(kept["at"].as_u64().unwrap() + 3_600_000);
        std::fs::write(&file, kept.to_string()).unwrap();
    }
    let dispatcher = box_at(home.path(), Answering::new(&[Answers::NotNow]));
    for id in ["msg_third", "msg_fourth"] { hold(&dispatcher, id, id).await; }
    let (_, shown) = request(&dispatcher, Method::GET, &format!("kuvo/sessions/{SESSION}/delivery?computer={}", other_key()), json!({})).await;
    let order: Vec<_> = shown["items"].as_array().unwrap().iter().map(|item| item["id"].as_str().unwrap()).collect();
    assert_eq!(order, ["msg_first", "msg_second", "msg_third", "msg_fourth"]);
}

/// The receiving box writes the refusal's reason at both its admission and action boundaries.
#[tokio::test]
async fn a_held_conversation_refuses_writes_with_a_reason() {
    let home = tempfile::tempdir().unwrap();
    let moves = home.path().join("run/moves");
    std::fs::create_dir_all(&moves).unwrap();
    std::fs::write(moves.join("mov_held.json"), json!({
        "formatVersion": 1, "id": "mov_held", "thing": SESSION,
        "role": "to", "stage": "copying", "sessions": [SESSION]
    }).to_string()).unwrap();
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap()
        .with_agent_sessions(Arc::new(LostAnswers::default()));
    let mut routes = Registry::new();
    engine.register(&mut routes);
    let dispatcher = routes.build(LineTiming::default());
    for (suffix, body) in [
        ("send", json!({"id": "msg_held", "words": "Wait for the move"})),
        ("rename", json!({"title": "New name"})),
    ] {
        let (status, body) = request(&dispatcher, Method::POST, &format!("kuvo/sessions/{SESSION}/{suffix}"), body).await;
        assert_eq!(status, StatusCode::CONFLICT, "{suffix}: {body}");
        assert_eq!(body, json!({"message": "This record is held while its owner changes.", "reason": "held"}));
    }
}

async fn refused_then_taken(other: Arc<Answering>) {
    let (_home, dispatcher) = held_for(other.clone());
    let operation = hold(&dispatcher, "msg_whileMoving", "After the move").await;
    let mut receipt = Followed::open(&dispatcher, &format!("kuvo/data/messages/{operation}/events")).await;
    // The move's end is announced only after the first refusal.
    tokio::time::timeout(Duration::from_secs(5), other.change.notified()).await.unwrap();
    other.computers_changed();
    let settled = receipt.until("the message settled", |line| line["status"] != "pending").await;
    assert_eq!(settled["status"], "committed", "{settled}");
    assert_eq!(other.asked(), ["msg_whileMoving", "msg_whileMoving"]);
    assert_eq!(other.took.load(Ordering::SeqCst), 1);
}

/// A message is found at any moment as it settles: in the outbox, or by its receipt.
#[tokio::test]
async fn a_message_is_found_all_the_while_it_settles() {
    let (home, dispatcher) = held_for(Answering::new(&[Answers::Never]));
    let operation = hold(&dispatcher, "msg_settling", "Settle this").await;
    let saved = std::fs::read(super::file(&home.path().join("run/owned-data"), "outbox", &operation)).unwrap();
    let root = home.path().join("settling");
    let (outbox, receipt) = (super::file(&root, "outbox", &operation), super::file(&root, "message-receipts", &operation));
    for folder in [&outbox, &receipt] {
        std::fs::create_dir_all(folder.parent().unwrap()).unwrap();
    }
    for round in 0..1000 {
        let _ = std::fs::remove_file(&receipt);
        std::fs::write(&outbox, &saved).unwrap();
        let settles = std::thread::spawn({
            let (outbox, receipt, written, saved) = (outbox.clone(), receipt.clone(), root.join("written"), saved.clone());
            move || {
                std::fs::write(&written, saved).unwrap();
                std::fs::rename(&written, &receipt).unwrap();
                std::fs::remove_file(&outbox).unwrap();
            }
        });
        loop {
            let settled = settles.is_finished();
            assert!(super::lookup(&root, &operation).await.unwrap().is_some(), "gone as it settled, round {round}");
            if settled {
                break;
            }
        }
        settles.join().unwrap();
    }
}

/// The message isn't failed: it waits and goes once its computer takes it, whatever words
/// the move refusal used.
#[tokio::test]
async fn a_message_held_while_its_conversation_moves_waits_and_goes_after() {
    refused_then_taken(Answering::new(&[Answers::Moving, Answers::Takes])).await;
}

/// An older owner cannot identify a move refusal. Keep the draft while that conflict is unknown.
#[tokio::test]
async fn a_message_refused_by_an_older_owner_waits_until_it_can_take_it() {
    refused_then_taken(Answering::legacy(&[Answers::LegacyMove, Answers::Takes])).await;
}

/// The same words alone from a current owner do not mean that a draft should be retried.
#[tokio::test]
async fn a_different_refusal_is_not_treated_as_a_move_because_of_its_words() {
    let other = Answering::new(&[Answers::OtherConflict]);
    let (_home, dispatcher) = held_for(other.clone());
    let operation = hold(&dispatcher, "msg_otherConflict", "Draft").await;
    let mut receipt = Followed::open(&dispatcher, &format!("kuvo/data/messages/{operation}/events")).await;
    let settled = receipt.until("the message settled", |line| line["status"] != "pending").await;
    assert_eq!(settled["status"], "interrupted", "{settled}");
    assert_eq!(settled["message"], "This record is held while its owner changes.");
    assert_eq!(other.asked(), ["msg_otherConflict"]);
}

/// A lane is woken when its messages change; not by the outbox's other writes (its lanes' own,
/// as they try). One that ended (failed) is started again.
#[test]
fn a_lane_wakes_when_its_messages_change_and_one_that_ended_starts_again() {
    use super::Board;
    let mut board = Board::default();
    let mut started = Vec::new();
    let one = |keys: &[&str]| std::collections::HashMap::from([("ses_one".to_owned(), keys.iter().map(|key| key.to_string()).collect::<Vec<_>>())]);
    board.hand(one(&["a"]), |work| started.push(work));
    assert_eq!(started.len(), 1);
    let lane = &mut started[0];
    lane.borrow_and_update();
    board.hand(one(&["a"]), |_| panic!("started twice"));
    assert!(!lane.has_changed().unwrap(), "woken by a change to none of its messages");
    board.hand(one(&["a", "b"]), |_| panic!("started twice"));
    assert!(lane.has_changed().unwrap(), "not woken when its messages changed");
    // Its task ended.
    started.clear();
    board.hand(one(&["a", "b"]), |work| started.push(work));
    assert_eq!(started.len(), 1, "a lane that ended wasn't started again");
    assert_eq!(*started[0].borrow(), ["a", "b"]);
}

/// The external line took a letter but lost its reply. A retry sees that same
/// letter there; the line's later refusal to advance it must not undo acceptance.
#[tokio::test]
async fn an_accepted_letter_with_a_lost_reply_is_never_a_terminal_failure() {
    use crate::{LetterDeliveryError, LetterPrompt, LetterText, LetterTiming};
    let home = tempfile::tempdir().unwrap();
    let agents = Arc::new(LostAnswers::default());
    let engine = Engine::new(home.path().to_owned(), Default::default())
        .unwrap()
        .with_agent_sessions(agents.clone());
    let prompt = |timing| LetterPrompt {
        id: "msg_letter".into(),
        immediate: LetterText { text: "Check this.".into(), metadata: None },
        when_queued: None,
        from: "Lead".into(),
        words: "Check this.".into(),
        timing,
    };
    assert!(matches!(
        engine.deliver_letter_checked(SESSION, prompt(LetterTiming::Turn)).await,
        Err(LetterDeliveryError::Uncertain(_))
    ));
    assert_eq!(agents.line.lock().unwrap()[0]["id"], "msg_letter");
    assert!(matches!(
        engine.deliver_letter_checked(SESSION, prompt(LetterTiming::Now)).await,
        Err(LetterDeliveryError::Accepted(_))
    ));
    assert_eq!(agents.line.lock().unwrap().len(), 1);
    assert_eq!(agents.took.load(Ordering::SeqCst), 1);
}

/// The queue the conversation's computer says, line by line as the test tells it, through this
/// box's own peer route (what a client here following its queue reads it by).
fn owner_says(routes: &mut Registry) -> tokio::sync::mpsc::UnboundedSender<Value> {
    use kuvo_protocol::routes::get_kuvo_peer_session_computer_session_queue_events as owner_events;
    let (say, said) = tokio::sync::mpsc::unbounded_channel::<Value>();
    let said = Arc::new(tokio::sync::Mutex::new(Some(said)));
    routes.register::<owner_events::Spec, _, _>(kuvo_server::Access::Any, move |call| {
        // Eight additional bytes once per follow, independent of queue or history length.
        assert_eq!(call.request.path.split_once('?').map(|(_, query)| query), Some("stops=1"));
        let said = said.clone();
        async move {
            let Some(mut said) = said.lock().await.take() else {
                return Err(kuvo_server::Refusal::new(StatusCode::SERVICE_UNAVAILABLE, "Followed once only."));
            };
            let lines = async_stream::stream! {
                while let Some(line) = said.recv().await {
                    let mut bytes = serde_json::to_vec(&line).unwrap();
                    bytes.push(b'\n');
                    yield Ok::<_, io::Error>(hyper::body::Bytes::from(bytes));
                }
            };
            Ok(kuvo_server::RouteReply::forwarded(kuvo_server::Reply::stream(StatusCode::OK, "application/x-ndjson", lines)))
        }
    });
    say
}

/// A followed line, read a JSON line at a time.
struct Followed {
    path: String,
    body: kuvo_server::Body,
    pending: Vec<u8>,
}

impl Followed {
    async fn open(dispatcher: &Dispatcher, path: &str) -> Self {
        let request = DispatchRequest {
            method: Method::GET,
            path: path.into(),
            headers: HeaderMap::new(),
            body: Default::default(),
            caller: Caller::Local(Transport::Http { origin: LocalOrigin::App, internal: false }),
        };
        let answer = dispatcher.dispatch(request, CancellationToken::new()).await;
        assert_eq!(answer.status, StatusCode::OK);
        Self { path: path.to_owned(), body: answer.body, pending: Vec::new() }
    }

    /// The first line that's `wanted`, waiting a few seconds at most.
    async fn until(&mut self, what: &str, wanted: impl Fn(&Value) -> bool) -> Value {
        let reading = async {
            loop {
                while let Some(end) = self.pending.iter().position(|byte| *byte == b'\n') {
                    let line: Vec<u8> = self.pending.drain(..=end).collect();
                    kuvo_protocol::check_answer("GET", &self.path, 200, "application/json", &line)
                        .unwrap_or_else(|error| panic!("GET {}: {error}", self.path));
                    let line: Value = serde_json::from_slice(&line).unwrap();
                    if wanted(&line) {
                        return line;
                    }
                }
                let frame = self.body.frame().await.expect("the line ended").unwrap();
                if let Ok(data) = frame.into_data() {
                    self.pending.extend_from_slice(&data);
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(5), reading).await.unwrap_or_else(|_| panic!("no line {what}"))
    }
}

/// Read the actual delivery stream with the peer's queue held back until we say otherwise.
#[tokio::test]
async fn an_outbox_alone_never_confirms_an_empty_queue() {
    let home = tempfile::tempdir().unwrap();
    let other = Arc::new(OtherComputer { key: [9; 32], features: Vec::new(), asked: AtomicUsize::new(0) });
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap()
        .with_agent_sessions(Arc::new(LostAnswers::default()))
        .with_session_ownership(other.clone());
    let mut routes = Registry::new();
    engine.register(&mut routes);
    let owner = owner_says(&mut routes);
    let dispatcher = routes.build(LineTiming::default());
    let key = kuvo_wire::keys::encode(&other.key);
    let mut feed = Followed::open(&dispatcher, &format!("kuvo/sessions/{SESSION}/delivery/events?computer={key}&stops=1")).await;
    let first = feed.until("the outbox", |_| true).await;
    assert_eq!(first["complete"], false, "{first}");
    assert!(first["items"].is_null(), "older readers must keep their rows");
    owner.send(json!({"paused":true, "held":[], "items":null})).unwrap();
    let unknown = feed.until("the unreadable queue", |line| line["paused"] == true).await;
    assert_eq!(unknown["complete"], false);
    owner.send(json!({"paused":true, "held":[], "items":[]})).unwrap();
    let empty = feed.until("a confirmed empty queue", |line| line["complete"] == true).await;
    assert_eq!(empty["items"], json!([]));
}

/// A conversation on another computer whose agents can't be read there for a moment (its queue
/// says `items: null`): what waits there stays in the queue a client here follows, rather than
/// blinking out until they can be read again (#5228).
#[tokio::test]
async fn messages_waiting_on_the_conversations_computer_stay_listed_while_its_agents_cant_be_read() {
    let home = tempfile::tempdir().unwrap();
    let other = Arc::new(OtherComputer { key: [9; 32], features: Vec::new(), asked: AtomicUsize::new(0) });
    let engine = Engine::new(home.path().to_owned(), Default::default())
        .unwrap()
        .with_agent_sessions(Arc::new(LostAnswers::default()))
        .with_session_ownership(other.clone());
    let mut routes = Registry::new();
    engine.register(&mut routes);
    let owner = owner_says(&mut routes);
    let dispatcher = routes.build(LineTiming::default());
    let waiting = json!({ "id": "msg_waitsThere", "words": "Run the tests after this", "files": [], "from": null,
        "on": "engine", "delivery": "queue", "held": false });
    owner.send(json!({ "paused": false, "held": [], "items": [waiting] })).unwrap();
    let key = kuvo_wire::keys::encode(&other.key);
    let mut feed = Followed::open(&dispatcher, &format!("kuvo/sessions/{SESSION}/delivery/events?computer={key}&stops=1")).await;
    let shown = feed.until("listing the waiting message", |line| line["items"].as_array().is_some_and(|items| !items.is_empty())).await;
    assert_eq!(shown["items"], json!([waiting]));
    // Its agents can't be read there just now; it says its queue is paused meanwhile.
    owner.send(json!({ "paused": true, "held": [], "items": null })).unwrap();
    let shown = feed.until("saying the queue is paused", |line| line["paused"] == true).await;
    assert_eq!(shown["items"], json!([waiting]), "the waiting message dropped out of the queue");
}

#[tokio::test]
async fn the_delivery_follow_only_offers_stops_to_clients_that_can_return_them() {
    let home = tempfile::tempdir().unwrap();
    let agents = Arc::new(LostAnswers::default());
    agents.line.lock().unwrap().push(json!({
        "id":"msg_waitsHere", "type":"user", "delivery":"queue", "payload":{"text":"Now"},
        "turnWait":{"turn":"turn_a","commands":["shl_job"],"line":"Waiting for Codex"}
    }));
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(agents);
    let mut routes = Registry::new();
    engine.register(&mut routes);
    let dispatcher = routes.build(LineTiming::default());
    for suffix in ["", "?stops=1"] {
        let mut feed = Followed::open(&dispatcher, &format!("kuvo/sessions/{SESSION}/delivery/events{suffix}")).await;
        let shown = feed.until("waiting for Codex", |line| line["items"][0]["id"] == "msg_waitsHere").await;
        let offer = &shown["items"][0]["actions"]["idle"];
        assert_eq!(offer["line"], "Waiting for Codex");
        assert_eq!(offer["go"].is_object(), !suffix.is_empty(), "{offer}");
        if !suffix.is_empty() {
            assert_eq!(offer["go"]["stop"], "turn_a:shl_job");
        }
    }
}

/// A conversation on this computer whose agents can't be read for a moment: what waits in its
/// line stays in the queue a client here follows, rather than blinking out until they can be read
/// again (#5228).
#[tokio::test]
async fn messages_waiting_here_stay_listed_while_the_agents_cant_be_read() {
    let home = tempfile::tempdir().unwrap();
    let agents = Arc::new(LostAnswers::default());
    agents.line.lock().unwrap().push(json!({ "id": "msg_waitsHere", "type": "user", "delivery": "queue",
        "payload": { "text": "Run the tests after this", "files": [] } }));
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(agents.clone());
    let mut routes = Registry::new();
    engine.register(&mut routes);
    let dispatcher = routes.build(LineTiming::default());
    let mut feed = Followed::open(&dispatcher, &format!("kuvo/sessions/{SESSION}/delivery/events")).await;
    let ids = |line: &Value| line["items"].as_array().map(|items| items.iter().map(|item| item["id"].clone()).collect::<Vec<_>>());
    let shown = feed.until("listing the waiting message", |line| ids(line).is_some_and(|ids| !ids.is_empty())).await;
    assert_eq!(ids(&shown), Some(vec![json!("msg_waitsHere")]));
    // Its agents can't be read just now; meanwhile the queue is paused, which the follow says.
    agents.unreadable.store(true, Ordering::SeqCst);
    assert!(engine.pause_for_user(SESSION, false).await.is_ok(), "the queue could not be paused");
    let shown = feed.until("saying the queue is paused", |line| line["paused"] == true).await;
    assert_eq!(ids(&shown), Some(vec![json!("msg_waitsHere")]), "the waiting message dropped out of the queue");
}

/// A custody receipt is not an owner receipt, but permits the following sends to join the same
/// encrypted relay lane. They must never be delivered directly ahead of its first operation.
#[tokio::test]
async fn a_sleeping_computers_held_messages_all_reach_custody_in_order() {
    let other = Answering::new(&[Answers::Custody]);
    let (_home, dispatcher) = held_for(other.clone());
    let first = hold(&dispatcher, "msg_custody1", "First").await;
    until_asked(&other, 1).await;
    let second = hold(&dispatcher, "msg_custody2", "Second").await;
    let third = hold(&dispatcher, "msg_custody3", "Third").await;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let changed = other.change.notified();
            if other.held.lock().unwrap().iter().any(|id| id == "msg_custody3") { break }
            changed.await;
        }
    }).await.expect("all queued sends reach relay custody");
    let held = other.held.lock().unwrap().clone();
    assert!(held.starts_with(&["msg_custody2".to_owned()]));
    assert_eq!(held.last().map(String::as_str), Some("msg_custody3"));
    assert!(other.asked().iter().all(|id| id == "msg_custody1"), "a later operation bypassed custody");
    for operation in [first, second, third] {
        let (_, receipt) = request(&dispatcher, Method::GET, &format!("kuvo/data/messages/{operation}"), json!({})).await;
        assert_eq!(receipt["status"], "pending");
    }
}

#[tokio::test]
async fn expiry_during_the_head_check_never_renews_a_follower_alone() {
    let other = Answering::new(&[Answers::Custody]);
    let (_home, dispatcher) = held_for(other.clone());
    hold(&dispatcher, "msg_head", "First").await;
    until_asked(&other, 1).await;
    hold(&dispatcher, "msg_next", "Second").await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while other.held.lock().unwrap().is_empty() {
            other.change.notified().await;
        }
    }).await.unwrap();
    other.held.lock().unwrap().clear();
    *other.answers.lock().unwrap() = [Answers::ExpiredOnceLet, Answers::Takes].into();
    let before = other.asked().len();
    other.computers_changed();
    until_asked(&other, before + 1).await;
    other.gate.notify_one();
    until_asked(&other, before + 3).await;
    assert!(other.held.lock().unwrap().is_empty(), "the second message went ahead of the expired first one");
    assert_eq!(&other.asked()[before..], ["msg_head", "msg_head", "msg_next"]);
}

/// A message held in custody for a sleeping computer, which refused it once awake: the refusal
/// reaches this computer's receipt (asked again, the computer gives its kept answer), never left
/// as still on its way.
#[tokio::test]
async fn a_refusal_after_custody_reaches_the_sender() {
    let other = Answering::new(&[Answers::Custody, Answers::Refuses]);
    let (_home, dispatcher) = held_for(other.clone());
    let operation = hold(&dispatcher, "msg_custodyNo", "Refused later").await;
    until_asked(&other, 1).await;
    let receipt = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let (_, receipt) = request(&dispatcher, Method::GET, &format!("kuvo/data/messages/{operation}"), json!({})).await;
            if receipt["status"] != "pending" { return receipt }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }).await.expect("the refusal reached the sender");
    assert_eq!(receipt["status"], "interrupted", "{receipt}");
    assert_eq!(other.asked(), ["msg_custodyNo", "msg_custodyNo"]);
}

/// What a client following the queue of a conversation on `other_key()` sees, read once.
async fn delivery_line(dispatcher: &Dispatcher) -> (Option<String>, Vec<Option<String>>) {
    let (status, shown) = request(dispatcher, Method::GET, &format!("kuvo/sessions/{SESSION}/delivery?computer={}", other_key()), json!({})).await;
    assert_eq!(status, StatusCode::OK, "{shown}");
    let line = |value: &Value| value["deliveryLine"].as_str().map(str::to_owned);
    (line(&shown), shown["items"].as_array().into_iter().flatten().map(line).collect())
}

/// While the conversation's computer is away, each try of a message for it ends with the relay
/// saying it couldn't reach it. Its line stays "Not sent yet" through every round, before, while
/// and after each try: it never flips to "waiting to confirm" and back (#5323). Once that computer
/// is back it goes, once, and the line goes with it.
#[tokio::test]
async fn an_away_computers_message_keeps_one_steady_line_and_goes_once_when_it_is_back() {
    let other = Answering::new(&[Answers::NotNowOnceLet]);
    let (_home, dispatcher) = held_for(other.clone());
    let unsent = Some("Not sent yet · waiting to reach mini-local".to_owned());
    let mut feed = Followed::open(&dispatcher, &format!("kuvo/sessions/{SESSION}/delivery/events?computer={}", other_key())).await;
    let operation = hold(&dispatcher, "msg_steady", "For the away computer").await;
    for round in 1..=3 {
        until_asked(&other, round).await;
        // Its try is out: it's kept as tried, and it's still only on its way.
        assert_eq!(delivery_line(&dispatcher).await, (unsent.clone(), vec![unsent.clone()]), "round {round}, while the try was out");
        other.gate.notify_one();
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(delivery_line(&dispatcher).await, (unsent.clone(), vec![unsent.clone()]), "round {round}, after the relay said it couldn't reach it");
        // (The relay says the computers changed: the lane tries again at once, not in 5 s.)
        other.computers_changed();
    }
    // It's back.
    other.answer(Answers::Takes);
    other.gate.notify_one();
    other.computers_changed();
    let seen = Mutex::new(Vec::new());
    feed.until("its message delivered", |line| {
        seen.lock().unwrap().push(line["deliveryLine"].clone());
        // The stand-in answers the delivery but has no queue feed.
        line["deliveryLine"].is_null() && line["items"].is_null()
            && seen.lock().unwrap().iter().any(|line| line.as_str().is_some())
    }).await;
    let seen = seen.into_inner().unwrap();
    assert!(seen.iter().all(|line| line.is_null() || line == "Not sent yet · waiting to reach mini-local"), "the line flipped: {seen:?}");
    assert!(seen.iter().any(|line| line == "Not sent yet · waiting to reach mini-local"), "the line never said it: {seen:?}");
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(other.took.load(Ordering::SeqCst), 1, "delivered more than once: {:?}", other.asked());
    let (_, receipt) = request(&dispatcher, Method::GET, &format!("kuvo/data/messages/{operation}"), json!({})).await;
    assert_eq!(receipt["status"], "committed", "{receipt}");
    assert_eq!(delivery_line(&dispatcher).await, (None, Vec::new()));
}

/// A message left with this box for an away computer belongs to the box from its `202`: the app
/// restarting (and offering the same id again, as one that never heard the answer does) adds
/// nothing, and the box restarting keeps it. Once its computer is back it goes once.
#[tokio::test]
async fn a_message_left_with_the_box_survives_restarts_and_is_sent_once() {
    let home = tempfile::tempdir().unwrap();
    let draft = json!({ "id": "msg_restarts", "text": "Before the restart", "message": {} });
    let path = format!("kuvo/sessions/{SESSION}/delivery?computer={}", other_key());
    let away = Answering::new(&[Answers::NotNow]);
    let operation = {
        let dispatcher = box_at(home.path(), away.clone());
        let operation = hold(&dispatcher, "msg_restarts", "Before the restart").await;
        until_asked(&away, 1).await;
        // The app, started again, offers it once more under its id: the same receipt, one message.
        let (status, again) = request(&dispatcher, Method::POST, &path, draft.clone()).await;
        assert_eq!((status, again["operation"].as_str()), (StatusCode::ACCEPTED, Some(operation.as_str())), "{again}");
        let (_, items) = delivery_line(&dispatcher).await;
        assert_eq!(items.len(), 1, "the same id was kept twice");
        operation
    };
    // (This box stops: its routes and its outbox's lanes go with it.)
    tokio::time::sleep(Duration::from_millis(100)).await;
    // Started again, its computer back: it goes, once, by itself.
    let back = Answering::new(&[Answers::Takes]);
    let dispatcher = box_at(home.path(), back.clone());
    until_asked(&back, 1).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let (status, again) = request(&dispatcher, Method::POST, &path, draft).await;
    assert_eq!(status, StatusCode::OK, "offered again after it went: {again}");
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!((back.took.load(Ordering::SeqCst), back.asked()), (1, vec!["msg_restarts".to_owned()]));
    let (_, receipt) = request(&dispatcher, Method::GET, &format!("kuvo/data/messages/{operation}"), json!({})).await;
    assert_eq!(receipt["status"], "committed", "{receipt}");
}

/// A conversation's agents that turn every message away for a moment (restarting), then take them.
#[derive(Default)]
struct ComesBack {
    line: Mutex<Vec<Value>>,
    away: std::sync::atomic::AtomicBool,
    tries: AtomicUsize,
    took: AtomicUsize,
}

impl AgentSessionSource for ComesBack {
    fn inventory(&self) -> AgentSessionRead<'_> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn session<'a>(&'a self, id: &'a str) -> AgentCall<'a, Option<Map<String, Value>>> {
        Box::pin(async move {
            Ok((id == SESSION).then(|| json!({ "id": id, "model": { "providerID": "stand", "id": "one" } }).as_object().cloned().unwrap()))
        })
    }

    fn line<'a>(&'a self, id: &'a str) -> AgentCall<'a, Option<Vec<Value>>> {
        Box::pin(async move { Ok((id == SESSION).then(|| self.line.lock().unwrap().clone())) })
    }

    fn put_in_line<'a>(&'a self, _: &'a str, prompt: AgentLinePrompt) -> AgentCall<'a, ()> {
        Box::pin(async move {
            self.tries.fetch_add(1, Ordering::SeqCst);
            if self.away.load(Ordering::SeqCst) {
                return Err(io::Error::new(io::ErrorKind::ConnectionRefused, "The agents are restarting."));
            }
            let mut line = self.line.lock().unwrap();
            if !line.iter().any(|row| row["id"] == prompt.id.as_str()) {
                line.push(json!({ "id": prompt.id, "type": "user", "delivery": "queue", "payload": { "text": prompt.text, "files": prompt.files } }));
                self.took.fetch_add(1, Ordering::SeqCst);
            }
            Ok(())
        })
    }

    fn take_back<'a>(&'a self, _: &'a str, item: &'a str) -> AgentCall<'a, AgentTakeBack> {
        Box::pin(async move {
            let mut line = self.line.lock().unwrap();
            let before = line.len();
            line.retain(|row| row["id"] != item);
            Ok(if line.len() < before { AgentTakeBack::Removed } else { AgentTakeBack::Missing })
        })
    }
}

/// Removed while it's still on its way to its conversation (the app shows it sent, the queue
/// doesn't list it yet): the box waits for it to arrive and takes it out in the same request, so
/// the app asks once and is told it's out, with its words (it never reaches the agent's turn).
#[tokio::test]
async fn a_message_removed_while_still_on_its_way_is_taken_out_as_it_arrives_in_one_request() {
    let home = tempfile::tempdir().unwrap();
    let agents = Arc::new(ComesBack::default());
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(agents.clone());
    let mut routes = Registry::new();
    engine.register(&mut routes);
    let dispatcher = routes.build(LineTiming::default());
    let id = "msg_onItsWay";
    let path = format!("kuvo/sessions/{SESSION}/queue/{id}?receipt=msg_removeOne&arriving=1");
    let remove = request(&dispatcher, Method::DELETE, &path, json!({}));
    let arrives = async {
        // (Once the removal has marked it to be held as it arrives.)
        for _ in 0..400 {
            if engine.queues.get(SESSION).await.unwrap().arriving(id) { break }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(engine.queues.get(SESSION).await.unwrap().arriving(id), "never marked arriving");
        request(&dispatcher, Method::POST, &format!("kuvo/sessions/{SESSION}/send"), json!({ "id": id, "words": "Take this back", "delivery": "queue" })).await
    };
    let ((status, removed), (sent, said)) = tokio::time::timeout(Duration::from_secs(30), async { tokio::join!(remove, arrives) }).await.expect("the removal never answered");
    assert!(sent.is_success(), "{said}");
    assert_eq!(status, StatusCode::OK, "asked to ask again: {removed}");
    assert_eq!(removed["removed"]["words"], "Take this back", "{removed}");
    assert!(agents.line.lock().unwrap().is_empty(), "it stayed in the agents' line: {:?}", agents.line.lock().unwrap());
}

/// A message for a conversation here, sent while its agents are briefly unreachable: the box keeps
/// it and tries again by itself; it reaches them once they're back, once, and the app offering it
/// again meanwhile (its own answer lost) changes nothing.
#[tokio::test]
async fn a_message_sent_while_the_agents_are_briefly_unreachable_goes_once_they_are_back() {
    let home = tempfile::tempdir().unwrap();
    let agents = Arc::new(ComesBack::default());
    agents.away.store(true, Ordering::SeqCst);
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(agents.clone());
    let mut routes = Registry::new();
    engine.register(&mut routes);
    let dispatcher = routes.build(LineTiming::default());
    let draft = json!({ "id": "msg_comesBack", "text": "Run it again", "message": { "delivery": "queue" } });
    let path = format!("kuvo/sessions/{SESSION}/delivery?computer=here");
    let (status, saved) = request(&dispatcher, Method::POST, &path, draft.clone()).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{saved}");
    let operation = saved["operation"].as_str().unwrap().to_owned();
    for _ in 0..400 {
        if agents.tries.load(Ordering::SeqCst) > 0 { break }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(agents.tries.load(Ordering::SeqCst) > 0, "it was never tried");
    let (status, again) = request(&dispatcher, Method::POST, &path, draft.clone()).await;
    assert_eq!((status, again["operation"].as_str()), (StatusCode::ACCEPTED, Some(operation.as_str())), "{again}");
    agents.away.store(false, Ordering::SeqCst);
    let mut settled = Value::Null;
    for _ in 0..200 {
        settled = request(&dispatcher, Method::GET, &format!("kuvo/data/messages/{operation}"), json!({})).await.1;
        if settled["status"] != "pending" { break }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(settled["status"], "committed", "{settled}");
    let (status, _) = request(&dispatcher, Method::POST, &path, draft).await;
    assert_eq!(status, StatusCode::OK);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(agents.took.load(Ordering::SeqCst), 1);
    assert_eq!(agents.line.lock().unwrap().len(), 1, "{:?}", agents.line.lock().unwrap());
}

/// What a computer's page says waits for it: only what's still here, and only for that computer.
#[tokio::test]
async fn messages_kept_for_a_computer_are_counted_until_they_are_with_it() {
    let other = Answering::new(&[Answers::NotNow]);
    let (home, dispatcher) = held_for(other.clone());
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap();
    assert!(engine.waiting_messages().await.is_empty());
    for (count, id) in ["msg_one", "msg_two"].into_iter().enumerate() {
        hold(&dispatcher, id, "Later").await;
        assert_eq!(engine.waiting_messages().await, std::collections::HashMap::from([(other_key(), count + 1)]));
    }
    other.answer(Answers::Takes);
    other.computers_changed();
    for _ in 0..400 {
        if engine.waiting_messages().await.is_empty() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("they went, and are still counted: {:?}", engine.waiting_messages().await);
}

/// A computer that can't bring a message's files gets them in the message, up to what it takes;
/// more is refused before anything goes, and says what helps.
#[tokio::test]
async fn an_earlier_kuvo_gets_small_files_in_the_message_and_big_ones_say_it_needs_an_update() {
    let other = Answering::new(&[Answers::Takes]);
    let (home, dispatcher) = held_for(other.clone());
    let path = format!("kuvo/sessions/{SESSION}/delivery?computer={}", other_key());
    let send = async |id: &str, size: usize| {
        let file = home.path().join("notes.txt");
        std::fs::write(&file, vec![b'a'; size]).unwrap();
        let uri = url::Url::from_file_path(&file).unwrap().to_string();
        request(&dispatcher, Method::POST, &path, json!({ "id": id, "text": "Read this", "message": { "files": [{ "uri": uri, "name": "notes.txt" }] } })).await
    };
    let (status, refused) = send("msg_big", 6 * 1024 * 1024).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    assert!(refused["message"].as_str().unwrap().starts_with("mini-local needs a newer Kuvo"), "{refused}");
    let (status, saved) = send("msg_small", 1024).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{saved}");
    until_asked(&other, 1).await;
    assert_eq!(other.asked(), ["msg_small"]);
    assert!(!home.path().join("run/owned-data/outgoing").exists(), "nothing is kept for it to bring");
}

#[tokio::test]
async fn files_saved_for_a_computer_that_turns_out_to_be_on_an_earlier_kuvo_go_in_the_message() {
    let features = |features: &[&str]| {
        let mut other = Answering::new(&[Answers::Takes]);
        Arc::get_mut(&mut other).unwrap().features = features.iter().map(|feature| (*feature).to_owned()).collect();
        other
    };
    let quiet = features(&[]);
    let (home, dispatcher) = held_for(quiet.clone());
    let path = format!("kuvo/sessions/{SESSION}/delivery?computer={}", other_key());
    let outgoing = home.path().join("run/owned-data/outgoing");
    let left = || std::fs::read_dir(&outgoing).map_or(0, Iterator::count);
    let file = |name: &str, size: usize| {
        let file = home.path().join(name);
        std::fs::write(&file, vec![b'a'; size]).unwrap();
        json!({ "uri": url::Url::from_file_path(&file).unwrap().to_string(), "name": name })
    };
    let send = |id: &str, files: Vec<Value>| request(&dispatcher, Method::POST, &path, json!({ "id": id, "text": "Read this", "message": { "files": files } }));
    // One that's refused leaves nothing, also of the files before the one it's refused for.
    let (status, refused) = send("msg_over", vec![file("small.txt", 1024), file("over.txt", 50 * 1024 * 1024 + 1)]).await;
    assert_eq!((status, left()), (StatusCode::BAD_REQUEST, 0), "{refused}");
    for (id, size) in [("msg_small", 1024), ("msg_big", 6 * 1024 * 1024)] {
        let (status, saved) = send(id, vec![file("notes.txt", size)]).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{saved}");
    }
    assert_eq!((left(), quiet.asked().len()), (2, 0));
    drop(dispatcher);

    let earlier = features(&[crate::OWNER_REQUESTS]);
    let dispatcher = box_at(home.path(), earlier.clone());
    until_asked(&earlier, 1).await;
    assert_eq!(earlier.asked(), ["msg_small"]);
    let line = loop {
        let (_, shown) = request(&dispatcher, Method::GET, &path, json!(null)).await;
        if let [only] = shown["items"].as_array().unwrap().as_slice() { break only["deliveryLine"].clone(); }
        tokio::time::sleep(Duration::from_millis(5)).await;
    };
    assert_eq!(line, "Not sent yet · mini-local needs a newer Kuvo for files over 5 MB");
    assert_eq!(left(), 1, "the big one's file waits with it");
}
