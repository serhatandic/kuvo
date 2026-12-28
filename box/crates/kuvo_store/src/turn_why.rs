//! Why a bot works in a turn the person didn't start, in a few words: "Working for Mira", "Woken by
//! “Morning numbers”". Its chat and its row say it while the turn runs (`bot_turns` says which turns
//! those are). Told by what Kuvo wrote into the conversation, so it's the same for every agent.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use crate::message_origin::{BACKGROUND_COMMAND, STUCK_COMMAND, goes_on};

/// What's said where nothing better is known.
pub const BY_ITSELF: &str = "Working on its own";
/// The longest name or title in it, in characters: it goes to every computer.
const NAME_MOST: usize = 60;

/// Why the turn of `rows` (oldest first) runs: what it began with. What comes while it runs
/// changes nothing, and what only goes with the next message (`withNext`) began nothing.
pub fn why(rows: &[&Value]) -> String {
    rows.iter()
        .filter(|row| matches!(row["type"].as_str(), Some("user" | "synthetic")) && row["delivery"] != "queue")
        .filter(|row| {
            let kuvo = &row["metadata"]["kuvo"];
            kuvo["withNext"] != true && kuvo["notice"] != true
        })
        .find_map(|row| of(row))
        .unwrap_or_else(|| BY_ITSELF.to_owned())
}

/// What one message has a bot do; none for one that doesn't say.
fn of(row: &Value) -> Option<String> {
    let text = row["text"].as_str().unwrap_or_default();
    let kuvo = &row["metadata"]["kuvo"];
    let wake = &kuvo["wake"];
    if kuvo["groupChatTask"].is_string() {
        return Some("Working for a group chat".to_owned());
    }
    if let Some(by) = kuvo["questionAnswer"]["by"].as_str() {
        let by = short(by);
        return Some(if by.is_empty() { "Reading an answer".to_owned() } else { format!("Reading {by}’s answer") });
    }
    if text.starts_with("[Message from ") {
        return Some(sender(text).map_or_else(|| "Reading a message".to_owned(), |name| format!("Working for {name}")));
    }
    if let Some(news) = news(text) {
        return Some(news);
    }
    if kuvo["nativeCompletion"] == true {
        return Some("Woken by a background task".to_owned());
    }
    if wake.is_object() || text.starts_with("[Wake-up]") {
        let occurrence = wake["occurrence"].as_str().unwrap_or_default();
        if occurrence.starts_with(BACKGROUND_COMMAND) {
            return Some("Woken by a background command".to_owned());
        }
        if occurrence.starts_with("stall:") {
            return Some("Checking on a stuck session".to_owned());
        }
        let summary = short(wake["summary"].as_str().unwrap_or_default());
        return Some(match (summary.is_empty(), occurrence.starts_with("watch:")) {
            (false, _) => format!("Woken by “{summary}”"),
            (true, true) => "Woken by a watch".to_owned(),
            (true, false) => "Woken by its schedule".to_owned(),
        });
    }
    match kuvo["note"]["from"].as_str() {
        Some("Work Queue") => return Some("Checking a Work Queue change".to_owned()),
        Some("Your other computers") => return Some("Reading news from another computer".to_owned()),
        _ if kuvo["note"]["line"] == STUCK_COMMAND => return Some("Going on after a stuck command".to_owned()),
        _ => {}
    }
    goes_on(row).then(|| "Going on after a usage limit".to_owned())
}

/// Who a letter is from, as its first line says (`[Message from Mira · ses_1] …`); none unnamed.
fn sender(text: &str) -> Option<String> {
    let first = text.lines().next()?;
    let (name, _) = first.strip_prefix("[Message from ")?.rsplit_once(" · ")?;
    Some(short(name)).filter(|name| !name.is_empty())
}

/// What the news of its sessions has it do; none where `text` is no such news.
fn news(text: &str) -> Option<String> {
    static HEADER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?m)^\[Session ([a-z ]+)\] "(.*?)"[^"\n]*?\(address ([^)\s]+)\)"#).expect("a pattern"));
    if !text.starts_with("[Session ") {
        return None;
    }
    let mut told: Vec<(String, String, String)> = Vec::new();
    for found in HEADER.captures_iter(text) {
        // (One session may be told of twice.)
        if told.iter().all(|(_, _, session)| *session != found[3]) {
            told.push((found[1].to_owned(), short(&found[2]), found[3].to_owned()));
        }
    }
    let all = |kind: &str| told.iter().all(|(said, ..)| said == kind);
    Some(match told.as_slice() {
        [] => "Reading a session’s report".to_owned(),
        [(kind, title, _)] => {
            let title = if title.is_empty() { "New Session" } else { title };
            match kind.as_str() {
                "finished" => format!("Reading the report from “{title}”"),
                "asks" => format!("Answering “{title}”"),
                _ => format!("Checking on “{title}”"),
            }
        }
        several if all("finished") => format!("Reading the reports from {} sessions", several.len()),
        several if all("asks") => format!("Answering {} sessions", several.len()),
        several => format!("Checking on {} sessions", several.len()),
    })
}

/// `name` on one line and no longer than there's room for.
fn short(name: &str) -> String {
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.chars().count() <= NAME_MOST {
        return name;
    }
    let kept: String = name.chars().take(NAME_MOST - 1).collect();
    format!("{}…", kept.trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn begun(text: &str, kuvo: Value) -> String {
        why(&[&json!({ "type": "user", "text": text, "metadata": { "kuvo": kuvo } })])
    }

    #[test]
    fn each_way_a_turn_begins_has_its_words() {
        let news = |kind: &str, title: &str, id: &str| format!("[Session {kind}] \"{title}\" in app (address {id}), after 3 min:\nDone.");
        let two = |a: &str, b: &str| format!("{}\n\n{}", news(a, "Parser", "ses_1"), news(b, "Lint", "ses_2"));
        for (text, kuvo, says) in [
            ("[Message from Neon · ses_neon] (a bot)\n\nLook up the prices", json!({}), "Working for Neon"),
            ("[Message from A · B · ses_ab]\n\nHello", json!({}), "Working for A · B"),
            ("[Message from ", json!({}), "Reading a message"),
            ("[Wake-up] Check the numbers.", json!({ "wake": { "occurrence": "w1", "summary": "Morning numbers" } }), "Woken by “Morning numbers”"),
            ("[Wake-up] Check the numbers.", json!({ "wake": { "occurrence": "w1" } }), "Woken by its schedule"),
            ("[Wake-up] It changed.", json!({ "wake": { "occurrence": "watch:ab:1", "summary": "New reviews" } }), "Woken by “New reviews”"),
            ("[Wake-up] It changed.", json!({ "wake": { "occurrence": "watch:ab:1" } }), "Woken by a watch"),
            ("[Wake-up] It ended.", json!({ "wake": { "occurrence": "background-command:1", "summary": "npm test" } }), "Woken by a background command"),
            ("Task done", json!({ "nativeCompletion": true }), "Woken by a background task"),
            ("[Wake-up] Quiet.", json!({ "wake": { "occurrence": "stall:a:1:1" } }), "Checking on a stuck session"),
            (&news("finished", "Parser", "ses_1"), json!({}), "Reading the report from “Parser”"),
            (&news("finished", "", "ses_1"), json!({}), "Reading the report from “New Session”"),
            (&news("asks", "Parser", "ses_1"), json!({}), "Answering “Parser”"),
            (&news("failed", "Parser", "ses_1"), json!({}), "Checking on “Parser”"),
            (&two("finished", "finished"), json!({}), "Reading the reports from 2 sessions"),
            (&two("asks", "asks"), json!({}), "Answering 2 sessions"),
            (&two("finished", "failed"), json!({}), "Checking on 2 sessions"),
            ("Late", json!({ "note": { "from": "Your other computers", "line": "Late" } }), "Reading news from another computer"),
            ("Refused", json!({ "note": { "from": "Work Queue", "line": "Refused" } }), "Checking a Work Queue change"),
            ("Blue", json!({ "questionAnswer": { "by": "Neon" } }), "Reading Neon’s answer"),
            ("[Group chat assignment] Build", json!({ "groupChatTask": "task_1" }), "Working for a group chat"),
            ("Go on", json!({ "goesOn": true }), "Going on after a usage limit"),
            ("Carry on", json!({ "note": { "from": "Kuvo", "line": STUCK_COMMAND } }), "Going on after a stuck command"),
            ("Of a later kind", json!({ "hologram": {} }), "Working on its own"),
        ] {
            assert_eq!(begun(text, kuvo), says, "{text}");
        }
        assert_eq!(why(&[]), BY_ITSELF);
    }

    #[test]
    fn what_began_it_stays_and_a_long_name_is_cut() {
        let letter = |name: &str| json!({ "type": "user", "text": format!("[Message from {name} · ses_a]\n\nHello") });
        let routine = json!({ "type": "user", "text": "[Wake-up] Later", "metadata": { "kuvo": { "withNext": true, "wake": {} } } });
        let waiting = json!({ "type": "user", "delivery": "queue", "text": "[Message from Ada · ses_b]\n\nHello" });
        assert_eq!(why(&[&routine, &waiting, &letter("Neon"), &letter("Wren")]), "Working for Neon");
        let long = why(&[&letter(&"n".repeat(200))]);
        assert_eq!(long.chars().count(), "Working for ".len() + NAME_MOST);
        assert!(long.ends_with('…'));
    }
}
