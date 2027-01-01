//! The queue's buttons (Resume, Send Now, Steer, Reorder) while this computer's coding agents
//! can't find the conversation yet: still starting, or too busy to answer in time. The client is
//! told so, and to try again, never that the conversation doesn't exist (#5228). Real routes and
//! queue store in a scratch home and stand-in coding agents. Deadline cases wait for the clock.

use std::{sync::Arc, time::Duration};

use http::{HeaderMap, Method, StatusCode};
use kuvo_server::{Caller, DispatchRequest, Dispatcher, LineTiming, LocalOrigin, Registry, Transport};
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use crate::{AgentCall, AgentSessionRead, AgentSessionSource, Engine};

const SESSION: &str = "ses_findingIt";

/// Coding agents too busy to say whether a conversation is theirs.
#[derive(Default)]
struct NeverAnswering(tokio::sync::Notify);

impl AgentSessionSource for NeverAnswering {
    fn inventory(&self) -> AgentSessionRead<'_> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn session<'a>(&'a self, _: &'a str) -> AgentCall<'a, Option<Map<String, Value>>> {
        self.0.notify_one();
        Box::pin(std::future::pending())
    }
}

fn routes(engine: &Engine) -> Dispatcher {
    let mut routes = Registry::new();
    engine.register(&mut routes);
    routes.build(LineTiming::default())
}

async fn call(dispatcher: &Dispatcher, method: Method, path: &str, body: Value) -> (StatusCode, Value) {
    let request = DispatchRequest {
        method: method.clone(),
        path: path.into(),
        headers: HeaderMap::new(),
        body: body.to_string().into(),
        caller: Caller::Local(Transport::Http { origin: LocalOrigin::App, internal: false }),
    };
    // (Well past any deadline of the box's: an answer that never comes fails, rather than hangs.)
    let answer = tokio::time::timeout(Duration::from_secs(60), dispatcher.dispatch(request, CancellationToken::new()))
        .await
        .unwrap_or_else(|_| panic!("{path}: no answer"));
    let status = answer.status;
    let bytes = answer.checked_body(method.as_str(), path).await;
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

/// Each queue button, as the app presses it.
fn buttons() -> [(Method, String, Value); 8] {
    let queue = format!("kuvo/sessions/{SESSION}/queue");
    [
        (Method::POST, format!("{queue}/resume"), json!({})),
        (Method::POST, format!("{queue}/msg_waiting/now"), json!({})),
        (Method::POST, format!("{queue}/msg_waiting/steer"), json!({})),
        (Method::POST, format!("{queue}/reorder"), json!({ "item": "msg_waiting", "anchor": "msg_first", "before": true })),
        (Method::POST, format!("{queue}/hold"), json!({})),
        (Method::POST, format!("kuvo/sessions/{SESSION}/stop"), json!({})),
        (Method::GET, format!("{queue}/msg_waiting/edit"), json!({})),
        (Method::POST, format!("{queue}/msg_waiting/edit"), json!({"words":"Changed","revision":0})),
    ]
}

#[tokio::test]
async fn a_queue_button_pressed_while_the_coding_agents_are_too_busy_to_answer_says_so() {
    let home = tempfile::tempdir().unwrap();
    let agents = Arc::new(NeverAnswering::default());
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(agents.clone());
    let dispatcher = routes(&engine);
    let busy = json!({ "message": "This computer is busy: its coding agents didn't answer in time. Try again in a moment.", "busy": true });
    for (method, path, body) in buttons() {
        // Let disk reads finish on real time. Only move the clock once the
        // route has started its bounded lookup and the agent is holding it.
        let mut answer = std::pin::pin!(call(&dispatcher, method, &path, body));
        tokio::select! {
            early = &mut answer => panic!("{path} answered before the lookup: {early:?}"),
            () = agents.0.notified() => {}
        }
        tokio::time::pause();
        tokio::time::advance(super::FINDING).await;
        tokio::time::resume();
        assert_eq!(answer.await, (StatusCode::GATEWAY_TIMEOUT, busy.clone()), "{path}");
    }
}

#[tokio::test]
async fn a_queue_button_pressed_before_the_coding_agents_have_started_says_so() {
    let home = tempfile::tempdir().unwrap();
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap();
    let dispatcher = routes(&engine);
    let starting = json!({ "message": "The coding agents on this computer are still starting. Try again in a moment.", "busy": true });
    for (method, path, body) in buttons() {
        assert_eq!(call(&dispatcher, method, &path, body).await, (StatusCode::SERVICE_UNAVAILABLE, starting.clone()), "{path}");
    }
}

/// A stand-in that records each accepted prompt, and does not run the resident reset watcher:
/// this exercises the message-delivery path when a reset is already due but the watcher hasn't
/// acquired the conversation's turn lock yet.
#[derive(Default)]
struct Accepts(std::sync::Mutex<Vec<String>>);

impl AgentSessionSource for Accepts {
    fn inventory(&self) -> AgentSessionRead<'_> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn session<'a>(&'a self, id: &'a str) -> AgentCall<'a, Option<Map<String, Value>>> {
        Box::pin(async move {
            Ok(Some(json!({
                "id": id, "metadata": {"kuvo":{"startedBy":"ses_lead"}},
                "model":{"providerID":"stand-in","id":"one"}
            }).as_object().unwrap().clone()))
        })
    }

    fn line<'a>(&'a self, _: &'a str) -> AgentCall<'a, Option<Vec<Value>>> {
        Box::pin(async { Ok(Some(vec![])) })
    }

    fn put_in_line<'a>(&'a self, _: &'a str, prompt: crate::AgentLinePrompt) -> AgentCall<'a, ()> {
        Box::pin(async move {
            self.0.lock().unwrap().push(prompt.id);
            Ok(())
        })
    }

    fn has_message<'a>(&'a self, _: &'a str, id: &'a str) -> AgentCall<'a, bool> {
        Box::pin(async move { Ok(self.0.lock().unwrap().iter().any(|item| item == id)) })
    }
}

/// A message that waited for more than a month still goes, and one that went then doesn't go
/// again, though nothing but its conversation knows of it any more.
#[tokio::test]
async fn an_old_message_goes_once_also_when_its_receipt_is_gone() {
    let home = tempfile::tempdir().unwrap();
    let agents = Arc::new(Accepts::default());
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(agents.clone());
    let dispatcher = routes(&engine);
    let made = kuvo_store::now_ms() - 40 * 86_400_000;
    let id = format!("msg_{:012x}ABCDEFGHIJKLMN", (made << 12) & 0xffff_ffff_ffff);
    for way in ["send", "draft", "send"] {
        let words = if way == "send" { "words" } else { "text" };
        let mut body = json!({ "id": id, "delivery": "queue" });
        body[words] = "Hello".into();
        if way == "draft" { body = json!({ "id": id, "text": "Hello", "message": {} }); }
        let (status, answer) = call(&dispatcher, Method::POST, &format!("kuvo/sessions/{SESSION}/{way}"), body).await;
        assert_eq!(status, StatusCode::OK, "{way}: {answer}");
        assert_eq!(*agents.0.lock().unwrap(), [id.clone()], "{way}");
        let messages = kuvo_store::messages::Messages::of(home.path());
        messages.change(|db| Ok(db.execute("DELETE FROM done", [])?)).await.unwrap();
    }
    // A new one whose receipt went with a damaged database: the same.
    let id = super::super::send::new_id(&engine).ok().unwrap();
    for _ in 0..2 {
        let (status, answer) = call(&dispatcher, Method::POST, &format!("kuvo/sessions/{SESSION}/send"), json!({ "id": id, "words": "Hello again" })).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(agents.0.lock().unwrap().iter().filter(|sent| **sent == id).count(), 1);
        kuvo_store::messages::Messages::of(home.path()).change(|db| {
            db.execute("DELETE FROM done", [])?;
            kuvo_store::messages::set_state(db, "damaged", &(kuvo_store::now_ms() + 1).to_string())
        }).await.unwrap();
    }
}

#[tokio::test]
async fn a_direct_prompt_waits_at_a_provider_limit_even_without_a_configured_cap() {
    use super::{QueueEvent, react};
    let home = tempfile::tempdir().unwrap();
    let agents = Arc::new(Accepts::default());
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(agents.clone());
    let at = crate::disk::now();
    let stop = super::limit::classify(&json!({
        "type":"limit","limit":{"scope":"provider","resetsAt":at + 3_600_000}
    }), at).unwrap();
    react(&engine, SESSION, QueueEvent::Failed(Some(stop)), at).await.unwrap();
    for _ in 0..2 {
        let held = engine.keep_agent_prompt_at_cap(SESSION, crate::AgentLinePrompt {
            id: "msg_direct".into(), text: "Next".into(), files: vec![],
            queue: false, send_now: false, metadata: None,
        }).await;
        assert!(matches!(held, Ok(true)));
    }
    assert!(agents.0.lock().unwrap().is_empty());
    react(&engine, SESSION, QueueEvent::Model {
        provider: "other".into(), model: "two".into(),
    }, at + 1).await.unwrap();
    assert_eq!(*agents.0.lock().unwrap(), ["msg_direct"]);
}

#[tokio::test]
async fn limit_reset_a_letter_releases_a_due_stop_before_the_watcher_in_waiting_order() {
    use super::{QueueEvent, react};
    use crate::{LetterDelivery, LetterPrompt, LetterText, LetterTiming};

    let home = tempfile::tempdir().unwrap();
    let agents = Arc::new(Accepts::default());
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(agents.clone());
    let at = crate::disk::now();
    let reset = at + 5_000;
    let stop = super::limit::classify(&json!({
        "type":"limit","message":"Usage limit reached.",
        "limit":{"scope":"provider","resetsAt":reset}
    }), at).unwrap();
    react(&engine, SESSION, QueueEvent::Failed(Some(stop)), at).await.unwrap();
    let letter = |id: &str| LetterPrompt {
        id: id.into(), immediate: LetterText {text: id.into(), metadata: None},
        when_queued: None, from: "Lead".into(), words: id.into(), timing: LetterTiming::Now,
    };
    let before = engine.deliver_letter(SESSION, letter("msg_first")).await.ok().expect("first letter");
    assert!(matches!(before, LetterDelivery::Queued(ref reason) if reason.contains("It resets at") && reason.contains("waits for the reset")));
    assert!(agents.0.lock().unwrap().is_empty());
    // The real clock crosses the advertised reset; the watcher's absence makes the race deterministic.
    tokio::time::sleep(Duration::from_millis(reset.saturating_sub(crate::disk::now()) + 1)).await;
    let second = engine.deliver_letter(SESSION, letter("msg_second")).await.ok().expect("second letter");
    assert!(matches!(second, LetterDelivery::Queued(_)));
    assert_eq!(*agents.0.lock().unwrap(), ["msg_first"]);
    assert!(!engine.queues.get(SESSION).await.unwrap().is_paused());
    react(&engine, SESSION, QueueEvent::Drain, crate::disk::now()).await.unwrap();
    assert_eq!(*agents.0.lock().unwrap(), ["msg_first", "msg_second"]);
}

#[tokio::test]
async fn limit_reset_an_explicit_user_pause_is_not_reopened_by_a_letter() {
    use super::{QueueEvent, react};
    use crate::{LetterDelivery, LetterPrompt, LetterText, LetterTiming};
    let home = tempfile::tempdir().unwrap();
    let agents = Arc::new(Accepts::default());
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(agents.clone());
    let at = crate::disk::now();
    let stop = super::limit::classify(&json!({
        "type":"limit","message":"Usage limit reached.",
        "limit":{"scope":"provider","resetsAt":at}
    }), at).unwrap();
    react(&engine, SESSION, QueueEvent::Failed(Some(stop)), at).await.unwrap();
    assert!(engine.pause_for_user(SESSION, true).await.is_ok());
    let letter = LetterPrompt {
        id: "msg_afterPause".into(), immediate: LetterText {text: "Hello".into(), metadata: None},
        when_queued: None, from: "Lead".into(), words: "Hello".into(), timing: LetterTiming::Now,
    };
    let delivery = engine.deliver_letter(SESSION, letter).await.ok().expect("letter");
    assert!(matches!(delivery, LetterDelivery::Queued(ref reason) if reason.contains("user paused")));
    assert!(agents.0.lock().unwrap().is_empty());
    assert!(engine.queues.get(SESSION).await.unwrap().is_paused());
}

// A bot's queue stopped while news of its sessions waits, some in its agent's line and some on the
// box: what you send it then goes ahead of all of it; the news keeps its own order (#5632). One you
// put somewhere yourself stays there.
#[tokio::test]
async fn a_message_sent_while_paused_goes_ahead_of_session_news() {
    let home = tempfile::tempdir().unwrap();
    let store = super::QueueStore::open(home.path());
    let note = json!({ "kuvo": { "note": { "from": "Its sessions", "line": "“Build” finished", "sessions": ["ses_a"] } } });
    let inbox: Vec<super::Inbox> = serde_json::from_value(json!([
        { "id": "msg_newsInLine", "type": "user", "delivery": "queue", "payload": { "text": "news", "metadata": note } },
    ]))
    .unwrap();
    // (Held, as a Stop holds what was to be steered.)
    let line = inbox.clone();
    store.put("ses_bot", move |queue| queue.keep_held(vec!["msg_newsInLine".into()], &line, super::HeldBy::Failure)).await.unwrap();
    let prompt = |id: &str, metadata: Option<Value>| super::Prompt {
        id: id.into(), text: id.into(), delivery: super::Delivery::Queue, send_now: false, files: Vec::new(), metadata,
    };
    // (A bot named as the news is shown from is no news.)
    for (id, metadata) in [("msg_newsOnBox", Some(note)), ("msg_fromUser", None)] {
        assert!(store.keep("ses_bot", &prompt(id, metadata), None, Some("Its sessions".into()), None, false).await.unwrap());
    }
    let queue = store.get("ses_bot").await.unwrap();
    assert_eq!(queue.order(&inbox), ["msg_fromUser", "msg_newsInLine", "msg_newsOnBox"]);
    let shown = queue.shown(home.path());
    assert!(shown["waiting"].as_array().unwrap().iter().all(|row| row.get("news").is_none()), "{shown}");
    // One taken out from just before the news goes back there, after your other message.
    let line = inbox.clone();
    store.put("ses_bot", move |queue| {
        let mut item = queue.waiting.iter().find(|row| row.id == "msg_fromUser").unwrap().clone();
        item.id = "msg_second".into();
        queue.restore_before(item, Some("msg_newsOnBox"), &line);
    }).await.unwrap();
    let queue = store.get("ses_bot").await.unwrap();
    assert_eq!(queue.order(&inbox), ["msg_fromUser", "msg_second", "msg_newsInLine", "msg_newsOnBox"]);
    store.put("ses_bot", |queue| queue.waiting.retain(|row| row.id != "msg_second")).await.unwrap();
    // News you put first stays first; what comes after that still goes ahead of the rest of it.
    let placed = ["msg_newsInLine", "msg_fromUser", "msg_newsOnBox"].map(str::to_owned).to_vec();
    store.put("ses_bot", move |queue| queue.order = placed).await.unwrap();
    assert!(store.keep("ses_bot", &prompt("msg_another", None), None, None, None, false).await.unwrap());
    let queue = store.get("ses_bot").await.unwrap();
    assert_eq!(queue.order(&inbox), ["msg_newsInLine", "msg_fromUser", "msg_another", "msg_newsOnBox"]);
}

/// Hold one lookup or delivery until the test releases it.
#[derive(Default)]
struct Handoff(std::sync::Mutex<Option<(tokio::sync::oneshot::Sender<()>, tokio::sync::oneshot::Receiver<()>)>>);

impl Handoff {
    fn block(&self) -> (tokio::sync::oneshot::Receiver<()>, tokio::sync::oneshot::Sender<()>) {
        let (here, arrived) = tokio::sync::oneshot::channel();
        let (go, wait) = tokio::sync::oneshot::channel();
        *self.0.lock().unwrap() = Some((here, wait));
        (arrived, go)
    }

    async fn wait(&self) {
        let next = self.0.lock().unwrap().take();
        if let Some((here, go)) = next {
            here.send(()).unwrap();
            go.await.unwrap();
        }
    }
}

/// A conversation's agent that takes what's sent, and whose newest rows are as a test sets them.
#[derive(Default)]
struct Ran {
    found: tokio::sync::Notify,
    reading_turn: tokio::sync::Notify,
    interrupted: std::sync::Mutex<Vec<String>>,
    checking_turn: Handoff,
    preparing: Handoff,
    confirming: Handoff,
    sending: Handoff,
    busy: bool,
    line_changed: Option<tokio::sync::watch::Sender<u64>>,
    observed: tokio::sync::Notify,
    waiting: std::sync::Mutex<Vec<Value>>,
    after_read: std::sync::Mutex<Option<Value>>,
    sent: std::sync::Mutex<Vec<String>>,
    rows: std::sync::Mutex<Vec<Value>>,
    /// Its turn ends at a limit just before a stop reaches it.
    ends_first: bool,
    stopping: std::sync::atomic::AtomicBool,
    /// The turn under way each time it's asked, including one still starting
    /// before the running list says it's busy. The last one stays until it ends.
    turns: std::sync::Mutex<Vec<&'static str>>,
    /// The turn that kept it `busy` has ended.
    ended: std::sync::atomic::AtomicBool,
}

impl AgentSessionSource for Ran {
    fn running_changes(&self) -> Option<tokio::sync::watch::Receiver<Arc<std::collections::BTreeSet<String>>>> {
        let running = self.busy && !self.ended.load(std::sync::atomic::Ordering::SeqCst);
        running.then(|| tokio::sync::watch::channel(Arc::new([SESSION.to_owned()].into())).1)
    }

    fn current_turn<'a>(&'a self, _: &'a str) -> AgentCall<'a, Option<String>> {
        Box::pin(async move {
            self.reading_turn.notify_waiters();
            self.checking_turn.wait().await;
            let mut turns = self.turns.lock().unwrap();
            if self.ended.load(std::sync::atomic::Ordering::SeqCst) {
                return Ok(None);
            }
            let now = if turns.len() > 1 { Some(turns.remove(0)) } else { turns.first().copied() };
            Ok(now.or(self.busy.then_some("msg_work")).map(str::to_owned))
        })
    }

    fn message_created<'a>(&'a self, _: &'a str, id: &'a str) -> AgentCall<'a, Option<u64>> {
        Box::pin(async move { Ok((id == "msg_work").then_some(1000)) })
    }

    fn waiting_since<'a>(&'a self, _: &'a str, id: &'a str) -> AgentCall<'a, Option<u64>> {
        Box::pin(async move {
            let waiting = self.waiting.lock().unwrap();
            Ok(waiting.iter().find(|row| row["id"] == id).and_then(|row| row["at"].as_u64()))
        })
    }

    fn interrupt<'a>(&'a self, _: &'a str, _: bool) -> AgentCall<'a, bool> {
        Box::pin(async move {
            if self.ends_first {
                tokio::time::sleep(Duration::from_millis(3)).await;
                *self.rows.lock().unwrap() = vec![json!({ "type": "idle", "outcome": "failed", "time": { "created": crate::disk::now() } })];
                tokio::time::sleep(Duration::from_millis(3)).await;
            }
            if self.busy {
                let turn = self.turns.lock().unwrap().last().copied().unwrap_or("msg_work");
                self.interrupted.lock().unwrap().push(turn.to_owned());
            }
            self.stopping.store(true, std::sync::atomic::Ordering::SeqCst);
            Ok(self.busy)
        })
    }

    fn inventory(&self) -> AgentSessionRead<'_> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn session<'a>(&'a self, id: &'a str) -> AgentCall<'a, Option<Map<String, Value>>> {
        Box::pin(async move {
            self.preparing.wait().await;
            self.found.notify_waiters();
            Ok(Some(json!({ "id": id, "model": { "providerID": "stand-in", "id": "one" } }).as_object().unwrap().clone()))
        })
    }

    fn line<'a>(&'a self, _: &'a str) -> AgentCall<'a, Option<Vec<Value>>> {
        Box::pin(async move {
            let waiting = self.waiting.lock().unwrap().clone();
            if let Some(next) = self.after_read.lock().unwrap().take() {
                self.waiting.lock().unwrap().push(next);
            }
            if !waiting.is_empty() {
                self.observed.notify_one();
            }
            Ok(Some(waiting))
        })
    }

    fn set_delivery<'a>(&'a self, _: &'a str, id: &'a str, queue: bool) -> AgentCall<'a, ()> {
        Box::pin(async move {
            let mut waiting = self.waiting.lock().unwrap();
            let row = waiting.iter_mut().find(|row| row["id"] == id).unwrap();
            row["delivery"] = json!(if queue { "queue" } else { "steer" });
            if queue {
                row["sendNow"] = false.into();
            }
            Ok(())
        })
    }

    fn advance_line<'a>(&'a self, id: &'a str, item: &'a str, _: bool, _: bool) -> AgentCall<'a, bool> {
        Box::pin(async move {
            self.set_delivery(id, item, false).await?;
            Ok(!self.busy || self.stopping.load(std::sync::atomic::Ordering::SeqCst))
        })
    }

    fn stop_and_send<'a>(&'a self, id: &'a str, item: &'a str, offer: &'a str) -> AgentCall<'a, bool> {
        assert_eq!(offer, "accepted");
        self.advance_line(id, item, true, true)
    }

    fn line_changes(&self) -> Option<tokio::sync::watch::Receiver<u64>> {
        self.line_changed.as_ref().map(|watch| watch.subscribe())
    }

    fn put_in_line<'a>(&'a self, _: &'a str, prompt: crate::AgentLinePrompt) -> AgentCall<'a, ()> {
        Box::pin(async move {
            self.sending.wait().await;
            if self.busy && (prompt.queue || self.line_changed.is_some()) {
                let delivery = if prompt.queue { "queue" } else { "steer" };
                self.waiting.lock().unwrap().push(json!({"id":prompt.id, "delivery":delivery}));
            } else {
                self.sent.lock().unwrap().push(prompt.id);
            }
            Ok(())
        })
    }

    fn has_message<'a>(&'a self, _: &'a str, id: &'a str) -> AgentCall<'a, bool> {
        Box::pin(async move {
            self.confirming.wait().await;
            Ok(self.sent.lock().unwrap().iter().any(|item| item == id))
        })
    }

    fn recent<'a>(&'a self, _: &'a str, _: u32) -> AgentCall<'a, Vec<Value>> {
        Box::pin(async move { Ok(self.rows.lock().unwrap().clone()) })
    }
}

#[tokio::test]
async fn after_sign_in_the_next_message_waits_while_the_first_turn_is_starting() {
    let home = tempfile::tempdir().unwrap();
    let agents = Arc::new(Ran::default());
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap()
        .with_agent_sessions(agents.clone());
    for id in ["msg_first", "msg_next"] {
        keep(&engine, SESSION, id).await;
    }
    engine.queues.put(SESSION, |q| q.ordered = true).await.unwrap();
    super::limit::release(&engine, SESSION).await.unwrap();
    assert_eq!(*agents.sent.lock().unwrap(), ["msg_first"]);

    // The first message left the agent's line. That change wakes the queue
    // before the agent finishes preparing the turn and announces it as running.
    agents.turns.lock().unwrap().push("msg_first");
    super::limit::release(&engine, SESSION).await.unwrap();
    assert_eq!(*agents.sent.lock().unwrap(), ["msg_first"]);
    assert!(engine.queues.get(SESSION).await.unwrap().contains("msg_next"));

    agents.ended.store(true, std::sync::atomic::Ordering::SeqCst);
    super::limit::release(&engine, SESSION).await.unwrap();
    assert_eq!(*agents.sent.lock().unwrap(), ["msg_first", "msg_next"]);
}

#[tokio::test]
async fn a_failed_turn_cannot_hold_a_message_sent_after_its_end() {
    use super::{QueueEvent, react};

    for (with_waiting, between_reads) in [(false, false), (true, false), (false, true)] {
        let home = tempfile::tempdir().unwrap();
        let agents = Arc::new(Ran::default());
        // The person saw the failure and sent the next prompt before the queue heard of it.
        *agents.rows.lock().unwrap() = vec![json!({
            "type": "idle", "outcome": "failed", "time": {"created": 2000}
        })];
        let next = json!({"id":"msg_next", "delivery":"steer", "at":2001});
        let mut inbox = Vec::new();
        if between_reads {
            *agents.after_read.lock().unwrap() = Some(next.clone());
        } else {
            inbox.push(next.clone());
        }
        if with_waiting {
            inbox.push(json!({"id":"msg_waiting", "delivery":"steer", "at":1999}));
        }
        *agents.waiting.lock().unwrap() = inbox;
        let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap()
            .with_agent_sessions(agents.clone());

        react(&engine, SESSION, QueueEvent::Failed(None), 2002).await.unwrap();
        let queue = engine.queues.get(SESSION).await.unwrap();
        let waiting = agents.waiting.lock().unwrap();
        assert_eq!(waiting[0], next);
        assert_eq!(queue.is_paused(), with_waiting);
        assert_eq!(queue.held, if with_waiting { vec!["msg_waiting"] } else { vec![] });
        if with_waiting {
            assert_eq!(waiting[1]["delivery"], "queue");
        }
    }
}

#[tokio::test]
async fn a_stop_or_sign_in_wait_still_holds_the_next_message() {
    use super::{QueueEvent, react};

    for event in [QueueEvent::Interrupted { turn: None, stopped: true }, QueueEvent::Failed(None)] {
        let home = tempfile::tempdir().unwrap();
        let agents = Arc::new(Ran::default());
        *agents.rows.lock().unwrap() = vec![json!({
            "type": "idle", "outcome": "failed", "time": {"created": 2000}, "error": {"type": "signin"}
        })];
        *agents.waiting.lock().unwrap() = vec![json!({"id":"msg_next", "delivery":"steer", "at":2001})];
        let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap()
            .with_agent_sessions(agents.clone());

        react(&engine, SESSION, event, 2002).await.unwrap();
        assert_eq!(agents.waiting.lock().unwrap()[0]["delivery"], "queue");
        assert!(engine.queues.get(SESSION).await.unwrap().is_paused());
    }
}

#[tokio::test]
async fn a_failed_turn_cannot_hold_a_late_card_answer() {
    use super::{QueueEvent, react};

    for with_waiting in [false, true] {
        let home = tempfile::tempdir().unwrap();
        let agents = Arc::new(Ran::default());
        *agents.rows.lock().unwrap() = vec![json!({"type":"idle", "outcome":"failed"})];
        // The answer was committed after the failure, before its queue event was handled.
        let answer = json!({"id":"msg_ask_late", "delivery":"steer", "sendNow":true,
            "payload":{"metadata":{"kuvo":{"note":"askAnswer"}}}});
        let mut inbox = vec![answer.clone()];
        if with_waiting {
            inbox.push(json!({"id":"msg_waiting", "delivery":"steer"}));
        }
        *agents.waiting.lock().unwrap() = inbox;
        let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap()
            .with_agent_sessions(agents.clone());
        react(&engine, SESSION, QueueEvent::Failed(None), crate::disk::now()).await.unwrap();
        let queue = engine.queues.get(SESSION).await.unwrap();
        assert_eq!(agents.waiting.lock().unwrap()[0], answer);
        assert_eq!(queue.is_paused(), with_waiting);
        assert_eq!(queue.held, if with_waiting { vec!["msg_waiting"] } else { vec![] });
    }
}

// A turn stops at a usage limit, and the conversation runs again before or after the queue keeps
// that stop (a message you sent at once, its turn going through): whichever comes first, it isn't
// held by the older stop afterwards, and what waits goes (#5749's row, which said blocked until
// it ran again, and stayed so when the stop came last).
#[tokio::test]
async fn a_conversation_that_ran_again_after_its_limit_is_never_held_by_that_older_stop() {
    use super::{QueueEvent, react, went_through};
    let failed = json!({ "type": "idle", "outcome": "failed" });
    let ran = json!([{ "type": "idle", "outcome": "succeeded" }, { "type": "assistant" }, { "type": "user" }, failed]);
    let limit = |at: u64| json!({ "type": "limit", "message": "Usage limit reached.", "limit": { "scope": "provider", "resetsAt": at + 3_600_000 } });

    // The stop is kept only after it ran again (your message went at once, before the queue heard
    // of the failure): it isn't kept.
    let home = tempfile::tempdir().unwrap();
    let agents = Arc::new(Ran::default());
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(agents.clone());
    let at = crate::disk::now();
    react(&engine, SESSION, QueueEvent::Reopen("msg_new".into()), at + 5).await.unwrap();
    *agents.rows.lock().unwrap() = ran.as_array().unwrap().clone();
    let stop = super::limit::classify(&limit(at), at).unwrap();
    react(&engine, SESSION, QueueEvent::Failed(Some(stop)), at).await.unwrap();
    let queue = engine.queues.get(SESSION).await.unwrap();
    assert!(!queue.is_paused() && !queue.has_limit_stop(), "held by a stop older than its run");

    // The stop is kept first, then a turn goes through: it's let go of, and what waited goes.
    let home = tempfile::tempdir().unwrap();
    let agents = Arc::new(Ran::default());
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(agents.clone());
    *agents.rows.lock().unwrap() = vec![failed.clone()];
    let at = crate::disk::now();
    let stop = super::limit::classify(&limit(at), at).unwrap();
    react(&engine, SESSION, QueueEvent::Failed(Some(stop)), at).await.unwrap();
    let prompt = super::Prompt { id: "msg_waitsForIt".into(), text: "Next".into(), delivery: super::Delivery::Queue, send_now: false, files: Vec::new(), metadata: None };
    assert!(engine.queues.keep(SESSION, &prompt, None, None, None, false).await.unwrap());
    assert!(engine.queues.get(SESSION).await.unwrap().has_limit_stop());
    went_through(&engine, SESSION, at + 5).await.unwrap();
    let queue = engine.queues.get(SESSION).await.unwrap();
    assert!(!queue.is_paused() && !queue.has_limit_stop(), "still held after a turn went through");
    assert_eq!(*agents.sent.lock().unwrap(), ["msg_waitsForIt"]);

    // One you paused stays paused.
    let home = tempfile::tempdir().unwrap();
    let agents = Arc::new(Ran::default());
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(agents.clone());
    *agents.rows.lock().unwrap() = vec![failed];
    let at = crate::disk::now();
    let stop = super::limit::classify(&limit(at), at).unwrap();
    react(&engine, SESSION, QueueEvent::Failed(Some(stop)), at).await.unwrap();
    assert!(engine.pause_for_user(SESSION, true).await.is_ok());
    went_through(&engine, SESSION, at + 5).await.unwrap();
    assert!(engine.queues.get(SESSION).await.unwrap().is_paused());
}

// Your message starts a turn that ends at once, at its limit or because you stopped it. On a busy
// computer the queue can hear of that end before it's done with the message: what came after the
// message still holds, and a message after it lets it go.
#[tokio::test]
async fn a_message_never_lets_go_what_stopped_the_turn_it_started() {
    use super::{QueueEvent, react};
    for way in ["limit", "stop"] {
        let home = tempfile::tempdir().unwrap();
        let agents = Arc::new(Ran::default());
        *agents.rows.lock().unwrap() = vec![json!({ "type": "idle", "outcome": "failed" })];
        let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(agents.clone());
        let sent = crate::disk::now() - 5;
        if way == "limit" {
            let stop = super::limit::classify(&json!({ "type": "limit", "message": "Usage limit reached.", "limit": { "scope": "provider" } }), sent + 4).unwrap();
            react(&engine, SESSION, QueueEvent::Failed(Some(stop)), sent + 4).await.unwrap();
        } else {
            assert!(engine.stop_work(SESSION, crate::StoppedBy::User, Vec::new(), None).await.is_ok());
        }
        react(&engine, SESSION, QueueEvent::Reopen("msg_new".into()), sent).await.unwrap();
        let queue = engine.queues.get(SESSION).await.unwrap();
        assert!(queue.is_paused() && queue.has_limit_stop() == (way == "limit"), "{way}: let go by the message it stopped");
        react(&engine, SESSION, QueueEvent::Reopen("msg_new".into()), crate::disk::now() + 1).await.unwrap();
        let queue = engine.queues.get(SESSION).await.unwrap();
        assert!(!queue.is_paused() && !queue.has_limit_stop(), "{way}: a message after it lets it go");
    }
}

// A session stopped (by its lead or by you) while it waits at a usage limit, with a message waiting
// and with none: the limit's reset sends nothing, nor does a limit its last turn hit just before
// the stop and that is heard of only after it. A message, or Resume where one waits, starts it
// again.
#[tokio::test]
async fn a_session_stopped_at_a_usage_limit_stays_stopped_past_its_reset() {
    use super::{QueueEvent, react};
    use crate::{LetterDelivery, LetterPrompt, LetterText, LetterTiming};
    const HOUR: u64 = 3_600_000;
    let mut went_on = Vec::new();
    for (by_user, waits, late) in [(false, false, false), (false, true, false), (false, false, true), (false, true, true), (true, false, false), (true, true, false), (true, true, true)] {
        let case = format!("by the user: {by_user}, a message waits: {waits}, heard late: {late}");
        let home = tempfile::tempdir().unwrap();
        let agents = Arc::new(Ran::default());
        *agents.rows.lock().unwrap() = vec![json!({ "type": "idle", "outcome": "failed" })];
        let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(agents.clone());
        // (Its reset has come by the time anything looks: only the stop keeps it from going on.)
        let at = crate::disk::now() - HOUR;
        let limit = || super::limit::classify(&json!({
            "type": "limit", "message": "Usage limit reached.", "limit": { "scope": "provider", "resetsAt": at + HOUR / 2 }
        }), at);
        if waits {
            let prompt = super::Prompt { id: "msg_waits".into(), text: "Next".into(), delivery: super::Delivery::Queue, send_now: false, files: Vec::new(), metadata: None };
            assert!(engine.queues.keep(SESSION, &prompt, None, None, None, true).await.unwrap());
        }
        if !late {
            react(&engine, SESSION, QueueEvent::Failed(limit()), at).await.unwrap();
            assert!(engine.queues.get(SESSION).await.unwrap().has_limit_stop(), "{case}");
        }
        let by = if by_user { crate::StoppedBy::User } else { crate::StoppedBy::Lead };
        assert!(engine.stop_work(SESSION, by, Vec::new(), None).await.is_ok(), "{case}");
        if late {
            react(&engine, SESSION, QueueEvent::Failed(limit()), at).await.unwrap();
        }

        super::limit::release(&engine, SESSION).await.unwrap();
        react(&engine, SESSION, QueueEvent::Drain, crate::disk::now()).await.unwrap();
        if !agents.sent.lock().unwrap().is_empty() {
            went_on.push(case);
            continue;
        }
        let queue = engine.queues.get(SESSION).await.unwrap();
        assert!(!queue.has_limit_stop() && queue.limit_line(home.path()).is_none(), "still said to wait at its limit ({case})");
        assert_eq!(queue.is_paused(), by_user || waits, "{case}");

        if waits || by_user {
            let (status, answer) = call(&routes(&engine), Method::POST, &format!("kuvo/sessions/{SESSION}/queue/resume"), json!({})).await;
            assert_eq!(status, StatusCode::OK, "{answer} ({case})");
        }
        if !waits {
            let sent = engine.deliver_letter(SESSION, LetterPrompt {
                id: "msg_letter".into(), immediate: LetterText { text: "Go on".into(), metadata: None },
                when_queued: None, from: "Lead".into(), words: "Go on".into(), timing: LetterTiming::Now,
            }).await;
            assert!(!matches!(sent, Err(_) | Ok(LetterDelivery::Queued(_))), "{case}");
        }
        assert_eq!(*agents.sent.lock().unwrap(), [if waits { "msg_waits" } else { "msg_letter" }], "{case}");
    }
    assert!(went_on.is_empty(), "went on by itself:\n{}", went_on.join("\n"));
}

// Stop while the reset is checking whether Next already arrived, or with its send already
// in progress. Stop All first holds the bot's own limited queue before looking for its turn.
#[tokio::test]
async fn a_stop_cannot_overtake_a_usage_reset_handing_on_a_message() {
    use super::{QueueEvent, react};

    for stop_all in [false, true] {
        for step in ["confirm", "prepare", "send"] {
            let sending = step == "send";
            let home = tempfile::tempdir().unwrap();
            let agents = Arc::new(Ran::default());
            *agents.rows.lock().unwrap() = vec![json!({ "type": "idle", "outcome": "failed" })];
            let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(agents.clone());
            let at = crate::disk::now() - 3_600_000;
            let limit = super::limit::classify(&json!({
                "type": "limit", "message": "Usage limit reached.", "limit": { "scope": "provider", "resetsAt": at + 1_800_000 }
            }), at);
            let prompt = super::Prompt { id: "msg_waits".into(), text: "Next".into(), delivery: super::Delivery::Queue, send_now: false, files: Vec::new(), metadata: None };
            assert!(engine.queues.keep(SESSION, &prompt, None, None, None, true).await.unwrap());
            react(&engine, SESSION, QueueEvent::Failed(limit), at).await.unwrap();

            let gate = if sending { &agents.sending } else { &agents.confirming };
            let (arrived, go) = gate.block();
            let releasing = engine.clone();
            let reset = tokio::spawn(async move { super::limit::release(&releasing, SESSION).await.unwrap() });
            arrived.await.unwrap();
            let go = if step == "prepare" {
                // The next session read chooses a model, after the confirmation.
                let (preparing, ready) = agents.preparing.block();
                go.send(()).unwrap();
                preparing.await.unwrap();
                ready
            } else { go };
            let mut stop = std::pin::pin!(async {
                if stop_all {
                    assert!(engine.pause_for_user(SESSION, true).await.is_ok());
                } else {
                    assert!(engine.stop_work(SESSION, crate::StoppedBy::User, vec![], None).await.is_ok());
                }
            });
            // Keep disk I/O on real time. After finding the session Stop waits for the handoff,
            // then reads the turn to interrupt. Cross the old deadline between those two reads.
            let mut changed = engine.queues.limit_changes();
            let found = agents.found.notified();
            let reading_turn = agents.reading_turn.notified();
            let stopped = tokio::select! {
                biased;
                () = &mut stop => true,
                _ = changed.changed(), if stop_all => futures_util::poll!(&mut stop).is_ready(),
                () = found, if !stop_all => {
                    tokio::time::pause();
                    tokio::time::advance(Duration::from_secs(11)).await;
                    tokio::time::resume();
                    if futures_util::poll!(&mut stop).is_ready() {
                        true
                    } else if futures_util::poll!(std::pin::pin!(reading_turn)).is_ready() {
                        (&mut stop).await;
                        true
                    } else {
                        false
                    }
                }
            };
            go.send(()).unwrap();
            reset.await.unwrap();
            if !stopped {
                stop.await;
            }
            let sent = agents.sent.lock().unwrap().clone();
            // The send already received by the agent can still be acknowledged late.
            // The blocked confirmation, in contrast, mustn't become a send.
            if sending && stopped {
                assert!(engine.queues.get(SESSION).await.unwrap().stopped_send("msg_waits"));
            }
            if !sending {
                assert!(sent.is_empty(), "the reset had yet to hand Next over ({step})");
                let (status, answer) = call(&routes(&engine), Method::POST, &format!("kuvo/sessions/{SESSION}/queue/resume"), json!({})).await;
                assert_eq!(status, StatusCode::OK, "{answer}");
            }
            assert_eq!(*agents.sent.lock().unwrap(), ["msg_waits"]);
        }
    }
}

async fn person_sends(engine: &Engine, id: &str, delivery: &str) {
    let list = crate::LocalSessions::start(engine.clone());
    let draft = json!({"id":id,"words":"Keep going","delivery":delivery});
    let app = Caller::Local(Transport::Http { origin: LocalOrigin::App, internal: false });
    assert!(crate::send::send_draft(engine, &list, SESSION, draft.as_object().unwrap().clone(), &app).await.is_ok());
}

// A send that has reached the agent can still take arbitrarily long to answer. Stop must reach
// the running turn meanwhile, and only the turn begun by that send is still subject to it.
#[tokio::test]
async fn stop_reaches_a_running_turn_even_when_its_agent_has_not_answered_a_send() {
    for by in [crate::StoppedBy::User, crate::StoppedBy::Lead] {
        for after in ["preparing", "new draft", "held", "resume", "message", "steer", "different turn"] {
            let home = tempfile::tempdir().unwrap();
            let agents = Arc::new(Ran { busy: true, ..Default::default() });
            let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(agents.clone());
            let prompt = super::Prompt { id: "msg_late".into(), text: "Next".into(), delivery: super::Delivery::Queue, send_now: false, files: Vec::new(), metadata: None };
            // Exercise both an already waiting row and a direct send with
            // nothing else queued (the lead leaves that queue open).
            let direct = matches!(after, "steer" | "new draft");
            if !direct {
                assert!(engine.queues.keep(SESSION, &prompt, None, None, None, true).await.unwrap());
            }
            let preparing = matches!(after, "preparing" | "new draft");
            let (arrived, go) = if preparing { agents.preparing.block() } else { agents.sending.block() };
            let (sender, target) = (engine.clone(), agents.clone());
            let sending = tokio::spawn(async move {
                if after == "steer" {
                    return person_sends(&sender, "msg_late", "now").await;
                }
                let _turn = sender.turn(SESSION).await;
                if after == "new draft" {
                    let mut draft = super::Prompt { delivery: super::Delivery::Steer, ..prompt };
                    draft.mark_person(true);
                    let posted = crate::send::post(&sender, super::Target(target.as_ref()), SESSION, &draft, Default::default()).await;
                    assert!(matches!(posted, Ok(crate::WakeDelivered::Held)));
                    return;
                }
                let answer = super::advance(&sender, super::Target(target.as_ref()), SESSION, "msg_late", super::Advance::Now).await;
                assert!(answer.is_ok());
            });
            arrived.await.unwrap();
            tokio::time::pause();
            assert!(tokio::time::timeout(Duration::from_secs(180), engine.turn(SESSION)).await.is_err());
            tokio::time::resume();
            let (checking, answer) = agents.checking_turn.block();
            let mut stop = std::pin::pin!(engine.stop_work(SESSION, by, vec![], None));
            let found = agents.found.notified();
            tokio::select! {
                biased;
                _ = &mut stop => panic!("Stop answered before finding its session"),
                () = found => {}
            }
            tokio::time::pause();
            tokio::time::advance(Duration::from_secs(10)).await;
            tokio::time::resume();
            tokio::select! {
                biased;
                _ = &mut stop => panic!("Stop finished before learning the turn"),
                _ = checking => {},
                // Fail fast if the ten seconds we advanced left Stop waiting for the blocked send.
                _ = tokio::time::sleep(Duration::from_secs(2)) => panic!("{by:?} still waiting for the send after ten seconds"),
            }
            assert_eq!(*agents.interrupted.lock().unwrap(), ["msg_work"], "{by:?} waited for another reply before interrupting");
            answer.send(()).unwrap();
            assert!(stop.await.is_ok());
            if preparing {
                go.send(()).unwrap();
                sending.await.unwrap();
                assert!(agents.sent.lock().unwrap().is_empty(), "the model lookup was still pending at Stop");
                let queue = engine.queues.get(SESSION).await.unwrap();
                assert!(queue.contains("msg_late") && queue.is_paused());
                continue;
            }
            let mut resumed = std::pin::pin!(async {
                if after == "steer" {
                    // Its agent takes this one into the same turn, and its inbox
                    // notification hasn't reached the queue yet.
                    person_sends(&engine, "msg_new", "steer").await;
                } else if after == "message" {
                    super::react(&engine, SESSION, super::QueueEvent::Reopen("msg_new".into()), crate::disk::now() + 1).await.unwrap();
                } else {
                    let _turn = engine.turn(SESSION).await;
                    assert!(super::resume_on(&engine, super::Target(agents.as_ref()), SESSION, true).await.is_ok());
                }
            });
            let released = matches!(after, "resume" | "message" | "steer");
            if released {
                assert!(futures_util::poll!(&mut resumed).is_pending());
            }
            *agents.turns.lock().unwrap() = vec![if after == "different turn" { "msg_other" } else { "msg_late" }];
            go.send(()).unwrap();
            sending.await.unwrap();
            if released {
                resumed.await;
            }
            // An inbox event from the old send isn't a new instruction to go on.
            super::react(&engine, SESSION, super::QueueEvent::Reopen("msg_late".into()), crate::disk::now() + 2).await.unwrap();
            assert_eq!(engine.queues.get(SESSION).await.unwrap().is_paused(), !released, "{by:?} {after}");
            let interrupted = agents.interrupted.lock().unwrap().clone();
            if after == "held" {
                assert_eq!(interrupted, ["msg_work", "msg_late"], "{by:?} after late acceptance");
            } else {
                assert_eq!(interrupted, ["msg_work"], "{by:?} {after}");
            }
            let expected = if after == "steer" { vec!["msg_late", "msg_new"] } else { vec!["msg_late"] };
            assert_eq!(*agents.sent.lock().unwrap(), expected);
        }
    }
}

// A turn ends at its limit before a stop reaches it, and the queue hears of that only after the
// stop, however late: the stop holds, and the reset sends nothing. A turn begun since the stop that
// ends at a limit waits there as ever.
#[tokio::test]
async fn a_limit_a_turn_ended_at_before_the_stop_never_brings_its_restart_back() {
    use super::{QueueEvent, react};
    let error = |at: u64| json!({ "type": "limit", "message": "Usage limit reached.", "limit": { "scope": "provider", "resetsAt": at + 3_600_000 } });
    for ends_first in [false, true] {
        let home = tempfile::tempdir().unwrap();
        let agents = Arc::new(Ran { ends_first, ..Default::default() });
        *agents.rows.lock().unwrap() = vec![json!({ "type": "idle", "outcome": "failed", "time": { "created": crate::disk::now() - 5 } })];
        let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(agents.clone());
        assert!(engine.stop_work(SESSION, crate::StoppedBy::Lead, Vec::new(), None).await.is_ok());
        let heard = crate::disk::now() + 50;
        react(&engine, SESSION, QueueEvent::Failed(super::limit::classify(&error(heard), heard)), heard).await.unwrap();
        let queue = engine.queues.get(SESSION).await.unwrap();
        assert!(!queue.has_limit_stop() && !queue.is_paused(), "waits at a limit from before its stop (ended as it was stopped: {ends_first})");

        let next = crate::disk::now() + 100;
        *agents.rows.lock().unwrap() = vec![json!({ "type": "idle", "outcome": "failed", "time": { "created": next } })];
        react(&engine, SESSION, QueueEvent::Failed(super::limit::classify(&error(next), next)), next + 50).await.unwrap();
        assert!(engine.queues.get(SESSION).await.unwrap().has_limit_stop(), "a later turn's limit wasn't kept");
    }
}

// A limit that says only how long it lasts counts from when its turn ended, however late it's heard of.
#[tokio::test]
async fn a_limit_that_resets_in_a_while_counts_from_its_turns_end() {
    use super::{QueueEvent, react};
    const MINUTE: u64 = 60_000;
    let home = tempfile::tempdir().unwrap();
    let agents = Arc::new(Ran::default());
    let error = json!({ "type": "limit", "message": "Usage limit reached, resets in 10 minutes." });
    let heard = crate::disk::now();
    *agents.rows.lock().unwrap() = vec![json!({ "type": "idle", "outcome": "failed", "time": { "created": heard - 4 * MINUTE }, "error": error })];
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(agents);
    react(&engine, SESSION, QueueEvent::Failed(super::limit::classify(&error, heard)), heard).await.unwrap();
    let stop = engine.queues.get(SESSION).await.unwrap().hold.limit().cloned().unwrap();
    assert_eq!(stop.resets_at, Some(heard + 6 * MINUTE));
}

// A conversation put on another model while its turn ran, which then ends at the old model's limit:
// it isn't held at that limit under the new model's name, and goes on at once on the new one. One
// still on the model that hit it waits there, under that model.
#[tokio::test]
async fn a_limit_is_the_models_its_turn_ran_on_not_the_one_picked_since() {
    use super::{QueueEvent, react};
    for (provider, model, stays) in [("stand-in", "one", true), ("stand-in", "before", false), ("other-account", "one", false)] {
        for waits in [false, true] {
            let case = format!("ran on {provider}/{model}, a message waits: {waits}");
            let home = tempfile::tempdir().unwrap();
            let agents = Arc::new(Ran::default());
            let at = crate::disk::now();
            let error = json!({ "type": "limit", "message": "Usage limit reached.", "limit": { "scope": "provider", "resetsAt": at + 3_600_000 } });
            let mut ended = error.clone();
            ended["model"] = json!({ "providerID": provider, "id": model });
            *agents.rows.lock().unwrap() = vec![json!({ "type": "idle", "outcome": "failed", "time": { "created": at }, "error": ended })];
            let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(agents.clone());
            if waits {
                let prompt = super::Prompt { id: "msg_waits".into(), text: "Next".into(), delivery: super::Delivery::Queue, send_now: false, files: Vec::new(), metadata: None };
                assert!(engine.queues.keep(SESSION, &prompt, None, None, None, true).await.unwrap());
            }
            react(&engine, SESSION, QueueEvent::Failed(super::limit::classify(&error, at)), at).await.unwrap();

            let queue = engine.queues.get(SESSION).await.unwrap();
            let sent = agents.sent.lock().unwrap().clone();
            let resume = super::limit::automatic_resume(&engine, SESSION, &error).await;
            if stays {
                assert_eq!(queue.hold.limit().and_then(|stop| stop.model.as_deref()), Some("one"), "{case}");
                assert!(sent.is_empty() && matches!(resume, Some(crate::LimitResume::Reset(_))), "{case}");
            } else {
                assert!(!queue.has_limit_stop() && !queue.is_paused(), "held at a limit it had left ({case})");
                assert_eq!(sent.len(), 1, "{case}");
                assert!(!waits || sent == ["msg_waits"], "{case}");
                assert!(matches!(resume, Some(crate::LimitResume::WentOn)), "{case}");
            }
        }
    }
}

// Who holds a queue decides whether the agent that started the conversation may let it go: its own
// stop and a failed turn, yes; what the person stopped or held in any way, or nothing says who did,
// no, also once its agent stopped it on top.
#[tokio::test]
async fn an_agent_resumes_only_what_its_stop_or_a_failure_holds() {
    use super::{QueueEvent, react};
    use crate::{FirstWaiting, LedQueue, Resumed, StoppedBy};
    for (by, theirs) in [("lead", true), ("failure", true), ("hold", false), ("hold, then lead", false), ("stop", false), ("stop at rest", false), ("older version", false)] {
        let home = tempfile::tempdir().unwrap();
        let agents = Arc::new(Ran::default());
        *agents.rows.lock().unwrap() = vec![json!({ "type": "idle", "outcome": "failed" })];
        let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(agents.clone());
        let prompt = super::Prompt { id: "msg_waits".into(), text: "Next".into(), delivery: super::Delivery::Queue, send_now: false, files: Vec::new(), metadata: None };
        assert!(engine.queues.keep(SESSION, &prompt, None, None, None, true).await.unwrap());
        if by.starts_with("hold") {
            let (status, answer) = call(&routes(&engine), Method::POST, &format!("kuvo/sessions/{SESSION}/queue/hold"), json!({})).await;
            assert_eq!(status, StatusCode::OK, "{answer}");
        }
        match by {
            "failure" => react(&engine, SESSION, QueueEvent::Failed(None), crate::disk::now()).await.unwrap(),
            "older version" => drop(engine.queues.put(SESSION, |queue| queue.hold.pause = Some(super::HeldBy::Unknown)).await.unwrap()),
            "hold" => {}
            by => {
                let by = match by { "stop" => StoppedBy::User, "stop at rest" => StoppedBy::UserAtRest, _ => StoppedBy::Lead };
                assert!(engine.stop_work(SESSION, by, Vec::new(), None).await.is_ok());
            }
        }
        assert!(engine.queues.get(SESSION).await.unwrap().is_paused(), "{by}");
        let was = super::led_queue(&engine, SESSION, true).await.unwrap_or_else(|_| panic!("{by}"));
        assert_eq!(was, if theirs { LedQueue::Resumed(Resumed { waited: 1, unconfirmed: 0, first: FirstWaiting::Went }) } else { LedQueue::UsersPause }, "{by}");
        assert_eq!(agents.sent.lock().unwrap().len(), usize::from(theirs), "{by}");
        assert_eq!(engine.queues.get(SESSION).await.unwrap().is_paused(), !theirs, "{by}");
    }
}

// Several messages wait in a session's line, the person presses Stop, and starts it again before the
// stopped turn has ended: by Resume, Steer, Send Now or a message. However it's done, nothing of the
// stop is left: all that waits goes, in order, and the next turn's usage limit is waited at.
#[tokio::test]
async fn starting_again_after_a_stop_leaves_nothing_of_it_whichever_way_its_done() {
    use super::{QueueEvent, react};
    let mut wrong = Vec::new();
    for (way, order) in [
        ("resume", ["msg_next", "msg_second", "msg_later"]), ("msg_second/steer", ["msg_second", "msg_next", "msg_later"]),
        ("msg_second/now", ["msg_second", "msg_next", "msg_later"]), ("a message", ["msg_next", "msg_second", "msg_later"]),
    ] {
        let home = tempfile::tempdir().unwrap();
        let agents = Arc::new(Ran { busy: true, ..Default::default() });
        *agents.waiting.lock().unwrap() = ["msg_next", "msg_second", "msg_later"].map(|id| json!({ "id": id, "delivery": "queue" })).into();
        let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(agents.clone());
        assert!(engine.stop_work(SESSION, crate::StoppedBy::User, Vec::new(), None).await.is_ok());
        assert!(engine.queues.get(SESSION).await.unwrap().is_paused(), "{way}");

        if way == "a message" {
            react(&engine, SESSION, QueueEvent::Reopen("msg_new".into()), crate::disk::now()).await.unwrap();
        } else {
            let (status, answer) = call(&routes(&engine), Method::POST, &format!("kuvo/sessions/{SESSION}/queue/{way}"), json!({})).await;
            assert_eq!(status, StatusCode::OK, "{answer} ({way})");
        }
        agents.ended.store(true, std::sync::atomic::Ordering::SeqCst);
        react(&engine, SESSION, QueueEvent::Interrupted { turn: Some("msg_work".into()), stopped: true }, crate::disk::now()).await.unwrap();
        // Each that's let go is taken in and its turn goes through, until none is.
        let mut went = Vec::new();
        loop {
            let taken = {
                let mut line = agents.waiting.lock().unwrap();
                line.iter().position(|row| row["delivery"] == "steer").map(|at| line.remove(at))
            };
            let Some(taken) = taken else { break };
            went.push(taken["id"].as_str().unwrap().to_owned());
            react(&engine, SESSION, QueueEvent::Drain, crate::disk::now()).await.unwrap();
        }
        if went != order {
            wrong.push(format!("{way}: only {went:?} went"));
        }

        if !waits_at_next_limit(&engine, &agents).await {
            wrong.push(format!("{way}: its next limit isn't waited at"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

async fn waits_at_next_limit(engine: &Engine, agents: &Ran) -> bool {
    let at = crate::disk::now() + 5;
    *agents.rows.lock().unwrap() = vec![json!({ "type": "idle", "outcome": "failed", "time": { "created": at } })];
    let error = json!({ "type": "limit", "message": "Usage limit reached.", "limit": { "scope": "provider", "resetsAt": at + 3_600_000 } });
    super::react(engine, SESSION, super::QueueEvent::Failed(super::limit::classify(&error, at)), at).await.unwrap();
    engine.queues.get(SESSION).await.unwrap().has_limit_stop()
}

#[tokio::test]
async fn send_now_on_the_very_message_the_stop_named() {
    use super::{QueueEvent, react};
    let mut wrong = Vec::new();
    // The client names a message still arriving during another turn, or
    // the agent names it as the turn it was just starting.
    for (turn, stop) in [("msg_work", json!({"items":["msg_first"]})), ("msg_first", json!({}))] {
        for way in ["now", "steer", "now?stop=accepted"] {
            let home = tempfile::tempdir().unwrap();
            let agents = Arc::new(Ran { busy: true, ..Default::default() });
            *agents.turns.lock().unwrap() = vec![turn];
            *agents.waiting.lock().unwrap() = vec![
                json!({"id":"msg_first","delivery":"steer"}),
                json!({"id":"msg_next","delivery":"queue"}),
            ];
            let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(agents.clone());
            let dispatcher = routes(&engine);
            let session = format!("kuvo/sessions/{SESSION}");
            let (status, answer) = call(&dispatcher, Method::POST, &format!("{session}/stop"), stop.clone()).await;
            assert_eq!(status, StatusCode::OK, "{answer}");
            assert!(engine.queues.get(SESSION).await.unwrap().stopped_send("msg_first"));
            assert_eq!(agents.waiting.lock().unwrap()[0]["delivery"], "queue");

            let (status, answer) = call(&dispatcher, Method::POST, &format!("{session}/queue/msg_first/{way}"), json!({})).await;
            assert_eq!(status, StatusCode::OK, "{answer}");
            assert_eq!(agents.waiting.lock().unwrap().remove(0)["delivery"], "steer");
            agents.ended.store(true, std::sync::atomic::Ordering::SeqCst);
            react(&engine, SESSION, QueueEvent::Drain, crate::disk::now()).await.unwrap();
            if engine.queues.get(SESSION).await.unwrap().is_paused() || agents.waiting.lock().unwrap()[0]["delivery"] != "steer" {
                wrong.push(format!("{turn} {way}: the next message stayed paused"));
            }
            agents.waiting.lock().unwrap().clear();
            if !waits_at_next_limit(&engine, &agents).await {
                wrong.push(format!("{turn} {way}: the next usage limit was ignored"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

// Steer in a queue the person held without stopping its turn: that message goes into the turn, which
// goes on, and the rest stays held.
#[tokio::test]
async fn steer_into_a_turn_that_goes_on_leaves_the_rest_of_a_held_queue_held() {
    let home = tempfile::tempdir().unwrap();
    let agents = Arc::new(Ran { busy: true, ..Default::default() });
    *agents.waiting.lock().unwrap() = ["msg_one", "msg_two"].map(|id| json!({ "id": id, "delivery": "queue" })).into();
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(agents.clone());
    for path in ["hold", "msg_two/steer"] {
        let (status, answer) = call(&routes(&engine), Method::POST, &format!("kuvo/sessions/{SESSION}/queue/{path}"), json!({})).await;
        assert_eq!((status, &answer["paused"]), (StatusCode::OK, &json!(true)), "{path}: {answer}");
    }
    assert_eq!(agents.waiting.lock().unwrap()[1]["delivery"], "steer");
}

// A queue that waits at a usage limit and that the person then holds (or stopped, as an older version
// saved it) is theirs: neither the limit's reset nor another model lets it go, only they do.
#[tokio::test]
async fn what_the_person_holds_at_a_limit_stays_held_past_its_reset_and_on_another_model() {
    use super::{QueueEvent, react};
    const HOUR: u64 = 3_600_000;
    for (older, model) in [(false, false), (false, true), (true, false), (true, true)] {
        let case = format!("saved by an older version: {older}, on another model: {model}");
        let home = tempfile::tempdir().unwrap();
        let agents = Arc::new(Ran::default());
        *agents.rows.lock().unwrap() = vec![json!({ "type": "idle", "outcome": "failed" })];
        let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(agents.clone());
        let prompt = super::Prompt { id: "msg_waits".into(), text: "Next".into(), delivery: super::Delivery::Queue, send_now: false, files: Vec::new(), metadata: None };
        assert!(engine.queues.keep(SESSION, &prompt, None, None, None, true).await.unwrap());
        let at = crate::disk::now();
        let resets = if model { at + HOUR } else { at + 1000 };
        let error = json!({ "type": "limit", "message": "Usage limit reached.", "limit": { "scope": "provider", "resetsAt": resets } });
        react(&engine, SESSION, QueueEvent::Failed(super::limit::classify(&error, at)), at).await.unwrap();
        assert!(engine.queues.get(SESSION).await.unwrap().has_limit_stop(), "{case}");
        if older {
            engine.queues.change(SESSION, false, |queue, db| {
                let mut saved = serde_json::to_value(&*queue).unwrap();
                saved.as_object_mut().unwrap().remove("heldBy");
                saved["userPaused"] = true.into();
                kuvo_store::messages::line::set_whole(db, kuvo_store::messages::line::Of::Queue, SESSION, Some(&saved.to_string()))
            }).await.unwrap();
        } else {
            let (status, answer) = call(&routes(&engine), Method::POST, &format!("kuvo/sessions/{SESSION}/queue/hold"), json!({})).await;
            assert_eq!(status, StatusCode::OK, "{answer}");
        }

        if model {
            react(&engine, SESSION, QueueEvent::Model { provider: "other-account".into(), model: "one".into() }, crate::disk::now()).await.unwrap();
        } else {
            tokio::time::sleep(Duration::from_millis((resets + 10).saturating_sub(crate::disk::now()))).await;
            super::limit::release(&engine, SESSION).await.unwrap();
        }
        react(&engine, SESSION, QueueEvent::Drain, crate::disk::now()).await.unwrap();
        assert!(agents.sent.lock().unwrap().is_empty(), "went on by itself ({case})");
        assert!(engine.queues.get(SESSION).await.unwrap().stopped_by_you(), "{case}");
        let (status, answer) = call(&routes(&engine), Method::POST, &format!("kuvo/sessions/{SESSION}/queue/resume"), json!({})).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(*agents.sent.lock().unwrap(), ["msg_waits"], "{case}");
    }
}

// Two messages over a week old wait in a queue that isn't paused: they wait for the person, none
// sent by itself. Only where they waited at a usage limit does it say that limit reset, and still
// for the second once the person let the first go.
#[tokio::test]
async fn only_what_waited_at_a_limit_says_the_limit_reset_once_it_is_over_a_week_old() {
    use super::{QueueEvent, react};
    const DAY: u64 = 24 * 3_600_000;
    for at_limit in [false, true] {
        let home = tempfile::tempdir().unwrap();
        let agents = Arc::new(Ran::default());
        let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(agents.clone());
        let now = crate::disk::now();
        engine.queues.put(SESSION, |queue| queue.hold.pause = Some(super::HeldBy::Unknown)).await.unwrap();
        for id in ["msg_oldFirst", "msg_oldSecond"] {
            let prompt = super::Prompt { id: id.into(), text: id.into(), delivery: super::Delivery::Queue, send_now: false, files: Vec::new(), metadata: None };
            assert!(engine.queues.keep(SESSION, &prompt, None, None, None, false).await.unwrap());
        }
        engine.queues.put(SESSION, move |queue| {
            queue.hold.pause = None;
            queue.waiting.iter_mut().for_each(|row| row.at = now - 18 * DAY);
            queue.resumed_limit_at = at_limit.then_some(now - 5 * DAY);
        }).await.unwrap();
        let reason = if at_limit { json!("old") } else { Value::Null };

        react(&engine, SESSION, QueueEvent::Drain, now).await.unwrap();
        let shown = engine.queues.get(SESSION).await.unwrap().shown(home.path());
        assert_eq!((&shown["paused"], &shown["waitsForYou"]["reason"]), (&json!(true), &reason), "{shown}");
        assert_eq!(shown["line"].as_str().is_some_and(|line| line.contains("The limit reset")), at_limit, "{shown}");
        assert!(agents.sent.lock().unwrap().is_empty());

        // The person resumes it: the first goes, its turn runs and ends, and the second waits.
        let (status, answer) = call(&routes(&engine), Method::POST, &format!("kuvo/sessions/{SESSION}/queue/resume"), json!({})).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        react(&engine, SESSION, QueueEvent::Started, crate::disk::now()).await.unwrap();
        react(&engine, SESSION, QueueEvent::Drain, crate::disk::now()).await.unwrap();
        let shown = engine.queues.get(SESSION).await.unwrap().shown(home.path());
        assert_eq!((&shown["paused"], &shown["waitsForYou"]["reason"]), (&json!(true), &reason), "{shown}");
        assert_eq!(*agents.sent.lock().unwrap(), ["msg_oldFirst"]);
    }
}

// Two turns fail at a usage limit. One's queue keeps the stop, and its row says the limit; the
// other's you had paused, so it keeps none: its row says it stopped on an error, not a limit that
// nothing waits at.
#[tokio::test]
async fn a_limit_is_marked_only_while_the_queue_keeps_its_stop() {
    use super::{QueueEvent, react};
    use crate::conversation::{Blocked, Moments};
    let (paused, held) = ("ses_youPaused", "ses_limitHeld");
    let home = tempfile::tempdir().unwrap();
    let agents = Arc::new(Ran::default());
    *agents.rows.lock().unwrap() = vec![json!({ "type": "idle", "outcome": "failed" })];
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(agents);
    assert!(engine.pause_for_user(paused, false).await.is_ok());
    let hub = crate::AgentEventHub::new();
    let (moments, mut seen) = tokio::sync::watch::channel(Arc::new(Moments::default()));
    let stop = CancellationToken::new();
    crate::conversation::moments(Some(hub.subscribe()), engine.queues.clone(), Vec::new(), moments, stop.clone());
    let mut until = async |what: &str, wanted: [Blocked; 2]| {
        let holds = |now: &Arc<Moments>| [paused, held].map(|id| now.stopped.get(id).copied()) == wanted.map(Some);
        tokio::time::timeout(Duration::from_secs(10), seen.wait_for(holds)).await.unwrap_or_else(|_| panic!("{what}")).unwrap();
    };

    let at = crate::disk::now();
    let error = json!({ "type": "limit", "message": "Usage limit reached.", "limit": { "scope": "provider", "resetsAt": at + 3_600_000 } });
    for session in [paused, held] {
        hub.send(crate::AgentEvent { session: session.into(), kind: "session.execution.failed", data: json!({ "sessionID": session, "error": error }), sequence: None });
    }
    until("the limits were never marked", [Blocked::Limit, Blocked::Limit]).await;
    for session in [held, paused] {
        let limit = super::limit::classify(&error, at);
        react(&engine, session, QueueEvent::Failed(limit), at).await.unwrap();
    }
    until("the limit mark outlived a stop that wasn't kept", [Blocked::Error, Blocked::Limit]).await;
    assert!(!engine.queues.get(paused).await.unwrap().has_limit_stop());
    assert!(engine.queues.get(held).await.unwrap().has_limit_stop());
    stop.cancel();
}

/// The external account reading changes while messages wait; the real queue keeps the
/// letter, states why, and sends it once the account has room.
#[tokio::test]
async fn configured_plan_cap_holds_a_letter_and_releases_it_after_reset() {
    use crate::{LetterDelivery, LetterPrompt, LetterText, LetterTiming};
    let home = tempfile::tempdir().unwrap();
    let agents = Arc::new(Accepts::default());
    let plans = Arc::new(CapReading(std::sync::atomic::AtomicBool::new(true), crate::disk::now() + 3_600_000));
    // (The bot whose cap it is, as its folder names it.)
    std::fs::create_dir_all(home.path().join("bots/bot_mira")).unwrap();
    std::fs::write(home.path().join("bots/bot_mira/bot.json"), r#"{"kuvo":1,"id":"bot_mira","name":"Mira"}"#).unwrap();
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap()
        .with_agent_sessions(agents.clone()).with_agent_model_source(plans.clone());
    let letter = |id: &str| LetterPrompt {
        id: id.into(), immediate: LetterText { text: id.into(), metadata: None },
        when_queued: None, from: "Lead".into(), words: id.into(), timing: LetterTiming::Now,
    };
    let held = engine.deliver_letter(SESSION, letter("msg_cap")).await.ok().unwrap();
    assert!(matches!(held, LetterDelivery::Queued(ref words) if words.contains("80%")));
    assert!(agents.0.lock().unwrap().is_empty());
    let shown = engine.queues.get(SESSION).await.unwrap().shown(home.path());
    assert_eq!(shown["limit"]["cap"]["percent"], 80);
    assert_eq!(shown["limit"]["goesOn"], "reset");
    let dispatcher = routes(&engine);
    let (status, queue) = call(&dispatcher, Method::GET, &format!("kuvo/sessions/{SESSION}/queue"), Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{queue}");
    assert_eq!(queue["limit"]["cap"]["percent"], 80);
    assert_eq!(queue["limit"]["said"]["title"], "Paused at your cap");
    assert_eq!(queue["limit"]["cap"]["from"], "bot");
    // (Named as its bot's folder names it, in the words approved for it.)
    assert_eq!(queue["limit"]["said"]["note"], "80% of the weekly limit is used: Mira’s own cap. Send Now sends a message past it.");
    let (status, answer) = call(&dispatcher, Method::POST, &format!("kuvo/sessions/{SESSION}/send"),
        json!({"id":"msg_usercap","words":"Hello","delivery":"queue"})).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["waits"], true);
    assert!(answer["line"].as_str().is_some_and(|line| line.contains("80%")), "{answer}");
    // Send Now is the person's explicit override, not the agent's "now" letter.
    let (status, answer) = call(&dispatcher, Method::POST, &format!("kuvo/sessions/{SESSION}/send"),
        json!({"id":"msg_override","words":"Send now","delivery":"now"})).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(*agents.0.lock().unwrap(), ["msg_override"]);
    let held = engine.deliver_letter(SESSION, letter("msg_anotherCap")).await.ok().unwrap();
    assert!(matches!(held, LetterDelivery::Queued(ref words) if words.contains("80%")));
    plans.0.store(false, std::sync::atomic::Ordering::SeqCst);
    let watcher = super::watch_limits(engine.clone(), CancellationToken::new());
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if !engine.queues.get(SESSION).await.unwrap().has_limit_stop() { break; }
            tokio::task::yield_now().await;
        }
    }).await.unwrap();
    watcher.abort();
    super::react(&engine, SESSION, super::QueueEvent::Drain, crate::disk::now()).await.unwrap();
    super::react(&engine, SESSION, super::QueueEvent::Drain, crate::disk::now()).await.unwrap();
    assert_eq!(*agents.0.lock().unwrap(), ["msg_override", "msg_cap", "msg_usercap", "msg_anotherCap"]);
}

struct CapReading(std::sync::atomic::AtomicBool, u64);
impl crate::AgentModelSource for CapReading {
    fn catalog(&self, _: bool) -> crate::CatalogRead<'_, crate::AgentCatalog> {
        Box::pin(async { Ok(crate::AgentCatalog { accounts: vec![], models: vec![], unavailable: vec![], generations: Default::default() }) })
    }
    fn session_folder<'a>(&'a self, _: &'a str) -> crate::CatalogRead<'a, Option<String>> {
        Box::pin(async { Ok(None) })
    }
    fn has_plan_caps(&self) -> bool { true }
    fn plan_cap_cleared(&self, _: &str, _: &str, _: &[String], _: &crate::PlanCap) -> bool {
        !self.0.load(std::sync::atomic::Ordering::SeqCst)
    }
    fn plan_cap(&self, _: &str, _: &str, _: &[String]) -> Option<crate::PlanCap> {
        self.0.load(std::sync::atomic::Ordering::SeqCst).then(|| crate::PlanCap {
            account: "Max".into(), window: "Weekly".into(), percent: 80,
            resets_at: Some(self.1), window_key: "weekly".into(), account_key: "max".into(), minutes: 10080, read_at: 1,
            from: Some("bot".into()), whose: Some("bot_mira".into()), name: None,
        })
    }
}

/// Mira's conversation and one she started, on one account.
struct MirasSessions;

impl AgentSessionSource for MirasSessions {
    fn inventory(&self) -> AgentSessionRead<'_> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn session<'a>(&'a self, id: &'a str) -> AgentCall<'a, Option<Map<String, Value>>> {
        Box::pin(async move {
            let kuvo = match id {
                "ses_mira" => json!({"bot":"bot_mira"}),
                "ses_child" => json!({"startedBy":"ses_mira"}),
                _ => return Ok(None),
            };
            Ok(json!({"id":id,"metadata":{"kuvo":kuvo},"model":{"providerID":"max","id":"opus"}}).as_object().cloned())
        })
    }
}

/// Says a week at 64% held at Mira's 65%, and keeps whose caps it was asked for.
#[derive(Default)]
struct Metered {
    asked: std::sync::Mutex<Vec<(String, String, Vec<String>)>>,
    unread: bool,
}

impl crate::AgentModelSource for Metered {
    fn catalog(&self, _: bool) -> crate::CatalogRead<'_, crate::AgentCatalog> {
        Box::pin(async { Err(std::io::ErrorKind::Unsupported.into()) })
    }
    fn session_folder<'a>(&'a self, _: &'a str) -> crate::CatalogRead<'a, Option<String>> {
        Box::pin(async { Ok(None) })
    }
    fn plan_identity(&self, _: &str) -> Option<String> {
        (!self.unread).then(|| "claude#max".into())
    }
    fn plan_meters(&self, provider: &str, model: &str, conversations: &[String]) -> Option<Vec<crate::PlanMeter>> {
        self.asked.lock().unwrap().push((provider.into(), model.into(), conversations.to_vec()));
        Some(vec![crate::PlanMeter {
            account: "Max".into(), minutes: 10080, reading: crate::PlanReading::Used(0.64),
            cap: Some(crate::CapInForce { percent: 65, from: "lead", whose: Some("bot_mira".into()), name: None }),
        }])
    }
}

/// A session's meter counts the caps its turns are held at: its lead's and the lead's bot's too,
/// the bot by its name.
#[tokio::test]
async fn a_sessions_plan_meter_counts_its_leads_caps_and_names_the_bot() {
    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(home.path().join("bots/bot_mira")).unwrap();
    std::fs::write(home.path().join("bots/bot_mira/bot.json"), r#"{"kuvo":1,"id":"bot_mira","name":"Mira"}"#).unwrap();
    let plans = Arc::new(Metered::default());
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap()
        .with_agent_sessions(Arc::new(MirasSessions)).with_agent_model_source(plans.clone());
    let meters = engine.plan_meters("ses_child").await.unwrap();
    let cap = meters[0].cap.as_ref().unwrap();
    assert_eq!((cap.percent, cap.name.as_deref()), (65, Some("Mira")));
    assert_eq!(*plans.asked.lock().unwrap(), [("max".to_owned(), "opus".to_owned(),
        vec!["ses_child".to_owned(), "ses_mira".to_owned(), "bot_mira".to_owned()])]);
    // Not here, or on an account nothing was read of: none, rather than one with nothing used.
    assert!(engine.plan_meters("ses_gone").await.is_none());
    let unread = Engine::new(home.path().to_owned(), Default::default()).unwrap()
        .with_agent_sessions(Arc::new(MirasSessions)).with_agent_model_source(Arc::new(Metered { unread: true, ..Default::default() }));
    assert!(unread.plan_meters("ses_child").await.is_none());
    // Her lead's saved state late: the cap that holds could be the lead's, so no other is named.
    let late = Engine::new(home.path().to_owned(), Default::default()).unwrap()
        .with_agent_sessions(Arc::new(LateLead(MirasSessions))).with_agent_model_source(Arc::new(Metered::default()));
    assert!(late.plan_meters("ses_child").await.is_none());
}

/// A start on another computer waits for the lead's slowly loaded record, and carries its cap
/// rather than dropping it after the ordinary cap read's deadline.
#[tokio::test(start_paused = true)]
async fn a_slow_lead_record_still_carries_its_cap_to_a_remote_start() {
    struct SlowLeadContext {
        began: std::sync::Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
        gate: Arc<tokio::sync::Semaphore>,
    }
    impl AgentSessionSource for SlowLeadContext {
        fn inventory(&self) -> AgentSessionRead<'_> {
            Box::pin(async { Ok(Vec::new()) })
        }
        fn plan_limit_context<'a>(&'a self, id: &'a str) -> AgentCall<'a, Option<crate::PlanLimitContext>> {
            let began = self.began.lock().unwrap().take();
            let gate = self.gate.clone();
            Box::pin(async move {
                if id != "ses_lead" {
                    return Ok(None);
                }
                if let Some(began) = began {
                    let _ = began.send(());
                }
                gate.acquire().await.unwrap().forget();
                Ok(Some(crate::PlanLimitContext {
                    provider: "claude-max".into(),
                    model: "opus".into(),
                    ended_at: None,
                    bot: Some("bot_mira".into()),
                    started_by: None,
                    cap_lead: None,
                }))
            })
        }
    }
    let home = tempfile::tempdir().unwrap();
    let plans = Arc::new(Metered::default());
    let (began_tx, began_rx) = tokio::sync::oneshot::channel();
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    let source = Arc::new(SlowLeadContext { began: std::sync::Mutex::new(Some(began_tx)), gate: gate.clone() });
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap()
        .with_agent_sessions(source).with_agent_model_source(plans);
    let task = tokio::spawn(async move { engine.plan_cap_lead("ses_lead").await });
    began_rx.await.unwrap();
    tokio::time::advance(Duration::from_secs(2)).await;
    tokio::task::yield_now().await;
    assert!(!task.is_finished(), "plan_cap_lead gave up while the record was still loading");
    gate.add_permits(1);
    let cap = task.await.unwrap().expect("the lead's cap");
    assert_eq!(cap, json!({"account":"claude#max","conversations":["ses_lead","bot_mira"]}));
}

/// `ses_mira`'s saved state never comes; the one she started is read as ever.
struct LateLead(MirasSessions);

impl AgentSessionSource for LateLead {
    fn inventory(&self) -> AgentSessionRead<'_> {
        self.0.inventory()
    }

    fn session<'a>(&'a self, id: &'a str) -> AgentCall<'a, Option<Map<String, Value>>> {
        self.0.session(id)
    }

    fn plan_limit_context<'a>(&'a self, id: &'a str) -> AgentCall<'a, Option<crate::PlanLimitContext>> {
        if id == "ses_mira" { Box::pin(std::future::pending()) } else { self.0.plan_limit_context(id) }
    }
}

#[tokio::test]
async fn configured_plan_cap_also_holds_a_normal_steer_while_manually_paused() {
    let home = tempfile::tempdir().unwrap();
    let agents = Arc::new(Accepts::default());
    let plans = Arc::new(CapReading(std::sync::atomic::AtomicBool::new(true), crate::disk::now() + 3_600_000));
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap()
        .with_agent_sessions(agents.clone()).with_agent_model_source(plans);
    assert!(engine.pause_for_user(SESSION, false).await.is_ok());
    let dispatcher = routes(&engine);
    let (status, answer) = call(&dispatcher, Method::POST, &format!("kuvo/sessions/{SESSION}/send"),
        json!({"id":"msg_ownsteer","words":"Hello","delivery":"steer"})).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["waits"], true);
    assert!(engine.queues.get(SESSION).await.unwrap().stopped_by_you());
    assert!(agents.0.lock().unwrap().is_empty());
}

#[tokio::test]
async fn configured_plan_cap_holds_the_automatic_continuation_after_a_provider_reset() {
    let home = tempfile::tempdir().unwrap();
    let agents = Arc::new(Accepts::default());
    let at = crate::disk::now();
    let plans = Arc::new(CapReading(std::sync::atomic::AtomicBool::new(true), at + 3_600_000));
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap()
        .with_agent_sessions(agents.clone()).with_agent_model_source(plans);
    let stop = super::limit::classify(&json!({
        "type":"limit","message":"Usage limit reached.","limit":{"scope":"provider","resetsAt":at-100}
    }), at-200).unwrap();
    super::react(&engine, SESSION, super::QueueEvent::Failed(Some(stop)), at-200).await.unwrap();
    let _turn = engine.turn(SESSION).await;
    let saved = engine.queues.get(SESSION).await.unwrap();
    assert!(super::limit::release_ready(&engine, super::Target(agents.as_ref()), SESSION, &saved).await.unwrap());
    let shown = engine.queues.get(SESSION).await.unwrap().shown(home.path());
    assert_eq!(shown["limit"]["cap"]["percent"], 80);
    assert_eq!(shown["waiting"].as_array().unwrap().len(), 1);
    assert!(agents.0.lock().unwrap().is_empty());
}

#[tokio::test]
async fn only_a_client_that_can_name_the_commands_is_offered_stop_and_send() {
    let home = tempfile::tempdir().unwrap();
    let agents = Arc::new(Ran::default());
    agents.waiting.lock().unwrap().push(json!({
        "id":"msg_person","delivery":"queue","payload":{"text":"Go"},
        "turnWait":{"line":"Waiting for Codex","turn":"turn_a","commands":["shl_job"]}
    }));
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(agents);
    engine.queues.views.refresh(&engine, SESSION).await.complete().await.unwrap();
    let dispatcher = routes(&engine);
    for capable in [false, true, false] {
        let path = format!("kuvo/sessions/{SESSION}/queue?items=1{}", if capable { "&stops=1" } else { "" });
        let (status, queue) = call(&dispatcher, Method::GET, &path, json!({})).await;
        assert_eq!(status, StatusCode::OK, "{queue}");
        for state in ["idle", "running"] {
            let offer = &queue["items"][0]["actions"][state];
            assert_eq!(offer["line"], "Waiting for Codex", "{queue}");
            assert_eq!(offer["go"].is_object(), capable, "{offer}");
            assert_eq!(offer["menu"].as_array().unwrap().iter().any(|a| a["id"] == "now"), capable);
        }
    }
}

#[tokio::test]
async fn routine_wakes_do_not_offer_queue_controls_beside_a_persons_message() {
    let home = tempfile::tempdir().unwrap();
    let agents = Arc::new(Accepts::default());
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap()
        .with_agent_sessions(agents.clone());
    let wake = engine.agents_wake_engine().unwrap();
    assert!(engine.pause_for_user(SESSION, false).await.is_ok());
    wake.deliver_routine(SESSION, "background-command:held", "held", None).await.unwrap();
    let saved = engine.queues.get(SESSION).await.unwrap();
    assert_eq!(saved.kept_ids().count(), 1);
    let inbox = serde_json::from_value::<Vec<super::Inbox>>(json!([
        {"id":"msg_busy","delivery":"steer","payload":{"text":"[Wake-up] result",
            "metadata":{"kuvo":{"routineAt":1,"wake":{"occurrence":"background-command:busy"}}}}},
        {"id":"msg_scheduled","delivery":"queue","payload":{"text":"[Wake-up] scheduled",
            "metadata":{"kuvo":{"routineAt":1,"wake":{"occurrence":"scheduled"}}}}},
        {"id":"msg_person","delivery":"queue","payload":{"text":"[Wake-up] my own message"}}
    ])).unwrap();
    let shown = super::with_items(&engine, SESSION, saved, &inbox)
        .await.ok().unwrap();
    // (Held, they wait as the rest do: listed, but for what's in the run already.)
    let listed = |shown: &Value| shown["items"].as_array().unwrap().iter().map(|item| item["words"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
    assert_eq!(listed(&shown), ["scheduled", "my own message", "held"]);
    assert_eq!((&shown["bar"]["idle"]["line"], &shown["bar"]["idle"]["go"]["id"]), (&json!("Queue paused"), &json!("resume")));

    let saved = engine.queues.put(SESSION, super::Queue::release).await.unwrap();
    let shown = super::with_items(&engine, SESSION, saved, &inbox)
        .await.ok().unwrap();
    assert_eq!(listed(&shown), ["my own message"]);
    assert!(shown["items"][0]["actions"]["running"]["go"].is_object());
}

// Two wait in a queue that nobody is named to hold, and neither is marked held: a wake-up and
// another agent's message. Both are listed over the composer, with Resume.
#[tokio::test]
async fn a_held_queue_lists_the_wake_up_that_waits_in_it() {
    let home = tempfile::tempdir().unwrap();
    let agents = Arc::new(Accepts::default());
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap()
        .with_agent_sessions(agents.clone());
    engine.queues.put(SESSION, |queue| queue.hold.pause = Some(super::HeldBy::Unknown)).await.unwrap();
    engine.agents_wake_engine().unwrap().deliver_routine(SESSION, "background-command:done", "The build ended", None).await.unwrap();
    let letter = super::Prompt { id: "msg_letter".into(), text: "Go on".into(), delivery: super::Delivery::Queue, send_now: false, files: Vec::new(), metadata: None };
    assert!(engine.queues.keep(SESSION, &letter, None, Some("Foreman".into()), None, true).await.unwrap());

    let shown = super::snapshot(&engine, SESSION, true).await.ok().unwrap();
    assert_eq!(shown["held"], json!([]));
    let rows = shown["items"].as_array().unwrap().iter().map(|item| (item["from"].as_str().unwrap(), item["shownIn"].as_str().unwrap())).collect::<Vec<_>>();
    assert_eq!(rows, [("Wake-up", "composer"), ("Foreman", "composer")], "{shown}");
    assert_eq!((&shown["paused"], &shown["bar"]["idle"]["go"]["id"]), (&json!(true), &json!("resume")));
}

// What sessions and wake-ups tell a bot waits as before, and shows nowhere in its chat: only what
// the person wrote does, and what may not have reached it. A held queue still says so, with Resume.
#[tokio::test]
async fn what_others_tell_a_bot_waits_unseen() {
    struct Bots;
    impl AgentSessionSource for Bots {
        fn inventory(&self) -> AgentSessionRead<'_> { Box::pin(async { Ok(Vec::new()) }) }
        fn session<'a>(&'a self, id: &'a str) -> AgentCall<'a, Option<Map<String, Value>>> {
            let bot = if id == "ses_bot" { json!({ "bot": "bot_ada" }) } else { json!({}) };
            Box::pin(async move { Ok(json!({ "id": id, "metadata": { "kuvo": bot } }).as_object().cloned()) })
        }
        fn visit_messages<'a>(&'a self, _: &'a str, _: bool, _: crate::MessageVisitor) -> AgentCall<'a, Option<()>> { Box::pin(async { Ok(Some(())) }) }
    }
    let home = tempfile::tempdir().unwrap();
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(Arc::new(Bots));
    let row = |id: &str, delivery: &str, unconfirmed: bool, kuvo: Value| serde_json::from_value(json!({
        "type": "user", "id": id, "delivery": delivery, "unconfirmed": unconfirmed, "payload": { "text": format!("[Session finished] {id}"), "metadata": { "kuvo": kuvo } }
    })).unwrap();
    let news = json!({ "person": false, "note": { "from": "Its sessions", "line": "Build finished", "sessions": [] } });
    // (What you answered on a card is yours, whether it waits or is on its way.)
    let answer = json!({ "person": true, "note": { "from": "Your answer", "line": "Yes" } });
    let inbox = [row("msg_news", "queue", false, news.clone()), row("msg_step", "steer", false, news.clone()), row("msg_mine", "queue", false, json!({ "person": true })), row("msg_lost", "steer", true, news),
        row("msg_answer", "queue", false, answer.clone()), row("msg_yes", "steer", false, answer),
        // (A note of Kuvo's own, which carries no mark.)
        serde_json::from_value(json!({ "type": "synthetic", "id": "msg_ended", "delivery": "queue", "payload": { "text": "Your command `make` finished (exit 0)." } })).unwrap()];
    let list = |shown: &Value| shown["items"].as_array().unwrap().iter().map(|item| item["id"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
    for (session, wanted) in [("ses_bot", ["msg_mine", "msg_lost", "msg_answer", "msg_yes"].as_slice()), ("ses_other", &["msg_news", "msg_step", "msg_mine", "msg_lost", "msg_answer", "msg_yes", "msg_ended"])] {
        for held_by in [None, Some(super::HeldBy::Unknown)] {
            let held = held_by.is_some();
            let shown = super::with_items(&engine, session, super::Queue { hold: super::QueueHold { pause: held_by, ..Default::default() }, ..Default::default() }, &inbox).await.ok().unwrap();
            assert_eq!(list(&shown).iter().collect::<std::collections::HashSet<_>>(), wanted.iter().map(|id| id.to_string()).collect::<Vec<_>>().iter().collect(), "{session}: {shown}");
            assert_eq!((shown["bar"]["idle"]["line"] == "Queue paused", shown["bar"]["idle"]["go"]["id"] == "resume"), (held, held), "{shown}");
        }
    }
    // Held with nothing of the person's in it, after Stop and where it waits for them after a limit.
    let waits = super::WaitsForYou { reason: super::WaitReason::Folder, since: 1, account: None };
    for (waits, action) in [(None, "Resume"), (Some(waits), "Send All Now")] {
        let held = super::Queue { hold: super::QueueHold { pause: Some(super::HeldBy::Unknown), ..Default::default() }, waits_for_you: waits, ..Default::default() };
        let shown = super::with_items(&engine, "ses_bot", held, &inbox[..2]).await.ok().unwrap();
        assert_eq!((list(&shown).len(), &shown["bar"]["idle"]["go"]["title"]), (0, &json!(action)), "{shown}");
        assert!(super::holds_unseen(&shown), "{shown}");
    }
}

#[tokio::test]
async fn preparing_a_queued_start_keeps_it_in_the_queue_until_confirmed() {
    let home = tempfile::tempdir().unwrap();
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap();
    for (delivery, preparing, unconfirmed) in [("queue", false, false), ("steer", true, false), ("steer", false, true)] {
        let inbox = serde_json::from_value(json!({
            "type": "user", "id": "msg_wake", "delivery": delivery,
            "preparing": preparing, "unconfirmed": unconfirmed, "payload": {"text": "Watch the merges"}
        })).unwrap();
        let queue = super::with_items(&engine, SESSION, super::Queue::default(), &[inbox]).await.ok().expect("queue with items");
        let item = &queue["items"][0];
        assert_eq!(item["shownIn"], "composer", "{queue}");
        assert_eq!(item["actions"]["running"]["go"]["id"], if delivery == "queue" { "steer" } else { "now" });
        assert_eq!(item["deliveryLine"].is_string(), unconfirmed);
    }
}

/// A conversation and its side chat, whose delete waits to be let on as the agents decide it.
#[derive(Default)]
struct Deciding {
    /// Each delete that reached the agents: what it decides once told.
    asked: std::sync::Mutex<Vec<tokio::sync::oneshot::Receiver<bool>>>,
    reached: tokio::sync::Notify,
    gone: std::sync::atomic::AtomicBool,
}

const SIDE: &str = "ses_findingItSide";

impl Deciding {
    fn headers(&self) -> Vec<Map<String, Value>> {
        if self.gone.load(std::sync::atomic::Ordering::SeqCst) {
            return Vec::new();
        }
        [(SESSION, json!({})), (SIDE, json!({ "sideOf": SESSION }))]
            .into_iter()
            .map(|(id, notes)| {
                json!({ "id": id, "title": id, "location": { "directory": "/nowhere" }, "time": { "created": 1, "updated": 1 },
                    "metadata": { "kuvo": notes, "kuvo.archived": id == SESSION } })
                .as_object()
                .unwrap()
                .clone()
            })
            .collect()
    }

    /// The next delete to reach the agents answers as the returned sender is told.
    fn next(&self) -> tokio::sync::oneshot::Sender<bool> {
        let (tell, told) = tokio::sync::oneshot::channel();
        self.asked.lock().unwrap().push(told);
        tell
    }
}

impl AgentSessionSource for Deciding {
    fn inventory(&self) -> AgentSessionRead<'_> {
        Box::pin(async move { Ok(self.headers().into_iter().map(|header| crate::AgentSessionRow { header, running: false }).collect()) })
    }

    fn session<'a>(&'a self, id: &'a str) -> AgentCall<'a, Option<Map<String, Value>>> {
        Box::pin(async move { Ok(self.headers().into_iter().find(|header| header["id"] == id)) })
    }

    fn line<'a>(&'a self, _: &'a str) -> AgentCall<'a, Option<Vec<Value>>> {
        Box::pin(async { Ok(Some(vec![])) })
    }

    fn delete_idle<'a>(
        &'a self,
        id: &'a str,
        updated: Option<u64>,
        sides: std::collections::BTreeMap<String, Option<u64>>,
        decided: crate::AgentDecided,
    ) -> AgentCall<'a, Option<std::collections::BTreeSet<String>>> {
        Box::pin(async move {
            assert_eq!((id, updated), (SESSION, Some(1)));
            assert_eq!(sides, [(SIDE.to_owned(), Some(1))].into());
            let told = self.asked.lock().unwrap().pop().expect("a delete reached the agents");
            self.reached.notify_one();
            let go = told.await.unwrap();
            decided(go);
            if !go {
                return Ok(None);
            }
            self.gone.store(true, std::sync::atomic::Ordering::SeqCst);
            Ok(Some([SESSION.to_owned(), SIDE.to_owned()].into()))
        })
    }
}

/// The conversation as Storage reads it, to delete it as it was.
async fn as_read(dispatcher: &Dispatcher) -> Value {
    let (status, said) = call(dispatcher, Method::POST, "kuvo/sessions/deletes", json!({ "sessions": [SESSION], "each": true })).await;
    assert_eq!(status, StatusCode::OK, "{said}");
    let was = said["each"][SESSION]["was"].clone();
    assert_eq!(was["sides"], json!({ SIDE: 1 }), "{said}");
    json!({ "was": was })
}

/// A message kept in the queue of `session`.
async fn keep(engine: &Engine, session: &str, id: &str) {
    let prompt = super::Prompt { id: id.into(), text: "One more thing".into(), delivery: super::Delivery::Queue, send_now: false, files: Vec::new(), metadata: None };
    assert!(engine.queues.keep(session, &prompt, None, None, None, true).await.unwrap());
}

/// A place in the queue of `session` for a message on its way, as Stop keeps one: without the
/// conversation's turn, so only the queue itself holds it back.
fn reserves(engine: &Engine, session: &'static str) -> tokio::task::JoinHandle<std::io::Result<super::Queue>> {
    let queues = engine.queues.clone();
    tokio::spawn(async move {
        queues.put(session, |queue| { queue.arriving.insert("msg_onItsWay".into(), crate::disk::now() + super::ARRIVING_FOR); }).await
    })
}

/// What reaches the box's queue while a delete is being decided waits for it: kept whole when the
/// conversation stays, and refused when it goes, never taken and then lost.
#[tokio::test]
async fn what_reaches_the_queue_while_a_delete_is_decided_is_kept_or_refused_never_lost() {
    let home = tempfile::tempdir().unwrap();
    let agents = Arc::new(Deciding::default());
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(agents.clone());
    let dispatcher = routes(&engine);
    let path = format!("kuvo/sessions/{SESSION}");
    for go in [false, true] {
        let decide = agents.next();
        let was = as_read(&dispatcher).await;
        let meanwhile = async {
            tokio::time::timeout(Duration::from_secs(30), agents.reached.notified()).await.expect("the delete never reached the agents");
            assert!(engine.queues.shut(), "the queue could be written before it was decided");
            // (The side chat's and the conversation's own alike.)
            let late = [SIDE, SESSION].map(|session| reserves(&engine, session));
            for _ in 0..10 {
                tokio::task::yield_now().await;
            }
            assert!(late.iter().all(|late| !late.is_finished()), "something was taken before it was decided");
            decide.send(go).unwrap();
            late
        };
        let ((status, said), late) = tokio::join!(call(&dispatcher, Method::DELETE, &path, was), meanwhile);
        assert_eq!(status, if go { StatusCode::OK } else { StatusCode::CONFLICT }, "{said}");
        for (late, session) in late.into_iter().zip([SIDE, SESSION]) {
            let taken = tokio::time::timeout(Duration::from_secs(30), late).await.expect("the queue was never let go of").unwrap();
            let arriving = engine.queues.get(session).await.unwrap().arriving;
            assert_eq!((taken.is_ok(), arriving.len()), if go { (false, 0) } else { (true, 1) }, "{session}");
            // (Out of the way of the next delete.)
            engine.queues.discard(session).await.unwrap();
        }
        assert!(!engine.queues.shut());
    }
    assert!(engine.queues.none_leave());
}

/// A caller that leaves once a delete is being decided doesn't cut it short: the conversation and
/// its side chat still go, and what reaches their queues after is refused, not kept for nothing.
#[tokio::test]
async fn a_delete_whose_caller_leaves_while_it_is_decided_still_finishes() {
    let home = tempfile::tempdir().unwrap();
    let agents = Arc::new(Deciding::default());
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(agents.clone());
    let dispatcher = routes(&engine);
    let decide = agents.next();
    let was = as_read(&dispatcher).await;
    let path = format!("kuvo/sessions/{SESSION}");
    tokio::select! {
        _ = call(&dispatcher, Method::DELETE, &path, was) => panic!("it was answered before it was decided"),
        reached = tokio::time::timeout(Duration::from_secs(30), agents.reached.notified()) => reached.expect("the delete never reached the agents"),
    }
    // (The caller is gone: its call was dropped with the select.)
    let late = [SIDE, SESSION].map(|session| reserves(&engine, session));
    assert!(decide.send(true).is_ok(), "the delete was dropped with its caller");
    for (late, session) in late.into_iter().zip([SIDE, SESSION]) {
        let taken = tokio::time::timeout(Duration::from_secs(30), late).await.expect("the queue was never let go of").unwrap();
        assert!(taken.is_err(), "{session}: a message was taken for a conversation that's going");
    }
    assert!(agents.gone.load(std::sync::atomic::Ordering::SeqCst));
}

/// A message waiting in the box's queue keeps the conversation and its side chats, whichever of
/// them it's for: the delete never gets to the agents.
#[tokio::test]
async fn a_message_waiting_for_a_side_chat_or_its_conversation_keeps_both() {
    for waits in [SIDE, SESSION] {
        let home = tempfile::tempdir().unwrap();
        // (No answer is ready for a delete: one that reached the agents fails the test.)
        let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(Arc::new(Deciding::default()));
        let dispatcher = routes(&engine);
        let was = as_read(&dispatcher).await;
        keep(&engine, waits, "msg_waiting").await;
        let (status, said) = call(&dispatcher, Method::DELETE, &format!("kuvo/sessions/{SESSION}"), was).await;
        assert_eq!(status, StatusCode::CONFLICT, "{said}");
        assert_eq!(engine.queues.get(waits).await.unwrap().waiting.len(), 1);
        // The refusal left the queue open to what comes next.
        keep(&engine, waits, "msg_next").await;
        assert_eq!(engine.queues.get(waits).await.unwrap().waiting.len(), 2);
    }
}

/// A delete given up on while it's decided lets go of the queue, and closes nothing for good.
#[tokio::test]
async fn a_delete_given_up_on_leaves_the_queue_open() {
    let home = tempfile::tempdir().unwrap();
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap();
    let leave = || async { engine.queues.leave([SESSION.to_owned()].into()).await.unwrap().expect("nothing waits") };
    // Dropped undecided, and decided only after it was dropped.
    drop(leave().await);
    let (leaving, decided) = leave().await;
    drop(leaving);
    decided(true);
    keep(&engine, SESSION, "msg_after").await;
}

/// A slow save of a limit stop still decides the resume, instead of a timeout calling it a failure.
#[tokio::test(start_paused = true)]
async fn automatic_resume_waits_for_a_limit_stop_queued_after_five_seconds() {
    let home = tempfile::tempdir().unwrap();
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap();
    let reset = 2_000_000_000_000u64;
    let error = json!({
        "type":"limit","message":"Usage limit reached.",
        "limit":{"scope":"provider","resetsAt":reset}
    });
    let queues = engine.queues.clone();
    let writer = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(6)).await;
        queues
            .put(SESSION, move |state| {
                state.hold.wait = super::Wait::Limit(super::LimitStop {
                    message: "Usage limit reached.".into(),
                    cap: None,
                    resets_at: Some(reset),
                    stopped_at: Some(1),
                    model_scoped: false,
                    releasing: false,
                    provider: Some("provider".into()),
                    model: Some("model".into()),
                    account: None,
                    pays: false,
                    tries: 0,
                });
            })
            .await
            .unwrap();
    });
    let resume = super::limit::automatic_resume(&engine, SESSION, &error).await;
    writer.await.unwrap();
    assert!(matches!(resume, Some(crate::LimitResume::Reset(at)) if at == reset));
}

/// A conversation whose saved header changes when its archive flag is written.
struct Archivable(std::sync::Mutex<Map<String, Value>>);

impl Archivable {
    fn new() -> Self {
        Self(std::sync::Mutex::new(
            json!({
                "id": SESSION, "title": "Archived", "location": { "directory": "/nowhere" },
                "time": { "created": 1, "updated": 1 },
                "metadata": { "kuvo.archived": true }
            })
            .as_object()
            .unwrap()
            .clone(),
        ))
    }
}

impl AgentSessionSource for Archivable {
    fn inventory(&self) -> AgentSessionRead<'_> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn session<'a>(&'a self, id: &'a str) -> AgentCall<'a, Option<Map<String, Value>>> {
        Box::pin(async move { Ok((id == SESSION).then(|| self.0.lock().unwrap().clone())) })
    }

    fn update<'a>(
        &'a self,
        id: &'a str,
        patch: crate::AgentSessionPatch,
    ) -> AgentCall<'a, Option<Map<String, Value>>> {
        Box::pin(async move {
            if id != SESSION {
                return Ok(None);
            }
            let mut header = self.0.lock().unwrap();
            if let Some(metadata) = patch.metadata {
                header.insert("metadata".into(), Value::Object(metadata));
            }
            Ok(Some(header.clone()))
        })
    }
}

/// Unarchive loses nothing, so a message that reached the paused queue since the page was read
/// doesn't refuse it: it works from a read on any computer, older ones included, and the
/// message stays waiting.
#[tokio::test]
async fn unarchiving_keeps_a_message_that_entered_the_paused_queue_since_the_read() {
    let home = tempfile::tempdir().unwrap();
    let agents = Arc::new(Archivable::new());
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(agents.clone());
    let dispatcher = routes(&engine);
    let path = format!("kuvo/sessions/{SESSION}/archive");
    keep(&engine, SESSION, "msg_waiting").await;
    // (A read from a box that put its queue's state in `was` is taken too.)
    for was in [json!({"archived": true, "updated": 1}), json!({"archived": true, "updated": 1, "queue": "0".repeat(64)})] {
        agents.0.lock().unwrap().insert("metadata".into(), json!({ "kuvo.archived": true }));
        let (status, said) = call(&dispatcher, Method::POST, &path, json!({"archived": false, "was": was})).await;
        assert_eq!(status, StatusCode::OK, "{said}");
        assert_eq!(agents.0.lock().unwrap()["metadata"]["kuvo.archived"], json!(false));
    }
    assert!(engine.queues.get(SESSION).await.unwrap().pending_archive());
    // A read from before it was unarchived is still refused.
    let (status, said) = call(&dispatcher, Method::POST, &path, json!({"archived": true, "was": {"archived": true, "updated": 1}})).await;
    assert_eq!(status, StatusCode::CONFLICT, "{said}");
    assert_eq!(agents.0.lock().unwrap()["metadata"]["kuvo.archived"], json!(false));
}

#[tokio::test]
async fn busy_mail_accepted_step_is_not_reported_as_waiting() {
    use crate::{LetterDelivery, LetterPrompt, LetterText, LetterTiming};
    let home = tempfile::tempdir().unwrap();
    let agents = Arc::new(Ran { busy: true, ..Default::default() });
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap()
        .with_agent_sessions(agents.clone());
    *agents.rows.lock().unwrap() = vec![json!({
        "id":"msg_msg_work_42", "type":"assistant", "time":{"created":2000,"completed":2300},
        "content":[{"type":"tool","id":"tool_current","name":"shell",
            "time":{"created":2100,"ran":2200},"state":{"status":"running"}}]
    })];
    let letter = || LetterPrompt {
        id: "msg_step".into(), immediate: LetterText { text: "news".into(), metadata: None },
        when_queued: None, from: "Lead".into(), words: "news".into(), timing: LetterTiming::Step,
    };
    for _ in 0..2 {
        let report = engine.deliver_letter_checked(SESSION, letter()).await.ok().unwrap();
        assert!(matches!(report.delivery, LetterDelivery::Steered));
        assert_eq!(report.turn_started, Some(1000));
        let step = report.step.unwrap();
        assert_eq!(step.id, "msg_msg_work_42");
        assert_eq!((step.started, step.tool_started, step.command), (2000, Some(2200), true));
    }
    let queued = LetterPrompt { id: "msg_later".into(), timing: LetterTiming::Turn, ..letter() };
    let report = engine.deliver_letter_checked(SESSION, queued).await.ok().unwrap();
    assert!(matches!(report.delivery, LetterDelivery::Queued(_)));
    assert_eq!(report.turn_started, Some(1000));
    assert_eq!(report.step.unwrap().id, "msg_msg_work_42");
    assert_eq!(agents.waiting.lock().unwrap()[0]["id"], "msg_later");
    assert_eq!(*agents.sent.lock().unwrap(), ["msg_step"]);
}

#[tokio::test]
async fn busy_mail_follows_the_steered_id_until_the_adapter_answers() {
    use crate::{LetterDelivery, LetterPrompt, LetterText, LetterTiming};
    let home = tempfile::tempdir().unwrap();
    let agents = Arc::new(Ran {
        busy: true,
        line_changed: Some(tokio::sync::watch::channel(0).0),
        ..Default::default()
    });
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap()
        .with_agent_sessions(agents.clone());
    for (id, accepted) in [("msg_taken", true), ("msg_declined", false)] {
        let letter = LetterPrompt {
            id: id.into(), immediate: LetterText { text: "news".into(), metadata: None },
            when_queued: None, from: "Lead".into(), words: "news".into(), timing: LetterTiming::Step,
        };
        let answer = async {
            agents.observed.notified().await;
            let mut line = agents.waiting.lock().unwrap();
            assert_eq!(line[0]["id"], id);
            if accepted {
                line.clear();
                agents.sent.lock().unwrap().push(id.into());
            } else {
                line[0]["delivery"] = json!("queue");
            }
            agents.line_changed.as_ref().unwrap().send_modify(|n| *n += 1);
        };
        let (report, ()) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(engine.deliver_letter_checked(SESSION, letter), answer)
        }).await.unwrap();
        let report = report.ok().unwrap();
        if accepted {
            assert!(matches!(report.delivery, LetterDelivery::Steered));
        } else {
            assert!(matches!(report.delivery, LetterDelivery::Queued(_)));
        }
    }
    assert_eq!(*agents.sent.lock().unwrap(), ["msg_taken"]);
    assert_eq!(agents.waiting.lock().unwrap()[0]["id"], "msg_declined");
}

/// Coding agents that take what they're given at once, each message's metadata kept.
#[derive(Default)]
struct Marked(std::sync::Mutex<std::collections::BTreeMap<String, Value>>);

impl AgentSessionSource for Marked {
    fn inventory(&self) -> AgentSessionRead<'_> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn session<'a>(&'a self, id: &'a str) -> AgentCall<'a, Option<Map<String, Value>>> {
        Box::pin(async move {
            Ok(json!({ "id": id, "model": { "providerID": "stand-in", "id": "one" } }).as_object().cloned())
        })
    }

    fn line<'a>(&'a self, _: &'a str) -> AgentCall<'a, Option<Vec<Value>>> {
        Box::pin(async { Ok(Some(vec![])) })
    }

    fn put_in_line<'a>(&'a self, _: &'a str, prompt: crate::AgentLinePrompt) -> AgentCall<'a, ()> {
        Box::pin(async move {
            self.0.lock().unwrap().insert(prompt.id, prompt.metadata.map_or(Value::Null, Value::Object));
            Ok(())
        })
    }

    fn has_message<'a>(&'a self, _: &'a str, id: &'a str) -> AgentCall<'a, bool> {
        Box::pin(async move { Ok(self.0.lock().unwrap().contains_key(id)) })
    }
}

/// Everyone who can reach the send route, and whether it's the person.
fn senders() -> [(&'static str, Caller, bool); 6] {
    let paired = |desktop| Caller::Paired {
        transport: Transport::Relay,
        pairing: kuvo_server::Pairing::verified([7; 32], "pairing".into(), "Phone".into(), desktop, || true),
    };
    let http = |origin| Caller::Local(Transport::Http { origin, internal: false });
    [
        ("theApp", http(LocalOrigin::App), true),
        ("theHelper", http(LocalOrigin::Mac), true),
        ("anotherComputer", Caller::Local(Transport::Ssh { internal: true }), true),
        ("aPairedDesktop", paired(true), true),
        ("aPhone", paired(false), true),
        // An agent's own command on this computer.
        ("anAgent", http(LocalOrigin::Direct), false),
    ]
}

// Only the person's own apps, on any of their computers and phones, send in their name: neither an
// agent that calls the route itself, whatever it says of the message, nor anything of Kuvo's. It's
// the same for a message that goes at once and for one that waits here.
#[tokio::test]
async fn a_message_is_marked_the_persons_only_by_their_own_apps() {
    for paused in [false, true] {
        let home = tempfile::tempdir().unwrap();
        let agents = Arc::new(Marked::default());
        let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(agents.clone());
        if paused {
            assert!(engine.pause_for_user(SESSION, false).await.is_ok());
        }
        let dispatcher = routes(&engine);
        let mut wanted = std::collections::BTreeMap::new();
        for (who, caller, person) in senders() {
            let id = format!("msg_{who}");
            let request = DispatchRequest {
                method: Method::POST,
                path: format!("kuvo/sessions/{SESSION}/send"),
                headers: HeaderMap::new(),
                body: json!({ "id": id, "words": "Hello", "delivery": "queue", "person": true, "metadata": { "kuvo": { "person": true } } }).to_string().into(),
                caller,
            };
            let answer = dispatcher.dispatch(request, CancellationToken::new()).await;
            assert_eq!(answer.status, StatusCode::OK, "{who}");
            wanted.insert(id, person);
        }
        // Words sent again that were another agent's.
        let (status, _) = call(&dispatcher, Method::POST, &format!("kuvo/sessions/{SESSION}/send"),
            json!({ "id": "msg_again", "text": "[Message from Mira · ses_mira]\n\nHello", "delivery": "queue" })).await;
        assert_eq!(status, StatusCode::OK);
        wanted.insert("msg_again".into(), false);
        let letter = super::super::LetterPrompt {
            id: "msg_letter".into(), immediate: super::super::LetterText { text: "Hello".into(), metadata: None },
            when_queued: None, from: "Mira".into(), words: "Hello".into(), timing: super::super::LetterTiming::Legacy { steer: false },
        };
        assert!(engine.deliver_letter(SESSION, letter).await.is_ok());
        wanted.insert("msg_letter".into(), false);
        // Of a kind nothing here knows.
        let wake = engine.agents_wake_engine().unwrap();
        wake.tell(SESSION, crate::BoxMessage {
            id: "msg_later".into(), text: "Hello".into(), metadata: Some(json!({ "kuvo": { "hologram": {} } })),
            from: "Kuvo", words: "Hello", steer: false, files: vec![],
        }).await.unwrap();
        wanted.insert("msg_later".into(), false);

        if paused {
            assert!(agents.0.lock().unwrap().is_empty());
            let saved = engine.queues.get(SESSION).await.unwrap();
            for row in &saved.waiting {
                let prompt = &row.prompt;
                agents.0.lock().unwrap().insert(row.id.clone(), prompt.metadata.clone().unwrap());
                assert_eq!(row.from.is_none(), wanted[&row.id], "{}: who it's from", row.id);
            }
        }
        // (One handed on without a mark is marked as not theirs where the conversation takes it.)
        let marks: std::collections::BTreeMap<_, _> = agents.0.lock().unwrap().iter()
            .map(|(id, metadata)| (id.clone(), metadata["kuvo"]["person"] == true)).collect();
        // (Before the queue's own stop, one sent to wait goes on to the agent's line.)
        assert_eq!(marks, wanted, "paused: {paused}");
    }
}

// In the agent's line, whatever isn't the person's says who it's from, known kind or not.
#[test]
fn what_waits_in_the_agents_line_names_whoever_isnt_the_person() {
    let from = |kind: &str, text: &str, kuvo: Value| {
        let item: super::Inbox = serde_json::from_value(json!({ "id": "msg_one", "type": kind, "delivery": "steer", "payload": { "text": text, "metadata": { "kuvo": kuvo } } })).unwrap();
        item.shown().1
    };
    assert_eq!(from("user", "Hello", json!({ "person": true })), None);
    assert_eq!(from("user", "Hello", json!({})), None, "from before the mark");
    let answer = |by: Value| json!({ "note": "askAnswer", "person": by.is_null(), "questionAnswer": { "by": by, "fields": [{ "question": "Which?", "answer": "Redis" }] } });
    assert_eq!(from("user", "Which?\nRedis", answer(Value::Null)), None);
    assert_eq!(from("user", "Which?\nRedis", answer(json!("ses_lead"))).as_deref(), Some("Another agent"));
    assert_eq!(from("user", "[Wake-up] Look.", json!({ "person": false })).as_deref(), Some("Wake-up"));
    assert_eq!(from("user", "Done.", json!({ "person": false, "note": { "from": "Its sessions", "line": "“Build” finished" } })).as_deref(), Some("Its sessions"));
    assert_eq!(from("user", "Hi", json!({ "person": false, "parts": { "words": "Hi", "mail": { "name": "Mira", "session": "ses_mira" } } })).as_deref(), Some("Mira"));
    assert_eq!(from("user", "Your turn.", json!({ "person": false, "groupChatGrant": {} })).as_deref(), Some("Kuvo"));
    assert_eq!(from("user", "Hello", json!({ "person": false, "hologram": {} })).as_deref(), Some("Kuvo"));
    assert_eq!(from("synthetic", "Passed on.", json!({})).as_deref(), Some("Kuvo"));
}

// Stopped with nothing running, a later end that names no turn (a subagent's) is still its news,
// but not once the queue was let go, however long ago that is.
#[test]
fn a_stop_that_names_no_turn_is_over_once_its_let_go() {
    let mut queue = super::Queue::default();
    queue.stop(super::Hold::LeadStop, &[]);
    assert!(queue.ends_stop(None) && !queue.ends_stop(Some("msg_work")));
    queue.release();
    queue.expire(crate::disk::now() + 10 * 60_000);
    assert!(!queue.ends_stop(None));
}

/// A message whose agent said nothing is listed as starting while its turn goes on, and as
/// unconfirmed once it's over. Nothing is written then, so an open queue is read again as the end
/// is heard, whatever ended it.
#[tokio::test]
async fn a_turns_end_has_open_queues_read_again() {
    let home = tempfile::tempdir().unwrap();
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap();
    let mut events = super::QueueEvents::default();
    for (kind, data) in [
        ("session.execution.succeeded", json!({})),
        ("session.execution.failed", json!({"error": {"message": "It broke."}})),
        ("session.execution.interrupted", json!({"reason": "stopped"})),
    ] {
        let mut changes = engine.queues.changes();
        changes.borrow_and_update();
        events.hear(&engine, SESSION, kind, &data, Default::default());
        assert!(changes.has_changed().unwrap(), "{kind}");
    }
}

// The agent that started a session stops it with nothing waiting there, writes to it and resumes
// it, and only then, however much later, is the stopped turn's end heard: that end is the stop's,
// which is over. The message goes, and nobody holds the queue. The end of another turn, cut short
// just after, isn't the stop's: it holds what waits as nobody's, for the person to let go. One that
// began as the stop came is the one it ended.
#[tokio::test]
async fn a_stop_heard_of_late_holds_nothing_sent_since() {
    use super::{QueueEvent, react};
    for (name, turn, stopped) in [("stopped", "msg_work", true), ("interrupted", "msg_work", false), ("another turn", "msg_other", false), ("begun as it came", "msg_begun", true), ("begun as it came, interrupted", "msg_begun", false)] {
        for later in [0, 5 * 60_000] {
            let its = turn != "msg_other";
            let home = tempfile::tempdir().unwrap();
            let turns = if turn == "msg_begun" { vec!["msg_work", "msg_begun"] } else { vec!["msg_work"] };
            let agents = Arc::new(Ran { busy: true, turns: turns.into(), ..Default::default() });
            let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(agents.clone());
            assert!(engine.stop_work(SESSION, crate::StoppedBy::Lead, Vec::new(), None).await.is_ok());
            agents.waiting.lock().unwrap().push(json!({ "id": "msg_next", "delivery": "steer" }));
            assert_eq!(super::led_queue(&engine, SESSION, true).await.unwrap_or_else(|_| panic!("{name}")), crate::LedQueue::Open);

            agents.ended.store(true, std::sync::atomic::Ordering::SeqCst);
            // (Resumed before the end came, or it would be the resume's to say.)
            engine.queues.put(SESSION, |queue| queue.resumed = None).await.unwrap();
            react(&engine, SESSION, QueueEvent::Interrupted { turn: Some(turn.into()), stopped }, crate::disk::now() + later).await.unwrap();
            let queue = engine.queues.get(SESSION).await.unwrap();
            assert_eq!(queue.is_paused(), !its, "{name}, {later}");
            assert_eq!(agents.waiting.lock().unwrap()[0]["delivery"], if its { "steer" } else { "queue" }, "{name}, {later}");
            if !its {
                let was = super::led_queue(&engine, SESSION, true).await.unwrap_or_else(|_| panic!("{name}"));
                assert_eq!(was, crate::LedQueue::UsersPause, "{later}");
            }
        }
    }
}

// What's attached to a waiting message is kept once, beside it: the queue is read and saved whole
// with each change to it, so it has none of the bytes. Whoever opens the message, takes it out or
// moves its conversation gets them as they came.
#[tokio::test]
async fn a_waiting_message_leaves_what_is_attached_beside_the_queue() {
    let home = tempfile::tempdir().unwrap();
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(Arc::new(Ran::default()));
    let routes = routes(&engine);
    engine.queues.put(SESSION, |queue| queue.hold_for_person()).await.unwrap();
    let files = json!([{ "uri": "data:image/png;base64,iVBORwABAgM=", "name": "one.png" }, { "uri": "data:text/plain;base64,cmVtZW1iZXI=", "name": "notes.txt" }]);
    let queue = format!("kuvo/sessions/{SESSION}/queue");
    for id in ["msg_opened", "msg_moved"] {
        let (status, answer) = call(&routes, Method::POST, &format!("kuvo/sessions/{SESSION}/send"), json!({ "id": id, "words": "Look", "delivery": "queue", "files": files })).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
    }
    let light = async |engine: &Engine, id: &str| {
        let kept = engine.queues.get(SESSION).await.unwrap().all().to_string();
        assert!(kept.contains(id) && !kept.contains("iVBORw") && !kept.contains("cmVtZW1i"), "{kept}");
    };
    light(&engine, "msg_opened").await;

    let (_, opened) = call(&routes, Method::GET, &format!("{queue}/msg_opened/edit"), json!({})).await;
    assert_eq!((&opened["files"], &opened["attached"]), (&files, &files));
    let (status, saved) = call(&routes, Method::POST, &format!("{queue}/msg_opened/edit"), json!({ "words": "Look again", "revision": 0, "files": files })).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    light(&engine, "Look again").await;

    let packed = super::pack_move(&engine, super::Target(&Ran::default()), &[SESSION.to_owned()], None).await.unwrap_or_else(|_| panic!("not packed"));
    assert_eq!(packed[SESSION]["waiting"][1]["message"]["files"], files);
    let there = tempfile::tempdir().unwrap();
    let other = Engine::new(there.path().to_owned(), Default::default()).unwrap().with_agent_sessions(Arc::new(Ran::default()));
    super::place_move(&other, &[SESSION.to_owned()], packed).await.unwrap();
    light(&other, "msg_moved").await;

    // (What it was given from is there as long as its conversation.)
    for (engine, home) in [(&engine, &home), (&other, &there)] {
        let (status, removed) = call(&self::routes(engine), Method::DELETE, &format!("{queue}/msg_moved"), json!({})).await;
        assert_eq!(status, StatusCode::OK, "{removed}");
        assert_eq!(removed["removed"]["files"], files, "{}", home.path().display());
    }
}

/// No conversation is on this computer any more.
struct NoneHere;

impl crate::AttachmentSource for NoneHere {
    fn conversations(&self) -> crate::AttachmentRead<'_, std::collections::BTreeMap<String, Option<String>>> {
        Box::pin(async { Ok(Default::default()) })
    }

    fn transcript<'a>(&'a self, _: &'a str, _: crate::AttachmentVisitor) -> crate::AttachmentRead<'a, ()> {
        Box::pin(async { Ok(()) })
    }

    fn protected(&self, _: &str) -> bool { false }
}

// The copy a waiting message points to is the only one there is: the clean-up of attachments leaves
// it for as long as the message waits, even where nothing else says its conversation is here.
#[tokio::test]
async fn what_is_attached_to_a_waiting_message_is_never_cleaned_up() {
    let home = tempfile::tempdir().unwrap();
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap()
        .with_agent_sessions(Arc::new(Ran::default()))
        .with_attachment_source(Arc::new(NoneHere), None);
    engine.queues.put(SESSION, |queue| queue.hold_for_person()).await.unwrap();
    let files = json!([{ "uri": "data:image/png;base64,iVBORwABAgM=", "name": "one.png" }]);
    let (status, answer) = call(&routes(&engine), Method::POST, &format!("kuvo/sessions/{SESSION}/send"), json!({ "id": "msg_waits", "words": "Look", "delivery": "queue", "files": files })).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let queue = engine.queues.get(SESSION).await.unwrap();
    let copy = kuvo_store::message_files::inline_bytes(&queue.waiting[0].prompt.files[0]);
    assert_eq!(copy.unwrap().unwrap(), ("image/png", "iVBORwABAgM=".to_owned()));

    let kept = home.path().join("attachments").join(SESSION);
    engine.reconcile_attachments().await.unwrap();
    assert!(kept.exists(), "cleaned up while its message waits");
    engine.queues.clear(SESSION, "msg_waits", true).await.unwrap();
    engine.reconcile_attachments().await.unwrap();
    assert!(!kept.exists(), "kept with nothing using it");
}

#[tokio::test]
async fn checking_a_sign_in_never_offers_a_resume_that_cannot_work() {
    let home = tempfile::tempdir().unwrap();
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap();
    engine.queues.put(SESSION, |q| q.hold.wait = super::Wait::Checking).await.unwrap();
    let (status, shown) = call(&routes(&engine), Method::GET, &format!("kuvo/sessions/{SESSION}/queue?items=1"), Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    assert!(shown["needs"].is_null());
    assert!(shown["bar"]["idle"]["go"].is_null(), "{shown}");
}

#[tokio::test]
async fn a_move_carries_one_continuation_for_an_interrupted_sign_in() {
    let home = tempfile::tempdir().unwrap();
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap();
    let at = crate::disk::now();
    engine.queues.put(SESSION, move |q| {
        q.interrupted_at = Some(at);
        q.hold.wait = super::Wait::SignIn(serde_json::from_value(json!({
            "account":{"id":"codex-cli","name":"Codex","shortName":"Codex"},
            "side":"agents","first":"signIn","why":"ended","since":crate::disk::now()
        })).unwrap());
    }).await.unwrap();
    let source = Ran::default();
    source.rows.lock().unwrap().push(json!({"type":"idle","outcome":"failed","time":{"created":at}}));
    let state = engine.queues.get(SESSION).await.unwrap();
    assert!(state.check_move(false).is_err());
    let moved = super::pack_move(&engine, super::Target(&source), &[SESSION.into()], None).await.unwrap();
    assert_eq!(moved[SESSION]["waiting"].as_array().unwrap().len(), 1);
    assert_eq!(moved[SESSION]["paused"], false);
    source.rows.lock().unwrap().insert(0, json!({"type":"user","text":"Next"}));
    let moved = super::pack_move(&engine, super::Target(&source), &[SESSION.into()], None).await.unwrap();
    assert!(moved[SESSION]["waiting"].as_array().is_none_or(Vec::is_empty));
}

#[test]
fn carrying_batch_order_costs_one_flag_regardless_of_history() {
    let mut queue = super::CarriedQueue {
        hold: Default::default(), held: vec![], waiting: vec![], ordered: false, order: vec![],
    };
    for n in [0, 2_000] {
        queue.order = (0..n).map(|i| format!("msg_{i}")).collect();
        queue.ordered = false;
        let ordinary = serde_json::to_vec(&queue).unwrap().len();
        queue.ordered = true;
        assert_eq!(serde_json::to_vec(&queue).unwrap().len() - ordinary, 19);
    }
}

#[tokio::test]
async fn a_tool_move_adds_one_stable_message_only_to_the_departing_copy() {
    let home = tempfile::tempdir().unwrap();
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap();
    let source = Ran::default();
    for i in 0..3000 {
        source.rows.lock().unwrap().push(json!({"type":"user","text":"old","id":format!("msg_{i}")}));
    }
    let sessions: Vec<_> = std::iter::once(SESSION.to_owned()).chain((0..2000).map(|n|format!("ses_{n}"))).collect();
    let turns = json!({(SESSION):"msg_turn"});
    let next = crate::MoveNext { movement:"mov_abcdef123456", at: 1800000000000, destination:"Lab", waiting:None, turns:Some(&turns), then:Some("Finish the report"), answers_you: false };
    let snapshot = || super::pack_move(&engine, super::Target(&source), &sessions, Some(next));
    let sent = snapshot().await.unwrap();
    assert_eq!(sent, snapshot().await.unwrap());
    assert_eq!(sent.len(), 1);
    let bytes = serde_json::to_vec(&sent).unwrap().len();
    eprintln!("one next step among 2001 sessions and 3000 messages: {bytes} bytes");
    assert!(bytes < 640);
    assert!(engine.queues.get(SESSION).await.unwrap().waiting.is_empty());
    super::continue_move(&engine, SESSION, "msg_turn", None).await.unwrap();
    let cut = snapshot().await.unwrap();
    let waiting = cut[SESSION]["waiting"].as_array().unwrap();
    assert_eq!(waiting.len(), 1);
    assert!(waiting[0]["message"]["text"].as_str().unwrap().contains("Finish the report"));
    assert_eq!(waiting[0]["message"]["metadata"]["kuvo"]["person"], false);
    assert!(!engine.queues.get(SESSION).await.unwrap().waiting[0].text.contains("Lab"));
}

#[tokio::test]
async fn a_cut_carries_the_queue_it_owns_but_never_a_handoff() {
    let home = tempfile::tempdir().unwrap();
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap();
    let source = Ran::default();
    let queued = json!({
        "id": "msg_waiting", "type": "user", "text": "Later", "delivery": "queue"
    });
    source.waiting.lock().unwrap().push(queued.clone());
    let sessions = [SESSION.to_owned()];
    let snapshot = || super::pack_move(&engine, super::Target(&source), &sessions, None);
    assert!(matches!(snapshot().await, Err(crate::MoveEngineError::WaitingQueue)));
    super::continue_move(&engine, SESSION, "msg_turn", None).await.unwrap();
    super::continue_move(&engine, SESSION, "msg_turn", None).await.unwrap();
    let sent = snapshot().await.unwrap();
    let items = sent[SESSION]["waiting"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["message"]["id"], super::move_message_id(SESSION, "msg_turn"));
    assert_eq!(items[1]["message"]["id"], "msg_waiting");
    assert_eq!(sent[SESSION]["paused"], false);
    for (flag, value) in [
        ("preparing", json!(true)), ("unconfirmed", json!(true)), ("handedOver", json!(true)),
        ("taken", json!(true)), ("editHold", json!(true)), ("sendNow", json!(true)),
        ("delivery", json!("steer")), ("type", json!("compaction")),
    ] {
        let mut entry = queued.clone();
        entry[flag] = value;
        source.waiting.lock().unwrap()[0] = entry;
        assert!(matches!(snapshot().await, Err(crate::MoveEngineError::WaitingQueue)), "{flag}");
    }
}

#[tokio::test]
async fn a_native_result_after_approval_cannot_jump_a_cut_or_the_waiting_line() {
    let home = tempfile::tempdir().unwrap();
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap();
    let source = Ran::default();
    let turns = json!({(SESSION): "msg_turn"});
    let waiting = std::collections::BTreeMap::from([(SESSION.to_owned(), vec!["msg_waiting".into()])]);
    super::continue_move(&engine, SESSION, "msg_turn", Some(&waiting[SESSION])).await.unwrap();
    source.waiting.lock().unwrap().extend([
        json!({"id":"msg_result","type":"user","delivery":"steer","payload":{
            "text":"A result","metadata":{"kuvo":{"nativeCompletion":true,"routineAt":1}}
        }}),
        json!({"id":"msg_waiting","type":"user","delivery":"queue","text":"Waiting"}),
    ]);
    let next = crate::MoveNext {
        movement: "mov_test", at: 10, destination: "Lab", waiting: Some(&waiting),
        turns: Some(&turns), then: None, answers_you: false,
    };
    let sent = super::pack_move(&engine, super::Target(&source), &[SESSION.into()], Some(next)).await.unwrap();
    let ids = sent[SESSION]["waiting"].as_array().unwrap().iter()
        .map(|row| row["message"]["id"].as_str().unwrap()).collect::<Vec<_>>();
    assert_eq!(ids, [super::move_message_id(SESSION, "msg_turn").as_str(), "msg_waiting", "msg_result"]);
}

#[tokio::test]
async fn sign_in_end_holds_letters_and_shares_one_notice_until_the_account_returns() {
    use crate::{LetterDelivery, LetterPrompt, LetterText, LetterTiming};
    let home = tempfile::tempdir().unwrap();
    let agents = Arc::new(Accepts::default());
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap()
        .with_agent_sessions(agents.clone());
    for (session, account, count) in [
        (SESSION, "claude-code", 1),
        ("ses_second", "claude-code", 0),
        ("ses_third", "claude-code@other", 1),
    ] {
        engine.queues.put(session, move |q| {
            q.hold.wait = super::Wait::SignIn(serde_json::from_value(json!({
                "account":{"id":account,"name":"Claude Code","shortName":"Claude"},
                "side":"agents","first":"signIn","why":"ended","since":crate::disk::now()
            })).unwrap());
        }).await.unwrap();
        engine.queues.checked(session, Some(false));
        for id in ["msg_first", "msg_next"] {
            let letter = LetterPrompt {
                id: id.into(), words: "News".into(), from: "Sender".into(), timing: LetterTiming::Turn,
                immediate: LetterText { text: "News".into(), metadata: Some(json!({"kuvo":{
                    "person":false, "parts":{"words":"News","mail":{"session":"ses_sender","name":"Sender"}}
                }})) },
                when_queued: None,
            };
            let delivery = engine.deliver_letter(session, letter).await.ok().unwrap();
            assert!(matches!(delivery, LetterDelivery::Queued(_)));
        }
        let pending = engine.sign_in_notices().await.unwrap().1;
        assert_eq!(pending.len(), count);
        for notice in pending { engine.sign_in_notice_kept(notice).await; }
        assert!(engine.sign_in_notices().await.unwrap().1.is_empty());
        let q = engine.queues.get(session).await.unwrap();
        assert_eq!(q.waiting.iter().map(|w| w.prompt.id.as_str()).collect::<Vec<_>>(), ["msg_first", "msg_next"]);
    }
    assert!(agents.0.lock().unwrap().is_empty());
}
