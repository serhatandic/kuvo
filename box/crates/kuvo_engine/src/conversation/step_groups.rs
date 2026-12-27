//! Groups of tool steps beyond one page: where a group that a page cuts starts, the steps after the
//! page that go on in it, and the marks of a step's row as it's heard live. Every read says the same
//! key for a group, and counts it whole, wherever its page starts.
//!
//! What a page needs of the steps before it is only their counts, kept here for the last few
//! places asked about: as a run goes on, each read goes back only over what's new since the last.
//! They're good until a row saved earlier changes (`AgentSessionSource::rewrites`).

use std::{
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

use serde_json::{Value, json};

use super::turn_words::{self, Around, Before, Group, Seen, Step};
use crate::{AgentSessionSource, Engine};

/// How many rows a look past a page reads first (a run that goes on is mostly there already), and
/// then at a time.
const FIRST: u32 = 8;
const MORE: u32 = 100;
/// How far past a page its group is followed: one that goes on further says `partial`.
const MOST: usize = 2_000;
/// How long a live event waits for the saved marks before using the event alone.
const WAIT: Duration = Duration::from_millis(500);
/// How many places are kept, and how long before one is read again from its group's start.
const KEPT: usize = 24;
const FRESH: Duration = Duration::from_secs(60);

/// The groups under way before the rows last asked about, the latest last.
#[derive(Clone, Default)]
pub(crate) struct StepGroups(Arc<Mutex<Vec<Kept>>>);

struct Kept {
    session: String,
    /// The row it goes on into.
    row: String,
    group: Group,
    /// The conversation's `rewrites` before its rows were read.
    rewrites: u64,
    /// When its group was read from its start.
    since: Instant,
}

impl StepGroups {
    /// The group kept at `row`, unless an earlier row changed since (`rewrites` is the
    /// conversation's now).
    fn get(&self, session: &str, row: &str, rewrites: Option<u64>) -> Option<(Group, Instant)> {
        let kept = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        kept.iter()
            .find(|kept| kept.row == row && kept.session == session && Some(kept.rewrites) == rewrites && kept.since.elapsed() < FRESH)
            .map(|kept| (kept.group.clone(), kept.since))
    }

    /// Keeps the group at `row`, read once the conversation's `rewrites` was this: one that changed
    /// while it was read is never given back.
    fn keep(&self, session: &str, row: &str, group: &Group, rewrites: Option<u64>, since: Instant) {
        let Some(rewrites) = rewrites else { return };
        let mut kept = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        kept.retain(|kept| (kept.row != row || kept.session != session) && kept.since.elapsed() < FRESH);
        if kept.len() >= KEPT {
            kept.remove(0);
        }
        kept.push(Kept { session: session.to_owned(), row: row.to_owned(), group: group.so_far(), rewrites, since });
    }
}

impl Engine {
    /// A page of a conversation's rows as clients are shown them (`shown_rows`), each group of tool
    /// steps on it keyed and counted whole, however much of it is on other pages.
    pub async fn shown_page(&self, session: &str, rows: Vec<Value>) -> Vec<Value> {
        let mut page = self.page_of(session, rows).await;
        let around = self.around(session, &page["data"], false).await;
        turn_words::fill_within(&mut page, around);
        self.limit_words(session, &mut page).await;
        self.bot_turns(session, &mut page, "data").await;
        rows_of(page)
    }

    /// The groups the tool steps on row `row` are in (`metadata.kuvo.stepGroups`, as its page says
    /// them), for an event about one of them as it goes. None if the row can't be read in time.
    pub async fn live_step_groups(&self, session: &str, row: &str) -> Option<Value> {
        self.live_step(session, row, None).await.0
    }

    /// Word the tool and its group together, with exactly the page's settings,
    /// session marks and result handling. The writer can already be ahead of
    /// this event, so a start must never include the eventual result.
    pub async fn live_step(&self, session: &str, row: &str, tool: Option<(&str, &Value)>) -> (Option<Value>, Option<Value>) {
        let marks = async {
            // Later rows can already be on disk, but the live group ends
            // at the event's own row.
            let mut saved = self.agent_source()?.message(session, row).await.ok()??;
            let index = tool.and_then(|(id, state)| {
                let parts = saved["content"].as_array_mut()?;
                let index = parts.iter().position(|part| part["type"] == "tool" && part["id"] == id)?;
                if parts[index]["state"]["status"] != state["status"] {
                    parts[index]["state"] = state.clone();
                    if state["status"] == "running"
                        && let Some(time) = parts[index].get_mut("time").and_then(Value::as_object_mut)
                    {
                        time.remove("completed");
                    }
                }
                Some(index)
            });
            let mut page = self.worded(session, vec![saved]).await;
            let around = self.around(session, &page["data"], true).await;
            turn_words::fill_within(&mut page, around);
            let mut row = rows_of(page).pop()?;
            let groups = row.pointer_mut("/metadata/kuvo/stepGroups").map(Value::take);
            let tool = index.and_then(|i| row.get_mut("content")?.get_mut(i)).map(Value::take);
            Some((groups, tool))
        };
        tokio::time::timeout(WAIT, marks).await.ok().flatten().unwrap_or_default()
    }

    /// What's around the page `rows` in its conversation, as far as its groups go. `newest`: it
    /// ends with the conversation's last row.
    async fn around(&self, session: &str, rows: &Value, newest: bool) -> Around {
        let rows = rows.as_array().map(Vec::as_slice).unwrap_or_default();
        let order = turn_words::oldest_first(rows);
        let (Some(source), Some(first), Some(last)) = (self.agent_source(), order.first(), order.last()) else {
            return Around::default();
        };
        let id = |at: usize| rows[at]["id"].as_str().unwrap_or_default();
        // (Only where the page starts, or ends, within a group.)
        let starts = order.iter().find_map(|at| turn_words::seen(&rows[*at]).into_iter().next());
        let ends = order.iter().rev().find_map(|at| turn_words::seen(&rows[*at]).pop());
        let before = match starts {
            Some((_, Seen::Step(_))) => self.before(&*source, session, id(*first)).await,
            _ => Before::Nothing,
        };
        let (after, cut) = match ends {
            Some((_, Seen::Step(_))) if !newest => self.after(&*source, session, id(*last)).await,
            _ => (Vec::new(), false),
        };
        Around { before, after, cut }
    }

    /// The group of steps that goes on into row `row`: read back to where it starts, or to a place
    /// it was kept at.
    async fn before(&self, source: &dyn AgentSessionSource, session: &str, row: &str) -> Before {
        // (Before anything is read: what changes meanwhile isn't in it.)
        let rewrites = source.rewrites(session);
        if let Some((group, _)) = self.step_groups.get(session, row, rewrites) {
            return Before::Group(group);
        }
        // The group's rows, the newest first, each with its steps.
        let mut back: Vec<(String, Vec<Step>)> = Vec::new();
        let (mut from, mut limit, mut read) = (row.to_owned(), FIRST, 0);
        // What was kept of the group at the place reached, and whether it goes back further still.
        let (kept, cut) = 'back: loop {
            let Ok(Some(rows)) = source.before(session, &from, limit).await else {
                return Before::Unknown;
            };
            let all = rows.len() < limit as usize;
            read += rows.len();
            for row in rows_of(self.worded(session, rows).await) {
                let mut seen = turn_words::seen(&row);
                let ended = seen.iter().rposition(|(_, seen)| matches!(seen, Seen::Break));
                let steps = seen.split_off(ended.map_or(0, |at| at + 1));
                from = row["id"].as_str().unwrap_or_default().to_owned();
                if !steps.is_empty() {
                    back.push((from.clone(), steps_of(steps)));
                }
                if ended.is_some() {
                    break 'back (None, false);
                }
                if let Some(kept) = self.step_groups.get(session, &from, rewrites) {
                    break 'back (Some(kept), false);
                }
            }
            if all {
                break (None, false);
            }
            if read >= MOST {
                break (None, true);
            }
            limit = MORE;
        };
        let (mut group, since) = match kept {
            Some((group, since)) => (Some(group), since),
            None => (None, Instant::now()),
        };
        // Kept up to the first step still under way: what it counts can change.
        let mut settled = true;
        for (id, steps) in back.into_iter().rev() {
            if settled && steps.iter().any(Step::under_way) {
                settled = false;
                if let Some(group) = &group {
                    self.step_groups.keep(session, &id, group, rewrites, since);
                }
            }
            for step in &steps {
                group.get_or_insert_with(|| Group::new(step, cut)).add(step, None);
            }
        }
        match group {
            Some(group) => {
                if settled {
                    self.step_groups.keep(session, row, &group, rewrites, since);
                }
                Before::Group(group)
            }
            None if cut => Before::Unknown,
            None => Before::Nothing,
        }
    }

    /// The steps after row `row` that go on in its group, and whether there may be more than these.
    async fn after(&self, source: &dyn AgentSessionSource, session: &str, row: &str) -> (Vec<Step>, bool) {
        let mut steps = Vec::new();
        let (mut from, mut limit, mut read) = (row.to_owned(), FIRST, 0);
        loop {
            let Ok(rows) = source.after(session, &from, limit).await else {
                return (steps, true);
            };
            let all = rows.len() < limit as usize;
            read += rows.len();
            for row in rows_of(self.worded(session, rows).await) {
                for (_, seen) in turn_words::seen(&row) {
                    match seen {
                        Seen::Step(step) => steps.push(step),
                        Seen::Break => return (steps, false),
                    }
                }
                from = row["id"].as_str().unwrap_or_default().to_owned();
            }
            if all || read >= MOST {
                return (steps, !all);
            }
            limit = MORE;
        }
    }

    /// Rows (a page's `data`) with their summaries titled and each step in words: what their
    /// groups are told by.
    pub(super) async fn worded(&self, session: &str, mut rows: Vec<Value>) -> Value {
        self.read_notes(session, &mut rows).await;
        let mut page = json!({ "data": rows });
        super::compaction_page(&mut page);
        self.tool_words.fill_page(self, Some(session), &mut page).await;
        page
    }
}

pub(crate) fn rows_of(mut page: Value) -> Vec<Value> {
    match page["data"].take() {
        Value::Array(rows) => rows,
        _ => Vec::new(),
    }
}

fn steps_of(seen: Vec<(usize, Seen)>) -> Vec<Step> {
    seen.into_iter()
        .filter_map(|(_, seen)| match seen {
            Seen::Step(step) => Some(step),
            Seen::Break => None,
        })
        .collect()
}

#[cfg(test)]
mod tests;
