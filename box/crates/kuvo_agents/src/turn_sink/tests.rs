//! A call that was weighed just before an Always answer, and is only then about to wait for its
//! own: the conversation's real rules, its real ask book and the real answer, with the call held
//! between the two.

use super::{AskPort, TurnPolicy};
use crate::{
    live_asks::{Ask, AskKey, LiveAsks},
    permissions::{
        ConfigLocation, Effect, Policy, Rule,
        turn::{Settings, TurnRules},
    },
    resident::ResidentAgents,
    runtime::{AdapterCall, Runtime},
    session::{
        ActiveTurn, AskSink, Decision, PermissionAsk, PermissionReply, Preflight, Thread, TurnInput,
        TurnSink,
    },
    session_runs::SessionRuns,
    session_store::SessionStore,
};
use std::{
    collections::HashMap,
    io::{self, ErrorKind},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{sync::Semaphore, task::JoinHandle};

const SHOW: &str = "kuvo_queue_show";
const UPDATE: &str = "kuvo_queue_update";

struct NoThread;

impl Thread for NoThread {
    fn start(&self, _: TurnInput, _: Arc<dyn TurnSink>) -> AdapterCall<'_, Arc<dyn ActiveTurn>> {
        Box::pin(async { Err(io::Error::other("No turn starts here.")) })
    }
}

/// A conversation's rules, stopping a call once it's weighed and before it waits for an answer.
struct Held {
    rules: TurnRules,
    weighed: AtomicUsize,
    reached: Semaphore,
    go: Semaphore,
}

impl TurnPolicy for Held {
    fn refuses_path(&self, ask: &PermissionAsk) -> bool {
        self.rules.refuses_path(ask)
    }

    fn recheck(&self, ask: &PermissionAsk, previous: usize) -> AdapterCall<'_, bool> {
        let ask = ask.clone();
        Box::pin(async move {
            let result = self.rules.recheck(&ask, previous).await;
            self.weighed.fetch_add(1, Ordering::SeqCst);
            result
        })
    }

    fn preflight(&self, ask: PermissionAsk, native_plan: bool) -> AdapterCall<'_, Preflight> {
        self.rules.preflight(ask, native_plan)
    }

    fn permission(&self, ask: &PermissionAsk) -> AdapterCall<'_, Option<Decision>> {
        let ask = ask.clone();
        Box::pin(async move {
            let decision = TurnPolicy::permission(&self.rules, &ask).await;
            self.weighed.fetch_add(1, Ordering::SeqCst);
            decision
        })
    }

    fn verify_reply<'a>(&'a self, ask: &'a PermissionAsk) -> AdapterCall<'a, ()> {
        TurnPolicy::verify_reply(&self.rules, ask)
    }

    fn remember(&self, ask: &PermissionAsk) {
        self.rules.remember(ask);
    }

    fn card(&self, ask: PermissionAsk) -> AdapterCall<'_, PermissionAsk> {
        Box::pin(async move {
            self.reached.add_permits(1);
            self.go.acquire().await.unwrap().forget();
            self.rules.card(ask).await
        })
    }
}

struct Call {
    key: AskKey,
    held: Arc<Held>,
    answer: JoinHandle<io::Result<PermissionReply>>,
}

impl Call {
    async fn weighed(&self) {
        soon(self.held.reached.acquire()).await.unwrap().forget();
    }

    fn go_on(&self) {
        self.held.go.add_permits(1);
    }

    async fn waits(&self, asks: &LiveAsks) {
        let mut pending = asks.pending();
        soon(pending.wait_for(|asks| asks.contains_key(&self.key)))
            .await
            .unwrap();
    }

    async fn answered(self) -> PermissionReply {
        soon(self.answer).await.unwrap().unwrap()
    }
}

async fn soon<T>(wait: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(10), wait)
        .await
        .expect("it came in time")
}

struct Case {
    _scratch: tempfile::TempDir,
    root: PathBuf,
    store: SessionStore,
    runs: SessionRuns,
}

impl Case {
    async fn new() -> Self {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path().canonicalize().unwrap();
        std::fs::create_dir_all(root.join("project")).unwrap();
        let store = SessionStore::new(root.join("agents/sessions"));
        for session in ["ses_one", "ses_two"] {
            let folder = root.join("agents/sessions").join(session);
            std::fs::create_dir_all(&folder).unwrap();
            let asks = |action| Rule::new(action, "*", Effect::Ask);
            let header = serde_json::json!({
                "id": session,
                "location": {"directory": root.join("project")},
                "permissions": [asks(SHOW), asks(UPDATE), asks("shell")],
            });
            std::fs::write(folder.join("session.json"), header.to_string()).unwrap();
        }
        let home = kuvo_store::home::Home::new(root.clone()).unwrap();
        let (agents, _) = ResidentAgents::start(Runtime::for_home(&home), HashMap::new())
            .await
            .unwrap();
        let runs = SessionRuns::start(agents, store.clone(), root.clone(), ConfigLocation::Machine);
        Self {
            _scratch: scratch,
            root,
            store,
            runs,
        }
    }

    fn call(&self, session: &str, turn: &str, id: &str, action: &str, resource: &str) -> Call {
        self.ask(session, turn, id, action, resource, false)
    }

    fn ask(&self, session: &str, turn: &str, id: &str, action: &str, resource: &str, requires_decision: bool) -> Call {
        let asks = self.runs.asks();
        let held = Arc::new(Held {
            rules: TurnRules {
                settings: Settings {
                    home: self.root.clone(),
                    location: ConfigLocation::Machine,
                },
                current: Policy::new(self.root.join("project"), None),
                plan: false,
                thread: Arc::new(NoThread),
                remembered: asks.remembered(session),
                store: self.store.clone(),
                session: session.into(),
            },
            weighed: AtomicUsize::new(0),
            reached: Semaphore::new(0),
            go: Semaphore::new(0),
        });
        let port = AskPort {
            asks: asks.for_turn(session.into(), turn.into()),
            policy: held.clone(),
            store: self.store.clone(),
        };
        let ask = PermissionAsk {
            id: id.into(),
            tool_call_id: None,
            action: action.into(),
            resources: vec![resource.into()],
            save: Vec::new(),
            message: None,
            metadata: Default::default(),
            already_weighed: false,
            unclassified: false,
        };
        Call {
            key: AskKey {
                session: session.into(),
                turn: turn.into(),
                id: id.into(),
            },
            held,
            answer: tokio::spawn(async move {
                if requires_decision { port.permission_needing_decision(ask).await }
                else { port.permission(ask).await }
            }),
        }
    }

    /// What's counted here, once `asks` were (their action, what a rule would name, how often).
    async fn counted(&self, asks: u64) -> Vec<(String, String, u64)> {
        let today = || jiff::Zoned::now().date();
        let count = || kuvo_store::asked::counted(&self.root, today()).unwrap().into_iter().map(|asked| (asked.action.clone(), asked.resource.clone(), asked.times(today()))).collect::<Vec<_>>();
        soon(async {
            while count().iter().map(|(.., times)| times).sum::<u64>() < asks {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        }).await;
        count()
    }

    /// `first` waits for its answer and `late` is weighed but not waiting yet, as `first` gets
    /// `decision`.
    async fn answer_first(&self, first: Call, late: &Call, decision: Decision) {
        first.go_on();
        first.waits(self.runs.asks()).await;
        late.weighed().await;
        soon(
            self.runs
                .reply_permission(first.key.clone(), decision, || false),
        )
        .await
        .unwrap();
        assert_eq!(first.answered().await, decision);
    }

    /// Nothing but the person's own answer settles `late`, which was weighed `weighed` times.
    async fn still_asks(&self, late: Call, weighed: usize) {
        late.waits(self.runs.asks()).await;
        soon(async {
            while late.held.weighed.load(Ordering::SeqCst) < weighed {
                tokio::task::yield_now().await;
            }
        })
        .await;
        // (Anything it was to be given by itself is ahead of this in the book.)
        tokio::task::yield_now().await;
        soon(
            self.runs
                .reply_permission(late.key.clone(), Decision::Reject, || false),
        )
        .await
        .expect("it was still waiting");
        assert_eq!(late.held.weighed.load(Ordering::SeqCst), weighed);
        assert_eq!(late.answered().await, Decision::Reject);
    }
}

#[tokio::test]
async fn withdrawal_cannot_turn_into_a_native_denial() {
    let case = Case::new().await;
    let asks = case.runs.asks();
    let required = case.ask("ses_one", "turn_1", "check", "shell", "git status", true);
    let cancellable = case.call("ses_one", "turn_1", "step", "shell", "git diff");
    for call in [&required, &cancellable] {
        call.go_on();
        call.waits(asks).await;
    }
    assert!(asks.withdraw("ses_one", &required.key.posted_message()).await.is_err());
    let open = asks.open_for("ses_one");
    assert_eq!(open.len(), 1);
    asks.withdraw("ses_one", &open[0].0).await.unwrap();
    assert_eq!(cancellable.answer.await.unwrap().err().unwrap().kind(), ErrorKind::Interrupted);
    assert!(case.runs.reply_permission(cancellable.key, Decision::Always, || false).await.is_err());
    case.runs.reply_permission(required.key.clone(), Decision::Once, || false).await.unwrap();
    assert_eq!(required.answered().await, Decision::Once);
    assert!(asks.pending().borrow().is_empty());
}

#[tokio::test]
async fn an_always_answer_reaches_a_call_weighed_before_it_and_waiting_after_it() {
    let case = Case::new().await;
    // (The second, as a subagent's call in the same conversation.)
    for (turn, id) in [("turn_1", "late_1"), ("turn_child", "late_2")] {
        case.runs
            .asks()
            .remembered("ses_one")
            .send_replace(Vec::new());
        let first = case.call("ses_one", "turn_1", &format!("first_{id}"), SHOW, "*");
        let late = case.call("ses_one", turn, id, SHOW, "*");
        case.answer_first(first, &late, Decision::Always).await;
        late.go_on();
        assert_eq!(late.answered().await, Decision::Once);
        assert!(case.runs.asks().pending().borrow().is_empty());
    }
}

#[tokio::test]
async fn an_always_answer_for_a_folder_reaches_a_late_edit_there() {
    let case = Case::new().await;
    let file = |name: &str| {
        case.root
            .join("elsewhere")
            .join(name)
            .to_string_lossy()
            .into_owned()
    };
    let first = case.call("ses_one", "turn_1", "first", "edit", &file("one.txt"));
    let late = case.call("ses_one", "turn_1", "late", "edit", &file("two.txt"));
    case.answer_first(first, &late, Decision::Always).await;
    late.go_on();
    assert_eq!(late.answered().await, Decision::Once);
    assert!(case.runs.asks().pending().borrow().is_empty());
}

#[tokio::test]
async fn an_always_answer_leaves_late_calls_it_doesnt_cover_asking() {
    let case = Case::new().await;
    for (id, action, resource, late_action, late_resource) in [
        ("tool", SHOW, "*", UPDATE, "*"),
        ("command", "shell", "git status", "shell", "git push"),
        (
            "both",
            "shell",
            "git status",
            "shell",
            "git status && git push",
        ),
        ("kind", "shell", "git status", SHOW, "*"),
    ] {
        case.runs
            .asks()
            .remembered("ses_one")
            .send_replace(Vec::new());
        let first = case.call(
            "ses_one",
            "turn_1",
            &format!("first_{id}"),
            action,
            resource,
        );
        let late = case.call("ses_one", "turn_1", id, late_action, late_resource);
        case.answer_first(first, &late, Decision::Always).await;
        late.go_on();
        case.still_asks(late, 2).await;
    }
}

#[tokio::test]
async fn an_always_answer_stays_in_its_own_conversation() {
    let case = Case::new().await;
    let first = case.call("ses_one", "turn_1", "first", SHOW, "*");
    let late = case.call("ses_two", "turn_1", "late", SHOW, "*");
    case.answer_first(first, &late, Decision::Always).await;
    late.go_on();
    case.still_asks(late, 1).await;
}

#[tokio::test]
async fn a_once_or_no_for_one_call_isnt_an_answer_for_a_late_one() {
    let case = Case::new().await;
    for (id, decision) in [("once", Decision::Once), ("reject", Decision::Reject)] {
        let first = case.call("ses_one", "turn_1", &format!("first_{id}"), SHOW, "*");
        let late = case.call("ses_one", "turn_1", id, SHOW, "*");
        case.answer_first(first, &late, decision).await;
        late.go_on();
        case.still_asks(late, 1).await;
    }
}

#[tokio::test]
async fn a_block_added_meanwhile_holds_over_an_always_answer() {
    let case = Case::new().await;
    let first = case.call("ses_one", "turn_1", "first", SHOW, "*");
    let late = case.call("ses_one", "turn_1", "late", SHOW, "*");
    case.answer_first(first, &late, Decision::Always).await;
    let blocks = serde_json::json!({
        "policies": [{"action": "tool.use", "resource": SHOW, "effect": "deny"}],
    });
    std::fs::write(case.root.join("project/opencode.json"), blocks.to_string()).unwrap();
    late.go_on();
    late.waits(case.runs.asks()).await;
    let allowed = soon(
        case.runs
            .reply_permission(late.key.clone(), Decision::Once, || false),
    )
    .await;
    assert_eq!(allowed.unwrap_err().kind(), ErrorKind::PermissionDenied);
    let pending = case.runs.asks().pending();
    assert!(matches!(&pending.borrow()[&late.key].ask, Ask::Permission(ask) if ask.action == SHOW));
    case.still_asks(late, 2).await;
}

#[tokio::test]
async fn an_always_answer_cannot_settle_a_read_when_blocks_are_unreadable() {
    let case = Case::new().await;
    let first = case.call("ses_one", "turn_1", "first", "read", ".env");
    let late = case.call("ses_one", "turn_1", "late", "read", ".env");
    case.answer_first(first, &late, Decision::Always).await;
    std::fs::write(case.root.join("project/opencode.json"), "{").unwrap();
    late.go_on();
    case.still_asks(late, 2).await;
}

#[tokio::test]
async fn an_unrelated_always_cannot_answer_a_call_when_its_ask_rule_disappears() {
    let case = Case::new().await;
    let first = case.call("ses_one", "turn_1", "first", SHOW, "*");
    let late = case.call("ses_one", "turn_1", "late", UPDATE, "*");
    case.answer_first(first, &late, Decision::Always).await;
    let path = case.root.join("agents/sessions/ses_one/session.json");
    let mut header: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    header["permissions"] = serde_json::json!([Rule::new(SHOW, "*", Effect::Ask)]);
    std::fs::write(path, header.to_string()).unwrap();
    late.go_on();
    case.still_asks(late, 2).await;
}

#[tokio::test]
async fn what_the_person_is_asked_is_counted_by_its_kind_and_whats_answered_by_itself_isnt() {
    let case = Case::new().await;
    let secret = "npm test -- --token hidden-one";
    for id in ["first", "second"] {
        let asked = case.call("ses_one", "turn_1", id, "shell", secret);
        asked.go_on();
        case.still_asks(asked, 1).await;
    }
    // (Allowed for the conversation: nobody is asked.)
    case.runs.asks().remembered("ses_one").send_replace(vec![crate::permissions::Allowance { action: "shell".into(), patterns: vec!["git push *".into()] }]);
    let allowed = case.call("ses_one", "turn_1", "third", "shell", "git push");
    allowed.go_on();
    assert_eq!(allowed.answered().await, Decision::Once);
    assert_eq!(case.counted(2).await, [("shell".to_owned(), "npm test *".to_owned(), 2)]);
    assert!(!std::fs::read_to_string(case.root.join(kuvo_store::asked::FILE)).unwrap().contains("hidden-one"));
}

/// The card asks to work in the folder, so that's what's counted: a rule for changes wouldn't stop it.
#[tokio::test]
async fn a_change_outside_the_project_counts_as_the_folder_its_card_asks_for() {
    let case = Case::new().await;
    let elsewhere = case.root.join("elsewhere");
    std::fs::create_dir(&elsewhere).unwrap();
    let asked = case.call("ses_one", "turn_1", "first", "edit", &elsewhere.join("notes.md").to_string_lossy());
    asked.go_on();
    case.still_asks(asked, 1).await;
    let counted = case.counted(1).await;
    assert_eq!(counted.len(), 1);
    assert_eq!(counted[0].0, "external_directory");
    assert!(counted[0].1.ends_with("/elsewhere"), "{counted:?}");
}

// What a conversation's commands printed is its to read, and no other's.
#[tokio::test]
async fn a_conversation_reads_its_own_saved_outputs_unasked_and_no_others() {
    let case = Case::new().await;
    let outputs = case.root.join("run/agents/tool-results");
    let own = outputs.join("ses_one/output-a.txt");
    let read = case.call("ses_one", "turn", "own", "read", own.to_str().unwrap());
    read.go_on();
    assert_eq!(read.answered().await, Decision::Once);
    for (id, action, file) in [
        ("other", "read", outputs.join("ses_two/output-a.txt")),
        ("up", "read", outputs.join("ses_one/../ses_two/output-a.txt")),
        ("beside", "read", outputs.join("answer-a.txt")),
    ] {
        let asked = case.call("ses_one", "turn", id, action, file.to_str().unwrap());
        asked.go_on();
        asked.waits(case.runs.asks()).await;
        soon(case.runs.reply_permission(asked.key.clone(), Decision::Reject, || false)).await.unwrap();
        assert_eq!(asked.answered().await, Decision::Reject, "{id}");
    }
}

#[tokio::test]
async fn an_agent_is_told_when_a_path_was_not_looked_up() {
    let case = Case::new().await;
    let call = case.call("ses_one", "turn", "read", "read", r"\\server\share\report");
    let reply = call.answered().await;
    assert_eq!(reply.decision, Decision::Reject);
    assert_eq!(reply.words(), Some(kuvo_os::given_path::REFUSAL));
}
