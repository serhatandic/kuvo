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
    events: kuvo_engine::AgentEventHub,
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
        let events = kuvo_engine::AgentEventHub::default();
        let engine = Engine::new(home.clone(), Default::default())
            .unwrap()
            .with_agent_sessions(Arc::new(Inventory {
                store: store.clone(),
                running: Some(runs),
                home: home.clone(),
                agents: Some(agents),
                opencode: None,
                events: Arc::new(events.clone().into()),
            }));
        let list = engine.register(&mut Registry::new());
        let (whole, engine) = (engine.clone(), engine.bot_engine().unwrap());
        Self { home, store, engine, whole, list, names: Default::default(), events, at: 1_000 }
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

    async fn turn_saying(&mut self, id: &str, message: Value, said: &str) -> u64 {
        self.turn_of(id, vec![message, wrote(said, false)]).await
    }

    /// A whole turn of these messages and what's written between them, and where it ended.
    async fn turn_of(&mut self, id: &str, mut rows: Vec<Value>) -> u64 {
        self.at += 100;
        let at = self.at;
        rows.push(json!({"type": "idle", "outcome": "succeeded"}));
        let first = at + 1 - rows.len() as u64;
        for (row, at) in rows.iter_mut().zip(first..) {
            if row["type"].is_null() {
                row["type"] = json!("user");
            }
            row["id"] = json!(format!("msg_{at}"));
            row["time"] = json!({"created": at});
        }
        assert!(self.store.write_messages(id, rows).await.unwrap());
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

/// What its agent wrote, and a command after it.
fn wrote(said: &str, works_on: bool) -> Value {
    let mut content = vec![json!({"type": "text", "text": said})];
    if works_on {
        content.push(json!({"type": "tool", "id": "t", "name": "shell", "state": {"status": "completed", "input": {"command": "ps"}}}));
    }
    json!({"type": "assistant", "content": content})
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

/// What a bot writes as it works for another agent is no news to you, however that agent's words came
/// and whoever wrote before. What it marks for you still is.
#[tokio::test]
async fn a_bots_working_words_for_another_agent_are_no_news() {
    let scratch = tempfile::tempdir().unwrap();
    let header = json!({"time": {"created": 1, "updated": 1}, "metadata": {"kuvo": {"bot": "bot_ada"}}});
    let mut setup = Setup::start(scratch.path().canonicalize().unwrap(), &[("ses_bot", "/scratch/app", header)]).await;
    let done = "session.execution.succeeded";
    let working = || wrote("I’ll check what they wait for, and look at the logs.", true);
    let ended = || wrote("Both wait for memory. I told Lead.", false);
    // As one from another computer is kept, here since an earlier Kuvo or with its mark.
    let from_afar = |marked: bool| {
        let written = kuvo_engine::LetterText::from_agent("Lead", "ses_lead", "Look at this", &json!({}), false, true, false);
        let mut metadata = written.metadata.unwrap();
        if marked {
            metadata["kuvo"]["person"] = json!(false);
        }
        json!({"text": written.text, "metadata": metadata})
    };
    let steered = |mut message: Value| {
        message["delivery"] = json!("steer");
        message
    };
    for (why, rows) in [
        ("from here", vec![letter(), working(), ended()]),
        ("from another computer", vec![from_afar(true), working(), ended()]),
        ("from one, before the mark", vec![from_afar(false), working(), ended()]),
        ("more came as it worked", vec![from_afar(true), working(), steered(from_afar(true)), wrote("Looking at memory too.", true), ended()]),
        ("more came last", vec![letter(), working(), steered(letter())]),
        ("nothing after its first words", vec![letter(), wrote("I’ll check what they wait for.", false)]),
        ("only a command after them", vec![letter(), working()]),
    ] {
        // You wrote to it before, and had your answer.
        setup.turn("ses_bot", typed()).await;
        assert!(setup.notified("ses_bot", done).await, "{why}: your answer");
        setup.turn_of("ses_bot", rows).await;
        assert!(!setup.notified("ses_bot", done).await, "{why}");
    }
    // You wrote as it worked: its answer to you, and none of what it said before.
    setup.turn_of("ses_bot", vec![letter(), working(), steered(typed()), wrote("Only the timer.", false)]).await;
    assert_eq!(setup.heard("ses_bot", done).await.unwrap().notice.body.as_deref(), Some("Only the timer."));
    // A mark is the bot's word that it's for you, wherever in the turn it is.
    setup.turn_of("ses_bot", vec![letter(), wrote("[for you] The disk is full.", true), ended()]).await;
    assert_eq!(setup.heard("ses_bot", done).await.unwrap().notice.body.as_deref(), Some("The disk is full."));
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

/// While a bot works, its line says whether it's at it by itself: from the turn's first moment, for
/// someone who opens the chat then too, and no more once the person wrote or answered in it. With it
/// goes why it is: once as the turn starts, not with each step. A session's turn never says either.
#[tokio::test]
async fn a_bots_turn_says_whether_the_person_waits_for_it() {
    use super::rows::BotTurns;
    let scratch = tempfile::tempdir().unwrap();
    let bots = json!({"time": {"created": 1, "updated": 1}, "metadata": {"kuvo": {"bot": "bot_ada"}}});
    let plain = json!({"time": {"created": 1, "updated": 1}});
    let all = [("ses_bot", "/scratch/app", bots.clone()), ("ses_asked", "/scratch/app", bots), ("ses_mine", "/scratch/app", plain)];
    let setup = Setup::start(scratch.path().canonicalize().unwrap(), &all).await;
    let tell = |session: &str, kind: &'static str, data: Value| {
        let mut data = data;
        data["sessionID"] = json!(session);
        setup.events.send(kuvo_engine::AgentEvent { session: session.to_owned(), kind, data, sequence: None });
    };
    async fn says(engine: &Engine, session: &str, unasked: bool) {
        for _ in 0..500 {
            if engine.activity(session).is_some_and(|said| (said["unasked"] == true) == unasked && said.get("unasked").is_none_or(Value::is_boolean)) { return; }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("{session}: not unasked {unasked}: {:?}", engine.activity(session));
    }
    let report = |id: &str| json!({"type": "user", "id": id, "text": "[Session finished] The parser is in.", "metadata": {"kuvo": {"person": false}}, "time": {"created": 9_000}});
    let yours = |id: &str| json!({"type": "user", "id": id, "text": "How far is it?", "metadata": {"kuvo": {"person": true}}, "time": {"created": 9_100}});
    for id in ["ses_bot", "ses_asked", "ses_mine"] {
        setup.store.write_messages(id, vec![report("msg_9000")]).await.unwrap();
        tell(id, "session.execution.started", json!({"turn": "msg_9000"}));
    }
    says(&setup.whole, "ses_bot", true).await;
    says(&setup.whole, "ses_asked", true).await;
    says(&setup.whole, "ses_mine", false).await;
    const WHY: &str = "Reading a session’s report";
    assert_eq!(setup.whole.activity("ses_bot").unwrap()["why"], WHY);
    assert_eq!(setup.whole.why_at_work("ses_bot").as_deref(), Some(WHY));
    assert_eq!(setup.whole.why_at_work("ses_mine"), None);
    let mut lines = setup.whole.activity_changes();

    // Said with its start already, before any line is drawn.
    let mut follows = BotTurns::default();
    let started = json!({"sessionID": "ses_bot", "turn": "msg_9000"});
    let mut data = started.clone();
    follows.hear(&setup.whole, "session.execution.started", &data).await;
    follows.say_whose("ses_bot", "session.execution.started", &mut data);
    assert_eq!((&data["unasked"], &data["why"]), (&json!(true), &json!(WHY)));

    // Another report changes nothing; the person's word does, and so does their answer to a card.
    setup.store.write_messages("ses_bot", vec![report("msg_9050")]).await.unwrap();
    tell("ses_bot", "session.inbox.delivered", json!({"inboxID": "msg_9050", "message": report("msg_9050")}));
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    says(&setup.whole, "ses_bot", true).await;
    assert_eq!(setup.whole.why_at_work("ses_bot").as_deref(), Some(WHY));
    let mut whys = setup.whole.why_changes();
    setup.store.write_messages("ses_bot", vec![yours("msg_9100")]).await.unwrap();
    let delivered = json!({"sessionID": "ses_bot", "inboxID": "msg_9100", "message": yours("msg_9100")});
    tell("ses_bot", "session.inbox.delivered", delivered.clone());
    says(&setup.whole, "ses_bot", false).await;
    assert_eq!(setup.whole.why_at_work("ses_bot"), None);
    assert!(setup.whole.activity("ses_bot").unwrap().get("why").is_none());
    tokio::time::timeout(std::time::Duration::from_secs(5), whys.changed()).await.expect("its row's words change").unwrap();
    let (_, line) = lines.recv().await.unwrap();
    assert!(line["activity"].get("why").is_none(), "said as it starts, not with a step: {line}");
    let mut data = delivered;
    follows.hear(&setup.whole, "session.inbox.delivered", &data).await;
    follows.say_whose("ses_bot", "session.inbox.delivered", &mut data);
    assert_eq!((&data["unasked"], data.get("why")), (&json!(false), None));

    let mut answer = card(Value::Null);
    (answer["type"], answer["id"], answer["time"]) = (json!("user"), json!("msg_9200"), json!({"created": 9_200}));
    setup.store.write_messages("ses_asked", vec![answer.clone()]).await.unwrap();
    tell("ses_asked", "session.inbox.delivered", json!({"inboxID": "msg_9200", "message": answer}));
    says(&setup.whole, "ses_asked", false).await;

    let mut data = json!({"sessionID": "ses_mine"});
    follows.hear(&setup.whole, "session.execution.started", &data).await;
    follows.say_whose("ses_mine", "session.execution.started", &mut data);
    assert!(data.get("unasked").is_none() && data.get("why").is_none());
}
