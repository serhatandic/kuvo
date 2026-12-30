//! One conversation's reader dies while the shared Codex app-server stays up.
use super::*;
use crate::{
    codex::Codex,
    hold::{Replay, stand_in::Wire},
    roster::Agent,
    runtime::AdapterCall,
    session::*,
};

struct Sink(mpsc::UnboundedSender<String>);

#[tokio::test]
async fn a_replay_gap_never_shows_a_later_diagnostic_as_its_reason() {
    let scratch = tempfile::tempdir().unwrap();
    let home = kuvo_store::home::Home::new(scratch.path().join("home")).unwrap();
    let shared = Shared::new(Program::new(home, "unused".into(), "codex".into(), None)).unwrap();
    let (wire, agent) = Wire::start().await;
    let mut controller = wire.holders.adopt(&agent.record(), Replay::Idle).await.unwrap();
    // Give the dispatcher the stderr tail it would see with a diagnostic after the refusal.
    controller.welcome.stderr =
        "Some agent output could not be replayed (missing lines 4 through 7).\nUnrelated diagnostic\n".into();
    let server = shared.serve(controller, shared.program.compaction(), None, 100,
        Default::default(), Default::default()).await;
    let (events, mut read) = mpsc::unbounded_channel();
    shared.routes().insert("ses_a".into(), Route {
        native: Some("a".into()), server: Some(server.id), events,
        busy: Arc::new(AtomicBool::new(true)), background: tokio::sync::watch::Sender::new(None),
    });
    assert!(server.rpc.stderr().ends_with("Unrelated diagnostic\n"));
    shared.dispatch(&server, None, Incoming::Exited { code: 1, signal: Some("replay-gap".into()) }).await;
    let Event::Stopped { gap, .. } = read.try_recv().unwrap() else { panic!("expected the stop") };
    assert_eq!(gap.as_deref(), Some(crate::turn_projection::REPLAY_GAP_NOTICE));
    agent.finish().await;
}

#[tokio::test]
async fn codex_recovery_orders() {
    use crate::recovery_cases::{orders, Step::*};
    let scratch = tempfile::tempdir().unwrap();
    let home = kuvo_store::home::Home::new(scratch.path().join("home")).unwrap();
    let shared = Shared::new(Program::new(home, "unused".into(), "codex".into(), None)).unwrap();
    let store = crate::session_store::SessionStore::new(shared.program.home.root().join("agents/sessions"));
    store.create(json!({"id":"ses_a","location":{"directory":scratch.path()}}).as_object().unwrap().clone()).await.unwrap();
    let slot = json!({"codexThread":"a","codexSubagents":{"direct":{}}});
    assert!(store.save_state("ses_a", "codex", serde_json::from_value(slot).unwrap()).await.unwrap());
    for order in orders(&[Ask, Answer, Child, Finish]) {
        let (wire, mut agent) = Wire::start().await;
        let mut controller = wire.holders.adopt(&agent.record(), Replay::Idle).await.unwrap();
        controller.welcome.meta.insert("backgroundSessions".into(),
            json!({"ses_a":{"children":[{"native":"child","from":0,"id":"ses_sub","turn":"msg_child",
                "parent_turn":"msg_1","call":"call","model":"test"}]}}));
        let turns = json!({"a":{"session":"ses_a","request":19,"turn":"msg_1","from":0},"b":{"session":"b","from":0}});
        let server = shared.serve(controller, shared.program.compaction(), None, 100,
            turns.as_object().unwrap().clone(), Default::default()).await;
        let route = |native: &str| {
            let (events, read) = mpsc::unbounded_channel();
            shared.routes().insert(if native == "a" { "ses_a" } else { native }.into(), Route {
                native: Some(native.into()), server: Some(server.id), events,
                busy: Arc::new(AtomicBool::new(true)), background: tokio::sync::watch::Sender::new(None),
            });
            read
        };
        let mut live = route("live");
        let mut a = route("a");
        if order == [Ask, Answer, Child, Finish, Exit, Attach] {
            // The history read needed to restore a pending card shares the
            // connection with more than both former channel limits combined.
            for _ in 0..1090 {
                agent.say(r#"{"method":"item/started","params":{"threadId":"a"}}"#).await;
            }
            let answer = async {
                let read = agent.hear().await;
                assert_eq!(read["method"], "thread/read");
                agent.say(&json!({"id":read["id"],"result":{}}).to_string()).await;
            };
            let (result, ()) = tokio::join!(server.rpc.request("thread/read", None, None), answer);
            result.unwrap();
        }
        let child = if order[0] == Attach { "child" } else { "direct" };
        for step in &order {
            if *step == Child {
                // A new child announces its input capability independently of
                // the saved child's finish. Both belong to the same parent.
                agent.say(&json!({"method":"thread/started","params":{"thread":{
                    "id":"new","canAcceptDirectInput":true,
                    "source":{"subAgent":{"thread_spawn":{"parent_thread_id":"a"}}}
                }}}).to_string()).await;
            }
            let line = match step {
                Ask => json!({"id":7,"method":"item/commandExecution/requestApproval","params":{"threadId":"a"}}),
                Answer => json!({"id":19,"error":{"code":-1,"message":"refused"}}),
                Child | Finish => json!({"method":"turn/completed","params":{"threadId":if *step==Child {child} else {"a"}}}),
                Attach => { shared.listen(server.id, "ses_a"); continue; }
                Exit => {
                    shared.dispatch(&server, None, Incoming::Exited { code: 1, signal: None }).await;
                    continue;
                }
            };
            agent.say(&line.to_string()).await;
            // Seeing this later frame proves the previous one reached the router.
            agent.say(r#"{"method":"item/started","params":{"threadId":"live"}}"#).await;
            assert!(matches!(tokio::time::timeout(Duration::from_secs(3), live.recv()).await,
                Ok(Some(Event::Notification { method, .. })) if method == "item/started"));
        }
        if order == [Ask, Answer, Child, Finish, Exit, Attach] {
            for _ in 0..1090 {
                assert!(matches!(a.try_recv(), Ok(Event::Notification { method, .. }) if method == "item/started"));
            }
        }
        for expected in order.iter().filter(|s| **s != Attach) {
            if *expected == Child {
                assert!(matches!(a.try_recv(), Ok(Event::Notification { method, params, .. })
                    if method == "thread/started" && params["thread"]["id"] == "new"
                        && params["thread"]["canAcceptDirectInput"] == true),
                    "missing child input capability in {order:?}");
            }
            let seen = match tokio::time::timeout(Duration::from_secs(3), a.recv()).await {
                Ok(Some(Event::Request { id, .. })) if id == 7 => Ask,
                Ok(Some(Event::StartAnswer { request, .. })) if request == 19 => Answer,
                Ok(Some(Event::Notification { params, .. })) if params["threadId"] == child => Child,
                Ok(Some(Event::Notification { params, .. })) if params["threadId"] == "a" => Finish,
                Ok(Some(Event::Stopped { .. })) => Exit,
                _ => panic!("missing or misdirected {expected:?} in {order:?}"),
            };
            assert_eq!(seen, *expected, "{order:?}");
        }
        assert!(a.try_recv().is_err());
        assert!(matches!(live.try_recv(), Ok(Event::Stopped { .. })));
        assert!(live.try_recv().is_err());
        agent.finish().await;
    }
}

impl AskSink for Sink {
    fn preflight(&self, _: PermissionAsk, _: bool) -> AdapterCall<'_, Preflight> {
        unreachable!()
    }
    fn permission(&self, _: PermissionAsk) -> AdapterCall<'_, PermissionReply> {
        unreachable!()
    }
    fn question(&self, _: QuestionAsk) -> AdapterCall<'_, Answer> {
        unreachable!()
    }
    fn cancel_ask<'a>(&'a self, _: &'a str) -> AdapterCall<'a, ()> {
        unreachable!()
    }
}

impl TurnSink for Sink {
    fn event(&self, envelope: EventEnvelope) -> AdapterCall<'_, ()> {
        if let TurnEvent::PlanLimit(reading) = &envelope.event {
            assert_eq!(reading.windows[0].used, 0.61);
            self.0.send(reading.sign_in.clone().expect("the server's sign-in")).unwrap();
        }
        if let TurnEvent::Finished(result) = &envelope.event {
            if matches!(result.outcome, Outcome::Failed(_)) && !result.took_prompt {
                self.0.send("refused".into()).unwrap();
                return Box::pin(async { Ok(()) });
            }
            assert!(matches!(result.outcome, Outcome::Succeeded));
            self.0.send("finished".into()).unwrap();
        }
        if let TurnEvent::TextDelta { delta, .. } = envelope.event {
            self.0.send(delta.clone()).unwrap();
            if delta == "first" {
                panic!("reader failed while handling the first reply");
            }
        }
        Box::pin(async { Ok(()) })
    }

    fn save_state(&self, _: VendorState) -> AdapterCall<'_, ()> {
        Box::pin(async { Ok(()) })
    }
}

#[tokio::test]
async fn a_plan_reading_precedes_the_end_even_while_the_account_is_busy() {
    let scratch = tempfile::tempdir().unwrap();
    let home = kuvo_store::home::Home::new(scratch.path().join("home")).unwrap();
    let folder = scratch.path().join("codex");
    std::fs::create_dir(&folder).unwrap();
    let auth = json!({"tokens":{"account_id":"fixture","access_token":"e30.e30.fixture"}});
    std::fs::write(folder.join("auth.json"), auth.to_string()).unwrap();
    let shared = Shared::new(Program::new(home, "unused".into(), "codex".into(), Some(folder))).unwrap();
    let (mark, _) = shared.program.plan_proof().await.unwrap();
    let (wire, mut codex) = Wire::start().await;
    let controller = wire.holders.adopt(&codex.record(), Replay::Idle).await.unwrap();
    let note = |native: &str| json!({"session":format!("ses_{native}"),"from":0,"turn":"msg_1","state":{"codexTurn":"t"}});
    let turns = json!({"live":note("live"),"later":note("later")});
    let server = shared.serve(controller, shared.program.compaction(), Some(mark.clone()), 100,
        turns.as_object().unwrap().clone(), Default::default()).await;
    shared.slot.lock().await.server = Some(server.clone());
    let agent = Codex { shared, relay: None, feed: None, pending_tools: 0, threads: Mutex::default() };
    // Hold the account worker in model/list until both turns have ended.
    agent.shared.account.pending_login(&agent.shared, &server);
    codex.say(r#"{"method":"account/login/completed","params":{"loginId":"test","success":true}}"#).await;
    let models = codex.hear().await;
    assert_eq!(models["method"], "model/list");
    for native in ["live", "later"] {
        let thread = agent.open_thread(SessionContext {
            session_id: format!("ses_{native}"), directory: scratch.path().to_owned(),
            state: VendorState::from_iter([("codexThread".into(), json!(native))]),
            background: Default::default(), person_waits: Default::default(),
            own_turns: Default::default(), completion_inbox: None,
        }).await.unwrap();
        let (send, mut heard) = mpsc::unbounded_channel();
        let _turn = thread.start(TurnInput {
            id: "msg_1".into(), kind: TurnKind::Recover { note: serde_json::from_value(note(native)).unwrap() },
            model: ModelRef { provider:"codex".into(), id:"gpt".into(), variant:None },
            instructions: String::new(), permissions: PermissionMode::AskFirst, plan:false,
            start_cancel: CancellationToken::new(), bot:false,
        }, Arc::new(Sink(send))).await.unwrap();
        if native == "live" {
            // One account event, without a thread ID. The second reader
            // won't attach until the first has processed its completion.
            codex.say(r#"{"method":"account/rateLimits/updated","params":{"rateLimits":{"primary":{"usedPercent":61,"windowDurationMins":300}}}}"#).await;
        }
        codex.say(&json!({"method":"turn/completed","params":{"threadId":native,
            "turn":{"id":"t","status":"completed"}}}).to_string()).await;
        let list = codex.hear().await;
        assert_eq!(list["method"], "thread/backgroundTerminals/list");
        codex.say(&json!({"id":list["id"],"result":{"data":[]}}).to_string()).await;
        assert_eq!(next(&mut heard).await.as_ref(), Some(&mark), "{native}");
        assert_eq!(next(&mut heard).await.as_deref(), Some("finished"));
    }
    codex.say(&json!({"id":models["id"],"result":{"data":[]}}).to_string()).await;
    codex.finish().await;
}

#[tokio::test]
async fn a_replayed_codex_refusal_ends_only_its_own_start() {
    let scratch = tempfile::tempdir().unwrap();
    let home = kuvo_store::home::Home::new(scratch.path().join("home")).unwrap();
    let shared = Shared::new(Program::new(home, "unused".into(), "codex".into(), None)).unwrap();
    let (wire, mut codex) = Wire::start().await;
    let controller = wire.holders.adopt(&codex.record(), Replay::Idle).await.unwrap();
    let note = json!({"session":"ses_reader","turn":"msg_try","request":99,"from":0});
    let server = shared.serve(controller, shared.program.compaction(), None, 100,
        serde_json::Map::from_iter([
            ("native".into(), note.clone()),
            ("unreadable".into(), json!({"session":"ses_other","turn":"msg_other","from":0})),
        ]), Default::default()).await;
    shared.slot.lock().await.server = Some(server);
    let agent = Codex { shared, relay: None, feed: None, pending_tools: 0, threads: Mutex::default() };
    let thread = agent.open_thread(SessionContext {
        session_id: "ses_reader".into(), directory: scratch.path().to_owned(),
        state: VendorState::from_iter([("codexThread".into(), json!("native"))]),
        background: Default::default(), person_waits: Default::default(),
        own_turns: Default::default(), completion_inbox: None,
    }).await.unwrap();
    let (send, mut heard) = mpsc::unbounded_channel();
    let _turn = thread.start(TurnInput {
        id: "msg_try".into(), kind: TurnKind::Recover { note: serde_json::from_value(note).unwrap() },
        model: ModelRef { provider:"codex".into(), id:"gpt".into(), variant:None },
        instructions: String::new(), permissions: PermissionMode::AskFirst, plan:false,
        start_cancel: CancellationToken::new(), bot:false,
    }, Arc::new(Sink(send))).await.unwrap();
    codex.say(r#"{"id":98,"error":{"code":-1,"message":"unrelated"}}"#).await;
    codex.say(r#"{"id":99,"error":{"code":-1,"message":"refused"}}"#).await;
    let request = codex.hear().await;
    assert_eq!(request["method"], "thread/backgroundTerminals/list");
    codex.say(&json!({"id":request["id"],"result":{"data":[]}}).to_string()).await;
    assert_eq!(next(&mut heard).await.as_deref(), Some("refused"));
    assert!(!agent.keeps_working("ses_reader").await.unwrap());
    codex.finish().await;
}

#[tokio::test]
async fn the_next_message_resumes_the_same_codex_thread_after_a_reader_panics() {
    let scratch = tempfile::tempdir().unwrap();
    let home = kuvo_store::home::Home::new(scratch.path().join("home")).unwrap();
    let program = Program::new(
        home,
        "unused".into(),
        "codex".into(),
        Some(scratch.path().join("codex")),
    );
    let shared = Shared::new(program).unwrap();
    let (wire, mut codex) = Wire::start().await;
    let controller = wire
        .holders
        .adopt(&codex.record(), Replay::Idle)
        .await
        .unwrap();
    let server = shared.serve(
        controller,
        shared.program.compaction(),
        None,
        1,
        Default::default(),
        Default::default(),
    ).await;
    shared.slot.lock().await.server = Some(server);
    let agent = Codex {
        shared,
        relay: None,
        feed: None,
        pending_tools: 0,
        threads: Mutex::default(),
    };

    for id in ["first", "second"] {
        let thread = agent
            .open_thread(SessionContext {
                session_id: "ses_reader".into(),
                directory: scratch.path().to_owned(),
                state: VendorState::from_iter([("codexThread".into(), json!("native"))]),
                background: Default::default(),
                person_waits: Default::default(),
                own_turns: Default::default(),
                completion_inbox: None,
            })
            .await
            .unwrap();
        let input = TurnInput {
            id: id.into(),
            kind: TurnKind::Prompt(Prompt {
                id: id.into(),
                text: id.into(),
                files: vec![],
                synthetic: false,
                card_answer: None,
            }),
            model: ModelRef {
                provider: "codex".into(),
                id: "gpt".into(),
                variant: None,
            },
            instructions: String::new(),
            permissions: PermissionMode::AskFirst,
            plan: false,
            start_cancel: CancellationToken::new(),
            bot: false,
        };
        let (send, mut heard) = mpsc::unbounded_channel();
        let answer = async {
            let mut resumed = false;
            loop {
                let request = codex.hear().await;
                let result = match request["method"].as_str().unwrap() {
                    "skills/extraRoots/set" | "config/read" => json!({}),
                    "thread/resume" => {
                        assert_eq!(request["params"]["threadId"], "native");
                        resumed = true;
                        json!({"thread":{"id":"native"}})
                    }
                    "turn/start" => {
                        assert!(resumed);
                        assert_eq!(request["params"]["threadId"], "native");
                        assert_eq!(request["params"]["clientUserMessageId"], id);
                        json!({"turn":{"id":id}})
                    }
                    _ => panic!("unexpected request {request}"),
                };
                codex
                    .say(&json!({"id":request["id"],"result":result}).to_string())
                    .await;
                if request["method"] == "turn/start" {
                    break;
                }
            }
            Ok::<_, io::Error>(())
        };
        let (_turn, ()) =
            tokio::try_join!(thread.start(input, Arc::new(Sink(send))), answer).unwrap();
        codex
            .say(
                &json!({"method":"item/agentMessage/delta", "params":{
                    "threadId":"native", "turnId":id, "itemId":"reply", "delta":id
                }})
                .to_string(),
            )
            .await;
        assert_eq!(next(&mut heard).await.as_deref(), Some(id));
        if id == "second" {
            let done = json!({"method":"turn/completed","params":{
                "threadId":"native", "turn":{"id":id,"status":"completed"}
            }});
            codex.say(&done.to_string()).await;
            let list = codex.hear().await;
            assert_eq!(list["method"], "thread/backgroundTerminals/list");
            let empty = json!({"id":list["id"],"result":{"data":[]}});
            codex.say(&empty.to_string()).await;
            assert_eq!(next(&mut heard).await.as_deref(), Some("finished"));
        }
        // The resident learns that the first turn failed when its sink goes away.
        assert_eq!(next(&mut heard).await, None);
        assert!(!agent.keeps_working("ses_reader").await.unwrap());
    }
    codex.finish().await;
}

async fn next(heard: &mut mpsc::UnboundedReceiver<String>) -> Option<String> {
    tokio::time::timeout(Duration::from_secs(5), heard.recv())
        .await
        .unwrap()
}

#[tokio::test]
async fn completed_tools_share_the_replay_budget() {
    let scratch = tempfile::tempdir().unwrap();
    let home = kuvo_store::home::Home::new(scratch.path().join("home")).unwrap();
    let shared = Shared::new(Program::new(home, "unused".into(), "codex".into(), None)).unwrap();
    let (wire, agent) = Wire::start().await;
    let controller = wire.holders.adopt(&agent.record(), Replay::Idle).await.unwrap();
    let turns = json!({"a":{"session":"a","from":0}});
    let server = shared.serve(controller, shared.program.compaction(), None, 100,
        turns.as_object().unwrap().clone(), Default::default()).await;
    shared.mail.post(server.id, "a", Event::Gap, |_| Some(32 << 20), Event::Gap);
    for kind in ["commandExecution", "collabAgentToolCall"] {
        let params = json!({"threadId":"a","item":{"type":kind,"id":"cmd","status":"completed","aggregatedOutput":"large",
            "agentsStates":{"child":{"status":"completed","message":"large"}}}});
        shared.dispatch(&server, Some("a".into()), Incoming::Notification { method: "item/completed".into(), params, sequence: 1 }).await;
    }
    let mut events = shared.mail.take(server.id, "a").into_iter();
    assert!(matches!(events.next(), Some(Event::Gap)));
    for kind in ["commandExecution", "collabAgentToolCall"] {
        let Some(Event::Notification { params, .. }) = events.next() else { panic!("missing tool end") };
        assert_eq!(params["item"]["type"], kind);
        assert_eq!(params["item"]["status"], "completed");
        assert!(params["item"]["aggregatedOutput"].is_null());
        assert!(params["item"]["agentsStates"]["child"]["message"].is_null());
    }
    assert!(events.next().is_none());
    agent.finish().await;
}

#[tokio::test]
async fn a_login_refresh_cannot_block_the_conversation_reader() {
    let scratch = tempfile::tempdir().unwrap();
    let home = kuvo_store::home::Home::new(scratch.path().join("home")).unwrap();
    let shared = Shared::new(Program::new(home, "unused".into(), "codex".into(), None)).unwrap();
    let (wire, mut agent) = Wire::start().await;
    let controller = wire.holders.adopt(&agent.record(), Replay::Idle).await.unwrap();
    let server = shared.serve(controller, shared.program.compaction(), None, 100,
        Default::default(), Default::default()).await;
    let (events, mut read) = mpsc::unbounded_channel();
    shared.routes().insert("a".into(), Route {
        native: Some("a".into()), server: Some(server.id), events,
        busy: Arc::new(AtomicBool::new(true)), background: tokio::sync::watch::Sender::new(None),
    });
    shared.account.pending_login(&shared, &server);
    agent.say(r#"{"method":"account/login/completed","params":{"loginId":"test","success":true}}"#).await;
    let list = agent.hear().await;
    assert_eq!(list["method"], "model/list");
    for _ in 0..80 {
        agent.say(r#"{"method":"item/started","params":{"threadId":"a"}}"#).await;
    }
    tokio::time::timeout(Duration::from_secs(3), async {
        for _ in 0..80 { assert!(matches!(read.recv().await, Some(Event::Notification { .. }))); }
    }).await.expect("a model list stopped the conversation");
    agent.say(&json!({"id":list["id"],"result":{"data":[]}}).to_string()).await;
    agent.finish().await;
}
