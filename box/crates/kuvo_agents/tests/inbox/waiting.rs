//! A queue waiting for the previous Codex process after an update.
use super::*;
use futures_util::future::BoxFuture;
use kuvo_agents::{
    background::{CommandSource, Printed, WorkOrder},
    roster::TurnWait,
};
use tokio::sync::{Semaphore, watch};

pub(super) type Wait = (String, watch::Sender<Option<TurnWait>>);

struct Command {
    name: &'static str,
    stops: mpsc::UnboundedSender<&'static str>,
    release: Arc<Semaphore>,
}

impl CommandSource for Command {
    fn output(&self) -> BoxFuture<'_, Printed> {
        Box::pin(async { Printed::default() })
    }

    fn stop(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {
            self.stops.send(self.name).unwrap();
            self.release.acquire().await.unwrap().forget();
        })
    }
}

async fn waiting(
    case: &mut Case,
    commands: Vec<String>,
) -> (String, watch::Sender<Option<TurnWait>>) {
    let (wait, _) = watch::channel(Some(TurnWait {
        turn: "turn_a".into(),
        line: "Waiting for Codex".into(),
        commands,
    }));
    case.with(|script| script.waiting = Some(("ses_wait".into(), wait.clone())));
    let msg = case.send("ses_wait", "Go", Delivery::Queue).await;
    until("the previous process holds the line", || {
        wait.receiver_count() > 0
    })
    .await;
    (msg, wait)
}

#[tokio::test]
async fn changing_provider_wakes_a_waiting_message() {
    let mut case = Case::new_with(AgentKind::Codex, Some(AgentKind::Claude)).await;
    let session = case.create("ses_wait");
    let (_, _wait) = waiting(&mut case, vec![]).await;
    let agents = case.with(|s| s.agents.clone()).unwrap();
    let model = json!({"providerID":"claude-code","id":"opus"});
    case.runs
        .select_model(&session, model, None, &agents)
        .await
        .unwrap()
        .unwrap();
    case.runs.switch_turn(&session).await;
    until("Claude took the message", || case.runs().len() == 1).await;
    assert_eq!(case.with(|s| s.turns[0].1.clone()), "opus");
}

#[tokio::test]
async fn an_archive_change_rechecks_the_agent_without_a_terminal_event() {
    let mut case = Case::new().await;
    let session = case.create("ses_wait");
    let (_, old) = waiting(&mut case, vec![]).await;
    case.with(|script| script.waiting = None);
    case.store
        .update(
            &session,
            kuvo_agents::session_store::SessionPatch {
                metadata: Some(json!({"kuvo.archived":true}).as_object().unwrap().clone()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    until("the old wait was released", || old.receiver_count() == 0).await;
}

#[tokio::test]
async fn moving_out_releases_the_wait_without_starting_a_turn() {
    let mut case = Case::new().await;
    let session = case.create("ses_wait");
    let (_, old) = waiting(&mut case, vec![]).await;
    case.runs.retire_moved(session).await.unwrap();
    until("the old wait was released", || old.receiver_count() == 0).await;
    assert!(case.runs().is_empty());
}

#[tokio::test]
async fn a_second_restart_after_switching_models_keeps_the_selected_message() {
    let mut case = Case::new().await;
    let session = case.create("ses_wait");
    let (msg, _old) = waiting(&mut case, vec!["shl_cmd".into()]).await;
    case.store.select_model(&session, json!({"providerID":"codex-cli","id":"two"}), None, true).await.unwrap().unwrap();
    case.restart().await;
    // Wait for the actor to make its first restart decision before the second restart.
    assert_eq!(case.runs.current_turn(session.clone()).await.unwrap(), None);
    let line = case.inbox(&session).await;
    assert_eq!(line[0].id, msg);
    assert!(line[0].held, "the selection is still waiting for its agent");
    assert_eq!(case.rows(&session).await.last().unwrap()["type"], "model-switched");
    case.with(|script| script.waiting = None);
    case.restart().await;
    until("the selected message resumed", || case.runs().len() == 1).await;
    case.settled(&session, 1).await;
    assert!(case.inbox(&session).await.is_empty());
    assert_eq!(case.with(|s| s.turns[0].1.clone()), "two");
}

#[tokio::test]
async fn a_late_stop_offer_cannot_interrupt_a_turn_that_started_meanwhile() {
    let mut case = Case::new().await;
    let session = case.create("ses_wait");
    case.with(|script| script.mode = Mode::Works);
    let offered = vec!["shl_server".to_owned()];
    let (_, wait) = waiting(&mut case, offered.clone()).await;
    let second = case.send(&session, "Second", Delivery::Queue).await;
    wait.send_replace(None);
    until("first turn is running", || case.with(|s| s.spoke) == 1).await;
    assert!(!case.runs.stop_and_send(session.clone(), second.clone(), format!("turn_a:{}", offered.join(","))).await.unwrap());
    let line = case.inbox(&session).await;
    assert!(line.iter().any(|input| input.id == second && !input.send_now), "a stale offer stays in order");
    assert_eq!(case.with(|s| s.stops), 0);
    case.with(|script| script.mode = Mode::Replies);
    case.release(Outcome::Succeeded);
    case.settled(&session, 2).await;
    assert_eq!(case.runs(), ["Go", "Second"]);
}

#[tokio::test]
async fn a_second_command_stop_cannot_interrupt_the_first_message_after_an_update() {
    let mut case = Case::new().await;
    let session = case.create("ses_wait");
    let (stops, mut stopped) = mpsc::unbounded_channel();
    let command = case.store.background().add(&session, "/", "build", Arc::new(Command {
        name: "build", stops, release: Arc::new(Semaphore::new(2)),
    }), 1, WorkOrder::next(), false);
    case.with(|script| script.mode = Mode::Works);
    let (first, wait) = waiting(&mut case, vec![command.clone()]).await;
    let second = case.send(&session, "Second", Delivery::Queue).await;
    for id in [&first, &second] {
        assert!(case.runs.stop_and_send(session.clone(), id.clone(), format!("turn_a:{command}")).await.unwrap());
    }
    assert_eq!(stopped.try_recv().unwrap(), "build");
    wait.send_replace(None);
    until("first message started", || case.with(|s| s.spoke) == 1).await;
    let handover = case.runs.hand_over([session.clone()].into_iter().collect()).await.unwrap();
    assert_eq!(handover.sessions[&session].turn, first);
    let _previous = case.with(|s| {
        // Keep the adopted turn alive even if an unwanted interrupt arrives.
        s.mode = Mode::Ignores;
        std::mem::take(&mut s.release)
    });
    let note = serde_json::from_value(json!({"session":session,"from":0,"turn":first})).unwrap();
    let provider = kuvo_agents::accounts::Provider::parse("codex-cli").unwrap();
    let update = Update {
        adopted: vec![kuvo_agents::runtime::AdoptedTurn { provider, note }],
        handover: Some(handover), ..Default::default()
    };
    case.store = SessionStore::new(case.root.join("agents/sessions"));
    let next = start_after(&case.root, &case.store, &case.script, AgentKind::Codex, update).await;
    let _before = std::mem::replace(&mut case.runs, next);
    case.events = case.runs.events();
    until("the first turn was taken up", || case.with(|s| s.spoke) >= 2).await;
    assert_eq!(case.with(|s| s.turns[1].0.clone()), first);
    case.says([TurnEvent::StepBoundary]).await;
    assert_eq!(case.with(|s| s.stops), 0, "a command stop became a turn stop");
    assert_eq!(case.runs.current_turn(session.clone()).await.unwrap(), Some(first));
    let line = case.inbox(&session).await;
    assert!(line.iter().any(|item| item.id == second && !item.send_now));
    case.with(|s| s.mode = Mode::Replies);
    case.release(Outcome::Succeeded);
    case.settled(&session, 2).await;
    assert_eq!(case.runs(), ["Go", "", "Second"]);
}

#[tokio::test]
async fn a_plain_retry_never_stops_a_command() {
    let mut case = Case::new().await;
    let session = case.create("ses_wait");
    let (stops, mut stopped) = mpsc::unbounded_channel();
    let source = Command {
        name: "server",
        stops,
        release: Arc::new(Semaphore::new(1)),
    };
    let id = case.store.background().add(
        &session,
        "/",
        "server",
        Arc::new(source),
        1,
        WorkOrder::next(),
        false,
    );
    let (msg, _wait) = waiting(&mut case, vec![id]).await;
    case.runs.advance_line(session, msg, true).await.unwrap();
    assert!(stopped.try_recv().is_err());
}

#[tokio::test]
async fn only_offered_commands_stop_together_outside_the_shared_loop() {
    let mut case = Case::new().await;
    let session = case.create("ses_wait");
    let other = case.create("ses_other");
    let (stops, mut stopped) = mpsc::unbounded_channel();
    let release = Arc::new(Semaphore::new(0));
    let background = case.store.background().clone();
    let add = |name| {
        let source = Command {
            name,
            stops: stops.clone(),
            release: release.clone(),
        };
        background.add(
            &session,
            "/",
            name,
            Arc::new(source),
            1,
            WorkOrder::next(),
            false,
        )
    };
    let offered = vec![add("build"), add("test")];
    let (msg, wait) = waiting(&mut case, offered.clone()).await;
    wait.send_modify(|wait| wait.as_mut().unwrap().commands.push(add("later")));
    let runs = case.runs.clone();
    let expired = runs.stop_and_send(session.clone(), msg.clone(), format!("turn_old:{}", offered.join(",")));
    assert!(!tokio::time::timeout(Duration::from_secs(3), expired).await.unwrap().unwrap());
    assert!(stopped.try_recv().is_err());
    let send = tokio::spawn(async move {
        runs.stop_and_send(session, msg, format!("turn_a:{}", offered.join(",")))
            .await
    });
    let checking = tokio::time::timeout(Duration::from_secs(3), async {
        let mut names = [stopped.recv().await.unwrap(), stopped.recv().await.unwrap()];
        names.sort();
        case.send(&other, "Unrelated", Delivery::Queue).await;
        until("the other turn", || !case.runs().is_empty()).await;
        names
    })
    .await;
    release.add_permits(3);
    send.await.unwrap().unwrap();
    assert_eq!(
        checking.expect("both stops and the other turn were free to start"),
        ["build", "test"]
    );
    assert!(stopped.try_recv().is_err());
}
