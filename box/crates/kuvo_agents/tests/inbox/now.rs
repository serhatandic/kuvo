//! The person's Send Now while a turn runs: their Stop and the message, in one. The step under way
//! is cut, the message goes next and what else waits keeps its place behind it.

use super::{reads::tool, *};

impl Case {
    /// A turn whose command runs on, of an agent that takes messages meanwhile or not.
    async fn runs_long(&mut self, id: &str, steering: Steering) -> String {
        let id = self.create(id);
        self.with(|script| {
            script.mode = Mode::Works;
            script.steering = steering;
            script.continuity = true;
        });
        self.send(&id, "first", Delivery::Steer).await;
        until("it works", || self.with(|script| script.spoke) == 1).await;
        self.says([tool("make", false)]).await;
        id
    }

    async fn sent_now(&mut self, id: &str, text: &str) -> String {
        let message = self.send(id, text, Delivery::Queue).await;
        self.runs.advance_line(id.to_owned(), message.clone(), true).await.unwrap();
        message
    }

    /// How many turns were stopped and how many ran, once a stop would have come.
    async fn stopped_and_ran(&self) -> (usize, usize) {
        tokio::time::sleep(Duration::from_millis(150)).await;
        self.with(|script| (script.stops, script.runs.len()))
    }

    async fn went(&self, count: usize) {
        until("the message goes", || self.runs().len() == count).await;
    }

    async fn ends(&self, id: &str) -> Vec<(Value, Value)> {
        self.idles(id).await.iter().map(|row| (row["outcome"].clone(), row["reason"].clone())).collect()
    }
}

#[tokio::test]
async fn send_now_cuts_the_step_and_goes_next_whatever_its_agent_takes_meanwhile() {
    for steering in [Steering::Takes, Steering::TurnsAway, Steering::Never] {
        let mut case = Case::new().await;
        let id = case.runs_long("ses_now", steering).await;
        for text in ["one", "two"] {
            case.send(&id, text, Delivery::Queue).await;
        }
        case.with(|script| script.mode = Mode::Replies);
        case.sent_now(&id, "now").await;
        case.settled(&id, 4).await;
        assert_eq!(case.runs().len(), 4, "{:?}", case.runs());
        for (run, text) in case.runs()[1..].iter().zip(["now", "one", "two"]) {
            assert!(run.ends_with(text), "{run}");
        }
        assert_eq!(case.with(|script| (script.stops, script.steered.len())), (1, 0));
        // It isn't the person's Stop: its end says that a message took its place.
        assert_eq!(case.ends(&id).await[0], (json!("interrupted"), json!("superseded")));
        assert!(case.ends(&id).await[1..].iter().all(|(outcome, reason)| outcome == "succeeded" && reason.is_null()));
        assert!(case.inbox(&id).await.is_empty());
    }
}

// An existing thread gets only what it hasn't seen. Stop while the adapter is still
// starting leaves the first message to be heard as context, once, with the next.
#[tokio::test]
async fn send_now_during_startup_keeps_the_unsent_message() {
    stopped_during_startup(false).await;
}

#[tokio::test]
async fn stop_during_startup_keeps_the_unsent_message() {
    stopped_during_startup(true).await;
}

async fn stopped_during_startup(stop_first: bool) {
    let mut case = Case::new().await;
    let id = case.create("ses_starting");
    case.with(|script| script.continuity = true);
    case.send(&id, "Already heard", Delivery::Steer).await;
    case.settled(&id, 1).await;
    let starting = Arc::new(Notify::new());
    case.with(|script| script.starting = Some(starting.clone()));
    case.send(&id, "The first message", Delivery::Steer).await;
    tokio::time::timeout(Duration::from_secs(5), starting.notified()).await.unwrap();
    // Reading a model limit while startup is stuck must neither advance the
    // delivery cursor nor require its own save. The interrupted outcome keeps it.
    let header = case.store.read(&id).await.unwrap().unwrap().into_fields();
    case.store.remember_listed_window(&id, &header, 8192);
    assert!(case.store.read(&id).await.unwrap().unwrap().shared_fields().get("contextWindow").is_none());
    if stop_first {
        assert!(case.runs.interrupt(id.clone()).await.unwrap());
        case.settled(&id, 2).await;
    }
    case.sent_now(&id, "The second message").await;
    case.settled(&id, 3).await;
    assert_eq!(case.ends(&id).await[1].0, "interrupted");
    assert_eq!(case.store.read(&id).await.unwrap().unwrap().shared_fields()["contextWindow"], 8192);
    case.send(&id, "Carry on", Delivery::Steer).await;
    case.settled(&id, 4).await;
    let prompts = case.runs();
    assert_eq!(prompts.len(), 3, "{prompts:?}");
    assert_eq!(prompts[0], "Already heard");
    assert_eq!(prompts[1].matches("The first message").count(), 1, "{prompts:?}");
    assert!(prompts[1].ends_with("User message:\nThe second message"), "{prompts:?}");
    assert_eq!(prompts[2], "Carry on");
    assert!(case.inbox(&id).await.is_empty());
}

#[tokio::test]
async fn a_start_refused_after_stop_leaves_the_whole_user_message_for_the_next_turn() {
    let mut case = Case::new().await;
    let id = case.create("ses_refused");
    case.with(|script| script.continuity = true);
    case.send(&id, "A turn already heard", Delivery::Steer).await;
    case.settled(&id, 1).await;
    let sent = Arc::new(Notify::new());
    case.with(|script| script.refuse_after_stop = Some(sent.clone()));
    let paste = "A long paste. ".repeat(1600);
    case.send(&id, &paste, Delivery::Steer).await;
    tokio::time::timeout(Duration::from_secs(5), sent.notified()).await.unwrap();
    assert!(case.runs.interrupt(id.clone()).await.unwrap());
    case.settled(&id, 2).await;
    case.send(&id, "Then this", Delivery::Steer).await;
    case.settled(&id, 3).await;
    let prompts = case.runs();
    assert_eq!(prompts[1].matches(&paste).count(), 1);
    assert!(prompts[1].ends_with("User message:\nThen this"));
    assert!(!prompts[1].contains("A turn already heard"));
}

// "now" is what another agent's message is by default: it cuts nothing.
#[tokio::test]
async fn another_agents_now_stops_nothing_unless_the_person_sends_it_now() {
    let mut case = Case::new().await;
    let id = case.runs_long("ses_letter", Steering::Never).await;
    let letter = case.hears(&id, "a letter", Delivery::Queue).await;
    case.runs.advance_line_retry(id.clone(), letter.clone(), true, false).await.unwrap();
    case.says([tool("make", true)]).await;
    assert_eq!(case.stopped_and_ran().await, (0, 1));
    // The person's own goes ahead of it.
    let second = case.hears(&id, "another", Delivery::Queue).await;
    case.sent_now(&id, "now").await;
    case.went(2).await;
    assert!(case.runs()[1].ends_with("now"), "{:?}", case.runs());
    until("it works", || case.with(|script| script.spoke) == 2).await;
    case.runs.advance_line(id.clone(), second, true).await.unwrap();
    case.went(3).await;
    assert!(case.runs()[2].ends_with("another"), "{:?}", case.runs());
}

#[tokio::test]
async fn an_agent_that_takes_messages_gets_another_agents_now_in_its_turn() {
    let mut case = Case::new().await;
    let id = case.runs_long("ses_letter_in", Steering::Takes).await;
    let letter = case.hears(&id, "a letter", Delivery::Queue).await;
    case.runs.advance_line_retry(id.clone(), letter, true, false).await.unwrap();
    until("it's in the turn", || case.with(|script| script.steered.len()) == 1).await;
    assert_eq!(case.stopped_and_ran().await, (0, 1));
}

// What a turn asks stays there to be answered: the message waits, and then stops it.
#[tokio::test]
async fn an_open_question_is_the_persons_to_answer_first() {
    use kuvo_agents::{live_asks::Reply, session::{Answer, QuestionAsk}};
    let mut case = Case::new().await;
    let id = case.runs_long("ses_asks", Steering::Never).await;
    let sink = case.with(|script| script.sink.as_ref().and_then(std::sync::Weak::upgrade)).unwrap();
    let mut pending = case.runs.asks().pending();
    let asked = tokio::spawn(async move {
        sink.question(QuestionAsk {
            id: "size".into(), title: "Which size?".into(), fields: Vec::new(), tool_call_id: None, metadata: Default::default(),
        }).await
    });
    pending.wait_for(|asks| !asks.is_empty()).await.unwrap();
    case.sent_now(&id, "now").await;
    case.says([TurnEvent::StepBoundary]).await;
    assert_eq!(case.stopped_and_ran().await, (0, 1));
    let key = pending.borrow().keys().next().unwrap().clone();
    case.runs.asks().reply(key, Reply::Question(Answer::Submitted(Default::default()))).await.unwrap();
    assert!(matches!(asked.await.unwrap(), Ok(Answer::Submitted(_))));
    case.says([TurnEvent::StepBoundary]).await;
    case.went(2).await;
    assert!(case.runs()[1].ends_with("now"));
}

// Two in a row: the first reaches its agent before the second stops it, and neither is lost.
#[tokio::test]
async fn sent_now_as_a_turn_gets_ready_it_goes_once_that_has_its_own_message() {
    let mut case = Case::new().await;
    let id = case.create("ses_ready");
    let opening = Arc::new(Notify::new());
    case.with(|script| {
        script.mode = Mode::Works;
        script.opening = Some(opening.clone());
    });
    case.send(&id, "first", Delivery::Steer).await;
    case.sent_now(&id, "second").await;
    case.sent_now(&id, "third").await;
    case.with(|script| script.opening = None);
    opening.notify_one();
    case.went(3).await;
    for (run, text) in case.runs().iter().zip(["first", "second", "third"]) {
        assert!(run.ends_with(text), "{:?}", case.runs());
    }
}

// Kuvo ends between the stop and the message, with the turn gone or taken up: it goes once.
#[tokio::test]
async fn a_restart_between_the_stop_and_the_message_sends_it_once() {
    for taken_up in [false, true] {
        let mut case = Case::new_on(AgentKind::OpenCode).await;
        let id = case.create_on("ses_restart", "opencode-go");
        case.works(&id, None).await;
        // It doesn't stop when it's told to.
        case.with(|script| { script.mode = Mode::Ignores; });
        let turn = case.with(|script| script.turns[0].0.clone());
        case.says([tool("make", false)]).await;
        let waiting = case.send(&id, "later", Delivery::Queue).await;
        // As the line has it once the stop was asked for.
        let mut now = Input::new("msg_sentnow".into(), "now".into(), Vec::new(), Delivery::Steer);
        kuvo_store::message_origin::mark_person(&mut now.metadata, true);
        now.send_now = true;
        let handover = case.runs.hand_over([id.clone()].into_iter().collect()).await.unwrap();
        case.store = SessionStore::new(case.root.join("agents/sessions"));
        case.store.edit_line(&id, move |line| { line.inputs.insert(0, now); ((), true) }).await.unwrap();
        let provider = kuvo_agents::accounts::Provider::parse("opencode-agent").unwrap();
        let note = serde_json::from_value(json!({"session": id, "from": 0, "turn": turn})).unwrap();
        let adopted = if taken_up { vec![kuvo_agents::runtime::AdoptedTurn { provider, note }] } else { Vec::new() };
        let update = Update { adopted, handover: Some(handover), ..Default::default() };
        case.with(|script| script.mode = Mode::Works);
        let next = start_after(&case.root, &case.store, &case.script, AgentKind::OpenCode, update).await;
        let _before = std::mem::replace(&mut case.runs, next);
        let _its_end = case.with(|script| std::mem::take(&mut script.release));
        case.events = case.runs.events();
        until("the message goes", || case.runs().iter().any(|run| run.ends_with("now"))).await;
        let mut tries = 0;
        while case.inbox(&id).await.len() > 1 && tries < 500 {
            tries += 1;
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        case.stopped_and_ran().await;
        assert_eq!(case.runs().iter().filter(|run| run.ends_with("now")).count(), 1, "taken up {taken_up}: {:?}", case.runs());
        let left = case.inbox(&id).await;
        assert_eq!(left.iter().map(|input| input.id.clone()).collect::<Vec<_>>(), [waiting], "taken up {taken_up}: {left:?}");
    }
}
