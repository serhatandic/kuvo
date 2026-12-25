//! A running turn's line, told what each agent says as it comes: what it says and when, how often it
//! nods, and that it costs nothing while nothing changes. The clock is the test's.

use super::*;
use pace::HOLD;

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

#[tokio::test(start_paused = true)]
async fn what_was_done_stays_while_it_thinks() {
    let mut heard = Heard::new();
    assert_eq!(heard.said(), ["Thinking"]);
    assert_eq!(heard.line()["look"], "start");
    heard.then(1_000, "session.step.started", json!({})).await;
    heard.then(2_000, "session.reasoning.started", json!({})).await;
    heard.until(2_500).await;
    assert_eq!((words(heard.last()).as_str(), heard.line()["look"].as_str()), ("Thinking", Some("think")));
    heard.runs(5_000, "t", "shell", json!({ "command": "npm test" })).await;
    heard.until(5_300).await;
    assert_eq!((words(heard.last()).as_str(), heard.line()["running"].as_bool(), heard.line()["look"].as_str()), ("Running the tests", Some(true), Some("work")));
    heard.ends(40_000, "t").await;
    assert_eq!((words(heard.last()).as_str(), heard.line()["running"].as_bool()), ("Ran the tests", Some(false)));
    assert_eq!(heard.shown().last().unwrap().0, 40_000, "the same words in the past, at once");
    let step = heard.line()["step"].clone();
    // It thinks: its eyes go up once that lasts, and the words stay.
    heard.then(40_100, "session.reasoning.started", json!({})).await;
    assert_eq!(heard.line()["look"], "work");
    heard.until(60_000).await;
    assert_eq!((words(heard.last()).as_str(), heard.line()["look"].as_str(), heard.line()["timed"].as_str()), ("Ran the tests", Some("think"), Some("thinking {}")));
    assert_eq!(heard.line()["step"], step);
    assert_eq!(heard.said(), ["Thinking", "Running the tests", "Ran the tests"]);
}

#[tokio::test(start_paused = true)]
async fn words_stay_long_enough_to_read_and_a_quick_step_is_said_once_done() {
    let mut heard = Heard::new();
    heard.command(1_000, 1_100, "quick", "cat a.rs").await;
    heard.command(1_200, 1_300, "quicker", "git status").await;
    heard.command(1_400, 9_000, "long", "npm run build").await;
    heard.until(20_000).await;
    // (A running one is said rather than those that waited beside it.)
    assert_eq!(heard.said(), ["Thinking", "Read a.rs", "Building the project", "Built the project"]);
    let shown = heard.shown();
    assert_eq!((shown[1].0, shown[2].0, shown[3].0), (1_100, 1_100 + HOLD.as_millis() as u64, 9_000));
}

#[tokio::test(start_paused = true)]
async fn many_quick_steps_are_calm_counted_and_nod_as_they_are_said() {
    let mut heard = Heard::new();
    for n in 0..30 {
        heard.runs(1_300 + n * 100, &format!("t{n}"), "read", json!({ "filePath": format!("/w/f{n}.rs") })).await;
        heard.ends(1_350 + n * 100, &format!("t{n}")).await;
    }
    // (A message sent stands on its own: it's no step.)
    heard.runs(4_400, "sent", "mcp__kuvo__send_message", json!({ "to": "Mira" })).await;
    heard.ends(4_450, "sent").await;
    heard.until(20_000).await;
    let shown = heard.shown();
    assert!(shown.windows(2).skip(1).all(|pair| pair[1].0 - pair[0].0 >= HOLD.as_millis() as u64), "{shown:?}");
    assert_eq!(heard.said()[..3], ["Thinking", "Read f0.rs", "Read 11 files"]);
    assert_eq!(heard.said().last().unwrap(), "Wrote to Mira");
    assert_eq!(heard.last()["steps"], 30);
    // One nod each time it says what was done, however many that is.
    assert_eq!(heard.line()["nods"], heard.said().len() - 1);
    assert!(heard.seen.len() <= 8, "{} told", heard.seen.len());
}

#[tokio::test(start_paused = true)]
async fn each_finished_step_nods_once_and_one_that_failed_doesnt() {
    let mut heard = Heard::new();
    let nods = |heard: &Heard| heard.line()["nods"].as_u64().unwrap();
    heard.command(1_000, 5_000, "a", "npm test").await;
    assert_eq!((nods(&heard), heard.last()["steps"].as_u64()), (1, Some(1)));
    heard.runs(8_000, "b", "shell", json!({ "command": "npm test" })).await;
    heard.then(12_000, "session.tool.success", json!({ "id": "b", "metadata": { "exit": 1 } })).await;
    assert_eq!((nods(&heard), heard.line()["note"].as_str()), (1, Some("failed")));
    assert_eq!(heard.last()["steps"], 2, "it's a step all the same");
    heard.until(18_000).await;
    assert_eq!((heard.line()["timed"].as_str(), heard.line()["elapsed"].as_u64()), (Some("failed, {} ago"), Some(5_000)));
    // A search that found nothing ended as well as any.
    heard.runs(18_500, "c", "shell", json!({ "command": "rg nothing src" })).await;
    heard.then(19_500, "session.tool.failed", json!({ "id": "c", "error": { "message": "Exit code 1" } })).await;
    assert_eq!((nods(&heard), heard.line().get("note")), (2, None));
    // One you didn't allow was never done.
    heard.runs(20_000, "d", "shell", json!({ "command": "git push" })).await;
    heard.then(23_000, "session.tool.failed", json!({ "id": "d", "error": { "message": "The user declined this." } })).await;
    assert_eq!((words(heard.last()).as_str(), heard.line()["note"].as_str(), nods(&heard)), ("Pushing the changes", Some("not allowed"), 2));
    // And a file that couldn't be read wasn't.
    heard.runs(26_000, "e", "read", json!({ "filePath": "/w/gone.rs" })).await;
    heard.then(26_050, "session.tool.failed", json!({ "id": "e", "error": { "message": "File not found" } })).await;
    assert_eq!((words(heard.last()).as_str(), heard.line()["note"].as_str(), nods(&heard)), ("Reading gone.rs", Some("failed"), 2));
}

#[tokio::test(start_paused = true)]
async fn what_needs_you_shows_at_once_and_goes_as_you_answer() {
    let mut heard = Heard::new();
    heard.runs(100, "t", "shell", json!({ "command": "npm test" })).await;
    heard.until(1_300).await;
    // (A question posted beside its work holds nothing up.)
    heard.asks(vec![AgentAsk::PostedQuestion]);
    assert_eq!(words(heard.last()), "Running the tests");
    heard.asks(vec![AgentAsk::Permission { action: "bash".into(), resources: vec![] }]);
    assert_eq!((words(heard.last()).as_str(), heard.line()["look"].as_str(), heard.last()["mark"].as_str()), ("Needs your answer", Some("you"), Some("you")));
    // However long you take, it isn't the agent that's silent.
    let told = heard.seen.len();
    heard.until(600_000).await;
    assert_eq!(heard.seen.len(), told);
    heard.asks(vec![]);
    assert_eq!((words(heard.last()).as_str(), heard.line()["elapsed"].as_u64()), ("Running the tests", Some(0)), "the wait for you isn't the command's");
    // A tool that waits for you does the same.
    heard.ends(610_000, "t").await;
    heard.runs(615_000, "code", "mcp__kuvo__browser_ask_code", json!({})).await;
    assert_eq!(words(heard.last()), "Needs your answer");
}

#[tokio::test(start_paused = true)]
async fn an_agent_silent_for_two_minutes_is_said_so_and_a_command_never_is() {
    let mut heard = Heard::new();
    heard.turns.0.get_mut(SES).unwrap().evidence.agent = Some("Codex");
    heard.command(1_000, 5_000, "a", "npm test").await;
    heard.until(124_000).await;
    assert_eq!(heard.line()["look"], "work");
    heard.until(126_000).await;
    assert_eq!((words(heard.last()).as_str(), heard.line()["note"].as_str(), heard.line()["look"].as_str()), ("Ran the tests", Some("no word for 2 min"), Some("shut")));
    assert_eq!((heard.last()["title"].as_str(), heard.last()["mark"].as_str()), (Some("No word from Codex for 2 min"), Some("none")), "as an older app says it");
    heard.until(186_000).await;
    assert_eq!(heard.line()["note"], "no word for 3 min");
    // Words that only stream are a word: said within a few seconds.
    heard.until(200_000).await;
    heard.tell(Some(Duration::from_millis(100)));
    heard.until(206_000).await;
    assert_eq!((heard.line()["look"].as_str(), heard.line().get("note")), (Some("work"), None));

    let mut heard = Heard::new();
    heard.runs(1_000, "t", "shell", json!({ "command": "npm test" })).await;
    heard.until(3_600_000).await;
    assert_eq!(words(heard.last()), "Running the tests");
    // (And nothing was told again meanwhile: an hour's command costs nothing.)
    assert_eq!(heard.seen.len(), 2, "{:?}", heard.seen);
    let line = heard.lines.now.lock().unwrap()[SES].json(Instant::now());
    assert_eq!((line["line"]["elapsed"].as_u64(), line["elapsed"].as_u64()), (Some(3_599_000), Some(3_599_000)));
}

#[tokio::test(start_paused = true)]
async fn what_it_writes_to_you_gives_way_to_the_last_thing_done() {
    let mut heard = Heard::new();
    heard.command(1_000, 3_000, "a", "npm test").await;
    heard.then(5_000, "session.text.started", json!({})).await;
    heard.then(7_000, "session.text.ended", json!({})).await;
    heard.then(7_100, "session.reasoning.started", json!({})).await;
    heard.until(20_000).await;
    assert_eq!(heard.said(), ["Thinking", "Running the tests", "Ran the tests", "Writing", "Ran the tests"]);
    assert_eq!((heard.line()["nods"].as_u64(), heard.last()["steps"].as_u64()), (Some(1), Some(1)), "going back to it isn't doing it again");
    // Retrying and summarizing are said while they last.
    heard.then(21_000, "session.retry.scheduled", json!({ "error": {} })).await;
    heard.until(25_000).await;
    assert_eq!(words(heard.last()), "Trying again");
    heard.then(26_000, "session.compaction.started", json!({})).await;
    heard.until(29_000).await;
    assert_eq!(words(heard.last()), "Summarizing the conversation so far");
    heard.then(30_000, "session.compaction.ended", json!({})).await;
    assert_eq!((words(heard.last()).as_str(), heard.line()["nods"].as_u64()), ("Summarized the conversation so far", Some(1)));
}

#[tokio::test(start_paused = true)]
async fn of_several_under_way_the_one_that_has_run_longest_is_named() {
    let mut heard = Heard::new();
    heard.runs(1_000, "build", "shell", json!({ "command": "npm run build" })).await;
    heard.command(3_000, 3_100, "look", "cat a.rs").await;
    heard.runs(4_000, "tests", "shell", json!({ "command": "npm test" })).await;
    heard.until(20_000).await;
    // (What began and ended beside it nodded, and never took its place.)
    assert_eq!(heard.said(), ["Thinking", "Building the project"]);
    assert_eq!((heard.line()["running"].as_bool(), heard.line()["nods"].as_u64(), heard.last()["steps"].as_u64()), (Some(true), Some(1), Some(1)));
    let line = heard.lines.now.lock().unwrap()[SES].json(Instant::now());
    assert_eq!(line["line"]["elapsed"], 19_000, "from when it began");
    // It ends, and the next longest is named, with its own time.
    heard.ends(30_000, "build").await;
    assert_eq!(words(heard.last()), "Built the project");
    heard.until(40_000).await;
    let line = heard.lines.now.lock().unwrap()[SES].json(Instant::now());
    assert_eq!((words(&line).as_str(), line["line"]["elapsed"].as_u64()), ("Running the tests", Some(36_000)));
    assert_eq!(heard.shown().last().unwrap().0, 30_000 + HOLD.as_millis() as u64);

    // Three subagents at once, and the first is done before the others: each is named in its turn.
    let mut heard = Heard::new();
    for (at, id, task) in [(1_000, "a", "Look at the box"), (1_100, "b", "Look at the app"), (1_200, "c", "Look at the site")] {
        heard.runs(at, id, "subagent", json!({ "description": task })).await;
    }
    heard.until(60_000).await;
    assert_eq!(heard.said(), ["Thinking", "Waiting for a subagent: Look at the box"]);
    heard.ends(60_000, "c").await;
    heard.until(62_000).await;
    assert_eq!(words(heard.last()), "Waiting for a subagent: Look at the box");
    heard.ends(70_000, "a").await;
    heard.until(72_000).await;
    assert_eq!(heard.said()[2..], ["A subagent finished: Look at the box", "Waiting for a subagent: Look at the app"]);
}

#[tokio::test(start_paused = true)]
async fn a_subagent_that_comes_back_at_once_was_only_started() {
    let mut heard = Heard::new();
    let task = json!({ "description": "Audit the relay" });
    heard.runs(1_000, "a", "subagent", task.clone()).await;
    heard.ends(1_500, "a").await;
    heard.until(4_000).await;
    assert_eq!(words(heard.last()), "Started a subagent: Audit the relay");
    heard.runs(5_000, "b", "subagent", task).await;
    heard.until(6_000).await;
    assert_eq!(words(heard.last()), "Waiting for a subagent: Audit the relay");
    heard.ends(60_000, "b").await;
    assert_eq!(words(heard.last()), "A subagent finished: Audit the relay");
}

#[tokio::test(start_paused = true)]
async fn a_turn_joined_midway_never_says_a_count() {
    let mut heard = Heard::new();
    heard.turns.0.clear();
    heard.command(500, 1_700, "t", "npm test").await;
    heard.until(3_000).await;
    assert_eq!(words(heard.last()), "Ran the tests");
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
    heard.turns.0.get_mut(SES).unwrap().evidence.held(Some("a subagent"), Instant::now());
    heard.tell(None);
    heard.until(400_000).await;
    assert_eq!((words(heard.last()).as_str(), heard.last()["mark"].as_str()), ("Waiting for a subagent", Some("other")));
}

/// An app from before the line's parts reads a whole sentence and a mark it knows.
#[tokio::test(start_paused = true)]
async fn an_older_app_reads_the_same_line_as_one_sentence() {
    let mut heard = Heard::new();
    heard.runs(1_000, "a", "read", json!({ "filePath": "/w/pace.rs" })).await;
    heard.until(2_000).await;
    let old = |heard: &Heard| (heard.last()["title"].as_str().unwrap().to_owned(), heard.last()["mark"].as_str().unwrap().to_owned(), heard.last()["elapsed"].as_u64());
    assert_eq!(old(&heard), ("Reading pace.rs".into(), "look".into(), Some(250)));
    heard.ends(3_000, "a").await;
    // (No age: it would read as how long reading takes.)
    assert_eq!(old(&heard), ("Read pace.rs".into(), "think".into(), None));
    let orders: Vec<u64> = heard.seen.iter().map(|(_, said)| said["order"].as_u64().unwrap()).collect();
    assert!(orders.windows(2).all(|pair| pair[1] > pair[0]), "{orders:?}");
}

/// A build that goes on in the background isn't built, and nothing nods at it.
#[tokio::test(start_paused = true)]
async fn a_command_left_running_was_only_started_and_doesnt_nod() {
    let mut heard = Heard::new();
    // OpenCode says so as the call ends, Claude Code as it begins.
    heard.runs(1_000, "a", "shell", json!({ "command": "npm run build" })).await;
    heard.then(3_000, "session.tool.success", json!({ "id": "a", "metadata": { "status": "running", "shellID": "sh_1" } })).await;
    assert_eq!((words(heard.last()).as_str(), heard.line()["nods"].as_u64()), ("Started a command in the background", Some(0)));
    heard.runs(6_000, "b", "shell", json!({ "command": "npm run build", "background": true })).await;
    heard.until(7_000).await;
    assert_eq!(words(heard.last()), "Starting a command in the background");
    heard.ends(8_000, "b").await;
    assert_eq!((words(heard.last()).as_str(), heard.line()["nods"].as_u64(), heard.last()["steps"].as_u64()), ("Started a command in the background", Some(0), Some(2)));
}

#[tokio::test(start_paused = true)]
async fn a_failure_beside_newer_steps_is_never_hidden() {
    let failed = json!({ "metadata": { "exit": 1 } });
    let end = |id: &str| { let mut end = failed.clone(); end["id"] = id.into(); end };
    let notes = |heard: &Heard| heard.seen.iter().map(|(_, said)| (words(said), said["line"]["note"].as_str().unwrap_or_default().to_owned())).filter(|(_, note)| !note.is_empty()).map(|(said, _)| said).collect::<Vec<_>>();
    // A file is read beside the build, and just after, the build fails.
    let mut heard = Heard::new();
    heard.runs(1_000, "build", "shell", json!({ "command": "npm run build" })).await;
    heard.command(3_000, 3_100, "look", "cat a.rs").await;
    heard.then(3_200, "session.tool.success", end("build")).await;
    heard.until(20_000).await;
    assert_eq!(heard.said(), ["Thinking", "Building the project"]);
    assert_eq!((heard.line()["note"].as_str(), heard.line()["nods"].as_u64()), (Some("failed"), Some(1)));
    // A quick one fails beside it: that's said, and then the build again, with all its time.
    let mut heard = Heard::new();
    heard.runs(1_000, "build", "shell", json!({ "command": "npm run build" })).await;
    heard.runs(3_000, "tests", "shell", json!({ "command": "npm test" })).await;
    heard.then(5_000, "session.tool.success", end("tests")).await;
    heard.until(20_000).await;
    assert_eq!((notes(&heard), heard.said().last().unwrap().as_str()), (vec!["Running the tests".to_owned()], "Building the project"));
    let line = heard.lines.now.lock().unwrap()[SES].json(Instant::now());
    assert_eq!(line["line"]["elapsed"], 19_000);
    // Both end while the line can't change yet, the build first, and another step begins.
    let mut heard = Heard::new();
    heard.command(1_000, 1_100, "first", "cat a.rs").await;
    heard.runs(1_150, "build", "shell", json!({ "command": "npm run build" })).await;
    heard.then(1_200, "session.tool.success", end("build")).await;
    heard.command(1_250, 1_300, "look", "cat b.rs").await;
    heard.runs(1_400, "tests", "shell", json!({ "command": "npm test" })).await;
    heard.until(20_000).await;
    assert_eq!(notes(&heard), ["Building the project"]);
    assert_eq!((words(heard.last()).as_str(), heard.line()["running"].as_bool()), ("Running the tests", Some(true)), "what runs is said after it");
    // Several at once are one.
    let mut heard = Heard::new();
    for id in ["a", "b", "c"] {
        heard.runs(1_000, id, "shell", json!({ "command": "npm test" })).await;
    }
    heard.until(1_500).await;
    for id in ["a", "b", "c"] {
        heard.now("session.tool.success", end(id));
    }
    heard.until(20_000).await;
    assert_eq!((notes(&heard).last().unwrap().as_str(), heard.line()["nods"].as_u64()), ("2 steps", Some(0)));
}

/// Some agents' plan is one call that stays open until the turn ends: it's changed only once the
/// agent says so, and meanwhile never what it's at.
#[tokio::test(start_paused = true)]
async fn a_plan_is_updated_only_once_its_agent_says_so() {
    let nods = |heard: &Heard| heard.line()["nods"].as_u64().unwrap();
    let plan = json!({ "todos": [{ "content": "Look", "status": "pending" }] });
    let mut heard = Heard::new();
    heard.command(500, 900, "a", "npm test").await;
    heard.runs(2_000, "plan", "todowrite", plan.clone()).await;
    heard.until(2_500).await;
    assert_eq!((words(heard.last()).as_str(), nods(&heard)), ("Updating its plan", 1));
    heard.until(20_000).await;
    assert_eq!((words(heard.last()).as_str(), heard.line()["running"].as_bool(), nods(&heard)), ("Ran the tests", Some(false), 1), "the line doesn't stay on it");
    // Told again as it changes, and then it fails.
    heard.then(21_000, "session.tool.called", json!({ "id": "plan", "name": "todowrite", "input": plan })).await;
    heard.until(23_000).await;
    assert_eq!(heard.said()[heard.said().len() - 2..], ["Updating its plan", "Ran the tests"]);
    // Nor does it hide that its agent is silent.
    heard.until(150_000).await;
    assert_eq!(heard.line()["look"], "shut");
    heard.then(151_000, "session.tool.failed", json!({ "id": "plan", "name": "todowrite", "input": plan })).await;
    heard.until(155_000).await;
    assert_eq!((words(heard.last()).as_str(), heard.line()["note"].as_str(), nods(&heard)), ("Updating its plan", Some("failed"), 1));
    // One that ends as it's told is done, as any step.
    heard.runs(160_000, "quick", "todowrite", plan).await;
    heard.ends(160_050, "quick").await;
    assert_eq!((words(heard.last()).as_str(), nods(&heard)), ("Updated its plan", 2));
}

/// A step whose end is never told is over once its agent goes on: with another answer, or words.
#[tokio::test(start_paused = true)]
async fn a_step_whose_end_never_comes_is_left_once_the_agent_goes_on() {
    for on in ["session.step.started", "session.text.started", "session.reasoning.started", "session.step.ended"] {
        let mut heard = Heard::new();
        heard.runs(1_000, "lost", "shell", json!({ "command": "npm run build" })).await;
        heard.then(3_000, on, json!({})).await;
        heard.command(4_000, 5_000, "a", "npm test").await;
        heard.until(100_000).await;
        assert_eq!((words(heard.last()).as_str(), heard.line()["running"].as_bool()), ("Ran the tests", Some(false)), "{on}: it isn't gone back to");
        assert_eq!((heard.last()["steps"].as_u64(), heard.line()["nods"].as_u64()), (Some(1), Some(1)), "{on}: nobody says it's done");
        heard.until(126_000).await;
        assert_eq!((heard.line()["note"].as_str(), heard.line()["look"].as_str()), (Some("no word for 2 min"), Some("shut")), "{on}");
        // Its end comes after all.
        heard.ends(130_000, "lost").await;
        heard.until(132_000).await;
        assert_eq!((words(heard.last()).as_str(), heard.line()["nods"].as_u64()), ("Built the project", Some(2)), "{on}");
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

#[tokio::test(start_paused = true)]
async fn many_steps_that_end_together_are_told_once() {
    let mut heard = Heard::new();
    for n in 0..30 {
        heard.runs(1_000, &format!("t{n}"), "shell", json!({ "command": "npm test" })).await;
    }
    heard.until(3_000).await;
    let told = heard.seen.len();
    for n in 0..30 {
        heard.ends(3_000 + n * 5, &format!("t{n}")).await;
    }
    heard.until(10_000).await;
    let after = &heard.seen[told..];
    assert!(after.len() <= 4, "{} told: {after:?}", after.len());
    assert_eq!((words(heard.last()).as_str(), heard.last()["steps"].as_u64()), ("Ran the tests", Some(30)));
    assert!(heard.line()["nods"].as_u64().unwrap() <= 2, "{}", heard.line());
}

#[tokio::test(start_paused = true)]
async fn a_group_hears_only_the_kind_even_in_the_older_title_and_after_completion() {
    for (name, input, doing, did) in [
        ("read", json!({"filePath":"private/Anna.md"}), "Reading files", "Read files"),
        ("grep", json!({"path":"clients/Anna Schmidt","pattern":"Anna"}), "Searching", "Searched"),
        ("shell", json!({"command":"cat Anna.md","description":"Read Anna notes"}), "Running a command", "Ran a command"),
        ("edit", json!({"filePath":"Anna.md"}), "Editing files", "Edited files"),
        ("webfetch", json!({"url":"https://anna.example"}), "Browsing", "Browsed"),
        ("mcp__anna__lookup", json!({}), "Using a tool", "Used a tool"),
    ] {
        let mut heard = Heard::new();
        heard.now("session.execution.started", json!({"turn":"msg_group"}));
        heard.runs(1, "Anna-call", name, input).await;
        heard.until(10_001).await;
        for (title, nods) in [(doing, 0), (did, 1)] {
            if nods == 1 {
                heard.ends(10_002, "Anna-call").await;
            }
            let GroupActivity::Answers(line) = heard.lines.group(SES, "msg_group") else { panic!("missing group line") };
            assert_eq!(words(&line), title);
            assert_eq!(line["title"], title);
            assert_eq!(line["line"]["nods"], nods);
            assert!(line.get("steps").is_none() && !line.to_string().to_lowercase().contains("anna"));
            if nods == 0 {
                assert_eq!(line["line"]["elapsed"], 10_000);
            }
        }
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
