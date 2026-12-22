//! The OpenCode side of a worktree's saved filing and session instructions.

use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
};

use serde::Deserialize;
use serde_json::Value;

use crate::{Engine, disk, sessions};

/// Git operations the session starter shares with the worktree routes.
pub trait WorktreeGit: Send + Sync {
    fn run<'a>(
        &'a self,
        folder: &'a Path,
        args: &'a [&'a str],
        asked: bool,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<String>> + Send + 'a>>;
    fn first_commit<'a>(
        &'a self,
        project: &'a Path,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = bool> + Send + 'a>>;
}

impl Engine {
    pub fn with_worktree_git(mut self, git: std::sync::Arc<dyn WorktreeGit>) -> Self {
        self.worktree_git = Some(git);
        self
    }

    pub(crate) async fn worktree_git(
        &self,
        folder: &Path,
        args: &[&str],
        asked: bool,
    ) -> Option<String> {
        match &self.worktree_git {
            Some(git) => git.run(folder, args, asked).await,
            None => crate::start_session::git(folder, args).await,
        }
    }
}

pub(crate) const FILE: &str = "worktrees.json";

#[derive(Debug, PartialEq, Eq)]
pub struct WorktreeConversation {
    pub session: String,
    pub title: String,
    pub independent: bool,
    pub folder: PathBuf,
    pub archived: bool,
    pub running: bool,
    /// When it was last used; none where that isn't known.
    pub used: Option<u64>,
}

/// Why a session's worktree is in use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorktreeUse {
    Working,
    LeftRunning,
    WaitsForYou,
    MessageWaits,
    AtLimit,
    Paused,
    Open,
}

#[derive(Deserialize)]
pub(crate) struct Worktree {
    pub(crate) root: String,
    pub(crate) project: String,
    folder: Option<String>,
    branch: Option<String>,
    /// It's at a commit, on no branch (it came back while its branch was gone on elsewhere).
    detached: Option<bool>,
    pub(crate) snapshot: Option<String>,
    /// The commit it was on when it was put away, and what else Kuvo kept of it then (none for one
    /// an older Kuvo put away, which kept something only where there were changes).
    pub(crate) head: Option<String>,
    pub(crate) id: Option<String>,
}

impl Worktree {
    fn folder(&self) -> &str {
        self.folder.as_deref().unwrap_or(&self.root)
    }
}

#[derive(Default)]
pub(crate) struct Records {
    active: Vec<Worktree>,
    restorable: Vec<Worktree>,
    pub(crate) filed: BTreeMap<String, String>,
}

pub(crate) enum Location {
    Live,
    Removed,
}

impl Records {
    pub(crate) fn kept_folders(&self) -> impl Iterator<Item = &Path> {
        self.active
            .iter()
            .chain(&self.restorable)
            .map(|tree| Path::new(&tree.root))
            .chain(self.filed.keys().map(Path::new))
    }

    pub(crate) fn at(&self, folder: &str) -> Option<(&Worktree, Location)> {
        if folder.is_empty() {
            return None;
        }
        let inside = |tree: &&Worktree| Path::new(folder).starts_with(&tree.root);
        self.active
            .iter()
            .find(inside)
            .map(|tree| (tree, Location::Live))
            .or_else(|| {
                self.restorable
                    .iter()
                    .find(inside)
                    .map(|tree| (tree, Location::Removed))
            })
    }
}

pub(crate) async fn read(home: &Path) -> io::Result<Records> {
    let value = disk::read::<Value>(&home.join("box").join(FILE))
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
    kuvo_store::format::check_version("Worktree records", value.get("formatVersion"), 0, 1)
        .map_err(io::Error::other)?;
    let rows = |kind: &str| {
        value
            .get(kind)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|row| Worktree::deserialize(row).ok())
    };
    let active = rows("worktrees").collect::<Vec<_>>();
    let restorable = rows("restorable").collect::<Vec<_>>();
    let mut filed = BTreeMap::new();
    for field in ["handedOver", "removed"] {
        if let Some(entries) = value[field].as_object() {
            filed.extend(entries.iter().filter_map(|(folder, project)| {
                Some((folder.clone(), project.as_str()?.to_owned()))
            }));
        }
    }
    for saved in &restorable {
        filed.insert(saved.folder().to_owned(), saved.project.clone());
    }
    for saved in &active {
        filed.insert(saved.root.clone(), saved.project.clone());
        filed.insert(saved.folder().to_owned(), saved.project.clone());
    }
    Ok(Records {
        active,
        restorable,
        filed,
    })
}

impl Engine {
    /// Read every local OpenCode conversation and its current run state.
    /// The worktree owner combines this with the coding-agent inventory before removing files.
    pub async fn worktree_inventory(&self) -> io::Result<Vec<WorktreeConversation>> {
        Ok(self
            .worktree_sessions()
            .await?
            .into_iter()
            .filter(|row| row.independent)
            .collect())
    }

    /// The folder conversation `session` works in, as its record says. `None` once it's gone, or
    /// when its record can't be read.
    pub async fn conversation_folder(&self, session: &str) -> Option<PathBuf> {
        let native = self.agent_sessions.get()?.session(session).await.ok()??;
        let found: sessions::Session = serde_json::from_value(Value::Object(native)).ok()?;
        Some(PathBuf::from(found.directory())).filter(|folder| !folder.as_os_str().is_empty())
    }

    /// All conversations, including dependent runs; a running child also keeps a checkout busy.
    pub async fn worktree_sessions(&self) -> io::Result<Vec<WorktreeConversation>> {
        let mut inventory = Vec::new();
        if let Some(source) = self.agent_sessions.get() {
            for row in source.worktree_inventory().await? {
                let session =
                    serde_json::from_value(Value::Object(row.header)).map_err(io::Error::other)?;
                inventory.push(crate::session_list::Observed {
                    session,
                    running: row.running,
                });
            }
        } else {
            // A native runtime that failed to start cannot tell which retained conversations
            // still use their checkouts. An absent runtime with no native records is known empty.
            match std::fs::read_dir(self.home.join("agents/sessions")) {
                Ok(entries) => {
                    for entry in entries {
                        let entry = entry?;
                        if entry.file_name().to_string_lossy().starts_with("ses_") {
                            return Err(io::Error::other(
                                "The coding agents' sessions couldn't be read.",
                            ));
                        }
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        let mut by_place = BTreeMap::<(String, PathBuf), WorktreeConversation>::new();
        for row in inventory {
            let session = row.session;
            let independent = session.check_independent().is_ok();
            let folder = PathBuf::from(session.directory());
            if folder.as_os_str().is_empty() {
                continue;
            }
            let archived = session.archived();
            let row_used = session.used();
            let key = (session.id.clone(), folder.clone());
            by_place
                .entry(key)
                .and_modify(|old| {
                    old.used = old.used.zip(row_used).map(|(one, other)| one.max(other));
                    // (One conversation listed twice: never let an idle or archived row hide a
                    // live one.)
                    old.running |= row.running;
                    old.archived &= archived;
                    old.independent |= independent;
                })
                .or_insert(WorktreeConversation {
                    session: session.id,
                    title: session.title,
                    independent,
                    folder,
                    archived,
                    running: row.running,
                    used: row_used,
                });
        }
        Ok(by_place.into_values().collect())
    }

    /// Who works in which folder on this computer.
    pub fn folders(&self) -> &kuvo_store::folders::Folders {
        &self.folders
    }

    /// Why the worktree these conversations are in is in use, if it is. An archived one is only
    /// where something still goes on in it. (Conversations that can't be read count as working.)
    pub async fn worktree_use(&self, rows: &[&WorktreeConversation]) -> io::Result<Option<WorktreeUse>> {
        let running = self.running_sessions();
        if rows.iter().any(|row| row.running || running.contains(&row.session)) {
            return Ok(Some(WorktreeUse::Working));
        }
        let source = self.agent_sessions.get();
        for row in rows {
            if let Some(source) = source && source.left_running(&row.session).await?.is_some() {
                return Ok(Some(WorktreeUse::LeftRunning));
            }
        }
        let here = |session: &str| rows.iter().any(|row| row.session == session);
        if source.and_then(|source| source.waiting()).is_some_and(|asks| asks.borrow().iter().any(|ask| here(&ask.session)))
            || self.external_asks.as_ref().is_some_and(|asks| asks.waiting().borrow().iter().any(|ask| here(&ask.session)))
        {
            return Ok(Some(WorktreeUse::WaitsForYou));
        }
        for row in rows.iter().filter(|row| !row.archived) {
            if let Some(why) = self.queues.get(&row.session).await?.holds_worktree() {
                return Ok(Some(why));
            }
            if self.open_sessions.contains(&row.session) {
                return Ok(Some(WorktreeUse::Open));
            }
        }
        Ok(None)
    }

    /// Refresh OpenCode's instructions after the worktree owner records its branch.
    pub async fn tell_worktree(&self, session: &str) -> io::Result<bool> {
        if !sessions::valid_id(session) {
            return Ok(false);
        }
        let saved = read(&self.home).await?;
        if saved.active.is_empty() {
            return Ok(false);
        }
        let Ok(_admitted) = crate::session_move::admit(self, session, None).await else {
            return Ok(false);
        };
        let Some(source) = self.agent_sessions.get() else {
            return Ok(false);
        };
        let Some(native) = source.session(session).await? else {
            return Ok(false);
        };
        let found: sessions::Session =
            serde_json::from_value(Value::Object(native)).map_err(io::Error::other)?;
        let Some((tree, branch)) = saved.active.iter().find_map(|tree| {
            (tree.folder() == found.directory()).then_some((tree, tree.branch.as_deref()?))
        }) else {
            return Ok(false);
        };
        let on = if tree.detached == Some(true) { "at a commit without a branch".to_owned() } else { format!("on the branch {branch}") };
        let note = format!(
            "You work in a git worktree of this project, {on}, so your changes stay apart from the user's own checkout at {} until they merge them. Make your changes here, not there.",
            tree.project
        );
        source
            .set_instruction(session, "kuvo.worktree", Some(note))
            .await
    }
}
