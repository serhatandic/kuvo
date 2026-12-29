use super::*;
use crate::{
    hold::{
        Replay,
        stand_in::{StandIn, Wire},
    },
    rpc::{Asked, Failure, Incoming, Options, Rpc, RpcError},
};
use serde_json::json;
use std::sync::Arc;

/// An RPC connection to the stand-in over the wire's first connection.
async fn connect() -> (Wire, StandIn, Rpc, mpsc::Receiver<Incoming>) {
    let (wire, agent) = Wire::start().await;
    let controller = wire
        .holders
        .adopt(&agent.record(), Replay::Idle)
        .await
        .unwrap();
    let (rpc, incoming) = Rpc::over(controller, Options::default());
    assert_eq!(wire.connected(), 1);
    (wire, agent, rpc, incoming)
}

async fn next(incoming: &mut mpsc::Receiver<Incoming>) -> Incoming {
    tokio::time::timeout(WITHIN * 3, incoming.recv())
        .await
        .expect("nothing came in")
        .expect("the connection ended")
}

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("never came: {what}"));
}

fn turns(note: Value) -> Metadata {
    Metadata::from_iter([("turns".into(), json!({ "native": note }))])
}

/// Send the prompt with its request number as the shared ACP process does.
async fn send_prompt(rpc: &Rpc) -> u64 {
    let meta = turns(json!({ "session": "ses_held", "from": 0 }));
    rpc.send_noted("session/prompt", Some(json!({ "text": "go" })), Some(("native", meta))).await.unwrap()
}

async fn prompt(rpc: &Rpc, agent: &mut StandIn) -> u64 {
    let id = send_prompt(rpc).await;
    let noted = json!({ "session": "ses_held", "from": 0, "request": id });
    let heard = agent.hear().await;
    assert_eq!(
        (&heard["method"], &heard["id"]),
        (&json!("session/prompt"), &json!(id))
    );
    until("the turn's note", || {
        agent.record().meta["turns"]["native"] == noted
    })
    .await;
    id
}

#[tokio::test]
async fn a_reconnecting_prompt_uses_the_next_holders_capability() {
    let (wire, mut agent) = Wire::start().await;
    let controller = wire.holders.adopt(&agent.record(), Replay::Idle).await.unwrap();
    assert!(controller.input.noted_input);
    let (frames, _output) = mpsc::channel(8);
    let (writes, written) = mpsc::channel(1);
    let mut link = Link {
        frames,
        writes: written,
        attachment: controller.attachment,
        agent: AgentProcess::capture(&controller.welcome),
        sent: Mutex::new(Sent::new(&controller.welcome.meta, controller.cursor, Dialect::JsonRpc)),
        more: Notify::new(),
        resumed: watch::channel(0).0,
    };
    drop((controller.input, controller.output));
    // resume drains queued writes before attempting its next connection.
    let note = json!({"session":"ses_held","from":0,"request":42});
    let line = json!({"id":42,"method":"session/prompt"});
    writes.send(Write::Noted(line.to_string(), turns(note.clone()), NoteOrder::Before)).await.unwrap();
    let (mut input, mut output) = link.resume(Instant::now() + WITHIN).await.unwrap();
    assert!(link.writes.is_empty());
    input.noted_input = false;
    tokio::select! {
        () = link.carry(&mut input, &mut output) => panic!("disconnected"),
        heard = agent.hear() => assert_eq!(heard, line),
    }
    assert_eq!(agent.record().meta["turns"]["native"], note);
}

#[tokio::test]
async fn an_older_holder_gets_the_numbered_note_and_prompt_in_separate_frames() {
    let (wire, mut agent) = Wire::start().await;
    let mut controller = wire.holders.adopt(&agent.record(), Replay::Idle).await.unwrap();
    // A welcome without the capability. The first frame has to be a
    // standalone note for an earlier holder to understand it.
    let mut welcome = serde_json::to_value(&controller.welcome).unwrap();
    welcome.as_object_mut().unwrap().remove("notedInput");
    controller.welcome = serde_json::from_value(welcome).unwrap();
    controller.input.noted_input = controller.welcome.noted_input;
    assert!(!controller.input.noted_input);
    let (rpc, _incoming) = Rpc::over(controller, Options::default());
    let id = prompt(&rpc, &mut agent).await;
    assert_eq!(agent.record().meta["turns"]["native"]["request"], id);
}

#[tokio::test]
async fn the_first_rpc_frame_carries_the_prompt_and_its_number() {
    let (mut wire, agent, rpc, _incoming) = connect().await;
    wire.lose_writes(0);
    let id = send_prompt(&rpc).await;
    let first = wire.first_lost_frame().await;
    wire.cut(0);
    assert_eq!(first["meta"]["turns"]["native"]["request"], id);
    let prompt: Value = serde_json::from_str(first["i"].as_str().expect("the turn note arrived alone")).unwrap();
    assert_eq!(prompt["method"], "session/prompt");
    assert_eq!(prompt["id"], id);
    agent.finish().await;
}

#[tokio::test]
async fn a_held_start_can_be_identified_by_its_reply_alone() {
    for method in ["turn/start", "send"] {
        let (mut wire, agent, rpc, _incoming) = connect().await;
        wire.lose_writes(0);
        let meta = turns(json!({"session":"ses_held","turn":"msg_1","from":0}));
        let _answer = rpc.queue_request(method, Some(json!({})), None, Some(("native", meta))).await.unwrap();
        let first = wire.first_lost_frame().await;
        wire.cut(0);
        let prompt: Value = serde_json::from_str(first["i"].as_str().expect("turn note arrived alone")).unwrap();
        assert_eq!(prompt["method"], method);
        assert_eq!(first["meta"]["turns"]["native"]["request"], prompt["id"], "{method}");
        agent.finish().await;
    }
}

#[tokio::test]
async fn a_cut_before_the_prompt_leaves_no_turn_for_the_next_resident() {
    let (mut wire, mut agent, rpc, mut incoming) = connect().await;
    wire.lose_writes(0);
    send_prompt(&rpc).await;
    wire.lost("session/prompt").await;
    wire.cut(0);
    is_lost(&mut incoming).await;
    assert!(agent.record().turns().unwrap().is_empty());
    assert!(agent.heard.try_recv().is_err());
}

fn said(event: Incoming) -> Value {
    match event {
        Incoming::Notification { params, .. } => params,
        other => panic!("expected what the agent said, got {other:?}"),
    }
}

/// The connection ended as lost, and no other event came before that.
async fn is_lost(incoming: &mut mpsc::Receiver<Incoming>) {
    assert_eq!(
        next(incoming).await,
        Incoming::Exited {
            code: -1,
            signal: Some("lost".into())
        }
    );
}

#[tokio::test]
async fn a_turn_goes_on_when_only_its_connection_drops() {
    let (wire, mut agent, rpc, mut incoming) = connect().await;
    let before = agent.record();
    let id = prompt(&rpc, &mut agent).await;
    agent.say(r#"{"method":"update","params":1}"#).await;
    assert_eq!(said(next(&mut incoming).await), json!(1));

    wire.open(false);
    wire.cut(0);
    // The agent works on with nobody attached, and finishes.
    for n in 2..=4 {
        agent
            .say(&json!({ "method": "update", "params": n }).to_string())
            .await;
    }
    agent
        .say(&json!({ "id": id, "result": "done" }).to_string())
        .await;
    wire.open(true);

    // Each line once and in order, and the prompt's one answer.
    for n in 2..=4 {
        assert_eq!(said(next(&mut incoming).await), json!(n));
    }
    assert!(matches!(next(&mut incoming).await,
        Incoming::Answer { id: own, answer: Ok(answer), .. } if own == id && answer == "done"));
    assert!(!rpc.is_closed());
    // The same holder and agent, under the same claim. The agent heard the prompt only once: what
    // it hears next is what's asked next.
    let after = agent.record();
    assert_eq!((after.pid, after.child), (before.pid, before.child));
    assert_eq!(after.generation, 1);
    let asking = tokio::spawn({
        let rpc = rpc.clone();
        async move { rpc.request("next", None, None).await }
    });
    let heard = agent.hear().await;
    assert_eq!(heard["method"], "next");
    agent
        .say(&json!({ "id": heard["id"], "result": true }).to_string())
        .await;
    assert_eq!(asking.await.unwrap().unwrap(), json!(true));
    assert!(agent.heard.try_recv().is_err());
    assert!(incoming.try_recv().is_err());
}

#[tokio::test]
async fn a_request_made_while_the_connection_is_gone_is_sent_once() {
    let (wire, mut agent, rpc, _incoming) = connect().await;
    wire.open(false);
    wire.cut(0);
    until("the holder sees it go", || {
        agent.reported("controller disconnected") == 1
    })
    .await;
    let asking = tokio::spawn({
        let rpc = rpc.clone();
        async move { rpc.request("turn/steer", None, None).await }
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    wire.open(true);
    let heard = agent.hear().await;
    assert_eq!(heard["method"], "turn/steer");
    agent
        .say(&json!({ "id": heard["id"], "result": 1 }).to_string())
        .await;
    assert_eq!(asking.await.unwrap().unwrap(), json!(1));
    assert!(agent.heard.try_recv().is_err());
}

#[tokio::test]
async fn an_open_request_is_asked_once_and_its_lost_answer_arrives_once() {
    let (mut wire, mut agent, rpc, mut incoming) = connect().await;
    for id in ["open", "answered"] {
        agent
            .say(&json!({ "id": id, "method": "approve" }).to_string())
            .await;
        assert!(matches!(next(&mut incoming).await,
            Incoming::Request { id: asked, .. } if asked == id));
    }
    // One answer is lost on its way, and the other not given yet.
    wire.lose_writes(0);
    rpc.respond(json!("answered"), Ok(json!("yes"))).await;
    wire.lost("answered").await;
    wire.cut(0);

    let heard = agent.hear().await;
    assert_eq!(
        (&heard["id"], &heard["result"]),
        (&json!("answered"), &json!("yes"))
    );
    rpc.respond(json!("open"), Ok(json!("no"))).await;
    let heard = agent.hear().await;
    assert_eq!(
        (&heard["id"], &heard["result"]),
        (&json!("open"), &json!("no"))
    );
    agent.say(r#"{"method":"update","params":"after"}"#).await;
    // Neither was asked again.
    assert_eq!(said(next(&mut incoming).await), json!("after"));
    assert!(agent.heard.try_recv().is_err());
}

/// The agent asks number 17 about `what`.
async fn ask(agent: &StandIn, what: &str) {
    agent
        .say(&json!({ "id": 17, "method": "approve", "params": what }).to_string())
        .await;
}

fn is_asked(event: Incoming, what: &str) {
    assert!(
        matches!(&event, Incoming::Request { id, params, .. } if *id == 17 && *params == what),
        "expected to be asked about {what}, got {event:?}"
    );
}

/// 17 was asked about the first command, and the connection is gone.
async fn asked_then_cut() -> (Wire, StandIn, Rpc, mpsc::Receiver<Incoming>) {
    let (wire, agent, rpc, mut incoming) = connect().await;
    ask(&agent, "first").await;
    is_asked(next(&mut incoming).await, "first");
    wire.open(false);
    wire.cut(0);
    until("the holder sees it go", || {
        agent.reported("controller disconnected") == 1
    })
    .await;
    (wire, agent, rpc, incoming)
}

/// The agent withdraws 17 and asks it about the second command, and only then the holder can be
/// reached again.
async fn reuse(wire: &Wire, agent: &StandIn) {
    agent
        .say(r#"{"method":"serverRequest/resolved","params":{"requestId":17}}"#)
        .await;
    ask(agent, "second").await;
    until("the second request", || agent.journaled("second")).await;
    wire.open(true);
}

/// What the agent hears next is this request: nothing went to it before.
async fn hears_a_new_request(rpc: &Rpc, agent: &mut StandIn) {
    rpc.send("marker", None).await.unwrap();
    let heard = agent.hear().await;
    assert_eq!(heard["method"], "marker", "{heard}");
}

#[tokio::test]
async fn an_answer_given_while_the_connection_is_gone_never_reaches_another_request() {
    let (wire, mut agent, rpc, mut incoming) = asked_then_cut().await;
    rpc.respond(json!(17), Ok(json!("run the first"))).await;
    reuse(&wire, &agent).await;

    assert_eq!(said(next(&mut incoming).await), json!({ "requestId": 17 }));
    is_asked(next(&mut incoming).await, "second");
    hears_a_new_request(&rpc, &mut agent).await;
    rpc.respond(json!(17), Ok(json!("not the second"))).await;
    let heard = agent.hear().await;
    assert_eq!(heard, json!({ "id": 17, "result": "not the second" }));
    hears_a_new_request(&rpc, &mut agent).await;
    assert!(agent.heard.try_recv().is_err());
}

#[tokio::test]
async fn an_answer_given_while_the_connection_is_gone_arrives_once_if_still_asked() {
    let (wire, mut agent, rpc, mut incoming) = asked_then_cut().await;
    rpc.respond(json!(17), Ok(json!("run the first"))).await;
    agent.say(r#"{"method":"update","params":"after"}"#).await;
    until("the update", || agent.journaled("after")).await;
    wire.open(true);

    let heard = agent.hear().await;
    assert_eq!(heard, json!({ "id": 17, "result": "run the first" }));
    hears_a_new_request(&rpc, &mut agent).await;
    assert!(agent.heard.try_recv().is_err());
    // It wasn't asked again.
    assert_eq!(said(next(&mut incoming).await), json!("after"));
    assert!(incoming.try_recv().is_err());
}

/// The request the adapter is told of next, about `what`.
async fn told(incoming: &mut mpsc::Receiver<Incoming>, what: &str) -> Asked {
    match next(incoming).await {
        Incoming::Request {
            id,
            params,
            sequence,
            ..
        } if id == 17 && params == what => Asked { id, sequence },
        other => panic!("expected to be asked about {what}, got {other:?}"),
    }
}

#[tokio::test]
async fn an_answer_for_a_withdrawn_request_never_reaches_one_that_took_its_number() {
    let (_wire, mut agent, rpc, mut incoming) = connect().await;
    ask(&agent, "first").await;
    let first = told(&mut incoming, "first").await;
    agent
        .say(r#"{"method":"serverRequest/resolved","params":{"requestId":17}}"#)
        .await;
    ask(&agent, "second").await;
    assert_eq!(said(next(&mut incoming).await), json!({ "requestId": 17 }));
    let second = told(&mut incoming, "second").await;

    // The person's answer to the first was on its way as the agent withdrew it.
    rpc.answer(first, Ok(json!("run the first"))).await;
    rpc.answer(second, Ok(json!("not the second"))).await;
    let heard = agent.hear().await;
    assert_eq!(heard, json!({ "id": 17, "result": "not the second" }));
    hears_a_new_request(&rpc, &mut agent).await;
    assert!(agent.heard.try_recv().is_err());
}

#[tokio::test]
async fn a_decline_for_a_withdrawn_request_never_reaches_one_that_took_its_number() {
    let (_wire, mut agent, rpc, mut incoming) = connect().await;
    ask(&agent, "first").await;
    let first = told(&mut incoming, "first").await;
    agent
        .say(r#"{"method":"serverRequest/resolved","params":{"requestId":17}}"#)
        .await;
    ask(&agent, "second").await;
    assert_eq!(said(next(&mut incoming).await), json!({ "requestId": 17 }));
    let second = told(&mut incoming, "second").await;

    // Turned down at once, as one asked with no conversation to show it is, but only now sent.
    let declined = RpcError::new(-32601, "No session for approve.");
    rpc.answer(first, Err(declined)).await;
    rpc.answer(second, Ok(json!("run the second"))).await;
    let heard = agent.hear().await;
    assert_eq!(heard, json!({ "id": 17, "result": "run the second" }));
    hears_a_new_request(&rpc, &mut agent).await;
    assert!(agent.heard.try_recv().is_err());
}

#[tokio::test]
async fn what_is_written_last_reaches_the_holder_though_nothing_reads_the_agent_any_more() {
    let (wire, agent) = Wire::start().await;
    let agent = Arc::new(agent);
    let controller = wire
        .holders
        .adopt(&agent.record(), Replay::Idle)
        .await
        .unwrap();
    let process = AgentProcess::capture(&controller.welcome);
    let (frames, output) = mpsc::channel(1);
    let (writes, written) = mpsc::channel(8);
    start(controller, process, frames, written, Dialect::Claude);
    let mut input = Writer::new(writes);
    // The agent keeps printing, and what read it stops, as a stop that outwaited it does.
    let printing = tokio::spawn({
        let agent = agent.clone();
        async move {
            let mut n = 0;
            loop {
                agent.say(&json!({ "n": n }).to_string()).await;
                n += 1;
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        }
    });
    until("its output backs up", || agent.journaled(r#""n":5"#)).await;
    drop(output);
    tokio::time::sleep(Duration::from_millis(100)).await;

    let _ = input.signal("SIGKILL").await;
    let _ = input.bye().await;
    drop(input);
    until("the stop reached the holder", || {
        agent.reported("controller signalled child") == 1
    })
    .await;
    printing.abort();
}

#[tokio::test]
async fn a_number_reused_before_its_answer_came_ends_the_connection() {
    let (wire, mut agent, rpc, mut incoming) = asked_then_cut().await;
    reuse(&wire, &agent).await;
    assert_eq!(said(next(&mut incoming).await), json!({ "requestId": 17 }));
    is_lost(&mut incoming).await;
    rpc.respond(json!(17), Ok(json!("run the first"))).await;
    assert!(agent.heard.try_recv().is_err());
    assert!(!rpc.confirmed_gone());
}

#[tokio::test]
async fn connections_that_bring_nothing_are_not_made_without_end() {
    let (wire, _agent, _rpc, mut incoming) = connect().await;
    let started = std::time::Instant::now();
    let cuts = async {
        loop {
            wire.cut(wire.connected() - 1);
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::select! {
        () = is_lost(&mut incoming) => {}
        () = cuts => {}
    }
    assert!(started.elapsed() < WITHIN * 2);
    assert!(wire.connected() > 2, "it did try again");
}

#[tokio::test]
async fn a_prompt_that_may_not_have_arrived_is_never_sent_again() {
    let (mut wire, mut agent, rpc, mut incoming) = connect().await;
    wire.lose_writes(0);
    let asking = tokio::spawn({
        let rpc = rpc.clone();
        async move { rpc.request("turn/start", None, None).await }
    });
    wire.lost("turn/start").await;
    wire.cut(0);
    is_lost(&mut incoming).await;
    assert!(matches!(asking.await.unwrap(), Err(Failure::Closed(_))));
    assert!(agent.heard.try_recv().is_err());
    assert_eq!(wire.connected(), 1, "it never attached with that uncertain");
    assert!(
        !rpc.confirmed_gone(),
        "the agent is still running: no second one may start"
    );
}

#[tokio::test]
async fn a_holder_that_cannot_be_reached_is_given_up_in_time() {
    let (wire, agent, rpc, mut incoming) = connect().await;
    wire.open(false);
    wire.cut(0);
    let started = std::time::Instant::now();
    is_lost(&mut incoming).await;
    assert!(started.elapsed() < WITHIN * 2);
    wire.open(true);
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(agent.reported("controller attached"), 1);
    assert!(!rpc.confirmed_gone());
}

#[tokio::test]
async fn an_agent_a_newer_controller_took_is_left_to_it() {
    let (wire, mut agent, rpc, mut incoming) = connect().await;
    // It never hears that it was fenced: only that its connection went.
    wire.lose_output(0);
    let mut successor = wire
        .holders
        .adopt(&agent.record(), Replay::Idle)
        .await
        .unwrap();
    is_lost(&mut incoming).await;
    // Nor does it take the agent once the newer controller's own connection is gone.
    wire.cut(1);
    assert!(successor.output.next().await.is_err());
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(agent.record().generation, 2);
    assert_eq!(agent.reported("controller attached"), 2);
    rpc.notify("late", None).await;
    assert!(agent.heard.try_recv().is_err());
    let next = wire
        .holders
        .adopt(&agent.record(), Replay::Idle)
        .await
        .unwrap();
    assert_eq!(next.welcome.generation, 3);
}

#[tokio::test]
async fn the_holder_itself_refuses_a_claim_a_newer_one_replaced() {
    let (wire, agent) = Wire::start().await;
    let first = wire
        .holders
        .adopt(&agent.record(), Replay::Idle)
        .await
        .unwrap();
    // Even with its own claim, not while a controller is attached...
    assert!(first.attachment.resume(0).await.is_err());
    let second = wire
        .holders
        .adopt(&agent.record(), Replay::Idle)
        .await
        .unwrap();
    drop(second);
    until("the holder is free", || {
        agent.reported("controller disconnected") == 1
    })
    .await;
    // ...and never after another one claimed it, though nobody is attached.
    assert!(first.attachment.resume(0).await.is_err());
    assert_eq!(agent.reported("controller attached"), 2);
}

#[tokio::test]
async fn another_process_in_the_record_is_never_taken_for_its_holder() {
    let (wire, agent, _rpc, mut incoming) = connect().await;
    wire.open(false);
    wire.cut(0);
    let other = std::os::unix::process::parent_id();
    let other = kuvo_os::process::ProcessIdentity::read(other)
        .unwrap()
        .unwrap();
    agent.record_held_by(other);
    wire.open(true);
    is_lost(&mut incoming).await;
    assert_eq!(agent.reported("controller attached"), 1);
}

#[tokio::test]
async fn another_holder_at_the_same_address_is_never_taken_for_it() {
    let (wire, _agent, _rpc, mut incoming) = connect().await;
    let (folder, at) = (wire.folder.join("other"), wire.folder.join("other-socket"));
    let mut other = StandIn::start(
        &folder,
        &at,
        "a different holder's key",
        crate::hold::HoldKind::JsonRpc,
    )
    .await;
    wire.lead_to(&at);
    wire.cut(0);
    is_lost(&mut incoming).await;
    assert!(wire.connected() > 1, "it did try");
    assert_eq!(other.reported("controller attached"), 0);
    assert!(other.heard.try_recv().is_err());
}

#[tokio::test]
async fn an_agent_asked_to_stop_is_not_taken_up_again() {
    let (wire, agent, _rpc, mut incoming) = connect().await;
    wire.open(false);
    wire.cut(0);
    agent.ask_to_stop();
    wire.open(true);
    is_lost(&mut incoming).await;
    assert_eq!(agent.reported("controller attached"), 1);
}

#[tokio::test]
async fn a_stop_lost_with_its_connection_still_reaches_the_agent() {
    let (mut wire, agent, rpc, _incoming) = connect().await;
    wire.lose_writes(0);
    rpc.stop().await;
    wire.lost("SIGTERM").await;
    wire.cut(0);
    until("the stop", || {
        agent.reported("controller signalled child") == 1
    })
    .await;
}

#[tokio::test]
async fn an_agent_prepared_for_the_next_resident_is_left_for_it() {
    let (wire, mut agent, rpc, mut incoming) = connect().await;
    prompt(&rpc, &mut agent).await;
    assert!(rpc.prepare(0).await);
    wire.cut(0);
    is_lost(&mut incoming).await;
    assert_eq!(agent.reported("controller attached"), 1);
    assert_eq!(agent.record().generation, 1);
}

/// A resident that leaves just after a turn ended: the next one reads the holder's record at once.
#[tokio::test]
async fn an_ended_turn_is_kept_as_ended_before_an_idle_agent_is_left() {
    let (_wire, mut agent, rpc, _incoming) = connect().await;
    prompt(&rpc, &mut agent).await;
    for turn in 0..50 {
        rpc.note(Metadata::from_iter([("turns".into(), json!({ "native": { "request": turn } }))])).await;
        rpc.note(Metadata::from_iter([("turns".into(), json!({}))])).await;
        rpc.prepare_idle().await;
        assert_eq!(agent.record().meta["turns"], json!({}), "{turn}");
    }
}

#[tokio::test]
async fn looking_for_the_holder_never_holds_up_a_handover() {
    let (wire, mut agent, rpc, mut incoming) = connect().await;
    prompt(&rpc, &mut agent).await;
    wire.open(false);
    wire.cut(0);
    until("the holder sees it go", || {
        agent.reported("controller disconnected") == 1
    })
    .await;
    let started = std::time::Instant::now();
    assert!(!rpc.prepare(0).await);
    assert!(started.elapsed() < Duration::from_secs(2));
    is_lost(&mut incoming).await;
    // The next resident takes it up from the holder's record, as after any lost connection.
    wire.open(true);
    let next = wire
        .holders
        .adopt(&agent.record(), Replay::Recover(0))
        .await
        .unwrap();
    assert_eq!(next.welcome.generation, 2);
    assert!(next.welcome.meta["turns"]["native"]["request"].is_u64());
}

#[tokio::test]
async fn a_second_loss_is_taken_up_like_the_first() {
    let (mut wire, mut agent, rpc, mut incoming) = connect().await;
    let id = prompt(&rpc, &mut agent).await;
    for n in 0..3 {
        // (What the last note said is lost with the connection, and noted again.)
        wire.lose_everything(wire.connected() - 1);
        let noted = json!({ "session": "ses_held", "from": 0, "request": id, "step": n });
        rpc.note(turns(noted.clone())).await;
        wire.lost("\"step\"").await;
        wire.cut(wire.connected() - 1);
        agent
            .say(&json!({ "method": "update", "params": n }).to_string())
            .await;
        assert_eq!(said(next(&mut incoming).await), json!(n));
        until("the note", || {
            agent.record().meta["turns"]["native"] == noted
        })
        .await;
    }
    assert!(agent.heard.try_recv().is_err());
    assert!(!rpc.is_closed());
}

fn line(sent: &mut Sent, message: Value) {
    sent.queue(Write::Line(message.to_string()));
    sent.wrote();
}

fn note(sent: &mut Sent, value: Value) -> Metadata {
    let meta = turns(value);
    sent.queue(Write::Note(meta.clone()));
    sent.wrote();
    meta
}

#[test]
fn only_an_answer_or_a_value_never_noted_before_shows_a_request_arrived() {
    let mut sent = Sent::new(&Metadata::new(), 4, Dialect::JsonRpc);
    let first = note(&mut sent, json!("a"));
    line(&mut sent, json!({ "id": 1, "method": "turn/start" }));
    assert_eq!(sent.certain(&first), None, "noted before the request");
    let again = note(&mut sent, json!("a"));
    assert_eq!(sent.certain(&again), None, "the same as before it");
    let after = note(&mut sent, json!("b"));
    assert_eq!(sent.certain(&after), Some(4));

    line(&mut sent, json!({ "id": 2, "method": "turn/steer" }));
    line(&mut sent, json!({ "method": "session/cancel" }));
    assert_eq!(sent.certain(&after), None);
    assert!(sent.heard(5, r#"{"id":2,"result":{}}"#, false));
    assert_eq!(sent.certain(&after), None, "the cancel went after it");
    line(&mut sent, json!({ "id": 3, "method": "read" }));
    assert!(sent.heard(6, r#"{"id":3,"error":{"code":1}}"#, false));
    assert_eq!(sent.certain(&after), Some(6));
}

#[test]
fn an_answer_never_goes_to_a_later_request_with_the_same_number() {
    let mut sent = Sent::new(&Metadata::new(), 0, Dialect::JsonRpc);
    let ask = r#"{"id":17,"method":"approve"}"#;
    assert!(sent.heard(1, ask, false));
    line(&mut sent, json!({ "id": 17, "result": "allow" }));
    assert!(sent.heard(2, ask, false));
    sent.resumed(&Metadata::new(), 2);
    assert!(!sent.heard(2, ask, true), "it was asked already");
    assert!(sent.waiting.is_empty(), "the answer was to the one before");

    line(&mut sent, json!({ "id": 17, "result": "deny" }));
    sent.resumed(&Metadata::new(), 2);
    assert!(!sent.heard(2, ask, true));
    assert_eq!(sent.waiting, [answer(2, "deny")]);
}

/// The answer `what` to number 17, asked on line `asked` as `{"id":17,"method":"approve"}`.
fn answer(asked: u64, what: &str) -> (Source, Write) {
    let line = json!({ "id": 17, "result": what }).to_string();
    let digest = Some(crate::hold::line_digest(r#"{"id":17,"method":"approve"}"#));
    (Source::Answer { asked, digest }, Write::Line(line))
}

/// A tracker that heard 17 asked on line 1.
fn asked() -> (Sent, &'static str) {
    let ask = r#"{"id":17,"method":"approve"}"#;
    let mut sent = Sent::new(&Metadata::new(), 0, Dialect::JsonRpc);
    assert!(sent.heard(1, ask, false));
    (sent, ask)
}

#[test]
fn a_waiting_answer_goes_only_once_its_own_request_is_known_to_be_open() {
    // Withdrawn meanwhile, and its number given to another.
    let (mut sent, ask) = asked();
    sent.queue(answer(1, "allow").1);
    sent.resumed(&Metadata::new(), 3);
    assert!(sent.waiting.is_empty());
    assert!(sent.heard(3, ask, false), "it's a new request");
    assert!(sent.waiting.is_empty());
    sent.queue(answer(3, "deny").1);
    assert_eq!(sent.waiting, [answer(3, "deny")]);

    // Still open, also when the next connection is lost before the holder says so.
    let (mut sent, ask) = asked();
    sent.queue(answer(1, "allow").1);
    sent.resumed(&Metadata::new(), 3);
    let after = note(&mut sent, json!("after"));
    assert_eq!(sent.certain(&after), Some(1));
    sent.resumed(&after, 3);
    assert!(!sent.heard(1, ask, true));
    assert_eq!(sent.waiting, [answer(1, "allow")]);
    sent.wrote();
    assert!(sent.waiting.is_empty());
}

#[test]
fn an_answer_given_as_the_holder_catches_up_waits_for_the_same_proof() {
    let (mut sent, ask) = asked();
    sent.resumed(&Metadata::new(), 3);
    sent.queue(answer(1, "allow").1);
    assert!(sent.waiting.is_empty());
    assert!(sent.heard(3, ask, false));
    assert!(sent.waiting.is_empty(), "that's another request");

    // Given before the holder lists its request as open, or after.
    for early in [true, false] {
        let (mut sent, ask) = asked();
        sent.resumed(&Metadata::new(), 3);
        if early {
            sent.queue(answer(1, "allow").1);
            assert!(sent.waiting.is_empty());
        }
        assert!(!sent.heard(1, ask, true));
        if !early {
            sent.queue(answer(1, "allow").1);
        }
        assert_eq!(sent.waiting, [answer(1, "allow")]);
    }
}

#[test]
fn only_answers_are_held_back() {
    let (mut sent, _) = asked();
    // (The second answer to one request is for none that's known.)
    sent.queue(answer(1, "allow").1);
    sent.queue(answer(1, "allow").1);
    let others = [
        Write::Line(json!({ "id": 1, "method": "turn/interrupt" }).to_string()),
        Write::Line(json!({ "method": "session/cancel" }).to_string()),
        Write::Signal("SIGTERM".into()),
    ];
    for write in &others {
        sent.queue(write.clone());
    }
    sent.resumed(&Metadata::new(), 3);
    let others = others.map(|write| (Source::Adapter, write));
    assert_eq!(sent.waiting, others);
    sent.queue(answer(1, "allow").1);
    assert_eq!(sent.waiting, others);
}

#[test]
fn a_number_given_to_another_request_before_its_answer_came_is_in_doubt() {
    let (mut sent, ask) = asked();
    assert!(sent.heard(2, ask, false), "heard as it was said");
    assert!(!sent.doubtful);
    sent.resumed(&Metadata::new(), 4);
    assert!(!sent.heard(4, ask, false));
    assert!(sent.doubtful);
}

#[test]
fn with_too_much_to_track_only_a_new_answer_makes_it_certain_again() {
    let mut sent = Sent::new(&Metadata::new(), 0, Dialect::JsonRpc);
    for _ in 0..=TRACKED {
        line(&mut sent, json!({ "method": "told" }));
    }
    let after = note(&mut sent, json!("after"));
    assert_eq!(sent.certain(&after), None);
    line(&mut sent, json!({ "id": 1, "method": "read" }));
    assert!(sent.heard(1, r#"{"id":1,"result":null}"#, false));
    assert_eq!(sent.certain(&after), Some(1));
}

fn control(id: &str, subtype: &str) -> String {
    json!({ "type": "control_request", "request_id": id, "request": { "subtype": subtype } })
        .to_string()
}

fn allowed(id: &str) -> String {
    json!({ "type": "control_response",
        "response": { "subtype": "success", "request_id": id, "response": { "behavior": "allow" } } })
    .to_string()
}

#[test]
fn a_late_listing_after_two_drops_cannot_discard_a_newer_answer() {
    let mut sent = Sent::new(&Metadata::new(), 0, Dialect::Claude);
    sent.resumed(&Metadata::new(), 0);
    sent.queue(Write::Line(control("first", "initialize")));
    sent.wrote();
    assert!(sent.heard(1, &control("a", "can_use_tool"), false));
    let meta = note(&mut sent, json!("received"));
    assert_eq!(sent.certain(&meta), Some(1));
    sent.resumed(&meta, 1);
    sent.queue(Write::Line(allowed("a")));
    sent.queue(Write::Line(control("second", "initialize")));
    sent.wrote();
    let listing = |id: &str, requests: Value| {
        json!({"type":"control_response",
        "response":{"subtype":"success","request_id":id,
            "pending_permission_requests":requests}})
        .to_string()
    };
    assert!(sent.heard(2, &listing("first", json!([])), false));
    assert!(sent.waiting.is_empty());
    assert!(sent.heard(3, &listing("second", json!([{"request_id":"a"}])), false));
    assert_eq!(sent.waiting.len(), 1);
    assert_eq!(sent.waiting[0].1, Write::Line(allowed("a")));
}

#[test]
fn claude_code_listing_what_it_asks_sends_a_lost_answer_again_and_no_other() {
    let mut sent = Sent::new(&Metadata::new(), 0, Dialect::Claude);
    assert!(sent.heard(1, &control("a", "can_use_tool"), false));
    assert!(sent.heard(2, &control("b", "can_use_tool"), false));
    sent.queue(Write::Line(allowed("a")));
    sent.wrote();
    sent.queue(Write::Line(allowed("b")));
    sent.wrote();
    sent.resumed(&Metadata::new(), 2);
    assert!(sent.waiting.is_empty());

    sent.queue(Write::Line(control("init", "initialize")));
    sent.wrote();
    // It got a's answer, never b's, and asked c while nothing was connected.
    let listing = json!({ "type": "control_response", "response": { "subtype": "success",
        "request_id": "init", "response": {},
        "pending_permission_requests": [
            { "type": "control_request", "request_id": "b", "request": { "subtype": "can_use_tool" } },
            { "type": "control_request", "request_id": "c", "request": { "subtype": "can_use_tool" } },
        ] } });
    assert!(sent.heard(3, &listing.to_string(), false));
    let b = Source::Answer {
        asked: 2,
        digest: Some(crate::hold::line_digest(&control("b", "can_use_tool"))),
    };
    assert_eq!(sent.waiting, [(b, Write::Line(allowed("b")))]);
    sent.wrote();
    sent.queue(Write::Line(allowed("c")));
    let c = Source::Answer {
        asked: 3,
        digest: None,
    };
    assert_eq!(sent.waiting, [(c, Write::Line(allowed("c")))]);
    // An answer to anything else, once it's listed, never goes over another connection.
    sent.wrote();
    sent.queue(Write::Line(allowed("a")));
    assert_eq!(sent.waiting.len(), 0);
}

#[test]
fn an_answer_given_after_claude_code_was_asked_what_it_asks_is_not_sent_twice() {
    let mut sent = Sent::new(&Metadata::new(), 0, Dialect::Claude);
    assert!(sent.heard(1, &control("a", "can_use_tool"), false));
    sent.queue(Write::Line(control("init", "initialize")));
    sent.wrote();
    sent.queue(Write::Line(allowed("a")));
    sent.wrote();
    let listing = json!({ "type": "control_response", "response": { "subtype": "success",
        "request_id": "init", "response": {},
        "pending_permission_requests": [{ "type": "control_request", "request_id": "a" }] } });
    assert!(sent.heard(2, &listing.to_string(), false));
    assert!(sent.waiting.is_empty(), "its answer is on its way");
}
