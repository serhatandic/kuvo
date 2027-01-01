use kuvo_agents::{
    live_asks::{AskKey, LiveAsks, Reply},
    runtime::AdapterCall,
    session::{
        Answer, AskSink, Decision, Delivery, EventEnvelope, PermissionAsk, Position, Preflight,
        QuestionAsk, TurnEvent, TurnSink,
    },
    session_store::SessionStore,
    turn_sink::{ResidentSink, TurnPolicy},
};
use std::{io::ErrorKind, sync::Arc, time::Duration};

fn permission(id: &str) -> PermissionAsk {
    PermissionAsk {
        id: id.into(),
        tool_call_id: Some("call_tool".into()),
        action: "edit".into(),
        resources: vec!["notes.txt".into()],
        save: Vec::new(),
        message: None,
        metadata: Default::default(),
        already_weighed: false,
        unclassified: false,
    }
}

#[tokio::test]
async fn cancellation_and_answers_belong_to_the_turn_that_asked() {
    let asks = LiveAsks::start();
    let first = Arc::new(asks.for_turn("ses_first".into(), "turn_1".into()));
    let second = Arc::new(asks.for_turn("ses_second".into(), "turn_2".into()));
    let mut pending = asks.pending();
    let first_reply = {
        let first = first.clone();
        tokio::spawn(async move { first.permission(permission("same_id")).await })
    };
    let second_reply = {
        let second = second.clone();
        tokio::spawn(async move { second.permission(permission("same_id")).await })
    };
    tokio::time::timeout(
        Duration::from_secs(1),
        pending.wait_for(|asks| asks.len() == 2),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(
        second
            .permission(permission("same_id"))
            .await
            .unwrap_err()
            .kind(),
        ErrorKind::AlreadyExists
    );
    first.cancel("same_id").await.unwrap();
    assert_eq!(first_reply.await.unwrap().unwrap(), Decision::Reject);
    assert!(!second_reply.is_finished());
    let key = AskKey {
        session: "ses_second".into(),
        turn: "turn_2".into(),
        id: "same_id".into(),
    };
    asks.reply(key.clone(), Reply::Permission(Decision::Once.into()))
        .await
        .unwrap();
    assert_eq!(second_reply.await.unwrap().unwrap(), Decision::Once);
    assert!(pending.borrow().is_empty());
    assert_eq!(
        asks.reply(key, Reply::Permission(Decision::Always.into()))
            .await
            .unwrap_err()
            .kind(),
        ErrorKind::NotFound
    );
}

#[tokio::test]
async fn ending_a_turn_withdraws_its_asks_and_rejects_late_asks() {
    let asks = LiveAsks::start();
    let turn = Arc::new(asks.for_turn("ses_one".into(), "turn_1".into()));
    let mut pending = asks.pending();
    let reply = {
        let turn = turn.clone();
        tokio::spawn(async move {
            turn.question(QuestionAsk {
                id: "question".into(),
                title: "Where to go next?".into(),
                fields: Vec::new(),
                tool_call_id: None,
                metadata: Default::default(),
            })
            .await
        })
    };
    tokio::time::timeout(
        Duration::from_secs(1),
        pending.wait_for(|asks| !asks.is_empty()),
    )
    .await
    .unwrap()
    .unwrap();
    turn.end().await.unwrap();
    assert!(matches!(
        reply.await.unwrap().unwrap(),
        Answer::Dismissed { reason: None }
    ));
    assert!(pending.borrow().is_empty());
    assert_eq!(
        turn.permission(permission("arrived_late")).await.unwrap(),
        Decision::Reject
    );
    assert!(pending.borrow().is_empty());
}

#[tokio::test]
async fn the_turn_sink_waits_for_a_checkpoint_and_saves_the_native_conversation() {
    struct Policy;
    impl TurnPolicy for Policy {
        fn preflight(&self, _ask: PermissionAsk, _: bool) -> AdapterCall<'_, Preflight> {
            Box::pin(async { Ok(Preflight::Ask) })
        }

        fn permission(&self, _ask: &PermissionAsk) -> AdapterCall<'_, Option<Decision>> {
            Box::pin(async { Ok(None) })
        }
    }

    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("ses_saved");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(
        folder.join("session.json"),
        br#"{"id":"ses_saved","location":{"directory":"root"}}"#,
    )
    .unwrap();
    let store = SessionStore::new(temp.path().to_path_buf());
    let asks = LiveAsks::start();
    let (sink, mut writes) = ResidentSink::channel(
        "ses_saved".into(),
        "codex-cli".into(),
        store.clone(),
        None,
        asks.for_turn("ses_saved".into(), "turn_1".into()),
        None,
        None,
        Arc::new(Policy),
    );
    let mut pending = asks.pending();
    let reporting = {
        let sink = sink.clone();
        tokio::spawn(async move {
            sink.event(EventEnvelope {
                position: Some(Position {
                    sequence: 7,
                    ordinal: 0,
                }),
                delivery: Delivery::Replay,
                event: TurnEvent::Notice("I was already working".into()),
            })
            .await
            .unwrap();
            sink.save_state(
                serde_json::from_value(serde_json::json!({"nativeID":"saved"})).unwrap(),
            )
            .await
            .unwrap();
            sink.permission(permission("read_or_write")).await.unwrap()
        })
    };
    let event = tokio::time::timeout(Duration::from_secs(1), writes.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(event.event.position.unwrap().sequence, 7);
    assert!(!reporting.is_finished());
    assert!(pending.borrow().is_empty());
    event.finish(Ok(()));

    tokio::time::timeout(
        Duration::from_secs(1),
        pending.wait_for(|asks| asks.len() == 1),
    )
    .await
    .unwrap()
    .unwrap();
    let context = store
        .context("ses_saved", "codex-cli")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(context.state["nativeID"], "saved");
    let ask = pending.borrow().keys().next().unwrap().clone();
    asks.reply(ask, Reply::Permission(Decision::Once.into()))
        .await
        .unwrap();
    assert_eq!(reporting.await.unwrap(), Decision::Once);
    sink.retire().await.unwrap();
    assert_eq!(
        sink.preflight(permission("late"), true).await.unwrap(),
        Preflight::Deny
    );
}

// Real resident ask books reading the same conversation, without a holder (the
// process-level holder scenarios exercise the native transport separately).
#[tokio::test]
async fn a_saved_permission_is_not_an_approval_for_a_different_turn() {
    let temp = tempfile::tempdir().unwrap();
    let session = "ses_one";
    let folder = temp.path().join(session);
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("session.json"), b"{}").unwrap();
    let first = LiveAsks::start_with(Some(temp.path().into()));
    let turn = first.for_turn(session.into(), "turn_1".into());
    let mut pending = first.pending();
    let waiting = tokio::spawn(async move { turn.permission(permission("same_id")).await });
    let key = pending
        .wait_for(|asks| !asks.is_empty())
        .await
        .unwrap()
        .keys()
        .next()
        .unwrap()
        .clone();
    first
        .reply(key.clone(), Reply::Permission(Decision::Once.into()))
        .await
        .unwrap();
    assert_eq!(waiting.await.unwrap().unwrap(), Decision::Once);

    let next = LiveAsks::start_with(Some(temp.path().into()));
    let recovered = next.for_turn(session.into(), "turn_1".into());
    assert_eq!(
        tokio::time::timeout(
            Duration::from_secs(1),
            recovered.permission(permission("same_id"))
        )
        .await
        .unwrap()
        .unwrap(),
        Decision::Once
    );
    assert!(next.pending().borrow().is_empty());
    let other = next.for_turn(session.into(), "turn_2".into());
    let mut pending = next.pending();
    let waiting = tokio::spawn(async move { other.permission(permission("same_id")).await });
    let other_key = pending
        .wait_for(|asks| !asks.is_empty())
        .await
        .unwrap()
        .keys()
        .next()
        .unwrap()
        .clone();
    assert_ne!(key, other_key);
    next.reply(other_key, Reply::Permission(Decision::Reject.into()))
        .await
        .unwrap();
    assert_eq!(waiting.await.unwrap().unwrap(), Decision::Reject);
}

#[tokio::test]
async fn a_future_answer_format_is_kept_and_cannot_be_overwritten() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("ses_one");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("session.json"), b"{}").unwrap();
    let asks = LiveAsks::start_with(Some(temp.path().into()));
    let turn = asks.for_turn("ses_one".into(), "turn_1".into());
    let mut pending = asks.pending();
    let waiting = tokio::spawn(async move { turn.permission(permission("same_id")).await });
    let key = pending
        .wait_for(|asks| !asks.is_empty())
        .await
        .unwrap()
        .keys()
        .next()
        .unwrap()
        .clone();
    asks.reply(key, Reply::Permission(Decision::Once.into()))
        .await
        .unwrap();
    assert_eq!(waiting.await.unwrap().unwrap(), Decision::Once);
    let file = std::fs::read_dir(folder.join("ask-replies"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let future = br#"{"formatVersion":2,"reply":{"new":"unknown"}}"#;
    std::fs::write(&file, future).unwrap();
    let next = LiveAsks::start_with(Some(temp.path().into()));
    let recovered = next.for_turn("ses_one".into(), "turn_1".into());
    let mut pending = next.pending();
    let waiting = tokio::spawn(async move { recovered.permission(permission("same_id")).await });
    let key = tokio::time::timeout(
        Duration::from_secs(1),
        pending.wait_for(|asks| !asks.is_empty()),
    )
    .await
    .unwrap()
    .unwrap()
    .keys()
    .next()
    .unwrap()
    .clone();
    let error = next
        .reply(key, Reply::Permission(Decision::Reject.into()))
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidData);
    assert!(
        !waiting.is_finished(),
        "the native ask must stay available for a newer reader"
    );
    assert_eq!(std::fs::read(file).unwrap(), future);
    waiting.abort();
}

#[tokio::test]
async fn a_recovered_rejection_is_not_replaced_by_an_automatic_approval() {
    struct Policy(Option<Decision>);
    impl TurnPolicy for Policy {
        fn preflight(&self, _: PermissionAsk, _: bool) -> AdapterCall<'_, Preflight> {
            Box::pin(async { Ok(Preflight::Ask) })
        }
        fn permission(&self, _: &PermissionAsk) -> AdapterCall<'_, Option<Decision>> {
            Box::pin(async { Ok(self.0) })
        }
    }

    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("ses_one");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("session.json"), b"{}").unwrap();
    let make = |policy| {
        let store = SessionStore::new(temp.path().into());
        let asks = LiveAsks::start_with(Some(temp.path().into()));
        let (sink, events) = ResidentSink::channel(
            "ses_one".into(),
            "codex-cli".into(),
            store,
            None,
            asks.for_turn("ses_one".into(), "turn_1".into()),
            None,
            None,
            Arc::new(Policy(policy)),
        );
        (asks, sink, events)
    };
    let (first, sink, _events) = make(None);
    let mut pending = first.pending();
    let waiting = tokio::spawn(async move { sink.permission(permission("same_id")).await });
    let key = tokio::time::timeout(
        Duration::from_secs(1),
        pending.wait_for(|asks| !asks.is_empty()),
    )
    .await
    .unwrap()
    .unwrap()
    .keys()
    .next()
    .unwrap()
    .clone();
    first
        .reply(key, Reply::Permission(Decision::Reject.into()))
        .await
        .unwrap();
    assert_eq!(waiting.await.unwrap().unwrap(), Decision::Reject);

    let (next, sink, _events) = make(Some(Decision::Once));
    assert_eq!(
        sink.permission(permission("same_id")).await.unwrap(),
        Decision::Reject
    );
    assert!(next.pending().borrow().is_empty());
}

#[tokio::test]
async fn an_answer_is_not_confirmed_until_its_record_can_be_saved() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("ses_one");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("session.json"), b"{}").unwrap();
    // An existing non-directory at the answer store makes publication fail,
    // even when the test runs as a user who can bypass ordinary mode bits.
    let blocked = folder.join("ask-replies");
    std::fs::write(&blocked, b"blocked").unwrap();
    let asks = LiveAsks::start_with(Some(temp.path().into()));
    let turn = asks.for_turn("ses_one".into(), "turn_1".into());
    let mut pending = asks.pending();
    let waiting = tokio::spawn(async move { turn.permission(permission("same_id")).await });
    let key = tokio::time::timeout(
        Duration::from_secs(1),
        pending.wait_for(|asks| !asks.is_empty()),
    )
    .await
    .unwrap()
    .unwrap()
    .keys()
    .next()
    .unwrap()
    .clone();
    assert!(
        asks.reply(key.clone(), Reply::Permission(Decision::Once.into()))
            .await
            .is_err()
    );
    assert!(pending.borrow().contains_key(&key));
    assert!(!waiting.is_finished());
    std::fs::remove_file(blocked).unwrap();
    asks.reply(key, Reply::Permission(Decision::Once.into()))
        .await
        .unwrap();
    assert_eq!(waiting.await.unwrap().unwrap(), Decision::Once);
}

#[tokio::test]
async fn posted_questions_survive_turn_end_and_restart_until_answered() {
    let temp = tempfile::tempdir().unwrap();
    let session = "ses_one";
    let folder = temp.path().join(session);
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("session.json"), b"{}").unwrap();
    let start = || LiveAsks::start_with(Some(temp.path().into()));
    let first = start();
    let turn = first.for_turn(session.into(), "turn_one".into());
    let question = QuestionAsk {
        id: "call_one".into(),
        title: "Build?".into(),
        fields: vec![],
        tool_call_id: Some("tool_one".into()),
        metadata: Default::default(),
    };
    turn.post_question(question.clone()).await.unwrap();
    turn.end().await.unwrap();
    let key = first.pending().borrow().keys().next().unwrap().clone();
    let next = start();
    assert_eq!(key.id, "call_one");
    next.restored().await.unwrap();
    assert!(next.pending().borrow().contains_key(&key));
    next.reply(key.clone(), Reply::Question(Answer::Queued {
        message: key.posted_message(),
        dismissed: false,
    })).await.unwrap();
    let last = start();
    last.for_turn(session.into(), "turn_one".into()).post_question(question).await.unwrap();
    assert!(last.pending().borrow().is_empty());
}

#[tokio::test]
async fn explicit_withdraw_after_post() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("ses_one");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("session.json"), b"{}").unwrap();
    let start = || LiveAsks::start_with(Some(temp.path().into()));
    let first = start();
    let turn = first.for_turn("ses_one".into(), "turn_a".into());
    turn.post_question(QuestionAsk {
        id: "q".into(),
        title: "Where?".into(),
        fields: vec![],
        tool_call_id: None,
        metadata: Default::default(),
    })
    .await
    .unwrap();
    assert_eq!(first.pending().borrow().len(), 1);
    turn.cancel("q").await.unwrap();
    let next = start();
    next.restored().await.unwrap();
    assert_eq!(
        (
            first.pending().borrow().len(),
            next.pending().borrow().len()
        ),
        (0, 0)
    );
}

#[tokio::test]
async fn withdrawal_neither_decides_a_permission_nor_outlives_an_approval() {
    for answer_first in [false, true] {
        let book = LiveAsks::start();
        let mut pending = book.pending();
        let mut ended = book.ended();
        let turn = book.for_turn("ses_first".into(), "turn_a".into());
        let waiting = tokio::spawn(async move { turn.permission(permission("edit")).await });
        let key = pending.wait_for(|asks| !asks.is_empty()).await.unwrap().keys().next().unwrap().clone();
        let id = book.open_for("ses_first")[0].0.clone();
        let allow = book.reply(key, Reply::Permission(Decision::Always.into()));
        let withdraw = book.withdraw("ses_first", &id);
        if answer_first {
            allow.await.unwrap();
            assert!(withdraw.await.is_err());
            assert_eq!(waiting.await.unwrap().unwrap(), Decision::Always);
        } else {
            withdraw.await.unwrap();
            assert_eq!(allow.await.unwrap_err().kind(), ErrorKind::NotFound);
            assert_eq!(waiting.await.unwrap().unwrap_err().kind(), ErrorKind::Interrupted);
        }
        assert_eq!(ended.recv().await.unwrap().reply.is_some(), answer_first);
        assert!(pending.borrow().is_empty());
    }
}

#[tokio::test]
async fn a_withdrawn_permission_still_interrupts_a_replayed_request() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("ses_one");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("session.json"), b"{}").unwrap();
    let start = || LiveAsks::start_with(Some(temp.path().into()));
    let ask = |book: &LiveAsks| {
        let turn = book.for_turn("ses_one".into(), "turn_a".into());
        tokio::spawn(async move { turn.permission(permission("edit")).await })
    };
    let book = start();
    let mut pending = book.pending();
    let first = ask(&book);
    pending.wait_for(|asks| !asks.is_empty()).await.unwrap();
    book.withdraw("ses_one", &book.open_for("ses_one")[0].0).await.unwrap();
    assert_eq!(first.await.unwrap().unwrap_err().kind(), ErrorKind::Interrupted);
    let again = start();
    let mut cards = again.pending();
    let result = tokio::select! {
        result = ask(&again) => result.unwrap(),
        _ = cards.wait_for(|asks| !asks.is_empty()) => panic!("the permission came back"),
    };
    assert_eq!(result.unwrap_err().kind(), ErrorKind::Interrupted);
}

#[tokio::test]
async fn an_agents_withdrawal_survives_restart_and_replay_of_the_original_post() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("ses_one");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("session.json"), b"{}").unwrap();
    let start = || LiveAsks::start_with(Some(temp.path().into()));
    let ask = QuestionAsk {
        id: "q".into(), title: "Where?".into(), fields: vec![],
        tool_call_id: None, metadata: Default::default(),
    };
    let post = async |book: &LiveAsks| {
        book.for_turn("ses_one".into(), "turn_a".into()).post_question(ask.clone()).await.unwrap();
    };
    post(&start()).await;
    let next = start();
    next.restored().await.unwrap();
    let id = next.open_for("ses_one")[0].0.clone();
    next.withdraw("ses_one", &id).await.unwrap();
    let last = start();
    post(&last).await;
    assert!(last.pending().borrow().is_empty());
}
