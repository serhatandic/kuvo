//! The OpenCode side of a worktree's saved filing and session instructions.

use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
};

use serde::Deserialize;
use serde_json::Value;

use kuvo_store::{folders::Place, work};

use crate::{Engine, sessions};

/// Git operations the session starter shares with the worktree routes.
pub trait WorktreeGit: Send + Sync {
    fn run<'a>(
        &'a self,
        folder: &'a Path,
        args: &'a [&'a str],
        asked: bool,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<String, String>> + Send + 'a>>;
    /// Read an object visible only in Kuvo's worktree store.
    fn saved<'a>(
        &'a self,
        home: &'a Path,
        id: &'a str,
        project: &'a Path,
        args: &'a [&'a str],
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<String>> + Send + 'a>>;
    fn first_commit<'a>(
        &'a self,
        project: &'a Path,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send + 'a>>;
    /// The worktree of `project` at `root`, exactly as it is, in one word that's another once anything
    /// in it changed. None where it isn't the one Kuvo marked with `mark`, or can't be told.
    fn as_is<'a>(
        &'a self,
        project: &'a Path,
        root: &'a Path,
        mark: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<String>> + Send + 'a>>;
    /// What's in the worktree at `root` that Git ignores and nothing makes again (`.env`, notes), by
    /// its first name there. None where that can't be told.
    fn beside<'a>(&'a self, root: &'a Path) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<Vec<String>>> + Send + 'a>>;
    /// The same, of what was kept as `id` of a worktree of `project` that was put away.
    fn kept_beside<'a>(
        &'a self,
        home: &'a Path,
        project: &'a Path,
        id: &'a str,
        snapshot: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<Vec<String>>> + Send + 'a>>;
}

/// The file in a worktree's own Git folder that says Kuvo made it: its text is also in Kuvo's record.
const MARK: &str = "kuvo-worktree";

/// Marks the worktree whose own Git folder is `gitdir` as the one Kuvo recorded with `mark`.
pub fn set_mark(gitdir: &Path, mark: &str) -> io::Result<()> {
    kuvo_store::files::write_atomic(&gitdir.join(MARK), mark.as_bytes())
}

/// The mark in a worktree's own Git folder; none where Kuvo didn't make it, or did so before it
/// marked them.
pub fn mark(gitdir: &Path) -> io::Result<Option<String>> {
    match std::fs::read_to_string(gitdir.join(MARK)) {
        Ok(mark) => Ok(Some(mark)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

pub fn new_mark() -> io::Result<String> {
    let mut bytes = [0; 12];
    getrandom::fill(&mut bytes).map_err(io::Error::other)?;
    Ok(hex::encode(bytes))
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
    ) -> Result<String, String> {
        match &self.worktree_git {
            Some(git) => git.run(folder, args, asked).await,
            None => crate::start_session::git_result(folder, args).await,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct WorktreeConversation {
    pub session: String,
    pub title: String,
    pub independent: bool,
    pub folder: PathBuf,
    /// `folder` as it's compared with a worktree's.
    pub place: Place,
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
    mark: Option<String>,
    #[serde(rename = "takenOver")]
    taken_over: Option<bool>,
    #[serde(skip)]
    place: std::sync::OnceLock<Place>,
}

impl Worktree {
    fn folder(&self) -> &str {
        self.folder.as_deref().unwrap_or(&self.root)
    }

    /// Kuvo's mark, where Kuvo surely made what's in its folder.
    pub(crate) fn mark(&self) -> Option<&str> {
        self.mark.as_deref().filter(|_| self.taken_over != Some(true))
    }

    /// Its folder as sessions' are compared with it.
    pub(crate) fn place(&self) -> &Place {
        self.place.get_or_init(|| Place::of(Path::new(&self.root)))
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
        let named = |tree: &&Worktree| Path::new(folder).starts_with(&tree.root);
        let place = Place::of(Path::new(folder));
        let inside = |tree: &&Worktree| named(tree) || tree.place().holds(&place);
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

/// The worktree records, read off the async threads.
pub(crate) async fn kept(home: &Path) -> io::Result<Option<Value>> {
    let run = home.join("run");
    tokio::task::spawn_blocking(move || work::WORKTREES.read(&run)).await?.map_err(io::Error::other)
}

pub(crate) async fn read(home: &Path) -> io::Result<Records> {
    let value = kept(home).await?.unwrap_or_default();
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

fn conversations(inventory: Vec<crate::AgentSessionRow>) -> io::Result<Vec<WorktreeConversation>> {
    let mut by_place = BTreeMap::<(String, PathBuf), WorktreeConversation>::new();
    let mut places = BTreeMap::<PathBuf, Place>::new();
    for row in inventory {
        let session: sessions::Session = serde_json::from_value(Value::Object(row.header)).map_err(io::Error::other)?;
        let independent = session.check_independent().is_ok();
        let folder = PathBuf::from(session.directory());
        if folder.as_os_str().is_empty() {
            continue;
        }
        let place = places.entry(folder.clone()).or_insert_with(|| Place::of(&folder)).clone();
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
                place,
                archived,
                running: row.running,
                used: row_used,
            });
    }
    Ok(by_place.into_values().collect())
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

    /// The conversations that can be read, for what's only told or named: never to say that a
    /// worktree has none.
    pub async fn sessions_read(&self) -> io::Result<Vec<WorktreeConversation>> {
        match self.agent_sessions.get() {
            Some(source) => {
                let read = |row: &crate::AgentSessionRow| serde_json::from_value::<sessions::Session>(Value::Object(row.header.clone())).is_ok();
                conversations(source.inventory().await?.into_iter().filter(read).collect())
            }
            None => Ok(Vec::new()),
        }
    }

    /// The folder conversation `session` works in, as its record says. `None` once it's gone, or
    /// when its record can't be read.
    pub async fn conversation_folder(&self, session: &str) -> Option<PathBuf> {
        let native = self.agent_sessions.get()?.session(session).await.ok()??;
        let found: sessions::Session = serde_json::from_value(Value::Object(native)).ok()?;
        Some(PathBuf::from(found.directory())).filter(|folder| !folder.as_os_str().is_empty())
    }

    /// All conversations, including dependent runs; a running child also keeps a checkout busy. An
    /// error where one can't be read: any worktree may be its.
    pub async fn worktree_sessions(&self) -> io::Result<Vec<WorktreeConversation>> {
        let mut inventory = Vec::new();
        if let Some(source) = self.agent_sessions.get() {
            inventory = source.worktree_inventory().await?;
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
        conversations(inventory)
    }

    /// The person deletes the sessions `going`, which work in `folder`, as a question that named what
    /// goes with them (`named`) was answered. Where they're the last ones there, that's written down
    /// with its worktree: exactly that may go. Without it, all that's in it is kept for a while.
    pub(crate) async fn lets_go(&self, going: &[&str], folder: &str, named: Option<&str>) {
        let Some(named) = named.map(str::to_owned) else { return };
        let Ok(records) = read(&self.home).await else { return };
        let Some((tree, _)) = records.at(folder) else { return };
        let Ok(rows) = self.worktree_sessions().await else { return };
        if rows.iter().any(|row| row.independent && !going.contains(&row.session.as_str()) && tree.place().holds(&row.place)) {
            return;
        }
        let root = tree.root.clone();
        let noted = crate::start_session::change_records(self, move |record| {
            for kind in ["worktrees", "restorable"] {
                for row in record[kind].as_array_mut().into_iter().flatten().filter(|row| row["root"] == root.as_str()) {
                    row["named"] = named.as_str().into();
                }
            }
            Ok(())
        });
        if let Err(error) = noted.await {
            eprintln!("It couldn't be written down that a worktree may go, so it's kept for a week: {error}");
        }
    }

    /// Kuvo's own folder for the worktrees it makes, where no other is chosen.
    pub fn worktrees_home(&self) -> PathBuf {
        std::env::var_os("KUVO_ENGINE_DATA")
            .filter(|data| !data.is_empty())
            .map_or_else(|| self.home.join("data/opencode"), PathBuf::from)
            .join("worktree")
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
        let works = Place::of(Path::new(found.directory()));
        let Some((tree, branch)) = saved.active.iter().find_map(|tree| {
            let same = tree.folder() == found.directory() || tree.place().holds(&works) && Place::of(Path::new(tree.folder())) == works;
            same.then_some((tree, tree.branch.as_deref()?))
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
