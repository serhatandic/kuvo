//! A conversation another agent started is that agent's: the real conversation store, list and
//! notification words, turn by turn.

use super::sessions::Inventory;
use kuvo_agents::{
    permissions::ConfigLocation, resident::ResidentAgents, runtime::Runtime, session_runs::SessionRuns,
    session_store::SessionStore,
};
use kuvo_engine::{BotEngine, Engine, LocalSessions};
use kuvo_server::Registry;
use kuvo_services::git::ProjectNames;
use kuvo_store::home::Home;
use kuvo_work::notices::{Notices, news::{Heard, News}, notify::HOUR_MOST};
use serde_json::{Value, json};
use std::{path::PathBuf, sync::Arc, time::Duration};

struct Setup {
    home: PathBuf,
    store: SessionStore,
    engine: BotEngine,
    whole: Engine,
    list: LocalSessions,
    names: ProjectNames,
    at: u64,
}

impl Setup {
    async fn start(home: PathBuf, sessions: &[(&str, &str, Value)]) -> Self {
        std::fs::create_dir_all(home.join("box")).unwrap();
        std::fs::write(
            home.join("box/projects.json"),
            json!({"projects":[{"directory":"/scratch/app","name":"App"}]}).to_string(),
        )
        .unwrap();
        let store = SessionStore::new(home.join("agents/sessions"));
        for (id, directory, header) in sessions {
            let directory = if *directory == "chat" { home.join("chats/c1") } else { directory.into() };
            let mut header = header.clone();
            header["id"] = json!(id);
            header["title"] = json!("new");
            header["location"] = json!({"directory": directory});
            store.create(header.as_object().unwrap().clone()).await.unwrap();
        }
        let runtime = Runtime::for_home(&Home::new(home.clone()).unwrap());
        let (agents, failures) = ResidentAgents::start(runtime, Default::default()).await.unwrap();
        assert!(failures.is_empty());
        let runs = SessionRuns::start(agents.clone(), store.clone(), home.clone(), ConfigLocation::Machine);
        // (Its first request is answered once it has looked for turns an earlier run left open: one
        // written here meanwhile would be closed as one of those.)
        assert!(!runs.interrupt("ses_none".into()).await.unwrap());
        let engine = Engine::new(home.clone(), Default::default())
            .unwrap()
            .with_agent_sessions(Arc::new(Inventory {
                store: store.clone(),
                running: Some(runs),
                home: home.clone(),
                agents: Some(agents),
                opencode: None,
                events: Default::default(),
            }));
        let list = engine.register(&mut Registry::new());
        let (whole, engine) = (engine.clone(), engine.bot_engine().unwrap());
        Self { home, store, engine, whole, list, names: Default::default(), at: 1_000 }
    }

    /// The list's `unread` for `id`, once it has the header as it's saved now.
    async fn unread(&mut self, id: &str) -> Option<u64> {
        self.at += 1;
        let title = format!("seen {}", self.at);
        let file = self.home.join("agents/sessions").join(id).join("session.json");
        let mut saved: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        saved["title"] = json!(title);
        kuvo_store::files::write_atomic(&file, saved.to_string().as_bytes()).unwrap();
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Some(row) = self.list.catalog().row(id)
                    && row.fact("title") == Some(&json!(title))
                {
                    return row.fact("unread").and_then(Value::as_u64);
                }
                assert!(self.list.changed().await);
            }
        })
        .await
        .expect("the list reads the conversation again")
    }

    /// A whole turn that `message` began, and where it ended.
    async fn turn(&mut self, id: &str, message: Value) -> u64 {
        self.turn_saying(id, message, "Done.").await
    }

    async fn turn_saying(&mut self, id: &str, mut message: Value, said: &str) -> u64 {
        self.at += 100;
        let at = self.at;
        message["type"] = json!("user");
        message["id"] = json!(format!("msg_{at}"));
        message["time"] = json!({"created": at - 2});
        assert!(
            self.store
                .write_messages(id, vec![
                    message,
                    json!({"type":"assistant","id":format!("msg_{at}_said"),"time":{"created":at - 1},
                        "content":[{"type":"text","text":said}]}),
                    json!({"type":"idle","id":format!("msg_{at}_end"),"outcome":"succeeded","time":{"created":at}}),
                ])
                .await
                .unwrap()
        );
        let file = self.home.join("agents/sessions").join(id).join("session.json");
        let mut saved: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        saved["time"]["idle"] = json!(at);
        kuvo_store::files::write_atomic(&file, saved.to_string().as_bytes()).unwrap();
        at
    }

    /// A page of a conversation as a client reads it (the words on it, newest first), and the way on.
    async fn page(&self, id: &str, cursor: Option<&str>) -> (Vec<String>, Option<String>) {
        use http_body_util::BodyExt;
        use kuvo_server::{Caller, DispatchRequest, LineTiming, LocalOrigin, Transport};
        let mut routes = Registry::new();
        super::sessions::register(self.store.clone(), None, self.whole.clone(), &mut routes);
        let request = DispatchRequest {
            method: http::Method::GET,
            path: format!("kuvo/agents/api/session/{id}/message?limit=100&cursor={}", cursor.unwrap_or_default()),
            headers: Default::default(),
            body: Default::default(),
            caller: Caller::Local(Transport::Http { origin: LocalOrigin::App, internal: false }),
        };
        let answer = routes.build(LineTiming::default()).dispatch(request, Default::default()).await;
        let status = answer.status;
        let page: Value = serde_json::from_slice(&answer.body.collect().await.unwrap().to_bytes()).unwrap();
        assert_eq!(status, http::StatusCode::OK, "{page}");
        assert_eq!(page["cursor"]["more"] == true, page["cursor"]["next"].is_string(), "{}", page["cursor"]);
        let words = |row: &Value| row["text"].as_str().or(row["content"][0]["text"].as_str()).map(str::to_owned);
        (page["data"].as_array().unwrap().iter().filter_map(words).collect(), page["cursor"]["next"].as_str().map(str::to_owned))
    }

    async fn notified(&self, id: &str, event: &str) -> bool {
        self.heard(id, event).await.is_some()
    }

    async fn heard(&self, id: &str, event: &str) -> Option<Heard> {
        News { engine: &self.engine, home: &self.home, names: &self.names }
            .notice_for(event, &json!({"sessionID": id, "error": {"message": "It broke."}}), &Value::Null)
            .await
    }

    /// Whether the turn that just ended gave a dot, and whether a notification.
    async fn drew(&mut self, id: &str) -> (Option<u64>, bool) {
        (self.unread(id).await, self.notified(id, "session.execution.succeeded").await)
    }
}

fn letter() -> Value {
    json!({"text": "[Message from Lead · ses_lead] (Your starter.)\n\nBuild it"})
}

fn typed() -> Value {
    json!({"text": "What did you change?"})
}

fn card(by: Value) -> Value {
    json!({"text": "Which size?\nSmall", "metadata": {"kuvo": {"note": "askAnswer",
        "questionAnswer": {"by": by, "fields": [{"question": "Which size?", "answer": "Small"}]}}}})
}

#[tokio::test]
async fn another_agents_conversation_draws_you_only_when_it_answers_you() {
    let scratch = tempfile::tempdir().unwrap();
    let theirs = |extra: Value| {
        let mut header = json!({"time": {"created": 1, "updated": 1},
            "metadata": {"kuvo": {"startedBy": "ses_lead", "by": {"bot": "bot_lead", "name": "Lead"}, "wake": ["finished"]}}});
        header.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        header
    };
    let mut setup = Setup::start(
        scratch.path().canonicalize().unwrap(),
        &[
            ("ses_project", "/scratch/app", theirs(json!({}))),
            ("ses_chat", "chat", theirs(json!({}))),
            // Marked as followed by a release before, with a reply it showed as new.
            ("ses_marked", "/scratch/app", theirs(json!({"userFollows": true, "time": {"created": 1, "updated": 1, "idle": 500}}))),
            ("ses_mine", "/scratch/app", json!({"time": {"created": 1, "updated": 1}})),
        ],
    )
    .await;
    assert_eq!(setup.unread("ses_marked").await, None);

    for id in ["ses_project", "ses_chat", "ses_marked"] {
        // Opening it, before its first reply or after, changes nothing.
        setup.store.view(id, None).await.unwrap();
        setup.turn(id, letter()).await;
        assert_eq!(setup.drew(id).await, (None, false), "{id}: its starter's turn");
        setup.store.view(id, None).await.unwrap();
        setup.turn(id, letter()).await;
        assert_eq!(setup.drew(id).await, (None, false), "{id}: after you opened it");

        // A reply to your own message: once, until you've read it.
        let replied = setup.turn(id, typed()).await;
        assert_eq!(setup.drew(id).await, (Some(replied), true), "{id}: its reply to you");
        setup.turn(id, letter()).await;
        assert_eq!(setup.drew(id).await, (Some(replied), false), "{id}: unread, then its starter's turn");
        setup.store.view(id, None).await.unwrap();
        assert_eq!(setup.unread(id).await, None, "{id}: read");
        setup.turn(id, letter()).await;
        assert_eq!(setup.drew(id).await, (None, false), "{id}: its next turn");
        assert!(!setup.notified(id, "session.execution.failed").await, "{id}: its starter's turn failed");

        // Its question card: answered by its starter, then by you.
        setup.turn(id, card(json!("Lead"))).await;
        assert_eq!(setup.drew(id).await, (None, false), "{id}: its starter answered");
        let replied = setup.turn(id, card(Value::Null)).await;
        assert_eq!(setup.drew(id).await, (Some(replied), true), "{id}: you answered");
        assert!(setup.notified(id, "session.execution.failed").await, "{id}: your turn failed");
    }

    // Yours are as before: a dot as each turn ends, a notification for a reply to you.
    let ended = setup.turn("ses_mine", typed()).await;
    assert_eq!(setup.drew("ses_mine").await, (Some(ended), true));
    let ended = setup.turn("ses_mine", letter()).await;
    assert_eq!(setup.drew("ses_mine").await, (Some(ended), false));
}

/// A bot's own chat (#6705): what it says by itself notifies you where it's for you, up to its
/// limits, and what you wrote is always answered. The notification never says the mark.
#[tokio::test]
async fn a_bot_notifies_of_what_is_for_you() {
    let scratch = tempfile::tempdir().unwrap();
    let header = json!({"time": {"created": 1, "updated": 1}, "metadata": {"kuvo": {"bot": "bot_ada"}}});
    let mut setup = Setup::start(scratch.path().canonicalize().unwrap(), &[("ses_bot", "/scratch/app", header)]).await;
    let wake = |whose: &str| json!({"text": "[Wake-up] Check the build", "metadata": {"kuvo": {"person": false, "wake": {"summary": "Check the build", "for": whose}}}});
    let done = "session.execution.succeeded";

    setup.turn_saying("ses_bot", wake("bot"), "The build is green.").await;
    assert!(!setup.notified("ses_bot", done).await, "a check of its own");
    setup.turn_saying("ses_bot", letter(), "Told Lead.").await;
    assert!(!setup.notified("ses_bot", done).await, "another agent's message");
    setup.turn_saying("ses_bot", wake("bot"), "Checked.\n\n**[for you]** The build is **red**: the relay test fails.").await;
    let heard = setup.heard("ses_bot", done).await.expect("a message");
    assert_eq!((heard.notice.body.as_deref(), heard.notice.category.as_str(), heard.unasked), (Some("The build is red: the relay test fails."), "report", true));
    setup.turn_saying("ses_bot", wake("user"), "Good morning.").await;
    assert_eq!(setup.heard("ses_bot", done).await.expect("what you asked for").notice.body.as_deref(), Some("Good morning."));
    setup.turn_saying("ses_bot", typed(), "Only the timer.").await;
    let heard = setup.heard("ses_bot", done).await.expect("an answer to you");
    assert_eq!((heard.notice.body.as_deref(), heard.unasked), (Some("Only the timer."), false));

    // Past its limit it keeps quiet, except where you asked.
    let notices = Notices::new(&setup.home);
    let mut told = Vec::new();
    for _ in 0..=HOUR_MOST {
        setup.turn_saying("ses_bot", wake("user"), "The build is red.").await;
        told.push(notices.hear(setup.heard("ses_bot", done).await.unwrap()));
    }
    assert_eq!(told, [true, true, true, false]);
    assert!(!notices.hear(setup.heard("ses_bot", "session.execution.failed").await.unwrap()), "its own failure");
    let report = json!({"text": "[Session finished] \"Build\" in app (address ses_1):\nDone.", "metadata": {"kuvo": {"person": false, "note": {"sessions": ["ses_1"]}, "answersYou": true}}});
    setup.turn_saying("ses_bot", report, "The build works again.").await;
    assert!(notices.hear(setup.heard("ses_bot", done).await.unwrap()), "the last report on what you asked for");
    setup.turn("ses_bot", typed()).await;
    assert!(notices.hear(setup.heard("ses_bot", done).await.unwrap()));
    assert!(notices.hear(setup.heard("ses_bot", "session.execution.failed").await.unwrap()), "your turn's failure");
}

/// Behind a long stretch of a bot's quiet work its page still leads on to what's before it, and no
/// row is skipped.
#[tokio::test]
async fn a_bots_page_leads_past_any_amount_of_quiet_work() {
    let scratch = tempfile::tempdir().unwrap();
    let header = json!({"time": {"created": 1, "updated": 1}, "metadata": {"kuvo": {"bot": "bot_ada"}}});
    let mut setup = Setup::start(scratch.path().canonicalize().unwrap(), &[("ses_bot", "/scratch/app", header)]).await;
    setup.turn_saying("ses_bot", typed(), "Before the night.").await;
    let quiet: Vec<Value> = (0..900).flat_map(|n| {
        let at = 10_000 + n * 10;
        [
            json!({"type": "user", "id": format!("msg_{at}"), "text": "[Session finished] Tidy", "metadata": {"kuvo": {"person": false}}, "time": {"created": at}}),
            json!({"type": "assistant", "id": format!("msg_{at}_said"), "content": [{"type": "text", "text": "Noted."}], "time": {"created": at + 1}}),
            json!({"type": "idle", "id": format!("msg_{at}_end"), "outcome": "succeeded", "time": {"created": at + 2}}),
        ]
    }).collect();
    setup.store.write_messages("ses_bot", quiet).await.unwrap();
    setup.at = 100_000;
    setup.turn_saying("ses_bot", typed(), "After it.").await;

    let (mut words, mut next) = setup.page("ses_bot", None).await;
    let mut pages = 1;
    while let Some(cursor) = next.take() {
        let (more, on) = setup.page("ses_bot", Some(&cursor)).await;
        assert_ne!(on.as_ref(), Some(&cursor));
        words.extend(more);
        (next, pages) = (on, pages + 1);
        assert!(pages < 10);
    }
    let said: Vec<&str> = words.iter().map(String::as_str).filter(|words| words.ends_with("night.") || words.ends_with("it.") || *words == "Noted.").collect();
    assert_eq!(said, ["After it.", "Before the night."]);
}

/// Someone who starts to follow a bot while its quiet turn runs is told to read again as something
/// of it is for them, whatever was so when they came; its own steps aren't told.
#[tokio::test]
async fn who_comes_during_a_quiet_turn_hears_of_whats_for_them() {
    use super::rows::{BotTurns, Hears};
    let scratch = tempfile::tempdir().unwrap();
    let header = json!({"time": {"created": 1, "updated": 1}, "metadata": {"kuvo": {"bot": "bot_ada"}}});
    let mut setup = Setup::start(scratch.path().canonicalize().unwrap(), &[("ses_bot", "/scratch/app", header)]).await;
    setup.turn_saying("ses_bot", typed(), "Yes.").await;
    let step = |content: Value| json!({"type": "assistant", "id": "msg_9001", "time": {"created": 9_001}, "content": content});
    let picture = json!({"type": "tool", "id": "p", "name": "generate_image", "state": {"status": "completed", "input": {}, "content": []}});
    let write = |row: Value| setup.store.write_messages("ses_bot", vec![row]);
    write(json!({"type": "user", "id": "msg_9000", "text": "[Session finished] Draw", "metadata": {"kuvo": {"person": false}}, "time": {"created": 9_000}})).await.unwrap();
    write(step(json!([{"type": "text", "text": "Looking."}]))).await.unwrap();
    let data = json!({"sessionID": "ses_bot"});
    let mut bots = BotTurns::default();
    assert!(matches!(bots.hear(&setup.whole, "session.tool.success", &data).await, Hears::Nothing), "its own work");
    assert!(matches!(bots.hear(&setup.whole, "session.message.updated", &data).await, Hears::It), "a message of before");
    write(step(json!([{"type": "text", "text": "Looking."}, picture]))).await.unwrap();
    let mut late = BotTurns::default();
    for (who, bots) in [("there all along", &mut bots), ("just came", &mut late)] {
        assert!(matches!(bots.hear(&setup.whole, "session.tool.success", &data).await, Hears::ToRead(_)), "{who}");
        assert!(matches!(bots.hear(&setup.whole, "session.tool.success", &data).await, Hears::Nothing), "{who}: once");
    }
}
