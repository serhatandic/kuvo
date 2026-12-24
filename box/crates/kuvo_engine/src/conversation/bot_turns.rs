//! A bot's page, as `kuvo_store::bot_turns` decides what each of its turns is to the person: which
//! of its words along the way go with its steps (`metadata.kuvo.folded`), and the line a quiet turn
//! is (`metadata.kuvo.quiet` on its end). A page that starts in the middle of a group chat's turn
//! names the group (`metadata.kuvo.groupTurn`), as the message that began the turn does.

use std::{collections::BTreeMap, time::Duration};

use kuvo_store::{
    bot_note,
    bot_turns::{Says, group_at, last, said, start_of, stays, waits, went_on_at, words, yours},
    message_origin::{goes_on, groups_word, persons_word},
};
use serde_json::{Map, Value, json};

use super::turn_words::{kuvo_marks, oldest_first};
use crate::{AgentSessionSource, Engine, preview};

/// How many rows a look past a page reads first, then at a time, and in all.
const FIRST: u32 = 8;
const MORE: u32 = 100;
const MOST: usize = 2_000;
/// The rows a live turn's words are looked for in.
const LIVE: u32 = 120;
/// How long a live event waits for its marks: without them, the read that follows brings them.
const WAIT: Duration = Duration::from_millis(500);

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
