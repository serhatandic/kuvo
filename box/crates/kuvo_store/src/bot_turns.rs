//! What a turn in a bot's own chat is to the person (#6628), decided here once for its page, its
//! dot, the bots list's line, its notification and what's suggested to write next: a message, or
//! quiet work, where the bot began its last message with `[note]` (`bot_note`). A bot that forgets
//! the mark wrote a message, and a note that holds more than a note is one too. A group chat's turn
//! is the group's. It reads a conversation's rows as the box gives them, the mark read
//! (`bot_note::read`).

use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use crate::{
    message_origin::{goes_on, groups_word, persons_word},
    own_tools::{bare_tool, own},
    shown::{blank, shown_in_flow},
};

/// Words along the way longer than this stay in the chat.
const LONG: usize = 280;

/// What a turn that ended is to the person.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Says {
    Message,
    Quiet,
    /// A group chat's turn: what it says there is said there.
    Private,
}

/// What the turn that ended at `end` in `rows` (newest first) is. `whole`: they reach back to the
/// conversation's start; a turn whose start is out of reach may answer the person, so it counts as
/// a message.
pub fn says(rows: &[Value], end: usize, whole: bool) -> Says {
    let rows: Vec<&Value> = rows.iter().rev().collect();
    let end = rows.len() - 1 - end;
    let (from, begun) = start_of(&rows, end);
    said(&rows[from..=end], begun || whole)
}

/// What the turn that ended at `end` in `rows` (newest first) tells: its last message, or, where
/// that's a note, what it said before it that is more than one.
pub fn last_words(rows: &[Value], end: usize) -> String {
    let rows: Vec<&Value> = rows.iter().rev().collect();
    let end = rows.len() - 1 - end;
    let (from, _) = start_of(&rows, end);
    let words = words(&rows[from..=end]);
    telling(&words).unwrap_or_else(|| last(&words)).iter().map(|words| words.text).collect::<Vec<_>>().join("\n\n")
}

/// Whether the person asked for what the turn that ended at `end` in `rows` (newest first) says:
/// they wrote in it, or it tells the result of a group chat they asked for.
pub fn asked_for(rows: &[Value], end: usize) -> bool {
    let rows: Vec<&Value> = rows.iter().rev().collect();
    let end = rows.len() - 1 - end;
    let (from, _) = start_of(&rows, end);
    rows[from..=end].iter().any(|row| persons(row))
}

/// Whether `rows` (newest first) reach back to where the turn that ended at `end` began.
pub fn begins(rows: &[Value], end: usize) -> bool {
    let rows: Vec<&Value> = rows.iter().rev().collect();
    start_of(&rows, rows.len() - 1 - end).1
}

/// The person's word, or what they asked for coming back.
fn persons(row: &Value) -> bool {
    !waits(row) && (persons_word(row) || row["metadata"]["kuvo"]["groupResult"].is_object())
}

/// Where the turn that ends at `end` begins in `rows` (oldest first), and whether that's its
/// start. One that went on after a usage limit is the same turn still.
pub fn start_of(rows: &[&Value], end: usize) -> (usize, bool) {
    let mut went_on = went_on_at(rows[end]);
    for at in (0..end).rev() {
        let row = rows[at];
        if row["type"] == "idle" {
            if went_on && row["outcome"] == "failed" {
                went_on = false;
                continue;
            }
            return (at + 1, true);
        }
        if row["type"] == "user" && !waits(row) {
            went_on = goes_on(row);
        }
    }
    (0, false)
}

/// The message that has a turn go on after a usage limit.
pub fn went_on_at(row: &Value) -> bool {
    row["type"] == "user" && !waits(row) && goes_on(row)
}

/// Something the person wrote of their own, not their answer to a group chat.
pub fn yours(row: &Value) -> bool {
    !waits(row) && persons_word(row) && !groups_answer(row)
}

/// A message that waits its turn hasn't begun or joined anything yet.
pub fn waits(row: &Value) -> bool {
    row["delivery"] == "queue"
}

/// A turn's rows, oldest first, with its end.
pub fn said(turn: &[&Value], begun: bool) -> Says {
    if turn.last().is_some_and(|row| row["outcome"] == "failed") {
        return Says::Message;
    }
    let mut asked = turn.iter().filter(|row| row["type"] == "user" && !waits(row));
    if asked.next().is_some_and(|row| groups_turn(row)) && !asked.clone().any(|row| yours(row)) {
        return Says::Private;
    }
    // (A question that's answered has left its step for its record, `asked`.)
    let asked = |row: &Value| row["metadata"]["kuvo"]["asked"].as_array().is_some_and(|asked| !asked.is_empty());
    if turn.iter().any(|row| persons(row) || asked(row)) {
        return Says::Message;
    }
    let parts = turn.iter().filter(|row| row["type"] == "assistant").flat_map(|row| row["content"].as_array()).flatten();
    if parts.into_iter().any(|part| part["type"] == "tool" && (shown_in_flow(part) || pictured(part) || asks(part))) {
        return Says::Message;
    }
    if telling(&words(turn)).is_some() || !begun { Says::Message } else { Says::Quiet }
}

/// The message among a turn's `words` that is more than a note: its last one, or an earlier one
/// that stays in the chat or ends by asking something, which a note after it takes back nothing of.
fn telling<'a, 'b>(words: &'b [Words<'a>]) -> Option<&'b [Words<'a>]> {
    let last = last(words);
    let noted = |message: &[Words]| message.first().is_some_and(|words| words.noted) || message.last().is_some_and(|words| words.noted);
    if !last.is_empty() && (!noted(last) || last.iter().any(|words| more_than_a_note(words.text))) {
        return Some(last);
    }
    words[..words.len() - last.len()].chunk_by(|one, next| one.message == next.message).rev().find(|message| {
        message.iter().any(|words| pictures(words.text) || ends_asking(words.text) || !noted(message) && stays(words.text))
    })
}

/// The group chat whose turn row `at` of a turn's `rows` is in, as the message that began it names
/// it: until the person writes something of their own.
pub fn group_at(rows: &[&Value], at: usize) -> Option<Value> {
    let mut asked = rows[..=at].iter().filter(|row| row["type"] == "user" && !waits(row));
    let group = &asked.next().filter(|row| groups_word(row))?["metadata"]["kuvo"]["groupTurn"];
    (group.is_object() && !asked.any(|row| yours(row))).then(|| group.clone())
}

fn groups_turn(row: &Value) -> bool {
    groups_word(row) || row["metadata"]["kuvo"]["news"].as_array().into_iter().flatten().any(|card| card["group"].is_string())
}

/// The person's answer to what a group chat's turn asked.
pub fn groups_answer(row: &Value) -> bool {
    let kuvo = &row["metadata"]["kuvo"];
    kuvo["groupCard"].is_string() || kuvo["questionAnswer"]["turn"].is_string()
}

/// What a tool that asks only for some of what it does answers where it's the person's to decide.
pub const ON_A_CARD: &str = "on a card in this conversation";

/// A tool that puts a card before the person.
fn asks(part: &Value) -> bool {
    let answered = |words: &str| part["state"]["content"].as_array().into_iter().flatten().any(|each| each["text"].as_str().is_some_and(|text| text.contains(words)));
    let name = bare_tool(part["name"].as_str().unwrap_or_default(), &part["state"]["input"]);
    matches!(
        name.as_str(),
        "question" | "request_user_input" | "request_user_input_async" | "ask_user_question" | "askuserquestion"
            | "vault_ask" | "browser_ask_code" | "browser_ask_user" | "make_project" | "skill_propose" | "bot_propose"
            | "bot_delete" | "group_chat_plan" | "use_limit_reset" | "settings_change" | "move_session"
            | "skill_add" | "skill_change" | "service_add" | "service_change" | "report_problem"
    ) && (!matches!(name.as_str(), "settings_change" | "move_session" | "skill_add" | "skill_change" | "service_add" | "service_change" | "report_problem") || answered(ON_A_CARD))
        && (name != "use_limit_reset" || part["state"]["input"]["withdraw"] != true)
        && !matches!(part["state"]["status"].as_str(), Some("error" | "failed"))
}

/// A tool that made a picture the chat shows, or took a screenshot to show.
fn pictured(part: &Value) -> bool {
    let name = part["name"].as_str().unwrap_or_default();
    part["state"]["status"] == "completed"
        && (name == "generate_image" || own(name, "browser_screenshot") && part["state"]["input"]["show"] == true)
}

/// Words that ask something, or hold a picture.
fn more_than_a_note(text: &str) -> bool {
    static CODE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)```.*?(?:```|$)|`[^`\n]*`").expect("a pattern"));
    // (`？` and `؟` are in no address, and what follows them often has no space.)
    static ASKS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"\?["'”’»)\]*_?!.,]*(?:\s|$)|[？؟]"#).expect("a pattern"));
    let text = CODE.replace_all(text, " ");
    ASKS.is_match(&text) || pictures(&text)
}

/// Whether the words come to a question at their end. (Said along the way, one in the middle is
/// what the bot asks itself.)
fn ends_asking(text: &str) -> bool {
    text.trim_end().trim_end_matches(|c: char| "\"'”’»)]*_!.".contains(c)).ends_with(['?', '？', '؟'])
}

fn pictures(text: &str) -> bool {
    static PICTURE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"!\[[^\]]*\]\([^)]+\)").expect("a pattern"));
    PICTURE.is_match(text)
}

/// Words along the way that stay in the chat: long ones, or with a list, a table, a second
/// paragraph or a picture.
pub fn stays(text: &str) -> bool {
    static BUILT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?m)\S[^\S\n]*\n[^\S\n]*\n\s*\S|^\s*(?:[-*+]|\d{1,9}[.)])\s+\S|^\s*\|.*\|\s*$").expect("a pattern")
    });
    text.trim().chars().count() > LONG || BUILT.is_match(text) || pictures(text)
}

/// One part of a turn's words.
pub struct Words<'a> {
    pub row: usize,
    pub part: usize,
    pub text: &'a str,
    pub noted: bool,
    /// The first after a message of the person's that came as the bot worked.
    pub answers: bool,
    /// A step follows it, before anything the person wrote.
    pub stepped: bool,
    /// Those with no step or message of the person's between them are one message.
    pub message: usize,
}

/// The words a turn's `rows` (oldest first) show in its chat, in order.
pub fn words<'a>(rows: &[&'a Value]) -> Vec<Words<'a>> {
    let mut found: Vec<Words> = Vec::new();
    let (mut worked, mut answers, mut message) = (false, false, 0);
    for (at, row) in rows.iter().enumerate() {
        if persons_word(row) && !waits(row) {
            answers = worked;
            message += 1;
        }
        if row["type"] != "assistant" {
            continue;
        }
        let kuvo = &row["metadata"]["kuvo"];
        let posted = kuvo["posted"]["group"].is_string();
        let holds = |mark: &Value, part: usize| mark.as_array().into_iter().flatten().any(|each| *each == part);
        for (part, content) in row["content"].as_array().into_iter().flatten().enumerate() {
            worked = true;
            match content["type"].as_str() {
                Some("tool") => {
                    found.iter_mut().rev().take_while(|words| words.message == message).for_each(|words| words.stepped = true);
                    message += 1;
                }
                Some("text") if !posted && !blank(&content["text"]) && !holds(&kuvo["limitWords"], part) => found.push(Words {
                    row: at,
                    part,
                    text: content["text"].as_str().unwrap_or_default(),
                    noted: holds(&kuvo["noted"], part),
                    answers: std::mem::take(&mut answers),
                    stepped: false,
                    message,
                }),
                _ => {}
            }
        }
    }
    found
}

/// The last message of a turn's `words`.
pub fn last<'a, 'b>(words: &'b [Words<'a>]) -> &'b [Words<'a>] {
    let Some(last) = words.last() else { return &[] };
    let from = words.iter().position(|each| each.message == last.message).unwrap_or_default();
    &words[from..]
}
