// Real transcript, slot cursors and prompt assembly. No agent or account needed.
use super::*;
use crate::session::Prompt;

const ID: &str = "ses_continuity";

async fn conversation(home: &Path) -> SessionStore {
    let store = SessionStore::new(home.to_owned());
    store
        .create(
            json!({
                "id":ID, "location":{"directory":home},
                "model":{"providerID":"codex-cli","id":"test"},
                "time":{"created":1,"updated":1}
            })
            .as_object()
            .unwrap()
            .clone(),
        )
        .await
        .unwrap();
    store.write_messages(ID,vec![
        json!({"type":"user","id":"goal","text":"Ship the migration."}),
        json!({"type":"assistant","id":"reply","model":{"providerID":"codex-cli","id":"test"},
            "content":[{"type":"text","text":"Decision: ship on Monday."}],
            "tokens":{"input":93110},"time":{"completed":1}}),
        json!({"type":"idle","id":"done","outcome":"succeeded"}),
    ]).await.unwrap();
    store
}

fn changes() -> Vec<Value> {
    let mut rows = vec![
        json!({"type":"user","id":"change","text":"Correction: ship on Friday instead of Monday. ".to_owned()+&"Migration details. ".repeat(45)}),
        json!({"type":"assistant","id":"work","model":{"providerID":"claude-code","id":"opus"},
            "content":[{"type":"text","text":"Completed staging. Pending: verify db.sql. ".to_owned()+&"Status details. ".repeat(45)}]}),
    ];
    rows.extend((0..200).map(|i|json!({"type":"shell","id":format!("cmd{i}"),"command":"ls","output":{"output":"file ".repeat(104)}})));
    rows.extend([
        json!({"type":"user","id":"later","text":"Check the log."}),
        json!({"type":"assistant","id":"last","content":[{"type":"text","text":"Log checked."}]}),
        json!({"type":"idle","id":"end","outcome":"succeeded"}),
        json!({"type":"user","id":"now","text":"When do we ship?"}),
    ]);
    rows
}

#[tokio::test]
async fn continuity_on_first_use_after_restart() {
    let home = tempfile::tempdir().unwrap();
    let store = conversation(home.path()).await;
    store.write_messages(ID, changes()).await.unwrap();
    drop(store);
    let store = SessionStore::new(home.path().to_owned());
    let mut prompt = Prompt {
        id: "now".into(),
        text: "When do we ship?".into(),
        files: vec![],
        synthetic: false,
        card_answer: None,
    };
    store
        .handover(ID, "cursor", "now", true, None)
        .await
        .unwrap()
        .apply(&mut prompt);
    println!("handover bytes including request: {}", prompt.text.len());
    assert!(prompt.text.contains("ship on Friday instead of Monday"));
    assert!(prompt.text.contains("Pending: verify db.sql"));
    assert!(prompt.text.contains("Log checked."));
    assert_eq!(prompt.text.matches("When do we ship?").count(), 1);
    assert!(prompt.text.ends_with("User message:\nWhen do we ship?"));
}

#[tokio::test]
async fn missed_requests_survive_a_summary_restart_and_switch_in_order() {
    let home = tempfile::tempdir().unwrap();
    let store = conversation(home.path()).await;
    store.write_messages(ID, changes()).await.unwrap();
    let paste = format!("Beginning {} End", "ğ".repeat(17_000));
    let note = kuvo_store::message_files::ATTACHED_HEADINGS[0];
    let files = format!("See the picture\n\n<attached-files>\n{note}\n/photos/one.png\n</attached-files>\n\n<from-phone>On the way</from-phone>");
    let result = TurnResult { outcome: Outcome::Interrupted, took_prompt: false, missed: vec![] };
    for (id, text) in [("now", &paste), ("again", &files)] {
        let idle = format!("{id}_idle");
        store.write_messages(ID, vec![
            json!({"type":"user","id":id,"text":text,"files":[{"name":"one.png"}]}),
            json!({"type":"idle","id":idle,"outcome":"interrupted"}),
        ]).await.unwrap();
        store.note_seen(ID, "codex-cli", id, &idle, &result, None, PromptDelivery::Unsent).await.unwrap();
    }
    drop(store);
    let store = SessionStore::new(home.path().to_owned());
    let next = store.handover(ID, "cursor", "next", true, None).await.unwrap().history.unwrap();
    assert_eq!(next.matches(&paste).count(), 1);
    assert_eq!(next.matches("Beginning").count(), 1);
    assert!(next.find(&paste).unwrap() < next.find("See the picture").unwrap());
    assert!(next.contains("Open these attached files with your tools"));
    assert!(next.contains("/photos/one.png"));
    assert!(!next.contains("in this message already"));
    assert!(next.contains("<from-phone>On the way</from-phone>"));
}

#[tokio::test]
async fn a_missed_note_from_kuvo_isnt_a_request_from_the_person() {
    let home = tempfile::tempdir().unwrap();
    let store = conversation(home.path()).await;
    store.write_messages(ID, vec![
        json!({"type":"user","id":"report","text":"The build ended.","metadata":{"kuvo":{"person":false}}}),
    ]).await.unwrap();
    let result = TurnResult { outcome: Outcome::Interrupted, took_prompt: false, missed: vec![] };
    store.note_seen(ID, "codex-cli", "report", "idle", &result, None, PromptDelivery::Unsent).await.unwrap();
    let next = store.handover(ID, "cursor", "next", true, None).await.unwrap().history.unwrap();
    assert_eq!(next.matches("The build ended.").count(), 1);
    assert!(!next.contains("[You]\nThe build ended."));
}

#[tokio::test]
async fn undoing_the_turn_that_carried_a_missed_request_restores_it() {
    let home = tempfile::tempdir().unwrap();
    let store = conversation(home.path()).await;
    let missed = TurnResult { outcome: Outcome::Interrupted, took_prompt: false, missed: vec![] };
    store.write_messages(ID, vec![
        json!({"type":"user","id":"a","text":"First"}),
        json!({"type":"user","id":"b","text":"Second"}),
    ]).await.unwrap();
    store.note_seen(ID, "codex-cli", "a", "idle", &missed, None, PromptDelivery::Unsent).await.unwrap();
    let next = store.handover(ID, "cursor", "b", true, None).await.unwrap();
    assert!(next.history.unwrap().contains("First"));
    let heard = TurnResult { outcome: Outcome::Succeeded, took_prompt: true, missed: vec![] };
    store.note_seen(ID, "cursor", "b", "b", &heard, None, PromptDelivery::Sent).await.unwrap();

    let folder = home.path().join(ID);
    let header = read_header(&folder, ID).unwrap().unwrap();
    let mut agent = read_agent(&folder).unwrap();
    assert!(!agent.contains_key("missedPrompts"));
    let cut = super::super::CutRows {
        removed: vec![json!({"id":"b","type":"user"})],
        kept_last: Some("a".into()),
        legacy_provider: None,
    };
    super::super::cut_threads(&folder, &header, &mut agent, &cut, None, &Default::default()).unwrap();
    assert_eq!(agent.get("missedPrompts"), Some(&json!(["a"])));
}

#[tokio::test]
async fn continuity_short_then_costly_return_and_retry() {
    let home = tempfile::tempdir().unwrap();
    let store = conversation(home.path()).await;
    store
        .save_imported_state(
            ID,
            "codex-cli",
            json!({"thread":"old"}).as_object().unwrap().clone(),
        )
        .await
        .unwrap();
    let mut rows = changes();
    let rest = rows.split_off(2);
    store.write_messages(ID, rows).await.unwrap();
    let now = 20 * 86400000;
    assert!(
        !store
            .prefer_fresh(ID, "codex-cli", "next", Some(258400), now)
            .await
            .unwrap()
    );
    let history = store
        .handover(ID, "codex-cli", "next", false, None)
        .await
        .unwrap()
        .history
        .unwrap();
    assert!(history.contains("ship on Friday"));
    assert!(!history.contains("Ship the migration."));
    store.write_messages(ID, rest).await.unwrap();
    let store = SessionStore::new(home.path().to_owned());
    assert!(
        store
            .prefer_fresh(ID, "codex-cli", "another", Some(258400), now)
            .await
            .unwrap()
    );
    assert!(
        !store
            .prefer_fresh(ID, "codex-cli", "next", Some(258400), now)
            .await
            .unwrap()
    );
    assert!(
        !store
            .prefer_fresh(ID, "codex-cli", "now", Some(258400), now)
            .await
            .unwrap()
    );
    store
        .save_fresh_state(
            ID,
            "codex-cli",
            json!({"thread":"new"}).as_object().unwrap().clone(),
        )
        .await
        .unwrap();
    let history = store
        .handover(ID, "codex-cli", "another", true, None)
        .await
        .unwrap()
        .history
        .unwrap();
    assert!(history.contains("Ship the migration."));
    assert!(history.find("ship on Monday").unwrap() < history.find("ship on Friday").unwrap());
    assert_eq!(history.matches("ship on Friday").count(), 1);
    assert!(history.contains("Log checked."));
    assert!(history.len() < 16000);
    assert_eq!(
        super::super::read_row(&home.path().join(ID), "cmd100")
            .unwrap()
            .unwrap()["output"]["output"],
        "file ".repeat(104)
    );
}

#[tokio::test]
async fn continuity_uses_cache_and_window_estimates() {
    let home = tempfile::tempdir().unwrap();
    let store = conversation(home.path()).await;
    store.write_messages(ID,vec![json!({"type":"assistant","id":"warm","model":{"providerID":"codex-cli","id":"test"},
        "tokens":{"input":3110,"cache":{"read":90000}},"time":{"completed":1}})]).await.unwrap();
    store
        .save_imported_state(
            ID,
            "codex-cli",
            json!({"thread":"warm"}).as_object().unwrap().clone(),
        )
        .await
        .unwrap();
    store.write_messages(ID, changes()).await.unwrap();
    assert!(
        !store
            .prefer_fresh(ID, "codex-cli", "later2", Some(258400), 100)
            .await
            .unwrap()
    );
    assert!(
        store
            .prefer_fresh(ID, "codex-cli", "later2", Some(100000), 100)
            .await
            .unwrap()
    );
    assert!(
        store
            .prefer_fresh(ID, "codex-cli", "later2", Some(258400), 86400000)
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn continuity_rebuilds_after_edits_and_survives_unavailable_summary() {
    let home = tempfile::tempdir().unwrap();
    let store = conversation(home.path()).await;
    store.write_messages(ID, changes()).await.unwrap();
    let path = home.path().join(ID).join(TRANSCRIPT);
    {
        let db = rusqlite::Connection::open(&path).unwrap();
        assert_eq!(
            db.query_row("SELECT count(*) FROM continuity_v1", [], |r| r
                .get::<_, u32>(0))
                .unwrap(),
            1
        );
        db.execute_batch("CREATE TRIGGER no_summary BEFORE INSERT ON continuity_v1 BEGIN SELECT RAISE(ABORT,'unavailable'); END;").unwrap();
    }
    store
        .write_messages(
            ID,
            vec![
                json!({"type":"user","id":"change","text":"Correction: ship on Saturday."}),
                json!({"type":"idle","id":"idle2","outcome":"succeeded"}),
            ],
        )
        .await
        .unwrap();
    let history = store
        .handover(ID, "grok-cli", "later2", true, None)
        .await
        .unwrap()
        .history
        .unwrap();
    assert!(history.contains("ship on Saturday"));
    assert!(!history.contains("Friday"));
    assert!(history.contains("Pending: verify db.sql"));
}

#[tokio::test]
async fn continuity_preserves_a_short_gap_and_the_middle_of_a_long_report() {
    let home = tempfile::tempdir().unwrap();
    let store = conversation(home.path()).await;
    let mut old = changes();
    old.pop();
    store.write_messages(ID, old).await.unwrap();
    store
        .save_imported_state(
            ID,
            "codex-cli",
            json!({"codexThread":"old"}).as_object().unwrap().clone(),
        )
        .await
        .unwrap();
    let report = format!(
        "{} Correction: ship on Sunday. {}",
        "報告 ".repeat(190),
        "appendix ".repeat(150)
    );
    let mut gap = vec![json!({"id":"update","type":"user","text":report})];
    gap.extend(
        (0..15).map(
            |i| json!({"id":format!("check{i}"),"type":"shell","command":format!("check {i}")}),
        ),
    );
    gap.push(json!({"id":"done2","type":"idle","outcome":"succeeded"}));
    store.write_messages(ID, gap).await.unwrap();
    let history = store
        .handover(ID, "codex-cli", "next", false, None)
        .await
        .unwrap()
        .history
        .unwrap();
    assert!(history.contains(&report));
    assert!(!history.contains("Friday"));
    store.write_messages(ID,vec![
        json!({"id":"large","type":"assistant","content":[{"type":"text","text":"More logs. ".repeat(500)}]}),
        json!({"id":"done3","type":"idle","outcome":"succeeded"}),
        json!({"id":"unsummarized","type":"user","text":"Also check uptime."})
    ]).await.unwrap();
    for provider in [
        "claude-code",
        "codex-cli",
        "cursor",
        "grok-cli",
        "antigravity",
        "opencode-agent",
    ] {
        let history = store
            .handover(ID, provider, "new", true, None)
            .await
            .unwrap()
            .history
            .unwrap();
        assert!(history.contains("ship on Sunday"), "{provider}");
        assert_eq!(history.matches("Also check uptime.").count(), 1);
    }
}

#[tokio::test]
async fn continuity_keeps_a_turkish_correction_despite_quoted_english_output() {
    let mut histories = Vec::new();
    for quoted in ["approved", "xxxxxxxx"] {
        let home = tempfile::tempdir().unwrap();
        let store = conversation(home.path()).await;
        let correction = "Pazartesi iptal. Cuma günü yayına alacağız.";
        let report = format!(
            "{}\n\n{correction}\n\n{}\n> {quoted}",
            "önce ".repeat(250),
            "sonra ".repeat(250)
        );
        let mut rows = vec![json!({"id":"change","type":"user","text":report})];
        // Tool steps quote status text. Their wording must never give them
        // priority over user changes or the preceding conversational answer.
        rows.extend((0..24).map(|i| json!({
            "type":"assistant","id":format!("step{i}"),"content":[
                {"type":"text","text":format!("> {quoted} {i}: {}", "log ".repeat(200))},
                {"type":"tool","name":"shell","state":{"status":"completed","input":{"command":"ls"}}}
            ]
        })));
        rows.push(json!({"type":"idle","id":"end","outcome":"succeeded"}));
        store.write_messages(ID, rows).await.unwrap();
        drop(store);
        let store = SessionStore::new(home.path().to_owned());
        let history = store
            .handover(ID, "cursor", "next", true, None)
            .await
            .unwrap()
            .history
            .unwrap();
        println!("multilingual history bytes: {}", history.len());
        assert_eq!(history.matches(correction).count(), 1);
        assert!(history.find("ship on Monday").unwrap() < history.find(correction).unwrap());
        assert!(history.len() < 16000);
        histories.push(history.replace(quoted, "xxxxxxxx"));
    }
    assert_eq!(histories[0], histories[1], "quoted words changed retention");
}

// A conversation as releases up to 0.8.0-beta.1 left it: an array, beside its agents' record.
fn legacy_conversation(home: &Path, agent: Value, rows: &[Value]) -> (SessionStore, Vec<u8>) {
    let folder = home.join(ID);
    std::fs::create_dir(&folder).unwrap();
    let session = json!({
        "id":ID, "location":{"directory":home},
        "model":{"providerID":"codex-cli","id":"test"},
        "time":{"created":1,"updated":1}
    });
    let transcript = serde_json::to_vec(rows).unwrap();
    std::fs::write(folder.join("session.json"), session.to_string()).unwrap();
    std::fs::write(folder.join("agent.json"), agent.to_string()).unwrap();
    std::fs::write(folder.join("messages.json"), &transcript).unwrap();
    (SessionStore::new(home.to_owned()), transcript)
}

fn assert_still_legacy(home: &Path, transcript: &[u8]) {
    let folder = home.join(ID);
    assert!(!folder.join(TRANSCRIPT).exists());
    assert_eq!(std::fs::read(folder.join("messages.json")).unwrap(), transcript);
}

// Codex answered last at `done`, reading most of its context from its cache.
fn codex_turn() -> Vec<Value> {
    vec![
        json!({"type":"user","id":"goal","text":"Ship the migration."}),
        json!({"type":"assistant","id":"reply","model":{"providerID":"codex-cli","id":"test"},
            "content":[{"type":"text","text":"Decision: ship on Monday."}],
            "tokens":{"input":3110,"cache":{"read":90000}},"time":{"completed":1}}),
        json!({"type":"idle","id":"done","outcome":"succeeded"}),
    ]
}

#[tokio::test]
async fn continuity_estimates_a_legacy_return_without_moving_its_transcript() {
    let home = tempfile::tempdir().unwrap();
    let mut rows = codex_turn();
    rows.extend(changes());
    rows.pop(); // The next message isn't in the conversation yet.
    let agent = json!({"threads":{
        "codex-cli":{"state":{"codexThread":"old"},"seen":"done"},
        "claude-code":{"state":{"claudeSession":"recent"},"seen":"end"},
    }});
    let (store, transcript) = legacy_conversation(home.path(), agent.clone(), &rows);
    let later = 20 * 86400000;
    // (agent, its window, now, whether it starts afresh)
    let cases = [
        ("codex-cli", 258400, later, true),
        ("codex-cli", 258400, 100, false),
        ("codex-cli", 100000, 100, true),
        ("claude-code", 200000, later, false),
        ("cursor", 200000, later, false),
    ];
    for (provider, window, now, fresh) in cases {
        let chosen = store.prefer_fresh(ID, provider, "next", Some(window), now).await.unwrap();
        assert_eq!(chosen, fresh, "{provider}, window {window}, at {now}");
    }
    assert_still_legacy(home.path(), &transcript);
    assert_eq!(Value::Object(read_agent(&home.path().join(ID)).unwrap()), agent);

    // A fresh thread gets the original goal, the correction and the latest reply.
    let fresh_home = tempfile::tempdir().unwrap();
    let (fresh, _) = legacy_conversation(fresh_home.path(), agent, &rows);
    let history = fresh.handover(ID, "codex-cli", "next", true, None)
        .await.unwrap().history.unwrap();
    assert!(history.contains("Ship the migration."));
    assert!(history.contains("ship on Friday instead of Monday"));
    assert!(history.contains("Log checked."));
    assert_still_legacy(fresh_home.path(), &transcript);

    // The same choices once the conversation's next write has moved it in.
    store.write_messages(ID, vec![]).await.unwrap();
    assert!(home.path().join(ID).join(TRANSCRIPT).exists());
    for (provider, window, now, fresh) in cases {
        let chosen = store.prefer_fresh(ID, provider, "next", Some(window), now).await.unwrap();
        assert_eq!(chosen, fresh, "moved in: {provider}, window {window}, at {now}");
    }
}

#[tokio::test]
async fn continuity_resumes_a_legacy_thread_after_a_short_gap() {
    let home = tempfile::tempdir().unwrap();
    let mut rows = codex_turn();
    rows.extend(changes().into_iter().take(2));
    let agent = json!({"threads":{
        "codex-cli":{"state":{"codexThread":"old"},"seen":"done"},
        "claude-code":{"state":{"claudeSession":"recent"},"seen":"work"},
    }});
    let (store, transcript) = legacy_conversation(home.path(), agent, &rows);
    let later = 20 * 86400000;
    assert!(!store.prefer_fresh(ID, "codex-cli", "next", Some(258400), later).await.unwrap());
    let history = store
        .handover(ID, "codex-cli", "next", false, None)
        .await
        .unwrap()
        .history
        .unwrap();
    assert!(history.contains("ship on Friday"));
    assert!(!history.contains("Ship the migration."));
    assert_still_legacy(home.path(), &transcript);
}

#[tokio::test]
async fn continuity_resumes_a_legacy_conversation_of_one_agent() {
    let home = tempfile::tempdir().unwrap();
    let mut rows = codex_turn();
    rows.extend((0..200).map(|i| json!({"type":"shell","id":format!("cmd{i}"),"command":"ls","output":{"output":"file ".repeat(104)}})));
    // Native IDs at the top, from before each agent had its slot.
    let (store, transcript) =
        legacy_conversation(home.path(), json!({"codexThread":"only"}), &rows);
    let context = store.context(ID, "codex-cli").await.unwrap().unwrap();
    assert_eq!(context.state["codexThread"], "only");
    let later = 20 * 86400000;
    assert!(!store.prefer_fresh(ID, "codex-cli", "next", Some(258400), later).await.unwrap());
    assert_still_legacy(home.path(), &transcript);
}

#[tokio::test]
async fn a_missed_steer_from_the_same_agent_is_not_called_another_agent() {
    let home = tempfile::tempdir().unwrap();
    let store = conversation(home.path()).await;
    store
        .write_messages(
            ID,
            vec![
                json!({"type":"user","id":"task","text":"Start the server."}),
                json!({"type":"assistant","id":"work","model":{"providerID":"codex-cli","id":"test"},
                    "content":[{"type":"text","text":"Starting it."}]}),
            ],
        )
        .await
        .unwrap();
    store
        .save_imported_state(ID, "codex-cli", json!({}).as_object().unwrap().clone())
        .await
        .unwrap();
    store
        .write_messages(
            ID,
            vec![
                json!({"type":"user","id":"missed","text":"Use port 8080 instead."}),
                json!({"type":"idle","id":"stopped","outcome":"interrupted"}),
                json!({"type":"user","id":"next","text":"What now?"}),
            ],
        )
        .await
        .unwrap();
    let history = store
        .handover(ID, "codex-cli", "next", false, None)
        .await
        .unwrap()
        .history
        .unwrap();
    assert!(!history.contains("another agent"), "{history}");
    assert_eq!(history.matches("Use port 8080 instead.").count(), 1, "{history}");
    assert_eq!(history.matches("You stopped it.").count(), 1, "{history}");
}

#[tokio::test]
async fn a_real_agent_change_keeps_the_other_agent_heading() {
    let home = tempfile::tempdir().unwrap();
    let store = conversation(home.path()).await;
    store
        .save_imported_state(ID, "codex-cli", json!({}).as_object().unwrap().clone())
        .await
        .unwrap();
    store
        .write_messages(
            ID,
            vec![
                json!({"type":"user","id":"task","text":"Fix the parser."}),
                json!({"type":"assistant","id":"other","model":{"providerID":"claude-code","id":"opus"},
                    "content":[{"type":"text","text":"Parser fixed by the other agent."}]}),
                json!({"type":"idle","id":"done2","outcome":"succeeded"}),
                json!({"type":"user","id":"next","text":"Go on."}),
            ],
        )
        .await
        .unwrap();
    let history = store
        .handover(ID, "codex-cli", "next", false, None)
        .await
        .unwrap()
        .history
        .unwrap();
    assert!(history.contains("another agent"), "{history}");
    assert_eq!(history.matches("Parser fixed by the other agent.").count(), 1, "{history}");
}

#[tokio::test]
async fn commands_the_user_ran_keep_their_own_heading() {
    let home = tempfile::tempdir().unwrap();
    let store = conversation(home.path()).await;
    store
        .save_imported_state(ID, "codex-cli", json!({}).as_object().unwrap().clone())
        .await
        .unwrap();
    store
        .write_messages(
            ID,
            vec![
                json!({"type":"shell","id":"cmd1","command":"git status","output":{"output":"nothing to commit"}}),
                json!({"type":"shell","id":"cmd2","command":"pwd","output":{"output":"/work"}}),
                json!({"type":"user","id":"next","text":"What now?"}),
            ],
        )
        .await
        .unwrap();
    let history = store
        .handover(ID, "codex-cli", "next", false, None)
        .await
        .unwrap()
        .history
        .unwrap();
    assert!(history.contains("user ran these commands themselves"), "{history}");
    assert!(!history.contains("another agent"), "{history}");
    assert_eq!(history.matches("nothing to commit").count(), 1, "{history}");
}

// A start that was cut short left its message's row, and the message goes again by itself. One
// that only waits with a row of its own won't, so this is where its agent hears of it.
#[tokio::test]
async fn a_message_that_goes_again_by_itself_isnt_told_with_another() {
    let home = tempfile::tempdir().unwrap();
    let store = conversation(home.path()).await;
    store.write_messages(ID, vec![
        json!({"type":"user","id":"cut","text":"Cut off."}),
        json!({"type":"idle","id":"cut_end","outcome":"interrupted"}),
        json!({"type":"user","id":"now","text":"Go on."}),
    ]).await.unwrap();
    for starts in [None, Some(crate::inbox::Start::default())] {
        let again = starts.is_some();
        store.edit_line(ID, move |line| {
            let input = crate::inbox::Input::new("cut".into(), "Cut off.".into(), vec![], crate::inbox::Delivery::Queue);
            line.inputs = vec![crate::inbox::Input { starts, ..input }];
            ((), true)
        }).await.unwrap();
        let told = store.handover(ID, "codex-cli", "now", false, None).await.unwrap().history.unwrap_or_default();
        assert_eq!(told.contains("Cut off."), !again, "{told}");
    }
}

/// Grok Build's conversation of `turns` requests, which its own agent has all seen.
async fn seen_by_grok_build(home: &Path, turns: usize) -> SessionStore {
    let store = SessionStore::new(home.to_owned());
    let header = json!({"id":ID, "location":{"directory":home}, "model":{"providerID":"cursor","id":"test"},
        "time":{"created":1,"updated":1}});
    store.create(header.as_object().unwrap().clone()).await.unwrap();
    let mut rows = Vec::new();
    for turn in 0..turns {
        let filler = if turn == 0 || turn + 1 == turns { String::new() } else { "More about it. ".repeat(12) };
        rows.push(json!({"type":"user","id":format!("ask{turn}"),"text":format!("Request {turn}. {filler}")}));
        rows.push(json!({"type":"assistant","id":format!("reply{turn}"),"model":{"providerID":"cursor","id":"test"},
            "content":[{"type":"text","text":format!("Answer {turn}. {filler}")}],"time":{"completed":1}}));
        rows.push(json!({"type":"idle","id":format!("end{turn}"),"outcome":"succeeded"}));
    }
    store.write_messages(ID, rows).await.unwrap();
    let state = json!({"cursorAgent":"agent-shared"}).as_object().unwrap().clone();
    // (An imported state has seen all there is.)
    store.save_imported_state(ID, "cursor", state).await.unwrap();
    store.write_messages(ID, vec![json!({"type":"user","id":"now","text":"And now?"})]).await.unwrap();
    store
}

/// What Grok Build is told of the conversation as it starts fresh, and what it would be told once
/// the conversation had moved to another computer: there its slot is empty.
async fn told_afresh(turns: usize) -> (String, String) {
    let home = tempfile::tempdir().unwrap();
    let store = seen_by_grok_build(home.path(), turns).await;
    assert!(store.handover(ID, "cursor", "now", false, None).await.unwrap().history.is_none(), "it had seen all of it");
    let state = json!({"cursorAgent":"agent-own","cursorFolderAgent":"agent-own"}).as_object().unwrap().clone();
    store.save_fresh_state(ID, "cursor", state).await.unwrap();
    let afresh = store.handover(ID, "cursor", "now", true, None).await.unwrap().history.unwrap();

    let there = tempfile::tempdir().unwrap();
    let store = seen_by_grok_build(there.path(), turns).await;
    let record = there.path().join(ID).join("agent.json");
    std::fs::write(&record, json!({"threads":{"cursor":{"state":{}}}}).to_string()).unwrap();
    let moved = store.handover(ID, "cursor", "now", true, None).await.unwrap().history.unwrap();
    (afresh, moved)
}

#[tokio::test]
async fn an_agent_that_starts_fresh_is_given_the_whole_conversation_so_far() {
    let (told, moved) = told_afresh(12).await;
    assert_eq!(told, moved);
    assert!(told.starts_with("This conversation so far"), "{told}");
    for turn in 0..12 {
        assert!(told.contains(&format!("Request {turn}.")) && told.contains(&format!("Answer {turn}.")), "{turn}");
    }
    assert!(!told.contains("left out") && !told.contains("And now?"));
}

/// One too long to be given word for word comes as the same summary as after a move.
#[tokio::test]
async fn an_agent_that_starts_fresh_is_given_a_very_long_conversation_as_after_a_move() {
    let (told, moved) = told_afresh(2_000).await;
    assert_eq!(told, moved);
    assert!(told.len() < 32_000, "{}", told.len());
    for kept in ["Request 0.", "Request 1999.", "Answer 1999.", "Request 1998."] {
        assert!(told.contains(kept), "{kept} isn't in it");
    }
    assert!(told.contains("Details are omitted"), "it says it isn't all of it");
}

#[tokio::test]
async fn a_second_start_waiting_for_confirmation_holds_the_first_request_with_it() {
    use crate::inbox::{Delivery, Input, Start, StartState};
    for confirmed in [false, true] {
        let home = tempfile::tempdir().unwrap();
        let store = conversation(home.path()).await;
        store.write_messages(ID, vec![
            json!({"type":"user","id":"a","text":"First"}),
            json!({"type":"user","id":"b","text":"Second"}),
        ]).await.unwrap();
        let missed = TurnResult { outcome: Outcome::Interrupted, took_prompt: false, missed: vec![] };
        store.note_seen(ID, "cursor", "a", "a", &missed, None, PromptDelivery::Unsent).await.unwrap();
        let next = store.handover(ID, "cursor", "b", false, None).await.unwrap();
        assert!(next.history.unwrap().contains("First"));
        store.edit_line(ID, |line| {
            let mut input = Input::new("b".into(), "Second".into(), Vec::new(), Delivery::Steer);
            input.start_state = Some(StartState::Handing);
            input.starts = Some(Start { agent: "cursor".into(), handed: vec!["b".into()], ..Start::default() });
            line.inputs.push(input);
            ((), true)
        }).await.unwrap();
        store.write_messages(ID, vec![json!({"type":"user","id":"c","text":"Third"})]).await.unwrap();
        let third = store.handover(ID, "cursor", "c", false, None).await.unwrap().history.unwrap_or_default();
        assert!(!third.contains("Second"));
        assert!(!third.contains("First"));
        let heard = TurnResult { outcome: Outcome::Succeeded, took_prompt: true, missed: vec![] };
        store.note_seen(ID, "cursor", "c", "c", &heard, None, PromptDelivery::Sent).await.unwrap();
        if confirmed {
            store.confirm_start(ID, "cursor", "b").await.unwrap();
            assert!(store.start_proven(ID, "b").await.unwrap());
        }
        store.edit_line(ID, |line| ((), line.take("b").is_some())).await.unwrap();
        let after = store.handover(ID, "cursor", "d", false, None).await.unwrap().history.unwrap_or_default();
        assert_eq!(after.contains("First"), !confirmed);
        assert!(!after.contains("Third"));
    }
}

#[tokio::test]
async fn receipt_survives_a_fresh_grok_build_retry_stopped_before_send() {
    let home = tempfile::tempdir().unwrap();
    let store = seen_by_grok_build(home.path(), 1).await;
    store.handover(ID, "cursor", "now", false, None).await.unwrap();
    store.write_messages(ID, vec![
        json!({"type":"assistant","id":"worked","content":[{"type":"text","text":"Done with part one."}]}),
    ]).await.unwrap();
    let loss = TurnResult { outcome: Outcome::AgentExited(None), took_prompt: true, missed: vec![] };
    store.note_seen(ID, "cursor", "now", "worked", &loss, None, PromptDelivery::Sent).await.unwrap();
    store.write_messages(ID, vec![json!({"type":"synthetic","id":"boundary","metadata":{"kuvo":{"nativeAttempt":true}}})]).await.unwrap();
    store.save_fresh_state(ID, "cursor", json!({"cursorAgent":"replacement"}).as_object().unwrap().clone()).await.unwrap();
    store.handover(ID, "cursor", "now", true, None).await.unwrap();
    let stop = TurnResult { outcome: Outcome::Interrupted, took_prompt: false, missed: vec![] };
    store.note_seen(ID, "cursor", "now", "end", &stop, Some("boundary"), PromptDelivery::Unsent).await.unwrap();
    let restarted = SessionStore::new(home.path().to_owned());
    let next = restarted.handover(ID, "cursor", "later", false, None).await.unwrap();
    assert!(!next.carries, "an earlier answer must still count: {:?}", next.history);
}

#[tokio::test]
async fn receipt_for_undo_survives_an_intervening_cut_and_new_thread() {
    use super::super::{CutRows, cut_threads};
    let home = tempfile::tempdir().unwrap();
    let store = conversation(home.path()).await;
    let paste = "A long instruction ".repeat(1700);
    store.write_messages(ID, vec![
        json!({"type":"user","id":"a","text":paste}),
        json!({"type":"user","id":"b","text":"Second"}),
    ]).await.unwrap();
    let stop = TurnResult { outcome: Outcome::Interrupted, took_prompt: false, missed: vec![] };
    store.note_seen(ID, "cursor", "a", "a", &stop, None, PromptDelivery::Unsent).await.unwrap();
    let heard = TurnResult { outcome: Outcome::Succeeded, took_prompt: true, missed: vec![] };
    let folder = home.path().join(ID);
    let header = read_header(&folder, ID).unwrap().unwrap();
    let cut = |ids: &[&str], kept: &str| {
        let mut agent = read_agent(&folder).unwrap();
        let cut = CutRows {
            removed: ids.iter().map(|id| json!({"id":id,"type":"user"})).collect(),
            kept_last: Some(kept.into()), legacy_provider: None,
        };
        cut_threads(&folder, &header, &mut agent, &cut, None, &Default::default()).unwrap();
        files::write_atomic(&folder.join("agent.json"), &serde_json::to_vec(&agent).unwrap()).unwrap();
    };
    for id in ["b", "c", "d"] {
        if id != "b" {
            store.write_messages(ID, vec![json!({"type":"user","id":id,"text":"Next"})]).await.unwrap();
        }
        let sent = store.handover(ID, "cursor", id, id != "c", None).await.unwrap();
        assert_eq!(sent.carries, id == "b");
        store.note_seen(ID, "cursor", id, id, &heard, None, PromptDelivery::Sent).await.unwrap();
        if id == "c" {
            cut(&["c"], "b");
            store.remove_messages(ID, vec!["c".into()]).await.unwrap();
        }
    }
    cut(&["b","d"], "a");
    store.remove_messages(ID, vec!["b".into(),"d".into()]).await.unwrap();
    let next = store.handover(ID, "cursor", "e", true, None).await.unwrap();
    assert_eq!(next.history.unwrap().matches(&paste).count(), 1);
    cut(&["a"], "done");
    store.remove_messages(ID, vec!["a".into()]).await.unwrap();
    let after = store.handover(ID, "cursor", "f", true, None).await.unwrap();
    assert!(!after.history.unwrap_or_default().contains("A long instruction"));
}

#[tokio::test]
async fn late_receipts_follow_transcript_order_and_drop_deleted_requests() {
    let home = tempfile::tempdir().unwrap();
    let store = conversation(home.path()).await;
    store.write_messages(ID, vec![
        json!({"type":"user","id":"first","text":"Read report","metadata":{"kuvo":{"person":false}}}),
        json!({"type":"user","id":"removed","text":"Discarded"}),
        json!({"type":"user","id":"last","text":"Answer the question"}),
        json!({"type":"user","id":"newer","text":"Intervening turn"}),
    ]).await.unwrap();
    let heard = TurnResult { outcome: Outcome::Succeeded, took_prompt: true, missed: vec![] };
    store.note_seen(ID, "cursor", "newer", "newer", &heard, None, PromptDelivery::Sent).await.unwrap();
    let stopped = TurnResult { outcome: Outcome::Interrupted, took_prompt: false, missed: vec![] };
    for id in ["last", "removed", "first"] {
        store.note_seen(ID, "claude-code", id, id, &stopped, None, PromptDelivery::Unsent).await.unwrap();
    }
    store.remove_messages(ID, vec!["removed".to_owned()]).await.unwrap();
    let after = store.handover(ID, "cursor", "again", false, None).await.unwrap().history.unwrap();
    assert!(!after.contains("Discarded"));
    assert!(after.find("[From Kuvo]\nRead report").unwrap() < after.find("[You]\nAnswer the question").unwrap());
    let saved = read_agent(&home.path().join(ID)).unwrap();
    assert!(!saved["missedPrompts"].as_array().unwrap().contains(&json!("removed")));
}
