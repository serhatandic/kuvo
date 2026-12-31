//! A resident went away in the middle of a turn. Only a conversation with
//! something waiting needs its turn closed now.
use super::*;

#[tokio::test]
async fn a_child_reopened_before_parent_replay_keeps_its_turn_open() {
    let mut case = Case::new().await;
    let parent = case.create("ses_parent");
    case.with(|s| s.mode = Mode::Works);
    let first = case.send(&parent, "Work", Delivery::Queue).await;
    until("the first turn", || case.with(|s| s.spoke) == 1).await;
    let handover = case.runs.hand_over([parent.clone()].into_iter().collect()).await.unwrap();
    let _previous = case.with(|s| std::mem::take(&mut s.release));
    let child = case.create("ses_child");
    let sessions = case.root.join("agents/sessions");
    let folder = sessions.join(&child);
    let file = folder.join("session.json");
    let mut header: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    header["parentID"] = json!(parent);
    std::fs::write(file, header.to_string()).unwrap();
    std::fs::write(folder.join("messages.json"), br#"[{"type":"user","id":"msg_work","text":"Work","time":{"created":1}}]"#).unwrap();
    let blocked = folder.join("agent.json");
    std::fs::create_dir(&blocked).unwrap();
    let note = serde_json::from_value(json!({"session":parent,"from":0,"turn":first})).unwrap();
    let provider = kuvo_agents::accounts::Provider::parse("codex-cli").unwrap();
    let update = Update {
        adopted: vec![kuvo_agents::runtime::AdoptedTurn { provider, note }],
        handover: Some(handover),
    };
    case.store = SessionStore::new(sessions);
    let next = start_after(&case.root, &case.store, &case.script, AgentKind::Codex, update).await;
    let _before = std::mem::replace(&mut case.runs, next);
    until("parent taken up", || case.with(|s| s.spoke) == 2).await;
    let ready = || case.runs.edit_hold(child.clone(), "msg_absent".into(), false);
    assert_eq!(ready().await.unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
    std::fs::remove_dir(&blocked).unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while ready().await.is_err_and(|e| e.kind() == std::io::ErrorKind::WouldBlock) {
            tokio::task::yield_now().await;
        }
    }).await.unwrap();
    let rows = case.rows(&child).await;
    assert_eq!(rows[0]["id"], "msg_work");
    assert!(!rows.iter().any(|row| row["type"] == "idle"), "{rows:?}");
    assert!(case.store.read(&child).await.unwrap().unwrap().outcome().is_none());
    case.release(Outcome::Succeeded);
}

#[tokio::test]
async fn a_held_turn_is_not_released_when_its_header_cannot_be_read() {
    let mut case = Case::new().await;
    let session = case.create("ses_late_header");
    case.with(|s| s.mode = Mode::Works);
    let first = case.send(&session, "Only once", Delivery::Queue).await;
    until("the first turn", || case.with(|s| s.spoke) == 1).await;
    let handover = case.runs.hand_over([session.clone()].into_iter().collect()).await.unwrap();
    let _previous = case.with(|s| std::mem::take(&mut s.release));
    let note = serde_json::from_value(json!({"session":session,"from":0,"turn":first})).unwrap();
    let provider = kuvo_agents::accounts::Provider::parse("codex-cli").unwrap();
    let update = Update {
        adopted: vec![kuvo_agents::runtime::AdoptedTurn { provider, note }],
        handover: Some(handover),
    };
    let folder = case.root.join("agents/sessions");
    let file = folder.join(&session).join("session.json");
    std::fs::rename(&file, file.with_extension("saved")).unwrap();
    std::fs::create_dir(&file).unwrap();
    case.store = SessionStore::new(folder);
    let next = start_after(&case.root, &case.store, &case.script, AgentKind::Codex, update).await;
    let _before = std::mem::replace(&mut case.runs, next);
    assert!(case.runs.active_turns().await.unwrap().is_empty());
    std::fs::remove_dir(&file).unwrap();
    std::fs::rename(file.with_extension("saved"), file).unwrap();
    until("the same held turn", || case.with(|s| s.spoke) == 2).await;
    assert_eq!(case.with(|s| s.turns[1].0.clone()), first);
    case.release(Outcome::Succeeded);
}

#[tokio::test]
async fn a_second_update_carries_on_recovery_before_the_file_is_readable() {
    use kuvo_agents::session_runs::{HandedRetry, HandedTurn};
    let mut case = Case::new().await;
    assert!(case.runs.active_turns().await.unwrap().is_empty());
    let live = case.create("ses_live");
    let retry = case.create("ses_retry");
    for id in [&live, &retry] {
        std::fs::create_dir(case.root.join("agents/sessions").join(id).join("agent.json")).unwrap();
    }
    let mut handover = Handover::default();
    handover.sessions.insert(live, HandedTurn {
        turn: "msg_live".into(), asks: vec!["question".into()], always: vec![],
        replay_from: 3, legacy_checkpoint: false,
    });
    handover.retries.insert(retry, HandedRetry {
        turn: "msg_retry".into(), after: "msg_msg_retry_3".into(), always: vec![],
        model: kuvo_agents::session::ModelRef { provider: "codex-cli".into(), id: "one".into(), variant: None },
    });
    let _before = case.next(handover.clone()).await;
    assert!(case.runs.active_turns().await.unwrap().is_empty());
    assert_eq!(case.hands_over().await, handover);
    assert!(case.runs().is_empty());
}

#[tokio::test]
async fn an_unreadable_agent_record_at_startup_reopens_and_releases_its_queue_once() {
    let mut case = Case::new().await;
    assert!(case.runs.active_turns().await.unwrap().is_empty());
    let id = case.create("ses_read_again");
    let file = case.root.join("agents/sessions").join(&id).join("agent.json");
    case.store.edit_line(&id, |line| {
        let mut input = Input::new("msg_waiting".into(), "waiting".into(), vec![], Delivery::Queue);
        input.held = true;
        input.other.insert("at".into(), json!(kuvo_store::now_ms_u64()));
        line.inputs.push(input);
        ((), true)
    }).await.unwrap().unwrap();
    // A directory in place of the file gives an I/O error even as a privileged test user.
    if !file.exists() { std::fs::write(&file, "{}").unwrap(); }
    std::fs::rename(&file, file.with_extension("saved")).unwrap();
    std::fs::create_dir(&file).unwrap();
    case.restart().await;
    // This asks the actor, so boot recovery has tried the unreadable file.
    assert!(case.runs.active_turns().await.unwrap().is_empty());
    assert!(case.runs().is_empty());
    std::fs::remove_dir(&file).unwrap();
    std::fs::rename(file.with_extension("saved"), file).unwrap();
    until("the saved message", || !case.runs().is_empty()).await;
    case.settled(&id, 1).await;
    case.send(&id, "next", Delivery::Steer).await;
    case.settled(&id, 2).await;
    assert_eq!(case.runs(), ["waiting", "next"]);
}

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

// A part of a group chat's work that waited through a restart stays where it is until the box has a
// word on it. What waits behind it goes meanwhile.
#[tokio::test]
async fn a_group_chats_part_waits_for_the_boxs_word_and_holds_nothing_else() {
    let mut case = Case::new().await;
    case.runs.inbox("ses_missing").await.unwrap();
    let id = "ses_part";
    case.create(id);
    std::fs::write(case.root.join("agents/sessions").join(id).join("messages.json"), br#"[{"type":"user","id":"msg_work","text":"Work","time":{"created":1}}]"#).unwrap();
    case.store.edit_line(id, |line| {
        let mut part = Input::new("msg_part".into(), "Part".into(), vec![], Delivery::Queue);
        part.metadata = json!({"kuvo":{"groupChatPart":{"task":"one"}}}).as_object().cloned();
        line.inputs.push(part);
        line.inputs.push(Input::new("msg_next".into(), "Next".into(), vec![], Delivery::Queue));
        ((), true)
    }).await.unwrap().unwrap();
    let (runs, start) = prepare_after(&case.root, &case.store, &case.script, AgentKind::Codex, Update::default()).await;
    start(runs.notice_requests());
    case.runs = runs;
    case.events = case.runs.events();
    until("what waits behind it", || case.runs().len() == 1).await;
    assert_eq!(case.runs(), ["Next"]);
    let word = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let may = word.clone();
    case.runs.use_part_gate(Arc::new(move |_, kuvo| {
        assert_eq!(kuvo["groupChatPart"]["task"], "one");
        may.load(std::sync::atomic::Ordering::SeqCst)
    }));
    case.runs.look_again(None).await.unwrap();
    assert_eq!(case.inbox(id).await[0].id, "msg_part");
    assert_eq!(case.runs(), ["Next"]);
    word.store(true, std::sync::atomic::Ordering::SeqCst);
    case.runs.look_again(Some(id)).await.unwrap();
    until("the part", || case.runs().len() == 2).await;
    assert_eq!(case.runs(), ["Next", "Part"]);
}

/// A conversation left in the middle of a turn, with a part waiting. `word`: whether it may begin;
/// how often it was looked at.
async fn with_a_part(case: &mut Case, id: &str) -> (Arc<std::sync::atomic::AtomicBool>, Arc<std::sync::atomic::AtomicUsize>) {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
    case.runs.inbox("ses_missing").await.unwrap();
    case.create(id);
    let saved = case.root.join("agents/sessions").join(id).join("session.json");
    let mut record: Value = serde_json::from_slice(&std::fs::read(&saved).unwrap()).unwrap();
    let folder = case.root.join("work");
    std::fs::create_dir_all(&folder).unwrap();
    record["location"]["directory"] = json!(folder);
    std::fs::write(&saved, record.to_string()).unwrap();
    std::fs::write(case.root.join("agents/sessions").join(id).join("messages.json"), br#"[{"type":"user","id":"msg_work","text":"Work","time":{"created":1}}]"#).unwrap();
    case.store.edit_line(id, |line| {
        let mut part = Input::new("msg_part".into(), "Part".into(), vec![], Delivery::Queue);
        part.metadata = json!({"kuvo":{"groupChatPart":{"task":"one"}}}).as_object().cloned();
        line.inputs.push(part);
        ((), true)
    }).await.unwrap().unwrap();
    let (runs, start) = prepare_after(&case.root, &case.store, &case.script, AgentKind::Codex, Update::default()).await;
    let (word, looks) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicUsize::new(0)));
    let (may, looked) = (word.clone(), looks.clone());
    runs.use_part_gate(Arc::new(move |_, _| {
        looked.fetch_add(1, SeqCst);
        may.load(SeqCst)
    }));
    start(runs.notice_requests());
    case.runs = runs;
    case.events = case.runs.events();
    assert_eq!(case.inbox(id).await[0].id, "msg_part");
    assert!(case.runs().is_empty());
    (word, looks)
}

// What comes to a conversation at rest goes though a part waits there, and one that can't start isn't
// tried again and again.
#[tokio::test]
async fn what_comes_while_a_part_waits_goes_and_is_tried_once() {
    let mut case = Case::new().await;
    let id = "ses_part";
    let (word, looks) = with_a_part(&mut case, id).await;
    case.with(|script| script.mode = Mode::Works);
    case.hears(id, "News", Delivery::Queue).await;
    until("what came", || case.runs() == ["News"]).await;
    case.hears(id, "More", Delivery::Queue).await;
    let folder = case.root.join("work");
    std::fs::remove_dir_all(&folder).unwrap();
    case.release(Outcome::Succeeded);
    answered(async {
        while !case.rows(id).await.iter().any(|row| row["outcome"] == "failed") {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }).await;
    // (Time for more tries, if there were any.)
    tokio::time::sleep(Duration::from_millis(500)).await;
    case.inbox(id).await;
    let looked = looks.load(std::sync::atomic::Ordering::SeqCst);
    assert!(looked < 40, "looked at {looked} times");
    assert_eq!(case.runs(), ["News"]);
    std::fs::create_dir_all(&folder).unwrap();
    case.with(|script| script.mode = Mode::Replies);
    word.store(true, std::sync::atomic::Ordering::SeqCst);
    case.send(id, "Go on", Delivery::Steer).await;
    until("the part", || case.runs().contains(&"Part".to_owned())).await;
}

// Its timer looks at the line before the box's word does.
#[tokio::test]
async fn a_part_begins_with_its_word_whatever_looked_at_the_line_before() {
    let mut case = Case::new().await;
    let id = "ses_part";
    let (word, looks) = with_a_part(&mut case, id).await;
    let mut news = Input::new("msg_news".into(), "News".into(), vec![], Delivery::Queue);
    news.metadata = json!({"kuvo":{"routineAt":kuvo_store::now_ms_u64() + 200}}).as_object().cloned();
    case.runs.prompt(id.into(), news, None).await.unwrap();
    case.runs.cancel_input(id.into(), "msg_news".into(), false).await.unwrap();
    let before = looks.load(std::sync::atomic::Ordering::SeqCst);
    until("the timer", || looks.load(std::sync::atomic::Ordering::SeqCst) > before).await;
    assert_eq!(case.inbox(id).await[0].id, "msg_part");
    word.store(true, std::sync::atomic::Ordering::SeqCst);
    case.runs.look_again(Some(id)).await.unwrap();
    until("the part", || case.runs() == ["Part"]).await;
}

// Its word comes in a turn that its agent began itself and that fails: nothing starts after an error.
#[tokio::test]
async fn a_part_with_its_word_stays_after_a_turn_that_failed() {
    let mut case = Case::new().await;
    let id = "ses_part";
    let (word, _) = with_a_part(&mut case, id).await;
    let mut events = case.runs.events();
    case.hears(id, "News", Delivery::Queue).await;
    turn_idle(&mut events, id).await;
    let own_turns = case.with(|script| {
        script.mode = Mode::Works;
        script.own_turns.clone()
    }).expect("no thread opened");
    assert!(own_turns.offer(id, "codex-cli").await, "its own turn wasn't taken");
    until("its own turn", || case.runs().len() == 2).await;
    word.store(true, std::sync::atomic::Ordering::SeqCst);
    case.runs.look_again(Some(id)).await.unwrap();
    case.with(|script| script.mode = Mode::Replies);
    case.release(Outcome::Failed(TurnError { kind: "provider.unknown".into(), message: "No".into(), status: None, limit: None }));
    turn_idle(&mut events, id).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(case.inbox(id).await[0].id, "msg_part");
    assert_eq!(case.runs().len(), 2);
}

#[tokio::test]
async fn an_unreadable_recovery_can_be_deleted_or_archived_and_expires_visibly() {
    let mut case = Case::new().await;
    assert!(case.runs.active_turns().await.unwrap().is_empty());
    let ids = ["ses_forget", "ses_archive", "ses_expire"].map(|id| case.create(id));
    for id in &ids {
        std::fs::create_dir(case.root.join("agents/sessions").join(id).join("agent.json")).unwrap();
    }
    case.restart().await;
    assert!(case.runs.active_turns().await.unwrap().is_empty());
    let [delete, archive, expire] = ids;
    let deleted = case.runs.delete(delete).await;
    let patch = kuvo_agents::session_store::SessionPatch {
        metadata: Some(json!({"kuvo.archived":true}).as_object().unwrap().clone()),
        ..Default::default()
    };
    let archived = case.runs.archive_idle(archive.clone(), 1, [archive].into_iter().collect(),
        Default::default(), patch, Arc::new(|| false)).await;
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(200)).await;
    tokio::time::resume();
    let notice = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if case.rows(&expire).await.iter().any(|row| row["metadata"]["kuvo"]["notice"] == true) { break; }
            tokio::task::yield_now().await;
        }
    }).await;
    assert!(notice.is_ok(), "no recovery notice, delete={deleted:?}, archive={archived:?}");
    assert!(deleted.unwrap());
    assert!(archived.unwrap().is_some());
    assert_eq!(case.rows(&expire).await.last().unwrap()["type"], "system", "the notice cannot start a new turn");
    assert!(case.runs.delete(expire).await.unwrap());
}

#[tokio::test]
async fn an_old_codex_start_without_a_request_or_handoff_is_still_bounded() {
    let mut case = Case::new().await;
    let session = case.create("ses_old_request");
    case.with(|s| s.mode = Mode::Works);
    let first = case.send(&session, "Only once", Delivery::Queue).await;
    until("the first turn", || case.with(|s| s.spoke) == 1).await;
    let handover = case.runs.hand_over([session.clone()].into_iter().collect()).await.unwrap();
    let _previous = case.with(|s| std::mem::take(&mut s.release));
    assert!(case.inbox(&session).await.is_empty());
    let note = serde_json::from_value(json!({"session":session,"from":0,"turn":first,
        "state":{"model":{"provider":"codex-cli","id":"one"}}})).unwrap();
    let provider = kuvo_agents::accounts::Provider::parse("codex-cli").unwrap();
    let update = Update {
        adopted: vec![kuvo_agents::runtime::AdoptedTurn { provider, note }],
        handover: Some(handover),
    };
    case.with(|s| s.mode = Mode::NeverStarts);
    case.store = SessionStore::new(case.root.join("agents/sessions"));
    let next = start_after(&case.root, &case.store, &case.script, AgentKind::Codex, update).await;
    let _before = std::mem::replace(&mut case.runs, next);
    until("the resumed turn", || case.runs().len() == 2).await;
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(181)).await;
    tokio::time::resume();
    tokio::time::timeout(Duration::from_secs(3), async {
        while case.idles(&session).await.is_empty() { tokio::task::yield_now().await; }
    }).await.expect("a refusal without a saved RPC number left the turn running");
    assert_eq!(case.idles(&session).await[0]["outcome"], "failed");
    assert_eq!(case.runs().len(), 2);
}

#[tokio::test]
async fn a_damaged_edit_does_not_block_delete_or_archive_after_recovery_expires() {
    let mut case = Case::new().await;
    let delete = case.create("ses_broken_delete");
    let archive = case.create("ses_broken_archive");
    let journal = |id: &str| case.root.join("agents/sessions").join(id).join("edit-resend-v1.json");
    let keep = journal(&archive);
    let idle = case.create("ses_broken_idle");
    for id in [&delete, &archive, &idle] { std::fs::write(journal(id), b"{").unwrap(); }
    case.restart().await;
    assert!(case.runs.active_turns().await.unwrap().is_empty());
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(200)).await;
    tokio::time::resume();
    case.runs.menu_work(&delete).await.expect("the menu must still offer deletion");
    let deleted = case.runs.delete(delete).await;
    let patch = kuvo_agents::session_store::SessionPatch {
        metadata: Some(json!({"kuvo.archived":true}).as_object().unwrap().clone()),
        ..Default::default()
    };
    let archived = case.runs.archive_idle(archive.clone(), 1, [archive].into_iter().collect(),
        Default::default(), patch, Arc::new(|| false)).await;
    assert!(matches!(deleted, Ok(true)) && matches!(archived, Ok(Some(_))),
        "delete={deleted:?}, archive={archived:?}");
    assert_eq!(std::fs::read(keep).unwrap(), b"{");
    let gone = case.runs.delete_idle(idle.clone(), Some(1), Default::default(), Default::default(),
        Box::new(|_| {})).await.unwrap().unwrap();
    assert!(gone.contains(&idle));
}
