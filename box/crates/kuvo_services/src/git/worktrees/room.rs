//! Making room: which worktrees go, when, and each of their steps written down first.
//!
//! A worktree is put away with its folder closed (`kuvo_store::folders`): nobody can start working
//! in it, and whoever is about to waits, then has it brought back. Its folder is renamed before it
//! goes, and looked at once more: whatever a program outside Kuvo changed until then brings the
//! name back, and the worktree stays. The record saying it's put away is what decides: before it,
//! a stop halfway leaves the worktree as it was. After it, only a verified
//! unchanged folder can be deleted.

mod rebuild;

use super::{
    super::put_away::{self, Back, Git, State, Stays, Survey},
    Conversations, Owner, Records, Returned, Saved, Tree, change, read,
};
use kuvo_engine::{WorktreeConversation, WorktreeUse};
use kuvo_store::folders::{Keeper, Place, real};
use serde::{Deserialize, Serialize};
use std::{
    future::Future,
    io,
    path::{Path, PathBuf},
    pin::Pin,
    time::{Duration, SystemTime},
};

/// How long a Git that has a worktree open is waited for.
const GIT_LOOKS: Duration = Duration::from_secs(2);

/// A worktree on its way, as the records keep it until it's there.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub(super) struct Moving {
    pub(super) root: PathBuf,
    pub(super) project: PathBuf,
    pub(super) id: String,
    pub(super) to: To,
    /// Where its folder is meanwhile, beside `root`.
    pub(super) aside: PathBuf,
    /// The checkout beside its place is complete, so a restart can place it as it is.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) ready: bool,
    /// Kuvo's mark in its Git folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) mark: Option<String>,
    /// Only an exact match allows cleanup, including after a restart.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    contents: Option<String>,
    /// Identity of the folder we reserved, independent of its name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    identity: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum To {
    /// Put away, once the records say it is.
    Away,
    /// The worktree tip may itself be in the pack. Readers which use
    /// the manifest anchor as the tip must leave this rollback to us.
    Saving,
    /// Disposable checkout from a live index, with no new registration.
    Resume,
    Back,
    /// Its last session was deleted, and the person agreed to what goes with it: nothing is kept.
    Gone,
    /// Even a previously agreed deletion must check for later edits.
    Removing,
}

/// Which worktrees one round takes, and how.
#[derive(Clone, Copy)]
pub(crate) struct Rule {
    /// For a session that goes on. Without: its last one was deleted, and what's in it is kept too
    /// but where the person agreed to exactly that going.
    pub(crate) keep: bool,
    /// Only where nobody used it for this long.
    pub(crate) unused: Option<Duration>,
    /// Or where its work is merged and nothing changed since, however lately someone was in it.
    pub(crate) or_merged: bool,
    pub(crate) now: SystemTime,
    /// Nobody waits for it.
    pub(crate) low: bool,
}

/// The steps a stop can come after (a test's stops do).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Step {
    Noted,
    Kept,
    Renamed,
    Recorded,
    Deleted,
    Rebuilt,
    MadeAside,
    Moved,
    RecordedBack,
}

/// The exact name a beta gave its saved worktree in the project.
pub(super) fn reference(root: &Path, id: &str) -> String {
    let name: String = root
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' })
        .collect();
    format!("refs/kuvo/worktrees/{name}-{id}")
}

fn aside(root: &Path, to: &str, id: &str) -> PathBuf {
    let name = root.file_name().unwrap_or_default().to_string_lossy();
    root.with_file_name(format!(".{name}.kuvo-{to}-{id}"))
}

fn new_id() -> Result<String, Stays> {
    let mut bytes = [0; 6];
    getrandom::fill(&mut bytes).map_err(|_| Stays::for_now("Kuvo couldn’t name what it keeps."))?;
    Ok(hex::encode(bytes))
}

fn unread(_: impl std::fmt::Debug) -> Stays {
    Stays::for_now("Kuvo couldn’t write down what it does.")
}

pub(super) const NO_SESSION: &str = "No session here goes on in it.";

pub(super) fn in_use(why: WorktreeUse) -> Stays {
    Stays::for_now(match why {
        WorktreeUse::Working => "An agent works in it.",
        WorktreeUse::LeftRunning => "A command runs in it.",
        WorktreeUse::WaitsForYou => "Its session waits for your answer.",
        WorktreeUse::MessageWaits => "A message waits in its session.",
        WorktreeUse::AtLimit => "Its session waits at a usage limit.",
        WorktreeUse::Paused => "Its session is paused.",
        WorktreeUse::Open => "Its session is open.",
    })
}

/// Nothing is in the folder, or it's gone.
pub(super) fn left_empty(root: &Path) -> bool {
    match std::fs::read_dir(root) {
        Ok(mut entries) => entries.next().is_none(),
        Err(error) => error.kind() == io::ErrorKind::NotFound,
    }
}

/// It's certain that nothing is at `path`.
fn not_there(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
}

/// When any of the sessions was last used; none where one doesn't say.
pub(super) fn last_used(rows: &[&WorktreeConversation]) -> Option<SystemTime> {
    rows.iter()
        .map(|row| row.used)
        .collect::<Option<Vec<_>>>()
        .map(|used| SystemTime::UNIX_EPOCH + Duration::from_millis(used.into_iter().max().unwrap_or_default()))
}

/// Refused where a session was used within `unused`, or doesn't say when it last was.
pub(super) fn unused_sessions(rows: &[&WorktreeConversation], unused: Duration, now: SystemTime) -> Result<(), Stays> {
    match last_used(rows) {
        Some(at) if now.duration_since(at).unwrap_or_default() >= unused => Ok(()),
        _ => Err(Stays::for_now("Its session was used not long ago.")),
    }
}

impl Moving {
    fn owns(&self, folder: &Path) -> bool {
        self.identity.as_ref().is_none_or(|expected| identity(folder).as_ref().ok() == Some(expected))
    }
}

impl Saved {
    pub(super) fn pin(&self) -> String {
        self.id.clone().unwrap_or_else(|| {
            use sha2::{Digest, Sha256};
            let name = super::snapshot_ref(&self.tree, self.snapshot.as_deref().unwrap_or_default());
            hex::encode(Sha256::digest(name))
        })
    }
}

impl Owner {
    /// Puts the worktree at `root` away as `rule` says, and answers with what that freed. `rows`:
    /// this computer's conversations as last read. The worktree is as it was where it stays.
    pub(super) async fn put_away(&self, root: &Path, rows: &Conversations, rule: Rule) -> Result<u64, Stays> {
        // (A version the update goes back to couldn't bring it back: it would know nothing of it.)
        if kuvo_store::kuvo_updates::on_trial(&self.home) {
            return Err(Stays::for_now("Kuvo is still checking its update. Try again in a moment."));
        }
        self.recover().await;
        let _one = self.away.lock().await;
        let mut tree = read(&self.home)
            .map_err(|_| unread(()))?
            .worktrees
            .into_iter()
            .find(|tree| tree.root == root)
            .ok_or_else(|| Stays::for_now("It isn’t on this computer any more."))?;
        let closed = self
            .engine
            .folders()
            .close(&tree.root)
            .ok_or_else(|| Stays::for_now("Something works in it."))?;
        self.set_right(&tree.root).await?;
        if left_empty(&tree.root) {
            return self.tidy_leftover(&tree, tree.has_session(rows), false).await.map(|()| 0);
        }
        let _parent = put_away::checkout_parent(&tree.root)?;
        // (Read again: one can have started here since `rows` were, and from now on none can.)
        let rows = self.conversations().await.map_err(|_| Stays::for_now("Its sessions can’t be read right now."))?;
        let here = tree.among(&rows);
        if rule.keep != here.iter().any(|row| row.independent) {
            return Err(Stays::for_now(if rule.keep { NO_SESSION } else { "A session is still in it." }));
        }
        let used = self.engine.worktree_use(&here).await;
        if let Some(why) = used.map_err(|_| Stays::for_now("Kuvo can’t tell whether an agent works in it."))? {
            return Err(in_use(why));
        }
        if let Some(unused) = rule.unused {
            unused_sessions(&here, unused, rule.now)?;
        }
        self.programs(&tree.root, &tree.root).await?;
        let git = Git { low: rule.low };
        let state = put_away::state(git, &tree.project, &tree.root).await?;
        tree.mark = Some(self.ours(&tree, &state.gitdir, rule.keep).await?);
        let survey = put_away::survey(git, &tree.root, rule.now).await?;
        let lately = rule.unused.is_some_and(|unused| rule.now.duration_since(survey.newest).unwrap_or_default() < unused);
        if lately && !(rule.or_merged && super::auto::is_merged(&tree).await) {
            return Err(Stays::for_now("Its files changed not long ago."));
        }
        // (After it was looked through: whatever changes from here on is another, or found below.)
        let goes = match (&tree.named, &tree.mark) {
            (Some(named), Some(mark)) if !rule.keep && tree.taken_over != Some(true) => {
                *named == put_away::as_is(git, &tree.root, &state, &survey, mark).await?
                    // (No question names commits that only its own history has.)
                    && put_away::unnamed(git, &tree.root, &state).await?.is_empty()
            }
            _ => false,
        };
        if !goes {
            put_away::check_fetch(git, &tree.project).await?;
        }

        let id = new_id()?;
        let moving = Moving {
            aside: aside(&tree.root, "away", &id),
            ready: false,
            root: tree.root.clone(),
            project: tree.project.clone(),
            id,
            to: To::Saving,
            contents: None, identity: Some(identity(&tree.root).map_err(unread)?),
            mark: tree.mark.clone(),
        };
        let noted = moving.clone();
        change(&self.home, |records| records.moving.push(noted)).await.map_err(|_| unread(()))?;
        self.at(Step::Noted).await;
        let wanted = || closed.wanted();
        let (gone, cost) = match self.take(git, &tree, &moving, &state, &survey, !goes, &wanted).await {
            Ok(gone) => gone,
            Err(stays) => {
                self.undo(&moving).await;
                return Err(stays);
            }
        };
        let admin = put_away::allocated(&state.gitdir).unwrap_or_default();
        self.at(Step::Recorded).await;
        if !self.release(&gone).await { return Ok(0); }
        // (Whoever waits for it can have it back now: the rest is about the folder set aside.)
        drop(closed);
        self.delete(&gone).await;
        if !not_there(&gone.aside) { return Ok(0); }
        let removed = survey.bytes.saturating_add(if not_there(&state.gitdir) { admin } else { 0 });
        Ok(removed.saturating_sub(cost))
    }

    /// Everything until the records say it's put away. Any refusal is undone by the caller. `keep`:
    /// whether what's in it is kept.
    #[allow(clippy::too_many_arguments)]
    async fn take(
        &self,
        git: Git,
        tree: &Tree,
        moving: &Moving,
        state: &State,
        survey: &Survey,
        keep: bool,
        wanted: &(dyn Fn() -> bool + Sync),
    ) -> Result<(Moving, u64), Stays> {
        let still = || if wanted() { Err(Stays::for_now("Its session goes on.")) } else { Ok(()) };
        let kept = if keep {
            let kept = put_away::keep(git, &self.home, &tree.project, &tree.root, &moving.id, state, Some(survey));
            Some(kept.await?)
        } else {
            None
        };
        self.at(Step::Kept).await;
        still()?;
        let contents = put_away::contents(git, &tree.root, survey).await?;
        let mut noted = false;
        change(&self.home, |records| {
            if let Some(row) = records.moving.iter_mut().find(|row| **row == *moving) {
                row.contents = Some(contents.clone());
                noted = true;
            }
        }).await.map_err(|_| unread(()))?;
        if !noted || !moving.owns(&tree.root) { return Err(unread(())); }
        still()?;
        rename(&tree.root, &moving.aside).map_err(|_| Stays::for_now("A program has it open."))?;
        self.at(Step::Renamed).await;
        // Until now a program outside Kuvo could still have written in it.
        self.programs(&moving.aside, &tree.root).await?;
        put_away::unchanged(git, &moving.aside, state, survey).await?;
        still()?;

        let mut gone = moving.clone();
        gone.contents = Some(contents);
        if !keep {
            gone.to = To::Removing;
        }
        let mut saved = tree.clone();
        saved.detached = state.on.is_none().then_some(true);
        if let Some(on) = &state.on {
            saved.branch.clone_from(on);
        }
        let cost = kept.as_ref().map_or(0, |saved| saved.bytes);
        let (end, bytes, head) = (gone.clone(), survey.bytes, state.head.clone());
        change(&self.home, move |records| {
            records.let_go(&saved);
            if let Some(kept) = kept {
                records.restorable.push(Saved {
                    tree: saved,
                    head,
                    snapshot: Some(kept.commit),
                    private: true,
                    id: Some(end.id.clone()),
                    at: Some(kuvo_store::now_ms_u64()),
                    bytes: Some(bytes),
                    alone_since: None,
                });
            }
            records.over(&end);
            records.moving.push(end);
        })
        .await
        .map_err(|_| unread(()))?;
        Ok((gone, cost))
    }

    /// Refused where a program works in the folder, which was at `was`.
    async fn programs(&self, folder: &Path, was: &Path) -> Result<(), Stays> {
        let folders = [folder.to_owned(), was.to_owned()];
        let found = tokio::task::spawn_blocking(move || {
            let working = || -> io::Result<Option<String>> {
                for folder in &folders {
                    if folder.exists() && let Some(name) = kuvo_os::process::working_in(folder)? {
                        return Ok(Some(name));
                    }
                }
                Ok(None)
            };
            // (Git mostly only looks, for Kuvo's own pages too: it's over in a moment.)
            let until = std::time::Instant::now() + GIT_LOOKS;
            loop {
                match working()? {
                    Some(name) if name == "git" && std::time::Instant::now() < until => std::thread::sleep(Duration::from_millis(50)),
                    found => return Ok::<_, io::Error>(found),
                }
            }
        })
        .await;
        match found {
            Ok(Ok(None)) => Ok(()),
            Ok(Ok(Some(name))) => Err(Stays::for_now(format!("{name} has it open."))),
            _ => Err(Stays::for_now("Kuvo can’t tell whether a program has it open.")),
        }
    }

    /// COMPAT(2027-03-11): the beta wrote its ref before recording the
    /// snapshot. A stop in that gap leaves only the move and its exact name.
    async fn undo_beta_ref(&self, moving: &Moving) -> Result<(), String> {
        let git = Git { low: true };
        let project = &moving.project;
        let name = reference(&moving.root, &moving.id);
        let found = git.text(project, &["for-each-ref", "--format=%(refname) %(objectname) %(symref)", &name]).await?;
        if found.is_empty() { return Ok(()); }
        let Some(commit) = found.strip_prefix(&format!("{name} ")) else { return Err(found) };
        if !commit.bytes().all(|c| c.is_ascii_hexdigit()) { return Err(found); }
        let subject = git.text(project, &["show", "-s", "--format=%ce %s", commit]).await?;
        if subject != "kuvo-code@localhost A worktree Kuvo put away" {
            return Err("The old worktree reference changed.".into());
        }
        if kuvo_store::kuvo_updates::on_trial(&self.home) { return Err("Update still on trial.".into()); }
        let store = put_away::Store::new(&self.home, project, &moving.id);
        store.pin(git, commit, None).await?;
        git.write(project, &["update-ref", "--no-deref", "-d", &name, commit], &[]).await?;
        Ok(())
    }

    /// The worktree is where it was, and nothing says it was to go. What was kept of it goes last, and
    /// only once the whole worktree is at its place.
    async fn undo(&self, moving: &Moving) {
        // (Its folder is deleted only once the worktrees here no longer have it. So where they do, it's
        // whole. Where they don't, the row that says it's put away can be one nobody can read now, and
        // what's set aside half deleted: nothing of it is touched.)
        let whole = read(&self.home)
            .is_ok_and(|records| records.worktrees.iter().any(|tree| tree.root == moving.root && tree.mark == moving.mark));
        if !whole {
            eprintln!("A worktree was put away and its row can't be read: {} stays as it is.", moving.aside.display());
            return;
        }
        let Ok(parent) = put_away::checkout_parent(&moving.root) else { return };
        let git = Git { low: true };
        let store = put_away::Store::new(&self.home, &moving.project, &moving.id);
        if self.undo_beta_ref(moving).await.is_err() { return; }
        let Ok(kept) = store.unfinished(git).await else { return };
        let aside = !not_there(&moving.aside);
        let checkout = if aside { &moving.aside } else { &moving.root };
        if let Some((snapshot, head)) = &kept {
            // A rename preserves working files, but the index lives in
            // the registration. Git may have pruned it during the stop.
            let dir = put_away::aside_dir(git, &moving.project, &moving.root, checkout, moving.mark.as_deref()).await;
            let Ok(objects) = store.reading() else { return };
            let intact = if let Some(dir) = dir && moving.owns(checkout) && put_away::underway(&dir).is_ok() {
                put_away::same_index(git, &moving.project, &dir, &format!("{snapshot}^2^{{tree}}"), &objects).await
            } else { false };
            let complete = if aside && intact {
                match &moving.contents {
                    Some(expected) => put_away::still_same(git, checkout, expected).await,
                    // The live caller can roll back an outside edit.
                    // Earlier versions recorded no proof for recovery.
                    None => moving.to == To::Saving,
                }
            } else { !aside };
            if !intact || !complete {
                if !left_empty(&moving.root) || store.pin(git, snapshot, None).await.is_err() { return; }
                // Keep the move until any surviving aside has been checked.
                if change(&self.home, |records| {
                    let Some(tree) = records.worktrees.iter()
                        .find(|tree| tree.root == moving.root && tree.mark == moving.mark).cloned() else { return };
                    records.let_go(&tree);
                    records.restorable.push(Saved {
                        tree, head: head.clone(), private: true, snapshot: Some(snapshot.clone()), id: Some(moving.id.clone()),
                        at: Some(kuvo_store::now_ms_u64()), bytes: Some(0), alone_since: None,
                    });
                    if !aside { records.over(moving); }
                }).await.is_ok() && aside {
                    self.finish(moving).await;
                }
                return;
            }
        }
        if aside {
            if !moving.owns(&moving.aside) || parent.check().is_err() { return; }
            // (Something can have made its folder again meanwhile, empty.)
            let _ = std::fs::remove_dir(&moving.root);
            if !not_there(&moving.root) || rename(&moving.aside, &moving.root).is_err() {
                eprintln!("A worktree set aside couldn't have its name back: {}", moving.aside.display());
                return;
            }
            if kuvo_os::files::sync_dir(moving.root.parent().unwrap()).is_err() { return; }
        }
        if store.drop_pin(git, kept.as_ref().map(|(commit, _)| commit.as_str())).await.is_err()
            || put_away::forget(&self.home, &moving.id).is_err()
        {
            return;
        }
        let _ = change(&self.home, |records| records.over(moving)).await;
    }

    /// One that stays, whose folder is still set aside, gets its name back. Refused where it can't yet:
    /// what's in it isn't gone, so nothing else is made in its place.
    async fn set_right(&self, root: &Path) -> Result<(), Stays> {
        let halfway = || -> Result<_, Stays> {
            let records = read(&self.home).map_err(|_| unread(()))?;
            let here = records.worktrees.iter().any(|tree| tree.root == root);
            let moving = records.moving.iter().find(|moving| here && matches!(moving.to, To::Away | To::Saving | To::Resume) && moving.root == root).cloned();
            if here && moving.is_none() && !records.moves_read(root) && left_empty(root) {
                return Err(unread(()));
            }
            Ok(moving.map(|moving| (records, moving)))
        };
        if let Some((records, moving)) = halfway()? {
            self.recover_one(&records, &moving).await;
            if halfway()?.is_some() {
                return Err(Stays::for_now("Its folder can’t be put back just now. Nothing in it is lost."));
            }
        }
        Ok(())
    }

    /// Whether what the records know of a worktree from before there were marks says it's Kuvo's: it's
    /// in the folder Kuvo makes them in, and a session is in it.
    pub(super) fn old_ones_are_kuvos(&self, tree: &Tree, has_session: bool) -> bool {
        has_session && Place::of(&self.engine.worktrees_home()).holds(&Place::of(&tree.root))
    }

    /// The mark of the worktree whose own Git folder is `gitdir`: the one Kuvo recorded. Refused
    /// where it isn't Kuvo's, or that can't be told.
    pub(super) async fn ours(&self, tree: &Tree, gitdir: &Path, has_session: bool) -> Result<String, Stays> {
        let cant_tell = || Stays::until_changed("Kuvo can’t tell whether it made it.");
        let found = kuvo_engine::mark(gitdir).map_err(|_| cant_tell())?;
        if let Some(mark) = &tree.mark {
            return if found.as_ref() == Some(mark) { Ok(mark.clone()) } else { Err(Stays::until_changed("Kuvo didn’t make what’s in its folder now.")) };
        }
        if !self.old_ones_are_kuvos(tree, has_session) {
            return Err(cant_tell());
        }
        let mark = match found {
            Some(mark) => mark,
            None => {
                let mark = kuvo_engine::new_mark().map_err(unread)?;
                kuvo_engine::set_mark(gitdir, &mark).map_err(unread)?;
                mark
            }
        };
        let (root, noted) = (&tree.root, mark.clone());
        change(&self.home, |records| {
            for tree in records.worktrees.iter_mut().filter(|tree| &tree.root == root) {
                tree.mark = Some(noted.clone());
                tree.taken_over = Some(true);
            }
        })
        .await
        .map_err(|_| unread(()))?;
        Ok(mark)
    }

    /// COMPAT(2027-03-11): Import earlier snapshots once the update can stay.
    /// Repeating either side of the deletion is safe. An absent project is retried
    /// by the next sweep. Its row must outlive even the week's spare copy.
    pub(super) async fn move_snapshots(&self) -> Result<(), kuvo_server::Refusal> {
        if kuvo_store::kuvo_updates::on_trial(&self.home) { return Ok(()); }
        let _one = self.away.lock().await;
        let records = read(&self.home)?;
        // Its project might have been offline at startup.
        for moving in &records.moving {
            if matches!(moving.to, To::Away | To::Saving | To::Resume) && records.worktrees.iter().any(|tree| tree.root == moving.root)
                && moving.project.is_dir() && moving.root.parent().is_some_and(Path::is_dir)
            {
                self.recover_one(&records, moving).await;
            }
        }
        // Check every base in a project with a single Git invocation.
        let git = Git { low: true };
        let mut listed = std::collections::BTreeMap::new();
        self.retry_import.lock().unwrap_or_else(|e| e.into_inner()).retain(|_, at| at.elapsed() < super::auto::AGAIN);
        for saved in records.restorable.iter().chain(records.returned.iter().map(|row| &row.saved)) {
            let Some(commit) = &saved.snapshot else { continue };
            let project = &saved.tree.project;
            if !project.is_dir() { continue; }
            if !saved.private {
                let pin = saved.pin();
                if self.retry_import.lock().unwrap_or_else(|e| e.into_inner()).contains_key(&pin) { continue; }
                if let Err(error) = self.move_snapshot(saved).await {
                    self.retry_import.lock().unwrap_or_else(|e| e.into_inner()).insert(pin, std::time::Instant::now());
                    eprintln!("A saved worktree couldn't be moved yet: {error}");
                }
                continue;
            }
            if !listed.contains_key(project) {
                listed.insert(project.clone(), put_away::Store::existing(git, project).await);
            }
            if let Ok(refs) = &listed[project] {
                let store = put_away::Store::new(&self.home, project, &saved.pin());
                if let Err(error) = store.pin(git, commit, Some(refs)).await {
                    eprintln!("A saved worktree's base couldn't be checked: {error}");
                }
            }
        }
        Ok(())
    }

    async fn move_snapshot(&self, saved: &Saved) -> Result<(), String> {
        let git = Git { low: true };
        let project = &saved.tree.project;
        let Some(commit) = &saved.snapshot else { return Ok(()) };
        let name = match &saved.id {
            Some(id) => reference(&saved.tree.root, id),
            None => super::snapshot_ref(&saved.tree, commit),
        };
        let store = put_away::Store::new(&self.home, project, &saved.pin());
        store.pin(git, commit, None).await?;
        let current = git.text(project, &["for-each-ref", "--format=%(refname) %(objectname) %(symref)", &name]).await?;
        if current == format!("{name} {commit}") {
            git.write(project, &["update-ref", "--no-deref", "-d", &name, commit], &[]).await?;
        }
        change(&self.home, |records| {
            for row in records.restorable.iter_mut().chain(records.returned.iter_mut().map(|row| &mut row.saved)) {
                if row.tree.root == saved.tree.root && row.snapshot == saved.snapshot && row.id == saved.id {
                    row.private = true;
                }
            }
        }).await.map_err(|_| "Couldn't record the move.".to_owned())
    }

    /// What was kept of it goes. (Never its branch.)
    pub(super) async fn forget(&self, saved: &Saved) -> bool {
        let _one = self.away.lock().await;
        if let Some(commit) = &saved.snapshot {
            let store = put_away::Store::new(&self.home, &saved.tree.project, &saved.pin());
            // The beta ref must be retired first wherever it could still exist.
            if !saved.private && !store.project_gone() { return false; }
            if store.drop_pin(Git { low: true }, Some(commit)).await.is_err() { return false; }
        }
        saved.id.as_deref().is_none_or(|id| put_away::forget(&self.home, id).is_ok())
    }

    /// Puts it away, and keeps why it stays where only something about it can change that: the
    /// Storage page says so, and a sweep doesn't look it through again at once.
    pub(super) async fn put_away_noted(&self, root: &Path, rows: &Conversations, rule: Rule) -> Result<u64, Stays> {
        let gone = self.put_away(root, rows, rule).await;
        let mut stays = self.stays.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        match &gone {
            Err(why) if !why.for_now => stays.insert(root.to_owned(), (std::time::Instant::now(), why.clone())),
            _ => stays.remove(root),
        };
        gone
    }

    /// Why it was found to stay, for the hour after.
    pub(super) fn stays_because(&self, root: &Path) -> Option<String> {
        let stays = self.stays.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        stays.get(root).filter(|(at, _)| at.elapsed() < super::auto::AGAIN).map(|(_, stays)| stays.why.clone())
    }

    /// The recorded snapshot survives regardless of what happened to
    /// the old folder. A changed or unreadable folder is additional work,
    /// never a substitute for the complete saved checkout.
    async fn release(&self, moving: &Moving) -> bool {
        let git = Git { low: true };
        let Ok(parent) = put_away::checkout_parent(&moving.root) else { return false };
        if let Some(expected) = &moving.contents
            && moving.owns(&moving.aside)
            && put_away::aside_dir(git, &moving.project, &moving.root, &moving.aside, moving.mark.as_deref()).await.is_some()
            && put_away::still_same(git, &moving.aside, expected).await
            && parent.check().is_ok()
        {
            let index = match moving.to {
                To::Gone | To::Removing => Ok(put_away::Index::AgreedDeletion),
                _ => put_away::Store::new(&self.home, &moving.project, &moving.id).saved_index(),
            };
            if let Ok(index) = index
                && put_away::unregister(git, &moving.project, &moving.root, moving.mark.as_deref(), index).await.is_ok()
            {
                return parent.check().is_ok();
            }
        }
        // A late staged edit may exist only in the old registration.
        // Reconnect it at the new name before allowing a fresh checkout.
        let recovered = recovered(moving);
        if !not_there(&moving.aside) && moving.owns(&moving.aside)
            && (parent.check().is_err() || preserve(&moving.aside, &recovered).is_err())
        {
            return false;
        }
        if !not_there(&recovered) && moving.owns(&recovered)
            && let Some(mark) = moving.mark.as_deref()
            && put_away::aside_dir(git, &moving.project, &moving.root, &recovered, Some(mark)).await.is_some()
            && put_away::keep_aside(git, &moving.project, &moving.root, &recovered, mark).await.is_err()
        {
            return false;
        }
        let _ = change(&self.home, |records| records.over(moving)).await;
        false
    }

    async fn finish(&self, moving: &Moving) {
        if self.release(moving).await { self.delete(moving).await; }
    }

    async fn delete(&self, moving: &Moving) {
        if !moving.owns(&moving.aside) { return; }
        let aside = moving.aside.clone();
        let deleted = put_away::on_own_thread(true, move || put_away::remove(&aside)).await;
        self.at(Step::Deleted).await;
        if !matches!(deleted, Ok(Ok(()))) {
            eprintln!("What's left of a worktree couldn't be deleted yet: {}", moving.aside.display());
            return;
        }
        let _ = change(&self.home, |records| records.over(moving)).await;
    }

    /// A missing folder can still have an index and an operation in Git.
    /// Only someone entering the worktree needs its files back now.
    async fn tidy_leftover(&self, tree: &Tree, has_session: bool, enter: bool) -> Result<(), Stays> {
        // (Its disk isn't connected, say. With no session left, nobody misses its project either.)
        if !tree.root.parent().is_some_and(Path::is_dir) || has_session && !tree.project.is_dir() {
            return Err(Stays::until_changed("Its folder isn’t there now."));
        }
        let parent = put_away::checkout_parent(&tree.root)?;
        let git = Git { low: true };
        let mut saved = tree.clone();
        let mut head = None;
        // (Someone else's, whose folder is gone too, is theirs: nothing of it is taken for this one.)
        let registered = put_away::registered(git, &tree.project, &tree.root).await;
        saved.mark = match &registered {
            Some(gitdir) => self.ours(tree, gitdir, has_session).await.ok(),
            None => None,
        };
        if saved.mark.is_some() && let Ok(listed) = git.text(&tree.project, &["worktree", "list", "--porcelain"]).await {
            let root = real(&tree.root);
            let block = listed.split("\n\n").find(|block| {
                block.lines().next().and_then(|line| line.strip_prefix("worktree ")).is_some_and(|path| real(Path::new(path)) == root)
            });
            for line in block.into_iter().flat_map(str::lines) {
                if line.starts_with("locked") {
                    return Err(Stays::until_changed("It’s locked in Git."));
                } else if let Some(commit) = line.strip_prefix("HEAD ") {
                    head = Some(commit.to_owned());
                } else if let Some(branch) = line.strip_prefix("branch refs/heads/") {
                    saved.branch = branch.to_owned();
                } else if line == "detached" {
                    saved.detached = Some(true);
                }
            }
        }
        if saved.mark.is_some() && head.is_none() {
            return Err(Stays::for_now("Git can’t read its last commit."));
        }
        if head.is_none() {
            let branch = format!("refs/heads/{}^{{commit}}", tree.branch);
            head = git.text(&tree.project, &["rev-parse", "--verify", "--quiet", &branch]).await.ok();
        }
        if has_session && head.is_none() {
            return Err(Stays::until_changed("Git doesn’t have its last commit any more."));
        }
        let mut snapshot = None;
        let mut id = None;
        if let (Some(gitdir), Some(mark), Some(head)) = (&registered, &saved.mark, &head) {
            if kuvo_store::kuvo_updates::on_trial(&self.home) { return Err(unread(())); }
            if let Some(resume) = put_away::resume(git, &tree.project, gitdir, enter).await? {
                parent.check().map_err(unread)?;
                self.rebuild(resume, &saved, gitdir, mark).await?;
                self.tell_back(tree, &put_away::Came::default(), None, true).await;
                return Ok(());
            }
            let state = State::leftover(gitdir, head)?;
            put_away::check_fetch(git, &tree.project).await?;
            let key = new_id()?;
            let moving = Moving {
                root: tree.root.clone(), project: tree.project.clone(), id: key.clone(), to: To::Saving,
                aside: aside(&tree.root, "away", &key), ready: false, mark: saved.mark.clone(), contents: None, identity: None,
            };
            change(&self.home, |records| records.moving.push(moving)).await.map_err(|_| unread(()))?;
            let kept = put_away::keep(git, &self.home, &tree.project, &tree.root, &key, &state, None).await?;
            self.at(Step::Kept).await;
            if !left_empty(&tree.root) || State::leftover(gitdir, head)? != state {
                return Err(Stays::for_now("It changed while it was being put away."));
            }
            snapshot = Some(kept.commit);
            id = Some(key);
        }
        let _ = std::fs::remove_dir(&tree.root);
        let mark = saved.mark.clone();
        let index = id.as_ref().map(|id| put_away::Store::new(&self.home, &tree.project, id).saved_index())
            .transpose().map_err(unread)?;
        change(&self.home, move |records| {
            records.let_go(&saved);
            if let Some(id) = &id {
                records.moving.retain(|row| row.root != saved.root || row.id != *id);
            }
            if let Some(head) = head {
                let at = Some(kuvo_store::now_ms_u64());
                records.restorable.push(Saved { tree: saved, head, private: snapshot.is_some(), snapshot, id, at, bytes: Some(0), alone_since: None });
            }
        })
        .await
        .map_err(|_| unread(()))?;
        if let Some(index) = index {
            put_away::unregister(git, &tree.project, &tree.root, mark.as_deref(), index).await.map_err(Stays::for_now)?;
        }
        Ok(())
    }

    /// What a stop left halfway is finished, or undone. Once, before anything else is moved.
    pub(super) async fn recover(&self) {
        self.recovered
            .get_or_init(|| async {
                let _one = self.away.lock().await;
                let Ok(records) = read(&self.home) else { return };
                for moving in &records.moving {
                    self.recover_one(&records, moving).await;
                }
            })
            .await;
    }

    async fn recover_one(&self, records: &Records, moving: &Moving) {
        // (Its disk isn't connected: nobody knows yet what's there.)
        let Ok(_parent) = put_away::checkout_parent(&moving.root) else { return };
        let away = records.restorable.iter().chain(records.returned.iter().map(|row| &row.saved))
            .any(|saved| saved.id.as_deref() == Some(&moving.id));
        match moving.to {
            To::Gone | To::Removing => self.finish(moving).await,
            To::Away | To::Saving if away => self.finish(moving).await,
            To::Away | To::Saving => self.undo(moving).await,
            To::Resume => { let _ = self.finish_resume(moving).await; }
            To::Back => {
                let git = Git { low: false };
                if moving.ready && !not_there(&moving.aside) {
                    let Some(mark) = moving.mark.as_deref() else { return };
                    if put_away::place(git, &moving.project, &moving.aside, &moving.root, mark).await.is_err() {
                        return;
                    }
                } else if not_there(&moving.aside) && !left_empty(&moving.root) && let Some(mark) = moving.mark.as_deref() {
                    if put_away::finish_move(git, &moving.project, &moving.aside, &moving.root, mark).await.is_err() {
                        return;
                    }
                }
                // (Someone else can have made one at its place meanwhile: only the one Kuvo marked.)
                let there = put_away::gitdir_of(git, &moving.project, &moving.root).await;
                let mark = there.and_then(|gitdir| kuvo_engine::mark(&gitdir).ok());
                if mark.is_none() && not_there(&moving.aside) && !left_empty(&moving.root) {
                    // (What's at its place can't be told now: it's asked again.)
                    return;
                }
                let whole = not_there(&moving.aside) && moving.mark.is_some() && mark.is_some_and(|mark| mark == moving.mark);
                if whole {
                    let _ = self.is_back(moving, None).await;
                } else {
                    if let Some(mark) = moving.mark.as_deref()
                        && let Some(saved) = records.restorable.iter().find(|row| row.tree.root == moving.root)
                        && put_away::interrupted(git, &moving.project, &moving.aside, mark, &saved.head).await.is_err()
                    {
                        return;
                    }
                    let _ = change(&self.home, |records| records.over(moving)).await;
                }
            }
        }
    }

    /// Brings the worktree `folder` is in back, if it was put away.
    pub(super) async fn come_back(&self, folder: &Path) -> Result<Option<Tree>, String> {
        self.recover().await;
        let whole = Place::of(folder);
        let inside = |tree: &Tree| folder.starts_with(&tree.root) || Place::of(&tree.root).holds(&whole);
        let put_away = |records: &Records| {
            if records.worktrees.iter().any(&inside) {
                return None;
            }
            records.restorable.iter().find(|saved| inside(&saved.tree)).cloned()
        };
        let here = read(&self.home).map(|records| records.worktrees).unwrap_or_default();
        if let Some(tree) = here.iter().find(|tree| inside(tree) && left_empty(&tree.root)) {
            put_away::checkout_parent(&tree.root).map_err(|stays| stays.why)?;
            let _one = self.away.lock().await;
            self.set_right(&tree.root).await.map_err(|stays| stays.why)?;
            // Recovery may already have turned the last index into a saved
            // worktree. Only tidy a checkout which is still missing.
            let after = read(&self.home).map_err(|_| unread(()).why)?;
            if let Some(tree) = after.worktrees.iter().find(|tree| inside(tree) && left_empty(&tree.root)) {
                match self.tidy_leftover(tree, true, true).await {
                    Err(_) if tree.root.is_dir() && put_away::registered(Git { low: true }, &tree.project, &tree.root).await.is_none() => return Ok(None),
                    tidied => tidied.map_err(|stays| stays.why)?,
                }
            }
        }
        let read_now = || read(&self.home).map_err(|_| "Kuvo can’t read where its worktrees are.".to_owned());
        let Some(saved) = put_away(&read_now()?) else { return Ok(None) };
        // (Several of its sessions can go on at once: it comes back for all of them.)
        let turn = {
            let mut coming = self.coming.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            coming.retain(|_, turn| std::sync::Arc::strong_count(turn) > 1);
            coming.entry(saved.tree.root.clone()).or_default().clone()
        };
        let _turn = turn.lock().await;
        // (It can be at its place already, where only writing that down failed: a full disk.)
        let records = read_now()?;
        for moving in records.moving.iter().filter(|moving| moving.to == To::Back && moving.root == saved.tree.root) {
            self.recover_one(&records, moving).await;
        }
        let records = read_now()?;
        let Some(saved) = put_away(&records) else { return Ok(None) };
        if records.moving.iter().any(|row| row.to == To::Back && row.root == saved.tree.root) {
            put_away::free(&saved.tree.root)?;
            return Err("Its folder can’t be put back just now. Its files are kept.".into());
        }

        let parent = put_away::checkout_parent(&saved.tree.root).map_err(|stays| stays.why)?;
        let made = new_id().map_err(|stays| stays.why)?;
        let moving = Moving {
            root: saved.tree.root.clone(),
            project: saved.tree.project.clone(),
            aside: aside(&saved.tree.root, "back", &made),
            ready: false,
            mark: Some(made.clone()),
            id: made,
            to: To::Back,
            contents: None, identity: None,
        };
        let noted = moving.clone();
        change(&self.home, |records| {
            records.over(&noted);
            records.moving.push(noted);
        })
        .await
        .map_err(|_| "Kuvo couldn’t write down that its worktree comes back.".to_owned())?;
        let back = Back {
            pin: saved.pin(),
            home: &self.home,
            project: &saved.tree.project,
            root: &saved.tree.root,
            aside: &moving.aside,
            head: &saved.head,
            on: (saved.tree.detached != Some(true)).then_some(saved.tree.branch.as_str()),
            commit: saved.snapshot.as_deref(),
            kept: saved.id.as_deref().map(|id| (self.home.as_path(), id)),
            mark: &moving.id,
            marked: saved.tree.mark.as_deref(),
        };
        let git = Git { low: false };
        parent.check().map_err(|_| unread(()).why)?;
        let came = match put_away::make(git, &back).await {
            Ok(came) => came,
            Err(why) => {
                if put_away::interrupted(git, &moving.project, &moving.aside, &moving.id, &saved.head).await.is_ok() {
                    let _ = change(&self.home, |records| records.over(&moving)).await;
                }
                return Err(why);
            }
        };
        change(&self.home, |records| {
            if let Some(row) = records.moving.iter_mut().find(|row| **row == moving) {
                row.ready = true;
            }
        }).await.map_err(|_| "Kuvo couldn’t write down that its worktree is ready.")?;
        self.at(Step::MadeAside).await;
        parent.check().map_err(|_| unread(()).why)?;
        put_away::place(git, &moving.project, &moving.aside, &moving.root, &moving.id).await?;
        self.at(Step::Moved).await;
        let tree = self
            .is_back(&moving, Some(&came))
            .await
            .ok_or("Kuvo couldn’t write down that its worktree is back.")?;
        Ok(Some(tree))
    }

    /// The worktree is at its place again: the records say so, what was kept stays a week longer, and
    /// its sessions' agents are told what isn't there.
    async fn is_back(&self, moving: &Moving, came: Option<&put_away::Came>) -> Option<Tree> {
        let saved = read(&self.home).ok()?.restorable.into_iter().find(|saved| saved.tree.root == moving.root);
        let mut tree = saved.as_ref()?.tree.clone();
        let saved = saved?;
        let lacks = match came {
            Some(_) => None,
            None => saved.id.as_deref().map(|id| put_away::lacks(&self.home, id)),
        };
        let came = came.or(lacks.as_ref());
        let git = Git { low: false };
        tree.made = None;
        tree.prefix = None;
        tree.used = Some(false);
        tree.mark = Some(moving.id.clone());
        tree.taken_over = None;
        tree.named = None;
        tree.restored = Some(true);
        let on = git.text(&tree.root, &["symbolic-ref", "--quiet", "--short", "HEAD"]).await.ok();
        let off = on.is_none() && saved.tree.detached != Some(true);
        tree.detached = on.is_none().then_some(true);
        let back = tree.clone();
        let kept = saved.snapshot.is_some().then(|| Returned { saved: saved.clone(), back: kuvo_store::now_ms_u64() });
        change(&self.home, |records| {
            records.restorable.retain(|old| old.tree.root != back.root);
            records.worktrees.retain(|old| old.root != back.root);
            records.removed.shift_remove(&*back.folder().to_string_lossy());
            records.worktrees.push(back);
            records.returned.extend(kept);
            records.over(moving);
        })
        .await
        .ok()?;
        self.at(Step::RecordedBack).await;
        let why = came.and_then(|came| came.off_branch.clone());
        let why = why.or_else(|| off.then(|| format!("The branch {} couldn’t be used again", tree.branch)));
        let lost = saved.bytes == Some(0);
        let lacks = came.cloned().unwrap_or_default();
        self.tell_back(&tree, &lacks, why.map(|why| (why, saved.head)), lost).await;
        Some(tree)
    }

    /// Every agent is told the same way: with the next message of each session in the worktree.
    async fn tell_back(&self, tree: &Tree, lacks: &put_away::Came, off: Option<(String, String)>, lost: bool) {
        let (Some(source), Ok(rows)) = (self.engine.agent_source(), self.engine.sessions_read().await) else {
            return;
        };
        let rows = Conversations::new(rows);
        let told = back_note(lacks, off.as_ref().map(|(why, head)| (why.as_str(), head.as_str())), lost);
        for row in tree.among(&rows) {
            let _ = self.engine.tell_worktree(&row.session).await;
            let _ = source.set_instruction(&row.session, "kuvo.worktree-back", told.clone()).await;
        }
    }
}

/// What a session's agent is told of its worktree that came back; nothing where all is as it was.
fn back_note(lacks: &put_away::Came, off: Option<(&str, &str)>, lost: bool) -> Option<String> {
    let left_out = &lacks.left_out;
    if left_out.is_empty() && !lacks.without_ignored && off.is_none() && !lost {
        return None;
    }
    let day = jiff::Zoned::now().strftime("%Y-%m-%d");
    let mut note = if lost {
        format!("The folder of this session's worktree was gone, so Kuvo made it again on {day} from what Git still had. Changes that weren't staged may be missing.")
    } else {
        format!("Kuvo had put this session's worktree away to save space, and brought it back on {day} with its changes.")
    };
    if !left_out.is_empty() {
        let mut named = left_out.iter().take(5).map(|name| format!("`{name}`")).collect::<Vec<_>>().join(", ");
        if left_out.len() > 5 {
            named.push_str(" and more");
        }
        note.push_str(&format!(" Installed packages and build output weren't there then ({named}): install or build again when you need them."));
    }
    if lacks.without_ignored {
        note.push_str(" The files Git ignores that were in it (such as `.env` or notes) aren't there: this computer's Kuvo was restored from a backup, which doesn't hold them. Tell the user so once, in your next answer.");
    }
    if let Some((why, head)) = off {
        let head = head.get(..12).unwrap_or(head);
        note.push_str(&format!(" {why}, so the worktree is at commit {head} without a branch: make a new branch before you commit, and leave the other one as it is. Tell the user so once, in your next answer."));
    }
    Some(note)
}

fn identity(path: &Path) -> io::Result<String> {
    if !kuvo_os::files::plain_directory(path, &std::fs::symlink_metadata(path)?) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let stamp = kuvo_os::files::file_stamp(path)?;
    Ok(format!("{}-{}-{:?}", stamp.device, stamp.file, stamp.created_ns))
}

fn recovered(moving: &Moving) -> PathBuf {
    let name = moving.root.file_name().unwrap_or_default().to_string_lossy();
    moving.root.with_file_name(format!("{name}-recovered-{}", moving.id))
}

fn preserve(from: &Path, to: &Path) -> io::Result<()> {
    kuvo_os::files::publish_new_alone(from, to)?;
    kuvo_os::files::sync_dir(kuvo_os::files::parent(to)?)
}

/// (On Windows a folder with anything of it open can't be renamed.)
fn rename(from: &Path, to: &Path) -> io::Result<()> {
    if std::fs::symlink_metadata(to).is_ok() {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    std::fs::rename(from, to)
}

impl Records {
    fn over(&mut self, moving: &Moving) {
        self.moving.retain(|each| each.aside != moving.aside);
    }

    /// No longer among the worktrees here; its sessions still show under its project.
    fn let_go(&mut self, tree: &Tree) {
        self.worktrees.retain(|old| old.root != tree.root);
        self.restorable.retain(|old| old.tree.root != tree.root);
        let folder = tree.folder().to_string_lossy().into_owned();
        self.removed.shift_remove(&folder);
        self.removed.insert(folder, serde_json::json!(tree.project));
        while self.removed.len() > 200 {
            let Some(first) = self.removed.keys().next().cloned() else { break };
            self.removed.shift_remove(&first);
        }
    }
}

impl Keeper for Owner {
    fn bring_back<'a>(&'a self, folder: &'a Path) -> Pin<Box<dyn Future<Output = io::Result<()>> + Send + 'a>> {
        Box::pin(async move {
            // (Whoever asked can go away meanwhile: it comes back all the same.)
            let (owner, folder) = (self.clone(), folder.to_owned());
            tokio::spawn(async move { owner.come_back(&folder).await })
                .await
                .map_err(io::Error::other)?
                .map(drop)
                .map_err(io::Error::other)
        })
    }

    fn could_bring_back(&self, folder: &Path) -> bool {
        let whole = Place::of(folder);
        let inside = |tree: &Tree| folder.starts_with(&tree.root) || Place::of(&tree.root).holds(&whole);
        read(&self.home).is_ok_and(|records| {
            records.worktrees.iter().chain(records.restorable.iter().map(|saved| &saved.tree))
                .any(|tree| inside(tree) && Path::new(&tree.project).is_dir())
        })
    }
}

impl From<Stays> for kuvo_server::Refusal {
    fn from(stays: Stays) -> Self {
        super::conflict(stays.why)
    }
}
