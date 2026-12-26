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
    let send = tokio::spawn(async move {
        runs.advance_with_stops(session, msg, true, true, &offered)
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
