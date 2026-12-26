//! A member's changes to the setup's values, each taken once by the main computer and in the
//! order its computer made them. A change goes again until it's answered (the answer can be late
//! or lost), so without this one could come back after a newer choice and undo it.
//!
//! A change's number is its `at`: its own computer's clock, always past the last one sent from
//! there, and compared only with that computer's others. The main computer keeps the last one it
//! took from each computer for each value, with the value itself in one write.

use std::{collections::HashMap, time::Duration};

use serde_json::{Map, Value, json};
use tokio::time::Instant;

use super::Response;
use crate::{SharedKind, model::Link};

/// What a main computer that takes each change once, in order, says it answers.
pub const FEATURE: &str = kuvo_peers::setup_lists::SETUP_CHANGES_ONCE;
/// The last number taken: by computer, then by what was changed (in this computer's `link.json`).
const TAKEN: &str = "changesTaken";
/// How long an answer is known again: past the last time its change is still sent.
const ANSWERS: Duration = Duration::from_secs(90);
const MOST_ANSWERS: usize = 256;
/// How far past this computer's clock its numbers may run (a main computer takes 15 seconds).
const AHEAD: u64 = 10_000;

pub(super) struct Taking {
    pub computer: String,
    pub place: String,
    pub at: u64,
}

#[derive(Default)]
pub(super) struct Changes {
    sent: u64,
    answers: HashMap<(String, String), (Instant, Response)>,
    /// The change being taken now: written with the next save (`Owner::commit_link`).
    pub taking: Option<Taking>,
}

impl Changes {
    /// The number of a change made here now.
    pub fn number(&mut self, now: u64) -> u64 {
        // (Its clock was set back: a main computer takes none that far ahead.)
        self.sent = if self.sent < now + AHEAD { now.max(self.sent + 1) } else { now };
        self.sent
    }

    /// Goes on from `last`, a number the main computer has of this one that it never gave since it
    /// started: its numbers began again (its clock was set back, or its folder is an older copy).
    /// (One past what a main computer takes now is left: an "off" counts without.)
    pub fn go_on_from(&mut self, last: u64, now: u64) -> bool {
        let began_again = last > self.sent && last < now + AHEAD;
        if began_again {
            self.sent = last;
        }
        began_again
    }

    pub fn answered(&mut self, from: &str, id: &str) -> Option<Response> {
        self.answers.retain(|_, (at, _)| at.elapsed() < ANSWERS);
        self.answers.get(&(from.to_owned(), id.to_owned())).map(|(_, answer)| answer.clone())
    }

    pub fn remember(&mut self, from: &str, id: &str, answer: &Response) {
        if self.answers.len() >= MOST_ANSWERS
            && let Some(oldest) = self.answers.iter().min_by_key(|(_, (at, _))| *at).map(|(key, _)| key.clone())
        {
            self.answers.remove(&oldest);
        }
        self.answers.insert((from.to_owned(), id.to_owned()), (Instant::now(), answer.clone()));
    }
}

/// What a change is to, where a repeated or older one could undo a newer. (An unlink and an
/// import only ever add: taken again, they change nothing. The usage switch keeps its
/// own numbers in its value.)
pub(super) fn place(area: &str, method: &str, item: &str) -> Option<String> {
    match (area, method) {
        ("computers", "PATCH") => Some(format!("name:{item}")),
        ("subagents", _) if item == "import" => None,
        ("instructions" | "queueUse" | "subagents", _) => Some(area.to_owned()),
        _ => None,
    }
}

/// What a change is told where another has been taken since the value it was made on.
pub(super) fn outrun() -> Response {
    Response { status: 409, value: json!({"message": "It changed since you read it."}) }
}

/// Whether the value of `kind` isn't change `seen` of it any more. (None said: it's made now.)
pub(super) fn since(link: &Link, kind: SharedKind, seen: Option<u64>) -> bool {
    seen.is_some_and(|seen| link.shared.get(&kind).map_or(0, |entry| entry.sequence) != seen)
}

pub(super) fn last(link: &Link, computer: &str, place: &str) -> u64 {
    link.extra.get(TAKEN).and_then(|taken| taken[computer][place].as_u64()).unwrap_or(0)
}

pub(super) fn note(link: &mut Link, taking: &Taking) {
    let taken = link.extra.entry(TAKEN.to_owned()).or_insert_with(|| json!({}));
    if !taken.is_object() {
        *taken = json!({});
    }
    let of = &mut taken[&taking.computer];
    if !of.is_object() {
        *of = Value::Object(Map::new());
    }
    of[&taking.place] = json!(taking.at);
}

/// Only the setup's computers have any: a removed one's go with it.
pub(super) fn keep_only(link: &mut Link, computers: &[&str]) {
    let Some(taken) = link.extra.get_mut(TAKEN).and_then(Value::as_object_mut) else { return };
    taken.retain(|computer, _| computers.contains(&computer.as_str()));
    for of in taken.values_mut().filter_map(Value::as_object_mut) {
        of.retain(|place, _| place.strip_prefix("name:").is_none_or(|named| computers.contains(&named)));
    }
    if taken.is_empty() {
        link.extra.shift_remove(TAKEN);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_only_grow_and_go_on_after_the_main_computers() {
        let mut changes = Changes::default();
        assert_eq!([changes.number(100_000), changes.number(100_000), changes.number(100_500)], [100_000, 100_001, 100_500]);
        assert_eq!(changes.number(50_000), 50_000, "its clock was set back");
        assert!(!changes.go_on_from(40_000, 50_000), "one it gave itself");
        assert!(!changes.go_on_from(100_500, 50_000), "further ahead than any is taken");
        assert!(changes.go_on_from(55_000, 50_000));
        assert_eq!([changes.number(50_001), changes.number(50_002), changes.number(60_000)], [55_001, 55_002, 60_000]);
    }
}
