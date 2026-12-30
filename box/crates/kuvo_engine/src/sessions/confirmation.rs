//! Describe the effect of removing sessions before a client proceeds.

use std::{collections::{BTreeMap, BTreeSet}, path::Path};

use futures_util::{FutureExt, StreamExt, future::BoxFuture, stream};
use http::StatusCode;
use kuvo_server::Refusal;
use kuvo_store::folders::Place;
use serde::Serialize;
use serde_json::{Value, json};

use super::Session;
use crate::{
    Engine,
    session_list::{Observed, agent_rows},
    worktree_notes::{self, Location, Records},
};

use kuvo_protocol::session_menu::UNDO;

#[derive(Serialize)]
pub(super) struct Confirmation {
    title: String,
    message: String,
    label: &'static str,
    /// The worktree that goes with it, exactly as it is now (`WorktreeGit::as_is`, or what was kept
    /// of it): sent back with the answer, only that goes for good. None where the words don't name
    /// all that would: it's kept for a week then.
    #[serde(skip_serializing_if = "Option::is_none")]
    named: Option<String>,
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
#[derive(Clone, Default)]
struct Only {
    uncommitted: bool,
    /// It's on commits that no branch has.
    loose: bool,
    /// What someone can have written there that Git ignores (`.env`, notes).
    beside: BTreeSet<String>,
    /// All of it as it is, for the answer to name.
    as_is: Option<String>,
}

impl Only {
    fn with(mut self, other: Self) -> Self {
        self.beside.extend(other.beside);
        Self { uncommitted: self.uncommitted || other.uncommitted, loose: self.loose || other.loose, beside: self.beside, as_is: other.as_is }
    }

    fn nothing(&self) -> bool {
        !self.uncommitted && !self.loose && self.beside.is_empty()
    }

    /// What Git ignores, by name: “.env”, “notes” and 2 more.
    fn names(&self) -> Option<String> {
        let names: Vec<_> = self.beside.iter().map(|name| format!("“{name}”")).collect();
        match names.as_slice() {
            [one, two, rest @ ..] if rest.len() > 1 => Some(format!("{one}, {two} and {} more", rest.len())),
            names => listed(names),
        }
    }

    /// All of it: changes that weren’t committed, commits that are on no branch and files that aren’t in Git: “.env”.
    fn all(&self) -> Option<String> {
        let mut all = Vec::new();
        all.extend(self.uncommitted.then(|| "changes that weren’t committed".to_owned()));
        all.extend(self.loose.then(|| "commits that are on no branch".to_owned()));
        all.extend(self.names().map(|names| format!("files that aren’t in Git: {names}")));
        listed(&all)
    }

    /// The end of a sentence about what was kept of worktrees that says the first of it already.
    fn more(&self) -> String {
        let more = Self { uncommitted: false, loose: self.uncommitted && self.loose, beside: self.beside.clone(), as_is: None };
        more.all().map(|more| format!(", with {more}")).unwrap_or_default()
    }

    /// The commit `head` is on no branch, here or as last heard from elsewhere, and has no tag.
    async fn loose(folder: &str, head: &str) -> bool {
        let only = ["rev-list", "--max-count=1", head, "--not", "--branches", "--remotes", "--tags"];
        crate::start_session::git(Path::new(folder), &only).await.is_some_and(|commit| !commit.is_empty())
    }

    async fn live(engine: &Engine, tree: &worktree_notes::Worktree) -> Self {
        let root = &tree.root;
        // (First: what changes after it isn't in the words below, and makes it another.)
        let as_is = match (&engine.worktree_git, tree.mark()) {
            (Some(git), Some(mark)) => git.as_is(Path::new(&tree.project), Path::new(root), mark).await,
            _ => None,
        };
        let status = ["status", "--porcelain", "--untracked-files=normal"];
        let status = crate::start_session::git(Path::new(root), &status).await;
        let beside = match &engine.worktree_git {
            Some(git) => git.beside(Path::new(root)).await,
            None => None,
        };
        // (What can't be told isn't in the words: then they don't name all of it.)
        let as_is = as_is.filter(|_| beside.is_some());
        let beside = beside.into_iter().flatten().collect();
        Self { uncommitted: status.is_none_or(|status| !status.is_empty()), loose: Self::loose(root, "HEAD").await, beside, as_is }
    }

    /// Of one put away.
    async fn kept(engine: &Engine, tree: &worktree_notes::Worktree) -> Self {
        let Some(snapshot) = tree.snapshot.as_deref().filter(|commit| !commit.is_empty()) else { return Self::default() };
        let (Some(id), Some(head)) = (&tree.id, &tree.head) else { return Self { uncommitted: true, ..Self::default() } };
        // (Staged and then put back as it was: that's a change too.)
        let files = [head, snapshot, &format!("{snapshot}^2")].map(|commit| format!("{commit}^{{tree}}"));
        let Some(git) = &engine.worktree_git else { return Self { uncommitted: true, ..Self::default() } };
        let project = Path::new(&tree.project);
        let files = git.saved(&engine.home, id, project, &["rev-parse", &files[0], &files[1], &files[2]]).await;
        let same = files.as_ref().is_some_and(|files| {
            let files: Vec<_> = files.lines().collect();
            files.len() == 3 && files.iter().all(|tree| *tree == files[0])
        });
        let only = ["rev-list", "--max-count=1", head, "--not", "--branches", "--remotes", "--tags"];
        let loose = git.saved(&engine.home, id, project, &only).await;
        // After HEAD and the index come the commits only its own history knew.
        let history = git.saved(&engine.home, id, project, &["rev-parse", &format!("{snapshot}^@")]).await;
        let beside = git.kept_beside(&engine.home, project, id, snapshot).await;
        let as_is = (files.is_some() && loose.is_some() && history.is_some() && beside.is_some()).then(|| id.clone());
        let beside = beside.into_iter().flatten().collect();
        let loose = loose.is_some_and(|commit| !commit.is_empty()) || history.is_some_and(|parents| parents.lines().count() > 2);
        Self { uncommitted: !same, loose, beside, as_is }
    }

    /// Of every worktree `sessions` are in, several at a time: there can be a hundred.
    async fn of_all(engine: &Engine, sessions: &[&Session], records: &Records) -> Clean {
        let mut asks: BTreeMap<&str, BoxFuture<'_, (String, Self)>> = BTreeMap::new();
        for (tree, at) in sessions.iter().filter_map(|session| records.at(session.directory())) {
            asks.entry(&tree.root).or_insert_with(|| {
                async move {
                    let only = match at {
                        Location::Removed => Self::kept(engine, tree).await,
                        Location::Live if Path::new(&tree.root).exists() => Self::live(engine, tree).await,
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

fn listed(each: &[String]) -> Option<String> {
    match each {
        [] => None,
        [one] => Some(one.clone()),
        [first @ .., last] => Some(format!("{} and {last}", first.join(", "))),
    }
}

fn title(session: &Session) -> String {
    kuvo_protocol::session_menu::delete_title(&session.title)
}

/// What deleting `session` takes with it.
pub(super) async fn one(engine: &Engine, session: &Session) -> Result<Confirmation, Refusal> {
    let records = records(engine).await?;
    let rows = match records.at(session.directory()) {
        Some(_) => agent_rows(engine).await.unwrap_or_default(),
        None => Vec::new(),
    };
    let clean = Only::of_all(engine, &[session], &records).await;
    let mut confirm=describe(&[session],1,&there(&rows),&records,&clean);
    if let Some(words) = away(engine, session, &records).await? {
        confirm.message.push_str(&words);
    }
    Ok(confirm)
}

async fn away(engine: &Engine, session: &Session, records: &Records) -> Result<Option<String>, Refusal> {
    let Some(places) = engine.project_places() else { return Ok(None) };
    let directory = session.directory();
    let project = records.filed.get(directory).map_or(directory, String::as_str);
    places.trips().deleting(Path::new(project)).await
        .map_err(|_|Refusal::new(StatusCode::CONFLICT,"Kuvo couldn’t check the changes in the project. Try again."))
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
    let clean = Only::of_all(engine, &deleting, &records).await;
    let there = there(&rows);
    let mut folders = BTreeMap::new();
    for session in &deleting {
        if !folders.contains_key(session.directory()) {
            folders.insert(session.directory(), away(engine, session, &records).await?);
        }
    }
    let mut own = None;
    if each {
        count = deleting.len();
        let mut words = BTreeMap::new();
        for session in &deleting {
            let mut confirm = describe(&[*session], 1, &there, &records, &clean);
            if let Some(words)=&folders[session.directory()] {confirm.message.push_str(words);}
            let beside = Beside::of(&rows, &session.id);
            let was = as_read(session, &confirm, working.contains(session.id.as_str()), &beside);
            let used = beside.used.iter().copied().chain([session.used()]).collect::<Option<Vec<_>>>()
                .and_then(|times| times.into_iter().max());
            words.insert(session.id.clone(), Each { was, used, pinned: session.pinned() });
        }
        own = Some(words);
    }
    let mut all=describe(&deleting, count, &there, &records, &clean);
    for words in folders.values().flatten(){all.message.push_str(words);}
    Ok(Several {all,each:own})
}

async fn records(engine: &Engine) -> Result<Records, Refusal> {
    worktree_notes::read(&engine.home)
        .await
        .map_err(|error| Refusal::new(StatusCode::SERVICE_UNAVAILABLE, error.to_string()))
}

/// The main conversations here, each with where it really is.
fn there(rows: &[Observed]) -> Vec<(&Observed, Place)> {
    let mut places = BTreeMap::<&str, Place>::new();
    rows.iter()
        .filter(|row| row.session.check_independent().is_ok())
        .map(|row| {
            let folder = row.session.directory();
            (row, places.entry(folder).or_insert_with(|| Place::of(Path::new(folder))).clone())
        })
        .collect()
}

fn describe(
    deleting: &[&Session],
    count: usize,
    rows: &[(&Observed, Place)],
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
        let there = rows.iter().filter(|(row, place)| {
            tree.place().holds(place) || Path::new(row.session.directory()).starts_with(&tree.root)
        }).map(|(row, _)| *row);
        let others = there
            .clone()
            // (A side chat goes with its conversation.)
            .filter(|row| !asked.contains(row.session.id.as_str()) && !row.session.side_of().is_some_and(|main| asked.contains(main)));
        match location {
            Location::Removed => {
                if others.count() != 0 {
                    continue;
                }
                let only = clean.get(&tree.root).cloned().unwrap_or_default();
                if !only.nothing() {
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
                    let mut only = clean.get(&tree.root).cloned().unwrap_or_default();
                    only.uncommitted |= there.clone().any(|row| row.running);
                    worktrees.lost = worktrees.lost.with(only);
                }
            }
        }
    }

    let (title, message) = if count == 1
        && let [session] = deleting
    {
        let (lost, kept) = (&worktrees.lost, &worktrees.kept_lost);
        let message = if worktrees.live > 0 {
            match (lost, lost.all()) {
                (_, None) => "Its worktree is deleted too.".to_owned(),
                (Only { uncommitted, loose, .. }, Some(all)) if uncommitted != loose && lost.beside.is_empty() => format!("Its worktree and {all} are deleted too."),
                (_, Some(all)) => format!("Its worktree is deleted too, with {all}."),
            }
        } else if worktrees.kept > 0 {
            match kept {
                Only { uncommitted: true, .. } => format!("The changes kept to restore its worktree are deleted too{}.", kept.more()),
                Only { loose: true, .. } => format!("Commits of its worktree that are on no branch are deleted too{}.", kept.more()),
                _ => format!("The files kept to restore its worktree, which aren’t in Git, are deleted too: {}.", kept.names().unwrap_or_default()),
            }
        } else {
            UNDO.to_owned()
        };
        (title(session), message)
    } else {
        let mut message = String::from("Their messages and undo snapshots go too.");
        if worktrees.live > 0 {
            message.push_str(if worktrees.live == 1 {
                " The worktree they were in is deleted too"
            } else {
                " The worktrees they were in are deleted too"
            });
            message.push_str(&worktrees.lost.all().map(|all| format!(", with {all}.")).unwrap_or_else(|| ".".to_owned()));
        }
        if worktrees.kept > 0 {
            let their = if worktrees.kept == 1 { "their worktree" } else { "their worktrees" };
            let kept = &worktrees.kept_lost;
            message.push_str(&match kept {
                Only { uncommitted: true, .. } => format!(" The changes kept to restore {their} go too{}.", kept.more()),
                Only { loose: true, .. } => format!(" Commits of {their} that are on no branch go too{}.", kept.more()),
                _ => format!(" The files kept to restore {their}, which aren’t in Git, go too: {}.", kept.names().unwrap_or_default()),
            });
        }
        message.push(' ');
        message.push_str(UNDO);
        (format!("Delete {count} sessions?"), message)
    };
    // (Several are answered one by one.)
    let named = if deleting.len() == 1 { worktrees.lost.as_is.or(worktrees.kept_lost.as_is) } else { None };
    Confirmation {
        title,
        message,
        label: "Delete",
        named,
    }
}
