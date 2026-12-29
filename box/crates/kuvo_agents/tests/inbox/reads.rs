//! Where a message sent during a turn stands: where its agent read it, whatever the agent was
//! still writing as it got it, and once, whatever becomes of the turn.

use super::*;
use kuvo_agents::{
    inbox::{Synthetic, SavedReceipt},
    session::{Delivery as Said, ToolOutput, ToolState},
};

pub(super) fn text(delta: &str) -> TurnEvent {
    TurnEvent::TextDelta { kind: TextKind::Text, block: None, delta: delta.into() }
}

fn thinks(delta: &str) -> TurnEvent {
    TurnEvent::TextDelta { kind: TextKind::Reasoning, block: None, delta: delta.into() }
}

pub(super) fn step() -> TurnEvent {
    TurnEvent::StepStarted { model: None }
}

pub(super) fn tool(id: &str, done: bool) -> TurnEvent {
    let input = json!({"command": id});
    TurnEvent::Tool {
        id: id.into(),
        name: "shell".into(),
        state: if done {
            ToolState::Completed { input, content: vec![ToolOutput::Text("ok".into())] }
        } else {
            ToolState::Running { input }
        },
        metadata: Default::default(),
    }
}

pub(super) fn read(id: &str, read: MessageRead) -> TurnEvent {
    TurnEvent::Message { id: id.into(), read }
}

/// What a conversation shows, a line a row: a message by its words, a step by its text and tools.
fn shape(rows: &[Value]) -> Vec<String> {
    rows.iter()
        .filter_map(|row| match row["type"].as_str()? {
            "user" | "synthetic" => Some(format!("> {}", row["text"].as_str().unwrap_or(""))),
            "assistant" => {
                let parts: Vec<_> = row["content"].as_array()?.iter()
                    .filter_map(|part| part["text"].as_str().map(str::to_owned).or_else(|| part["name"].as_str().map(|name| format!("[{name}]"))))
                    .collect();
                Some(parts.join(" "))
            }
            "idle" => Some(row["outcome"].as_str().unwrap_or("").to_owned()),
            _ => None,
        })
        .filter(|row| !row.is_empty())
        .collect()
}

impl Case {
    /// The turn under way says `events`, in order.
    pub(super) async fn says(&self, events: impl IntoIterator<Item = TurnEvent>) {
        let sink = self.with(|script| script.sink.as_ref().and_then(std::sync::Weak::upgrade)).expect("a turn under way");
        for event in events {
            sink.event(EventEnvelope { position: None, delivery: Said::Live, event }).await.unwrap();
        }
    }

    /// A turn under way that has said "working", its agent taking what it's sent and saying
    /// `reads` as it does.
    pub(super) async fn under_way(&mut self, id: &str, reads: Option<MessageRead>) -> String {
        let id = self.create(id);
        self.works(&id, reads).await;
        id
    }

    /// One in a Git project of its own, whose `notes.txt` says "start".
    async fn in_project(&mut self, id: &str, reads: Option<MessageRead>) -> (String, PathBuf) {
        let id = self.create(id);
        let project = self.root.join("project");
        std::fs::create_dir_all(&project).unwrap();
        assert!(std::process::Command::new("git").args(["init", "-q"]).current_dir(&project).status().unwrap().success());
        std::fs::write(project.join("notes.txt"), "start").unwrap();
        let header = self.root.join("agents/sessions").join(&id).join("session.json");
        let mut saved: Value = serde_json::from_slice(&std::fs::read(&header).unwrap()).unwrap();
        saved["location"]["directory"] = json!(project);
        std::fs::write(header, saved.to_string()).unwrap();
        self.works(&id, reads).await;
        (id, project)
    }

    /// The messages offered to be edited, once `wanted` are.
    async fn offers(&self, id: &str, wanted: &[&str]) {
        let mut offered = Vec::new();
        for _ in 0..500 {
            let mut rows = self.rows(id).await;
            self.store.mark_editable(id, &mut rows, MessageOrder::OldestFirst).await;
            offered = rows.iter().filter(|row| row["canEdit"] == true)
                .map(|row| row["text"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
            if offered == wanted {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("offered {offered:?}, not {wanted:?}");
    }

    /// `message` edited and sent again.
    async fn edits(&mut self, id: &str, message: &str) -> Value {
        self.with(|script| script.mode = Mode::Replies);
        let words = Input::new(format!("{message}_edited"), "other words".into(), vec![], Delivery::Queue);
        self.runs.edit_resend(id.into(), message.into(), words, Arc::new(|text, _| (Vec::new(), text.into()))).await.unwrap()
    }

    pub(super) async fn works(&mut self, id: &str, reads: Option<MessageRead>) {
        self.with(|script| {
            script.mode = Mode::Works;
            script.steering = Steering::Takes;
            script.reads = reads;
            script.continuity = true;
        });
        self.send(id, "first", Delivery::Steer).await;
        let mut tries = 0;
        while !shape(&self.rows(id).await).contains(&"working".to_owned()) {
            tries += 1;
            assert!(tries < 500, "the turn never spoke");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// Sends one into the turn, which takes it.
    pub(super) async fn taken(&mut self, id: &str, words: &str) -> String {
        let sent = self.send(id, words, Delivery::Steer).await;
        self.is_taken(id, &sent).await;
        sent
    }

    async fn is_taken(&self, id: &str, sent: &str) {
        line_until(self, id, "the turn has it", |line| {
            line.iter().any(|input| input.id == sent && input.steer_receipt.as_ref().is_some_and(|receipt| receipt.taken))
        }).await;
    }

    pub(super) async fn shape(&self, id: &str) -> Vec<String> {
        shape(&self.rows(id).await)
    }

    /// Whether the agent's next turn is told `words`, sent before it.
    async fn told_next(&mut self, id: &str, words: &str) -> bool {
        let before = self.runs().len();
        self.with(|script| {
            script.mode = Mode::Replies;
            script.missed.clear();
        });
        self.send(id, "next", Delivery::Steer).await;
        until("the next turn", || self.runs().len() > before).await;
        let turns = self.runs();
        let told: Vec<_> = turns[before..].iter().filter(|turn| turn.contains(words)).collect();
        assert!(told.len() <= 1, "told twice: {turns:?}");
        told.len() == 1
    }

    /// Once `count` turns are over. (One sent just before would go into the turn that ends.)
    async fn over(&self, id: &str, count: usize) {
        for _ in 0..500 {
            if self.idles(id).await.len() == count && !self.runs.running().contains(id) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("{count} turns never ended");
    }
}

// The agent had already begun its next words when it got the message: they stay above it, and
// only what it says once it read it comes below.
#[tokio::test]
async fn what_it_was_writing_stays_above_the_message_and_the_answer_comes_below() {
    let mut case = Case::new().await;
    let id = case.under_way("ses_stretch", None).await;
    case.says([tool("make", false), tool("make", true), step(), text("Almost")]).await;
    let sent = case.taken(&id, "also this").await;
    // (Not in the conversation yet, and nothing takes it back or changes it any more.)
    assert_eq!(case.shape(&id).await[0], "> first");
    assert!(!case.shape(&id).await.contains(&"> also this".to_owned()));
    let listed = case.inbox(&id).await[0].listed(&id);
    assert_eq!((&listed["handedOver"], &listed["taken"], &listed["unconfirmed"]), (&json!(true), &json!(true), &Value::Null));
    assert_eq!(case.runs.cancel_input(id.clone(), sent.clone(), true).await.unwrap(), Cancelled::Busy);

    case.says([text(" done with the build."), read(&sent, MessageRead::Now), step(), text("On it.")]).await;
    line_until(&case, &id, "it's read", |line| line.is_empty()).await;
    case.release(Outcome::Succeeded);
    case.settled(&id, 1).await;
    assert_eq!(
        case.shape(&id).await,
        ["> first", "working [shell]", "Almost done with the build.", "> also this", "On it.", "succeeded"]
    );
    assert!(!case.told_next(&id, "also this").await, "its agent was told what it had read");
}

// An agent that takes a message and doesn't say when it reads it: after the step under way and its
// tools, never inside a sentence.
#[tokio::test]
async fn one_that_never_says_so_has_read_it_once_the_step_under_way_and_its_tools_ended() {
    let mut case = Case::new().await;
    let id = case.under_way("ses_step", Some(MessageRead::AfterStep)).await;
    case.says([text(" on one")]).await;
    case.taken(&id, "also this").await;
    case.says([text(" sentence."), tool("make", false), tool("make", true), text("Now yours.")]).await;
    // Its tools had ended as it got this one: the next words were asked for without it.
    case.says([tool("test", false), tool("test", true)]).await;
    case.taken(&id, "and that").await;
    case.says([text("Tests pass."), tool("lint", false), tool("lint", true), thinks("That too."), text("Both done.")]).await;
    // And one with no tool after it: thinking anew is another step.
    case.taken(&id, "last").await;
    case.says([text(" Really."), thinks("The last one."), text("Yes.")]).await;
    case.release(Outcome::Succeeded);
    case.settled(&id, 1).await;
    assert_eq!(
        case.shape(&id).await,
        [
            "> first", "working on one sentence. [shell]", "> also this",
            "Now yours. [shell] Tests pass. [shell]", "> and that", "That too. Both done. Really.", "> last", "The last one. Yes.", "succeeded",
        ]
    );
    assert!(case.inbox(&id).await.is_empty());
}

// The agent explicitly reports a missed message. However its turn ends,
// the message stands once and the next turn gets it.
#[tokio::test]
async fn one_reported_missed_stands_at_the_end_once_and_the_next_turn_is_told_it() {
    let failed = |kind: &str| Outcome::Failed(TurnError { kind: kind.into(), message: "It broke.".into(), status: None, limit: None });
    for (n, (says, end)) in [
        (None, Some(failed("connection"))),
        (None, Some(failed("limit"))),
        (None, Some(Outcome::Succeeded)),
        (Some(MessageRead::AfterStep), Some(failed("engine"))),
        // (No step came after the one it took it in: nothing says it read it.)
        (Some(MessageRead::AfterStep), Some(Outcome::Succeeded)),
        (None, None),
        (Some(MessageRead::AfterStep), None),
    ].into_iter().enumerate() {
        let mut case = Case::new().await;
        let id = case.under_way(&format!("ses_never{n}"), says).await;
        let sent = case.taken(&id, "also this").await;
        case.with(|s| s.missed = vec![sent]);
        match end.clone() {
            Some(end) => case.release(end),
            // (You stop it.)
            None => { case.runs.interrupt(id.clone()).await.unwrap(); }
        }
        case.settled(&id, 1).await;
        let shape = case.shape(&id).await;
        assert_eq!(shape[..3], ["> first", "working", "> also this"], "{n}: {shape:?}");
        assert!(case.inbox(&id).await.is_empty(), "{n}: it's still in line");
        assert!(case.told_next(&id, "also this").await, "{n}: its agent never heard it ({end:?})");
        assert_eq!(case.shape(&id).await.iter().filter(|row| *row == "> also this").count(), 1, "{n}");
    }
}

// It answers in plain text, with nothing that says it read the message: the question stands above
// all that can be its answer, no sentence is cut, and what it had said before stays above.
// The agent already accepted the message, so it gets no second copy.
#[tokio::test]
async fn one_answered_without_a_sign_stands_above_its_answer() {
    let ended = || TurnEvent::StepEnded { usage: None, finish: None, error: None };
    for (n, (before, after, stopped, wanted)) in [
        (vec![text(" on it.")], vec![text(" Tests"), text(" are next.")], false, vec!["working on it.", "> also this", "Tests are next."]),
        (vec![text(" on it.")], vec![text("Tests are next.")], true, vec!["working on it.", "> also this", "Tests are next."]),
        (vec![text(" on it. Almost thr")], vec![text("ough. Tests are next."), ended()], false,
            vec!["working on it.", "> also this", "Almost through. Tests are next."]),
        // (Mid-sentence from the start: all it said moves below.)
        (vec![], vec![text(" on it. Tests are next.")], false, vec!["> also this", "working on it. Tests are next."]),
        // After a tool, which it got it during or after.
        (vec![tool("make", false), tool("make", true)], vec![text("Tests are next.")], false, vec!["working [shell]", "> also this", "Tests are next."]),
        (vec![text(" on it."), thinks("Hm")], vec![text("Tests are next.")], false, vec!["working on it. Hm", "> also this", "Tests are next."]),
        // It said no more: it answered nothing.
        (vec![text(" on it.")], vec![text("\n"), ended()], false, vec!["working on it.\n", "> also this"]),
    ].into_iter().enumerate() {
        let mut case = Case::new().await;
        let id = case.under_way(&format!("ses_plain{n}"), Some(MessageRead::AfterStep)).await;
        case.says(before).await;
        case.taken(&id, "also this").await;
        case.says(after).await;
        if stopped {
            case.runs.interrupt(id.clone()).await.unwrap();
        } else {
            case.release(Outcome::Succeeded);
        }
        case.settled(&id, 1).await;
        let shape = case.shape(&id).await;
        assert_eq!(shape[1..shape.len() - 1], wanted, "{n}");
        assert!(!case.told_next(&id, "also this").await, "{n}: told twice");
        assert_eq!(case.shape(&id).await[..shape.len()], shape, "{n}: it moved");
        let told = case.runs().last().unwrap().clone();
        assert!(!told.contains("Tests are next."), "{n}: repeated answer: {told}");
    }
}

#[tokio::test]
async fn an_earlier_refusal_does_not_repeat_a_later_accepted_steer() {
    let mut case = Case::new().await;
    let id = case.under_way("ses_mixed", None).await;
    let missed = case.taken(&id, "one to carry").await;
    case.taken(&id, "already accepted").await;
    case.with(|s| s.missed = vec![missed]);
    case.release(Outcome::Succeeded);
    case.settled(&id, 1).await;
    assert!(case.told_next(&id, "one to carry").await);
    let next = case.runs().pop().unwrap();
    assert!(!next.contains("already accepted"), "{next}");
}

// Two of them, each above what it said since it got it.
#[tokio::test]
async fn two_answered_without_a_sign_stand_above_what_came_after_each() {
    let mut case = Case::new().await;
    let id = case.under_way("ses_plain_two", Some(MessageRead::AfterStep)).await;
    case.says([text(" on it.")]).await;
    case.taken(&id, "also this").await;
    case.says([text(" Tests are next. And")]).await;
    case.taken(&id, "and that").await;
    case.says([text(" then docs. All done.")]).await;
    case.release(Outcome::Succeeded);
    case.settled(&id, 1).await;
    assert_eq!(case.shape(&id).await, ["> first", "working on it.", "> also this", "Tests are next.", "> and that", "And then docs. All done.", "succeeded"]);
    assert!(!case.told_next(&id, "also this").await);
    assert!(!case.runs().last().unwrap().contains("and that"));
}

// Two messages keep the order they were sent in, whatever the agent says of each: nothing of the
// one it got between a tool and its last words, that it keeps it for its next turn, or that it read
// the later one.
#[tokio::test]
async fn two_keep_the_order_they_were_sent_in() {
    let ended = || TurnEvent::StepEnded { usage: None, finish: None, error: None };
    for (n, (first, second, wanted)) in [
        (MessageRead::AfterStep, MessageRead::AfterStep, vec!["> also this", "Tests are next.", "> and that", "Docs come last."]),
        (MessageRead::NextTurn, MessageRead::AfterStep, vec!["Tests are next.", "> also this", "> and that", "Docs come last."]),
        (MessageRead::AfterStep, MessageRead::Now, vec!["Tests are next. Do", "> also this", "> and that", "cs come last."]),
    ].into_iter().enumerate() {
        let mut case = Case::new().await;
        let id = case.under_way(&format!("ses_order{n}"), Some(first)).await;
        case.says([tool("make", false), tool("make", true)]).await;
        case.taken(&id, "also this").await;
        case.says([ended(), step(), text("Tests are next. Do")]).await;
        case.with(|script| script.reads = Some(second));
        case.send(&id, "and that", Delivery::Steer).await;
        until("the second", || case.with(|script| script.asked) == 2).await;
        line_until(&case, &id, "the turn has the second", |line| {
            line.iter().find(|input| input.text == "and that").is_none_or(|input| input.steer_receipt.as_ref().is_some_and(|receipt| receipt.taken))
        }).await;
        case.says([text("cs come last.")]).await;
        case.release(Outcome::Succeeded);
        case.settled(&id, 1).await;
        let shape = case.shape(&id).await;
        assert_eq!(shape[..2], ["> first", "working [shell]"], "{n}");
        assert_eq!(shape[2..shape.len() - 1], wanted, "{n}");
    }
}

// An agent that keeps it for its own next turn isn't told it by Kuvo too.
#[tokio::test]
async fn one_its_agent_keeps_for_its_next_turn_isnt_told_again() {
    let mut case = Case::new().await;
    let id = case.under_way("ses_keeps", Some(MessageRead::NextTurn)).await;
    case.taken(&id, "also this").await;
    case.release(Outcome::Succeeded);
    case.settled(&id, 1).await;
    assert_eq!(case.shape(&id).await, ["> first", "working", "> also this", "succeeded"]);
    assert!(!case.told_next(&id, "also this").await, "told twice");
}

// A receipt exists but the agent's Later event never reached the writer.
#[tokio::test]
async fn an_acceptance_without_a_read_event_is_checked_with_the_agent() {
    // The writer sees the acceptance, or leaves the message to the line actor.
    for (answer, late) in [(Some(false), false), (Some(true), false), (None, false), (Some(false), true)] {
        let mut case = Case::new().await;
        let id = case.under_way("ses_taken", None).await;
        case.with(|s| (s.receipts, s.resolve) = (true, answer));
        if late {
            let gate = Arc::new(Notify::new());
            case.with(|s| s.gate = Some(gate.clone()));
            case.send(&id, "also this", Delivery::Steer).await;
            until("the handoff", || case.with(|s| s.asked) == 1).await;
            case.release(Outcome::Succeeded);
            case.settled(&id, 1).await;
            gate.notify_one();
            line_until(&case, &id, "the late receipt", |line| line.is_empty()).await;
        } else {
            case.taken(&id, "also this").await;
            case.release(Outcome::Succeeded);
            case.over(&id, 1).await;
        }
        if answer.is_none() {
            line_until(&case, &id, "the unconfirmed steer", |line| line.first().is_some_and(|input|
                input.steer_receipt.as_ref().is_some_and(SavedReceipt::left_unconfirmed))).await;
        }
        assert_eq!(case.told_next(&id, "also this").await, answer == Some(false));
        assert_eq!(case.shape(&id).await.iter().filter(|row| *row == "> also this").count(), usize::from(answer.is_some()));
    }
}

// The turn writer goes away without collecting the steer. Its acceptance
// reached the line actor before Idle, the only receipt these agents give.
#[tokio::test]
async fn an_acceptance_without_a_native_receipt_survives_the_writer_going_away() {
    for kind in [AgentKind::Cursor, AgentKind::Antigravity] {
        let mut case = Case::new_on(kind).await;
        let id = case.create_on("ses_accepted", kind.provider());
        case.works(&id, None).await;
        let sent = case.taken(&id, "also this").await;
        let db = rusqlite::Connection::open(case.root.join("agents/sessions").join(&id).join("messages-v1.sqlite")).unwrap();
        db.execute_batch("CREATE TRIGGER lose_writer BEFORE INSERT ON message
            WHEN json_extract(NEW.body, '$.type') = 'assistant'
            BEGIN SELECT RAISE(ABORT, 'last step failed'); END;").unwrap();
        case.release(Outcome::Succeeded);
        turn_idle(&mut case.events, &id).await;
        db.execute_batch("DROP TRIGGER lose_writer").unwrap();
        assert!(case.inbox(&id).await.is_empty());
        assert_eq!(case.rows(&id).await.iter().filter(|row| row["id"] == sent).count(), 1);
        assert_eq!(case.with(|s| s.steered.clone()), ["also this"]);
    }
}

// Acceptance can arrive after the turn has ended.
#[tokio::test]
async fn one_taken_as_its_turn_ends_is_not_repeated() {
    let failed = Outcome::Failed(TurnError { kind: "limit".into(), message: "The limit.".into(), status: None, limit: None });
    for (n, end) in [Some(failed), Some(Outcome::Succeeded), None].into_iter().enumerate() {
        let mut case = Case::new().await;
        let id = case.under_way(&format!("ses_late{n}"), None).await;
        let gate = Arc::new(Notify::new());
        case.with(|script| script.gate = Some(gate.clone()));
        case.send(&id, "also this", Delivery::Steer).await;
        until("the handoff", || case.with(|script| script.asked) == 1).await;
        match end {
            Some(end) => case.release(end),
            None => { case.runs.interrupt(id.clone()).await.unwrap(); }
        }
        case.settled(&id, 1).await;
        gate.notify_one();
        line_until(&case, &id, "it's settled", |line| line.is_empty()).await;
        assert!(!case.told_next(&id, "also this").await, "{n}: told twice");
        assert_eq!(case.shape(&id).await.iter().filter(|row| *row == "> also this").count(), 1, "{n}");
    }
}

// The same with the next turn under way by then: that one never read it either.
#[tokio::test]
async fn one_taken_after_the_next_turn_began_is_not_repeated() {
    let mut case = Case::new().await;
    let id = case.under_way("ses_later", None).await;
    let gate = Arc::new(Notify::new());
    case.with(|script| script.gate = Some(gate.clone()));
    let late = case.send(&id, "also this", Delivery::Steer).await;
    until("the handoff", || case.with(|script| script.asked) == 1).await;
    case.release(Outcome::Succeeded);
    case.settled(&id, 1).await;
    case.send(&id, "second", Delivery::Steer).await;
    until("the second turn", || case.runs().len() == 2).await;
    gate.notify_one();
    case.is_taken(&id, &late).await;
    case.release(Outcome::Succeeded);
    case.settled(&id, 2).await;
    assert!(case.inbox(&id).await.is_empty());
    assert!(!case.told_next(&id, "also this").await);
}

// Its agent's process goes with the message taken: started again, it's told it where the agent said it
// missed it, named what it read and not this, or says so when asked. Where it can't say, the person does.
#[tokio::test]
async fn a_restarted_process_gets_the_steers_its_agent_never_read() {
    for (n, (says, missed, answer)) in [
        (None, true, None), (Some(MessageRead::Later), false, None), (None, false, Some(false)), (None, false, Some(true)), (None, false, None),
    ].into_iter().enumerate() {
        let mut case = Case::new().await;
        case.with(|s| (s.receipts, s.resolve) = (true, answer));
        let id = case.under_way("ses_exits", says).await;
        let sent = case.taken(&id, "also this").await;
        if missed {
            case.with(|s| s.missed = vec![sent.clone()]);
        }
        case.release(Outcome::AgentExited(None));
        until("the next attempt", || case.runs().len() == 2).await;
        case.with(|s| s.missed.clear());
        let told = missed || says.is_some() || answer == Some(false);
        assert_eq!(case.runs()[1].matches("also this").count(), usize::from(told), "{n}: {:?}", case.runs());
        if told {
            case.says([read(&sent, MessageRead::Now)]).await;
        } else if answer.is_none() {
            line_until(&case, &id, "it waits for the person", |line| line[0].steer_receipt.as_ref().unwrap().left_unconfirmed()).await;
        }
        case.release(Outcome::Succeeded);
        case.settled(&id, 1).await;
        let waits = !told && answer.is_none();
        assert_eq!(case.shape(&id).await.iter().filter(|row| *row == "> also this").count(), usize::from(!waits), "{n}");
        assert_eq!(case.inbox(&id).await.len(), usize::from(waits), "{n}");
    }
}

// It names what it reads (Codex), and its turn ends without it, however it ends: the message stands
// once, and the next turn is told it.
#[tokio::test]
async fn one_never_named_is_told_with_the_next_turn() {
    let failed = Outcome::Failed(TurnError { kind: "limit".into(), message: "The limit.".into(), status: None, limit: None });
    for (n, end) in [Some(failed), Some(Outcome::Succeeded), None].into_iter().enumerate() {
        let mut case = Case::new().await;
        let id = case.under_way(&format!("ses_unnamed{n}"), Some(MessageRead::Later)).await;
        let named = case.taken(&id, "one it read").await;
        case.taken(&id, "also this").await;
        case.says([read(&named, MessageRead::Now), step(), text("On it.")]).await;
        match end {
            Some(end) => case.release(end),
            None => { case.runs.interrupt(id.clone()).await.unwrap(); }
        }
        case.settled(&id, 1).await;
        assert!(case.told_next(&id, "also this").await, "{n}: never told");
        assert!(!case.runs().last().unwrap().contains("one it read"), "{n}: told twice");
        assert_eq!(case.shape(&id).await.iter().filter(|row| *row == "> also this").count(), 1, "{n}");
        case.over(&id, 2).await;
        assert!(!case.told_next(&id, "also this").await, "{n}: told again");
    }
}

// Send Now stops the turn before it read the one sent before: what goes now is told that too.
#[tokio::test]
async fn one_never_named_is_told_with_what_is_sent_now() {
    let mut case = Case::new().await;
    let id = case.under_way("ses_unnamed_now", Some(MessageRead::Later)).await;
    case.taken(&id, "also this").await;
    case.with(|s| s.mode = Mode::Replies);
    let now = case.send(&id, "now this", Delivery::Queue).await;
    case.runs.advance_line(id.clone(), now, true).await.unwrap();
    until("what was sent now", || case.runs().len() == 2).await;
    let told = case.runs()[1].clone();
    assert!(told.contains("now this") && told.matches("also this").count() == 1, "{told}");
}

// Two at once, read together or one by one, each said twice: each once, in the order they were read.
#[tokio::test]
async fn two_at_once_stand_where_each_was_read_and_once() {
    let mut case = Case::new().await;
    let id = case.under_way("ses_together", None).await;
    let (one, two) = (case.taken(&id, "one").await, case.taken(&id, "two").await);
    case.says([
        read(&one, MessageRead::Now), read(&two, MessageRead::Now), read(&one, MessageRead::Now),
        step(), text("Both."), read(&two, MessageRead::AfterStep), tool("make", false), tool("make", true),
    ]).await;
    let (three, four) = (case.taken(&id, "three").await, case.taken(&id, "four").await);
    case.says([read(&three, MessageRead::Now), step(), text("Third."), read(&four, MessageRead::Now), step(), text("Fourth.")]).await;
    case.release(Outcome::Succeeded);
    case.settled(&id, 1).await;
    assert_eq!(
        case.shape(&id).await,
        ["> first", "working", "> one", "> two", "Both. [shell]", "> three", "Third.", "> four", "Fourth.", "succeeded"]
    );
}

// Another agent's message, a wake-up, a command's result and one for a subagent by way of the agent
// that started it come the way yours does.
#[tokio::test]
async fn a_letter_a_wake_up_and_a_commands_result_stand_where_they_were_read_too() {
    let mut case = Case::new().await;
    let id = case.under_way("ses_kinds", None).await;
    let kinds = [
        json!({"parts": {"words": "letter", "mail": {"name": "Mira", "session": "ses_mira"}}}),
        json!({"note": {"sessions": ["ses_worker"]}}),
        json!({"wake": {"occurrence": "background-command:build", "summary": "The build ended."}}),
        json!({"relayedTo": "ses_child"}),
    ];
    for (n, kuvo) in kinds.into_iter().enumerate() {
        let sent = format!("msg_kind{n}");
        let mut input = Input::new(sent.clone(), format!("kind {n}"), vec![], Delivery::Steer);
        let metadata = json!({"kuvo": kuvo}).as_object().cloned();
        if n == 3 {
            input.synthetic = Some(Synthetic { description: None, metadata });
        } else {
            input.metadata = metadata;
        }
        case.runs.prompt(id.clone(), input, None).await.unwrap();
        case.is_taken(&id, &sent).await;
        case.says([text(&format!(" {n}.")), read(&sent, MessageRead::Now), step(), text(&format!("Read {n},"))]).await;
        line_until(&case, &id, "it's read", |line| line.is_empty()).await;
    }
    case.release(Outcome::Succeeded);
    case.settled(&id, 1).await;
    assert_eq!(
        case.shape(&id).await,
        ["> first", "working 0.", "> kind 0", "Read 0, 1.", "> kind 1", "Read 1, 2.", "> kind 2", "Read 2, 3.", "> kind 3", "Read 3,", "succeeded"]
    );
}

// Kuvo goes while the agent has a message it hasn't read, and the turn goes with it. The agent is
// asked: one it never read stands in the conversation once, and the next turn is told it.
#[tokio::test]
async fn one_unread_as_kuvo_restarts_is_settled_and_told() {
    for read in [false, true] {
        let mut case = Case::new().await;
        case.with(|script| (script.receipts, script.resolve) = (true, Some(read)));
        let id = case.under_way("ses_restarts", None).await;
        case.taken(&id, "also this").await;
        case.restart().await;
        // (Sent at once: it's told all the same.)
        assert_eq!(case.told_next(&id, "also this").await, !read);
        assert_eq!(case.shape(&id).await.iter().filter(|row| *row == "> also this").count(), 1);
        assert!(case.inbox(&id).await.is_empty());
    }
}

// The same where its agent can't say whether it read it: it waits as unconfirmed, never sent again
// and never shown as sent, and what the person sends next goes.
#[tokio::test]
async fn one_its_agent_cant_say_it_read_waits_for_the_person() {
    for receipts in [false, true] {
        let mut case = Case::new().await;
        case.with(|script| script.receipts = receipts);
        let id = case.under_way("ses_cant_say", None).await;
        case.taken(&id, "also this").await;
        case.restart().await;
        line_until(&case, &id, "it's unconfirmed", |line| line[0].steer_receipt.as_ref().unwrap().left_unconfirmed()).await;
        assert!(!case.told_next(&id, "also this").await);
        assert_eq!(case.inbox(&id).await.len(), 1);
        assert!(!case.shape(&id).await.contains(&"> also this".to_owned()));
        // Its agent can say after all.
        if receipts {
            case.over(&id, 2).await;
            case.with(|script| script.resolve = Some(true));
            line_until(&case, &id, "it's settled", |line| line.is_empty()).await;
            assert!(!case.told_next(&id, "also this").await);
        }
    }
}

// Kuvo goes just as the message's row is written, before it's out of the line. In the conversation
// it was read, unless it's noted there that its agent missed it.
#[tokio::test]
async fn one_written_but_not_out_of_the_line_as_kuvo_goes_is_told_if_it_was_missed() {
    for missed in [false, true] {
        let mut case = Case::new().await;
        let id = case.under_way("ses_between", None).await;
        let sent = case.taken(&id, "also this").await;
        if missed {
            case.store.edit_line(&id, |line| {
                let mut saved = serde_json::to_value(&line.inputs[0]).unwrap();
                saved["steerReceipt"]["missed"] = json!(true);
                line.inputs[0] = serde_json::from_value(saved).unwrap();
                ((), true)
            }).await.unwrap();
        }
        let row = json!({"type": "user", "id": sent, "text": "also this", "time": {"created": 1}});
        assert!(case.store.write_messages(&id, vec![row]).await.unwrap());
        case.restart().await;
        line_until(&case, &id, "it's settled", |line| line.is_empty()).await;
        assert_eq!(case.shape(&id).await.iter().filter(|row| *row == "> also this").count(), 1);
        assert_eq!(case.told_next(&id, "also this").await, missed);
    }
}

// Making way for another version, its turn over with it: the next one asks its agent, and it's told.
#[tokio::test]
async fn one_unread_as_kuvo_makes_way_is_settled_by_the_next_and_told() {
    let mut case = Case::new().await;
    case.with(|script| (script.receipts, script.resolve) = (true, Some(false)));
    let id = case.under_way("ses_makes_way", None).await;
    case.taken(&id, "also this").await;
    let handover = case.hands_over().await;
    let _before = case.next(handover).await;
    line_until(&case, &id, "it's settled", |line| line.is_empty()).await;
    assert_eq!(case.shape(&id).await.iter().filter(|row| *row == "> also this").count(), 1);
    assert!(case.told_next(&id, "also this").await);
}

// Kuvo restarts and the turn goes on, its agent a while in getting there: the message waits for
// it, and stands where it's read, below what the agent did before.
#[tokio::test]
async fn one_unread_as_its_turn_is_taken_up_again_stands_where_its_read() {
    for ends_unread in [false, true] {
        let mut case = Case::new().await;
        let id = case.under_way("ses_goes_on", None).await;
        let sent = case.taken(&id, "also this").await;
        let turn = case.with(|script| script.turns[0].0.clone());
        let handover = case.runs.hand_over([id.clone()].into_iter().collect()).await.unwrap();
        let opening = Arc::new(Notify::new());
        case.with(|script| script.opening = Some(opening.clone()));
        let note = serde_json::from_value::<TurnNote>(json!({"session": id, "from": 0, "turn": turn})).unwrap();
        let provider = kuvo_agents::accounts::Provider::parse("codex-cli").unwrap();
        let adopted = vec![kuvo_agents::runtime::AdoptedTurn { provider, note }];
        case.store = SessionStore::new(case.root.join("agents/sessions"));
        let next = start_after(&case.root, &case.store, &case.script, AgentKind::Codex, Update { adopted, handover: Some(handover) }).await;
        let _before = std::mem::replace(&mut case.runs, next);
        // (Kept, so that the turn ends only here: the process before is gone by then.)
        let _its_end = case.with(|script| std::mem::take(&mut script.release));
        case.events = case.runs.events();
        // (What waits is looked at again a second after a start.)
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert_eq!(case.shape(&id).await, ["> first", "working"], "settled before its turn went on");
        assert_eq!(case.inbox(&id).await.len(), 1);
        opening.notify_one();
        until("the turn goes on", || case.with(|script| script.spoke) == 2).await;
        case.says([tool("make", false), tool("make", true)]).await;
        if ends_unread {
            case.with(|s| s.missed = vec![sent.clone()]);
            case.release(Outcome::Succeeded);
            case.settled(&id, 1).await;
            assert_eq!(case.shape(&id).await, ["> first", "working [shell]", "> also this", "succeeded"]);
        } else {
            case.says([read(&sent, MessageRead::Now), step(), text("On it.")]).await;
            case.release(Outcome::Succeeded);
            case.settled(&id, 1).await;
            assert_eq!(case.shape(&id).await, ["> first", "working [shell]", "> also this", "On it.", "succeeded"]);
        }
        case.with(|script| script.opening = None);
        assert_eq!(case.told_next(&id, "also this").await, ends_unread);
    }
}

// Editing a message sent during a turn takes back what its agent did once it read it, and nothing
// that stands above it: not what it changed between your sending it and its reading it.
#[tokio::test]
async fn editing_one_takes_back_only_what_came_after_it_was_read() {
    for says in [None, Some(MessageRead::AfterStep)] {
        let mut case = Case::new().await;
        let (id, project) = case.in_project("ses_edits", says).await;
        let notes = project.join("notes.txt");
        case.says([tool("one", false)]).await;
        let sent = case.taken(&id, "also this").await;
        std::fs::write(&notes, "above").unwrap();
        case.says([tool("one", true)]).await;
        match says {
            None => case.says([read(&sent, MessageRead::Now), step()]).await,
            Some(_) => case.says([step(), thinks("And that.")]).await,
        }
        case.offers(&id, &["first", "also this"]).await;
        case.says([tool("two", false)]).await;
        std::fs::write(&notes, "below").unwrap();
        std::fs::write(project.join("new.txt"), "below").unwrap();
        case.says([tool("two", true), text("Done.")]).await;
        case.release(Outcome::Succeeded);
        case.settled(&id, 1).await;
        case.offers(&id, &["first", "also this"]).await;
        let status = case.runs.revert_status(&id, &sent).await.unwrap();
        assert_eq!((&status["canRestoreFiles"], &status["paths"]), (&json!(true), &json!(["new.txt", "notes.txt"])), "{says:?}: {status}");
        case.edits(&id, &sent).await;
        case.settled(&id, 1).await;
        assert_eq!(std::fs::read_to_string(&notes).unwrap(), "above", "{says:?}");
        assert!(!project.join("new.txt").exists());
        assert_eq!(case.shape(&id).await[..3], ["> first", "working [shell]", "> other words"]);
        // What that put back isn't taken for a change of yours: the one before still goes back.
        case.offers(&id, &["first", "other words"]).await;
        case.edits(&id, "msg_test00000001").await;
        case.settled(&id, 1).await;
        assert_eq!(std::fs::read_to_string(&notes).unwrap(), "start", "{says:?}");
    }
}

// One never read has nothing of its own to take back, and those before it can still be undone to.
#[tokio::test]
async fn editing_one_never_read_takes_nothing_back() {
    for late in [false, true] {
        let mut case = Case::new().await;
        let (id, project) = case.in_project("ses_edits_unread", None).await;
        let notes = project.join("notes.txt");
        let gate = Arc::new(Notify::new());
        let sent = if late {
            case.with(|script| script.gate = Some(gate.clone()));
            let sent = case.send(&id, "also this", Delivery::Steer).await;
            until("the handoff", || case.with(|script| script.asked) == 1).await;
            sent
        } else {
            case.taken(&id, "also this").await
        };
        case.says([tool("one", false)]).await;
        std::fs::write(&notes, "above").unwrap();
        case.says([tool("one", true)]).await;
        case.runs.interrupt(id.clone()).await.unwrap();
        case.settled(&id, 1).await;
        if late {
            // (Its row came with its turn over: nobody can say what the files were.)
            gate.notify_one();
            line_until(&case, &id, "it's settled", |line| line.is_empty()).await;
            case.offers(&id, &["first"]).await;
            let status = case.runs.revert_status(&id, &sent).await.unwrap();
            assert_eq!(status["canRestoreFiles"], false);
            assert!(status["warning"].as_str().unwrap().starts_with("Kuvo can't tell what the files were"), "{status}");
        } else {
            case.offers(&id, &["first", "also this"]).await;
            case.edits(&id, &sent).await;
            case.settled(&id, 1).await;
        }
        assert_eq!(std::fs::read_to_string(&notes).unwrap(), "above");
        case.edits(&id, "msg_test00000001").await;
        turn_idle(&mut case.events, &id).await;
        assert_eq!(std::fs::read_to_string(&notes).unwrap(), "start");
    }
}

// One left in the line that nobody can settle any more is yours to take out.
#[tokio::test]
async fn one_left_unconfirmed_can_be_removed() {
    let mut case = Case::new().await;
    let id = case.create("ses_left");
    let mut left = Input::new("msg_left".into(), "maybe".into(), vec![], Delivery::Steer);
    left.steer_receipt = Some(serde_json::from_value::<SavedReceipt>(json!({
        "provider": "codex-cli", "unconfirmed": true,
        "receipt": {"thread": "", "turn": "", "message": "msg_left"},
    })).unwrap());
    let file = case.root.join("agents/sessions").join(&id).join("agent.json");
    std::fs::write(file, json!({"inbox": [left]}).to_string()).unwrap();
    case.restart().await;
    line_until(&case, &id, "it's listed", |line| line.first().is_some_and(|input| input.listed(&id)["unconfirmed"] == true)).await;
    assert_eq!(case.runs.cancel_input(id.clone(), "msg_left".into(), true).await.unwrap(), Cancelled::Removed);
    assert!(case.inbox(&id).await.is_empty() && case.runs().is_empty());
}

// Given to a turn under way, it's not in the conversation: a later round of the same wake-up goes, and
// it stays.
#[tokio::test]
async fn one_left_unconfirmed_stays_as_its_next_round_goes() {
    let mut case = Case::new().await;
    let id = case.create("ses_left");
    let round = |id: &str, occurrence: &str| {
        let mut wake = Input::new(id.into(), "Every day".into(), vec![], Delivery::Queue);
        wake.metadata = json!({"kuvo": {"person": false, "wake": {"occurrence": occurrence}}}).as_object().cloned();
        wake
    };
    let mut left = round("msg_left", "1-Often1-1d");
    left.steer_receipt = Some(serde_json::from_value::<SavedReceipt>(json!({
        "provider": "codex-cli", "unconfirmed": true,
        "receipt": {"thread": "", "turn": "", "message": "msg_left"},
    })).unwrap());
    let file = case.root.join("agents/sessions").join(&id).join("agent.json");
    std::fs::write(file, json!({"inbox": [left]}).to_string()).unwrap();
    case.restart().await;
    line_until(&case, &id, "it waits for the person", |line| line.first().is_some_and(|input| input.listed(&id)["unconfirmed"] == true)).await;
    case.runs.prompt(id.clone(), round("msg_next", "2-Often1-1d"), None).await.unwrap();
    until("the next round goes", || case.runs().len() == 1).await;
    assert!(case.inbox(&id).await.iter().any(|input| input.id == "msg_left"));
}

/// `file` saved with `words`, `after` seconds from now: apart from every tool's time.
fn saves(file: &Path, words: &str, after: u64) {
    std::fs::write(file, words).unwrap();
    let at = std::time::SystemTime::now() + Duration::from_secs(after);
    std::fs::File::options().write(true).open(file).unwrap().set_modified(at).unwrap();
}

// Only what the agent changed goes back: a file you saved yourself while it worked, one you changed
// since, and one you made stay as they are, and what's asked before says which.
#[tokio::test]
async fn editing_one_leaves_the_files_you_changed_yourself() {
    let mut case = Case::new().await;
    let (id, project) = case.in_project("ses_yours", None).await;
    let file = |name: &str| project.join(name);
    case.says([tool("one", false)]).await;
    std::fs::write(file("notes.txt"), "the agent's").unwrap();
    std::fs::write(file("made.txt"), "the agent's").unwrap();
    std::fs::write(file("both.txt"), "the agent's").unwrap();
    case.says([tool("one", true)]).await;
    saves(&file("yours.txt"), "yours", 30);
    // (One that only reads changes nothing itself.)
    let reads = |done| match tool("two", done) {
        TurnEvent::Tool { id, state, metadata, .. } => TurnEvent::Tool { id, name: "read".into(), state, metadata },
        _ => unreachable!(),
    };
    case.says([reads(false)]).await;
    case.says([reads(true)]).await;
    case.says([text("Done.")]).await;
    case.release(Outcome::Succeeded);
    case.settled(&id, 1).await;
    case.offers(&id, &["first"]).await;
    saves(&file("both.txt"), "yours since", 60);

    let status = case.runs.revert_status(&id, "msg_test00000001").await.unwrap();
    assert_eq!((&status["paths"], &status["left"]), (&json!(["made.txt", "notes.txt"]), &json!(["both.txt", "yours.txt"])), "{status}");
    assert_eq!(status["warning"], "both.txt and yours.txt stay as they are now: they may have changes the agent didn’t make.");
    // The edit's answer says it too, also to who asks again after losing it.
    for _ in 0..2 {
        let answer = case.edits(&id, "msg_test00000001").await;
        assert_eq!(answer, json!({"id": "msg_test00000001_edited", "warning": status["warning"], "left": status["left"]}));
    }
    turn_idle(&mut case.events, &id).await;
    let now = |name: &str| std::fs::read_to_string(file(name)).ok();
    assert_eq!(now("notes.txt").as_deref(), Some("start"));
    assert_eq!(now("made.txt"), None);
    assert_eq!(now("yours.txt").as_deref(), Some("yours"));
    assert_eq!(now("both.txt").as_deref(), Some("yours since"));
}

// A tool that waits for you to allow it changes nothing yet, however long you take: what you save
// meanwhile is yours.
#[tokio::test]
async fn editing_one_leaves_what_you_saved_while_a_tool_waited_for_you() {
    let mut case = Case::new().await;
    let (id, project) = case.in_project("ses_asked", None).await;
    case.says([tool("one", false)]).await;
    let sink = case.with(|script| script.sink.as_ref().and_then(std::sync::Weak::upgrade)).unwrap();
    let asked = tokio::spawn(async move {
        sink.permission(kuvo_agents::session::PermissionAsk {
            id: "ask".into(),
            tool_call_id: Some("one".into()),
            action: "kuvo_watch_for_change".into(),
            resources: vec!["*".into()],
            save: Vec::new(),
            message: None,
            metadata: Default::default(),
            // (Its agent asks: that always reaches you.)
            already_weighed: true,
            unclassified: false,
        }).await
    });
    let pending = case.runs.asks().pending();
    until("the ask", || !pending.borrow().is_empty()).await;
    std::fs::write(project.join("yours.txt"), "yours").unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let key = pending.borrow().keys().next().unwrap().clone();
    case.runs.reply_permission(key, kuvo_agents::session::Decision::Once, || false).await.unwrap();
    asked.await.unwrap().unwrap();
    std::fs::write(project.join("notes.txt"), "the agent's").unwrap();
    case.says([tool("one", true), text("Done.")]).await;
    case.release(Outcome::Succeeded);
    case.settled(&id, 1).await;
    case.offers(&id, &["first"]).await;
    let status = case.runs.revert_status(&id, "msg_test00000001").await.unwrap();
    assert_eq!((&status["paths"], &status["left"]), (&json!(["notes.txt"]), &json!(["yours.txt"])), "{status}");
}

// Nothing in a conversation passes for the person's by leaving its mark out, waiting or read, and
// once Kuvo has started again.
#[tokio::test]
async fn what_comes_without_a_mark_is_kept_as_not_the_persons() {
    let mut case = Case::new().await;
    let id = case.under_way("ses_marks", None).await;
    for (sent, metadata) in [
        ("msg_yours", json!({"kuvo": {"person": true}})),
        ("msg_later", json!({"kuvo": {"hologram": {}}})),
        ("msg_plain", Value::Null),
    ] {
        let mut input = Input::new(sent.into(), sent.into(), vec![], Delivery::Steer);
        input.metadata = metadata.as_object().cloned();
        case.runs.prompt(id.clone(), input, None).await.unwrap();
        case.is_taken(&id, sent).await;
        let waiting = case.inbox(&id).await;
        let waiting = waiting.iter().find(|input| input.id == sent).unwrap();
        assert_eq!(waiting.metadata.as_ref().unwrap()["kuvo"]["person"], sent == "msg_yours", "{sent} waiting");
        case.says([read(sent, MessageRead::Now), step(), text("Read.")]).await;
        line_until(&case, &id, "it's read", |line| line.is_empty()).await;
    }
    case.release(Outcome::Succeeded);
    case.settled(&id, 1).await;
    case.store = SessionStore::new(case.root.join("agents/sessions"));
    let rows = case.rows(&id).await;
    for sent in ["msg_yours", "msg_later", "msg_plain"] {
        let row = rows.iter().find(|row| row["id"] == sent).expect(sent);
        assert_eq!(row["metadata"]["kuvo"]["person"], sent == "msg_yours", "{sent} read");
    }
}
