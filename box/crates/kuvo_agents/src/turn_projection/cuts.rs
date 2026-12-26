//! Lose the writer after each publication. No destructors, checkpoint or final flush.
use super::{*, tests::{input, live, replay}};
use std::{path::Path, process::Command};

const SESSION: &str = "ses_twice";
const TURN: &str = "msg_turn";
const CUT: &str = "KUVO_TEST_TURN_CUT";
const EXIT: i32 = 82;

tokio::task_local! {
    /// How long a turn's end takes to reach the disk, between its row and its header.
    pub(super) static SLOW_END: std::time::Duration;
}

pub(super) fn at(point: &str) {
    if point == "idle" {
        let _ = SLOW_END.try_with(|slow| std::thread::sleep(*slow));
    }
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
        p.apply(&say(text("First. Answer. Again."))).await.unwrap();
    } else {
        p.apply(&say(text("First. "))).await.unwrap();
    }
    for (id, words, reply) in [("msg_check","Check","Answer. "), ("msg_more","More","Again.")] {
        if !again {
            let mut input = crate::inbox::Input::new(id.into(), words.into(), vec![], crate::inbox::Delivery::Steer);
            input.steer_receipt = serde_json::from_value(json!({
                "provider":p.model.provider, "underWay":true, "taken":true,
                "receipt":{"thread":"native","turn":"turn","message":id},
            })).unwrap();
            p.store.edit_line(SESSION, move |line| { line.inputs.push(input); ((), true) }).await.unwrap().unwrap();
            p.apply(&say(TurnEvent::Message { id:id.into(), read:MessageRead::AfterStep })).await.unwrap();
        }
        if !again || blocks {
            p.apply(&say(text(reply))).await.unwrap();
        }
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

async fn started(home: &Path) -> Projection {
    let store = SessionStore::new(home.to_owned());
    let input = input(TURN);
    store.create(json!({
        "id":SESSION,"location":{"directory":home},"model":{"providerID":input.model.provider,"id":input.model.id},
        "time":{"created":1,"updated":1},"tokens":{"input":5},"cost":1.0
    }).as_object().unwrap().clone()).await.unwrap();
    store.write_messages(SESSION, vec![json!({"type":"user","id":TURN,"text":"Go","time":{"created":1}})]).await.unwrap();
    start(store, &input).await
}

async fn write(home: &Path, blocks: bool, retry: bool) {
    let mut p = started(home).await;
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
async fn without_a_holder_repair_counts_the_finished_steps_once() {
    let home = tempfile::tempdir().unwrap();
    let mut p = started(home.path()).await;
    p.apply(&live(TurnEvent::StepStarted { model: None })).await.unwrap();
    p.apply(&live(end(2))).await.unwrap();
    p.finish_attempt(&done(), Again::Process).await.unwrap();
    p.restart_attempt(Again::Process).await.unwrap();
    answer(&mut p, false, false).await;
    p.record_unread(&done()).await.unwrap();
    drop(p);
    let store = SessionStore::new(home.path().to_owned());
    assert!(store.repair(SESSION).await.unwrap());
    assert!(!store.repair(SESSION).await.unwrap());
    let (rows, total) = snapshot(home.path()).await;
    assert_eq!(total[0]["input"], 10);
    assert_eq!(total[1], 1.5);
    assert_eq!(rows.last().unwrap()["metadata"]["kuvo"]["usageThrough"]["tokens"], total[0]);
}

#[tokio::test]
async fn a_cut_before_forwarding_claudes_charge_keeps_the_previous_total() {
    let home = tempfile::tempdir().unwrap();
    let p = started(home.path()).await;
    let before = p.store.read(SESSION).await.unwrap().unwrap().into_fields();
    let mut state = json!({"claudeCost":0.25,"claudeSession":"native"}).as_object().unwrap().clone();
    let frame = |state: &mut crate::session::VendorState, total: f64, key: bool| {
        let result = json!({"type":"result","total_cost_usd":total});
        crate::claude::projection::Projection::new(false, key)
            .frame(&result, &input(TURN).model, state, &mut Default::default())
    };
    // The adapter saves its state before forwarding the frame's events.
    drop(frame(&mut state, 0.75, true));
    let store = p.store.clone();
    store.save_state(SESSION, &p.model.provider, state).await.unwrap();
    let mut saved = store.saved_state(SESSION, &p.model.provider).await.unwrap().unwrap();
    drop(p);
    let mut p = start(store.clone(), &input(TURN)).await;
    for event in frame(&mut saved, 0.75, true) {
        p.apply(&replay(event)).await.unwrap();
    }
    p.finish(done()).await.unwrap();
    assert_eq!(snapshot(home.path()).await.1[1], 1.5);
    // Lose the header after idle. Repair must restore both the charge
    // and its counter, including a reading paid for by the plan.
    store.change_header(SESSION, move |fields| *fields = before).await.unwrap();
    assert!(store.repair(SESSION).await.unwrap());
    for (id, total, key, expected) in [
        ("msg_next", 1.0, true, 1.75), ("msg_plan", 2.0, false, 1.75),
        ("msg_key", 2.25, true, 2.0), ("msg_reset", 0.5, true, 2.5),
    ] {
        let mut p = start(store.clone(), &input(id)).await;
        for event in frame(&mut saved, total, key) {
            p.apply(&live(event)).await.unwrap();
        }
        p.finish(done()).await.unwrap();
        assert_eq!(snapshot(home.path()).await.1[1], expected, "{id}");
    }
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
        let replies: Vec<_> = rows.iter().filter(|row| row["type"] == "assistant")
            .filter_map(|row| row["content"][0]["text"].as_str()).map(str::trim).collect();
        assert_eq!(replies, ["First.", "Answer.", "Again."]);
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
