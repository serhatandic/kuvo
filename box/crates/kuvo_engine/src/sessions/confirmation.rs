//! Describe the effect of removing sessions before a client proceeds.

use std::{collections::{BTreeMap, BTreeSet}, path::Path};

use futures_util::{FutureExt, StreamExt, future::BoxFuture, stream};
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
pub(super) fn as_read(session: &Session, confirm: &Confirmation, running: bool, beside: &Beside) -> Value {
    let mut was = json!({
        "archived": session.archived(),
        "running": running || beside.running,
        "sides": beside.changed,
        "confirm": confirm,
    });
    if let Some(updated) = session.time.updated {
        was["updated"] = json!(updated);
    }
    was
}

/// What only a worktree has, by its folder.
type Clean = BTreeMap<String, Only>;

/// What's nowhere else once a worktree is gone. (Its branch stays.)
#[derive(Clone, Copy, Default)]
struct Only {
    uncommitted: bool,
    /// It's on commits that no branch has.
    loose: bool,
}

impl Only {
    fn with(self, other: Self) -> Self {
        Self { uncommitted: self.uncommitted || other.uncommitted, loose: self.loose || other.loose }
    }

    /// The commit `head` is on no branch, here or as last heard from elsewhere, and has no tag.
    async fn loose(folder: &str, head: &str) -> bool {
        let only = ["rev-list", "--max-count=1", head, "--not", "--branches", "--remotes", "--tags"];
        crate::start_session::git(Path::new(folder), &only).await.is_some_and(|commit| !commit.is_empty())
    }

    async fn live(root: &str) -> Self {
        let status = ["status", "--porcelain", "--untracked-files=normal"];
        let status = crate::start_session::git(Path::new(root), &status).await;
        Self { uncommitted: status.is_none_or(|status| !status.is_empty()), loose: Self::loose(root, "HEAD").await }
    }

    /// Of one put away.
    async fn kept(tree: &worktree_notes::Worktree) -> Self {
        let Some(snapshot) = tree.snapshot.as_deref().filter(|commit| !commit.is_empty()) else { return Self::default() };
        let (Some(_), Some(head)) = (&tree.id, &tree.head) else { return Self { uncommitted: true, loose: false } };
        // (Staged and then put back as it was: that's a change too.)
        let files = [head, snapshot, &format!("{snapshot}^2")].map(|commit| format!("{commit}^{{tree}}"));
        let files = crate::start_session::git(Path::new(&tree.project), &["rev-parse", &files[0], &files[1], &files[2]]).await;
        let same = files.is_some_and(|files| {
            let files: Vec<_> = files.lines().collect();
            files.len() == 3 && files.iter().all(|tree| *tree == files[0])
        });
        Self { uncommitted: !same, loose: Self::loose(&tree.project, head).await }
    }

    /// Of every worktree `sessions` are in, several at a time: there can be a hundred.
    async fn of_all(sessions: &[&Session], records: &Records) -> Clean {
        let mut asks: BTreeMap<&str, BoxFuture<'_, (String, Self)>> = BTreeMap::new();
        for (tree, at) in sessions.iter().filter_map(|session| records.at(session.directory())) {
            asks.entry(&tree.root).or_insert_with(|| {
                async move {
                    let only = match at {
                        Location::Removed => Self::kept(tree).await,
                        Location::Live if Path::new(&tree.root).exists() => Self::live(&tree.root).await,
                        Location::Live => Self::default(),
                    };
                    (tree.root.clone(), only)
                }
                .boxed()
            });
        }
        stream::iter(asks.into_values().collect::<Vec<_>>()).buffer_unordered(8).collect().await
    }
}

#[derive(Default)]
struct Worktrees {
    live: usize,
    lost: Only,
    kept: usize,
    kept_lost: Only,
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
    let clean = Only::of_all(&[session], &records).await;
    Ok(describe(&[session], 1, &rows, &records, &clean))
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
    let clean = Only::of_all(&deleting, &records).await;
    let mut own = None;
    if each {
        count = deleting.len();
        let mut words = BTreeMap::new();
        for session in &deleting {
            let confirm = describe(&[*session], 1, &rows, &records, &clean);
            let beside = Beside::of(&rows, &session.id);
            let was = as_read(session, &confirm, working.contains(session.id.as_str()), &beside);
            let used = beside.used.iter().copied().chain([session.used()]).collect::<Option<Vec<_>>>()
                .and_then(|times| times.into_iter().max());
            words.insert(session.id.clone(), Each { was, used, pinned: session.pinned() });
        }
        own = Some(words);
    }
    Ok(Several { all: describe(&deleting, count, &rows, &records, &clean), each: own })
}

async fn records(engine: &Engine) -> Result<Records, Refusal> {
    worktree_notes::read(&engine.home)
        .await
        .map_err(|error| Refusal::new(StatusCode::SERVICE_UNAVAILABLE, error.to_string()))
}

fn describe(
    deleting: &[&Session],
    count: usize,
    rows: &[Observed],
    records: &Records,
    clean: &Clean,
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
                if others.count() != 0 {
                    continue;
                }
                let only = clean.get(&tree.root).copied().unwrap_or_default();
                if only.uncommitted || only.loose {
                    worktrees.kept += 1;
                    worktrees.kept_lost = worktrees.kept_lost.with(only);
                }
            }
            // (Its folder is gone already: nothing goes with the session.)
            Location::Live if !Path::new(&tree.root).exists() => {}
            Location::Live => {
                if others.clone().any(|row| !row.session.archived()) {
                    continue;
                }
                worktrees.live += 1;
                if others.count() == 0 {
                    let mut only = clean.get(&tree.root).copied().unwrap_or_default();
                    only.uncommitted |= there.clone().any(|row| row.running);
                    worktrees.lost = worktrees.lost.with(only);
                }
            }
        }
    }

    let (title, message) = if count == 1
        && let [session] = deleting
    {
        let message = match (worktrees.live, worktrees.lost, worktrees.kept, worktrees.kept_lost) {
            (1.., Only { uncommitted: true, loose: true }, ..) => "Its worktree is deleted too, with changes that weren’t committed and commits that are on no branch.",
            (1.., Only { uncommitted: true, .. }, ..) => "Its worktree and changes that weren’t committed are deleted too.",
            (1.., Only { loose: true, .. }, ..) => "Its worktree and commits that are on no branch are deleted too.",
            (1.., ..) => "Its worktree is deleted too.",
            (_, _, 1.., Only { uncommitted: true, loose: true }) => "The changes kept to restore its worktree are deleted too, with commits that are on no branch.",
            (_, _, 1.., Only { uncommitted: true, .. }) => "The changes kept to restore its worktree are deleted too.",
            (_, _, 1.., _) => "Commits of its worktree that are on no branch are deleted too.",
            _ => UNDO,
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
            message.push_str(match worktrees.lost {
                Only { uncommitted: true, loose: true } => ", with changes that weren’t committed and commits that are on no branch.",
                Only { uncommitted: true, .. } => ", with changes that weren’t committed.",
                Only { loose: true, .. } => ", with commits that are on no branch.",
                _ => ".",
            });
        }
        if worktrees.kept > 0 {
            let their = if worktrees.kept == 1 { "their worktree" } else { "their worktrees" };
            message.push_str(&match worktrees.kept_lost {
                Only { uncommitted: true, loose: true } => format!(" The changes kept to restore {their} go too, with commits that are on no branch."),
                Only { uncommitted: true, .. } => format!(" The changes kept to restore {their} go too."),
                _ => format!(" Commits of {their} that are on no branch go too."),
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
