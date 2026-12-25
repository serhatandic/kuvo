//! A bot's one memory, through the resident's sessions: its `MEMORY.md` in what every agent is
//! told as its conversation starts (once, not with every message), its own edits not said back
//! to it, somebody else's said once,
//! a long one cut, given again after a summary, with another agent and on another computer, and
//! its agent's own memory off for bots only; and one that has grown, tidied by the bot when it's
//! asked, a copy kept first. Real: the session store, the resident's runs, the
//! bot's folder and Kuvo Code's words for bots. A stand-in: the coding agent, the same for every
//! kind (each adapter takes `TurnInput::instructions` as its own instructions and `bot` as its
//! memory switch: tests/claude_threads.rs and the adapters' own tests cover those).

use kuvo_agents::{
    account_check::{AccountStatus, CheckFailure},
    accounts::{Account, AgentKind},
    catalog::Models,
    hold::{Controller, Record, TurnNote},
    inbox::{Delivery, Input},
    permissions::ConfigLocation,
    resident::ResidentAgents,
    roster::{Agent, Factory},
    runtime::{AdapterCall, Adoption, Runtime},
    session::{
        ActiveTurn, EventEnvelope, Outcome, Prompt, SessionContext, Steer, TextKind, Thread,
        ToolState, TurnError, TurnEvent, TurnInput, TurnKind, TurnResult, TurnSink,
    },
    session_runs::SessionRuns,
    session_store::{MessageOrder, SessionStore},
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

/// What the stand-in agent was given, turn by turn.
#[derive(Default)]
struct Script {
    prompts: Vec<String>,
    instructions: Vec<String>,
    bot: Vec<bool>,
    /// A line it adds to this file in its next turn, as a bot editing its own memory does.
    remember: Option<(PathBuf, String)>,
    /// What the user leaves in this file during its next turn, after whatever the bot did.
    outside: Option<(PathBuf, String)>,
    /// Its next turn summarises the conversation.
    summarise: bool,
    /// Its next turn fails, after what it did.
    fail: bool,
    /// The user stops its next turn, after what it did.
    stop: bool,
}

type Shared = Arc<Mutex<Script>>;

struct Stand(Shared);

impl Factory for Stand {
    fn create(&self, _: &Account, _: Option<PathBuf>) -> std::io::Result<Arc<dyn Agent>> {
        Ok(Arc::new(StandAgent(self.0.clone())))
    }
}

struct StandAgent(Shared);

impl Adoption for StandAgent {
    fn accepts(&self, _: &Record, _: &BTreeMap<String, TurnNote>) -> bool {
        false
    }

    fn attach<'a>(
        &'a self,
        _: &'a Account,
        _: Record,
        _: BTreeMap<String, TurnNote>,
        _: Controller,
    ) -> AdapterCall<'a, ()> {
        Box::pin(async { Ok(()) })
    }
}

impl Agent for StandAgent {
    fn probe_account(
        &self,
    ) -> futures_util::future::BoxFuture<'_, Result<AccountStatus, CheckFailure>> {
        Box::pin(async { Err(CheckFailure::TimedOut) })
    }

    fn models(&self, _: bool) -> AdapterCall<'_, Models> {
        Box::pin(async { Ok(Models::default()) })
    }

    fn open_thread(&self, _: SessionContext) -> AdapterCall<'_, Arc<dyn Thread>> {
        let thread: Arc<dyn Thread> = Arc::new(StandThread(self.0.clone()));
        Box::pin(async move { Ok(thread) })
    }

    fn shutdown(&self) -> AdapterCall<'_, ()> {
        Box::pin(async { Ok(()) })
    }
}

struct StandThread(Shared);

impl Thread for StandThread {
    fn start(
        &self,
        input: TurnInput,
        sink: Arc<dyn TurnSink>,
    ) -> AdapterCall<'_, Arc<dyn ActiveTurn>> {
        let script = self.0.clone();
        Box::pin(async move {
            let text = match &input.kind {
                TurnKind::Prompt(prompt) => prompt.text.clone(),
                _ => String::new(),
            };
            let (remember, outside, summarise, outcome) = {
                let mut script = script.lock().unwrap();
                script.prompts.push(text);
                script.instructions.push(input.instructions.clone());
                script.bot.push(input.bot);
                let outcome = if std::mem::take(&mut script.fail) {
                    Outcome::Failed(TurnError { kind: "error".into(), message: "The connection was lost.".into(), status: None, limit: None })
                } else if std::mem::take(&mut script.stop) {
                    Outcome::Interrupted
                } else {
                    Outcome::Succeeded
                };
                (script.remember.take(), script.outside.take(), std::mem::take(&mut script.summarise), outcome)
            };
            tokio::spawn(run(sink, remember, outside, summarise, outcome));
            let turn: Arc<dyn ActiveTurn> = Arc::new(StandTurn);
            Ok(turn)
        })
    }
}

async fn run(
    sink: Arc<dyn TurnSink>,
    remember: Option<(PathBuf, String)>,
    outside: Option<(PathBuf, String)>,
    summarise: bool,
    outcome: Outcome,
) {
    let say = |event| EventEnvelope {
        position: None,
        delivery: kuvo_agents::session::Delivery::Live,
        event,
    };
    let _ = sink.event(say(TurnEvent::StepStarted { model: None })).await;
    if let Some((file, line)) = remember {
        let text = std::fs::read_to_string(&file).unwrap();
        std::fs::write(&file, format!("{text}{line}\n")).unwrap();
        let _ = sink
            .event(say(TurnEvent::Tool {
                id: format!("call_{}", line.len()),
                name: "edit".into(),
                state: ToolState::Completed { input: json!({"file_path": file}), content: Vec::new() },
                metadata: Default::default(),
            }))
            .await;
    }
    if let Some((file, text)) = outside {
        std::fs::write(&file, text).unwrap();
        // (Plainly after the bot's own edit, however fast this ran.)
        let later = std::time::SystemTime::now() + Duration::from_secs(60);
        std::fs::File::options().write(true).open(&file).unwrap().set_modified(later).unwrap();
    }
    let _ = sink
        .event(say(TurnEvent::TextDelta {
            kind: TextKind::Text,
            block: None,
            delta: "done".into(),
        }))
        .await;
    let _ = sink
        .event(say(TurnEvent::StepEnded {
            usage: None,
            finish: None,
            error: None,
        }))
        .await;
    if summarise {
        let _ = sink.event(say(TurnEvent::CompactionStarted)).await;
        let _ = sink
            .event(say(TurnEvent::CompactionEnded { succeeded: true }))
            .await;
    }
    let _ = sink
        .event(say(TurnEvent::Finished(TurnResult {
            outcome,
            took_prompt: true,
            missed: Vec::new(),
        })))
        .await;
}

struct StandTurn;

impl ActiveTurn for StandTurn {
    fn steer(&self, _: Prompt) -> AdapterCall<'_, Steer> {
        Box::pin(async { Ok(Steer::Declined) })
    }

    fn interrupt(&self) -> AdapterCall<'_, ()> {
        Box::pin(async { Ok(()) })
    }
}

struct Case {
    _scratch: tempfile::TempDir,
    root: PathBuf,
    store: SessionStore,
    script: Shared,
    runs: SessionRuns,
    sent: HashMap<String, usize>,
}

const MEMORY: &str = "# Ada's memory\n\nThe build runs on lokum.\n";
const LOADED: &str = "as it was when this conversation started:";
const CHANGED: &str = "was changed outside this conversation since you last saw it";

impl Case {
    async fn new() -> Self {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path().canonicalize().unwrap();
        std::fs::create_dir_all(root.join("bin")).unwrap();
        std::fs::write(
            root.join("bin/bot-words.json"),
            include_str!("../../../resources/shared/bot-words.json"),
        )
        .unwrap();
        std::fs::write(root.join("machine-id"), "mac-one\n").unwrap();
        let store = SessionStore::new(root.join("agents/sessions"));
        let script = Shared::default();
        let home = kuvo_store::home::Home::new(root.clone()).unwrap();
        let factories: HashMap<AgentKind, Arc<dyn Factory>> = AgentKind::ALL
            .into_iter()
            .map(|kind| (kind, Arc::new(Stand(script.clone())) as Arc<dyn Factory>))
            .collect();
        let (agents, _) = ResidentAgents::start(Runtime::for_home(&home), factories)
            .await
            .unwrap();
        let runs = SessionRuns::start(agents, store.clone(), root.clone(), ConfigLocation::Machine);
        Self {
            _scratch: scratch,
            root,
            store,
            script,
            runs,
            sent: HashMap::new(),
        }
    }

    /// A conversation on `provider`; a bot's (`bot`) with its folder and `MEMORY.md`.
    fn create(&self, id: &str, provider: &str, bot: Option<&str>) -> String {
        let folder = self.root.join("agents/sessions").join(id);
        std::fs::create_dir_all(&folder).unwrap();
        let mut header = json!({
            "id": id, "projectID": "stand", "agent": "build",
            "location": {"directory": self.root},
            "model": {"providerID": provider, "id": "one"},
            "time": {"created": 1, "updated": 1},
        });
        if let Some(bot) = bot {
            header["metadata"] = json!({"kuvo": {"bot": bot}});
            let own = self.root.join("bots").join(bot);
            std::fs::create_dir_all(own.join("memory")).unwrap();
            std::fs::write(own.join("session"), id).unwrap();
            std::fs::write(own.join("MEMORY.md"), MEMORY).unwrap();
        }
        std::fs::write(folder.join("session.json"), header.to_string()).unwrap();
        id.to_owned()
    }

    fn memory(&self, bot: &str) -> PathBuf {
        self.root.join("bots").join(bot).join("MEMORY.md")
    }

    /// A message sent, and its turn over.
    async fn send(&mut self, id: &str, text: &str) {
        let total: usize = self.sent.values().sum();
        let sent = {
            let count = self.sent.entry(id.to_owned()).or_default();
            *count += 1;
            *count
        };
        let message = format!("msg_test{:08}", total + 1);
        let turns = self.with(|script| script.prompts.len());
        let mut input = Input::new(message, text.into(), Vec::new(), Delivery::Steer);
        kuvo_store::message_origin::mark_person(&mut input.metadata, true);
        self.runs
            .prompt(
                id.into(),
                input,
                None,
            )
            .await
            .unwrap();
        let mut tries = 0;
        loop {
            let started = self.with(|script| script.prompts.len()) > turns;
            if started && self.idles(id).await >= sent && !self.runs.running().contains(id) {
                return;
            }
            tries += 1;
            assert!(tries < 500, "{id}'s turn didn't end");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn idles(&self, id: &str) -> usize {
        let page = self
            .store
            .message_page(id, None, 500, MessageOrder::OldestFirst)
            .await
            .unwrap();
        page.map(|page| page.messages)
            .unwrap_or_default()
            .iter()
            .filter(|row| row["type"] == "idle")
            .count()
    }

    fn with<T>(&self, read: impl FnOnce(&mut Script) -> T) -> T {
        read(&mut self.script.lock().unwrap())
    }

    fn last(&self) -> (String, String, bool) {
        self.with(|script| {
            (
                script.prompts.last().unwrap().clone(),
                script.instructions.last().unwrap().clone(),
                *script.bot.last().unwrap(),
            )
        })
    }

    fn set_provider(&self, id: &str, provider: &str) {
        let file = self.root.join("agents/sessions").join(id).join("session.json");
        let mut header: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        header["model"]["providerID"] = provider.into();
        std::fs::write(file, header.to_string()).unwrap();
    }
}

fn file_of(root: &Path, bot: &str) -> String {
    root.join("bots").join(bot).join("MEMORY.md").display().to_string()
}

#[tokio::test]
async fn a_bots_conversation_starts_with_its_memory_on_every_agent_and_its_agents_own_memory_off() {
    let mut case = Case::new().await;
    for (index, kind) in AgentKind::ALL.into_iter().enumerate() {
        let bot = format!("bot_ada{index}");
        let id = case.create(&format!("ses_bot{index}"), kind.provider(), Some(&bot));
        case.send(&id, "hello").await;
        let (prompt, instructions, own_off) = case.last();
        assert!(
            instructions.contains(&format!(
                "Your memory, {}, {LOADED}\n\n<memory>\n# Ada's memory\n\nThe build runs on lokum.\n</memory>",
                file_of(&case.root, &bot)
            )),
            "{}: {instructions}",
            kind.name()
        );
        assert_eq!(prompt, "hello", "{}: nothing is said ahead of its first message", kind.name());
        assert!(own_off, "{}: its agent's own memory is off for a bot", kind.name());
    }
    // An ordinary conversation is given no bot's memory, and keeps its agent's own.
    let id = case.create("ses_plain", AgentKind::Claude.provider(), None);
    case.send(&id, "hello").await;
    let (_, instructions, own_off) = case.last();
    assert!(!instructions.contains("<memory>"), "{instructions}");
    assert!(!own_off);
}

#[tokio::test]
async fn its_own_edit_isnt_said_back_and_somebody_elses_is_said_once() {
    let mut case = Case::new().await;
    let id = case.create("ses_ada", AgentKind::Claude.provider(), Some("bot_ada"));
    case.send(&id, "hello").await;
    let (_, first, _) = case.last();
    // The bot keeps something in its memory in its turn.
    let file = case.memory("bot_ada");
    case.with(|script| script.remember = Some((file.clone(), "Deploys go out on Fridays.".into())));
    case.send(&id, "keep this").await;
    case.send(&id, "next").await;
    let (prompt, instructions, _) = case.last();
    assert_eq!(prompt, "next", "its own edit isn't said back to it");
    assert_eq!(instructions, first, "what it's given stays the same: its prompt is cached");
    // The user changes it between turns.
    let text = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, format!("{text}Call me Sam.\n")).unwrap();
    case.send(&id, "and now").await;
    let (prompt, instructions, _) = case.last();
    let said = format!(
        "<system-reminder>\nYour memory, {}, {CHANGED}. It now reads:\n\n<memory>\n{}</memory>\n</system-reminder>\n\nand now",
        file_of(&case.root, "bot_ada"),
        std::fs::read_to_string(&file).unwrap()
    );
    assert_eq!(prompt, said);
    assert_eq!(instructions, first, "said with its message, not by changing its instructions");
    case.send(&id, "again").await;
    assert_eq!(case.last().0, "again", "said once");
}

#[tokio::test]
async fn an_edit_the_user_makes_while_the_bot_works_is_said_once_with_its_next_message() {
    let mut case = Case::new().await;
    let id = case.create("ses_ada", AgentKind::Claude.provider(), Some("bot_ada"));
    let file = case.memory("bot_ada");
    case.send(&id, "hello").await;
    let (_, first, _) = case.last();
    let own = format!("{MEMORY}Deploys go out on Fridays.\n");
    for (doing, remember, left) in [
        ("the bot leaves it alone", None, format!("{MEMORY}Call me Sam.\n")),
        ("after the bot's own edit", Some("Deploys go out on Fridays."), format!("{MEMORY}Call me Alex.\n")),
        ("undoing the bot's own edit", Some("Deploys go out on Mondays."), own),
    ] {
        if doing.starts_with("undoing") {
            // What it knew as this turn started is what's put back.
            std::fs::write(&file, &left).unwrap();
            case.send(&id, "look").await;
        }
        case.with(|script| {
            script.remember = remember.map(|line| (file.clone(), line.to_owned()));
            script.outside = Some((file.clone(), left.clone()));
        });
        case.send(&id, "work").await;
        case.send(&id, "go on").await;
        let (prompt, instructions, _) = case.last();
        assert_eq!(
            prompt,
            format!(
                "<system-reminder>\nYour memory, {}, {CHANGED}. It now reads:\n\n<memory>\n{left}</memory>\n</system-reminder>\n\ngo on",
                file_of(&case.root, "bot_ada"),
            ),
            "{doing}"
        );
        assert_eq!(instructions, first, "{doing}: its prompt stays cached");
        case.send(&id, "again").await;
        assert_eq!(case.last().0, "again", "{doing}: said once");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), left, "{doing}: the edit stays");
    }
}

#[tokio::test]
async fn a_memory_over_8_kb_is_cut_at_a_lines_end_and_the_bot_is_told() {
    let mut case = Case::new().await;
    let id = case.create("ses_long", AgentKind::Codex.provider(), Some("bot_long"));
    let lines: Vec<String> = (0..400).map(|at| format!("- fact number {at:03}: kept for next time, in a line of its own")).collect();
    let text = format!("# Long's memory\n\n{}\n", lines.join("\n"));
    assert!(text.len() > 20_000);
    std::fs::write(case.memory("bot_long"), &text).unwrap();
    case.send(&id, "hello").await;
    let (_, instructions, _) = case.last();
    let body = instructions
        .split("<memory>\n")
        .nth(1)
        .and_then(|rest| rest.split("\n</memory>").next())
        .unwrap();
    assert!(body.len() <= kuvo_agents::bot_memory::LIMIT, "{}", body.len());
    assert!(text.starts_with(&format!("{body}\n")), "cut at a line's end");
    assert!(body.len() > kuvo_agents::bot_memory::LIMIT - 80, "as much as fits");
    assert!(instructions.contains(
        "</memory>\n\nIt's longer than Kuvo Code loads, so only its first 8 KB is here; the rest is in the file."
    ));
    // Nothing is deleted.
    assert_eq!(std::fs::read_to_string(case.memory("bot_long")).unwrap(), text);
}

#[tokio::test]
async fn its_memory_is_given_again_after_a_summary_with_another_agent_and_on_another_computer() {
    let mut case = Case::new().await;
    let id = case.create("ses_ada", AgentKind::Claude.provider(), Some("bot_ada"));
    let file = case.memory("bot_ada");
    case.send(&id, "hello").await;
    let mut kept = "The build runs on lokum.".to_owned();
    for (step, change) in ["summary", "agent", "computer"].into_iter().enumerate() {
        // Its own edit, in its turn: not said back, and it's in what it's given next time.
        let line = format!("Learned at step {step}.");
        case.with(|script| {
            script.remember = Some((file.clone(), line.clone()));
            script.summarise = change == "summary";
        });
        case.send(&id, "work").await;
        let (_, before, _) = case.last();
        assert!(!before.contains(&line));
        match change {
            "agent" => case.set_provider(&id, AgentKind::Codex.provider()),
            "computer" => std::fs::write(case.root.join("machine-id"), "mini-two\n").unwrap(),
            _ => {}
        }
        case.send(&id, "go on").await;
        let (prompt, instructions, _) = case.last();
        assert_eq!(prompt, "go on", "{change}: nothing said ahead of it");
        assert!(instructions.contains(&format!("{kept}\n{line}\n</memory>")), "{change}: {instructions}");
        kept = format!("{kept}\n{line}");
    }
}

#[tokio::test]
async fn the_bot_is_asked_once_to_sort_what_was_brought_over() {
    let mut case = Case::new().await;
    let id = case.create("ses_ada", AgentKind::Codex.provider(), Some("bot_ada"));
    let folder = case.root.join("bots/bot_ada");
    std::fs::write(folder.join(kuvo_agents::bot_memory::SORT), "").unwrap();
    case.send(&id, "hello").await;
    let (prompt, _, _) = case.last();
    assert!(
        prompt.starts_with("<system-reminder>\nKuvo Code now keeps one memory for you"),
        "{prompt}"
    );
    assert!(prompt.ends_with("</system-reminder>\n\nhello"));
    assert!(!folder.join(kuvo_agents::bot_memory::SORT).exists());
    case.send(&id, "next").await;
    assert_eq!(case.last().0, "next");
}

const GROWN: &str = "Your memory has grown: ";

/// `bytes` of notes, a line each.
fn notes(bytes: usize) -> String {
    "- a fact kept for next time, in a line of its own\n".chars().cycle().take(bytes - 1).chain(['\n']).collect()
}

/// The copies kept of a bot's memory, oldest first: each its files by their paths.
fn copies(bot: &Path) -> Vec<BTreeMap<String, String>> {
    let folder = bot.join(kuvo_agents::bot_memory::tidy::COPIES);
    let mut kept: Vec<PathBuf> = std::fs::read_dir(&folder).into_iter().flatten().map(|entry| entry.unwrap().path()).collect();
    kept.sort();
    kept.iter().map(|copy| memory_in(copy)).collect()
}

/// A bot's memory, or a copy of it: `MEMORY.md` and the files in `memory/`.
fn memory_in(folder: &Path) -> BTreeMap<String, String> {
    let mut files = BTreeMap::from([("MEMORY.md".to_owned(), std::fs::read_to_string(folder.join("MEMORY.md")).unwrap())]);
    for entry in std::fs::read_dir(folder.join("memory")).into_iter().flatten() {
        let path = entry.unwrap().path();
        files.insert(format!("memory/{}", path.file_name().unwrap().to_str().unwrap()), std::fs::read_to_string(&path).unwrap());
    }
    files
}

#[tokio::test]
async fn a_bot_whose_memory_has_grown_is_asked_once_to_tidy_it_with_every_agent_and_a_copy_is_kept_first() {
    let mut case = Case::new().await;
    for (index, kind) in AgentKind::ALL.into_iter().enumerate() {
        let bot = format!("bot_tidy{index}");
        let id = case.create(&format!("ses_tidy{index}"), kind.provider(), Some(&bot));
        let folder = case.root.join("bots").join(&bot);
        case.send(&id, "hello").await;
        assert_eq!(case.last().0, "hello", "{}: a small one is left alone", kind.name());
        std::fs::write(folder.join("memory/deploys.md"), "Deploys go out on Fridays.\n").unwrap();
        std::fs::write(folder.join("MEMORY.md"), notes(9_000)).unwrap();
        let before = memory_in(&folder);
        // It tidies in the turn it's asked in.
        case.with(|script| script.outside = Some((folder.join("MEMORY.md"), notes(6_000))));
        case.send(&id, "ship it").await;
        let (prompt, _, _) = case.last();
        assert!(prompt.contains(&format!("{GROWN}MEMORY.md is 9 KB, of which you're given the first 8, and memory/ is 1 KB.")), "{}: {prompt}", kind.name());
        assert!(prompt.ends_with("</system-reminder>\n\nship it"), "{}: with its message, not in place of it", kind.name());
        assert!(!prompt.contains('⟦'), "{prompt}");
        assert_eq!(copies(&folder), [before], "{}: as it was, whole", kind.name());
        // Not again, nor as it grows a little past the limit: only well past what it was tidied to.
        for (bytes, asked) in [(6_000, false), (8_900, false), (9_100, true), (9_100, false), (13_000, false), (13_700, true)] {
            std::fs::write(folder.join("MEMORY.md"), notes(bytes)).unwrap();
            case.send(&id, "go on").await;
            assert_eq!(case.last().0.contains(GROWN), asked, "{} at {bytes}", kind.name());
        }
        assert_eq!(copies(&folder).len(), 3, "{}: one each time it was asked", kind.name());
    }
    // An ordinary conversation has no memory to tidy.
    let id = case.create("ses_plain", AgentKind::Claude.provider(), None);
    case.send(&id, "hello").await;
    assert_eq!(case.last().0, "hello");
}

#[tokio::test]
async fn a_memory_folder_that_has_grown_is_tidied_too_but_what_was_brought_over_doesnt_count() {
    let mut case = Case::new().await;
    let id = case.create("ses_ada", AgentKind::Codex.provider(), Some("bot_ada"));
    let folder = case.root.join("bots/bot_ada");
    std::fs::write(folder.join("memory/claude-code.md"), "- [Setup](setup.md): how it's set up\n").unwrap();
    std::fs::write(folder.join("memory/setup.md"), notes(150_000)).unwrap();
    std::fs::write(folder.join("memory/own.md"), notes(100_000)).unwrap();
    case.send(&id, "hello").await;
    assert_eq!(case.last().0, "hello");
    std::fs::write(folder.join("memory/more.md"), notes(3_000)).unwrap();
    // While it's still to sort what was brought over, only that is asked.
    std::fs::write(folder.join(kuvo_agents::bot_memory::SORT), "").unwrap();
    case.send(&id, "go on").await;
    assert!(!case.last().0.contains(GROWN), "{}", case.last().0);
    let before = memory_in(&folder);
    case.send(&id, "go on").await;
    let (prompt, _, _) = case.last();
    assert!(prompt.contains("memory/ is 101 KB") && prompt.contains("Don't delete any file listed in memory/claude-code.md"), "{prompt}");
    assert_eq!(copies(&folder), [before]);
    // It got smaller later, in other work: it's from there that it has to grow.
    std::fs::remove_file(folder.join("memory/more.md")).unwrap();
    std::fs::write(folder.join("memory/own.md"), notes(60_000)).unwrap();
    case.send(&id, "go on").await;
    std::fs::write(folder.join("memory/own.md"), notes(110_000)).unwrap();
    case.send(&id, "go on").await;
    assert!(case.last().0.contains(GROWN), "{}", case.last().0);
}

#[tokio::test]
async fn a_bot_isnt_asked_to_tidy_a_memory_kuvo_couldnt_copy_first() {
    let mut case = Case::new().await;
    let id = case.create("ses_ada", AgentKind::Claude.provider(), Some("bot_ada"));
    let folder = case.root.join("bots/bot_ada");
    std::fs::write(folder.join("MEMORY.md"), notes(9_000)).unwrap();
    // Something else is where the copies go.
    let there = folder.join(kuvo_agents::bot_memory::tidy::COPIES);
    std::fs::write(&there, "the bot's own").unwrap();
    case.send(&id, "hello").await;
    let (prompt, instructions, _) = case.last();
    assert_eq!(prompt, "hello");
    assert!(instructions.contains("so only its first 8 KB is here"), "{instructions}");
    assert!(!instructions.contains("Move details"), "nor told to by what says it's cut: {instructions}");
    assert_eq!(std::fs::read_to_string(&there).unwrap(), "the bot's own");
    std::fs::remove_file(&there).unwrap();
    // A link's contents are elsewhere: tidying could change what isn't in the copy.
    #[cfg(unix)]
    {
        let elsewhere = case.root.join("elsewhere.md");
        std::fs::write(&elsewhere, "not only the bot's").unwrap();
        std::os::unix::fs::symlink(&elsewhere, folder.join("memory/linked.md")).unwrap();
        case.send(&id, "go on").await;
        assert_eq!(case.last().0, "go on");
        std::fs::remove_file(folder.join("memory/linked.md")).unwrap();
    }
    case.send(&id, "and now").await;
    assert!(case.last().0.contains(GROWN), "asked once it can be copied: {}", case.last().0);
    assert_eq!(copies(&folder), [memory_in(&folder)]);
}

#[tokio::test]
async fn a_turn_that_fails_while_tidying_leaves_the_copy_of_the_whole_memory() {
    let mut case = Case::new().await;
    let id = case.create("ses_ada", AgentKind::Claude.provider(), Some("bot_ada"));
    let folder = case.root.join("bots/bot_ada");
    let file = folder.join("MEMORY.md");
    std::fs::write(&file, notes(20_000)).unwrap();
    let whole = memory_in(&folder);
    // It fails before it changed anything: asked again, and the same copy does.
    case.with(|script| script.fail = true);
    case.send(&id, "one").await;
    assert!(case.last().0.contains(GROWN));
    // It fails halfway: asked again, with a copy of what's left beside the first.
    case.with(|script| {
        script.fail = true;
        script.outside = Some((file.clone(), notes(12_000)));
    });
    case.send(&id, "two").await;
    assert!(case.last().0.contains(GROWN));
    assert_eq!(copies(&folder), std::slice::from_ref(&whole));
    let half = memory_in(&folder);
    case.send(&id, "three").await;
    assert!(case.last().0.contains(GROWN));
    assert_eq!(copies(&folder), [whole, half]);
    case.send(&id, "four").await;
    assert!(!case.last().0.contains(GROWN), "once that turn went, not again");
}

#[tokio::test]
async fn a_turn_the_user_stops_doesnt_count_as_having_tidied() {
    let mut case = Case::new().await;
    let id = case.create("ses_ada", AgentKind::Claude.provider(), Some("bot_ada"));
    let folder = case.root.join("bots/bot_ada");
    std::fs::write(folder.join("MEMORY.md"), notes(20_000)).unwrap();
    case.with(|script| script.stop = true);
    case.send(&id, "one").await;
    assert!(case.last().0.contains(GROWN));
    case.send(&id, "two").await;
    assert!(case.last().0.contains(GROWN), "asked again: {}", case.last().0);
    assert_eq!(copies(&folder), [memory_in(&folder)], "the same copy does");
    case.send(&id, "three").await;
    assert!(!case.last().0.contains(GROWN), "once a turn went");
}
