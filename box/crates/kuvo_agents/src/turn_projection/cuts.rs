//! Lose the writer after each publication. No destructors, checkpoint or final flush.
use super::{*, tests::{input, live, replay}};
use std::{path::Path, process::Command};

const SESSION: &str = "ses_twice";
const TURN: &str = "msg_turn";
const CUT: &str = "KUVO_TEST_TURN_CUT";
const EXIT: i32 = 82;

pub(super) fn at(point: &str) {
    if std::env::var(CUT).as_deref() == Ok(point) {
        std::process::exit(EXIT);
    }
}

fn end(n: u64) -> TurnEvent {
    TurnEvent::StepEnded {
        usage: Some(Usage { input: n, output: 2*n, cost: Some(0.25), ..Default::default() }),
        finish: Some("stop".into()), error: None,
    }
}

fn done() -> TurnResult {
    TurnResult { outcome: Outcome::Succeeded, took_prompt: true, missed: vec![] }
}

async fn answer(p: &mut Projection, blocks: bool, again: bool) {
    let text = |word: &str| TurnEvent::TextDelta {
        kind: TextKind::Text, block: blocks.then(|| word.into()), delta: word.into(),
    };
    let say = if again { replay } else { live };
    p.apply(&say(TurnEvent::StepStarted { model: None })).await.unwrap();
    if again && !blocks {
        // An adapter can group deltas differently the next time.
        p.apply(&say(text("First. Answer."))).await.unwrap();
    } else {
        p.apply(&say(text("First. "))).await.unwrap();
    }
    if !again {
        let mut input = crate::inbox::Input::new("msg_check".into(), "Check".into(), vec![], crate::inbox::Delivery::Steer);
        input.steer_receipt = serde_json::from_value(json!({
            "provider":p.model.provider, "underWay":true, "taken":true,
            "receipt":{"thread":"native","turn":"turn","message":"msg_check"},
        })).unwrap();
        p.store.edit_line(SESSION, move |line| { line.inputs.push(input); ((), true) }).await.unwrap().unwrap();
        p.apply(&say(TurnEvent::Message { id:"msg_check".into(), read:MessageRead::AfterStep })).await.unwrap();
    }
    if !again || blocks {
        p.apply(&say(text("Answer."))).await.unwrap();
    }
    p.apply(&say(TurnEvent::Tool {
        id:"read".into(), name:"shell".into(), metadata:Map::new(),
        state:ToolState::Completed { input:json!({}), content:vec![ToolOutput::Text("done".into())] },
    })).await.unwrap();
    p.apply(&say(end(3))).await.unwrap();
    p.apply(&say(TurnEvent::Cost(0.125))).await.unwrap();
}

async fn start(store: SessionStore, input: &TurnInput) -> Projection {
    Projection::start(store, SESSION.into(), "build".into(), input, None, None).await.unwrap()
}

async fn write(home: &Path, blocks: bool, retry: bool) {
    let store = SessionStore::new(home.to_owned());
    let input = input(TURN);
    store.create(json!({
        "id":SESSION,"location":{"directory":home},"model":{"providerID":input.model.provider,"id":input.model.id},
        "time":{"created":1,"updated":1},"tokens":{"input":5},"cost":1.0
    }).as_object().unwrap().clone()).await.unwrap();
    store.write_messages(SESSION, vec![json!({"type":"user","id":TURN,"text":"Go","time":{"created":1}})]).await.unwrap();
    let mut p = start(store, &input).await;
    if retry {
        p.apply(&live(TurnEvent::StepStarted { model: None })).await.unwrap();
        p.apply(&live(end(2))).await.unwrap();
        p.apply(&live(TurnEvent::Cost(0.125))).await.unwrap();
        p.finish_attempt(&done(), Again::Process).await.unwrap();
        p.restart_attempt(Again::Process).await.unwrap();
        at("retry");
    }
    answer(&mut p, blocks, false).await;
    p.finish(done()).await.unwrap();
}

async fn resume(home: &Path, blocks: bool, cut: &str) {
    for pass in 0..2 {
        let store = SessionStore::new(home.to_owned());
        if store.last_turn_end(SESSION).await.unwrap().is_some() {
            store.repair(SESSION).await.unwrap();
            continue;
        }
        let mut input = input(TURN);
        let between = pass == 0 && cut == "retry";
        input.kind = if between {
            TurnKind::Prompt(Prompt {
                id: "msg_again".into(), text: "Continue".into(), files: vec![], synthetic: true, card_answer: None,
            })
        } else {
            TurnKind::Recover { note: crate::hold::TurnNote {
                session:SESSION.into(), from:0, turn:Some(TURN.into()), request:None,
                earlier:Vec::new(), sent_at:None, state:None, replay_gap:false,
            }}
        };
        let mut p = start(store, &input).await;
        answer(&mut p, blocks, !between).await;
        if pass == 0 && !between {
            p.save().await.unwrap();
        } else {
            p.finish(done()).await.unwrap();
        }
    }
}

async fn snapshot(home: &Path) -> (Vec<Value>, Value) {
    let store = SessionStore::new(home.to_owned());
    let mut rows = store.message_page(SESSION, None, 20, crate::session_store::MessageOrder::OldestFirst)
        .await.unwrap().unwrap().messages;
    for row in &mut rows {
        row.as_object_mut().unwrap().remove("time");
        for part in row["content"].as_array_mut().into_iter().flatten() {
            part.as_object_mut().unwrap().remove("time");
        }
    }
    let header = store.read(SESSION).await.unwrap().unwrap();
    let fields = header.shared_fields();
    (rows, json!([fields["tokens"],fields["cost"],fields["outcome"]]))
}

#[tokio::test]
async fn two_restarts_at_each_write_keep_the_same_rows_and_usage() {
    if let Some(home) = std::env::var_os("KUVO_TEST_TURN_HOME") {
        write(Path::new(&home), std::env::var_os("BLOCKS").is_some(), std::env::var_os("RETRY").is_some()).await;
        panic!("missed cut");
    }
    let mut failures = Vec::new();
    for (blocks, retry) in [(false,false), (true,false), (false,true), (true,true)] {
        let whole = tempfile::tempdir().unwrap();
        write(whole.path(), blocks, retry).await;
        let (rows, usage) = snapshot(whole.path()).await;
        assert_eq!(usage[0]["input"], if retry { 10 } else { 8 });
        assert_eq!(usage[1], if retry { 1.75 } else { 1.375 });
        for cut in ["retry", "split", "line", "cursor", "idle", "header"] {
            if cut == "retry" && !retry { continue }
            let home = tempfile::tempdir().unwrap();
            let mut child = Command::new(std::env::current_exe().unwrap());
            child.arg("two_restarts_at_each_write_keep_the_same_rows_and_usage")
                .env("KUVO_TEST_TURN_HOME", home.path()).env(CUT, cut).env_remove("BLOCKS").env_remove("RETRY");
            if blocks { child.env("BLOCKS","1"); }
            if retry { child.env("RETRY","1"); }
            let output = child.output().unwrap();
            assert_eq!(output.status.code(), Some(EXIT), "{cut} {}", String::from_utf8_lossy(&output.stdout));
            resume(home.path(), blocks, cut).await;
            let (actual, total) = snapshot(home.path()).await;
            if actual != rows || total != usage {
                let diff = rows.iter().zip(&actual).position(|(a,b)| a != b);
                failures.push(format!("blocks={blocks} retry={retry} cut={cut} rows={} first diff={diff:?} input={} expected={}",
                    actual.len(), total[0]["input"], usage[0]["input"]));
                if failures.len() < 3 && let Some(i) = diff {
                    eprintln!("expected {} got {}", rows[i], actual[i]);
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
