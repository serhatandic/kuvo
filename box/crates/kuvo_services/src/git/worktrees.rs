//! The checkout records and their Settings routes. Every change is made to the records as they are then.
pub(crate) mod auto;
pub(crate) mod look;
mod room;
#[cfg(all(test, unix))]
mod room_tests;
#[cfg(all(test, unix))]
mod auto_tests;
#[cfg(all(test, unix))]
mod look_tests;

use super::{
    projects::WORKTREE_RECORDS,
    safe::{self, Intent},
};
use futures_util::{StreamExt as _, stream};
use http::StatusCode;
use kuvo_engine::{Engine, WorktreeConversation};
use kuvo_os::timer_fires::{self, Timer};
use kuvo_server::{Access, Refusal, Registry, RouteReply};
use kuvo_store::{folders::Place, work};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::time::Instant;

/// How many worktrees are looked at together: git reads every file of one nobody looked at yet.
pub(crate) const AT_ONCE: usize = 8;

#[derive(Clone, PartialEq, Deserialize, Serialize)]
struct Tree {
    project: PathBuf,
    root: PathBuf,
    branch: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    folder: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    base: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    made: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    prefix: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    used: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    restored: Option<bool>,
    /// On a commit by itself, not on `branch`.
    #[serde(skip_serializing_if = "Option::is_none")]
    detached: Option<bool>,
    /// Kuvo's own mark, in the worktree's Git folder too: only one that has it there is Kuvo's to
    /// put away. None for one from before there were marks.
    #[serde(skip_serializing_if = "Option::is_none")]
    mark: Option<String>,
    /// It got its mark later, only because it's where Kuvo makes them: nobody can say it's surely
    /// Kuvo's, so what's in it never goes without being kept.
    #[serde(rename = "takenOver", skip_serializing_if = "Option::is_none")]
    taken_over: Option<bool>,
    /// What the person agreed goes with its last session, exactly as it was then (`put_away::as_is`,
    /// or the id of what was kept): only that goes for good. All else is kept for a week.
    #[serde(skip_serializing_if = "Option::is_none")]
    named: Option<String>,
    #[serde(flatten)]
    extra: Map<String, Value>,
}

impl Tree {
    fn view(&self, rows: &Conversations) -> Value {
        let here = self.among(rows);
        let mut view = json!({"path":self.root,"folder":self.folder(),"project":self.project,"projectName":self.project.file_name().unwrap_or_default().to_string_lossy(),
                "branch":self.branch,"sessions":here.len(),"archived":here.iter().filter(|row| row.archived).count(),"working":here.iter().any(|row| row.running)});
        if let Some(base) = &self.base {
            view["base"] = json!(base);
        }
        view
    }

    /// Its record as clients read it: only what their routes know, whatever else is kept of it.
    fn as_told(&self) -> Value {
        let mut record = json!(self);
        if let Some(fields) = record.as_object_mut() {
            const KNOWN: [&str; 9] = ["project", "root", "folder", "branch", "base", "made", "prefix", "used", "restored"];
            fields.retain(|name, _| KNOWN.contains(&name.as_str()));
        }
        record
    }

    fn folder(&self) -> &Path {
        self.folder.as_deref().unwrap_or(&self.root)
    }
    /// Those of `rows` that are in it, whatever name of its folder they know.
    fn among<'a>(&self, rows: &'a Conversations) -> Vec<&'a WorktreeConversation> {
        rows.within(&self.root)
    }
    fn has_session(&self, rows: &Conversations) -> bool {
        self.among(rows).iter().any(|row| row.independent)
    }
}

/// This computer's conversations as last read, in the order of the folders they work in: those in
/// a worktree are looked up. Each worktree compared with every conversation took a sweep seconds
/// with thousands of both, and what it puts away stayed on the lists meanwhile.
struct Conversations {
    rows: Vec<WorktreeConversation>,
    by_place: Vec<usize>,
    by_folder: Vec<usize>,
}

impl Conversations {
    fn new(rows: Vec<WorktreeConversation>) -> Self {
        let mut by_place: Vec<_> = (0..rows.len()).collect();
        let mut by_folder = by_place.clone();
        by_place.sort_by(|one, other| rows[*one].place.cmp(&rows[*other].place));
        by_folder.sort_by(|one, other| rows[*one].folder.cmp(&rows[*other].folder));
        Self { rows, by_place, by_folder }
    }

    /// Those in the folder at `root`, whatever name of it they know, in the order they were read.
    fn within(&self, root: &Path) -> Vec<&WorktreeConversation> {
        let place = Place::of(root);
        // (Paths are ordered by their parts: what's in a folder comes right after it.)
        let from = self.by_place.partition_point(|row| self.at(*row).place < place);
        let mut here: Vec<_> = self.by_place[from..].iter().copied().take_while(|row| place.holds(&self.at(*row).place)).collect();
        let from = self.by_folder.partition_point(|row| self.at(*row).folder < root);
        here.extend(self.by_folder[from..].iter().take_while(|row| self.at(**row).folder.starts_with(root)));
        here.sort_unstable();
        here.dedup();
        here.into_iter().map(|row| &self.rows[row]).collect()
    }

    fn at(&self, row: usize) -> &WorktreeConversation {
        #[cfg(test)]
        LOOKED_AT.with(|looked| looked.set(looked.get() + 1));
        &self.rows[row]
    }
}

#[cfg(test)]
thread_local! {
    /// How many conversations were compared with a worktree on this thread.
    static LOOKED_AT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[derive(Clone, Deserialize, Serialize)]
struct Saved {
    #[serde(flatten)]
    tree: Tree,
    head: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    snapshot: Option<String>,
    #[serde(default, rename = "privateObjects", skip_serializing_if = "std::ops::Not::not")]
    private: bool,
    /// What Git doesn't hold of it is in `box/put-away/<id>`. None for one an older Kuvo put away.
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<String>,
    /// When it was put away.
    #[serde(skip_serializing_if = "Option::is_none")]
    at: Option<u64>,
    /// What it took on the disk.
    #[serde(skip_serializing_if = "Option::is_none")]
    bytes: Option<u64>,
    /// Since when no session goes on in it: it's kept for a week from then.
    #[serde(rename = "aloneSince", skip_serializing_if = "Option::is_none")]
    alone_since: Option<u64>,
}

/// What was kept of a worktree that's back: gone a while later.
#[derive(Clone, Deserialize, Serialize)]
struct Returned {
    #[serde(flatten)]
    saved: Saved,
    back: u64,
}

/// How long what was kept stays that nobody needs any more.
const KEPT_FOR_MS: u64 = 7 * 86_400_000;

#[derive(Default, Deserialize, Serialize)]
struct Records {
    #[serde(default)]
    worktrees: Vec<Tree>,
    #[serde(default)]
    removed: Map<String, Value>,
    #[serde(default)]
    restorable: Vec<Saved>,
    #[serde(default, rename = "handedOver", skip_serializing_if = "Map::is_empty")]
    handed_over: Map<String, Value>,
    /// One journal in memory. On disk the earlier reader sees only
    /// directions it knows how to settle.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    moving: Vec<room::Moving>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    returned: Vec<Returned>,
    /// What else is in the file, and rows that can't be read: written back as they are.
    #[serde(skip)]
    unread: Map<String, Value>,
}

impl Records {
    /// An unreadable move matters only where it could belong to this checkout.
    fn moves_read(&self, root: &Path) -> bool {
        ["moving", "recovering"].iter().all(|key| {
            self.unread.get(*key).is_none_or(|unread| {
                unread.as_array().is_some_and(|rows| rows.iter().all(|row| {
                    row["root"].as_str().is_some_and(|path| Path::new(path) != root)
                }))
            })
        })
    }

    fn fields(mut self) -> serde_json::Result<Map<String, Value>> {
        // 0.8.0 blocks every missing checkout on an unknown direction in
        // moving, but carries unknown top-level fields through unchanged.
        let recovering: Vec<_> = self.moving.extract_if(.., |row| {
            !matches!(row.to, room::To::Away | room::To::Gone | room::To::Back)
        }).collect();
        let unread = std::mem::take(&mut self.unread);
        let value = serde_json::to_value(self)?;
        let mut fields = value.as_object().cloned().unwrap_or_default();
        if !recovering.is_empty() {
            fields.insert("recovering".into(), serde_json::to_value(recovering)?);
        }
        for (key, kept) in unread {
            match (fields.get_mut(&key), kept) {
                (Some(Value::Array(rows)), Value::Array(kept)) => rows.extend(kept),
                (None, kept) => drop(fields.insert(key, kept)),
                _ => {}
            }
        }
        Ok(fields)
    }
}

fn refusal(status: StatusCode, message: impl Into<String>) -> Refusal {
    Refusal::new(status, message)
}
fn bad(text: &str) -> Refusal {
    refusal(StatusCode::BAD_REQUEST, text)
}
fn conflict(text: impl Into<String>) -> Refusal {
    refusal(StatusCode::CONFLICT, text)
}
fn missing() -> Refusal {
    refusal(
        StatusCode::NOT_FOUND,
        "That worktree isn't on this machine any more.",
    )
}
fn not_restorable() -> Refusal {
    refusal(StatusCode::NOT_FOUND, "It can’t come back any more.")
}

fn storage(error: impl std::fmt::Display) -> Refusal {
    refusal(StatusCode::INTERNAL_SERVER_ERROR, error.to_string())
}

fn inventory_unknown(tree: &Tree, error: std::io::Error) -> Refusal {
    let why = if error.kind() == std::io::ErrorKind::NotConnected {
        format!("The coding agents aren't ready, so the worktree of {} stays. Try again once they're ready.", tree.branch)
    } else {
        format!("It couldn't be told whether an agent is working in the worktree of {}, so it stays. Try again in a moment.", tree.branch)
    };
    refusal(StatusCode::SERVICE_UNAVAILABLE, why)
}

/// The rows of `key`; those that can't be read stay in `fields`.
fn rows<T: serde::de::DeserializeOwned>(fields: &mut Map<String, Value>, key: &str) -> Vec<T> {
    let Some(Value::Array(all)) = fields.remove(key) else { return Vec::new() };
    let (mut read, mut unread) = (Vec::new(), Vec::new());
    for row in all {
        match serde_json::from_value(row.clone()) {
            Ok(row) => read.push(row),
            Err(_) => unread.push(row),
        }
    }
    if !unread.is_empty() {
        fields.insert(key.to_owned(), unread.into());
    }
    read
}

/// The records; an error where they can't be read. Only where there's nothing kept are there none.
fn read(home: &Path) -> Result<Records, Refusal> {
    records_in(work::WORKTREES.read(&home.join("run")).map_err(|_| unread())?)
}

fn unread() -> Refusal {
    storage("Kuvo can’t read where its worktrees are.")
}

fn records_in(kept: Option<Value>) -> Result<Records, Refusal> {
    let Some(value) = kept else { return Ok(Records::default()) };
    let mut fields = WORKTREE_RECORDS
        .decode(value)
        .map_err(super::unsupported)?
        .fields;
    let mut named = |key: &str| match fields.remove(key) {
        Some(Value::Object(named)) => named,
        _ => Map::new(),
    };
    Ok(Records {
        removed: named("removed"),
        handed_over: named("handedOver"),
        worktrees: rows(&mut fields, "worktrees"),
        restorable: rows(&mut fields, "restorable"),
        moving: {
            let mut moves = rows(&mut fields, "moving");
            moves.extend(rows::<room::Moving>(&mut fields, "recovering"));
            moves
        },
        returned: rows(&mut fields, "returned"),
        unread: fields,
    })
}

/// Why a change wasn't made.
struct Unchanged(Refusal);

impl From<work::Error> for Unchanged {
    fn from(error: work::Error) -> Self {
        Self(storage(error))
    }
}

/// Changes the records as they are now, with nothing else changing them meanwhile.
async fn change(home: &Path, f: impl FnOnce(&mut Records) + Send) -> Result<(), Refusal> {
    let changed = work::WORKTREES.change(&home.join("run"), |kept| {
        let mut records = records_in(kept.take()).map_err(Unchanged)?;
        f(&mut records);
        let fields = records.fields().map_err(|error| Unchanged(storage(error)))?;
        *kept = Some(WORKTREE_RECORDS.encode(fields));
        Ok::<_, Unchanged>(())
    });
    changed.map_err(|Unchanged(refusal)| refusal)
}

async fn git_with(
    folder: &Path,
    args: &[&str],
    intent: Intent,
    env: &[(&str, &str)],
) -> Result<String, String> {
    safe::run(folder, args, intent, env, Duration::from_secs(60))
        .await.and_then(kuvo_os::git::text)
}

async fn git(folder: &Path, args: &[&str]) -> Option<String> {
    git_with(folder, args, Intent::Own, &[]).await.ok()
}

const BY_KUVO: &[(&str, &str)] = &[
    ("GIT_AUTHOR_NAME", "Kuvo"),
    ("GIT_AUTHOR_EMAIL", "kuvo-code@localhost"),
    ("GIT_COMMITTER_NAME", "Kuvo"),
    ("GIT_COMMITTER_EMAIL", "kuvo-code@localhost"),
];

/// An empty first commit for a new repository, leaving the staged index alone.
pub async fn first_commit(project: &Path) -> bool {
    ensure_commit(project).await.is_ok()
}

async fn ensure_commit(project: &Path) -> Result<(), String> {
    let run = async |args: &[&str]| git_with(project, args, Intent::Own, &[]).await;
    let verify = ["rev-parse", "--verify", "--quiet", "HEAD"];
    if run(&verify).await.is_ok() {
        return Ok(());
    }
    if !run(&["for-each-ref", "--count=1", "--format=x"]).await?.is_empty() {
        return Err("This branch has no commits yet. Make a first commit, then start a session in a worktree.".into());
    }
    let empty = run(&["mktree"]).await?;
    let args = [
        "-c",
        "user.useConfigOnly=true",
        "commit-tree",
        &empty,
        "-m",
        "Initial commit",
    ];
    let made = async {
        let commit = match run(&args).await {
            Ok(commit) => commit,
            Err(_) => git_with(project, &args, Intent::Own, BY_KUVO).await?,
        };
        run(&[
            "update-ref",
            "-m",
            "commit (initial): Initial commit",
            "HEAD",
            &commit,
            "",
        ]).await
    }.await;
    // A concurrent first commit can win even when our update failed.
    match run(&verify).await {
        Ok(_) => Ok(()),
        Err(why) => Err(made.err().unwrap_or(why)),
    }
}

pub struct Git;
impl kuvo_engine::WorktreeGit for Git {
    fn run<'a>(
        &'a self,
        folder: &'a Path,
        args: &'a [&'a str],
        requested: bool,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<String, String>> + Send + 'a>> {
        let intent = if requested { Intent::Asked } else { Intent::Own };
        Box::pin(git_with(folder, args, intent, &[]))
    }

    fn saved<'a>(
        &'a self,
        home: &'a Path,
        id: &'a str,
        project: &'a Path,
        args: &'a [&'a str],
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<String>> + Send + 'a>> {
        Box::pin(async move {
            let objects = super::put_away::Store::new(home, project, id).reading().ok()?;
            git_with(project, args, Intent::Own, &[("GIT_ALTERNATE_OBJECT_DIRECTORIES", &objects)]).await.ok()
        })
    }

    fn first_commit<'a>(
        &'a self,
        project: &'a Path,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send + 'a>> {
        Box::pin(ensure_commit(project))
    }

    fn as_is<'a>(
        &'a self,
        project: &'a Path,
        root: &'a Path,
        mark: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<String>> + Send + 'a>> {
        Box::pin(super::put_away::seen_as_is(project, root, mark))
    }

    fn beside<'a>(&'a self, root: &'a Path) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<Vec<String>>> + Send + 'a>> {
        Box::pin(super::put_away::beside(root))
    }

    fn kept_beside<'a>(
        &'a self,
        home: &'a Path,
        project: &'a Path,
        id: &'a str,
        snapshot: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<Vec<String>>> + Send + 'a>> {
        Box::pin(super::put_away::kept_beside(home, project, id, snapshot))
    }
}

fn snapshot_ref(tree: &Tree, commit: &str) -> String {
    let name = tree.root.file_name().unwrap_or_default().to_string_lossy();
    let name = regex::Regex::new("[^A-Za-z0-9_-]+")
        .expect("constant expression")
        .replace_all(&name, "-");
    format!(
        "refs/kuvo/worktrees/{name}-{}",
        commit.chars().take(12).collect::<String>()
    )
}

fn slug(title: &str) -> String {
    use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};
    const CYRILLIC: &str = "абвгдеёжзийклмнопрстуфхцчшщъыьэюяіїєґ";
    const CYRILLIC_LATIN: &[&str] = &[
        "a", "b", "v", "g", "d", "e", "e", "z", "z", "i", "j", "k", "l", "m", "n", "o", "p", "r",
        "s", "t", "u", "f", "h", "c", "c", "s", "s", "", "y", "", "e", "u", "a", "i", "i", "e",
        "g",
    ];
    const GREEK: &str = "αβγδεζηθικλμνξοπρσςτυφχψω";
    const GREEK_LATIN: &[&str] = &[
        "a", "b", "g", "d", "e", "z", "e", "th", "i", "k", "l", "m", "n", "x", "o", "p", "r", "s",
        "s", "t", "y", "ph", "ch", "ps", "o",
    ];
    fn latin(text: impl Iterator<Item = char>) -> String {
        text.map(|ch| {
            if let Some(at) = CYRILLIC.chars().position(|x| x == ch) {
                CYRILLIC_LATIN[at].to_owned()
            } else if let Some(at) = GREEK.chars().position(|x| x == ch) {
                GREEK_LATIN[at].to_owned()
            } else if ch == 'ı' {
                "i".into()
            } else {
                ch.to_string()
            }
        })
        .collect()
    }
    let text = latin(
        latin(title.to_lowercase().chars())
            .nfkd()
            .filter(|ch| !is_combining_mark(*ch)),
    );
    let mut slug = String::new();
    for word in text.split(|ch: char| !ch.is_alphanumeric()) {
        let word: String = word.chars().filter(char::is_ascii).collect();
        if word.is_empty() {
            continue;
        }
        if slug.len() + word.len() + usize::from(!slug.is_empty()) > 40 {
            break;
        }
        if !slug.is_empty() {
            slug.push('-');
        }
        slug.push_str(&word);
    }
    slug
}

async fn on_remote(folder: &Path, branch: &str) -> bool {
    git(
        folder,
        &[
            "for-each-ref",
            "--count=1",
            "--format=%(refname)",
            &format!("refs/remotes/*/{branch}"),
        ],
    )
    .await
    .is_some_and(|s| !s.is_empty())
}

async fn free_branch(folder: &Path, name: &str) -> Option<String> {
    for suffix in 1..=20 {
        let branch = if suffix == 1 {
            name.to_owned()
        } else {
            format!("{name}-{suffix}")
        };
        if git(
            folder,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("refs/heads/{branch}"),
            ],
        )
        .await
        .is_none()
            && !on_remote(folder, &branch).await
        {
            return Some(branch);
        }
    }
    None
}

async fn branch_exists(tree: &Tree) -> bool {
    git(
        &tree.project,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("refs/heads/{}", tree.branch),
        ],
    )
    .await
    .is_some()
}

async fn dirty(tree: &Tree) -> Option<bool> {
    git(
        &tree.root,
        &[
            "status",
            "--porcelain",
            "--untracked-files=normal",
            "--ignore-submodules=none",
        ],
    )
    .await
    .map(|s| !s.is_empty())
}
async fn ahead(tree: &Tree) -> Option<u64> {
    let base = tree.base.as_ref()?;
    git(
        &tree.root,
        &["rev-list", "--count", &format!("{base}..HEAD")],
    )
    .await?
    .parse()
    .ok()
}
async fn listed_saved(saved: &Saved) -> Value {
    let tree = &saved.tree;
    let branch = branch_exists(tree).await;
    let back = branch
        || saved.snapshot.is_some()
        || git(
            &tree.project,
            &["cat-file", "-e", &format!("{}^{{commit}}", saved.head)],
        )
        .await
        .is_some();
    let mut row = json!({"project":tree.project,"root":tree.root,"folder":tree.folder(),"branch":tree.branch,"saved":saved.snapshot.is_some(),"restorable":back});
    if let Some(base) = &tree.base {
        row["base"] = json!(base);
        if branch
            && let Some(n) = git(
                &tree.project,
                &[
                    "rev-list",
                    "--count",
                    &format!("{base}..refs/heads/{}", tree.branch),
                ],
            )
            .await
            .and_then(|n| n.parse::<u64>().ok())
        {
            row["ahead"] = json!(n);
        }
    }
    row
}

/// This computer's worktrees: making them, putting them away and bringing them back.
#[derive(Clone)]
pub struct Owner {
    engine: Engine,
    home: PathBuf,
    turn: Arc<tokio::sync::Mutex<()>>,
    /// One is put away at a time.
    away: Arc<tokio::sync::Mutex<()>>,
    /// Those coming back now, each once.
    coming: Arc<std::sync::Mutex<std::collections::BTreeMap<PathBuf, Arc<tokio::sync::Mutex<()>>>>>,
    recovered: Arc<tokio::sync::OnceCell<()>>,
    /// Those that stay until something about them changes, as last looked at.
    stays: Arc<std::sync::Mutex<std::collections::BTreeMap<PathBuf, (std::time::Instant, super::put_away::Stays)>>>,
    /// A failed import must not re-pack the same snapshot on every event.
    retry_import: Arc<std::sync::Mutex<std::collections::BTreeMap<String, std::time::Instant>>>,
    /// What the Storage page asked for: as far as it is, and what's still to do.
    job: Arc<tokio::sync::watch::Sender<auto::Job>>,
    wanted: Arc<std::sync::Mutex<auto::Wanted>>,
    pub(crate) merges: Arc<auto::Merges>,
    #[cfg(test)]
    steps: Steps,
}

/// Where a test has a step wait for good, as a computer that stops there.
#[cfg(test)]
#[derive(Clone, Default)]
struct Steps(Arc<std::sync::Mutex<Option<Box<dyn Fn(room::Step) -> bool + Send>>>>);

impl Owner {
    /// Even a put-away worktree can still need the visiting repository's commits.
    /// An unreadable inventory cannot establish that the repository is unused.
    pub fn needs_project(home: &Path, project: &Path) -> bool {
        let Ok(records) = read(home) else { return true };
        ["worktrees", "restorable", "moving", "recovering", "returned"].iter().any(|key| records.unread.contains_key(*key))
            || records.worktrees.iter().any(|tree| tree.project == project)
            || records.restorable.iter().any(|saved| saved.tree.project == project)
            || records.moving.iter().any(|moving| moving.project == project)
            || records.returned.iter().any(|back| back.saved.tree.project == project)
    }

    pub fn new(engine: Engine, home: PathBuf) -> Self {
        Self {
            engine,
            home,
            turn: Arc::default(),
            away: Arc::default(),
            coming: Arc::default(),
            recovered: Arc::default(),
            stays: Arc::default(),
            retry_import: Arc::default(),
            job: Arc::new(tokio::sync::watch::channel(auto::Job::default()).0),
            wanted: Arc::default(),
            merges: Arc::default(),
            #[cfg(test)]
            steps: Steps::default(),
        }
    }

    async fn at(&self, _step: room::Step) {
        #[cfg(test)]
        {
            let stops = self.steps.0.lock().expect("steps").as_ref().is_some_and(|stops| stops(_step));
            if stops {
                std::future::pending::<()>().await;
            }
        }
    }
}

impl Owner {
    /// The conversations that can be in a worktree here, as `Engine::worktree_sessions` reads them.
    async fn conversations(&self) -> std::io::Result<Conversations> {
        self.engine.worktree_sessions().await.map(Conversations::new)
    }

    /// The worktrees (`raw`: only as recorded), each with what's in it, and its size where `sized`.
    async fn list(&self, raw: bool, sized: bool) -> Result<Value, Refusal> {
        let records = read(&self.home)?;
        let rows = if raw || records.worktrees.is_empty() {
            Conversations::new(Vec::new())
        } else {
            // An unread conversation inventory is not evidence that these checkouts are unused.
            self.conversations()
                .await
                .map_err(|error| inventory_unknown(&records.worktrees[0], error))?
        };
        let rows = &rows;
        // (Measured one after another: each reads a whole folder, and has a minute for it.)
        let at_once = if sized { 1 } else { AT_ONCE };
        let worktrees: Vec<Value> = stream::iter(records.worktrees).map(|tree| async move {
            if raw {
                return tree.as_told();
            }
            let mut view = tree.view(rows);
            if tree.root.exists() {
                let (dirty, ahead) = tokio::join!(dirty(&tree), ahead(&tree));
                if let Some(value) = dirty {
                    view["uncommitted"] = json!(value);
                }
                if let Some(value) = ahead {
                    view["ahead"] = json!(value);
                }
                if sized && let Ok(Ok(sizes)) = tokio::time::timeout(
                    Duration::from_secs(60),
                    kuvo_os::disk_usage::measure(vec![tree.root.clone()], 0),
                )
                .await
                    && let Some(size) = sizes.get(&tree.root)
                {
                    view["size"] = json!(size);
                }
            }
            view
        }).buffered(at_once).collect().await;
        let restorable: Vec<Value> = stream::iter(&records.restorable).map(listed_saved).buffered(AT_ONCE).collect().await;
        Ok(json!({"worktrees":worktrees,"restorable":restorable}))
    }

    async fn create(&self, body: &Value) -> Result<Value, Refusal> {
        let project = body["project"]
            .as_str()
            .map(Path::new)
            .filter(|p| p.is_absolute() && p.is_dir())
            .ok_or_else(|| bad("Send the project's folder on this machine as {\"project\"}."))?;
        let owner = self.clone();
        let project = project.to_owned();
        tokio::spawn(async move {
            let _turn = owner.turn.lock().await;
            read(&owner.home)?;
            owner.engine.create_worktree(&project).await
        })
        .await
        .map_err(storage)?
    }

    async fn record(&self, body: &Value) -> Result<Value, Refusal> {
        let _turn = self.turn.lock().await;
        let absolute = |key: &str| {
            body[key]
                .as_str()
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
        };
        if body["removed"] == true {
            let (Some(folder), Some(project)) = (absolute("folder"), absolute("project")) else {
                return Err(bad("Send {removed: true, project, folder}."));
            };
            if folder == project {
                return Err(bad("Send {removed: true, project, folder}."));
            }
            change(&self.home, |records| {
                let key = folder.to_string_lossy().into_owned();
                if !records
                    .worktrees
                    .iter()
                    .any(|tree| tree.root == folder || tree.folder() == folder)
                    && !records.removed.contains_key(&key)
                    && !records.handed_over.contains_key(&key)
                {
                    records.handed_over.insert(key, json!(project));
                }
            })
            .await?;
        } else {
            let invalid = || bad("Send {project, root, folder?, branch, base?}.");
            let project = absolute("project").ok_or_else(invalid)?;
            let root = absolute("root").ok_or_else(invalid)?;
            let folder = if body["folder"].is_string() {
                absolute("folder").ok_or_else(invalid)?
            } else {
                root.clone()
            };
            let branch = body["branch"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or_else(invalid)?
                .to_owned();
            if !root.exists() {
                return Err(missing());
            }
            let tree = Tree {
                project,
                root,
                folder: Some(folder),
                branch,
                base: body["base"].as_str().map(str::to_owned),
                made: None,
                prefix: None,
                used: None,
                restored: None,
                detached: None,
                mark: None,
                taken_over: None,
                named: None,
                extra: Map::new(),
            };
            change(&self.home, |records| {
                if !records.worktrees.iter().any(|old| old.root == tree.root) {
                    records.worktrees.push(tree);
                }
            })
            .await?;
        }
        Ok(json!({}))
    }

    /// Brings one back, also with none of its sessions going on.
    async fn restore(&self, body: &Value) -> Result<Value, Refusal> {
        let folder = body["folder"].as_str().map(PathBuf::from).ok_or_else(not_restorable)?;
        // (One that's just being put away is waited for, and comes back.)
        let _inside = self.engine.folders().enter(&folder).await.map_err(|error| conflict(error.to_string()))?;
        let place = Place::of(&folder);
        let back = read(&self.home)?.worktrees.into_iter().find(|tree| Place::of(&tree.root) == place || Place::of(tree.folder()) == place);
        back.map(|tree| tree.as_told()).ok_or_else(not_restorable)
    }

    /// Names the branches Kuvo made after what their sessions are about.
    async fn name_due(&self, records: &Records) -> Result<(), Refusal> {
        if !records.worktrees.iter().any(|tree| tree.made.as_deref() == Some(tree.branch.as_str())) {
            return Ok(());
        }
        // (One session that can't be read keeps no other from its name.)
        let Ok(rows) = self.engine.sessions_read().await else { return Ok(()) };
        let rows = Conversations::new(rows);
        for tree in &records.worktrees {
            if tree.made.as_deref() != Some(tree.branch.as_str()) || !tree.root.is_dir() {
                continue;
            }
            let place = Place::of(tree.folder());
            let Some(title) = rows
                .rows
                .iter()
                .filter(|row| row.independent && row.place == place)
                .map(|row| slug(&row.title))
                .find(|title| !title.is_empty())
            else {
                continue;
            };
            if git(
                &tree.root,
                &[
                    "rev-parse",
                    "--abbrev-ref",
                    &format!("{}@{{upstream}}", tree.branch),
                ],
            )
            .await
            .is_some()
                || on_remote(&tree.root, &tree.branch).await
            {
                continue;
            }
            let name = format!("{}{}", tree.prefix.as_deref().unwrap_or_default(), title);
            let Some(branch) = free_branch(&tree.root, &name).await else {
                continue;
            };
            let renamed = git(&tree.root, &["branch", "-m", &tree.branch, &branch])
                .await
                .is_some();
            let branch = if renamed {
                branch
            } else {
                let Some(now) =
                    git(&tree.root, &["symbolic-ref", "--quiet", "--short", "HEAD"]).await
                else {
                    continue;
                };
                if now == tree.branch {
                    continue;
                }
                now
            };
            change(&self.home, |records| {
                if let Some(current) = records
                    .worktrees
                    .iter_mut()
                    .find(|current| current.root == tree.root && current.branch == tree.branch)
                {
                    current.branch = branch;
                }
            })
            .await?;
            if renamed {
                for row in tree.among(&rows) {
                    let _ = self.engine.tell_worktree(&row.session).await;
                }
            }
        }
        Ok(())
    }

    /// Puts away the worktrees no session goes on in, and answers with how long that took of it.
    async fn sweep(&self, due: &mut tokio::sync::watch::Receiver<()>) -> (Duration, Result<(), Refusal>) {
        let _turn = self.turn.lock().await;
        let (began, mut putting_away) = (Instant::now(), Duration::ZERO);
        let swept = self.sweep_in_turn(due, &mut putting_away).await;
        (began.elapsed().saturating_sub(putting_away), swept)
    }

    async fn sweep_in_turn(&self, due: &mut tokio::sync::watch::Receiver<()>, putting_away: &mut Duration) -> Result<(), Refusal> {
        self.recover().await;
        self.move_snapshots().await?;
        let records = read(&self.home)?;
        self.forget_returned(&records).await?;
        if records.worktrees.is_empty() && records.restorable.is_empty() {
            return Ok(());
        }
        due.borrow_and_update();
        self.name_due(&records).await?;
        // (Where one session can't be read, any worktree may be its: all stay.)
        let Ok(mut rows) = self.conversations().await else {
            return Ok(());
        };
        self.adopt(&records, &rows).await;
        let mut used = Vec::new();
        // (One with a session again: what was agreed for its last one is over.)
        let goes_on: Vec<_> = records.worktrees.iter().filter(|tree| tree.named.is_some() && tree.has_session(&rows)).map(|tree| tree.root.clone()).collect();
        for tree in &records.worktrees {
            if match tree.used {
                None => tree.has_session(&rows),
                Some(false) => tree.among(&rows).iter().any(|row| row.independent && !row.archived),
                Some(true) => false,
            } {
                used.push(tree.root.clone());
            }
        }
        if !used.is_empty() || !goes_on.is_empty() {
            change(&self.home, |records| {
                for tree in &mut records.worktrees {
                    if used.contains(&tree.root) {
                        tree.used = Some(true);
                    }
                    if goes_on.contains(&tree.root) {
                        tree.named = None;
                    }
                }
            })
            .await?;
        }
        let goes = |tree: &Tree, rows: &Conversations| {
            let here = tree.among(rows);
            (tree.used == Some(true) || (tree.used == Some(false) && !here.iter().any(|row| row.independent)))
                && !here.iter().any(|row| row.running || row.independent && !row.archived)
        };
        for tree in read(&self.home)?.worktrees {
            if !goes(&tree, &rows) || self.stays_because(&tree.root).is_some() {
                continue;
            }
            // (A conversation changed since they were read: it may be one that goes on in this one.)
            let Ok(changed) = due.has_changed() else { return Ok(()) };
            if changed {
                let Ok(now) = self.conversations().await else { return Ok(()) };
                rows = now;
                if !goes(&tree, &rows) {
                    continue;
                }
            }
            let keep = tree.has_session(&rows);
            // (Nobody said it can go: not at once.)
            let unused = (!keep && tree.named.is_none()).then_some(auto::AT_LEAST);
            let rule = room::Rule { keep, unused, or_merged: false, now: std::time::SystemTime::now(), low: true };
            let began = Instant::now();
            // (One that stays was only looked at, and may be again in the next sweep.)
            if self.put_away_noted(&tree.root, &rows, rule).await.is_ok() {
                *putting_away += began.elapsed();
            }
        }
        self.forget_alone(&records, &rows).await?;
        Ok(())
    }

    /// What was kept of those no session goes on in goes: at once where the person agreed to just
    /// that, otherwise after a week.
    async fn forget_alone(&self, records: &Records, rows: &Conversations) -> Result<(), Refusal> {
        let now = kuvo_store::now_ms_u64();
        let mut over = Vec::new();
        let (mut alone, mut in_use) = (Vec::new(), Vec::new());
        for saved in &records.restorable {
            let agreed = saved.id.is_some() && saved.tree.named == saved.id;
            match saved.alone_since {
                since if saved.tree.has_session(rows) => in_use.extend(since.map(|_| &saved.tree.root)),
                _ if agreed => over.push(saved),
                Some(since) if now.saturating_sub(since) >= KEPT_FOR_MS => over.push(saved),
                Some(_) => {}
                None => alone.push(&saved.tree.root),
            }
        }
        if !alone.is_empty() || !in_use.is_empty() {
            change(&self.home, |records| {
                for saved in &mut records.restorable {
                    if alone.contains(&&saved.tree.root) {
                        saved.alone_since = Some(now);
                    } else if in_use.contains(&&saved.tree.root) {
                        saved.alone_since = None;
                    }
                }
            })
            .await?;
        }
        // (Nobody starts in one from here on; and a session that did since `rows` were read keeps it.)
        let over: Vec<_> = over.into_iter().filter_map(|saved| Some((saved, self.engine.folders().close(&saved.tree.root)?))).collect();
        if over.is_empty() {
            return Ok(());
        }
        let Ok(rows) = self.conversations().await else { return Ok(()) };
        let kept = read(&self.home)?.restorable;
        let still = |saved: &Saved| kept.iter().any(|now| now.tree.root == saved.tree.root && now.id == saved.id && now.snapshot == saved.snapshot);
        let over: Vec<_> = over.into_iter().filter(|(saved, _)| still(saved) && !saved.tree.has_session(&rows)).collect();
        let mut gone = Vec::new();
        for (saved, _closed) in &over {
            if self.forget(saved).await { gone.push(saved.tree.root.clone()); }
        }
        change(&self.home, |records| records.restorable.retain(|saved| !gone.contains(&saved.tree.root))).await
    }

    /// What was kept of those that have been back for a week goes.
    async fn forget_returned(&self, records: &Records) -> Result<(), Refusal> {
        let now = kuvo_store::now_ms_u64();
        let over: Vec<_> = records.returned.iter().filter(|each| now.saturating_sub(each.back) >= KEPT_FOR_MS).collect();
        if over.is_empty() {
            return Ok(());
        }
        let mut removed = Vec::new();
        for each in over {
            if self.forget(&each.saved).await { removed.push(each); }
        }
        change(&self.home, |records| {
            records.returned.retain(|kept| !removed.iter().any(|gone| gone.back == kept.back && gone.saved.tree.root == kept.saved.tree.root));
        })
        .await
    }

    /// Marks those from before there were marks, while a session still says they're Kuvo's.
    async fn adopt(&self, records: &Records, rows: &Conversations) {
        let mut gitdirs = super::put_away::Gitdirs::default();
        for tree in records.worktrees.iter().filter(|tree| tree.mark.is_none()) {
            if self.old_ones_are_kuvos(tree, tree.has_session(rows))
                && let Some(gitdir) = gitdirs.of(super::put_away::Git { low: true }, &tree.project, &tree.root).await
            {
                let _ = self.ours(tree, &gitdir, true).await;
            }
        }
    }
}

/// Sweeps as this computer's conversations change in a way that can change its worktrees. What
/// comes while a sweep runs is told by one sweep after it: a slow sweep never falls behind the
/// agents' feed, which then lost events and swept again at once, all the time (#5165).
fn watch(owner: Owner) {
    let (due, sweeps) = tokio::sync::watch::channel(());
    tokio::spawn(listen(owner.clone(), due));
    tokio::spawn(sweep_when(owner, sweeps));
}

/// Sweeps now, and once more for all that came since the last one began, after a rest as long as
/// that one was slow: where conversations change all the time, looking through many worktrees
/// takes a twentieth of it.
async fn sweep_when(owner: Owner, mut due: tokio::sync::watch::Receiver<()>) {
    // (None is put away while an update is on trial.)
    while kuvo_store::kuvo_updates::on_trial(&owner.home) {
        timer_fires::sleep(Timer::WorktreesSweepRest, Duration::from_secs(5)).await;
    }
    loop {
        let (looking, _) = owner.sweep(&mut due).await;
        timer_fires::sleep(Timer::WorktreesSweepRest, (looking * 20).clamp(Duration::from_secs(1), Duration::from_secs(600))).await;
        if due.changed().await.is_err() {
            return;
        }
    }
}

/// What the agents and their files say, turned into "sweep": a conversation made, renamed,
/// archived, brought back or deleted, a run ended, the engine back.
async fn listen(owner: Owner, due: tokio::sync::watch::Sender<()>) {
    use kuvo_os::watch::{Notice, Options, WatchHub};
    let mut states = owner.engine.states();
    let mut agents = owner.engine.agent_events();
    // (A conversation archived, brought back or deleted changes only its file in the agents'
    // store: their events say nothing of it.)
    let files = WatchHub::default();
    let mut conversations = files
        .subscribe(owner.home.join("agents/sessions"), Options { create: true, recursive: true })
        .await
        .ok();
    // COMPAT(2027-03-11): The agent can report a finished turn before its holder has durably
    // cleared the active-turn note. Watch the holder records too, but only
    // sweep when their set of held conversations changes.
    // Goes when supported upgrades, restores and rollbacks no longer need the old records.
    let mut holder_files = files
        .subscribe(owner.home.join("run/agents/hold"), Options { create: true, recursive: false })
        .await
        .ok();
    let runtime = kuvo_store::home::Home::new(owner.home.clone())
        .ok()
        .map(|home| kuvo_agents::runtime::Runtime::for_home(&home));
    // The watch's initial rescan establishes the baseline and requests a
    // sweep after subscription, closing the startup race.
    let mut held: Option<std::collections::BTreeSet<String>> = None;
    loop {
        let wanted = tokio::select! {
            change = states.changed() => { if change.is_err() { return; } true },
            notice = async {
                match &mut conversations { Some(notices) => notices.recv().await, None => std::future::pending().await }
            } => match notice {
                Some(Notice::Changed { paths }) => {
                    // A whole conversation can arrive at once. Inotify may also see the
                    // folder before it can watch the first write of session.json inside.
                    let ids = paths.iter()
                        .filter_map(|path| {
                            let folder = if path.file_name()? == "session.json" { path.parent()? } else { path };
                            let id = folder.to_str()?;
                            (folder.components().count() == 1 && !id.starts_with('.')).then_some(id)
                        })
                        .collect::<std::collections::BTreeSet<_>>();
                    owner.concerns(ids).await
                }
                Some(Notice::Rescan | Notice::Failed(_)) => true,
                None => { conversations = None; false }
            },
            notice = async {
                match &mut holder_files { Some(notices) => notices.recv().await, None => std::future::pending().await }
            } => {
                let records_changed = match notice {
                    Some(Notice::Changed { paths }) => paths.iter().any(|path| path.extension().is_some_and(|ext| ext == "json")),
                    Some(Notice::Rescan | Notice::Failed(_)) => true,
                    None => { holder_files = None; false }
                };
                if records_changed && read(&owner.home).is_ok_and(|records| records.worktrees.is_empty() && records.restorable.is_empty()) {
                    held = None;
                    false
                } else if records_changed {
                    if let Some(runtime) = &runtime {
                        match runtime.held_sessions().await {
                            Ok(now) => {
                                let before = held.replace(now);
                                match (before.as_ref(), held.as_ref()) {
                                    (Some(before), Some(now)) => owner.concerns(
                                        before.symmetric_difference(now).map(String::as_str).collect()
                                    ).await,
                                    _ => true,
                                }
                            }
                            Err(_) => { held = None; true }
                        }
                    } else { true }
                } else { false }
            },
            event = async {
                match &mut agents { Some(events) => events.recv().await, None => std::future::pending().await }
            } => match event {
                // The finished turn's metadata and holder may settle after the
                // execution result. The later idle event confirms it is worth
                // another sweep, even if that earlier inventory still saw it busy.
                Ok(event) if matches!(event.kind, "session.execution.started" | "session.idle") => {
                    owner.concerns(std::collections::BTreeSet::from([event.session.as_str()])).await
                }
                Ok(event) => {
                    if event.kind == "session.created" { let _ = owner.engine.tell_worktree(&event.session).await; }
                    matches!(
                        event.kind,
                        "server.connected"
                            | "session.created"
                            | "session.deleted"
                            | "session.updated"
                            | "session.metadata.updated"
                            | "session.renamed"
                            | "session.execution.succeeded"
                            | "session.execution.failed"
                            | "session.execution.cancelled"
                            | "session.execution.interrupted"
                    )
                }
                Err(kuvo_engine::NotHeard::Missed) => true,
                Err(kuvo_engine::NotHeard::Closed) => { agents = None; false }
            },
        };
        if wanted && due.send(()).is_err() {
            return;
        }
    }
}

impl Owner {
    /// Whether a change to these conversations' files can change a worktree: one works in a
    /// worktree this computer keeps (or kept), or it's gone and may have.
    async fn concerns(&self, ids: std::collections::BTreeSet<&str>) -> bool {
        if ids.is_empty() {
            return false;
        }
        let Ok(records) = read(&self.home) else { return true };
        let trees = records
            .worktrees
            .iter()
            .chain(records.restorable.iter().map(|saved| &saved.tree))
            .collect::<Vec<_>>();
        if trees.is_empty() {
            return false;
        }
        for id in ids {
            let Some(folder) = self.engine.conversation_folder(id).await else { return true };
            let place = Place::of(&folder);
            if trees.iter().any(|tree| folder.starts_with(&tree.root) || Place::of(&tree.root).holds(&place)) {
                return true;
            }
        }
        false
    }
}

pub(super) fn register(registry: &mut Registry, owner: Owner, account: &Path) {
    use kuvo_protocol::routes::*;
    let keeper: Arc<dyn kuvo_store::folders::Keeper> = Arc::new(owner.clone());
    owner.engine.folders().kept_by(&keeper);
    watch(owner.clone());
    if auto::by_itself(&owner.home, account) {
        auto::watch(owner.clone());
    }
    let listed = owner.clone();
    registry.register::<get_kuvo_worktrees::Spec, _, _>(Access::Any, move |call| {
        // (The folders hold their keeper weakly: it lives as long as the routes do.)
        let _ = &keeper;
        let owner = listed.clone();
        async move {
            let asked = |key: &str, value: &str| call.request.path.split_once('?').is_some_and(|(_, query)| {
                form_urlencoded::parse(query.as_bytes()).any(|(k, v)| k == key && v == value)
            });
            Ok(RouteReply::json_as_kept::<200>(owner.list(asked("records", "1"), !asked("sizes", "0")).await?))
        }
    });
    let followed = owner.clone();
    registry.register::<get_kuvo_worktrees_events::Spec, _, _>(Access::Any, move |call| {
        let owner = followed.clone();
        async move {
            let mut changes = work::WORKTREES.changes(&owner.home.join("run"));
            let stream = async_stream::try_stream! {
                let mut last = None;
                loop {
                    let row = match owner.list(true, false).await { Ok(row) => row, Err(_) => break };
                    if last.as_ref() != Some(&row) {
                        last = Some(row.clone());
                        let body = serde_json::from_value(row).map_err(std::io::Error::other)?;
                        yield kuvo_server::JsonLine::<get_kuvo_worktrees_events::Spec,200>::new(body)?;
                    }
                    tokio::select! {
                        _ = call.cancel.cancelled() => break,
changed = changes.changed() => if changed.is_err() { break; },
                    }
                }
            };
            Ok(RouteReply::ndjson::<200>(stream))
        }
    });
    macro_rules! route {
        ($route:ident, $method:ident) => {
            let owner = owner.clone();
            registry.register::<$route::Spec, _, _>(Access::Any, move |call| {
                let owner = owner.clone();
                async move {
                    let body =
                        serde_json::from_slice::<Value>(&call.request.body).unwrap_or_default();
                    Ok(RouteReply::json_as_kept::<200>(owner.$method(&body).await?))
                }
            });
        };
    }
    route!(post_kuvo_worktrees, create);
    route!(post_kuvo_worktrees_record, record);
    route!(post_kuvo_worktrees_restore, restore);
}

/// A sweep reads this computer's conversations once, however many checkouts it removes (#5260).
#[cfg(test)]
mod sweep_tests {
    use super::*;
    use kuvo_engine::{AgentSessionRead, AgentSessionSource};
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// The coding agents, with no conversations: counting each time they're all listed.
    struct Listed(AtomicUsize);

    impl AgentSessionSource for Listed {
        fn inventory(&self) -> AgentSessionRead<'_> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(Vec::new()) })
        }
    }

    /// The lookup finds just those that comparing every conversation finds, in the same order: also
    /// beside folders whose names begin alike, and for one that knows the folder by another name.
    #[test]
    fn a_folders_conversations_are_those_in_it_whatever_is_named_like_it() {
        let names = ["a", "a/b/c", "a-b", "a.b", "ab", "a/b", "a b", "a/b-c", "A0", "a/b"];
        let row = |(n, folder): (usize, String)| WorktreeConversation {
            session: format!("ses_{n}"),
            title: String::new(),
            independent: true,
            place: Place::of(Path::new(folder.trim_start_matches("/named"))),
            folder: folder.into(),
            archived: false,
            running: false,
            used: None,
        };
        let folders = names.iter().flat_map(|name| [format!("/nowhere/{name}"), format!("/named/nowhere/{name}")]);
        let rows = Conversations::new(folders.enumerate().map(row).collect());
        for root in names.iter().flat_map(|name| [format!("/nowhere/{name}"), format!("/named/nowhere/{name}")]).chain(["/nowhere".into(), "/no".into()]) {
            let (root, place) = (Path::new(&root), Place::of(Path::new(&root)));
            let compared: Vec<_> = rows.rows.iter().filter(|row| place.holds(&row.place) || row.folder.starts_with(root)).collect();
            assert_eq!(rows.within(root), compared, "{}", root.display());
        }
    }

    /// Many conversations, two of them in each of many worktrees.
    struct Many(std::path::PathBuf);

    impl AgentSessionSource for Many {
        fn inventory(&self) -> AgentSessionRead<'_> {
            Box::pin(async {
                Ok((0..600)
                    .map(|n| {
                        let folder = self.0.join(if n < 400 { format!("t{}/app", n / 2) } else { format!("chat{n}") });
                        let header = json!({"id": format!("ses_{n}"), "location": {"directory": folder}, "time": {"created": 1}});
                        kuvo_engine::AgentSessionRow { header: header.as_object().unwrap().clone(), running: false }
                    })
                    .collect())
            })
        }
    }

    /// With thousands of conversations and worktrees, comparing each with each took a sweep
    /// seconds, and a worktree put away stayed on the lists that long.
    #[tokio::test]
    async fn a_sweep_looks_up_each_worktrees_conversations_among_many() {
        let home = tempfile::tempdir().unwrap();
        let engine = Engine::new(home.path().to_owned(), Default::default())
            .unwrap()
            .with_agent_sessions(Arc::new(Many(home.path().to_owned())));
        let owner = Owner::new(engine, home.path().to_owned());
        let saved = change(home.path(), |records| {
            records.worktrees = (0..200)
                .map(|n| serde_json::from_value(json!({"project": home.path(), "root": home.path().join(format!("t{n}")), "branch": "b", "used": true})).unwrap())
                .collect();
        })
        .await;
        assert!(saved.is_ok(), "records kept");
        let Ok(rows) = owner.conversations().await else { panic!("conversations read") };
        let Ok(records) = read(home.path()) else { panic!("records read") };
        for (n, tree) in records.worktrees.iter().enumerate() {
            let here: Vec<_> = tree.among(&rows).iter().map(|row| row.session.clone()).collect();
            assert_eq!(here, [format!("ses_{}", n * 2), format!("ses_{}", n * 2 + 1)]);
        }

        let before = LOOKED_AT.get();
        let (_due, mut sweeps) = tokio::sync::watch::channel(());
        assert!(owner.sweep(&mut sweeps).await.1.is_ok(), "swept");
        let looked = LOOKED_AT.get() - before;
        // (Compared each with each, one pass over them is 120000.)
        assert!(looked < 60_000, "{looked} conversations looked at for 200 worktrees");
        assert!(read(home.path()).is_ok_and(|records| records.worktrees.len() == 200), "all stay");
    }

    /// Conversations that take a while to read, one of which changes each time they are.
    struct Busy {
        reads: AtomicUsize,
        due: tokio::sync::watch::Sender<()>,
    }

    impl AgentSessionSource for Busy {
        fn inventory(&self) -> AgentSessionRead<'_> {
            Box::pin(async {
                self.reads.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_secs(40)).await;
                self.due.send_replace(());
                Ok(Vec::new())
            })
        }
    }

    /// Its sessions can't be read at the moment it would go: every third read of a sweep.
    struct Unreadable(AtomicUsize, tokio::sync::watch::Sender<()>);

    impl AgentSessionSource for Unreadable {
        fn inventory(&self) -> AgentSessionRead<'_> {
            Box::pin(async {
                let read = self.0.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_secs(5)).await;
                self.1.send_replace(());
                if read % 3 == 2 { Err(std::io::Error::other("busy")) } else { Ok(Vec::new()) }
            })
        }
    }

    /// Finding out that a worktree stays is looking too, and is rested from.
    #[tokio::test(start_paused = true)]
    async fn a_worktree_that_stays_for_now_is_not_looked_at_back_to_back() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("stays");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("work"), "kept").unwrap();
        let (due, sweeps) = tokio::sync::watch::channel(());
        let agents = Arc::new(Unreadable(AtomicUsize::new(0), due));
        let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(agents.clone());
        let saved = change(home.path(), |records| {
            records.worktrees = vec![serde_json::from_value(json!({"project": home.path().join("project"), "root": root, "branch": "stays", "used": true})).unwrap()];
        })
        .await;
        assert!(saved.is_ok(), "records kept");
        let owner = Owner::new(engine, home.path().to_owned());
        let hour = tokio::time::timeout(Duration::from_secs(3600), sweep_when(owner, sweeps)).await;
        assert!(hour.is_err(), "it goes on");
        assert!(root.join("work").exists());
        // (15 seconds of looking and 300 of rest: 12 sweeps begin in an hour, each with three reads.)
        assert_eq!(agents.0.load(Ordering::SeqCst), 36);
    }

    /// A sweep slower than the time between two changes was followed by the next at once, for as
    /// long as Kuvo ran, and none of them got to putting anything away.
    #[tokio::test(start_paused = true)]
    async fn slow_sweeps_rest_between_while_conversations_change_all_the_time_and_still_put_away() {
        let home = tempfile::tempdir().unwrap();
        let (due, sweeps) = tokio::sync::watch::channel(());
        let agents = Arc::new(Busy { reads: AtomicUsize::new(0), due });
        let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(agents.clone());
        let saved = change(home.path(), |records| {
            records.worktrees = [("goes", json!(true)), ("stays", Value::Null)]
                .map(|(name, used)| serde_json::from_value(json!({"project": home.path().join("project"), "root": home.path().join(name), "branch": name, "used": used})).unwrap())
                .into();
        })
        .await;
        assert!(saved.is_ok(), "records kept");
        let owner = Owner::new(engine, home.path().to_owned());
        let hour = tokio::time::timeout(Duration::from_secs(3600), sweep_when(owner, sweeps)).await;
        assert!(hour.is_err(), "it goes on");
        let Ok(records) = read(home.path()) else { panic!("records read") };
        assert_eq!(records.worktrees.iter().map(|tree| tree.branch.as_str()).collect::<Vec<_>>(), ["stays"]);
        // (Two in the first sweep, as one changed before a worktree went, and one in each after it.)
        assert_eq!(agents.reads.load(Ordering::SeqCst), 7);
    }

    #[tokio::test]
    async fn one_sweep_lists_the_conversations_once_for_every_checkout_it_removes() {
        let home = tempfile::tempdir().unwrap();
        let agents = Arc::new(Listed(AtomicUsize::new(0)));
        let engine = Engine::new(home.path().to_owned(), Default::default())
            .unwrap()
            .with_agent_sessions(agents.clone());
        // Two used checkouts whose folders are gone, and one kept whose last session is gone.
        let gone = |name: &str| Tree {
            project: home.path().join("project"),
            root: home.path().join(name),
            branch: name.into(),
            folder: None,
            base: None,
            made: None,
            prefix: None,
            used: Some(true),
            restored: None,
            detached: None,
            mark: None,
            taken_over: None,
            named: Some("three".into()),
            extra: Map::new(),
        };
        let saved = change(home.path(), |records| {
            records.worktrees = vec![gone("one"), gone("two")];
            records.restorable =
                vec![Saved { tree: gone("three"), head: "0".repeat(40), snapshot: None, private: false, id: Some("three".into()), at: Some(1), bytes: None, alone_since: None }];
        })
        .await;
        assert!(saved.is_ok(), "records kept");
        let owner = Owner::new(engine, home.path().to_owned());
        let (_due, mut sweeps) = tokio::sync::watch::channel(());
        assert!(owner.sweep(&mut sweeps).await.1.is_ok(), "swept");
        let Ok(records) = read(home.path()) else { panic!("records read") };
        assert!(records.worktrees.is_empty(), "both checkouts removed");
        assert!(records.restorable.is_empty(), "the kept one let go");
        assert_eq!(agents.0.load(Ordering::SeqCst), 2, "the conversations listed once, and once more before anything kept goes");
    }
}

/// Git for Windows needs long paths both for Kuvo's checkout and inside agent commands.
#[cfg(all(test, windows))]
#[tokio::test]
async fn a_session_start_can_check_out_and_edit_long_paths_without_changing_git_settings() {
    use std::process::Command;
    let home = tempfile::tempdir().unwrap();
    let project = home.path().join("repo");
    let name = format!("{}/{}/note.txt", "a".repeat(105), "b".repeat(105));
    let file = project.join(&name);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "before").unwrap();
    let setup = |args: &[&str]| {
        let output = Command::new("git").current_dir(&project)
            .args(["-c", "core.longpaths=true", "-c", "user.name=T", "-c", "user.email=t@localhost"])
            .args(args).output().unwrap();
        assert!(output.status.success(), "{output:?}");
    };
    setup(&["init", "-q"]);
    setup(&["config", "core.longpaths", "false"]);
    setup(&["add", "."]);
    setup(&["commit", "-qm", "first"]);
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap()
        .with_worktree_git(Arc::new(Git));
    let tree = engine.create_worktree(&project).await.ok().expect("checked out");
    let root = Path::new(tree["root"].as_str().unwrap());
    assert!(root.join(&name).as_os_str().len() > 260);
    std::fs::write(root.join(&name), "after").unwrap();
    assert_eq!(git(root, &["diff", "--name-only"]).await.as_deref(), Some(name.as_str()));
    let out = Command::new("git").env_clear().envs(kuvo_agents::login_path::agent_environment())
        .current_dir(root).args(["checkout", "--", &name]).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(std::fs::read_to_string(root.join(&name)).unwrap(), "before");
    let config = Command::new("git").current_dir(&project)
        .args(["config", "--local", "core.longpaths"]).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&config.stdout).trim(), "false");
    assert!(git(&project, &["worktree", "remove", root.to_str().unwrap()]).await.is_some());
}
