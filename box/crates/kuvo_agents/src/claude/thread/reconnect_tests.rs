//! A Claude Code turn when only the connection to its holder drops. Real: the holder (the
//! stand-in, a real holder with no process under it), the conversation's actor, its link and the
//! holder's journal. The test plays Claude Code on the holder's far side, and the wire between the
//! conversation and the holder is one it can cut.

use super::*;
use crate::{
    hold::{
        HoldKind, Replay,
        stand_in::{StandIn, Wire},
    },
    session::{Answer, AskSink, Decision, PermissionAsk, PermissionReply, Preflight, QuestionAsk},
};
use std::sync::Mutex as Plain;

/// The conversation's side of the turn: what it showed, and how the turn ended.
#[derive(Default)]
struct Shown {
    asks: Plain<Vec<String>>,
    finished: Plain<Vec<Outcome>>,
    /// How many of its turn's events it heard of.
    events: Plain<usize>,
    /// Shown asks are answered only once this is open.
    answer: Option<watch::Receiver<bool>>,
}

struct Sink(Arc<Shown>);

impl AskSink for Sink {
    fn preflight(&self, _: PermissionAsk, _: bool) -> AdapterCall<'_, Preflight> {
        Box::pin(async { Ok(Preflight::NoOverride) })
    }
    fn permission(&self, ask: PermissionAsk) -> AdapterCall<'_, PermissionReply> {
        self.0.asks.lock().unwrap().push(ask.id);
        let mut answer = self.0.answer.clone();
        Box::pin(async move {
            if let Some(answer) = &mut answer {
                let _ = answer.wait_for(|open| *open).await;
            }
            Ok(Decision::Once.into())
        })
    }
    fn question(&self, _: QuestionAsk) -> AdapterCall<'_, Answer> {
        Box::pin(async { Ok(Answer::Dismissed { reason: None }) })
    }
    fn cancel_ask<'a>(&'a self, _: &'a str) -> AdapterCall<'a, ()> {
        Box::pin(async { Ok(()) })
    }
}

impl TurnSink for Sink {
    fn event(&self, envelope: EventEnvelope) -> AdapterCall<'_, ()> {
        *self.0.events.lock().unwrap() += 1;
        if let TurnEvent::Finished(result) = envelope.event {
            self.0.finished.lock().unwrap().push(result.outcome);
        }
        Box::pin(async { Ok(()) })
    }
    fn save_state(&self, _: VendorState) -> AdapterCall<'_, ()> {
        Box::pin(async { Ok(()) })
    }
}

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(20), async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("never came: {what}"));
}

/// Claude Code's side of the holder.
struct Claude(StandIn);

impl Claude {
    /// The next line it heard that isn't a note of the conversation's own.
    async fn hear(&mut self) -> Value {
        self.0.hear().await
    }

    async fn say(&self, message: Value) {
        self.0.say(&message.to_string()).await;
    }

    /// Hears `initialize` and answers it as it does in a turn, listing `asking` as what it's still
    /// asking.
    async fn initialized(&mut self, asking: &[Value]) {
        let heard = self.hear().await;
        assert_eq!(heard["request"]["subtype"], "initialize", "heard {heard}");
        self.say(json!({"type":"control_response","response":{
            "subtype":"success", "request_id":heard["request_id"],
            "response":{"session_state":"running"},
            "pending_permission_requests":asking,
        }}))
        .await;
    }

    /// Says something in the turn, and waits until the conversation showed it: by then it heard
    /// everything said before, so nothing it sent before is in doubt.
    async fn speaks(&self, shown: &Shown) {
        let before = *shown.events.lock().unwrap();
        self.say(json!({"type":"assistant", "message":{"role":"assistant",
            "content":[{"type":"text","text":"Looking."}]}}))
            .await;
        until("what it said shown", || {
            *shown.events.lock().unwrap() > before
        })
        .await;
    }

    /// Whatever it heard so far and hasn't read.
    fn unread(&mut self) -> Vec<Value> {
        std::iter::from_fn(|| self.0.heard.try_recv().ok())
            .map(|line| serde_json::from_str(&line).unwrap())
            .collect()
    }
}

fn ask(request: &str, tool: &str, command: &str) -> Value {
    json!({"type":"control_request", "request_id":request, "request":{
        "subtype":"can_use_tool", "tool_name":"Bash", "input":{"command":command},
        "tool_use_id":tool,
    }})
}

fn result() -> Value {
    json!({"type":"result", "subtype":"success", "is_error":false, "result":"Done."})
}

/// A turn that a conversation took up from the holder, under way.
async fn turn_under_way(
    shown: Arc<Shown>,
) -> (Wire, Claude, Arc<dyn ActiveTurn>, tempfile::TempDir) {
    recovered_turn(shown, false).await
}

async fn recovered_turn(
    shown: Arc<Shown>,
    pending_task: bool,
) -> (Wire, Claude, Arc<dyn ActiveTurn>, tempfile::TempDir) {
    let scratch = tempfile::tempdir().unwrap();
    let (wire, agent) = Wire::start_as(HoldKind::ControlJson).await;
    let mut claude = Claude(agent);
    let mut controller = wire
        .holders
        .adopt(&claude.0.record(), Replay::Idle)
        .await
        .unwrap();
    let model = ModelRef {
        provider: "claude-code".into(),
        id: "sonnet".into(),
        variant: None,
    };
    let mut note = TurnNote {
        session: "ses_claude".into(),
        from: 0,
        replay_gap: false,
        turn: Some("turn_one".into()),
        request: None,
        earlier: Vec::new(),
        sent_at: None,
        state: Some(json!({ "model": model })),
    };
    if pending_task {
        controller.input.noted_input = false;
        note.state.as_mut().unwrap()["taskNotifications"] = json!([{"task_id":"task_probe"}]);
    }
    let home = scratch.path().join("home");
    let directory = scratch.path().join("project");
    fs::create_dir_all(&directory).unwrap();
    let program = Program::new(
        kuvo_store::home::Home::new(home.clone()).unwrap(),
        home.join("unused-holder"),
        "default".into(),
        Some(scratch.path().join("claude-config")),
    );
    let conversation = Conversation::spawn(
        program,
        Catalog::new(scratch.path().join("models.json"), None).unwrap(),
        "claude-code".into(),
        None,
        SessionContext {
            session_id: "ses_claude".into(),
            directory,
            state: VendorState::new(),
            background: Default::default(),
            person_waits: Default::default(),
            own_turns: Default::default(),
            completion_inbox: None,
        },
        // (Under this resident's Claude Code: it isn't retired as outdated.)
        Some(Recovery::new(controller, Some(note.clone()), Some(0), None)),
    );
    let turn = conversation
        .start(
            TurnInput {
                id: "turn_one".into(),
                kind: TurnKind::Recover { note },
                model,
                instructions: "Be brief.".into(),
                permissions: crate::session::PermissionMode::AskFirst,
                plan: false,
                start_cancel: CancellationToken::new(),
                bot: false,
            },
            Arc::new(Sink(shown)),
        )
        .await
        .unwrap();
    // Taken over: Claude Code is asked what it's still asking, as a new resident asks it.
    if pending_task {
        let request = claude.hear().await;
        assert_eq!(request["request"]["subtype"], "initialize");
        wire.lose_writes(0);
        claude.say(json!({"type":"control_response","response":{
            "subtype":"success", "request_id":request["request_id"],
            "response":{"session_state":"idle"}, "pending_permission_requests":[],
        }})).await;
    } else {
        claude.initialized(&[]).await;
    }
    (wire, claude, turn, scratch)
}

/// The holder has the conversation's last note: nothing it wrote is in doubt.
async fn noted(claude: &Claude, key: &str, previous: Option<Value>) {
    until("the conversation's note", || {
        claude
            .0
            .record()
            .meta
            .get(key)
            .is_some_and(|value| Some(value) != previous.as_ref())
    })
    .await;
}

#[tokio::test]
async fn a_claude_turn_goes_on_when_only_its_connection_drops_and_finishes_once() {
    let shown = Arc::new(Shown::default());
    let (wire, mut claude, _turn, _scratch) = turn_under_way(shown.clone()).await;
    claude.speaks(&shown).await;
    wire.cut(0);

    // The same holder, taken up again: Claude Code says what it's asking (nothing).
    claude.initialized(&[]).await;
    claude.speaks(&shown).await;
    claude.say(result()).await;
    until("the turn's end", || {
        !shown.finished.lock().unwrap().is_empty()
    })
    .await;
    let finished = shown.finished.lock().unwrap().clone();
    assert!(
        matches!(finished.as_slice(), [Outcome::Succeeded]),
        "{finished:?}"
    );
    assert_eq!(claude.unread(), Vec::<Value>::new());
}

#[tokio::test]
async fn a_second_drop_before_initialize_answers_preserves_the_turn_and_current_ask() {
    let shown = Arc::new(Shown::default());
    let (wire, mut claude, _turn, _scratch) = turn_under_way(shown.clone()).await;
    claude.speaks(&shown).await;
    wire.cut(0);
    let first = claude.hear().await;
    assert_eq!(first["request"]["subtype"], "initialize");
    until("the holder recorded the request", || {
        claude.0.record().meta.get("claudeSaid") == Some(&first["request_id"])
    })
    .await;
    wire.cut(wire.connected() - 1);
    let second = claude.hear().await;
    assert_eq!(second["request"]["subtype"], "initialize");
    assert_ne!(first["request_id"], second["request_id"]);
    for (request, asks) in [
        (first, vec![ask("old", "old_tool", "pwd")]),
        (second, vec![ask("current", "current_tool", "ls")]),
    ] {
        claude
            .say(json!({"type":"control_response","response":{
                "subtype":"success","request_id":request["request_id"],
                "pending_permission_requests":asks
            }}))
            .await;
    }
    assert_eq!(claude.hear().await["response"]["request_id"], "current");
    claude.say(result()).await;
    until("the turn's end", || {
        !shown.finished.lock().unwrap().is_empty()
    })
    .await;
    assert!(matches!(
        shown.finished.lock().unwrap().as_slice(),
        [Outcome::Succeeded]
    ));
    assert_eq!(shown.asks.lock().unwrap().len(), 1);
    assert!(claude.unread().is_empty());
}

#[tokio::test]
async fn taken_up_again_mid_turn_it_leaves_your_turn_and_what_ended_meanwhile_alone() {
    let shown = Arc::new(Shown::default());
    let (wire, mut claude, _turn, _scratch) = turn_under_way(shown.clone()).await;
    // A command it runs in the background ends while your turn goes on: its end waits for after it.
    claude
        .say(
            json!({"type":"assistant", "message":{"id":"background", "role":"assistant",
            "content":[{"type":"tool_use", "id":"background-call", "name":"Bash",
                "input":{"command":"make", "run_in_background":true}}]}}),
        )
        .await;
    claude
        .say(
            json!({"type":"system", "subtype":"task_started", "task_id":"background-task",
            "task_type":"local_bash", "tool_use_id":"background-call", "description":"make",
            "is_backgrounded":true}),
        )
        .await;
    claude
        .say(json!({"type":"system", "subtype":"task_notification",
            "task_id":"background-task", "tool_use_id":"background-call", "status":"completed",
            "summary":"make finished"}))
        .await;
    claude.speaks(&shown).await;
    wire.cut(0);

    // Taken up again: Claude Code says what it's asking (nothing), and that it's at work.
    claude.initialized(&[]).await;
    claude.speaks(&shown).await;
    claude.say(result()).await;
    until("the turn's end", || {
        !shown.finished.lock().unwrap().is_empty()
    })
    .await;
    let finished = shown.finished.lock().unwrap().clone();
    assert!(
        matches!(finished.as_slice(), [Outcome::Succeeded]),
        "{finished:?}"
    );
    let interrupts: Vec<_> = claude
        .unread()
        .into_iter()
        .filter(|heard| heard["request"]["subtype"] == "interrupt")
        .collect();
    assert_eq!(
        interrupts,
        Vec::<Value>::new(),
        "your turn was never stopped"
    );
}

#[tokio::test]
async fn an_ask_made_while_the_connection_was_down_is_shown_once_and_answered_once() {
    let (open, answer) = watch::channel(false);
    let shown = Arc::new(Shown {
        answer: Some(answer),
        ..Default::default()
    });
    let (wire, mut claude, _turn, _scratch) = turn_under_way(shown.clone()).await;
    claude.speaks(&shown).await;
    // One shown before the connection drops, still waiting for the person.
    let before = ask("req_before", "toolu_before", "ls");
    claude.say(before.clone()).await;
    until("the first ask shown", || {
        shown.asks.lock().unwrap().len() == 1
    })
    .await;

    // While nothing reaches the holder, Claude Code asks again.
    wire.open(false);
    wire.cut(0);
    let during = ask("req_during", "toolu_during", "rm -r build");
    claude.say(during.clone()).await;
    until("the holder took it", || claude.0.journaled("toolu_during")).await;
    wire.open(true);

    claude.initialized(&[before, during]).await;
    until("the second ask shown", || {
        shown.asks.lock().unwrap().len() == 2
    })
    .await;
    open.send_replace(true);
    let mut answered = vec![
        claude.hear().await["response"]["request_id"].clone(),
        claude.hear().await["response"]["request_id"].clone(),
    ];
    answered.sort_by_key(Value::to_string);
    assert_eq!(answered, [json!("req_before"), json!("req_during")]);

    claude.say(result()).await;
    until("the turn's end", || {
        !shown.finished.lock().unwrap().is_empty()
    })
    .await;
    assert_eq!(
        *shown.asks.lock().unwrap(),
        // (Named by their holder, the same as each is listed again.)
        [
            "claude-0123456789ab-toolu_before",
            "claude-0123456789ab-toolu_during"
        ],
        "each shown once"
    );
    assert!(matches!(
        shown.finished.lock().unwrap().as_slice(),
        [Outcome::Succeeded]
    ));
    assert_eq!(claude.unread(), Vec::<Value>::new(), "each answered once");
}

#[tokio::test]
async fn a_message_nothing_shows_arrived_is_never_sent_again_and_the_turn_ends_as_lost() {
    let shown = Arc::new(Shown::default());
    let (mut wire, mut claude, turn, _scratch) = turn_under_way(shown.clone()).await;
    let steer = |id: &str, text: &str| Prompt {
        id: id.into(),
        text: text.into(),
        files: Vec::new(),
        synthetic: false,
        card_answer: None,
    };

    claude.speaks(&shown).await;
    // One that arrived, with the note after it: the turn goes on after the drop.
    let previous = claude.0.record().meta.get("claudeSaid").cloned();
    assert!(matches!(
        turn.steer(steer("msg_first", "Use tabs.")).await.unwrap(),
        Steer::Accepted
    ));
    let heard = claude.hear().await;
    assert_eq!(heard["message"]["content"][0]["text"], "Use tabs.");
    noted(&claude, "claudeSaid", previous).await;
    wire.cut(0);
    claude.initialized(&[]).await;
    claude.speaks(&shown).await;

    // One whose arrival nothing shows: the connection is lost as it goes.
    let said = claude.0.record().meta["claudeSaid"].clone();
    let now = wire.connected() - 1;
    wire.lose_writes(now);
    assert!(matches!(
        turn.steer(steer("msg_second", "Also spaces."))
            .await
            .unwrap(),
        Steer::Accepted
    ));
    wire.lost("Also spaces.").await;
    wire.cut(now);

    until("the turn's end", || {
        !shown.finished.lock().unwrap().is_empty()
    })
    .await;
    let finished = shown.finished.lock().unwrap().clone();
    assert!(
        matches!(finished.as_slice(), [Outcome::Failed(error)] if error.kind == "agent-connection-lost"),
        "{finished:?}"
    );
    assert_eq!(claude.0.record().meta["claudeSaid"], said);
    assert_eq!(claude.unread(), Vec::<Value>::new(), "never sent again");
}

#[tokio::test]
async fn a_task_continuation_reaches_an_old_holder_before_its_sent_marker() {
    let (mut wire, claude, _turn, _scratch) =
        recovered_turn(Arc::new(Shown::default()), true).await;
    // Retain just the first complete frame as if the resident crashed before
    // the second. The holder must still have pending tasks or have the prompt.
    let first = wire.first_lost_input().await;
    wire.cut(0);
    let prompt: Value = serde_json::from_str(first["i"].as_str()
        .expect("marked sent before the prompt reached Claude Code")).unwrap();
    assert_eq!(prompt["type"], "user");
    assert!(prompt.to_string().contains("task_probe"));
    claude.0.finish().await;
}
