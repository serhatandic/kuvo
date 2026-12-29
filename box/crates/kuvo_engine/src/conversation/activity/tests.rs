//! A running turn's line, told what each agent says as it comes: what it says and when, and that it
//! costs nothing while nothing changes. The clock is the test's.

use super::*;
use pace::{HOLD, KIND_HOLD};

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
        heard.now("session.execution.started", json!({}));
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

    fn now(&mut self, kind: &str, data: Value) {
        self.turns.hear(SES, kind, &data, Instant::now());
        self.tell(None);
    }

    async fn then(&mut self, ms: u64, kind: &str, data: Value) {
        self.until(ms).await;
        self.now(kind, data);
    }

    async fn runs(&mut self, ms: u64, id: &str, name: &str, input: Value) {
        self.then(ms, "session.tool.input.started", json!({ "id": id, "name": name })).await;
        self.now("session.tool.called", json!({ "id": id, "input": input }));
    }

    async fn ends(&mut self, ms: u64, id: &str) {
        self.then(ms, "session.tool.success", json!({ "id": id })).await;
    }

    async fn command(&mut self, from: u64, to: u64, id: &str, command: &str) {
        self.runs(from, id, "shell", json!({ "command": command })).await;
        self.ends(to, id).await;
    }

    /// Each time the words changed: when, and to what.
    fn shown(&self) -> Vec<(u64, String)> {
        let mut shown: Vec<(u64, String)> = Vec::new();
        for (ms, said) in &self.seen {
            let words = words(said);
            if shown.last().is_none_or(|(_, last)| *last != words) {
                shown.push((*ms, words));
            }
        }
        shown
    }

    fn said(&self) -> Vec<String> {
        self.shown().into_iter().map(|(_, words)| words).collect()
    }

    fn last(&self) -> &Value {
        &self.seen.last().expect("a line").1
    }

    fn line(&self) -> &Value {
        &self.last()["line"]
    }

    fn asks(&mut self, asks: Vec<AgentAsk>) {
        let asks: Vec<_> = asks.into_iter().map(|ask| crate::AgentWaiting { id: "p".into(), session: SES.into(), at: 0, ask }).collect();
        self.turns.asks(&asks, Instant::now());
        self.tell(None);
    }
}

fn words(said: &Value) -> String {
    let part = |key: &str| said["line"][key].as_str().unwrap_or_default().to_owned();
    format!("{} {}", part("verb"), part("object")).trim().to_owned()
}

/// What a turn did, step by step ("from–to, tool, input"), and what its line said of it, each with
/// when. What happens in the 100 ms after a time is said at it.
#[tokio::test(start_paused = true)]
async fn the_line_says_a_step_that_lasts_and_nothing_of_a_quick_one() {
    let read = |file: &str| ("read", json!({ "filePath": format!("/w/{file}") }));
    let run = |command: &str| ("shell", json!({ "command": command }));
    let find = || ("grep", json!({ "pattern": "x" }));
    type Steps = Vec<(u64, u64, (&'static str, Value))>;
    let rows: Vec<(&str, Steps, Vec<(u64, &str)>)> = vec![
        ("nothing", vec![], vec![(0, "Thinking")]),
        ("a quick one is never named", vec![(1_000, 1_100, read("a.rs"))], vec![(0, "Thinking")]),
        ("nor one just too short", vec![(1_000, 2_900, run("npm test"))], vec![(0, "Thinking")]),
        ("a longer one is, once it has lasted, and its words stay three seconds", vec![(1_000, 9_000, run("npm test"))], vec![(0, "Thinking"), (3_000, "Running the tests"), (12_000, "Thinking")]),
        ("the next takes its place without a word between", vec![(1_000, 9_000, run("npm test")), (9_500, 20_000, run("npm run build"))], vec![(0, "Thinking"), (3_000, "Running the tests"), (11_500, "Building the project"), (23_000, "Thinking")]),
        ("words stay two seconds", vec![(1_000, 3_100, run("npm test")), (3_100, 9_000, run("npm run build"))], vec![(0, "Thinking"), (3_000, "Running the tests"), (5_100, "Building the project"), (12_000, "Thinking")]),
        ("another kind of work comes after three", vec![(1_000, 3_100, run("npm test")), (3_100, 9_000, read("a.rs"))], vec![(0, "Thinking"), (3_000, "Running the tests"), (6_000, "Reading a.rs"), (12_000, "Thinking")]),
        ("of two side by side, the longest", vec![(1_000, 9_000, run("npm test")), (2_000, 20_000, run("npm run build"))], vec![(0, "Thinking"), (3_000, "Running the tests"), (9_000, "Building the project"), (23_000, "Thinking")]),
        ("what it does itself, before what it waits for", vec![(1_000, 30_000, ("task", json!({}))), (8_000, 14_000, run("npm test"))], vec![(0, "Thinking"), (3_000, "Waiting for a subagent"), (10_000, "Running the tests"), (14_000, "Waiting for a subagent"), (33_000, "Thinking")]),
        ("many quick ones are their kind", (0..12).map(|n| (1_000 + n * 500, 1_100 + n * 500, if n % 2 == 0 { read("a.rs") } else { read("b.rs") })).collect(), vec![(0, "Thinking"), (3_000, "Reading files"), (9_600, "Thinking")]),
        ("a break ends them", vec![(1_000, 1_100, read("a.rs")), (5_000, 5_100, read("b.rs"))], vec![(0, "Thinking")]),
        ("and so does another kind", vec![(1_000, 1_100, read("a.rs")), (2_000, 2_100, run("npm test")), (3_100, 3_200, read("b.rs"))], vec![(0, "Thinking")]),
        ("a plan is thinking", vec![(1_000, 60_000, ("todowrite", json!({ "todos": [] })))], vec![(0, "Thinking")]),
        ("reading and searching are one way of looking", (0..12).map(|n| (1_000 + n * 500, 1_100 + n * 500, if n < 6 { read("a.rs") } else { find() })).collect(), vec![(0, "Thinking"), (3_000, "Reading files"), (6_000, "Searching the files"), (9_600, "Thinking")]),
    ];
    for (what, steps, says) in rows {
        let mut heard = Heard::new();
        heard.now("session.step.started", json!({}));
        let mut events: Vec<(u64, usize, bool)> = steps.iter().enumerate().flat_map(|(n, (from, to, _))| [(*from, n, true), (*to, n, false)]).collect();
        events.sort_by_key(|(at, n, begins)| (*at, *begins, *n));
        for (at, n, begins) in events {
            let (id, (name, input)) = (format!("t{n}"), &steps[n].2);
            if begins { heard.runs(at, &id, name, input.clone()).await } else { heard.ends(at, &id).await }
        }
        heard.until(110_000).await;
        let shown: Vec<(u64, String)> = heard.shown().into_iter().map(|(at, words)| (at / 100 * 100, words)).collect();
        assert_eq!(shown, says.into_iter().map(|(at, words)| (at, words.to_owned())).collect::<Vec<_>>(), "{what}");
        let kinds = heard.seen.iter().map(|(at, said)| (*at, said["line"]["look"].to_string(), said["line"]["kind"].to_string())).collect::<Vec<_>>();
        let kinds: Vec<u64> = kinds.chunk_by(|a, b| (&a.1, &a.2) == (&b.1, &b.2)).skip(2).map(|same| same[0].0).collect();
        assert!(kinds.windows(2).all(|pair| pair[1] - pair[0] >= KIND_HOLD.as_millis() as u64), "{what}: {kinds:?}");
        assert!(heard.shown().windows(2).skip(1).all(|pair| pair[1].0 - pair[0].0 >= HOLD.as_millis() as u64), "{what}");
    }
}

/// Each state's words, and what an app draws for it: `look`, and `kind` only where the look doesn't say it.
#[tokio::test(start_paused = true)]
async fn every_state_says_its_words_and_its_kind() {
    let tool = |name: &'static str, input: Value| ("session.tool.called", json!({ "id": "t", "name": name, "input": input }));
    for ((kind, data), said, look, of) in [
        (("session.step.started", json!({})), "Thinking", "think", None),
        (("session.reasoning.started", json!({})), "Thinking", "think", None),
        (("session.text.started", json!({})), "Writing", "work", None),
        (("session.compaction.started", json!({})), "Summarising", "think", None),
        (("session.retry.scheduled", json!({})), "Trying again", "work", Some("again")),
        (tool("read", json!({ "filePath": "/w/notes.md" })), "Reading notes.md", "work", Some("reading")),
        (tool("websearch", json!({})), "Searching the web", "work", Some("web")),
        (tool("edit", json!({ "filePath": "/w/export.js" })), "Editing export.js", "work", None),
        (tool("acme_frobnicate", json!({})), "Working", "work", None),
        (tool("task", json!({ "description": "Audit the relay" })), "Waiting for a subagent", "work", Some("waiting")),
        (tool("kuvo_browser_ask_code", json!({})), "Needs your answer", "you", None),
    ] {
        let mut heard = Heard::new();
        assert_eq!((words(heard.last()).as_str(), heard.line()["look"].as_str()), ("Thinking", Some("start")), "nothing is known yet");
        heard.now(kind, data);
        heard.until(20_000).await;
        assert_eq!((words(heard.last()).as_str(), heard.line()["look"].as_str(), heard.line()["kind"].as_str()), (said, Some(look), of), "{kind}");
        assert_eq!(heard.line().get("note"), None);
        assert!(heard.seen.len() <= 3, "{:?}", heard.seen);
    }
}

#[tokio::test(start_paused = true)]
async fn what_needs_you_shows_at_once_and_goes_as_you_answer() {
    let mut heard = Heard::new();
    heard.runs(100, "t", "shell", json!({ "command": "npm test" })).await;
    heard.until(3_300).await;
    // (A question posted beside its work holds nothing up.)
    heard.asks(vec![AgentAsk::PostedQuestion]);
    assert_eq!(words(heard.last()), "Running the tests");
    heard.asks(vec![AgentAsk::Question]);
    assert_eq!(words(heard.last()), "Needs your answer");
    heard.asks(vec![AgentAsk::Question, AgentAsk::Permission { action: "bash".into(), resources: vec![] }]);
    assert_eq!((words(heard.last()).as_str(), heard.line()["look"].as_str(), heard.last()["mark"].as_str()), ("Needs your OK", Some("you"), Some("you")));
    assert_eq!(heard.line()["kind"], "ok");
    // However long you take, it isn't the agent that's silent.
    let told = heard.seen.len();
    heard.until(600_000).await;
    assert_eq!(heard.seen.len(), told);
    heard.asks(vec![]);
    heard.until(603_000).await;
    assert_eq!((words(heard.last()).as_str(), heard.line()["elapsed"].as_u64()), ("Running the tests", Some(3_000)), "the wait for you isn't the command's");
}

#[tokio::test(start_paused = true)]
async fn an_agent_silent_for_two_minutes_is_said_so_and_a_command_never_is() {
    let mut heard = Heard::new();
    heard.turns.0.get_mut(SES).unwrap().evidence.agent = Some("Codex");
    heard.command(1_000, 5_000, "a", "npm test").await;
    heard.until(124_000).await;
    assert_eq!(heard.line()["look"], "think");
    heard.until(126_000).await;
    assert_eq!((words(heard.last()).as_str(), heard.line()["look"].as_str()), ("No word for 2 min", Some("shut")));
    assert_eq!((heard.last()["title"].as_str(), heard.last()["mark"].as_str()), (Some("No word from Codex for 2 min"), Some("none")), "as an older app says it");
    heard.until(186_000).await;
    assert_eq!(words(heard.last()), "No word for 3 min");
    // Words that only stream are a word: said within a few seconds.
    heard.until(200_000).await;
    heard.tell(Some(Duration::from_millis(100)));
    heard.until(206_000).await;
    assert_eq!(heard.line()["look"], "think");

    let mut heard = Heard::new();
    heard.runs(1_000, "t", "shell", json!({ "command": "npm test" })).await;
    heard.until(3_600_000).await;
    assert_eq!(words(heard.last()), "Running the tests");
    // (And nothing was told again meanwhile: an hour's command costs nothing.)
    assert_eq!(heard.seen.len(), 3, "{:?}", heard.seen);
    let line = heard.lines.now.lock().unwrap()[SES].json(Instant::now());
    assert_eq!((line["line"]["elapsed"].as_u64(), line["elapsed"].as_u64()), (Some(3_599_000), Some(3_599_000)));
}

/// How a step ended is never said: a failure is ordinary work. An older app still nods, not at that.
#[tokio::test(start_paused = true)]
async fn a_step_that_failed_says_nothing_and_counts() {
    let mut heard = Heard::new();
    heard.command(1_000, 5_000, "a", "npm test").await;
    heard.until(8_000).await;
    assert_eq!((heard.last()["steps"].as_u64(), heard.line()["nods"].as_u64()), (Some(1), Some(1)));
    heard.runs(9_000, "b", "shell", json!({ "command": "npm test" })).await;
    heard.then(15_000, "session.tool.success", json!({ "id": "b", "metadata": { "exit": 1 } })).await;
    heard.runs(20_000, "c", "read", json!({ "filePath": "/w/gone.rs" })).await;
    heard.then(20_050, "session.tool.failed", json!({ "id": "c", "error": { "message": "File not found" } })).await;
    heard.until(40_000).await;
    assert_eq!((heard.last()["steps"].as_u64(), heard.line()["nods"].as_u64()), (Some(3), Some(1)));
    assert_eq!(heard.said(), ["Thinking", "Running the tests", "Thinking", "Running the tests", "Thinking"]);
}

/// One after the other, each long enough to be named: its words stay until the next one's come.
#[tokio::test(start_paused = true)]
async fn steps_that_are_named_never_become_several_in_between() {
    let mut heard = Heard::new();
    for n in 0..4 {
        heard.command(n * 5_000, n * 5_000 + 4_000, &format!("c{n}"), "npm test").await;
    }
    heard.until(30_000).await;
    assert_eq!(heard.said(), ["Thinking", "Running the tests", "Thinking"]);
}

#[tokio::test(start_paused = true)]
async fn three_steps_in_a_row_that_fail_are_said_until_one_works() {
    let mut heard = Heard::new();
    let mut at = 0;
    for (n, works) in [false, false, true, false, false, false, false, true].into_iter().enumerate() {
        let id = format!("c{n}");
        heard.runs(at, &id, "shell", json!({ "command": "npm test" })).await;
        heard.then(at + 4_000, if works { "session.tool.success" } else { "session.tool.failed" }, json!({ "id": id })).await;
        heard.until(at + 4_500).await;
        assert_eq!(heard.line()["failing"] == true, matches!(n, 5 | 6), "after step {n}");
        at += 5_000;
    }
    // (Said by the face alone: its words are those of any other turn.)
    assert!(heard.said().iter().all(|said| ["Running the tests", "Thinking", ""].contains(&said.as_str())), "{:?}", heard.said());
}

#[tokio::test(start_paused = true)]
async fn a_turn_joined_midway_never_says_a_count() {
    let mut heard = Heard::new();
    heard.turns.0.clear();
    heard.command(500, 3_700, "t", "npm test").await;
    heard.until(5_000).await;
    assert_eq!(words(heard.last()), "Running the tests");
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
    heard.turns.0.get_mut(SES).unwrap().evidence.held(Some(Work("Waiting", "for a subagent")), Instant::now());
    heard.tell(None);
    heard.until(400_000).await;
    assert_eq!((words(heard.last()).as_str(), heard.line()["kind"].as_str(), heard.last()["mark"].as_str()), ("Waiting for a subagent", Some("waiting"), Some("other")));
}

/// An app from before the line's parts reads a whole sentence and a mark it knows, and one from
/// before the kinds of work the same line as ever, with nothing in it that it refuses.
#[tokio::test(start_paused = true)]
async fn an_older_app_reads_the_same_line() {
    let mut heard = Heard::new();
    heard.runs(1_000, "a", "read", json!({ "filePath": "/w/pace.rs" })).await;
    heard.until(4_100).await;
    let old = |heard: &Heard| (heard.last()["title"].as_str().unwrap().to_owned(), heard.last()["mark"].as_str().unwrap().to_owned(), heard.last()["elapsed"].as_u64());
    assert_eq!(old(&heard), ("Reading pace.rs".into(), "look".into(), Some(3_000)));
    let line = heard.line().as_object().unwrap();
    assert_eq!((&line["running"], &line["look"], &line["timed"], &line["from"], &line["nods"]), (&json!(true), &json!("work"), &json!("{}"), &json!(10_000), &json!(0)));
    let orders: Vec<u64> = heard.seen.iter().map(|(_, said)| said["order"].as_u64().unwrap()).collect();
    assert!(orders.windows(2).all(|pair| pair[1] > pair[0]), "{orders:?}");
}

/// A step whose end is never told is over once its agent goes on: with another answer, or words.
#[tokio::test(start_paused = true)]
async fn a_step_whose_end_never_comes_is_left_once_the_agent_goes_on() {
    for on in ["session.step.started", "session.reasoning.started", "session.step.ended"] {
        let mut heard = Heard::new();
        heard.runs(1_000, "lost", "shell", json!({ "command": "npm run build" })).await;
        heard.then(4_000, on, json!({})).await;
        heard.command(5_000, 9_000, "a", "npm test").await;
        heard.until(100_000).await;
        assert_eq!(heard.said(), ["Thinking", "Building the project", "Running the tests", "Thinking"], "{on}: it isn't gone back to");
        assert_eq!(heard.last()["steps"], 1, "{on}: nobody says it's done");
        heard.until(130_000).await;
        assert_eq!(heard.line()["look"], "shut", "{on}");
    }
    // Two of the same answer do run side by side, and so does one that still says something.
    for says in [false, true] {
        let mut heard = Heard::new();
        heard.then(500, "session.step.started", json!({})).await;
        heard.runs(1_000, "build", "shell", json!({ "command": "npm run build" })).await;
        if says {
            heard.then(2_000, "session.step.started", json!({})).await;
            heard.then(2_500, "session.tool.progress", json!({ "id": "build" })).await;
        }
        heard.command(3_000, 5_000, "a", "npm test").await;
        heard.until(300_000).await;
        assert_eq!((words(heard.last()).as_str(), heard.line()["running"].as_bool()), ("Building the project", Some(true)));
    }
}

/// Kuvo's call_tool is told first as itself, then as the tool its input names.
#[tokio::test(start_paused = true)]
async fn a_call_named_anew_as_its_input_comes_is_the_tool_it_runs() {
    let mut heard = Heard::new();
    heard.then(1_000, "session.tool.input.started", json!({ "id": "c", "name": "kuvo_call_tool" })).await;
    heard.then(1_100, "session.tool.input.started", json!({ "id": "c", "name": "kuvo_browser_ask_code" })).await;
    heard.then(1_200, "session.tool.called", json!({ "id": "c", "input": {} })).await;
    assert_eq!((words(heard.last()).as_str(), heard.line()["look"].as_str()), ("Needs your answer", Some("you")));
    // More of its input, with no name: still that tool.
    heard.then(2_000, "session.tool.called", json!({ "id": "c", "input": { "site": "example.com" } })).await;
    assert_eq!(words(heard.last()), "Needs your answer");
}

/// The same turn as told before this pace: 30 quick reads, tests, an edit, tests, and a word to you.
/// What it sends is counted, whole messages as they go out.
#[tokio::test(start_paused = true)]
async fn an_ordinary_turn_sends_little() {
    let mut heard = Heard::new();
    heard.now("session.step.started", json!({}));
    for n in 0..30 {
        heard.runs(1_300 + n * 400, &format!("t{n}"), "read", json!({ "filePath": format!("/w/file-{n}.rs") })).await;
        heard.ends(1_350 + n * 400, &format!("t{n}")).await;
    }
    heard.then(14_000, "session.reasoning.started", json!({})).await;
    heard.command(18_000, 40_000, "tests", "npm test").await;
    heard.runs(44_000, "edit", "edit", json!({ "filePath": "/w/export.js" })).await;
    heard.ends(44_100, "edit").await;
    heard.command(48_000, 70_000, "again", "npm test").await;
    heard.then(72_000, "session.text.started", json!({})).await;
    heard.until(80_000).await;
    let bytes: usize = heard.seen.iter().map(|(_, said)| said.to_string().len()).sum();
    println!("{} messages, {bytes} bytes", heard.seen.len());
    assert_eq!(heard.last()["steps"], 33);
    assert!(heard.seen.len() <= 19 && bytes <= 4_800, "{} messages, {bytes} bytes", heard.seen.len());
}

#[tokio::test(start_paused = true)]
async fn many_steps_that_end_together_are_told_once() {
    let mut heard = Heard::new();
    for n in 0..30 {
        heard.runs(1_000, &format!("t{n}"), "shell", json!({ "command": "npm test" })).await;
    }
    heard.until(4_000).await;
    let told = heard.seen.len();
    for n in 0..30 {
        heard.ends(4_000 + n * 5, &format!("t{n}")).await;
    }
    heard.until(10_000).await;
    let after = &heard.seen[told..];
    assert!(after.len() <= 4, "{} told: {after:?}", after.len());
    assert_eq!((words(heard.last()).as_str(), heard.last()["steps"].as_u64()), ("Thinking", Some(30)));
}

#[tokio::test(start_paused = true)]
async fn a_group_hears_only_the_kind_even_in_the_older_title() {
    for (name, input, doing, kind) in [
        ("read", json!({"filePath":"private/Anna.md"}), "Reading files", Some("reading")),
        ("grep", json!({"path":"clients/Anna Schmidt","pattern":"Anna"}), "Searching the files", Some("searching")),
        ("shell", json!({"command":"cat Anna.md","description":"Read Anna notes"}), "Running a command", Some("reading")),
        ("edit", json!({"filePath":"Anna.md"}), "Editing files", None),
        ("webfetch", json!({"url":"https://anna.example"}), "Reading a web page", Some("reading")),
        ("mcp__anna__lookup", json!({}), "Working", Some("searching")),
    ] {
        let mut heard = Heard::new();
        heard.now("session.execution.started", json!({"turn":"msg_group"}));
        heard.runs(1, "Anna-call", name, input).await;
        heard.until(10_001).await;
        let GroupActivity::Answers(line) = heard.lines.group(SES, "msg_group") else { panic!("missing group line") };
        assert_eq!((words(&line).as_str(), line["title"].as_str(), line["line"]["kind"].as_str()), (doing, Some(doing), kind));
        assert!(line.get("steps").is_none() && !line.to_string().to_lowercase().contains("anna"));
        assert_eq!(line["line"]["elapsed"], 10_000);
    }
}

#[tokio::test(start_paused = true)]
async fn a_grant_matches_only_the_prompt_that_produced_the_line() {
    let mut heard = Heard::new();
    let answers = |h: &Heard, prompt| matches!(h.lines.group(SES, prompt), GroupActivity::Answers(_));
    assert!(!answers(&heard, "msg_group"));
    heard.now("session.execution.started", json!({"turn":"msg_other"}));
    heard.runs(1, "a", "read", json!({"path":"private.md"})).await;
    heard.ends(500, "a").await;
    assert!(!answers(&heard, "msg_group"));
    heard.now("session.execution.started", json!({"turn":"msg_group"}));
    assert!(!answers(&heard, "msg_other"));
    let GroupActivity::Answers(line) = heard.lines.group(SES, "msg_group") else { panic!("missing group line") };
    assert_eq!(words(&line), "Thinking", "no step from the preceding turn");
    heard.now("session.inbox.delivered", json!({"inboxID":"msg_private","message":{"type":"user","id":"msg_private"}}));
    assert!(!answers(&heard, "msg_group"));
    heard.now("session.execution.succeeded", json!({}));
    assert_eq!(heard.lines.group(SES, "msg_group"), GroupActivity::Unknown);
}

// A message its agent read while it worked begins the next turn: the line and its count start over
// there. A note only the agent sees, and the message the turn began with, change nothing.
#[tokio::test(start_paused = true)]
async fn a_message_read_partway_starts_the_line_and_its_count_over() {
    let mut heard = Heard::new();
    heard.now("session.execution.started", json!({ "turn": "msg_first" }));
    heard.command(100, 2000, "a", "cargo test").await;
    heard.command(4000, 6000, "b", "cargo build").await;
    heard.until(8000).await;
    assert_eq!(heard.last()["steps"], 2);
    let (said, order) = (words(heard.last()), heard.last()["order"].as_u64());
    let delivered = |id: &str, metadata: Value| json!({ "inboxID": id, "message": { "type": "user", "id": id, "text": "And this?", "metadata": metadata } });
    heard.now("session.inbox.delivered", delivered("msg_first", json!({})));
    heard.now("session.inbox.delivered", delivered("msg_note", json!({ "kuvo": { "note": { "line": "A note", "from": "Kuvo" } } })));
    assert_eq!((heard.last()["steps"].as_u64(), words(heard.last())), (Some(2), said));
    heard.now("session.inbox.delivered", delivered("msg_second", json!({})));
    assert_eq!((heard.last()["steps"].as_u64(), words(heard.last()).as_str()), (Some(0), "Thinking"));
    assert!(heard.last()["order"].as_u64() > order);
    heard.command(9000, 11000, "c", "cargo test").await;
    heard.until(13000).await;
    assert_eq!((&heard.last()["steps"], &heard.line()["nods"]), (&json!(1), &json!(1)));
    let letter = json!({ "kuvo": { "parts": { "words": "And this?", "mail": { "name": "Mira", "session": "ses_mira" } } } });
    heard.now("session.inbox.delivered", delivered("msg_letter", letter));
    assert_eq!(heard.last()["steps"], 0);
}
