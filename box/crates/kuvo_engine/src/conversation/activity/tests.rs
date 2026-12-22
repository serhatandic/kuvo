use super::*;
use pace::{BEHIND, HOLD};

/// One turn, told what its agent says at the times given (ms from its start), as a client sees it.
struct Heard {
    turns: Turns,
    lines: Activities,
    changes: broadcast::Receiver<(String, Value)>,
    start: Instant,
    seen: Vec<(u64, Value)>,
}

const SES: &str = "ses_a";

impl Heard {
    fn new() -> Self {
        let lines = Activities::default();
        let changes = lines.changes.subscribe();
        let mut heard = Self { turns: Turns::default(), lines, changes, start: Instant::now(), seen: Vec::new() };
        heard.say(0, "session.execution.started", json!({}));
        heard
    }

    fn at(&self, ms: u64) -> Instant {
        self.start + Duration::from_millis(ms)
    }

    /// Only the timers a real box sets go off, up to `ms`.
    async fn until(&mut self, ms: u64) {
        while let Some(next) = self.turns.next(Instant::now()).filter(|next| *next <= self.at(ms)) {
            tokio::time::advance(next.saturating_duration_since(Instant::now())).await;
            self.tell(None);
        }
        tokio::time::advance(self.at(ms).saturating_duration_since(Instant::now())).await;
    }

    fn tell(&mut self, streamed: Option<Duration>) {
        self.lines.tell(&mut self.turns, |_| streamed, Instant::now());
        let ms = Instant::now().duration_since(self.start).as_millis() as u64;
        while let Ok((session, said)) = self.changes.try_recv() {
            assert_eq!(session, SES);
            self.seen.push((ms, said));
        }
    }

    fn say(&mut self, _ms: u64, kind: &str, data: Value) {
        self.turns.hear(SES, kind, &data, Instant::now());
        self.tell(None);
    }

    async fn then(&mut self, ms: u64, kind: &str, data: Value) {
        self.until(ms).await;
        self.say(ms, kind, data);
    }

    async fn tool(&mut self, from: u64, to: u64, id: &str, name: &str) {
        self.then(from, "session.tool.input.started", json!({ "id": id, "name": name })).await;
        self.then(from, "session.tool.called", json!({ "id": id, "input": {} })).await;
        self.then(to, "session.tool.success", json!({ "id": id, "name": name })).await;
    }

    /// The phases shown, each with when it came.
    fn shown(&self) -> Vec<(u64, String)> {
        let mut shown: Vec<(u64, String)> = Vec::new();
        for (ms, said) in &self.seen {
            let phase = said["phase"].as_str().unwrap_or_default().to_owned();
            if shown.last().is_none_or(|(_, last)| *last != phase) {
                shown.push((*ms, phase));
            }
        }
        shown
    }

    fn last(&self) -> &Value {
        &self.seen.last().expect("a line").1
    }
}

/// Each phase, from the event that proves it, with its words and its mark.
#[tokio::test(start_paused = true)]
async fn each_phase_comes_from_what_the_agent_said() {
    let tool = |name: &str| vec![
        ("session.tool.input.started", json!({ "id": "t", "name": name })),
        ("session.tool.called", json!({ "id": "t", "input": {} })),
    ];
    let one = |kind: &'static str, data: Value| vec![(kind, data)];
    for (events, phase, mark, title) in [
        (vec![], "starting", "think", "Starting"),
        (one("session.step.started", json!({})), "waiting", "think", "Waiting for Codex"),
        (one("session.reasoning.started", json!({})), "reasoning", "think", "Reasoning"),
        (one("session.text.started", json!({})), "writing", "make", "Writing"),
        (one("session.tool.input.started", json!({ "id": "t", "name": "shell" })), "preparing", "make", "Preparing a tool"),
        (tool("read"), "reading", "look", "Reading"),
        (tool("grep"), "searching", "look", "Searching"),
        (tool("edit"), "editing", "make", "Editing"),
        (tool("shell"), "running", "make", "Running a command"),
        (tool("mcp__linear__save_issue"), "using", "make", "Using a tool"),
        (one("session.tool.input.started", json!({ "id": "t", "name": "task" })), "asking", "other", "Asking a subagent"),
        (tool("task"), "subagent", "other", "Waiting for a subagent"),
        (tool("wait_shell"), "command", "other", "Waiting for a command"),
        (tool("mcp__kuvo__send_message"), "sending", "other", "Sending a message"),
        (tool("kuvo_group_pass"), "passing", "other", "Passing the turn"),
        (one("session.retry.scheduled", json!({ "error": {} })), "retrying", "think", "Retrying"),
        (one("session.compaction.started", json!({})), "summarizing", "think", "Summarizing"),
    ] {
        let mut heard = Heard::new();
        heard.turns.0.get_mut(SES).unwrap().evidence.agent = Some("Codex");
        for (kind, data) in events {
            heard.say(0, kind, data);
        }
        heard.until(5_000).await;
        let last = heard.last();
        assert_eq!((last["phase"].as_str(), last["mark"].as_str(), last["title"].as_str()), (Some(phase), Some(mark), Some(title)));
    }
}

/// A tool of Kuvo's that `call_tool` runs is that tool.
#[tokio::test(start_paused = true)]
async fn a_wrapped_tool_is_the_one_it_runs() {
    let mut heard = Heard::new();
    heard.say(0, "session.tool.input.started", json!({ "id": "t", "name": "mcp__kuvo__call_tool" }));
    heard.say(0, "session.tool.called", json!({ "id": "t", "input": { "name": "group_chat_read", "arguments": {} } }));
    heard.until(3_000).await;
    assert_eq!(heard.last()["phase"], "reading");
}

#[tokio::test(start_paused = true)]
async fn a_word_stays_long_enough_to_read_and_a_quick_step_is_never_shown() {
    let mut heard = Heard::new();
    heard.then(100, "session.step.started", json!({})).await;
    heard.then(1_500, "session.reasoning.started", json!({})).await;
    heard.then(4_000, "session.reasoning.ended", json!({})).await;
    heard.tool(4_000, 4_200, "quick", "read").await;
    heard.tool(4_300, 9_000, "long", "shell").await;
    heard.until(9_500).await;
    let shown = heard.shown();
    assert_eq!(shown.iter().map(|(_, phase)| phase.as_str()).collect::<Vec<_>>(), ["starting", "waiting", "reasoning", "running"]);
    for pair in shown.windows(2) {
        assert!(pair[1].0 - pair[0].0 >= HOLD.as_millis() as u64, "{shown:?}");
    }
    // (The command ran .4 s before it was said.)
    assert_eq!(shown[3].0, 4_700);
}

#[tokio::test(start_paused = true)]
async fn a_run_of_quick_steps_shows_the_last_one_rather_than_the_pause_between() {
    let quick = |tools: &'static [&'static str]| async move {
        let mut heard = Heard::new();
        for n in 0..40 {
            let from = 1_300 + n * 450;
            heard.tool(from, from + 250, &format!("t{n}"), tools[n as usize % tools.len()]).await;
        }
        heard.shown()
    };
    // One that comes back every second stays: the line is still true, and calm.
    let shown = quick(&["read", "grep"]).await;
    assert_eq!(shown.len(), 2, "{shown:?}");

    let shown = quick(&["read", "grep", "edit", "shell", "mcp__linear__save_issue", "mcp__kuvo__send_message"]).await;
    assert!(shown.len() > 6, "{shown:?}");
    assert!(shown.iter().skip(1).all(|(_, phase)| ["reading", "searching", "editing", "running", "using", "sending"].contains(&phase.as_str())), "{shown:?}");
    // Never further behind than two seconds, and never quicker than it can be read.
    for pair in shown[1..].windows(2) {
        let gap = pair[1].0 - pair[0].0;
        assert!((HOLD.as_millis() as u64..=(BEHIND + HOLD).as_millis() as u64).contains(&gap), "{shown:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn what_needs_you_shows_at_once_and_goes_as_you_answer() {
    let mut heard = Heard::new();
    heard.tool_starts("t", "shell").await;
    let ask = |ask| crate::AgentWaiting { id: "p".into(), session: SES.into(), at: 0, ask };
    // (A question posted beside its work holds nothing up.)
    heard.turns.asks(&[ask(AgentAsk::PostedQuestion)], Instant::now());
    heard.tell(None);
    assert_ne!(heard.last()["phase"], "you");
    heard.turns.asks(&[ask(AgentAsk::Permission { action: "bash".into(), resources: vec![] })], Instant::now());
    heard.tell(None);
    assert_eq!((heard.last()["phase"].as_str(), heard.last()["title"].as_str()), (Some("you"), Some("Waiting on you")));
    let asked = Instant::now().duration_since(heard.start).as_millis() as u64;
    assert_eq!(heard.shown().last().unwrap().0, asked);
    // However long you take, it isn't the agent that's silent.
    heard.until(asked + 600_000).await;
    assert_eq!(heard.last()["phase"], "you");
    heard.turns.asks(&[], Instant::now());
    heard.tell(None);
    heard.until(asked + 602_000).await;
    assert_eq!(heard.last()["phase"], "running");
}

impl Heard {
    async fn tool_starts(&mut self, id: &str, name: &str) {
        self.say(0, "session.tool.input.started", json!({ "id": id, "name": name }));
        self.say(0, "session.tool.called", json!({ "id": id, "input": {} }));
        self.until(1_300).await;
    }
}

#[tokio::test(start_paused = true)]
async fn an_agent_silent_for_two_minutes_is_said_so_and_a_command_never_is() {
    let mut heard = Heard::new();
    heard.turns.0.get_mut(SES).unwrap().evidence.agent = Some("Codex");
    heard.say(0, "session.step.started", json!({}));
    heard.until(119_000).await;
    assert_eq!(heard.last()["phase"], "waiting");
    heard.until(121_000).await;
    assert_eq!((heard.last()["title"].as_str(), heard.last()["mark"].as_str()), (Some("No word from Codex for 2 min"), Some("none")));
    assert!(heard.last().get("elapsed").is_none(), "its words say it");
    heard.until(181_000).await;
    assert_eq!(heard.last()["title"], "No word from Codex for 3 min");
    // Words that only stream are a word: said within a few seconds.
    heard.until(200_000).await;
    heard.tell(Some(Duration::from_millis(100)));
    heard.until(206_000).await;
    assert_eq!(heard.last()["phase"], "waiting");

    let mut heard = Heard::new();
    heard.tool_starts("t", "shell").await;
    heard.until(3_600_000).await;
    assert_eq!(heard.last()["phase"], "running");
    // (And nothing was told again meanwhile: an hour's command costs nothing.)
    assert!(heard.seen.len() <= 2, "{:?}", heard.seen);
}

#[tokio::test(start_paused = true)]
async fn how_long_it_has_been_at_it_counts_from_when_the_agent_began() {
    let mut heard = Heard::new();
    heard.then(2_000, "session.tool.input.started", json!({ "id": "t", "name": "shell" })).await;
    heard.then(2_000, "session.tool.called", json!({ "id": "t", "input": {} })).await;
    heard.until(62_000).await;
    let line = heard.lines.now.lock().unwrap()[SES].json(Instant::now());
    assert_eq!((line["phase"].as_str(), line["elapsed"].as_u64()), (Some("running"), Some(60_000)));
    // The next command is another: its age starts again.
    heard.tool(62_100, 63_000, "t", "shell").await;
    heard.tool(63_100, 70_000, "u", "shell").await;
    let line = heard.lines.now.lock().unwrap()[SES].json(heard.at(70_000));
    assert_eq!(line["elapsed"], 6_900);
}

#[tokio::test(start_paused = true)]
async fn steps_count_in_place_once_a_second_at_most() {
    let mut heard = Heard::new();
    for n in 0..30 {
        heard.tool(1_300 + n * 100, 1_350 + n * 100, &format!("t{n}"), "read").await;
    }
    // (A message sent stands on its own.)
    heard.tool(4_400, 4_450, "sent", "mcp__kuvo__send_message").await;
    heard.until(8_000).await;
    assert_eq!(heard.last()["steps"], 30);
    let counts: Vec<u64> = heard.seen.iter().map(|(ms, _)| *ms).collect();
    assert!(heard.seen.len() <= 8, "{counts:?}");
}

#[tokio::test(start_paused = true)]
async fn a_turn_joined_midway_never_says_a_count() {
    let mut heard = Heard::new();
    heard.turns.0.clear();
    heard.tool(500, 700, "t", "shell").await;
    heard.until(3_000).await;
    assert!(heard.seen.iter().skip(1).all(|(_, said)| said.get("steps").is_none()), "{:?}", heard.seen);
}

#[tokio::test(start_paused = true)]
async fn an_ended_turn_says_nothing_more_and_missed_events_unsay_it() {
    let mut heard = Heard::new();
    heard.then(3_000, "session.text.started", json!({})).await;
    let missed = heard.lines.clone();
    missed.missed(&mut heard.turns);
    heard.tell(None);
    assert_eq!(heard.last(), &Value::Null);
    assert!(heard.lines.now.lock().unwrap().is_empty());

    let mut heard = Heard::new();
    heard.then(3_000, "session.text.started", json!({})).await;
    heard.then(3_100, "session.execution.succeeded", json!({})).await;
    let said = heard.seen.len();
    assert!(heard.lines.now.lock().unwrap().is_empty());
    assert_eq!(heard.turns.next(Instant::now()), None, "nothing is timed for a computer at rest");
    heard.until(600_000).await;
    assert_eq!(heard.seen.len(), said);
}

#[tokio::test(start_paused = true)]
async fn a_turn_held_for_a_subagent_says_so_once_its_agent_finished_speaking() {
    let mut heard = Heard::new();
    heard.then(100, "session.step.started", json!({})).await;
    heard.then(2_000, "session.step.ended", json!({ "finish": "tool-calls" })).await;
    assert!(!heard.turns.0[SES].evidence.finished);
    heard.then(3_000, "session.step.ended", json!({ "finish": "stop" })).await;
    assert!(heard.turns.0[SES].evidence.finished);
    heard.turns.0.get_mut(SES).unwrap().evidence.held(Some(Phase::Subagent), Instant::now());
    heard.tell(None);
    heard.until(400_000).await;
    assert_eq!(heard.last()["phase"], "subagent");
}
