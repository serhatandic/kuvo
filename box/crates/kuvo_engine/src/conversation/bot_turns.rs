//! A bot's page, as `kuvo_store::bot_turns` decides what of each of its turns is for the person:
//! only that is on it. In what they asked for, the words along the way that its last ones replace
//! are named (`metadata.kuvo.folded`). A page that starts in the middle of a group chat's turn names
//! the group (`metadata.kuvo.groupTurn`), as the message that began the turn does.

use std::{collections::BTreeMap, hash::{DefaultHasher, Hash, Hasher}, time::Duration};

use kuvo_store::{
    bot_note,
    bot_turns::{Judged, Says, Shows, group_at, judged, last, start_of, stays, waits, went_on_at, words, yours},
    message_origin::goes_on,
};
use serde_json::{Map, Value, json};

use super::turn_words::{kuvo_marks, oldest_first};
use crate::{AgentSessionSource, Engine};

/// How many rows a look past a page reads first, then at a time, and in all.
const FIRST: u32 = 8;
const MORE: u32 = 100;
const MOST: usize = 2_000;
/// The rows a live turn's words are looked for in.
const LIVE: u32 = 120;
/// How long a live event waits for its marks: without them, the read that follows brings them.
const WAIT: Duration = Duration::from_millis(500);

/// The words of a turn's `rows` that its last ones replace, by row.
fn folded(rows: &[&Value]) -> BTreeMap<usize, Vec<usize>> {
    let words = words(rows);
    let along = words.len() - last(&words).len();
    let mut folded = BTreeMap::<usize, Vec<usize>>::new();
    for each in words[..along].iter().filter(|each| each.stepped && !each.answers && !stays(each.text)) {
        folded.entry(each.row).or_default().push(each.part);
    }
    folded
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

/// The turns in `rows` (oldest first), each from its start to its end: one that went on after a
/// usage limit is one, and so is the last, which may still run. With each, whether that's its start.
fn whole_turns(rows: &[&Value]) -> Vec<(usize, usize, bool)> {
    let mut found: Vec<(usize, usize, bool)> = Vec::new();
    for (from, end) in turns(rows).into_iter().rev() {
        if found.last().is_none_or(|(start, ..)| from < *start) {
            let (start, begun) = start_of(rows, end);
            found.push((start, end, begun));
        }
    }
    found
}

/// Leaves on a bot's page what's for the person: `before` and `after` are the rows next to it that
/// its turns go on in, all oldest first. `whole`: they reach back to where the page's first turn
/// began. `order`: the page's, oldest first.
fn mark(rows: &mut Vec<Value>, order: &[usize], before: &[Value], after: &[Value], whole: bool) {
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
    let mut shows: BTreeMap<usize, Shows> = BTreeMap::new();
    for (start, end, begun) in whole_turns(&all) {
        let turn = judged(&all[start..=end], begun || whole);
        shows.extend(turn.shows.into_iter().enumerate().filter_map(|(n, shows)| Some((on_page(start + n)?, shows))));
    }
    for (from, end) in turns(&all) {
        for (at, parts) in folded(&all[from..=end]) {
            marks.extend(on_page(from + at).filter(|row| shows.get(row) == Some(&Shows::Whole)).map(|row| (row, "folded", json!(parts))));
        }
    }
    for (row, mark, value) in marks {
        kuvo_marks(&mut rows[row]).insert(mark.into(), value);
    }
    let mut at = 0;
    rows.retain_mut(|row| {
        let shows = shows.remove(&at).unwrap_or(Shows::Whole);
        at += 1;
        match shows {
            Shows::Whole => true,
            Shows::Nothing => false,
            Shows::Parts(parts) => {
                only(row, &parts);
                true
            }
        }
    });
}

/// Leaves of a bot's conversation the words its chat shows. `rows`: whole turns of it, oldest
/// first, as its store has it.
pub(crate) fn leave_whats_shown(rows: &mut Vec<Value>) {
    bot_note::read(rows);
    let order: Vec<usize> = (0..rows.len()).collect();
    mark(rows, &order, &[], &[], true);
    for row in rows.iter_mut().filter(|row| row["type"] == "assistant") {
        row["content"].as_array_mut().into_iter().for_each(|parts| parts.retain(|part| part["type"] == "text"));
    }
}

/// Leaves of a bot's rows what its page does (`mark`). `rows`: whole turns of it, oldest first, as a
/// page has them.
pub(crate) fn leave_whats_theirs(rows: &mut Vec<Value>) {
    let order: Vec<usize> = (0..rows.len()).collect();
    mark(rows, &order, &[], &[], true);
}

/// Those of `rows` (as `leave_whats_theirs` has them) in a group chat's turn, whose words are said
/// there.
pub(crate) fn of_groups(rows: &[Value]) -> std::collections::HashSet<String> {
    let all: Vec<&Value> = rows.iter().collect();
    let mut found = std::collections::HashSet::new();
    for (start, end, _) in whole_turns(&all) {
        let turn = &all[start..=end];
        found.extend((0..turn.len()).filter(|at| group_at(turn, *at).is_some()).map(|at| id(turn[at]).to_owned()));
    }
    found
}

/// Leaves only `parts` of a step's, each from there in its words on. (The rest keep their places,
/// empty: a client knows a part by where it is.)
fn only(row: &mut Value, parts: &[(usize, usize)]) {
    for (at, part) in row["content"].as_array_mut().into_iter().flatten().enumerate() {
        match parts.iter().find(|(kept, _)| *kept == at) {
            None => *part = json!({ "type": "text", "text": "" }),
            Some((_, 0)) => {}
            Some((_, from)) => {
                if let Some(words) = part["text"].as_str().and_then(|text| text.get(*from..)).map(str::to_owned) {
                    part["text"] = json!(words);
                }
            }
        }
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

    /// Leaves on a bot's page, whose rows are its `at`, what's for the person (`mark`).
    pub async fn bot_turns(&self, session: &str, page: &mut Value, at: &str) {
        let Some(rows) = page[at].as_array_mut().filter(|rows| !rows.is_empty()) else { return };
        if !self.is_bots(session).await {
            return;
        }
        let Some(source) = self.agent_source() else { return };
        let (before, whole) = before(&*source, session, rows).await;
        let after = after(&*source, session, &before, rows).await;
        let order = oldest_first(rows);
        mark(rows, &order, &before, &after, whole);
    }

    /// What of a bot's latest turn is for the person by now: `None` where it isn't a bot's
    /// conversation, an error where that can't be told.
    pub async fn live_turn(&self, session: &str) -> Result<Option<LiveTurn>, ()> {
        let Some((_, header)) = self.agent_session(session).await.map_err(drop)? else { return Err(()) };
        if !bot_note::is_bot(&Value::Object(header)) {
            return Ok(None);
        }
        let source = self.agent_source().ok_or(())?;
        let mut rows = source.recent(session, LIVE).await.map_err(drop)?;
        rows.reverse();
        bot_note::read(&mut rows);
        let from = turns(&rows.iter().collect::<Vec<_>>()).last().map_or(0, |(from, _)| *from);
        rows.drain(..from.saturating_sub(1));
        if rows.is_empty() {
            return Ok(Some(LiveTurn { theirs: false, shown: 0 }));
        }
        let (mut all, whole) = before(&*source, session, &rows).await;
        all.append(&mut rows);
        let all: Vec<&Value> = all.iter().collect();
        let (start, begun) = start_of(&all, all.len() - 1);
        let turn = &all[start..];
        let Judged { says, shows, asked, .. } = judged(turn, begun || whole);
        let mut shown = 0;
        if says == Says::Message {
            let mut hasher = DefaultHasher::new();
            for (row, shows) in turn.iter().zip(&shows).filter(|(_, shows)| **shows != Shows::Nothing) {
                (id(row), format!("{shows:?}")).hash(&mut hasher);
            }
            shown = hasher.finish();
        }
        Ok(Some(LiveTurn { theirs: asked.is_some() || says == Says::Private, shown }))
    }

    /// The words of the running turn that its next message replaces as that starts in row `row`, by
    /// row: a client drops them before the page is read again.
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

/// A bot's latest turn as clients that follow it are told of it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LiveTurn {
    /// The person's, or a group chat's: all of it goes to them as it comes.
    pub theirs: bool,
    /// What of it is for them so far, as a number that's another once that is: 0 for nothing.
    pub shown: u64,
}

/// The rows before a page that its first turn goes back to, oldest first, as far as they matter,
/// and whether they reach its start: what's for the person is told by who began a turn, and a
/// message of theirs was mid-work only where something came before it.
async fn before(source: &dyn AgentSessionSource, session: &str, rows: &[Value]) -> (Vec<Value>, bool) {
    let page: Vec<&Value> = oldest_first(rows).into_iter().map(|at| &rows[at]).collect();
    let mut found: Vec<Value> = Vec::new();
    let mut limit = FIRST;
    // Whether its start, or what the person wrote of their own in it, is there: what they wrote
    // makes the rest of it theirs, wherever it began.
    let known = |found: &[Value]| {
        let all: Vec<&Value> = found.iter().chain(page.iter().copied()).collect();
        let (from, begun) = start_of(&all, found.len());
        (begun, begun || !found.is_empty() && all[from..=found.len()].iter().any(|row| yours(row)))
    };
    loop {
        let (begun, enough) = known(&found);
        if enough || found.len() >= MOST {
            return (found, begun);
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

/// The rows after a page that its last turn goes on in, oldest first: to its end, or, where the
/// person wrote in it, to its next words, which say whether the page's own are its last.
async fn after(source: &dyn AgentSessionSource, session: &str, before: &[Value], rows: &[Value]) -> Vec<Value> {
    let page: Vec<&Value> = before.iter().chain(oldest_first(rows).into_iter().map(|at| &rows[at])).collect();
    let mut found: Vec<Value> = Vec::new();
    let over = |found: &[Value]| {
        let all: Vec<&Value> = page.iter().copied().chain(found).collect();
        let last = page.len() - 1;
        // (One that stopped at a usage limit may have gone on.)
        let ends = (last..all.len()).find(|at| all[*at]["type"] == "idle" && (all[*at]["outcome"] != "failed" || all[at + 1..].iter().any(|row| row["type"] == "user" && !waits(row) && !goes_on(row))));
        let (from, _) = start_of(&all, last);
        let theirs = page[from..].iter().any(|row| yours(row));
        ends.is_some() || theirs && (words(&page[from..]).is_empty() || !words(&found.iter().collect::<Vec<_>>()).is_empty())
    };
    let (mut last, mut limit) = (id(page[page.len() - 1]).to_owned(), FIRST);
    while !over(&found) && found.len() < MOST {
        let Ok(mut later) = source.after(session, &last, limit).await else { break };
        let all = later.len() < limit as usize;
        bot_note::read(&mut later);
        found.append(&mut later);
        if all {
            break;
        }
        last = found.last().map(id).unwrap_or_default().to_owned();
        limit = MORE;
    }
    found
}

#[cfg(test)]
mod tests;
