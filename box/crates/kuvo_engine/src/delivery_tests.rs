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
        Box::pin(async move { Ok((id == SESSION).then(|| self.line.lock().unwrap().clone())) })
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
            Ok(AgentEdit::Changed(revision + 1))
        })
    }
}

async fn request(dispatcher: &Dispatcher, method: Method, path: &str, body: Value) -> (StatusCode, Value) {
    let answer = dispatcher
        .dispatch(
            DispatchRequest {
                method,
                path: path.into(),
                headers: HeaderMap::new(),
                body: body.to_string().into(),
                caller: Caller::Local(Transport::Http { origin: LocalOrigin::App, internal: false }),
            },
            CancellationToken::new(),
        )
        .await;
    let bytes = answer.body.collect().await.unwrap().to_bytes();
    (answer.status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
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

/// Asked again while its handoff is still settling (`409`).
async fn settled(dispatcher: &Dispatcher, method: Method, path: &str, body: Value) -> (StatusCode, Value) {
    for _ in 0..500 {
        let answer = request(dispatcher, method.clone(), path, body.clone()).await;
        if answer.0 != StatusCode::CONFLICT || answer.1["message"] != "The message is being handed to the agent." {
            return answer;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("the handoff never settled");
}

#[tokio::test]
async fn taking_back_a_draft_its_queue_has_takes_the_queues_copy_and_it_never_goes_twice() {
    let id = "msg_lostAnswer1";
    let (_home, dispatcher, agents, operation) = lost_handoff(id).await;
    // The outbox doesn't hand its words back: they'd be sent again while the queue's copy goes.
    let path = format!("kuvo/sessions/{SESSION}/delivery/{id}?computer=here&receipt=msg_receiptOne");
    let (status, answer) = settled(&dispatcher, Method::DELETE, &path, json!({})).await;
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
    let (status, answer) = settled(&dispatcher, Method::POST, &path, change.clone()).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "the outbox edited its own copy: {answer}");
    let path = format!("kuvo/sessions/{SESSION}/queue/{id}/edit");
    let (status, opened) = request(&dispatcher, Method::GET, &path, json!({})).await;
    assert_eq!((status, &opened["words"], &opened["revision"]), (StatusCode::OK, &json!("Fix the failing test"), &json!(0)), "{opened}");
    let (status, edited) = request(&dispatcher, Method::POST, &path, change.clone()).await;
    assert_eq!(status, StatusCode::OK, "{edited}");
    assert_eq!(edited["edited"], json!({ "id": id, "revision": 1 }));
    let line = agents.line.lock().unwrap().clone();
    assert_eq!(line.len(), 1);
    assert_eq!((&line[0]["id"], &line[0]["payload"]["text"]), (&json!(id), &json!("Fix the failing test, then run it twice")));
    // An edit made from the revision before is refused, with the one it has now.
    let (status, stale) = request(&dispatcher, Method::POST, &path, change).await;
    assert_eq!((status, &stale["revision"]), (StatusCode::CONFLICT, &json!(1)), "{stale}");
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
        Box::pin(async { Err(kuvo_server::Refusal::new(StatusCode::SERVICE_UNAVAILABLE, "Not answering.")) })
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
    events: tokio::sync::broadcast::Sender<crate::AgentEvent>,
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

    fn events(&self) -> Option<tokio::sync::broadcast::Receiver<crate::AgentEvent>> {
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
        events: tokio::sync::broadcast::channel(16).0,
        lines: tokio::sync::watch::channel(0).0,
    });
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(agents.clone());
    let delivered = json!({ "sessionID": SESSION, "inboxID": "msg_afterRun" });
    let _ = agents.events.send(crate::AgentEvent { session: SESSION.into(), kind: "session.inbox.delivered", data: delivered });
    tokio::time::sleep(Duration::from_millis(100)).await;
    let mut queues = engine.queues.changes();
    queues.borrow_and_update();
    agents.line.lock().unwrap().clear();
    agents.lines.send_modify(|count| *count += 1);
    let told = tokio::time::timeout(Duration::from_secs(2), queues.changed()).await;
    assert!(matches!(told, Ok(Ok(()))), "the queues weren't read again as the message left the line");
}
