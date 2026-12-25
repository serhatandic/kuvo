//! What of a bot's turns is for the person, decided once: for its page as clients read it, a page
//! at a time, and for what asks about its last turn. The rows are a stand-in's, given as the box's
//! store gives them, with the marks in the bot's own words; the engine is the real one.

use std::{sync::{Arc, Mutex}, time::Duration};

use serde_json::{Map, Value, json};

use kuvo_store::bot_turns::{Says, asked_for, last_words, says};
use crate::{AgentCall, AgentSessionRead, AgentSessionRow, AgentSessionSource, Engine, MessageVisitor};

struct Rows {
    bot: bool,
    rows: Mutex<Vec<Value>>,
}

impl Rows {
    fn header(&self, id: &str) -> Map<String, Value> {
        let kuvo = if self.bot { json!({ "bot": "bot_ada" }) } else { json!({}) };
        json!({ "id": id, "time": { "updated": 1 }, "metadata": { "kuvo": kuvo } }).as_object().cloned().unwrap()
    }
    fn at(&self, id: &str) -> usize {
        self.rows.lock().unwrap().iter().position(|row| row["id"] == id).expect("a row of the conversation")
    }
}

impl AgentSessionSource for Rows {
    fn inventory(&self) -> AgentSessionRead<'_> {
        Box::pin(async { Ok(vec![AgentSessionRow { header: self.header(CHAT), running: false }]) })
    }
    fn session<'a>(&'a self, id: &'a str) -> AgentCall<'a, Option<Map<String, Value>>> {
        Box::pin(async move { Ok(Some(self.header(id))) })
    }
    fn visit_messages<'a>(&'a self, _id: &'a str, _quiet: bool, visit: MessageVisitor) -> AgentCall<'a, Option<()>> {
        self.rows.lock().unwrap().iter().cloned().for_each(visit);
        Box::pin(async { Ok(Some(())) })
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
/// What a page shows, a word or two a row: whose words, what they say, a step, an end.
fn shown(page: &[Value]) -> Vec<String> {
    page.iter().map(|row| match row["type"].as_str().unwrap() {
        "user" => format!("in: {}", row["text"].as_str().unwrap()),
        "idle" => format!("end: {}", row["outcome"].as_str().unwrap()),
        "assistant" => {
            let parts = row["content"].as_array().unwrap().iter().filter_map(|part| match part["type"].as_str() {
                Some("text") => part["text"].as_str().filter(|text| !text.is_empty()).map(str::to_owned),
                _ => Some(format!("<{}>", part["name"].as_str().unwrap())),
            });
            parts.collect::<Vec<_>>().join(" ")
        }
        kind => kind.to_owned(),
    }).collect()
}
fn news(kind: &str) -> Value {
    json!({ "type": "user", "text": format!("[Session {kind}] \"Build\" in app (address ses_1): it did."), "metadata": { "kuvo": { "person": false } } })
}
fn owed(mut row: Value, key: &str, value: Value) -> Value {
    row["metadata"]["kuvo"][key] = value;
    row
}

/// What a bot writes in a turn the person didn't start stays out of its chat, and is no news to
/// the dot or the notification, unless it's marked for them.
#[tokio::test]
async fn a_turn_of_its_own_is_quiet() {
    for words in ["The build is **green**.", "[note] The build is green.", "Checked:\n- the login test\n- the search test"] {
        let chat = chat(true, vec![you("Hi"), wrote(&[text("Hello.")]), ended("succeeded"), news("finished"), wrote(&[text("Looking."), shell()]), wrote(&[text(words)]), ended("succeeded")]);
        assert_eq!(shown(&chat.whole().await), ["in: Hi", "Hello.", "end: succeeded"], "{words}");
        assert_eq!((chat.last().await.0, chat.last().await.1), (Says::Quiet, false), "{words}");
    }
    // One you stopped says nothing either.
    let stopped = chat(true, vec![news("finished"), wrote(&[text("Looking at the")]), ended("interrupted")]);
    assert!(stopped.whole().await.is_empty());
}

/// What it marks for them is all of the turn there is, wherever in it that is, and the mark is in
/// none of what they read.
#[tokio::test]
async fn whats_marked_for_the_person_is_all_that_shows() {
    let cases = [
        (vec![wrote(&[text("Looking."), shell()]), wrote(&[text("[for you] The build is red.")])], "The build is red."),
        (vec![wrote(&[text("**[for you]** The build is red."), shell()]), wrote(&[text("Noted it.")])], "The build is red."),
        (vec![wrote(&[text("Noted it.\n\n[for you] The build is red.")])], "The build is red."),
    ];
    for (rows, words) in cases {
        let rows = [vec![news("finished")], rows, vec![ended("succeeded")]].concat();
        let chat = chat(true, rows);
        assert_eq!(shown(&chat.whole().await).iter().map(|row| row.trim()).collect::<Vec<_>>(), [words, "end: succeeded"]);
        assert_eq!(chat.last().await, (Says::Message, false, words.to_owned()));
    }
    let two = chat(true, vec![news("finished"), wrote(&[text("[for you] One."), shell()]), wrote(&[text("[for you] Two.")]), ended("succeeded")]);
    assert_eq!(two.last().await.2, "One.\n\nTwo.");
}

/// An answer they wait for that a restart cuts short says so: nothing else would come.
#[tokio::test]
async fn an_answer_a_restart_cut_short_says_so() {
    let mut cut = ended("interrupted");
    cut["reason"] = json!("restart");
    for (began, says) in [(owed(news("finished"), "answersYou", json!(true)), Says::Message), (news("finished"), Says::Quiet)] {
        let chat = chat(true, vec![began, wrote(&[text("Looking at the")]), cut.clone()]);
        assert_eq!(chat.last().await.0, says);
        assert_eq!(shown(&chat.whole().await).last().map(String::as_str), (says == Says::Message).then_some("end: interrupted"));
    }
}

/// Whoever forgets the mark, nothing that needs the person is lost, and what they'd wait for comes.
#[tokio::test]
async fn what_needs_the_person_shows_without_the_mark() {
    let done = || wrote(&[text("It is done.")]);
    let cases: Vec<(&str, Vec<Value>, &[&str])> = vec![
        ("a question", vec![news("finished"), wrote(&[text("The build is red. Should I revert it?")])], &["The build is red. Should I revert it?"]),
        ("one in the middle", vec![news("finished"), wrote(&[text("**Revert it?**\nIt broke at noon.")])], &["**Revert it?**\nIt broke at noon."]),
        ("one in another script", vec![news("finished"), wrote(&[text("要回滚吗？中午坏了。")])], &["要回滚吗？中午坏了。"]),
        ("one it asked on the way", vec![news("finished"), wrote(&[text("Should I revert it?"), shell()]), done()], &["Should I revert it?"]),
        ("one beside what it marked", vec![news("finished"), wrote(&[text("[for you] It's red."), shell()]), wrote(&[text("Shall I?")])], &["It's red.", "Shall I?"]),
        ("a card, with what it says of it", vec![news("finished"), wrote(&[text("The site needs your code."), tool("mcp__kuvo__browser_ask_code", json!({}))]), done()], &["The site needs your code. <mcp__kuvo__browser_ask_code>"]),
        ("a card for a setting", vec![news("finished"), wrote(&[told("settings_change", "It's for the user to decide: asked them, on a card in this conversation.")]), done()], &["<settings_change>"]),
        ("a question answered since", vec![news("finished"), json!({ "type": "assistant", "content": [text("Which one?")], "metadata": { "kuvo": { "asked": [{ "answer": "m", "line": "Asked you" }] } } }), done()], &["Which one?"]),
        ("a picture it made", vec![news("finished"), wrote(&[tool("generate_image", json!({}))]), done()], &["<generate_image>"]),
        ("a screenshot it shows", vec![news("finished"), wrote(&[tool("kuvo_browser_screenshot", json!({ "show": true }))]), done()], &["<kuvo_browser_screenshot>"]),
        ("a file", vec![news("finished"), wrote(&[tool("kuvo_show_file", json!({ "path": "/tmp/report.pdf" }))]), done()], &["<kuvo_show_file>"]),
        ("a picture", vec![news("finished"), wrote(&[text("![The chart](chart.png)")])], &["![The chart](chart.png)"]),
        ("a changed job", vec![news("finished"), owed(wrote(&[tool("kuvo_set_job", json!({}))]), "toolResults", json!({ "t": { "changed": { "id": "c" } } })), done()], &["<kuvo_set_job>"]),
        ("a wake-up they set", vec![wake(), wrote(&[text("Looking."), shell()]), done()], &["It is done."]),
        ("a late answer", vec![owed(news("finished"), "answersYou", json!(true)), wrote(&[text("Looking."), shell()]), done()], &["It is done."]),
        ("work it started", vec![news("finished"), owed(wrote(&[tool("kuvo_start_session", json!({}))]), "startedSessions", json!({ "t": { "session": "ses_2" } })), done()], &["It is done."]),
        ("a failure it did nothing about", vec![news("failed"), wrote(&[text("Looking."), shell()]), done()], &["It is done."]),
        ("a session's question it left", vec![news("asks"), done()], &["It is done."]),
    ];
    for (why, mut rows, expected) in cases {
        rows.push(ended("succeeded"));
        let chat = chat(true, rows);
        let page = shown(&chat.whole().await);
        let rows: Vec<&str> = page.iter().map(|row| row.trim()).collect();
        assert_eq!(rows, [expected, &["end: succeeded"]].concat(), "{why}");
        assert_eq!(chat.last().await.0, Says::Message, "{why}");
    }
    for (why, rows) in [
        ("a question mark in code", vec![news("finished"), wrote(&[text("Ran `ls *.r?` and\n```\nwhat?\n```\nAll good.")])]),
        ("one in a link", vec![news("finished"), wrote(&[text("Read https://example.org/?q=1 and it's fine.")])]),
        ("one to itself, on the way", vec![news("finished"), wrote(&[text("Why does it fail? I'm looking at the log."), shell()]), done()]),
        ("a wake-up it set for itself", vec![json!({ "type": "user", "text": "[Wake-up] Check", "metadata": { "kuvo": { "person": false, "wake": { "summary": "Check", "for": "bot" } } } }), done()]),
        ("its command's end", vec![json!({ "type": "user", "text": "[Wake-up] Background command ended.", "metadata": { "kuvo": { "person": false, "wake": { "occurrence": "background-command:1" } } } }), done()]),
        ("a wake-up it had nothing to say to", vec![wake(), wrote(&[text("[note] Nothing new.")])]),
        ("an undo it's told of with the report", vec![owed(owed(news("finished"), "withNext", json!(true)), "wake", json!({ "occurrence": "undone:prp_a" })), done()]),
        ("a failure it saw to", vec![news("failed"), wrote(&[tool("kuvo_send_message", json!({}))]), done()]),
    ] {
        let chat = chat(true, [rows, vec![ended("succeeded")]].concat());
        assert_eq!(chat.last().await.0, Says::Quiet, "{why}");
        assert!(chat.whole().await.is_empty(), "{why}");
    }
    // A failure stays with its reason, and nothing of what came before it.
    let failed = chat(true, vec![news("finished"), wrote(&[text("Looking."), shell()]), json!({ "type": "assistant", "content": [text("Now the")], "error": { "message": "Overloaded" } }), ended("failed")]);
    assert_eq!(shown(&failed.whole().await), ["", "end: failed"]);
    assert_eq!(failed.last().await.0, Says::Message);
    // A message to a session that its box refused did nothing about its failure.
    let refused = owed(wrote(&[tool("kuvo_send_message", json!({}))]), "sendResults", json!({ "t": { "outcome": "refused" } }));
    assert_eq!(chat(true, vec![news("failed"), refused, done(), ended("succeeded")]).last().await.0, Says::Message);
}

/// In what the person wrote in, all it says shows, but what else came to the bot; what it did
/// before they wrote stays its own.
#[tokio::test]
async fn what_the_person_wrote_in_is_theirs_from_there() {
    let chat = chat(true, vec![
        news("finished"), wrote(&[text("Looking at the build."), shell()]), you("Hurry"), news("finished"),
        wrote(&[text("On it.")]), ended("succeeded"),
    ]);
    assert_eq!(shown(&chat.whole().await), ["in: Hurry", "On it.", "end: succeeded"]);
    assert_eq!(chat.last().await, (Says::Message, true, "On it.".to_owned()));
    let result = json!({ "type": "user", "text": "[Group Chat] Its result", "metadata": { "kuvo": { "person": false, "groupResult": { "result": "r" } } } });
    let asked = self::chat(true, vec![result, wrote(&[text("They agreed.")]), ended("succeeded")]);
    assert_eq!(shown(&asked.whole().await), ["They agreed.", "end: succeeded"]);
    assert_eq!(asked.last().await, (Says::Message, true, "They agreed.".to_owned()));
}

/// That the bot summarized by itself shows nowhere in its chat, whoever began the turn; a summary the
/// person asked for does.
#[tokio::test]
async fn only_a_summary_the_person_asked_for_shows() {
    let summary = |reason: &str, status: &str| json!({ "type": "compaction", "reason": reason, "status": status });
    for status in ["running", "completed", "failed"] {
        let long = chat(true, vec![
            you("Build it"), wrote(&[shell()]), summary("auto", status), wrote(&[text("Built.")]), ended("succeeded"),
            wake(), summary("auto", status), wrote(&[text("[for you] It broke.")]), ended("succeeded"),
        ]);
        assert!(!shown(&long.whole().await).contains(&"compaction".to_owned()), "{status}: {:?}", shown(&long.whole().await));
        let working = chat(true, vec![you("Build it"), wrote(&[shell()]), summary("auto", status)]);
        assert!(!shown(&working.whole().await).contains(&"compaction".to_owned()), "{status}, while it works");
        let asked = chat(true, vec![you("Build it"), wrote(&[text("Built.")]), ended("succeeded"), summary("manual", status), ended("succeeded")]);
        assert!(shown(&asked.whole().await).contains(&"compaction".to_owned()), "{status}: asked for");
    }
    // (A session's conversation says it, as before.)
    let session = chat(false, vec![you("Build it"), summary("auto", "completed"), wrote(&[text("Built.")]), ended("succeeded")]);
    assert!(shown(&session.whole().await).contains(&"compaction".to_owned()));
}

/// A turn that went on after a usage limit is still the one you asked for; one of the bot's own
/// that did is still its own.
#[tokio::test]
async fn a_turn_that_went_on_after_a_limit_is_the_same_one() {
    let on = || json!({ "type": "user", "text": "Go on", "metadata": { "kuvo": { "goesOn": true, "person": false } } });
    for (began, said) in [(you("Look at the build"), Says::Message), (news("finished"), Says::Quiet)] {
        let chat = chat(true, vec![
            ended("succeeded"), began, wrote(&[shell()]), ended("failed"), on(), wrote(&[text("Done.")]), ended("succeeded"),
        ]);
        assert_eq!(chat.last().await.0, said);
        for (from, to) in [(4, 7), (1, 4), (1, 7)] {
            assert_eq!(chat.page(from, to).await.is_empty(), said == Says::Quiet, "{from}..{to}");
        }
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
/// began it would; once you wrote there, only what follows that is on it, as yours.
#[tokio::test]
async fn a_page_cut_in_a_group_chats_turn_names_it() {
    let turn = json!({ "groupChat": { "host": "k", "id": "group_chat_1" }, "name": "Launch", "kind": "speak" });
    let grant = json!({ "type": "user", "text": "[Group Chat] Answer", "metadata": { "kuvo": { "groupChatGrant": { "prompt": "p" }, "groupTurn": turn, "person": false } } });
    let mut rows = vec![ended("succeeded"), grant];
    rows.extend((0..30).map(|_| wrote(&[shell()])));
    let yours = [rows.clone(), vec![you("What's this?"), wrote(&[shell()]), wrote(&[text("The launch.")]), ended("succeeded")]].concat();
    rows.push(ended("succeeded"));
    let all = rows.len();
    let group = chat(true, rows);
    let named = |row: &Value| row["metadata"]["kuvo"]["groupTurn"].clone();
    assert_eq!(named(&group.page(20, all).await[0]), turn);
    assert_eq!(named(&group.page(20, 24).await[0]), turn, "while it runs");
    assert_eq!(named(&group.page(1, all).await[1]), Value::Null, "what began it is there");
    let page = chat(true, yours.clone()).page(20, yours.len()).await;
    assert_eq!((page[0]["text"].as_str(), named(&page[0])), (Some("What's this?"), Value::Null));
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
    assert_eq!(chat.last().await.0, Says::Private);
}

/// Everything a bot says in a turn of the person's stays where it was said, short or long, on its way
/// or at its end: while it works, once it's over, after a restart, and wherever a page of it is cut
/// (which is how their other computers read it).
#[tokio::test]
async fn every_word_of_a_turn_of_theirs_stays() {
    let rows = vec![
        you("I won't be seeing these with the new version, right?"),
        wrote(&[text("I'm drawing it."), shell()]),
        wrote(&[tool("show_file", json!({ "path": "/a.png" }))]),
        wrote(&[text("The verdict is in: yes."), shell()]),
        news("finished"),
        wrote(&[text("Everything checks out, so it goes out now."), shell()]),
        wrote(&[shell()]),
        wrote(&[text("The first pictures exist."), text("I'm looking at them."), shell()]),
        you("And the tests?"),
        wrote(&[text("They run now."), shell()]),
        wrote(&[text("Right, none of those lines come back."), shell()]),
        ended("succeeded"),
    ];
    let said = [
        "in: I won't be seeing these with the new version, right?",
        "I'm drawing it. <shell>",
        "<show_file>",
        "The verdict is in: yes. <shell>",
        "Everything checks out, so it goes out now. <shell>",
        "<shell>",
        "The first pictures exist. I'm looking at them. <shell>",
        "in: And the tests?",
        "They run now. <shell>",
        "Right, none of those lines come back. <shell>",
        "end: succeeded",
    ];
    let running = chat(true, rows[..rows.len() - 1].to_vec());
    assert_eq!(shown(&running.whole().await), said[..said.len() - 1]);
    let mut over = chat(true, rows.clone());
    let page = over.whole().await;
    assert_eq!(shown(&page), said);
    assert!(page.iter().all(|row| row["metadata"]["kuvo"]["folded"].is_null()), "nor does an app from before hide any");
    for cut in 1..rows.len() {
        assert_eq!(shown(&[over.page(0, cut).await, over.page(cut, rows.len()).await].concat()), said, "cut at {cut}");
    }
    let again = tempfile::tempdir().unwrap();
    over.engine = Engine::new(again.path().to_owned(), Default::default()).unwrap().with_agent_sessions(over.source.clone());
    assert_eq!(shown(&over.whole().await), said, "started again");
    // A coding session's words are its own, a bot's marks too.
    let theirs = chat(false, vec![news("finished"), wrote(&[text("Looking."), shell()]), wrote(&[text("[for you] Done.")]), ended("succeeded")]);
    let page = theirs.whole().await;
    assert_eq!((page.len(), &page[2]["content"][0]["text"]), (4, &json!("[for you] Done.")));
}

/// A page cut anywhere shows what the whole of it would, however far off a turn began or ends.
#[tokio::test]
async fn a_cut_page_shows_what_the_whole_does() {
    for (began, last) in [(you("Check the build"), "Done."), (news("finished"), "Done."), (news("finished"), "[for you] Done.")] {
        let mut rows = vec![ended("succeeded"), began, wrote(&[text("Looking."), shell()])];
        rows.extend((0..150).map(|_| wrote(&[shell()])));
        rows.extend([wrote(&[text(last)]), ended("succeeded"), you("Thanks"), wrote(&[text("Any time.")]), ended("succeeded")]);
        let all = rows.len();
        let chat = chat(true, rows);
        let whole = chat.whole().await;
        for cut in [1, 2, 3, 5, 80, all - 5, all - 4, all - 3, all - 1] {
            let cut_page = [chat.page(0, cut).await, chat.page(cut, all).await].concat();
            assert_eq!(shown(&cut_page), shown(&whole), "{last} cut at {cut}");
        }
    }
}

/// While it works, what a turn of its own does stays out until some of it is for the person; what
/// they wrote in comes as it's written.
#[tokio::test]
async fn a_running_turn_shows_once_its_for_the_person() {
    let chat = chat(true, vec![ended("succeeded"), news("finished"), wrote(&[text("Looking."), shell()]), wrote(&[text("Green so far."), shell()])]);
    let quiet = chat.engine.live_turn(CHAT).await.unwrap().unwrap();
    assert!(!quiet.theirs);
    assert_eq!(shown(&chat.whole().await), ["end: succeeded"]);
    let add = |mut row: Value| {
        let mut rows = chat.source.rows.lock().unwrap();
        row["id"] = json!(format!("m{:03}", rows.len()));
        row["time"] = json!({ "created": 9, "completed": row["time"]["open"].is_null().then_some(9) });
        rows.push(row);
    };
    add(json!({ "type": "assistant", "time": { "open": true }, "content": [text("[for you] It's r")] }));
    assert_eq!(chat.engine.live_turn(CHAT).await.unwrap().unwrap(), quiet, "it's still writing it");
    chat.source.rows.lock().unwrap().pop();
    add(wrote(&[text("[for you] It's red."), shell()]));
    let marked = chat.engine.live_turn(CHAT).await.unwrap().unwrap();
    assert!(!marked.theirs && marked != quiet);
    assert_eq!(shown(&chat.whole().await), ["end: succeeded", "It's red."]);
    add(wrote(&[shell()]));
    assert_eq!(chat.engine.live_turn(CHAT).await.unwrap().unwrap(), marked);
    add(you("Why?"));
    assert!(chat.engine.live_turn(CHAT).await.unwrap().unwrap().theirs);
    assert_eq!(self::chat(false, vec![you("Hi")]).engine.live_turn(CHAT).await, Ok(None));
}

/// While it works half a mark isn't shown, and what it said before stays.
#[tokio::test]
async fn a_running_turn_shows_no_half_mark() {
    let chat = chat(true, vec![you("Look at it"), wrote(&[text("Looking at the build."), shell()]), wrote(&[text("[fo")])]);
    chat.source.rows.lock().unwrap()[2]["time"] = json!({ "created": 3 });
    assert_eq!(shown(&chat.whole().await), ["in: Look at it", "Looking at the build. <shell>", ""]);
}

/// A hit in what the chat doesn't show would lead nowhere.
#[tokio::test]
async fn a_search_finds_what_the_chat_shows_and_nothing_else() {
    let on = json!({ "type": "user", "text": "Go on, cuckoo", "metadata": { "kuvo": { "goesOn": true, "person": false } } });
    let step = |file: &str| tool("shell", json!({ "command": format!("make {file}") }));
    let rows = vec![
        you("Look at the walrus"), wrote(&[text("Its heron is fine."), step("badger")]), wrote(&[text("Done, says the egret.")]), ended("succeeded"),
        wake(), wrote(&[text("An otter, to myself."), step("weasel")]), wrote(&[text("[for you] The plover broke.")]), ended("succeeded"),
        wake(), wrote(&[text("[note] All lynx."), step("ferret")]), ended("succeeded"),
        // Told of the whole turn only: yours, from before the limit.
        you("Fix the gannet"), wrote(&[text("Fixing the ibis."), step("polecat")]), ended("failed"),
        on, wrote(&[step("mink")]), wrote(&[text("The marten is fixed.")]), ended("succeeded"),
        // Its own, still running.
        wake(), wrote(&[text("A stoat, to myself."), step("sable")]),
    ];
    let chat = chat(true, rows);
    let page = shown(&chat.whole().await).join("\n");
    let mut found = Vec::new();
    for word in "walrus heron badger egret otter weasel plover lynx ferret gannet ibis polecat cuckoo mink marten stoat sable build".split(' ') {
        // (One search reads for a second at most and says when that wasn't all: it's asked again
        // until it was, as the app does. A busy computer takes longer.)
        let search = tokio::time::timeout(Duration::from_secs(60), async {
            loop {
                let search = chat.engine.search_conversations(word, 20).await.unwrap_or_else(|_| panic!("{word}"));
                if !search.incomplete { break search; }
            }
        }).await.unwrap_or_else(|_| panic!("the search for {word} never read the whole conversation"));
        assert_eq!(!search.results.is_empty(), page.contains(word), "{word} in\n{page}");
        found.extend(search.results.first().map(|_| word));
    }
    assert_eq!(found, ["walrus", "heron", "egret", "plover", "gannet", "ibis", "marten"]);
}
