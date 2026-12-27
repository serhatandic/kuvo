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
        if let TurnEvent::Finished(result) = &envelope.event {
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
    );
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
