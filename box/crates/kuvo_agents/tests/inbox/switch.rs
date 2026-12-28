//! A session put on another model by its lead or its person while it works: it finishes the step it's at and
//! goes on with the same turn there, by itself, nothing done twice and nothing lost.

use super::{reads::{read, step, text, tool}, *};
use kuvo_agents::session_runs::SwitchWaits;

impl Case {
    /// Its lead puts `id` on `model`: what the turn does first.
    async fn switches(&self, id: &str, provider: &str, model: &str) -> Option<SwitchWaits> {
        self.put_on(id, provider, model, Some(format!("Mira switched to {model}"))).await
    }

    /// Its person picks `model` for `id`: what the turn does first.
    async fn picks(&self, id: &str, provider: &str, model: &str) -> Option<SwitchWaits> {
        self.put_on(id, provider, model, None).await
    }

    async fn put_on(&self, id: &str, provider: &str, model: &str, said: Option<String>) -> Option<SwitchWaits> {
        let picked = json!({"providerID": provider, "id": model});
        let agents = self.with(|script| script.agents.clone()).unwrap();
        self.runs.select_model(id, picked, said, &agents).await.unwrap().unwrap();
        match self.runs.switch_turn(id).await {
            Some(turn) => Some(turn.waits().await),
            None => None,
        }
    }

    /// A step's end: the tool `name` ran.
    async fn runs_a_tool(&self, name: &str) {
        self.says([tool(name, false), tool(name, true)]).await;
    }

    /// The models that ran, in order, each with the turn it ran.
    fn ran(&self) -> Vec<(String, String)> {
        self.with(|script| script.turns.clone())
    }

    async fn on(&self, count: usize) {
        until("the turn goes on on the other model", || self.runs().len() == count).await;
        until("its agent said something", || self.with(|script| script.spoke) == count).await;
    }

    fn stops(&self) -> usize {
        self.with(|script| script.stops)
    }

    /// Time for a stop that shouldn't come.
    async fn quiet(&self) {
        tokio::time::sleep(Duration::from_millis(150)).await;
    }

    async fn lines(&self, id: &str) -> Vec<String> {
        self.rows(id).await.iter().filter(|row| row["type"] == "system")
            .map(|row| row["text"].as_str().unwrap().to_owned()).collect()
    }

    async fn answered_by(&self, id: &str) -> Vec<String> {
        self.rows(id).await.iter().filter(|row| row["type"] == "assistant")
            .map(|row| format!("{}/{}", row["model"]["providerID"].as_str().unwrap(), row["model"]["id"].as_str().unwrap())).collect()
    }
}

#[tokio::test]
async fn within_one_agent_the_turn_goes_on_after_its_step_and_what_waits_keeps_its_place() {
    let mut case = Case::new().await;
    let id = case.under_way("ses_switch", None).await;
    let turn = case.ran()[0].0.clone();
    case.send(&id, "next message", Delivery::Queue).await;
    case.says([tool("make", false), tool("test", false)]).await;
    assert_eq!(case.switches(&id, "codex-cli", "two").await, Some(SwitchWaits::Step));
    // Its step isn't done while one of its tools runs.
    case.says([tool("make", true)]).await;
    case.quiet().await;
    assert_eq!((case.stops(), case.runs().len()), (0, 1));

    case.says([tool("test", true)]).await;
    case.on(2).await;
    assert_eq!(case.stops(), 1);
    assert_eq!(case.ran()[1], (turn, "two".to_owned()), "the same turn");
    assert!(case.runs()[1].starts_with("Carry on with my last message"), "{:?}", case.runs());
    assert!(!case.runs()[1].contains("first") && !case.runs()[1].contains("make"), "told twice: {:?}", case.runs());
    assert!(case.idles(&id).await.is_empty(), "it never stopped");
    assert!(case.runs.running().contains(&id));
    assert_eq!(case.inbox(&id).await.len(), 1);
    assert_eq!(case.lines(&id).await, ["Mira switched to two"]);
    assert_eq!(case.answered_by(&id).await, ["codex-cli/one", "codex-cli/two"]);

    // It's left once: its next steps are the new model's.
    case.runs_a_tool("lint").await;
    case.quiet().await;
    assert_eq!((case.stops(), case.runs().len()), (1, 2));
    case.with(|script| script.mode = Mode::Replies);
    case.release(Outcome::Succeeded);
    case.settled(&id, 2).await;
    assert_eq!(case.runs()[2], "next message");
    assert!(case.idles(&id).await.iter().all(|row| row["outcome"] == "succeeded"));
}

#[tokio::test]
async fn another_agent_is_told_the_message_and_what_was_done_once() {
    let mut case = Case::new_with(AgentKind::Codex, Some(AgentKind::Claude)).await;
    let id = case.under_way("ses_agents", None).await;
    let turn = case.ran()[0].0.clone();
    assert_eq!(case.switches(&id, "claude-code", "two").await, Some(SwitchWaits::Step));
    case.runs_a_tool("make").await;
    case.on(2).await;
    assert_eq!(case.ran()[1], (turn, "two".to_owned()));
    let told = case.runs()[1].clone();
    assert_eq!(told.matches("first").count(), 1, "{told}");
    assert_eq!(told.matches("make").count(), 1, "{told}");
    assert!(told.contains("already done") && !told.contains("interrupted"), "{told}");
    // What the first account's plan has left is read as its part ends.
    assert_eq!(case.with(|script| script.finished.clone()), ["codex-cli"]);
    assert_eq!(case.answered_by(&id).await, ["codex-cli/one", "claude-code/two"]);
    assert!(case.idles(&id).await.is_empty());

    case.release(Outcome::Succeeded);
    case.settled(&id, 1).await;
    assert_eq!(case.with(|script| script.finished.clone()), ["codex-cli", "claude-code"]);
    let shape = case.shape(&id).await;
    assert_eq!(shape.iter().filter(|row| *row == "> first").count(), 1, "{shape:?}");
}

#[tokio::test]
async fn of_two_switches_in_a_row_the_last_counts() {
    let mut case = Case::new().await;
    let id = case.under_way("ses_twice", None).await;
    case.switches(&id, "codex-cli", "two").await;
    case.switches(&id, "codex-cli", "three").await;
    case.runs_a_tool("make").await;
    case.on(2).await;
    case.runs_a_tool("test").await;
    case.quiet().await;
    let models: Vec<_> = case.ran().into_iter().map(|(_, model)| model).collect();
    assert_eq!(models, ["one", "three"]);
    assert_eq!(case.lines(&id).await, ["Mira switched to two", "Mira switched to three"]);
}

#[tokio::test]
async fn switched_back_before_its_step_ended_nothing_is_interrupted() {
    let mut case = Case::new().await;
    let id = case.under_way("ses_back", None).await;
    case.switches(&id, "codex-cli", "two").await;
    assert_eq!(case.switches(&id, "codex-cli", "one").await, Some(SwitchWaits::Nothing));
    case.runs_a_tool("make").await;
    case.quiet().await;
    assert_eq!((case.stops(), case.runs().len()), (0, 1));
}

// A switch means one thing, whoever makes it: the last one counts.
#[tokio::test]
async fn a_model_its_person_picks_takes_over_after_the_step_also_from_a_leads_switch() {
    let mut case = Case::new().await;
    let id = case.under_way("ses_picked", None).await;
    let turn = case.ran()[0].0.clone();
    case.send(&id, "next message", Delivery::Queue).await;
    case.switches(&id, "codex-cli", "two").await;
    assert_eq!(case.picks(&id, "codex-cli", "three").await, Some(SwitchWaits::Step));
    case.runs_a_tool("make").await;
    case.on(2).await;
    assert_eq!(case.ran()[1], (turn, "three".to_owned()), "the same turn, once");
    assert!(case.idles(&id).await.is_empty(), "it never stopped");
    assert_eq!(case.inbox(&id).await.len(), 1);
    // Only a lead's switch is said by name.
    assert_eq!(case.lines(&id).await, ["Mira switched to two"]);

    // The model it's on, picked again: the turn just goes on.
    assert_eq!(case.picks(&id, "codex-cli", "three").await, Some(SwitchWaits::Nothing));
    case.runs_a_tool("test").await;
    case.quiet().await;
    assert_eq!((case.stops(), case.runs().len()), (1, 2));
}

// Two picks that come at once end alike, whichever is told to the turn last.
#[tokio::test]
async fn of_picks_at_once_the_turn_goes_on_on_the_conversations() {
    let mut case = Case::new().await;
    let id = case.under_way("ses_atonce", None).await;
    let agents = case.with(|script| script.agents.clone()).unwrap();
    for model in ["two", "three"] {
        case.runs.select_model(&id, json!({"providerID": "codex-cli", "id": model}), None, &agents).await.unwrap();
    }
    let (one, other) = tokio::join!(case.runs.switch_turn(&id), case.runs.switch_turn(&id));
    assert!(one.is_some() && other.is_some());
    case.runs_a_tool("make").await;
    case.on(2).await;
    assert_eq!(case.ran()[1].1, "three");
}

// What it asks stays there to be answered, and the switch comes after.
#[tokio::test]
async fn a_question_stays_answerable_while_a_pick_waits() {
    use kuvo_agents::{live_asks::Reply, session::{Answer, QuestionAsk}};
    let mut case = Case::new().await;
    let id = case.under_way("ses_asking", None).await;
    let sink = case.with(|script| script.sink.as_ref().and_then(std::sync::Weak::upgrade)).unwrap();
    let mut pending = case.runs.asks().pending();
    let asked = tokio::spawn(async move {
        sink.question(QuestionAsk {
            id: "size".into(), title: "Which size?".into(), fields: Vec::new(), tool_call_id: None, metadata: Default::default(),
        }).await
    });
    pending.wait_for(|asks| !asks.is_empty()).await.unwrap();
    assert_eq!(case.picks(&id, "codex-cli", "two").await, Some(SwitchWaits::Answer));
    case.runs_a_tool("beside the question").await;
    case.quiet().await;
    assert_eq!((case.stops(), case.runs().len()), (0, 1));
    let key = pending.borrow().keys().next().unwrap().clone();
    case.runs.asks().reply(key, Reply::Question(Answer::Submitted(Default::default()))).await.unwrap();
    assert!(matches!(asked.await.unwrap(), Ok(Answer::Submitted(_))));
    case.runs_a_tool("after it").await;
    case.on(2).await;
    assert_eq!(case.ran()[1].1, "two");
}

// The turn ends as failed, in the conversation: it doesn't sit idle without a word.
#[tokio::test]
async fn a_picked_model_that_cannot_start_ends_the_turn_and_says_why() {
    let mut case = Case::new().await;
    let id = case.under_way("ses_cannot", None).await;
    case.with(|script| script.fails_to_open = true);
    case.picks(&id, "codex-cli", "two").await;
    case.runs_a_tool("make").await;
    case.settled(&id, 1).await;
    let idles = case.idles(&id).await;
    assert_eq!(idles[0]["outcome"], "failed", "{idles:?}");
    assert!(serde_json::to_string(&case.rows(&id).await).unwrap().contains("It couldn't start."));
    assert!(!case.runs.running().contains(&id));
}

#[tokio::test]
async fn a_stop_while_a_switch_waits_stops_it_for_good() {
    let mut case = Case::new().await;
    let id = case.under_way("ses_stop", None).await;
    case.says([tool("make", false)]).await;
    case.switches(&id, "codex-cli", "two").await;
    assert!(case.runs.interrupt(id.clone()).await.unwrap());
    case.settled(&id, 1).await;
    case.quiet().await;
    assert_eq!(case.runs().len(), 1);
    assert_eq!(case.idles(&id).await[0]["outcome"], "interrupted");
    assert!(!case.runs.running().contains(&id));
}

#[tokio::test]
async fn a_stop_while_the_other_model_gets_ready_stops_it_for_good() {
    let mut case = Case::new().await;
    let id = case.under_way("ses_stopready", None).await;
    case.with(|script| script.opening = Some(Arc::new(Notify::new())));
    case.switches(&id, "codex-cli", "two").await;
    case.runs_a_tool("make").await;
    until("its agent is left", || case.stops() == 1).await;
    assert!(case.runs.interrupt(id.clone()).await.unwrap());
    case.settled(&id, 1).await;
    assert_eq!(case.runs().len(), 1);
    assert_eq!(case.idles(&id).await[0]["outcome"], "interrupted");
}

// One steered into the turn goes on with it, read before the switch or not.
#[tokio::test]
async fn a_message_steered_before_the_switch_is_told_once_and_stays_in_order() {
    for was_read in [true, false] {
        let mut case = Case::new_with(AgentKind::Codex, Some(AgentKind::Claude)).await;
        let id = case.under_way("ses_steer", None).await;
        case.says([tool("make", false)]).await;
        let sent = case.taken(&id, "also this").await;
        case.send(&id, "later", Delivery::Queue).await;
        case.switches(&id, "claude-code", "two").await;
        if was_read {
            case.says([read(&sent, MessageRead::Now)]).await;
        }
        case.says([tool("make", true)]).await;
        case.on(2).await;
        let told = case.runs()[1].clone();
        assert_eq!(told.matches("also this").count(), 1, "read {was_read}: {told}");
        let line = case.inbox(&id).await;
        assert_eq!(line.iter().map(|input| input.text.as_str()).collect::<Vec<_>>(), ["later"]);
        case.with(|script| script.mode = Mode::Replies);
        case.release(Outcome::Succeeded);
        case.settled(&id, 2).await;
        assert_eq!(case.runs()[2], "later");
        let shape = case.shape(&id).await;
        let at = |words: &str| shape.iter().positions_of(words);
        assert_eq!((at("> first").len(), at("> also this").len(), at("> later").len()), (1, 1, 1), "{shape:?}");
        assert!(at("> also this")[0] < at("> later")[0], "{shape:?}");
    }
}

trait Positions {
    fn positions_of(self, words: &str) -> Vec<usize>;
}

impl<'a, I: Iterator<Item = &'a String>> Positions for I {
    fn positions_of(self, words: &str) -> Vec<usize> {
        self.enumerate().filter(|(_, row)| *row == words).map(|(at, _)| at).collect()
    }
}

#[tokio::test]
async fn it_waits_for_a_summary_for_subagents_and_for_what_was_left_running() {
    let mut case = Case::new().await;
    let id = case.under_way("ses_waiting", None).await;
    case.says([TurnEvent::CompactionStarted]).await;
    assert_eq!(case.switches(&id, "codex-cli", "two").await, Some(SwitchWaits::Summary));
    case.runs_a_tool("in the summary").await;
    case.quiet().await;
    assert_eq!(case.stops(), 0);
    case.says([TurnEvent::CompactionEnded { succeeded: true }, step(), text("Again.")]).await;

    let child = case.store.background().begin_child(&id, "ses_child", true);
    assert_eq!(case.switches(&id, "codex-cli", "three").await, Some(SwitchWaits::Subagents(1)));
    case.runs_a_tool("beside a subagent").await;
    case.quiet().await;
    assert_eq!(case.stops(), 0);
    drop(child);

    case.with(|script| script.leave = Leave::LeftRunning);
    assert_eq!(case.switches(&id, "codex-cli", "four").await, Some(SwitchWaits::LeftRunning));
    case.runs_a_tool("beside a server").await;
    case.quiet().await;
    assert_eq!(case.stops(), 0);

    case.with(|script| script.leave = Leave::Now);
    case.runs_a_tool("alone").await;
    case.on(2).await;
    assert_eq!(case.ran()[1].1, "four");
}

#[tokio::test]
async fn an_agent_that_cannot_be_left_ends_its_turn_and_the_next_is_on_the_new_model() {
    let mut case = Case::new().await;
    let id = case.under_way("ses_never", None).await;
    case.with(|script| script.leave = Leave::Never);
    assert_eq!(case.switches(&id, "codex-cli", "two").await, Some(SwitchWaits::Turn));
    case.runs_a_tool("make").await;
    case.quiet().await;
    assert_eq!(case.stops(), 0);
    case.release(Outcome::Succeeded);
    case.settled(&id, 1).await;
    assert_eq!(case.runs().len(), 1);
    case.with(|script| script.mode = Mode::Replies);
    case.send(&id, "next", Delivery::Steer).await;
    case.settled(&id, 2).await;
    assert_eq!(case.ran()[1].1, "two");
}

#[tokio::test]
async fn one_at_rest_starts_nothing() {
    let case = Case::new().await;
    let id = case.create("ses_rest");
    assert_eq!(case.switches(&id, "codex-cli", "two").await, None);
    assert!(case.runs().is_empty());
}

// An update while it waits: the next resident goes on on the new model, once.
#[tokio::test]
async fn a_resident_that_takes_the_turn_up_goes_on_on_the_new_model() {
    let mut case = Case::new().await;
    let id = case.create("ses_update");
    // Disk writes during the switch must not use up the third retry's delay.
    // Let the clock advance through the exits, then check what was handed over.
    tokio::time::pause();
    let turn = case.waits_to_retry(&id).await;
    case.switches(&id, "codex-cli", "two").await;
    let handover = case.hands_over().await;
    tokio::time::resume();
    assert_eq!(handover.retries[&id].turn, turn);
    let before = case.runs().len();
    assert_eq!(before, 3);
    let _gone = case.next(handover).await;
    until("the turn goes on", || case.runs().len() == before + 1).await;
    assert_eq!(case.ran()[before], (turn, "two".to_owned()));
    assert!(case.runs()[before].contains("original work"), "{:?}", case.runs());
    assert_eq!(case.inbox(&id).await.len(), 1);
}

// Kuvo restarts and the turn goes on: the model it's on is still known by its own name, so picked
// again, or picked back, it's left alone.
#[tokio::test]
async fn a_turn_taken_up_again_is_still_on_its_own_model() {
    let mut case = Case::new_on(AgentKind::OpenCode).await;
    let id = case.create_on("ses_carried", "opencode-go");
    case.works(&id, None).await;
    let turn = case.ran()[0].0.clone();
    let handover = case.runs.hand_over([id.clone()].into_iter().collect()).await.unwrap();
    let note = serde_json::from_value(json!({"session": id, "from": 0, "turn": turn})).unwrap();
    let provider = kuvo_agents::accounts::Provider::parse("opencode-agent").unwrap();
    let update = Update { adopted: vec![kuvo_agents::runtime::AdoptedTurn { provider, note }], handover: Some(handover), ..Default::default() };
    case.store = SessionStore::new(case.root.join("agents/sessions"));
    let next = start_after(&case.root, &case.store, &case.script, AgentKind::OpenCode, update).await;
    let _before = std::mem::replace(&mut case.runs, next);
    let _its_end = case.with(|script| std::mem::take(&mut script.release));
    case.events = case.runs.events();
    case.on(2).await;
    until("the turn is taken up", || case.runs.running().contains(&id)).await;
    assert_eq!(case.picks(&id, "opencode-go", "two").await, Some(SwitchWaits::Step));
    assert_eq!(case.picks(&id, "opencode-go", "one").await, Some(SwitchWaits::Nothing));
    case.runs_a_tool("make").await;
    case.quiet().await;
    assert_eq!((case.stops(), case.runs().len()), (0, 2));
}

// So does a turn its agent began, which was handed nothing to have a receipt for.
#[tokio::test]
async fn a_turn_its_agent_began_goes_on_on_the_other_model() {
    let mut case = Case::new().await;
    let id = case.create("ses_ownswitch");
    case.with(|script| script.continuity = true);
    case.send(&id, "first", Delivery::Steer).await;
    case.settled(&id, 1).await;
    let own = case.with(|script| {
        script.mode = Mode::Works;
        script.own_turns.clone().unwrap()
    });
    assert!(own.offer(&id, "codex-cli").await);
    case.on(2).await;
    case.with(|script| script.mode = Mode::Replies);
    assert_eq!(case.switches(&id, "codex-cli", "two").await, Some(SwitchWaits::Step));
    case.runs_a_tool("make").await;
    case.settled(&id, 2).await;
    assert_eq!(case.idles(&id).await[1]["outcome"], "succeeded");
    let ran = case.ran();
    assert_eq!((ran.len(), &ran[1].0, ran[2].1.as_str()), (3, &ran[2].0, "two"));
}
