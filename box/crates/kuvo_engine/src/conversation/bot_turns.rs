//! What a turn in a bot's own chat is to the person (#6628), decided here once for its page, its
//! dot, the bots list's line and its notification: a message, or quiet work, where the bot began
//! its last message with `[note]` (`kuvo_store::bot_note`). A bot that forgets the mark wrote a
//! message, and a note that holds more than a note is one too. On its page: which of its words
//! along the way go with its steps (`metadata.kuvo.folded`), and the line a quiet turn is
//! (`metadata.kuvo.quiet` on its end). A group chat's turn is the group's: a page that starts in
//! the middle of one names it (`metadata.kuvo.groupTurn`), as the message that began it does.

use std::{collections::BTreeMap, sync::LazyLock, time::Duration};

use kuvo_store::{
    bot_note,
    message_origin::{goes_on, groups_word, persons_word},
};
use regex::Regex;
use serde_json::{Map, Value, json};

use super::turn_words::{blank, kuvo_marks, oldest_first, shown_in_flow};
use crate::{AgentSessionSource, Engine, preview};

/// Words along the way longer than this stay in the chat.
const LONG: usize = 280;
/// How many rows a look past a page reads first, then at a time, and in all.
const FIRST: u32 = 8;
const MORE: u32 = 100;
const MOST: usize = 2_000;
/// The rows a live turn's words are looked for in.
const LIVE: u32 = 120;
/// How long a live event waits for its marks: without them, the read that follows brings them.
const WAIT: Duration = Duration::from_millis(500);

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
fn start_of(rows: &[&Value], end: usize) -> (usize, bool) {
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
fn went_on_at(row: &Value) -> bool {
    row["type"] == "user" && !waits(row) && goes_on(row)
}

/// Where the turn that `rows[at]` began ends in `rows` (newest first): the newest row of it, past a
/// usage limit it went on after, and before anything the person wrote of their own.
pub(super) fn newest_of(rows: &[Value], at: usize) -> usize {
    let mut newest = at;
    while let Some(row) = newest.checked_sub(1).map(|next| &rows[next]) {
        let went_on = || rows[..newest - 1].iter().rev().find(|row| row["type"] == "user" && !waits(row)).is_some_and(goes_on);
        if row["type"] == "idle" && !(row["outcome"] == "failed" && went_on()) || yours(row) {
            break;
        }
        newest -= 1;
    }
    newest
}

/// Something the person wrote of their own, not their answer to a group chat.
fn yours(row: &Value) -> bool {
    !waits(row) && persons_word(row) && !groups_answer(row)
}

/// A message that waits its turn hasn't begun or joined anything yet.
fn waits(row: &Value) -> bool {
    row["delivery"] == "queue"
}

/// A turn's rows, oldest first, with its end.
fn said(turn: &[&Value], begun: bool) -> Says {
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
fn group_at(rows: &[&Value], at: usize) -> Option<Value> {
    let mut asked = rows[..=at].iter().filter(|row| row["type"] == "user" && !waits(row));
    let group = &asked.next().filter(|row| groups_word(row))?["metadata"]["kuvo"]["groupTurn"];
    (group.is_object() && !asked.any(|row| yours(row))).then(|| group.clone())
}

fn groups_turn(row: &Value) -> bool {
    groups_word(row) || row["metadata"]["kuvo"]["news"].as_array().into_iter().flatten().any(|card| card["group"].is_string())
}

/// The person's answer to what a group chat's turn asked.
fn groups_answer(row: &Value) -> bool {
    let kuvo = &row["metadata"]["kuvo"];
    kuvo["groupCard"].is_string() || kuvo["questionAnswer"]["turn"].is_string()
}

/// What a tool that asks only for some of what it does answers where it's the person's to decide.
pub const ON_A_CARD: &str = "on a card in this conversation";

/// A tool that puts a card before the person.
fn asks(part: &Value) -> bool {
    let answered = |words: &str| part["state"]["content"].as_array().into_iter().flatten().any(|each| each["text"].as_str().is_some_and(|text| text.contains(words)));
    let name = super::tool_words::bare_tool(part["name"].as_str().unwrap_or_default(), &part["state"]["input"]);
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
        && (name == "generate_image" || super::tool_words::own(name, "browser_screenshot") && part["state"]["input"]["show"] == true)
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
fn stays(text: &str) -> bool {
    static BUILT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?m)\S[^\S\n]*\n[^\S\n]*\n\s*\S|^\s*(?:[-*+]|\d{1,9}[.)])\s+\S|^\s*\|.*\|\s*$").expect("a pattern")
    });
    text.trim().chars().count() > LONG || BUILT.is_match(text) || pictures(text)
}

/// One part of a turn's words.
struct Words<'a> {
    row: usize,
    part: usize,
    text: &'a str,
    noted: bool,
    /// The first after a message of the person's that came as the bot worked.
    answers: bool,
    /// A step follows it, before anything the person wrote.
    stepped: bool,
    /// Those with no step or message of the person's between them are one message.
    message: usize,
}

/// The words a turn's `rows` (oldest first) show in its chat, in order.
fn words<'a>(rows: &[&'a Value]) -> Vec<Words<'a>> {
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
fn last<'a, 'b>(words: &'b [Words<'a>]) -> &'b [Words<'a>] {
    let Some(last) = words.last() else { return &[] };
    let from = words.iter().position(|each| each.message == last.message).unwrap_or_default();
    &words[from..]
}

/// The parts of a turn's `rows` that go with its steps, by row.
fn folded(rows: &[&Value]) -> BTreeMap<usize, Vec<usize>> {
    let words = words(rows);
    let along = words.len() - last(&words).len();
    let mut folded = BTreeMap::<usize, Vec<usize>>::new();
    for each in words[..along].iter().filter(|each| each.stepped && !each.answers && !stays(each.text)) {
        folded.entry(each.row).or_default().push(each.part);
    }
    folded
}

/// The line a quiet turn is: what its note says, else what it was about.
fn quiet_line(turn: &[&Value]) -> String {
    let words = words(turn);
    let note = last(&words).iter().map(|words| words.text).collect::<Vec<_>>().join("\n\n");
    let about = || {
        let kuvo = &turn.iter().find(|row| row["type"] == "user" && !waits(row))?["metadata"]["kuvo"];
        kuvo["wake"]["summary"].as_str().or(kuvo["note"]["line"].as_str()).and_then(preview::line)
    };
    preview::line(&note).or_else(about).unwrap_or_else(|| "No message".to_owned())
}

/// The turns in `rows` (oldest first), each from its first row up to its end, or the last one's
/// last row.
fn turns(rows: &[&Value]) -> Vec<(usize, usize)> {
    let mut turns = Vec::new();
    let mut from = 0;
    for (at, row) in rows.iter().enumerate() {
        if row["type"] == "idle" {
            turns.push((from, at));
            from = at + 1;
        }
    }
    if from < rows.len() {
        turns.push((from, rows.len() - 1));
    }
    turns
}

/// Marks a bot's page: `before` and `after` are the rows next to it that its turns go on in, all
/// oldest first. `whole`: they reach back to where the page's first turn began.
fn mark(rows: &mut [Value], before: &[Value], after: &[Value], whole: bool) {
    let order = oldest_first(rows);
    let all: Vec<&Value> = before.iter().chain(order.iter().map(|at| &rows[*at])).chain(after).collect();
    let on_page = |at: usize| at.checked_sub(before.len()).and_then(|at| order.get(at)).copied();
    let mut marks: Vec<(usize, &str, Value)> = Vec::new();
    // (Its first row says whose turn it's in the middle of, and so does what has one go on.)
    for (n, row) in order.iter().enumerate() {
        let at = before.len() + n;
        if !(n == 0 && all[at]["type"] != "user" || went_on_at(all[at])) {
            continue;
        }
        let (start, _) = start_of(&all, at);
        if start < at && let Some(group) = group_at(&all[start..=at], at - start) {
            marks.push((*row, "groupTurn", group));
        }
    }
    for (from, end) in turns(&all) {
        for (at, parts) in folded(&all[from..=end]) {
            marks.extend(on_page(from + at).map(|row| (row, "folded", json!(parts))));
        }
        let Some(row) = on_page(end) else { continue };
        let turn = &all[from..=end];
        if all[end]["type"] != "idle" || all[end]["outcome"] == "interrupted" || !turn.iter().any(|row| row["type"] == "assistant") {
            continue;
        }
        let (start, begun) = start_of(&all, end);
        if said(&all[start..=end], begun || whole) == Says::Quiet {
            marks.push((row, "quiet", json!({ "line": quiet_line(turn) })));
        }
    }
    for (row, mark, value) in marks {
        kuvo_marks(&mut rows[row]).insert(mark.into(), value);
    }
}

fn id(row: &Value) -> &str {
    row["id"].as_str().unwrap_or_default()
}

impl Engine {
    /// Takes the mark of a bot's notes off `rows`, where they're a bot's (`bot_note::read`).
    pub(crate) async fn read_notes(&self, session: &str, rows: &mut [Value]) {
        let marked = |row: &Value| {
            let parts = row["content"].as_array().into_iter().flatten();
            row["type"] == "assistant"
                && parts.filter_map(|part| part["text"].as_str()).any(|text| bot_note::so_far(text) != text)
        };
        if rows.iter().any(marked) && self.is_bots(session).await {
            bot_note::read(rows);
        }
    }

    async fn is_bots(&self, session: &str) -> bool {
        match self.agent_session(session).await {
            Ok(Some((_, header))) => bot_note::is_bot(&Value::Object(header)),
            _ => false,
        }
    }

    /// Says on a bot's page what each of its turns is (`mark`), as far as it reaches past it.
    pub(crate) async fn bot_turns(&self, session: &str, page: &mut Value) {
        let Some(rows) = page["data"].as_array_mut().filter(|rows| !rows.is_empty()) else { return };
        if !self.is_bots(session).await {
            return;
        }
        let Some(source) = self.agent_source() else { return };
        let (before, whole) = before(&*source, session, rows).await;
        let after = after(&*source, session, rows).await;
        mark(rows, &before, &after, whole);
    }

    /// The words of the running turn that go with its steps as its next message starts in row
    /// `row`, by row: a client folds them before the page is read again.
    pub async fn live_folded(&self, session: &str, row: &str) -> Option<Value> {
        tokio::time::timeout(WAIT, self.folded_at(session, row)).await.ok().flatten()
    }

    async fn folded_at(&self, session: &str, row: &str) -> Option<Value> {
        if !self.is_bots(session).await {
            return None;
        }
        let mut rows = self.agent_source()?.recent(session, LIVE).await.ok()?;
        rows.reverse();
        rows.truncate(rows.iter().position(|each| each["id"] == row)? + 1);
        bot_note::read(&mut rows);
        // (The message that starts: its words are still to come.)
        rows.last_mut()?["content"].as_array_mut()?.push(json!({ "type": "text", "text": "…" }));
        let from = rows.iter().rposition(|row| row["type"] == "idle").map_or(0, |at| at + 1);
        let turn: Vec<&Value> = rows[from..].iter().collect();
        let folded: Map<String, Value> = folded(&turn).into_iter().map(|(at, parts)| (id(turn[at]).to_owned(), json!(parts))).collect();
        (!folded.is_empty()).then_some(Value::Object(folded))
    }
}

/// The rows before a page that its first turn goes back to, oldest first, as far as they matter,
/// and whether they reach its start: a quiet turn is one only where nobody wrote in it, and a
/// message of the person's was mid-work only where something came before it.
async fn before(source: &dyn AgentSessionSource, session: &str, rows: &[Value]) -> (Vec<Value>, bool) {
    let page: Vec<&Value> = oldest_first(rows).into_iter().map(|at| &rows[at]).collect();
    let mut found: Vec<Value> = Vec::new();
    let mut limit = FIRST;
    let end = page.iter().position(|row| row["type"] == "idle");
    let asked = page.iter().find(|row| row["type"] == "user" || row["type"] == "assistant").is_some_and(|row| persons_word(row));
    let quiet = |found: &[Value]| {
        let all: Vec<&Value> = found.iter().chain(page.iter().copied()).collect();
        end.map(|end| end + found.len()).filter(|end| {
            let (from, begun) = start_of(&all, *end);
            !begun && said(&all[from..=*end], true) == Says::Quiet
        }).is_some()
    };
    // (Its first row, or what has a turn go on after a limit, may be in a group chat's turn, which
    // only what began it says.)
    let inside = if page[0]["type"] == "assistant" { Some(0) } else { page.iter().position(|row| went_on_at(row)) };
    let unbegun = |found: &[Value]| inside.is_some_and(|inside| {
        let all: Vec<&Value> = found.iter().chain(page.iter().copied()).collect();
        let at = found.len() + inside;
        let (from, begun) = start_of(&all, at);
        !begun && !all[from..at].iter().any(|row| yours(row) || groups_word(row))
    });
    loop {
        if !(quiet(&found) || unbegun(&found) || asked && found.is_empty()) || found.len() >= MOST {
            let whole = !quiet(&found);
            return (found, whole);
        }
        let from = found.first().map_or(id(page[0]), id).to_owned();
        let Ok(Some(mut earlier)) = source.before(session, &from, limit).await else { return (found, false) };
        let all = earlier.len() < limit as usize;
        earlier.reverse();
        bot_note::read(&mut earlier);
        earlier.append(&mut found);
        found = earlier;
        if all {
            return (found, true);
        }
        limit = MORE;
    }
}

/// The rows after a page up to the next words of its last turn, or its end: whether the page's own
/// are its last.
async fn after(source: &dyn AgentSessionSource, session: &str, rows: &[Value]) -> Vec<Value> {
    let order = oldest_first(rows);
    let page: Vec<&Value> = order.iter().map(|at| &rows[*at]).collect();
    let from = page.iter().rposition(|row| row["type"] == "idle").map_or(0, |at| at + 1);
    let mut found: Vec<Value> = Vec::new();
    if words(&page[from..]).is_empty() {
        return found;
    }
    let (mut last, mut limit) = (id(page[page.len() - 1]).to_owned(), FIRST);
    while found.len() < MOST {
        let Ok(mut later) = source.after(session, &last, limit).await else { break };
        let all = later.len() < limit as usize;
        bot_note::read(&mut later);
        found.append(&mut later);
        let ended = found.iter().any(|row| row["type"] == "idle");
        if all || ended || !words(&found.iter().collect::<Vec<_>>()).is_empty() {
            break;
        }
        last = found.last().map(id).unwrap_or_default().to_owned();
        limit = MORE;
    }
    found
}

#[cfg(test)]
mod tests;
