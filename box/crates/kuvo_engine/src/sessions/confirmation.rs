//! Describe the effect of removing sessions before a client proceeds.

use std::{collections::{BTreeMap, BTreeSet}, path::Path};

use http::StatusCode;
use kuvo_server::Refusal;
use serde::Serialize;
use serde_json::{Value, json};

use super::Session;
use crate::{
    Engine,
    session_list::{Observed, agent_rows},
    worktree_notes::{self, Location, Records},
};

const UNDO: &str = "This can’t be undone.";

#[derive(Serialize)]
pub(super) struct Confirmation {
    title: String,
    message: String,
    label: &'static str,
}

/// What deleting several sessions asks first, and each one as it was read where that was asked for.
#[derive(Serialize)]
pub(super) struct Several {
    #[serde(flatten)]
    all: Confirmation,
    #[serde(skip_serializing_if = "Option::is_none")]
    each: Option<BTreeMap<String, Each>>,
}

/// One of several, as it was read.
#[derive(Serialize)]
struct Each {
    /// How it and its side chats were, with its own words: sent back as it is to delete it
    /// (`as_read`).
    was: Value,
    /// When it or a side chat of its was last used, where that's known of all of them.
    #[serde(skip_serializing_if = "Option::is_none")]
    used: Option<u64>,
    pinned: bool,
}

/// The side chats kept beside a conversation, which go with it.
#[derive(Default)]
pub(super) struct Beside {
    /// Every one of them, with when it was last changed.
    pub changed: BTreeMap<String, Option<u64>>,
    pub running: bool,
    used: Vec<Option<u64>>,
}

impl Beside {
    pub(super) fn of(rows: &[Observed], main: &str) -> Self {
        let mut beside = Self::default();
        for Observed { session, running } in rows {
            if session.parent.as_ref().is_none_or(String::is_empty) && session.side_of() == Some(main) {
                beside.changed.insert(session.id.clone(), session.time.updated);
                beside.running |= *running;
                beside.used.push(session.used());
            }
        }
        beside
    }
}

/// How `session` and its side chats are, for `was` in deleting it: what changed, came or started
/// work since then differs. `running`: whether it's at work itself.
pub(super) fn as_read(session: &Session, confirm: &Confirmation, running: bool, beside: &Beside, queue: &str) -> Value {
    let mut was = json!({
        "archived": session.archived(),
        "running": running || beside.running,
        "sides": beside.changed,
        "confirm": confirm,
        "queue": queue,
    });
    if let Some(updated) = session.time.updated {
        was["updated"] = json!(updated);
    }
    was
}

/// Whether each worktree has nothing uncommitted, asked of git once for one answer.
type Clean = BTreeMap<String, bool>;

#[derive(Default)]
struct Worktrees {
    live: usize,
    uncommitted: bool,
    kept: usize,
}

fn title(session: &Session) -> String {
    let name = if session.title.is_empty() {
        "New Session"
    } else {
        &session.title
    };
    format!("Delete “{name}”?")
}

/// What deleting `session` takes with it.
pub(super) async fn one(engine: &Engine, session: &Session) -> Result<Confirmation, Refusal> {
    let records = records(engine).await?;
    let rows = match records.at(session.directory()) {
        Some(_) => agent_rows(engine).await.unwrap_or_default(),
        None => Vec::new(),
    };
    Ok(describe(&[session], 1, &rows, &records, &mut Clean::new()).await)
}

/// What deleting the sessions `ids` takes with them. `each`: each one as it was read too (`Each`),
/// with its own words as `one` says them, from the same reading, and only those still here are
/// counted.
pub(super) async fn many(engine: &Engine, mut ids: BTreeSet<&str>, each: bool) -> Result<Several, Refusal> {
    let rows = agent_rows(engine)
        .await
        .ok_or_else(|| Refusal::new(StatusCode::SERVICE_UNAVAILABLE, "The coding agents aren't answering."))?;
    let mut count = ids.len();
    let mut deleting = Vec::new();
    let mut working = BTreeSet::new();
    for Observed { session, running } in &rows {
        if ids.remove(session.id.as_str()) {
            if session.check_independent().is_ok() {
                deleting.push(session);
                if *running {
                    working.insert(session.id.as_str());
                }
            } else {
                count -= 1;
            }
        }
    }
    if deleting.is_empty() {
        return Err(Refusal::new(StatusCode::NOT_FOUND, "None of them is here."));
    }
    let records = records(engine).await?;
    let mut clean = Clean::new();
    let mut own = None;
    if each {
        count = deleting.len();
        let mut words = BTreeMap::new();
        for session in &deleting {
            let confirm = describe(&[*session], 1, &rows, &records, &mut clean).await;
            let beside = Beside::of(&rows, &session.id);
            let queue = engine.queues.archive_state(&session.id).await
                .map_err(|error| Refusal::new(StatusCode::SERVICE_UNAVAILABLE, error.to_string()))?;
            let was = as_read(session, &confirm, working.contains(session.id.as_str()), &beside, &queue);
            let used = beside.used.iter().copied().chain([session.used()]).collect::<Option<Vec<_>>>()
                .and_then(|times| times.into_iter().max());
            words.insert(session.id.clone(), Each { was, used, pinned: session.pinned() });
        }
        own = Some(words);
    }
    Ok(Several { all: describe(&deleting, count, &rows, &records, &mut clean).await, each: own })
}

async fn records(engine: &Engine) -> Result<Records, Refusal> {
    worktree_notes::read(&engine.home)
        .await
        .map_err(|error| Refusal::new(StatusCode::SERVICE_UNAVAILABLE, error.to_string()))
}

async fn describe(
    deleting: &[&Session],
    count: usize,
    rows: &[Observed],
    records: &Records,
    clean: &mut Clean,
) -> Confirmation {
    let asked = deleting
        .iter()
        .map(|session| session.id.as_str())
        .collect::<BTreeSet<_>>();
    let mut roots = BTreeSet::new();
    let mut worktrees = Worktrees::default();
    for session in deleting {
        let Some((tree, location)) = records.at(session.directory()) else {
            continue;
        };
        if !roots.insert(&tree.root) {
            continue;
        }
        let there = rows.iter().filter(|row| {
            row.session.check_independent().is_ok()
                && Path::new(row.session.directory()).starts_with(&tree.root)
        });
        let others = there
            .clone()
            .filter(|row| !asked.contains(row.session.id.as_str()));
        match location {
            Location::Removed => {
                if tree
                    .snapshot
                    .as_ref()
                    .is_some_and(|commit| !commit.is_empty())
                    && others.count() == 0
                {
                    worktrees.kept += 1;
                }
            }
            Location::Live => {
                if others.clone().any(|row| !row.session.archived()) {
                    continue;
                }
                worktrees.live += 1;
                if others.count() == 0 && !worktrees.uncommitted {
                    let clean = match clean.get(&tree.root) {
                        Some(clean) => *clean,
                        None => {
                            let found = crate::start_session::git(
                                Path::new(&tree.root),
                                &["status", "--porcelain", "--untracked-files=normal"],
                            )
                            .await
                            .is_some_and(|status| status.is_empty());
                            clean.insert(tree.root.clone(), found);
                            found
                        }
                    };
                    worktrees.uncommitted = !clean || there.clone().any(|row| row.running);
                }
            }
        }
    }

    let (title, message) = if count == 1
        && let [session] = deleting
    {
        let message = if worktrees.uncommitted {
            "Its worktree and changes that weren’t committed are deleted too."
        } else if worktrees.live != 0 {
            "Its worktree is deleted too."
        } else if worktrees.kept != 0 {
            "The changes kept to restore its worktree are deleted too."
        } else {
            UNDO
        };
        (title(session), message.to_owned())
    } else {
        let mut message = String::from("Their messages and undo snapshots go too.");
        if worktrees.live > 0 {
            message.push_str(if worktrees.live == 1 {
                " The worktree they were in is deleted too"
            } else {
                " The worktrees they were in are deleted too"
            });
            message.push_str(if worktrees.uncommitted {
                ", with changes that weren’t committed."
            } else {
                "."
            });
        }
        if worktrees.kept > 0 {
            message.push_str(if worktrees.kept == 1 {
                " The changes kept to restore their worktree go too."
            } else {
                " The changes kept to restore their worktrees go too."
            });
        }
        message.push(' ');
        message.push_str(UNDO);
        (format!("Delete {count} sessions?"), message)
    };
    Confirmation {
        title,
        message,
        label: "Delete",
    }
}
