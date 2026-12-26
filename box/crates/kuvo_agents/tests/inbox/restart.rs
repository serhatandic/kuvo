//! A resident went away in the middle of a turn. Only a conversation with
//! something waiting needs its turn closed now.
use super::*;

#[tokio::test]
async fn a_handed_over_line_waits_for_an_open_question_and_for_usage_clearance() {
    let mut case = Case::new().await;
    let id = case.create("ses_handover");
    case.with(|script| script.mode = Mode::Works);
    case.send(&id, "Work", Delivery::Queue).await;
    until("the original turn", || case.runs().len() == 1).await;
    let next = case.send(&id, "Next", Delivery::Queue).await;
    let handover = case.hands_over().await;
    assert!(handover.sessions.is_empty());
    case.store = SessionStore::new(case.root.join("agents/sessions"));
    case.with(|script| script.mode = Mode::Replies);
    let update = Update { handover: Some(handover), ..Default::default() };
    let (runs, start) = prepare_after(&case.root, &case.store, &case.script, AgentKind::Codex, update).await;
    let (cap, mut checks) = mpsc::unbounded_channel();
    runs.use_line_gate(Arc::new(move |id| cap.send(id.to_owned()).is_ok()));
    let (open, asks) = tokio::sync::watch::channel(Arc::new(vec![(id.clone(), "request".into())]));
    start(runs.notice_requests().with_more(asks));
    let _before = std::mem::replace(&mut case.runs, runs);
    case.events = case.runs.events();
    assert_eq!(case.inbox(&id).await[0].id, next);
    assert!(checks.is_empty());
    open.send(Arc::new(Vec::new())).unwrap();
    assert_eq!(answered(checks.recv()).await, Some(id.clone()));
    assert!(case.runs.go_on(&id, false).await.unwrap());
    assert_eq!(case.inbox(&id).await[0].id, next);
    assert_eq!(case.runs(), ["Work"]);
}

#[tokio::test]
async fn restart_follows_only_an_unheld_line_once_its_question_is_answered() {
    let mut case = Case::new().await;
    // Finish the first startup before making the conversations it will leave.
    case.runs.inbox("ses_missing").await.unwrap();
    let sessions = case.root.join("agents/sessions");
    let folder = |id: &str| sessions.join(id);
    let unfinished = |id: &str| {
        case.create(id);
        std::fs::write(folder(id).join("messages.json"), br#"[{"type":"user","id":"msg_work","text":"Work","time":{"created":1}}]"#).unwrap();
    };
    for i in 0..300 {
        unfinished(&format!("ses_quiet{i}"));
    }
    let asking = "ses_asking";
    let limited = "ses_limited";
    for id in [asking, limited] {
        unfinished(id);
        case.store.edit_line(id, |line| {
            line.inputs.push(Input::new("msg_next".into(), "Next".into(), vec![], Delivery::Queue));
            ((), true)
        }).await.unwrap().unwrap();
    }
    queue::save(&case.root, limited, json!({"paused":true,"held":["msg_next"],"heldBy":"limit"})).await;
    let (runs, start) = prepare_after(&case.root, &case.store, &case.script, AgentKind::Codex, Update::default()).await;
    let (cap, mut checks) = mpsc::unbounded_channel();
    runs.use_line_gate(Arc::new(move |id| cap.send(id.to_owned()).is_ok()));
    let (open, asks) = tokio::sync::watch::channel(Arc::new(vec![(asking.into(), "request".into())]));
    start(runs.notice_requests().with_more(asks));
    case.runs = runs;
    case.events = case.runs.events();
    // An actor reply means recovery has had its turn. An ask must keep the
    // message out of even the usage check, and a paused line stays paused.
    for id in [asking, limited] {
        assert_eq!(case.inbox(id).await[0].id, "msg_next");
    }
    assert!(checks.is_empty());
    assert!(case.runs().is_empty());
    open.send(Arc::new(Vec::new())).unwrap();
    assert_eq!(answered(checks.recv()).await.as_deref(), Some(asking));
    assert!(case.runs.go_on(asking, true).await.unwrap());
    case.settled(asking, 2).await;
    assert_eq!(case.runs(), ["Next"]);
    assert!(checks.is_empty());
    assert_eq!(case.inbox(limited).await[0].id, "msg_next");
    for i in 0..300 {
        assert!(!folder(&format!("ses_quiet{i}")).join("messages-v1.sqlite").exists());
    }
}
