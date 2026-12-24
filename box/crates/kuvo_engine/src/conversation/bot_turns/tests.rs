//! What a bot's turns are to the person, decided once: said to its page as clients read it, a page
//! at a time, and to what asks about its last turn. The rows are a stand-in's, given as the box's
//! store gives them, with the mark in the bot's own words; the engine is the real one.

use std::sync::{Arc, Mutex};

use serde_json::{Map, Value, json};

use kuvo_store::bot_turns::{Says, asked_for, last_words, says};
use crate::{GroupPost, AgentCall, AgentSessionRead, AgentSessionSource, Engine};

struct Rows {
    bot: bool,
    rows: Mutex<Vec<Value>>,
}

impl Rows {
    fn at(&self, id: &str) -> usize {
        self.rows.lock().unwrap().iter().position(|row| row["id"] == id).expect("a row of the conversation")
    }
}

impl AgentSessionSource for Rows {
    fn inventory(&self) -> AgentSessionRead<'_> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn session<'a>(&'a self, id: &'a str) -> AgentCall<'a, Option<Map<String, Value>>> {
        let kuvo = if self.bot { json!({ "bot": "bot_ada" }) } else { json!({}) };
        Box::pin(async move { Ok(json!({ "id": id, "metadata": { "kuvo": kuvo } }).as_object().cloned()) })
    }
    fn recent<'a>(&'a self, _id: &'a str, limit: u32) -> AgentCall<'a, Vec<Value>> {
        Box::pin(async move { Ok(self.rows.lock().unwrap().iter().rev().take(limit as usize).cloned().collect()) })
    }
    fn before<'a>(&'a self, _id: &'a str, message: &'a str, limit: u32) -> AgentCall<'a, Option<Vec<Value>>> {
        let at = self.at(message);
        Box::pin(async move { Ok(Some(self.rows.lock().unwrap()[..at].iter().rev().take(limit as usize).cloned().collect())) })
    }
    fn after<'a>(&'a self, _id: &'a str, message: &'a str, limit: u32) -> AgentCall<'a, Vec<Value>> {
        let at = self.at(message);
        Box::pin(async move { Ok(self.rows.lock().unwrap()[at + 1..].iter().take(limit as usize).cloned().collect()) })
    }
}

/// A conversation told in short: each entry a row, its id and time its place.
struct Chat {
    _home: tempfile::TempDir,
    engine: Engine,
    source: Arc<Rows>,
}

const CHAT: &str = "ses_bot";

fn chat(bot: bool, rows: Vec<Value>) -> Chat {
    let home = tempfile::tempdir().unwrap();
    let rows = rows.into_iter().enumerate().map(|(n, mut row)| {
        row["id"] = json!(format!("m{n:03}"));
        row["time"] = json!({ "created": n + 1, "completed": n + 1 });
        row
    });
    let source = Arc::new(Rows { bot, rows: Mutex::new(rows.collect()) });
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(source.clone());
    Chat { _home: home, engine, source }
}

impl Chat {
    /// The page of rows `from..to`, as a client reads it (newest first), told oldest first.
    async fn page(&self, from: usize, to: usize) -> Vec<Value> {
        let rows: Vec<Value> = self.source.rows.lock().unwrap()[from..to].iter().rev().cloned().collect();
        let mut page = self.engine.shown_page(CHAT, rows).await;
        page.reverse();
        page
    }

    async fn whole(&self) -> Vec<Value> {
        let all = self.source.rows.lock().unwrap().len();
        self.page(0, all).await
    }

    /// The same turn as the notification and the dot see it: the latest that ended.
    async fn last(&self) -> (Says, bool, String) {
        let rows = self.engine.bot_engine().unwrap().agent_recent(CHAT, 400).await.unwrap();
        let end = rows.iter().position(|row| row["type"] == "idle").expect("a turn's end");
        (says(&rows, end, true), asked_for(&rows, end), last_words(&rows, end))
    }
}

fn you(text: &str) -> Value {
    json!({ "type": "user", "text": text, "metadata": { "kuvo": { "person": true } } })
}
fn wake() -> Value {
    json!({ "type": "user", "text": "[Wake-up] Check the build", "metadata": { "kuvo": { "person": false, "wake": { "summary": "Check the build" } } } })
}
fn wrote(parts: &[Value]) -> Value {
    json!({ "type": "assistant", "content": parts })
}
fn text(words: &str) -> Value {
    json!({ "type": "text", "text": words })
}
fn tool(name: &str, input: Value) -> Value {
    json!({ "type": "tool", "id": "t", "name": name, "state": { "status": "completed", "input": input } })
}
fn told(name: &str, words: &str) -> Value {
    let mut tool = tool(name, json!({}));
    tool["state"]["content"] = json!([text(words)]);
    tool
}
fn shell() -> Value {
    tool("shell", json!({ "command": "make" }))
}
fn ended(outcome: &str) -> Value {
    json!({ "type": "idle", "outcome": outcome })
}
fn quiet(row: &Value) -> Option<&str> {
    row["metadata"]["kuvo"]["quiet"]["line"].as_str()
}
fn folded(row: &Value) -> Value {
    row["metadata"]["kuvo"]["folded"].clone()
}

/// A note is one quiet line on its page, and no news to the dot or the notification; the mark is
/// in none of what they read.
#[tokio::test]
async fn a_note_is_one_quiet_line_everywhere() {
    for note in ["[note] The build is **green**.", "[note]\n\nThe build is green.", "**[note]** The build is green."] {
        let chat = chat(true, vec![wake(), wrote(&[shell()]), wrote(&[text(note)]), ended("succeeded")]);
        let page = chat.whole().await;
        assert_eq!(quiet(&page[3]), Some("The build is green."), "{note}");
        assert!(!serde_json::to_string(&page).unwrap().contains("[note]"), "{note}");
        let (says, asked, words) = chat.last().await;
        assert_eq!((says, asked), (Says::Quiet, false), "{note}");
        assert!(!words.contains("note]"), "{words}");
    }
    // (One with nothing said is as quiet: the line is what it was about.)
    let chat = chat(true, vec![wake(), wrote(&[shell()]), ended("succeeded")]);
    assert_eq!(quiet(&chat.whole().await[2]), Some("Check the build"));
}

/// Forgetting the mark makes a message: it's never lost.
#[tokio::test]
async fn a_bot_that_forgets_the_mark_wrote_a_message() {
    let chat = chat(true, vec![wake(), wrote(&[shell()]), wrote(&[text("The build is green.")]), ended("succeeded")]);
    assert_eq!(quiet(&chat.whole().await[3]), None);
    assert_eq!(chat.last().await, (Says::Message, false, "The build is green.".to_owned()));
}

/// A marked note is a message all the same where the person wrote, or it holds more than a note.
#[tokio::test]
async fn a_note_that_holds_more_is_a_message() {
    let note = || wrote(&[text("[note] Done.")]);
    let cases: Vec<(&str, Vec<Value>)> = vec![
        ("you wrote", vec![you("Look at the build"), note(), ended("succeeded")]),
        ("you wrote as it worked", vec![wake(), wrote(&[shell()]), you("Hurry"), note(), ended("succeeded")]),
        ("a question", vec![wake(), wrote(&[text("[note] The build is red. Should I revert it?")]), ended("succeeded")]),
        ("a bold question", vec![wake(), wrote(&[text("[note] **Revert it?**\nIt broke at noon.")]), ended("succeeded")]),
        ("a card", vec![wake(), wrote(&[tool("mcp__kuvo__browser_ask_code", json!({}))]), note(), ended("succeeded")]),
        ("a question card", vec![wake(), wrote(&[tool("question", json!({}))]), note(), ended("succeeded")]),
        ("a card for a setting", vec![wake(), wrote(&[told("settings_change", "It's for the user to decide: asked them, on a card in this conversation.")]), note(), ended("succeeded")]),
        ("a card for a move", vec![wake(), wrote(&[told("move_session", "Moving it is for the user to decide: asked them, on a card in this conversation.")]), note(), ended("succeeded")]),
        ("a card for a report", vec![wake(), wrote(&[told("report_problem", "Sending it is for the user to decide: showed them the report, on a card in this conversation.")]), note(), ended("succeeded")]),
        ("a card for a limit", vec![wake(), wrote(&[tool("use_limit_reset", json!({ "account": "a" }))]), note(), ended("succeeded")]),
        ("a question answered since", vec![wake(), json!({ "type": "assistant", "content": [text("[note] Done.")], "metadata": { "kuvo": { "asked": [{ "answer": "m", "line": "Asked you" }] } } }), ended("succeeded")]),
        ("a picture it made", vec![wake(), wrote(&[tool("generate_image", json!({}))]), note(), ended("succeeded")]),
        ("a screenshot it shows", vec![wake(), wrote(&[tool("kuvo_browser_screenshot", json!({ "show": true }))]), note(), ended("succeeded")]),
        ("a question without a space after it", vec![wake(), wrote(&[text("[note] 要回滚吗？中午坏了。")]), ended("succeeded")]),
        ("a loud question", vec![wake(), wrote(&[text("[note] It's red (revert it?). Or not.")]), ended("succeeded")]),
        ("a file", vec![wake(), wrote(&[tool("kuvo_show_file", json!({ "path": "/tmp/report.pdf" }))]), note(), ended("succeeded")]),
        ("a picture", vec![wake(), wrote(&[text("[note] ![The chart](chart.png)")]), ended("succeeded")]),
        ("it failed", vec![wake(), note(), ended("failed")]),
        ("what you asked a group chat", vec![
            json!({ "type": "user", "text": "[Group Chat] Its result", "metadata": { "kuvo": { "person": false, "groupResult": { "result": "r" }, "note": { "from": "Group Chat", "line": "Launch" } } } }),
            note(), ended("succeeded"),
        ]),
    ];
    for (why, rows) in cases {
        let end = rows.len() - 1;
        let chat = chat(true, rows);
        assert_eq!(quiet(&chat.whole().await[end]), None, "{why}");
        assert_eq!(chat.last().await.0, Says::Message, "{why}");
    }
    for (why, words) in [
        ("a question mark in code", "[note] Ran `ls *.r?` and\n```\nwhat?\n```\nAll good."),
        ("one in a link", "[note] Read https://example.org/?q=1 and it's fine."),
    ] {
        let chat = chat(true, vec![wake(), wrote(&[text(words)]), ended("succeeded")]);
        assert_eq!(chat.last().await.0, Says::Quiet, "{why}");
    }
}

/// A note after something it said that's more than one doesn't make that quiet: the turn is a
/// message, and that's what it tells.
#[tokio::test]
async fn a_note_after_a_report_hides_nothing() {
    let report = "The build is red:\n- the login test\n- the search test";
    for (said, words) in [(report, report), ("It broke at noon. Should I revert it?", "It broke at noon. Should I revert it?")] {
        let chat = chat(true, vec![wake(), wrote(&[shell()]), wrote(&[text(said), shell()]), wrote(&[text("[note] Memory updated.")]), ended("succeeded")]);
        assert_eq!(chat.last().await, (Says::Message, false, words.to_owned()));
        assert_eq!(quiet(&chat.whole().await[4]), None);
    }
    // What it says to itself on the way is no report; nor is one that's a note itself.
    for said in ["Why does it fail? I'm looking at the log.", "[note] Checked:\n- the login test\n- the search test"] {
        let chat = chat(true, vec![wake(), wrote(&[text(said), shell()]), wrote(&[text("[note] All good.")]), ended("succeeded")]);
        assert_eq!(chat.last().await.0, Says::Quiet, "{said}");
        assert_eq!(quiet(&chat.whole().await[3]), Some("All good."));
    }
}

/// A turn that went on after a usage limit is still the one you asked for; one of the bot's own
/// that did is still its own.
#[tokio::test]
async fn a_turn_that_went_on_after_a_limit_is_the_same_one() {
    let on = || json!({ "type": "user", "text": "Go on", "metadata": { "kuvo": { "goesOn": true, "person": false } } });
    for (began, said) in [(you("Look at the build"), Says::Message), (wake(), Says::Quiet)] {
        let chat = chat(true, vec![
            ended("succeeded"), began, wrote(&[shell()]), ended("failed"), on(), wrote(&[text("[note] Done.")]), ended("succeeded"),
        ]);
        assert_eq!(chat.last().await.0, said);
        assert_eq!(quiet(&chat.page(4, 7).await[2]).is_some(), said == Says::Quiet);
    }
}

/// A group chat's turn in the bot's own chat is the group's, unless you wrote in it.
#[tokio::test]
async fn a_group_chats_turn_is_the_groups() {
    let grant = || json!({ "type": "user", "text": "[Group Chat] Answer", "metadata": { "kuvo": { "groupChatGrant": { "prompt": "p" }, "person": false } } });
    let said = || wrote(&[text("Posted it.")]);
    assert_eq!(chat(true, vec![grant(), said(), ended("succeeded")]).last().await.0, Says::Private);
    assert_eq!(chat(true, vec![grant(), wrote(&[shell()]), you("What's this?"), said(), ended("succeeded")]).last().await.0, Says::Message);
    assert_eq!(chat(true, vec![grant(), said(), ended("failed")]).last().await.0, Says::Message);
}

/// A page that starts in the middle of a group chat's turn says whose it is, as the message that
/// began it would; what it does once you wrote there is yours.
#[tokio::test]
async fn a_page_cut_in_a_group_chats_turn_names_it() {
    let turn = json!({ "groupChat": { "host": "k", "id": "group_chat_1" }, "name": "Launch", "kind": "speak" });
    let grant = json!({ "type": "user", "text": "[Group Chat] Answer", "metadata": { "kuvo": { "groupChatGrant": { "prompt": "p" }, "groupTurn": turn, "person": false } } });
    let mut rows = vec![ended("succeeded"), grant];
    rows.extend((0..30).map(|_| wrote(&[shell()])));
    rows.extend([you("What's this?"), wrote(&[shell()]), wrote(&[text("The launch.")]), ended("succeeded")]);
    let all = rows.len();
    let chat = chat(true, rows);
    let named = |row: &Value| row["metadata"]["kuvo"]["groupTurn"].clone();
    assert_eq!(named(&chat.page(20, all).await[0]), turn);
    assert_eq!(named(&chat.page(20, 24).await[0]), turn, "while it runs");
    assert_eq!(named(&chat.page(all - 3, all).await[0]), Value::Null);
    assert_eq!(named(&chat.page(1, all).await[1]), Value::Null, "what began it is there");
}

/// One that went on after a usage limit is the group chat's still: what has it go on names it.
#[tokio::test]
async fn a_group_chats_turn_that_went_on_after_a_limit_names_it() {
    let posted = json!([{ "groupChat": { "host": "k", "id": "group_chat_1" }, "sequence": 4 }]);
    let turn = json!({ "groupChat": { "host": "k", "id": "group_chat_1" }, "name": "Launch", "kind": "speak" });
    let grant = json!({ "type": "user", "text": "[Group Chat] Answer", "metadata": { "kuvo": { "groupChatGrant": { "prompt": "p" }, "groupTurn": turn, "groupChatPosted": posted, "person": false } } });
    let on = json!({ "type": "user", "text": "Go on", "metadata": { "kuvo": { "goesOn": true, "person": false } } });
    let chat = chat(true, vec![ended("succeeded"), grant, wrote(&[shell()]), ended("failed"), on, wrote(&[shell()]), ended("succeeded")]);
    for from in [0, 4] {
        assert_eq!(chat.page(from, 7).await[4 - from]["metadata"]["kuvo"]["groupTurn"], turn, "from {from}");
    }
    let steps = chat.engine.group_steps(CHAT, "group_chat_1", &GroupPost::Message(4)).await.unwrap().unwrap();
    assert_eq!(steps.len(), 2, "from before it and after");
    assert_eq!(chat.last().await.0, Says::Private);
}

/// The steps behind one of its messages in a group chat are those of the turn that posted it.
#[tokio::test]
async fn a_message_in_a_group_chat_has_the_steps_of_its_turn() {
    let turn = |sequence: u64| json!({ "type": "user", "text": "[Group Chat] Answer", "metadata": { "kuvo": {
        "groupTurn": { "groupChat": { "host": "k", "id": "group_chat_1" }, "name": "Launch", "kind": "speak" }, "person": false,
        "groupChatPosted": [{ "groupChat": { "host": "k", "id": "group_chat_1" }, "sequence": sequence }, { "groupChat": { "host": "k", "id": "group_chat_1" }, "result": format!("result_{sequence}") }] } } });
    let mut rows = vec![turn(4), wrote(&[shell()]), wrote(&[text("I answered.")]), ended("succeeded")];
    rows.extend((0..260).flat_map(|_| [wake(), wrote(&[text("[note] Nothing new.")]), ended("succeeded")]));
    rows.extend([turn(9), wrote(&[shell()]), you("What's this?"), wrote(&[text("The launch.")]), ended("succeeded")]);
    let chat = chat(true, rows);
    let ids = async |group: &str, sequence: u64| {
        let steps = chat.engine.group_steps(CHAT, group, &GroupPost::Message(sequence)).await.unwrap()?;
        assert!(steps.iter().all(|row| row["metadata"]["kuvo"]["groupTurn"].is_null()), "a client would leave them out");
        Some(steps.iter().map(|row| row["id"].as_str().unwrap().to_owned()).collect::<Vec<_>>())
    };
    assert_eq!(ids("group_chat_1", 4).await.unwrap(), ["m002", "m001"], "far back");
    assert_eq!(ids("group_chat_1", 9).await.unwrap(), ["m785"], "until the person wrote");
    assert_eq!(chat.engine.group_steps(CHAT, "group_chat_1", &GroupPost::Result("result_9".into())).await.unwrap().unwrap().len(), 1);
    assert_eq!(ids("group_chat_1", 5).await, None);
    assert_eq!(ids("group_chat_2", 4).await, None);
}

/// What it says along the way goes with its steps, unless it's long or built of more than a
/// sentence or two; its last message always stays, whatever it does after it.
#[tokio::test]
async fn words_along_the_way_go_with_the_steps() {
    let long = "The relay drops the first message after a wake-up. ".repeat(7);
    let rows = vec![
        you("Fix the relay"),
        wrote(&[text("Let me look at the relay."), shell()]),
        wrote(&[text(&long), shell()]),
        wrote(&[text("Two things are wrong:\n- the timer\n- the retry"), shell()]),
        wrote(&[text("First this.\n\nThen that."), shell()]),
        wrote(&[text("| a | b |\n|---|---|\n| 1 | 2 |"), shell()]),
        wrote(&[text("Now the tests, in\ntwo lines."), shell()]),
        wrote(&[text("Fixed.")]),
        wrote(&[text("It holds now."), shell()]),
        ended("succeeded"),
    ];
    let mine = chat(true, rows.clone());
    let page = mine.whole().await;
    let gone: Vec<Value> = page.iter().map(folded).collect();
    let (stays, goes) = (Value::Null, json!([0]));
    assert_eq!(gone, [&stays, &goes, &stays, &stays, &stays, &stays, &goes, &stays, &stays, &stays].map(Clone::clone));
    // A page that ends before the turn does says the same, wherever it's cut.
    for cut in 2..rows.len() {
        let (older, newer) = (mine.page(0, cut).await, mine.page(cut, rows.len()).await);
        let cut_gone: Vec<Value> = older.iter().chain(&newer).map(folded).collect();
        assert_eq!(cut_gone, gone, "cut at {cut}");
    }
    // A coding session's words are its own, its mark too.
    let theirs = chat(false, vec![wake(), wrote(&[text("Looking."), shell()]), wrote(&[text("[note] Done.")]), ended("succeeded")]);
    let page = theirs.whole().await;
    assert_eq!((folded(&page[1]), quiet(&page[3])), (Value::Null, None));
    assert_eq!(page[2]["content"][0]["text"], "[note] Done.");
}

/// The first words after a message you wrote as it worked stay under it, whatever it writes later.
#[tokio::test]
async fn its_first_words_after_yours_stay() {
    let rows = vec![
        wake(),
        wrote(&[text("Looking at the build."), shell()]),
        you("Did you forget the relay?"),
        wrote(&[shell()]),
        wrote(&[text("No, the relay is next."), shell()]),
        wrote(&[text("On it."), shell()]),
        wrote(&[text("The build is done.")]),
        you("And the relay?"),
        wrote(&[text("Done too.")]),
        ended("succeeded"),
    ];
    let chat = chat(true, rows.clone());
    let gone: Vec<Value> = chat.whole().await.iter().map(folded).collect();
    assert_eq!(gone[1], json!([0]));
    assert_eq!(gone[4], Value::Null, "the answer stays");
    assert_eq!(gone[5], json!([0]));
    assert_eq!(gone[6], Value::Null, "what you wrote back to stays over it");
    // (On a page that starts with your message too, where only what's before it says it was mid-work.)
    let cut: Vec<Value> = chat.page(2, 10).await.iter().map(folded).collect();
    assert_eq!(cut, gone[2..]);
}

/// A page cut inside a turn says what the whole of it is, however far back you wrote.
#[tokio::test]
async fn a_cut_page_knows_who_began_its_turn() {
    for (began, quiet_line) in [(you("Check the build"), None), (wake(), Some("Done."))] {
        let mut rows = vec![ended("succeeded"), began];
        rows.extend((0..150).map(|_| wrote(&[shell()])));
        rows.extend([wrote(&[text("[note] Done.")]), ended("succeeded")]);
        let all = rows.len();
        let chat = chat(true, rows);
        assert_eq!(quiet(&chat.page(all - 5, all).await[4]), quiet_line);
    }
}

/// While it works, the words before its next message fold as that one starts, and half a mark
/// isn't shown.
#[tokio::test]
async fn a_running_turn_shows_its_last_words_only() {
    let chat = chat(true, vec![wake(), wrote(&[text("Looking at the build."), shell()]), wrote(&[shell()]), wrote(&[text("[no")])]);
    chat.source.rows.lock().unwrap()[3]["time"] = json!({ "created": 4 });
    let live = chat.engine.live_folded(CHAT, "m003").await;
    assert_eq!(live, Some(json!({ "m001": [0] })));
    let page = chat.whole().await;
    assert_eq!(folded(&page[1]), Value::Null, "the last words that can be read stay");
    assert_eq!(page[3]["content"][0]["text"], "");
}
