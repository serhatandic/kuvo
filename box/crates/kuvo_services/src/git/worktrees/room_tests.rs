//! Worktrees put away and brought back, with real repositories in folders of the tests' own.

use super::{room::{Rule, Step}, *};
use kuvo_engine::{AgentAsk, AgentCall, AgentSessionRead, AgentSessionRow, AgentSessionSource, AgentWaiting};
use std::{
    collections::{BTreeMap, BTreeSet},
    os::unix::fs::{PermissionsExt, symlink},
    process::Command,
    sync::{Mutex, atomic::{AtomicBool, Ordering}},
    time::SystemTime,
};
use tokio::sync::watch;

pub(super) const DAY: Duration = Duration::from_secs(86_400);

/// The coding agents, with the sessions a test gives them.
pub(super) struct Agents {
    pub(super) rows: Mutex<Vec<Value>>,
    pub(super) running: watch::Sender<Arc<BTreeSet<String>>>,
    pub(super) waiting: watch::Sender<Arc<Vec<AgentWaiting>>>,
    pub(super) left_running: Mutex<BTreeSet<String>>,
    pub(super) told: Mutex<BTreeMap<(String, String), Option<String>>>,
    /// One of their sessions can't be read.
    pub(super) unreadable: AtomicBool,
    pub(super) stalled: AtomicBool,
    pub(super) inventories: std::sync::atomic::AtomicUsize,
}

impl AgentSessionSource for Agents {
    fn inventory(&self) -> AgentSessionRead<'_> {
        Box::pin(async {
            let running = self.running.borrow().clone();
            Ok(self
                .rows
                .lock()
                .unwrap()
                .iter()
                .map(|row| AgentSessionRow {
                    header: row.as_object().cloned().unwrap(),
                    running: running.contains(row["id"].as_str().unwrap()),
                })
                .collect())
        })
    }
    fn worktree_inventory(&self) -> AgentSessionRead<'_> {
        self.inventories.fetch_add(1, Ordering::SeqCst);
        if self.stalled.load(Ordering::SeqCst) {
            return Box::pin(std::future::pending());
        }
        if self.unreadable.load(Ordering::SeqCst) {
            return Box::pin(async { Err(std::io::Error::other("ses_one can't be read")) });
        }
        self.inventory()
    }
    fn session<'a>(&'a self, id: &'a str) -> AgentCall<'a, Option<Map<String, Value>>> {
        Box::pin(async move { Ok(self.rows.lock().unwrap().iter().find(|row| row["id"] == id).and_then(|row| row.as_object().cloned())) })
    }
    fn running_changes(&self) -> Option<watch::Receiver<Arc<BTreeSet<String>>>> {
        Some(self.running.subscribe())
    }
    fn waiting(&self) -> Option<watch::Receiver<Arc<Vec<AgentWaiting>>>> {
        Some(self.waiting.subscribe())
    }
    fn left_running<'a>(&'a self, id: &'a str) -> AgentCall<'a, Option<Value>> {
        Box::pin(async move { Ok(self.left_running.lock().unwrap().contains(id).then(|| json!({"commands":1}))) })
    }
    fn set_instruction<'a>(&'a self, id: &'a str, key: &'a str, text: Option<String>) -> AgentCall<'a, bool> {
        self.told.lock().unwrap().insert((id.into(), key.into()), text);
        Box::pin(async { Ok(true) })
    }
}

/// A computer of its own: Kuvo's folder, a project and one worktree of it.
pub(super) struct Here {
    pub(super) home: tempfile::TempDir,
    base: tempfile::TempDir,
    pub(super) project: PathBuf,
    pub(super) root: PathBuf,
    pub(super) agents: Arc<Agents>,
    pub(super) owner: Owner,
}

impl Drop for Here {
    fn drop(&mut self) {
        // TempDir alone can't remove work()'s read-only folder on Linux.
        let _ = super::super::put_away::remove(&self.base.path().join("trees"));
    }
}

fn git_command(folder: &Path) -> Command {
    let mut git = Command::new(kuvo_os::git::program());
    git.args(["-c", "user.name=T", "-c", "user.email=t@localhost", "-c", "protocol.file.allow=always"])
        .current_dir(folder);
    git
}

pub(super) fn git_in(folder: &Path, args: &[&str]) -> String {
    let out = git_command(folder).args(args).output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

pub(super) fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn on(engine: Engine, home: &Path) -> Owner {
    let owner = Owner::new(engine, home.to_owned());
    let keeper: Arc<dyn kuvo_store::folders::Keeper> = Arc::new(owner.clone());
    owner.engine.folders().kept_by(&keeper);
    // (Held weakly there: these tests' computers last as long as the tests.)
    std::mem::forget(keeper);
    owner
}

impl Here {
    /// The records as they're kept, and as a test makes them.
    fn kept(&self) -> Value {
        work::WORKTREES.read(&self.home.path().join("run")).unwrap().unwrap()
    }

    fn keep(&self, records: &Value) {
        work::WORKTREES.change(&self.home.path().join("run"), |kept| { *kept = Some(records.clone()); Ok::<_, work::Error>(()) }).unwrap();
    }

    pub(super) async fn new() -> Self {
        Self::on_disk(tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()).await
    }

    async fn on_disk(home: tempfile::TempDir, base: tempfile::TempDir) -> Self {
        for folder in ["run", "box"] {
            std::fs::create_dir_all(home.path().join(folder)).unwrap();
        }
        let at = std::fs::canonicalize(base.path()).unwrap();
        let (project, root) = (at.join("app"), at.join("trees/one"));
        write(&project.join("code.txt"), "one\n");
        write(&project.join("web/page.txt"), "page\n");
        write(&project.join("run.sh"), "#!/bin/sh\n");
        std::fs::set_permissions(project.join("run.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();
        write(&project.join(".gitignore"), ".env\nnode_modules\ntarget\ndata/\nnotes/\n*.log\n");
        git_in(&project, &["init", "-q", "-b", "main"]);
        git_in(&project, &["add", "."]);
        git_in(&project, &["commit", "-qm", "first"]);
        git_in(&project, &["worktree", "add", "-q", "-b", "kuvo/one", root.to_str().unwrap()]);
        let agents = Arc::new(Agents {
            rows: Mutex::default(),
            running: watch::channel(Arc::default()).0,
            waiting: watch::channel(Arc::default()).0,
            left_running: Mutex::default(),
            told: Mutex::default(),
            unreadable: AtomicBool::default(),
            stalled: AtomicBool::default(),
            inventories: Default::default(),
        });
        let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(agents.clone());
        let here = Self { owner: on(engine, home.path()), home, base, project, root, agents };
        here.record(&here.root, "kuvo/one").await;
        here.session("ses_one", &here.root, 0);
        here
    }

    /// The worktree at `root`, recorded and marked as Kuvo does when it makes one.
    pub(super) async fn record(&self, root: &Path, branch: &str) {
        let mark = kuvo_engine::new_mark().unwrap();
        if root != self.project && root.exists() {
            kuvo_engine::set_mark(Path::new(git_in(root, &["rev-parse", "--absolute-git-dir"]).trim()), &mark).unwrap();
        }
        let tree: Tree = serde_json::from_value(json!({"project":self.project,"root":root,"branch":branch,"base":"main","mark":mark})).unwrap();
        assert!(change(self.home.path(), |records| records.worktrees.push(tree)).await.is_ok());
    }

    /// A session last used `days` ago.
    fn session(&self, id: &str, folder: &Path, days: u64) {
        self.session_used(id, folder, kuvo_store::now_ms_u64() - days * 86_400_000);
    }

    /// A session last used at `used`, in milliseconds.
    pub(super) fn session_used(&self, id: &str, folder: &Path, used: u64) {
        self.agents.rows.lock().unwrap().push(json!({"id":id,"title":"One","location":{"directory":folder},"time":{"created":1,"updated":used,"activity":used}}));
    }

    /// A sweep saw it in use before the person deleted its last session.
    async fn lets_go(&self) {
        self.sweep().await;
        self.delete_last_session().await;
    }

    /// Record only what the deletion question can see at this moment.
    async fn delete_last_session(&self) {
        self.agents.rows.lock().unwrap().clear();
        use kuvo_engine::WorktreeGit;
        let mark = self.records().worktrees.first().and_then(|tree| tree.mark.clone()).unwrap_or_default();
        let named = super::Git.as_is(&self.project, &self.root, &mark).await;
        let noted = change(self.home.path(), |records| {
            records.worktrees.iter_mut().for_each(|tree| tree.named = named.clone());
            records.restorable.iter_mut().for_each(|saved| saved.tree.named = saved.id.clone());
        });
        assert!(noted.await.is_ok());
    }

    /// `days` go by with no session in it, and it's swept.
    async fn alone_for(&self, days: u64) {
        let aged = change(self.home.path(), |records| {
            for saved in &mut records.restorable {
                saved.alone_since = saved.alone_since.map(|since| since - days * 86_400_000);
            }
        });
        assert!(aged.await.is_ok());
        self.sweep().await;
    }

    /// Put away with its last session gone, whenever that was.
    async fn away_alone(&self) -> Result<u64, String> {
        self.away_as(Rule { keep: false, unused: None, or_merged: false, now: SystemTime::now(), low: false }).await
    }

    async fn sweep(&self) {
        let (_due, mut sweeps) = watch::channel(());
        assert!(self.owner.sweep(&mut sweeps).await.1.is_ok());
    }

    pub(super) async fn away(&self) -> Result<u64, String> {
        self.away_as(Rule { keep: true, unused: None, or_merged: false, now: SystemTime::now(), low: false }).await
    }

    /// Not put away as `rule` says, for `why`.
    async fn refuses(&self, rule: Rule, why: &str) {
        let said = self.away_as(rule).await.expect_err(why);
        assert!(said.contains(why), "expected “{why}”, was told: {said}");
    }

    async fn away_as(&self, rule: Rule) -> Result<u64, String> {
        let rows = self.owner.conversations().await.unwrap();
        self.owner.put_away(&self.root, &rows, rule).await.map_err(|stays| stays.why)
    }

    /// As a turn, a terminal or a command does before it starts in `folder`.
    pub(super) async fn go_on(&self, folder: &Path) -> Result<(), String> {
        self.owner.engine.folders().enter(folder).await.map(drop).map_err(|error| error.to_string())
    }

    pub(super) fn records(&self) -> Records {
        read(self.home.path()).ok().unwrap()
    }

    /// Kuvo again after a stop, with what's on the disk.
    fn restarted(&mut self) {
        let engine = Engine::new(self.home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(self.agents.clone());
        self.owner = on(engine, self.home.path());
    }

    pub(super) fn told(&self, session: &str) -> Option<String> {
        self.agents.told.lock().unwrap().get(&(session.to_owned(), "kuvo.worktree-back".to_owned())).cloned().flatten()
    }

    fn private(&self) -> PathBuf {
        std::fs::read_dir(self.home.path().join("box/put-away-git")).unwrap().next().unwrap().unwrap().path()
    }

    fn saved_git(&self, args: &[&str]) -> String {
        let out = git_command(&self.project).args(args)
            .env("GIT_ALTERNATE_OBJECT_DIRECTORIES", self.private().join("objects")).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    fn refs(&self) -> String {
        git_in(&self.project, &["for-each-ref", "--format=%(refname) %(objectname)", "refs/kuvo", "refs/heads"])
    }

    /// Nothing of a worktree that's here is still kept but for its week after coming back, nor half done.
    pub(super) fn assert_settled(&self) {
        let returned = self.records().returned.len();
        assert_eq!(self.refs().matches("refs/kuvo/worktrees").count(), 0, "{}", self.refs());
        assert_eq!(kuvo_store::files::list_of(&self.home.path().join("box/put-away")).len(), returned);
        assert!(self.records().moving.is_empty() && self.records().restorable.is_empty());
        let beside: Vec<_> = kuvo_store::files::list_of(self.root.parent().unwrap());
        assert!(beside.iter().all(|name| !name.to_string_lossy().starts_with('.')), "{beside:?}");
        assert_eq!(git_in(&self.project, &["worktree", "list", "--porcelain"]).matches("prunable").count(), 0);
    }
}

/// Everything in a worktree, and all that Git says of it.
#[derive(Debug, PartialEq)]
struct Whole {
    files: BTreeMap<PathBuf, (u32, String)>,
    status: String,
    staged: String,
    changed: String,
    head: String,
    on: String,
    log: String,
}

fn whole(root: &Path) -> Whole {
    let mut files = BTreeMap::new();
    let mut folders = vec![root.to_owned()];
    while let Some(at) = folders.pop() {
        for entry in std::fs::read_dir(at).unwrap() {
            let path = entry.unwrap().path();
            let place = path.strip_prefix(root).unwrap().to_owned();
            if ["node_modules", "target", ".git"].iter().any(|name| place == Path::new(name)) {
                continue;
            }
            let info = std::fs::symlink_metadata(&path).unwrap();
            let what = if info.is_symlink() {
                format!("-> {}", std::fs::read_link(&path).unwrap().display())
            } else if info.is_dir() {
                folders.push(path);
                "folder".to_owned()
            } else {
                hex::encode(std::fs::read(&path).unwrap())
            };
            files.insert(place, (info.permissions().mode(), what));
        }
    }
    let log = git_in(root, &["reflog", "--format=%H %gs"]);
    Whole {
        files,
        status: git_in(root, &["status", "--porcelain=v2", "--branch", "--untracked-files=all"]),
        staged: git_in(root, &["diff", "--cached", "--binary"]),
        changed: git_in(root, &["diff", "--binary"]),
        head: git_in(root, &["rev-parse", "HEAD"]),
        on: git_in(root, &["branch", "--show-current"]),
        log,
    }
}

/// Everything someone can have made in a worktree.
pub(super) fn work(root: &Path) {
    write(&root.join("code.txt"), "one\ncommitted\n");
    git_in(root, &["commit", "-qam", "mine"]);
    write(&root.join("code.txt"), "one\nstaged\n");
    git_in(root, &["add", "code.txt"]);
    write(&root.join("code.txt"), "one\nstaged\nand not\n");
    write(&root.join("web/new page é.txt"), "untracked\n");
    std::fs::remove_file(root.join("web/page.txt")).unwrap();
    write(&root.join(".env"), "KEY=1\n");
    std::fs::set_permissions(root.join(".env"), std::fs::Permissions::from_mode(0o600)).unwrap();
    write(&root.join("notes/today.txt"), "mine\n");
    // (Ignored with the folder it's in, not as a build's output: it can be anything.)
    write(&root.join("notes/out/drawing.txt"), "mine too\n");
    std::fs::create_dir_all(root.join("notes/empty")).unwrap();
    std::fs::create_dir_all(root.join("empty")).unwrap();
    symlink("../.env", root.join("notes/link")).unwrap();
    write(&root.join("locked/file.txt"), "read-only\n");
    std::fs::set_permissions(root.join("locked/file.txt"), std::fs::Permissions::from_mode(0o444)).unwrap();
    std::fs::set_permissions(root.join("locked"), std::fs::Permissions::from_mode(0o555)).unwrap();
    write(&root.join("node_modules/left/index.js"), "installed\n");
    write(&root.join("target/app"), "built\n");
    write(&root.join("target/.rustc_info.json"), "{}\n");
}

#[tokio::test]
async fn everything_someone_made_comes_back_as_it_was_and_only_packages_and_builds_dont() {
    let here = Here::new().await;
    work(&here.root);
    let before = whole(&here.root);
    write(&here.root.join("node_modules/payload"), &"x".repeat(128 * 1024));
    let freed = here.away().await.unwrap();
    assert!(freed > 0);
    assert!(!here.root.exists());
    assert_eq!(here.records().worktrees.len(), 0);
    assert_eq!(kuvo_store::files::list_of(here.root.parent().unwrap()).len(), 0, "nothing beside it either");
    let kept = std::fs::metadata(here.home.path().join("box/put-away")).unwrap();
    assert_eq!(kept.permissions().mode() & 0o777, 0o700, "only the user reads it");
    // (A cleanup of the repository doesn't take what's kept.)
    git_in(&here.project, &["gc", "-q", "--prune=now"]);

    here.go_on(&here.root.join("web")).await.unwrap();
    assert_eq!(whole(&here.root), before);
    assert!(!here.root.join("node_modules").exists() && !here.root.join("target").exists());
    let told = here.told("ses_one").unwrap();
    assert!(told.contains("`node_modules`, `target`") && told.contains("install or build again"), "{told}");
    here.assert_settled();
}

#[tokio::test]
async fn a_worktree_with_nothing_of_its_own_comes_back_too_and_its_agent_isnt_told() {
    let here = Here::new().await;
    let before = whole(&here.root);
    here.away().await.unwrap();
    here.go_on(&here.root).await.unwrap();
    assert_eq!(whole(&here.root), before);
    assert_eq!(here.told("ses_one"), None);
    here.assert_settled();
}

#[tokio::test]
async fn commits_on_no_branch_and_undone_ones_are_still_there() {
    let here = Here::new().await;
    write(&here.root.join("code.txt"), "undone\n");
    git_in(&here.root, &["commit", "-qam", "undone"]);
    let undone = git_in(&here.root, &["rev-parse", "HEAD"]);
    git_in(&here.root, &["reset", "-q", "--hard", "HEAD~1"]);
    git_in(&here.root, &["checkout", "-q", "--detach"]);
    write(&here.root.join("code.txt"), "loose\n");
    git_in(&here.root, &["commit", "-qam", "loose"]);
    let before = whole(&here.root);
    here.away().await.unwrap();
    git_in(&here.project, &["reflog", "expire", "--expire=now", "--expire-unreachable=now", "--all"]);
    git_in(&here.project, &["gc", "-q", "--prune=now"]);
    here.go_on(&here.root).await.unwrap();
    assert_eq!(whole(&here.root), before);
    git_in(&here.root, &["cat-file", "-e", undone.trim()]);
    assert_eq!(here.told("ses_one"), None, "it wasn't on a branch before either");
}

#[tokio::test]
async fn a_file_git_stores_otherwise_than_its_written_comes_back_as_written() {
    let here = Here::new().await;
    git_in(&here.project, &["config", "core.autocrlf", "input"]);
    git_in(&here.project, &["config", "filter.strip.clean", "sed s/secret//"]);
    write(&here.root.join(".gitattributes"), "*.nb filter=strip\n");
    write(&here.root.join("mixed.txt"), "a\r\nb\nc\r\n");
    write(&here.root.join("result.nb"), "a secret result\n");
    git_in(&here.root, &["add", "."]);
    git_in(&here.root, &["commit", "-qm", "stored otherwise"]);
    let read = |name: &str| std::fs::read_to_string(here.root.join(name)).unwrap();
    here.away().await.unwrap();
    here.go_on(&here.root).await.unwrap();
    assert_eq!(read("mixed.txt"), "a\r\nb\nc\r\n");
    assert_eq!(read("result.nb"), "a secret result\n");
}

/// Refused, with everything where it was and nothing half done.
async fn stays(here: &Here, why: &str) {
    let before = whole(&here.root);
    let said = here.away().await.expect_err(why);
    assert!(said.contains(why), "{said}");
    assert_eq!(whole(&here.root), before);
    here.assert_settled();
}

#[tokio::test]
async fn what_cant_be_kept_stays_with_the_reason() {
    // A submodule with its files.
    let here = Here::new().await;
    let other = here.project.with_file_name("other");
    write(&other.join("lib.txt"), "lib\n");
    git_in(&other, &["init", "-q"]);
    git_in(&other, &["add", "."]);
    git_in(&other, &["commit", "-qm", "lib"]);
    git_in(&here.root, &["submodule", "--quiet", "add", other.to_str().unwrap(), "lib"]);
    stays(&here, "submodule").await;

    // A repository of its own.
    let here = Here::new().await;
    write(&here.root.join("inner/file.txt"), "x\n");
    git_in(&here.root.join("inner"), &["init", "-q"]);
    stays(&here, "another Git repository in it, at “inner”").await;
    std::fs::remove_dir_all(here.root.join("inner")).unwrap();

    // More than Kuvo keeps that Git ignores.
    let data = here.root.join("data/big");
    write(&data, "");
    std::fs::File::options().write(true).open(&data).unwrap().set_len(101 * 1024 * 1024).unwrap();
    let said = here.away().await.unwrap_err();
    assert_eq!(said, "“data” holds 101 MB that Git doesn’t keep, and Kuvo keeps at most 100 MB.");
    here.assert_settled();
    std::fs::remove_dir_all(here.root.join("data")).unwrap();

    // Something underway, and what Git was told to overlook.
    git_in(&here.root, &["update-index", "--assume-unchanged", "code.txt"]);
    write(&here.root.join("code.txt"), "overlooked\n");
    stays(&here, "overlook").await;
    git_in(&here.root, &["update-index", "--no-assume-unchanged", "code.txt"]);
    git_in(&here.root, &["commit", "-qam", "mine"]);
    write(&here.project.join("code.txt"), "theirs\n");
    git_in(&here.project, &["commit", "-qam", "theirs"]);
    let merge = git_command(&here.root).args(["merge", "main"]).output().unwrap();
    assert!(!merge.status.success());
    let conflicts = git_in(&here.root, &["diff", "--name-only", "--diff-filter=U"]);
    assert_eq!(conflicts.trim_end(), "code.txt", "{}", String::from_utf8_lossy(&merge.stderr));
    stays(&here, "A merge is underway").await;
    git_in(&here.root, &["merge", "--abort"]);

    // Locked, unreadable, and its project gone.
    git_in(&here.project, &["worktree", "lock", here.root.to_str().unwrap()]);
    stays(&here, "locked in Git").await;
    git_in(&here.project, &["worktree", "unlock", here.root.to_str().unwrap()]);
    write(&here.root.join("notes/private/file"), "x");
    let private = here.root.join("notes/private");
    std::fs::set_permissions(&private, std::fs::Permissions::from_mode(0o000)).unwrap();
    let said = here.away().await.unwrap_err();
    std::fs::set_permissions(&private, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(said, "“notes/private” can’t be read.");
    std::fs::rename(&here.project, here.project.with_file_name("moved")).unwrap();
    assert_eq!(here.away().await.unwrap_err(), "Its project can’t be read.");
    assert!(here.root.join("code.txt").exists());
}

/// The version an update goes back to knows nothing of one put away by this one.
#[tokio::test]
async fn none_is_put_away_while_an_update_can_still_go_back() {
    let here = Here::new().await;
    let trial = here.home.path().join("run/test-storage-trial");
    std::fs::create_dir_all(trial.parent().unwrap()).unwrap();
    std::fs::write(&trial, "").unwrap();
    assert!(here.away().await.unwrap_err().contains("still checking its update"));
    assert!(here.root.exists());
    std::fs::remove_file(&trial).unwrap();
    here.away().await.unwrap();
    assert!(!here.root.exists());
}

#[tokio::test]
async fn a_worktree_not_made_by_kuvo_and_the_projects_own_folder_are_never_put_away() {
    let here = Here::new().await;
    let theirs = here.root.with_file_name("theirs");
    git_in(&here.project, &["worktree", "add", "-q", theirs.to_str().unwrap()]);
    let rule = Rule { keep: true, unused: None, or_merged: false, now: SystemTime::now(), low: false };
    let rows = here.owner.conversations().await.unwrap();
    for root in [&theirs, &here.project] {
        assert!(here.owner.put_away(root, &rows, rule).await.is_err());
        assert!(root.join("code.txt").exists());
    }
    // Not even where the records name the project's folder, and a session unused for long is in it.
    here.record(&here.project, "main").await;
    here.session("ses_main", &here.project, 90);
    let said = here.owner.put_away(&here.project, &rows, rule).await.unwrap_err();
    assert!(said.why.contains("isn’t a worktree of its project"), "{}", said.why);
    assert!(here.project.join("code.txt").exists());
}

#[tokio::test]
async fn unused_counts_from_the_last_session_in_any_of_its_folders_and_the_last_change_to_a_file() {
    let here = Here::new().await;
    let unused = |now| Rule { keep: true, unused: Some(14 * DAY), or_merged: false, now, low: false };
    let later = SystemTime::now() + 15 * DAY;
    // Used today by its session: not in fourteen days from now, but fifteen.
    here.refuses(unused(SystemTime::now() + 13 * DAY), "session was used").await;
    // One in a folder of it, used two days before that.
    here.agents.rows.lock().unwrap().clear();
    here.session("ses_one", &here.root, 90);
    let recent = kuvo_store::now_ms_u64() + 13 * 86_400_000;
    here.agents.rows.lock().unwrap().push(json!({"id":"ses_two","title":"Two","location":{"directory":here.root.join("web")},"time":{"created":1,"activity":recent}}));
    here.refuses(unused(later), "session was used").await;
    here.agents.rows.lock().unwrap().pop();
    // A file someone changed in an editor, and one a build made.
    for place in ["code.txt", "node_modules/fresh.js"] {
        write(&here.root.join(place), "changed\n");
        // (Closed again before it's asked: a program another test starts meanwhile has what's open here
        // open too, until it runs.)
        let changed = |at| std::fs::File::options().write(true).open(here.root.join(place)).unwrap().set_modified(at).unwrap();
        changed(SystemTime::now() + 13 * DAY);
        here.refuses(unused(later), "files changed").await;
        changed(SystemTime::now());
    }
    // A session that doesn't say when it was used counts as used.
    here.agents.rows.lock().unwrap().push(json!({"id":"ses_two","title":"Two","location":{"directory":here.root}}));
    assert!(here.away_as(unused(later)).await.is_err());
    here.agents.rows.lock().unwrap().pop();
    here.away_as(unused(later)).await.unwrap();
    assert!(!here.root.exists());
}

/// "Merged, or not used for a day": asked for, a merged one goes though its files changed today. By
/// itself Kuvo waits its fourteen days all the same.
#[tokio::test]
async fn a_merged_one_goes_when_asked_however_lately_its_files_changed() {
    let here = Here::new().await;
    here.agents.rows.lock().unwrap().clear();
    here.session("ses_one", &here.root, 90);
    let rule = |or_merged| Rule { keep: true, unused: Some(DAY), or_merged, now: SystemTime::now(), low: false };
    write(&here.root.join("code.txt"), "two\n");
    git_in(&here.root, &["commit", "-qam", "Second"]);
    assert!(here.away_as(rule(true)).await.unwrap_err().contains("files changed"), "not merged");
    git_in(&here.project, &["merge", "-q", "--ff-only", "kuvo/one"]);
    write(&here.root.join("draft.txt"), "more\n");
    assert!(here.away_as(rule(true)).await.unwrap_err().contains("files changed"), "changed since it was merged");
    std::fs::remove_file(here.root.join("draft.txt")).unwrap();
    assert!(here.away_as(rule(false)).await.unwrap_err().contains("files changed"), "by itself");
    here.away_as(rule(true)).await.unwrap();
    assert!(!here.root.exists());
}

#[tokio::test]
async fn one_in_use_stays_whatever_uses_it() {
    let here = Here::new().await;
    here.session("ses_two", &here.root.join("web"), 0);
    // One session of several works, waits for an answer, or left a command running.
    here.agents.running.send_replace(Arc::new(BTreeSet::from(["ses_two".to_owned()])));
    stays(&here, "An agent works in it.").await;
    here.agents.running.send_replace(Arc::default());
    here.agents.waiting.send_replace(Arc::new(vec![AgentWaiting { id: "a".into(), session: "ses_two".into(), at: 1, ask: AgentAsk::Question }]));
    stays(&here, "waits for your answer").await;
    here.agents.waiting.send_replace(Arc::default());
    here.agents.left_running.lock().unwrap().insert("ses_two".into());
    stays(&here, "A command runs in it.").await;
    here.agents.left_running.lock().unwrap().clear();
    // Paused, waiting at a limit, or with a message waiting.
    for (queue, why) in [
        (json!({"paused":true,"userPaused":true}), "paused"),
        (json!({"paused":true,"limitStop":{"message":"Limit","resetsAt":1}}), "usage limit"),
        (json!({"waiting":[{"id":"msg_1","text":"later","at":1}]}), "A message waits"),
    ] {
        kuvo_store::test_queue::save(here.home.path(), "ses_two", queue);
        stays(&here, why).await;
    }
    kuvo_store::test_queue::save(here.home.path(), "ses_two", json!({}));
    // A turn, a terminal or a command in one of its folders.
    let inside = here.owner.engine.folders().enter(&here.root.join("web")).await.unwrap();
    stays(&here, "Something works in it.").await;
    drop(inside);
    // A program Kuvo doesn't know of.
    let mut sleep = Command::new("/bin/sleep").arg("60").current_dir(here.root.join("web")).spawn().unwrap();
    let said = here.away().await;
    sleep.kill().unwrap();
    sleep.wait().unwrap();
    assert_eq!(said.unwrap_err(), "sleep has it open.");
    here.assert_settled();
    here.away().await.unwrap();
}

/// Kuvo's own pages, an editor and a prompt all ask Git how a worktree stands: that's over in a
/// moment, and doesn't keep it.
#[tokio::test]
async fn git_only_looking_at_it_is_waited_for() {
    let here = Here::new().await;
    let mut git = Command::new("git").args(["hash-object", "--stdin"]).current_dir(&here.root)
        .stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::null()).spawn().unwrap();
    let root = std::fs::canonicalize(&here.root).unwrap();
    while kuvo_os::process::working_in(&root).unwrap().as_deref() != Some("git") {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let looks = tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        drop(git.stdin.take());
        git.wait().unwrap();
    });
    let said = here.away().await;
    looks.await.unwrap();
    said.unwrap();
    assert!(!here.root.exists());
}

/// Runs `then` as putting away comes to `step`, while it waits there.
async fn at_step(here: &Here, step: Step, then: impl AsyncFnOnce(&Here)) {
    let (reached, mut told) = tokio::sync::mpsc::unbounded_channel();
    *here.owner.steps.0.lock().unwrap() = Some(Box::new(move |now| now == step && reached.send(()).is_ok()));
    let halfway = here.away();
    tokio::pin!(halfway);
    tokio::select! {
        done = &mut halfway => panic!("it didn't come to {step:?}: {done:?}"),
        _ = told.recv() => {}
    }
    then(here).await;
}

#[tokio::test]
async fn one_that_starts_being_used_at_that_moment_stays_or_comes_back() {
    // A message comes while it's being kept: it's given up for it, with nothing changed.
    let here = Here::new().await;
    work(&here.root);
    let before = whole(&here.root);
    let (reached, mut told) = tokio::sync::mpsc::unbounded_channel();
    let going_on = Arc::new(tokio::sync::Notify::new());
    let waits = here.owner.engine.folders().clone();
    *here.owner.steps.0.lock().unwrap() = Some(Box::new(move |now| {
        if now == Step::Noted {
            let _ = reached.send(());
        }
        false
    }));
    let (root, started) = (here.root.clone(), going_on.clone());
    let message = tokio::spawn(async move {
        told.recv().await;
        started.notify_one();
        waits.enter(&root).await.map(|_| std::fs::read_to_string(root.join(".env")).unwrap())
    });
    let said = here.away().await;
    assert_eq!(message.await.unwrap().unwrap(), "KEY=1\n", "the message finds its worktree");
    match said {
        Err(why) => assert_eq!(why, "Its session goes on."),
        Ok(_) => here.go_on(&here.root).await.unwrap(),
    }
    *here.owner.steps.0.lock().unwrap() = None;
    assert_eq!(whole(&here.root), before);
    here.assert_settled();
}

#[tokio::test]
async fn a_program_that_writes_in_it_at_the_last_moment_keeps_it_here() {
    let here = Here::new().await;
    work(&here.root);
    // As the folder has its other name already, a program that had it open writes.
    let root = here.root.clone();
    *here.owner.steps.0.lock().unwrap() = Some(Box::new(move |now| {
        if now == Step::Renamed {
            let aside = std::fs::read_dir(root.parent().unwrap()).unwrap().next().unwrap().unwrap().path();
            std::fs::write(aside.join("notes/today.txt"), "mine\nand more\n").unwrap();
        }
        false
    }));
    assert_eq!(here.away().await.unwrap_err(), "It changed while it was being put away.");
    assert_eq!(std::fs::read_to_string(here.root.join("notes/today.txt")).unwrap(), "mine\nand more\n");
    here.assert_settled();
}

#[tokio::test]
async fn a_stop_halfway_leaves_it_here_or_put_away_and_never_half() {
    for step in [Step::Noted, Step::Kept, Step::Renamed, Step::Recorded, Step::Deleted] {
        let mut here = Here::new().await;
        work(&here.root);
        let before = whole(&here.root);
        at_step(&here, step, async |_| {}).await;
        here.restarted();
        here.owner.recover().await;
        let away = matches!(step, Step::Recorded | Step::Deleted);
        assert_eq!(!here.root.exists(), away, "{step:?}");
        assert!(here.records().moving.is_empty(), "{step:?}");
        here.go_on(&here.root).await.unwrap();
        assert_eq!(whole(&here.root), before, "{step:?}");
        here.assert_settled();
    }
}

/// Set aside when Kuvo stopped, and it can't have its name back at once: its disk isn't connected
/// yet, or something holds it. Its session never goes on without what's in it.
#[tokio::test]
async fn one_still_set_aside_comes_back_with_all_thats_in_it() {
    for unplugged in [true, false] {
        let mut here = Here::new().await;
        work(&here.root);
        let before = whole(&here.root);
        at_step(&here, Step::Renamed, async |_| {}).await;
        here.restarted();
        let (trees, away) = (here.root.parent().unwrap().to_owned(), here.project.with_file_name("unplugged"));
        let held = |mode| std::fs::set_permissions(&trees, std::fs::Permissions::from_mode(mode)).unwrap();
        if unplugged {
            std::fs::rename(&trees, &away).unwrap();
            here.owner.recover().await;
            std::fs::rename(&away, &trees).unwrap();
        } else {
            held(0o555);
            here.owner.recover().await;
            let said = here.go_on(&here.root).await;
            held(0o755);
            assert!(said.unwrap_err().contains("Nothing in it is lost"));
            assert_eq!(here.records().worktrees.len(), 1);
        }
        assert_eq!(here.records().moving.len(), 1);
        here.go_on(&here.root).await.unwrap();
        assert_eq!(whole(&here.root), before, "{unplugged}");
        here.assert_settled();
    }
}

#[tokio::test]
async fn a_stop_while_it_comes_back_loses_nothing_either() {
    for step in [Step::MadeAside, Step::Moved, Step::RecordedBack] {
        let mut here = Here::new().await;
        work(&here.root);
        let before = whole(&here.root);
        here.away().await.unwrap();
        let (reached, mut told) = tokio::sync::mpsc::unbounded_channel();
        *here.owner.steps.0.lock().unwrap() = Some(Box::new(move |now| now == step && reached.send(()).is_ok()));
        let coming = here.owner.come_back(&here.root);
        tokio::select! {
            _ = coming => panic!("it didn't come to {step:?}"),
            _ = told.recv() => {}
        }
        here.restarted();
        here.go_on(&here.root).await.unwrap();
        assert_eq!(whole(&here.root), before, "{step:?}");
        assert!(here.records().moving.is_empty(), "{step:?}");
        assert_eq!(here.records().worktrees.len(), 1);
        if step != Step::RecordedBack {
            here.assert_settled();
        }
    }
}

#[tokio::test]
async fn sessions_that_share_it_all_have_it_back_at_once() {
    let here = Here::new().await;
    here.session("ses_two", &here.root.join("web"), 0);
    work(&here.root);
    let before = whole(&here.root);
    here.away().await.unwrap();
    let web = here.root.join("web");
    let (one, two) = tokio::join!(here.go_on(&here.root), here.go_on(&web));
    assert_eq!((one, two), (Ok(()), Ok(())));
    assert_eq!(whole(&here.root), before);
    assert!(here.told("ses_one").is_some() && here.told("ses_one") == here.told("ses_two"));
    here.assert_settled();
}

#[tokio::test]
async fn it_comes_back_where_it_was_whatever_became_of_its_branch() {
    // Deleted: made again where it was.
    let here = Here::new().await;
    work(&here.root);
    let before = whole(&here.root);
    here.away().await.unwrap();
    git_in(&here.project, &["branch", "-qD", "kuvo/one"]);
    here.go_on(&here.root).await.unwrap();
    assert_eq!(whole(&here.root), before);

    // Moved on: without a branch, which stays where it is. Checked out elsewhere: the same.
    for elsewhere in [false, true] {
        let here = Here::new().await;
        work(&here.root);
        let before = whole(&here.root);
        here.away().await.unwrap();
        let other = here.root.with_file_name("other");
        git_in(&here.project, &["worktree", "add", "-q", other.to_str().unwrap(), "kuvo/one"]);
        if !elsewhere {
            write(&other.join("code.txt"), "newer\n");
            git_in(&other, &["commit", "-qam", "newer"]);
        }
        let branch = git_in(&here.project, &["rev-parse", "kuvo/one"]);
        here.go_on(&here.root).await.unwrap();
        let after = whole(&here.root);
        assert_eq!((&after.files, &after.head, &after.staged, &after.changed), (&before.files, &before.head, &before.staged, &before.changed));
        assert_eq!(after.on.trim(), "", "on no branch");
        assert_eq!(git_in(&here.project, &["rev-parse", "kuvo/one"]), branch, "nobody's branch moved");
        let told = here.told("ses_one").unwrap();
        let why = if elsewhere { "is checked out in" } else { "has moved on" };
        assert!(told.contains(why) && told.contains(&before.head[..12]) && told.contains("Tell the user"), "{told}");
        let works = here.agents.told.lock().unwrap().get(&("ses_one".to_owned(), "kuvo.worktree".to_owned())).cloned().flatten().unwrap();
        assert!(works.contains("at a commit without a branch") && !works.contains("kuvo/one"), "{works}");
    }
}

#[tokio::test]
async fn it_waits_where_it_cant_come_back_and_says_why() {
    let here = Here::new().await;
    work(&here.root);
    let before = whole(&here.root);
    here.away().await.unwrap();
    write(&here.root.join("theirs.txt"), "someone else's\n");
    assert!(here.go_on(&here.root).await.unwrap_err().contains("Something else is in its folder now"));
    assert_eq!(std::fs::read_to_string(here.root.join("theirs.txt")).unwrap(), "someone else's\n");
    std::fs::remove_dir_all(&here.root).unwrap();
    let moved = here.project.with_file_name("moved");
    std::fs::rename(&here.project, &moved).unwrap();
    assert!(here.go_on(&here.root).await.unwrap_err().contains("project’s folder is gone"));
    let could = |folder: &Path| here.owner.engine.folders().could_come_back(folder);
    assert!(!could(&here.root));
    std::fs::rename(&moved, &here.project).unwrap();
    assert_eq!([could(&here.root), could(&here.root.join("web")), could(&moved)], [true, true, false]);
    here.go_on(&here.root).await.unwrap();
    assert_eq!(whole(&here.root), before);
    here.assert_settled();
}

#[tokio::test]
async fn an_empty_leftover_goes_and_with_a_session_comes_back_as_its_last_commit() {
    let here = Here::new().await;
    write(&here.root.join("code.txt"), "mine\n");
    git_in(&here.root, &["commit", "-qam", "mine"]);
    let head = git_in(&here.root, &["rev-parse", "HEAD"]);
    std::fs::remove_dir_all(&here.root).unwrap();
    assert_eq!(here.away().await, Ok(0));
    assert!(here.records().worktrees.is_empty());
    assert!(!git_in(&here.project, &["worktree", "list"]).contains("trees/one"));
    here.go_on(&here.root).await.unwrap();
    assert_eq!(git_in(&here.root, &["rev-parse", "HEAD"]), head);
    assert!(here.told("ses_one").unwrap().contains("weren't staged may be missing"));

    // Without one, its last commit is remembered for a week; its branch never goes.
    std::fs::remove_dir_all(&here.root).unwrap();
    here.agents.rows.lock().unwrap().clear();
    here.away().await.unwrap();
    here.sweep().await;
    assert_eq!(here.records().restorable.len(), 1);
    here.alone_for(7).await;
    assert!(here.records().restorable.is_empty());
    assert!(here.refs().contains("refs/heads/kuvo/one"));
    // Its disk not connected is no leftover.
    here.record(Path::new("/nowhere/at/all"), "kuvo/one").await;
    let rule = Rule { keep: true, unused: None, or_merged: false, now: SystemTime::now(), low: false };
    let said = here.owner.put_away(Path::new("/nowhere/at/all"), &Conversations::new(Vec::new()), rule).await.unwrap_err();
    assert_eq!(said.why, "Its folder isn’t there now.");
    assert_eq!(here.records().worktrees.len(), 1);
}

#[tokio::test]
async fn deleting_the_last_session_takes_what_was_kept_but_never_a_branch() {
    let here = Here::new().await;
    work(&here.root);
    here.away().await.unwrap();
    assert!(here.private().join("saved.json").is_file());
    here.lets_go().await;
    here.sweep().await;
    here.assert_settled();
    assert!(here.refs().contains("refs/heads/kuvo/one"));
}

/// Runs macOS's disk image tool, which now and then never comes back: it has a minute.
#[cfg(target_os = "macos")]
fn hdiutil(args: &[&str]) -> Result<(), String> {
    let mut child = Command::new("/usr/bin/hdiutil").args(args).spawn().unwrap();
    let ends = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        match child.try_wait().unwrap() {
            Some(status) if status.success() => return Ok(()),
            Some(status) => return Err(format!("hdiutil {args:?}: {status}")),
            None if std::time::Instant::now() >= ends => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("hdiutil {args:?} did not finish in a minute"));
            }
            None => std::thread::sleep(std::time::Duration::from_millis(20)),
        }
    }
}

/// The disk is full as it's being kept: a small one of the test's own.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn a_full_disk_leaves_it_as_it_was() {
    struct Disk(PathBuf);
    impl Drop for Disk {
        fn drop(&mut self) {
            let _ = hdiutil(&["detach", "-force", "-quiet", self.0.to_str().unwrap()]);
        }
    }
    let on = tempfile::tempdir().unwrap();
    let (image, mount) = (on.path().join("small.dmg"), on.path().join("disk"));
    std::fs::create_dir(&mount).unwrap();
    let made = |args: &[&str]| hdiutil(args).unwrap();
    made(&["create", "-quiet", "-size", "20m", "-fs", "HFS+", "-volname", "KuvoSmall", image.to_str().unwrap()]);
    made(&["attach", "-quiet", "-nobrowse", "-mountpoint", mount.to_str().unwrap(), image.to_str().unwrap()]);
    let disk = Disk(mount.clone());
    let here = Here::on_disk(tempfile::tempdir_in(&mount).unwrap(), tempfile::tempdir().unwrap()).await;
    work(&here.root);
    let noise: Vec<u8> = (0..30_000_000u32).map(|n| (n.wrapping_mul(2_654_435_761) >> 13) as u8).collect();
    std::fs::write(here.root.join("notes/noise"), noise).unwrap();
    stays(&here, "free space").await;
    std::fs::remove_file(here.root.join("notes/noise")).unwrap();
    // The project's object database and the saved pack are on different
    // volumes. Git must be able to publish the pack and read it back.
    let before = whole(&here.root);
    here.away().await.unwrap();
    git_in(&here.project, &["gc", "-q", "--prune=now"]);
    here.go_on(&here.root).await.unwrap();
    assert_eq!(whole(&here.root), before);
    drop(here);
    drop(disk);
}

/// Its submodules aren't checked out in it, as in every worktree Kuvo makes.
#[tokio::test]
async fn one_of_a_project_with_submodules_comes_back_too() {
    let here = Here::new().await;
    let other = here.project.with_file_name("other");
    write(&other.join("lib.txt"), "lib\n");
    git_in(&other, &["init", "-q"]);
    git_in(&other, &["add", "."]);
    git_in(&other, &["commit", "-qm", "lib"]);
    git_in(&here.project, &["submodule", "--quiet", "add", other.to_str().unwrap(), "lib"]);
    git_in(&here.project, &["commit", "-qm", "with lib"]);
    git_in(&here.root, &["merge", "-q", "--ff-only", "main"]);
    work(&here.root);
    let before = whole(&here.root);
    here.away().await.unwrap();
    here.go_on(&here.root).await.unwrap();
    assert_eq!(whole(&here.root), before);
    here.assert_settled();
}

/// Git keeps its branch to another worktree also while that one is between two of its commits.
#[tokio::test]
async fn it_comes_back_without_a_branch_git_wont_give_it() {
    let here = Here::new().await;
    work(&here.root);
    let before = whole(&here.root);
    here.away().await.unwrap();
    let other = here.root.with_file_name("other");
    git_in(&here.project, &["worktree", "add", "-q", other.to_str().unwrap(), "kuvo/one"]);
    let rebase = git_command(&other).args(["rebase", "-q", "--root", "-x", "false"]).output().unwrap();
    assert!(!rebase.status.success());
    let branch = git_in(&here.project, &["rev-parse", "kuvo/one"]);
    here.go_on(&here.root).await.unwrap();
    let after = whole(&here.root);
    assert_eq!((&after.files, &after.head, &after.staged), (&before.files, &before.head, &before.staged));
    assert_eq!(after.on.trim(), "");
    assert_eq!(git_in(&here.project, &["rev-parse", "kuvo/one"]), branch);
    assert!(here.told("ses_one").unwrap().contains("can’t use the branch kuvo/one"), "{:?}", here.told("ses_one"));
}

/// It was at its place again when the record couldn't be written (a full disk): the next try, in
/// the same Kuvo, takes it as it is.
#[tokio::test]
async fn one_thats_back_but_not_yet_recorded_is_taken_as_it_is() {
    let here = Here::new().await;
    work(&here.root);
    let before = whole(&here.root);
    here.away().await.unwrap();
    let (records, aside) = (here.home.path().join("run/work"), here.home.path().join("aside"));
    let (from, to) = (records.clone(), aside.clone());
    *here.owner.steps.0.lock().unwrap() = Some(Box::new(move |now| {
        if now == Step::Moved {
            std::fs::rename(&from, &to).unwrap();
            std::fs::write(&from, "").unwrap();
        }
        false
    }));
    let said = here.go_on(&here.root).await.unwrap_err();
    assert!(said.contains("couldn’t write down"), "{said}");
    std::fs::remove_file(&records).unwrap();
    std::fs::rename(&aside, &records).unwrap();
    *here.owner.steps.0.lock().unwrap() = None;
    here.go_on(&here.root).await.unwrap();
    assert_eq!(whole(&here.root), before);
    here.assert_settled();
}

/// Empty, and Git has no commit for it: whoever goes on there works in the folder as it is.
#[tokio::test]
async fn an_empty_folder_nothing_can_come_back_to_stays_for_its_session() {
    let here = Here::new().await;
    std::fs::remove_dir_all(&here.root).unwrap();
    git_in(&here.project, &["worktree", "prune"]);
    git_in(&here.project, &["branch", "-qD", "kuvo/one"]);
    std::fs::create_dir(&here.root).unwrap();
    assert!(here.away().await.unwrap_err().contains("last commit"));
    here.go_on(&here.root).await.unwrap();
    assert!(here.root.is_dir());
    assert_eq!(here.records().worktrees.len(), 1);
}

/// While one session can't be read, any worktree may be its: nothing goes, here or kept.
#[tokio::test]
async fn nothing_goes_while_a_session_cant_be_read() {
    let here = Here::new().await;
    work(&here.root);
    here.lets_go().await;
    here.agents.unreadable.store(true, Ordering::SeqCst);
    here.sweep().await;
    assert!(here.root.join(".env").exists());
    here.agents.unreadable.store(false, Ordering::SeqCst);
    here.session("ses_one", &here.root, 0);
    here.away().await.unwrap();
    here.lets_go().await;
    here.agents.unreadable.store(true, Ordering::SeqCst);
    here.sweep().await;
    assert_eq!(here.records().restorable.len(), 1);
}

/// A session that knows the folder by a link to it, or in other capitals, is still in it.
#[tokio::test]
async fn a_session_is_found_by_any_name_of_its_folder() {
    let link = tempfile::tempdir().unwrap();
    let here = Here::new().await;
    let through = link.path().join("trees");
    symlink(here.root.parent().unwrap(), &through).unwrap();
    let mut names = vec![through.join("one"), through.join("one/web")];
    // (It leads nowhere once the worktree is put away.)
    symlink(&here.root, link.path().join("straight")).unwrap();
    names.push(link.path().join("straight"));
    let capitals = here.root.with_file_name("ONE");
    if capitals.exists() {
        names.push(capitals);
    }
    for name in names {
        here.lets_go().await;
        here.session("ses_one", &name, 0);
        here.sweep().await;
        assert!(here.root.exists(), "{}", name.display());
        assert_eq!(here.owner.list(false, false).await.ok().unwrap()["worktrees"][0]["sessions"], 1);
        // Put away, it's what that session has back.
        here.away().await.unwrap();
        here.sweep().await;
        assert_eq!(here.records().restorable.len(), 1, "{}", name.display());
        here.go_on(&name).await.unwrap();
        assert!(here.root.join("code.txt").exists());
        here.assert_settled();
    }
}

/// Records that can't be read are never taken for none, nor written over; a row that can't is kept.
#[tokio::test]
async fn records_that_cant_be_read_stay_as_they_are() {
    let here = Here::new().await;
    let file = here.home.path().join("box/worktrees.json");
    let mut kept = here.kept();
    kept["worktrees"].as_array_mut().unwrap().push(json!({"root":7}));
    kept["later"] = json!({"a":1});
    here.keep(&kept);
    here.away().await.unwrap();
    let after = here.kept();
    assert_eq!((&after["worktrees"], &after["later"]), (&json!([{"root":7}]), &json!({"a":1})));
    std::fs::write(&file, "{\"worktrees\": [").unwrap();
    assert!(change(here.home.path(), |records| records.worktrees.clear()).await.is_err());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "{\"worktrees\": [");
    assert!(here.go_on(&here.root).await.unwrap_err().contains("can’t read where its worktrees are"));
}

/// Someone deleted Kuvo's and made their own of the same project at the same place.
#[tokio::test]
async fn a_checkout_someone_else_made_at_its_place_is_never_touched() {
    let here = Here::new().await;
    git_in(&here.project, &["worktree", "remove", here.root.to_str().unwrap()]);
    git_in(&here.project, &["worktree", "add", "-q", "-b", "theirs", here.root.to_str().unwrap()]);
    write(&here.root.join("theirs.txt"), "theirs\n");
    assert_eq!(here.away().await.unwrap_err(), "Kuvo didn’t make what’s in its folder now.");
    here.lets_go().await;
    here.sweep().await;
    assert_eq!(std::fs::read_to_string(here.root.join("theirs.txt")).unwrap(), "theirs\n");

    // Its folder gone (a disk that's away, say): what Git still knows of it is theirs too.
    here.session("ses_one", &here.root, 0);
    std::fs::rename(&here.root, here.root.with_file_name("elsewhere")).unwrap();
    here.away().await.unwrap();
    assert!(git_in(&here.project, &["worktree", "list", "--porcelain"]).contains("branch refs/heads/theirs"));
    assert_eq!(here.records().restorable[0].tree.branch, "kuvo/one");
}

/// The same, while one that comes back was stopped halfway: theirs isn't taken for it.
#[tokio::test]
async fn a_restore_taken_up_again_leaves_someone_elses_checkout_alone() {
    for step in [Step::MadeAside, Step::Moved] {
        let mut here = Here::new().await;
        work(&here.root);
        let before = whole(&here.root);
        here.away().await.unwrap();
        let (reached, mut told) = tokio::sync::mpsc::unbounded_channel();
        *here.owner.steps.0.lock().unwrap() = Some(Box::new(move |now| now == step && reached.send(()).is_ok()));
        tokio::select! {
            _ = here.owner.come_back(&here.root) => panic!("it didn't come to {step:?}"),
            _ = told.recv() => {}
        }
        for entry in std::fs::read_dir(here.root.parent().unwrap()).unwrap() {
            let _ = std::fs::set_permissions(entry.as_ref().unwrap().path().join("locked"), std::fs::Permissions::from_mode(0o755));
            std::fs::remove_dir_all(entry.unwrap().path()).unwrap();
        }
        git_in(&here.project, &["worktree", "prune"]);
        git_in(&here.project, &["worktree", "add", "-q", "-b", "theirs", here.root.to_str().unwrap()]);
        write(&here.root.join("theirs.txt"), "theirs\n");
        here.restarted();
        assert!(here.go_on(&here.root).await.unwrap_err().contains("Something else is in its folder now"), "{step:?}");
        assert!(here.records().worktrees.is_empty() && here.records().restorable.len() == 1, "{step:?}");
        assert_eq!(std::fs::read_to_string(here.root.join("theirs.txt")).unwrap(), "theirs\n");
        git_in(&here.project, &["worktree", "remove", "--force", here.root.to_str().unwrap()]);
        here.go_on(&here.root).await.unwrap();
        assert_eq!(whole(&here.root), before, "{step:?}");
    }
}

/// One from before Kuvo marked its worktrees is its own only in the folder Kuvo makes them in, and
/// with a session in it.
#[tokio::test]
async fn one_from_before_there_were_marks_goes_only_where_its_known_to_be_kuvos() {
    let here = Here::new().await;
    let unmark = |root: &Path| {
        std::fs::remove_file(Path::new(git_in(root, &["rev-parse", "--absolute-git-dir"]).trim()).join("kuvo-worktree")).unwrap();
        let root = root.to_owned();
        change(here.home.path(), move |records| records.worktrees.iter_mut().filter(|tree| tree.root == root).for_each(|tree| tree.mark = None))
    };
    // Anywhere else it could be anyone's.
    assert!(unmark(&here.root).await.is_ok());
    assert_eq!(here.away().await.unwrap_err(), "Kuvo can’t tell whether it made it.");
    here.sweep().await;
    assert!(here.root.exists() && here.records().worktrees[0].mark.is_none());

    let own = here.owner.engine.worktrees_home().join("abc123");
    let rule = |keep| Rule { keep, unused: None, or_merged: false, now: SystemTime::now(), low: false };
    for (name, session) in [("known", true), ("not", false)] {
        let root = own.join(name);
        git_in(&here.project, &["worktree", "add", "-q", "-b", name, root.to_str().unwrap()]);
        here.record(&root, name).await;
        assert!(unmark(&root).await.is_ok());
        if session {
            here.session("ses_known", &root, 0);
        }
    }
    let rows = here.owner.conversations().await.unwrap();
    let said = here.owner.put_away(&own.join("not"), &rows, rule(false)).await.unwrap_err();
    assert_eq!(said.why, "Kuvo can’t tell whether it made it.");
    // A sweep marks the one that's known: it can be put away from then on, also once its session is gone.
    here.sweep().await;
    let mark = |name: &str| here.records().worktrees.iter().find(|tree| tree.root.ends_with(name)).unwrap().mark.clone();
    assert!(mark("known").is_some() && mark("not").is_none());
    here.agents.rows.lock().unwrap().clear();
    // It can still be someone's own, made where Kuvo's was: whatever was agreed to, it's kept.
    use kuvo_engine::WorktreeGit;
    let known = own.join("known");
    write(&known.join("theirs.txt"), "theirs\n");
    let named = super::Git.as_is(&here.project, &known, &mark("known").unwrap()).await;
    assert!(named.is_some());
    let agreed = change(here.home.path(), |records| records.worktrees.iter_mut().for_each(|tree| tree.named = named.clone()));
    assert!(agreed.await.is_ok());
    here.owner.put_away(&known, &Conversations::new(Vec::new()), rule(false)).await.unwrap();
    assert!(!known.exists() && own.join("not").exists());
    here.go_on(&known).await.unwrap();
    assert_eq!(std::fs::read_to_string(known.join("theirs.txt")).unwrap(), "theirs\n");
}

/// A folder that's gone can never be marked: a thousand of them, each with a session, were each
/// asked about by every sweep, some thirty Gits a second for as long as Kuvo ran.
#[tokio::test]
async fn a_sweep_asks_git_once_for_a_project_and_never_about_folders_that_are_gone() {
    let here = Here::new().await;
    let own = here.owner.engine.worktrees_home().join("abc123");
    let here_still = ["a", "b", "c"].map(|name| own.join(name));
    let gone = (0..1000).map(|n| own.join(format!("gone{n}")));
    for root in &here_still {
        git_in(&here.project, &["worktree", "add", "-q", "--detach", root.to_str().unwrap()]);
    }
    let roots: Vec<_> = here_still.iter().cloned().chain(gone).collect();
    for (n, root) in roots.iter().enumerate() {
        here.session(&format!("ses_old{n}"), root, 0);
    }
    let old = roots.iter().map(|root| serde_json::from_value::<Tree>(json!({"project":here.project,"root":root,"branch":"b"})).unwrap());
    assert!(change(here.home.path(), |records| records.worktrees.extend(old)).await.is_ok());

    let mut asked = Vec::new();
    for _ in 0..2 {
        let before = crate::git::safe::STARTED.get();
        here.sweep().await;
        asked.push(crate::git::safe::STARTED.get() - before);
    }
    assert_eq!(asked, [1, 0], "Gits started by each sweep");
    let records = here.records();
    assert_eq!(records.worktrees.len(), 1004, "every record stays");
    let marked: Vec<_> = records.worktrees.iter().filter(|tree| tree.taken_over == Some(true)).map(|tree| &tree.root).collect();
    assert_eq!(marked, here_still.iter().collect::<Vec<_>>(), "those that are here are Kuvo's from now on");
}

/// Back at its place, it can still be lost to a power cut: what was kept stays a week longer.
#[tokio::test]
async fn whats_kept_stays_a_week_after_it_came_back() {
    let here = Here::new().await;
    work(&here.root);
    let before = whole(&here.root);
    here.away().await.unwrap();
    here.go_on(&here.root).await.unwrap();
    let days_later = async |days: u64| {
        let aged = change(here.home.path(), |records| records.returned.iter_mut().for_each(|each| each.back -= days * 86_400_000));
        assert!(aged.await.is_ok());
        here.sweep().await;
        here.records().returned.len()
    };
    assert_eq!(days_later(6).await, 1);
    let kept = here.records().returned[0].saved.clone();
    let files = here.home.path().join("box/put-away").join(kept.id.unwrap()).join("files");
    assert_eq!(std::fs::read_to_string(files.join(".env")).unwrap(), "KEY=1\n");
    assert_eq!(here.saved_git(&["show", &format!("{}:code.txt", kept.snapshot.unwrap())]), "one\nstaged\nand not\n");
    here.assert_settled();
    assert_eq!(days_later(1).await, 0);
    here.assert_settled();
    assert_eq!(whole(&here.root), before);
}

/// Its last session is deleted while a program has it open, and someone goes on in it: what they
/// let go of was what they saw then.
#[tokio::test]
async fn what_changed_after_its_last_session_was_deleted_is_kept() {
    // Nothing changed since: it goes as the person was told.
    let here = Here::new().await;
    work(&here.root);
    here.lets_go().await;
    here.sweep().await;
    assert!(!here.root.exists() && here.records().restorable.is_empty());
    here.assert_settled();

    type Change = fn(&Path);
    let changes: [(&str, Change); 4] = [
        ("a file", |root| write(&root.join("notes/today.txt"), "mine\nand more\n")),
        ("its permissions", |root| std::fs::set_permissions(root.join("run.sh"), std::fs::Permissions::from_mode(0o700)).unwrap()),
        ("only staged", |root| drop(git_in(root, &["add", "code.txt"]))),
        ("a commit", |root| drop(git_in(root, &["commit", "-q", "--allow-empty", "-m", "more"]))),
    ];
    for (what, change_it) in changes {
        let here = Here::new().await;
        work(&here.root);
        // With a private umask the checkout already gives run.sh mode 0700.
        std::fs::set_permissions(here.root.join("run.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut sleep = Command::new("/bin/sleep").arg("60").current_dir(here.root.join("web")).spawn().unwrap();
        here.lets_go().await;
        here.sweep().await;
        assert!(here.root.exists(), "{what}");
        std::thread::sleep(Duration::from_millis(20));
        change_it(&here.root);
        let before = whole(&here.root);
        sleep.kill().unwrap();
        sleep.wait().unwrap();
        here.sweep().await;
        assert!(!here.root.exists(), "{what}");
        // No sweep takes it for a week either, and it can come back.
        here.sweep().await;
        here.alone_for(6).await;
        assert_eq!(here.records().restorable.len(), 1, "{what}");
        here.go_on(&here.root).await.unwrap();
        assert_eq!(whole(&here.root), before, "{what}");
        here.sweep().await;
        assert!(here.root.exists(), "{what}: not at once again");
    }
}

/// Its last session is gone and no question named what's in it (two that shared it were deleted at
/// once, each question naming the other): it's put away as any other, and what was kept stays a week.
#[tokio::test]
async fn what_no_question_named_is_kept_for_a_week() {
    let here = Here::new().await;
    work(&here.root);
    let before = whole(&here.root);
    here.sweep().await;
    here.agents.rows.lock().unwrap().clear();
    here.sweep().await;
    assert!(here.root.exists(), "not at once");
    here.away_alone().await.unwrap();
    here.sweep().await;
    here.alone_for(6).await;
    // Someone goes on in it, and the week starts again after them.
    here.session("ses_two", &here.root, 0);
    here.sweep().await;
    here.agents.rows.lock().unwrap().clear();
    here.sweep().await;
    here.alone_for(6).await;
    here.go_on(&here.root).await.unwrap();
    assert_eq!(whole(&here.root), before);

    here.away_alone().await.unwrap();
    here.sweep().await;
    here.alone_for(7).await;
    assert!(here.records().restorable.is_empty());
    here.assert_settled();
    assert!(here.refs().contains("refs/heads/kuvo/one"));
}

/// What was agreed to counts for the last session there was then, not for one that came after.
#[tokio::test]
async fn whats_agreed_is_over_once_a_session_goes_on_in_it() {
    let here = Here::new().await;
    work(&here.root);
    here.lets_go().await;
    here.session("ses_two", &here.root, 0);
    here.sweep().await;
    here.agents.rows.lock().unwrap().clear();
    here.away_alone().await.unwrap();
    assert_eq!(here.records().restorable.len(), 1);
}

/// Commits made and undone are only in its own history: the question names none, so they're kept.
#[tokio::test]
async fn commits_only_its_history_has_are_kept_though_all_else_may_go() {
    let here = Here::new().await;
    git_in(&here.root, &["commit", "-q", "--allow-empty", "-m", "undone"]);
    let undone = git_in(&here.root, &["rev-parse", "HEAD"]);
    git_in(&here.root, &["reset", "-q", "--hard", "HEAD~1"]);
    here.lets_go().await;
    here.sweep().await;
    assert!(!here.root.exists());
    let kept = here.records().restorable[0].snapshot.clone().unwrap();
    assert!(here.saved_git(&["rev-list", &kept]).contains(undone.trim()));
}

/// Kuvo stopped as its folder was set aside, and its last session is deleted before that's put right:
/// the question found no folder and named nothing.
#[tokio::test]
async fn one_set_aside_as_its_last_session_was_deleted_is_kept() {
    let mut here = Here::new().await;
    work(&here.root);
    let before = whole(&here.root);
    here.sweep().await;
    at_step(&here, Step::Renamed, async |_| {}).await;
    here.restarted();
    // The first sweep on restart would already put the folder back.
    assert!(!here.root.exists());
    here.delete_last_session().await;
    assert!(here.records().worktrees[0].named.is_none());
    here.owner.recover().await;
    here.away_alone().await.unwrap();
    here.sweep().await;
    here.go_on(&here.root).await.unwrap();
    assert_eq!(whole(&here.root), before);
}

/// Put away, but the row that says so can't be read when Kuvo takes up what a stop left: it isn't
/// taken for absent, and what was kept stays.
#[tokio::test]
async fn whats_kept_stays_while_its_row_cant_be_read() {
    let mut here = Here::new().await;
    work(&here.root);
    let before = whole(&here.root);
    at_step(&here, Step::Deleted, async |_| {}).await;
    let good = here.kept();
    let mut bad = good.clone();
    bad["restorable"][0]["head"] = json!(7);
    here.keep(&bad);
    here.restarted();
    here.owner.recover().await;
    assert!(here.private().join("saved.json").is_file());
    // An older or newer Kuvo that can read it has all of it.
    here.keep(&good);
    here.restarted();
    here.go_on(&here.root).await.unwrap();
    assert_eq!(whole(&here.root), before);
    here.assert_settled();
}

/// The same with its folder half deleted: that isn't put back as if it were whole, and what was kept
/// of it stays.
#[tokio::test]
async fn a_folder_half_deleted_is_never_taken_for_the_whole_worktree() {
    let mut here = Here::new().await;
    work(&here.root);
    let before = whole(&here.root);
    at_step(&here, Step::Recorded, async |_| {}).await;
    let aside = here.records().moving[0].aside.clone();
    std::fs::remove_file(aside.join(".env")).unwrap();
    std::fs::remove_dir_all(aside.join("notes")).unwrap();
    let good = here.kept();
    let mut bad = good.clone();
    bad["restorable"][0]["head"] = json!(7);
    here.keep(&bad);
    here.restarted();
    here.owner.recover().await;
    assert!(!here.root.exists(), "half of it isn't it");
    assert!(here.private().join("saved.json").is_file());
    assert_eq!(kuvo_store::files::list_of(&here.home.path().join("box/put-away")).len(), 1);

    here.keep(&good);
    here.restarted();
    here.go_on(&here.root).await.unwrap();
    assert_eq!(whole(&here.root), before);
    here.assert_settled();
}

/// New files count too, and before anything is written: it can go because the disk is almost full.
#[tokio::test]
async fn too_much_thats_new_stays_and_nothing_of_it_is_written() {
    let here = Here::new().await;
    let objects = || git_in(&here.project, &["count-objects", "-v"]);
    let before = objects();
    for (place, size) in [("film.mov", 60), ("data/film.mov", 41)] {
        write(&here.root.join(place), "");
        std::fs::File::options().write(true).open(here.root.join(place)).unwrap().set_len(size * 1024 * 1024).unwrap();
    }
    let said = here.away().await.unwrap_err();
    assert_eq!(said, "“film.mov” holds 60 MB that Git doesn’t keep, and Kuvo keeps at most 100 MB.");
    assert_eq!(objects(), before);
    here.assert_settled();
    std::fs::remove_file(here.root.join("data/film.mov")).unwrap();
    here.away().await.unwrap();
    here.go_on(&here.root).await.unwrap();
    assert_eq!(std::fs::metadata(here.root.join("film.mov")).unwrap().len(), 60 * 1024 * 1024);
}

/// `out` can be anyone's: it's left out only where a tool's own file in it says what it is.
#[tokio::test]
async fn a_builds_name_alone_leaves_nothing_out() {
    // The Mac checks every other process for open files. Between fork and
    // exec, another test's child can still hold this test's descriptors.
    // Make the worktree only inside a process running this one test.
    #[cfg(target_os = "macos")]
    if std::env::var_os("KUVO_TEST_BUILD_NAMES_ALONE").is_none() {
        let test = concat!(module_path!(), "::a_builds_name_alone_leaves_nothing_out");
        let ran = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test.split_once("::").unwrap().1])
            .env("KUVO_TEST_BUILD_NAMES_ALONE", "1")
            .output().unwrap();
        let out = String::from_utf8_lossy(&ran.stdout);
        assert!(ran.status.success() && out.contains("1 passed"), "{out}\n{}", String::from_utf8_lossy(&ran.stderr));
        return;
    }
    let here = Here::new().await;
    write(&here.project.join(".git/info/exclude"), "out\ndist\nbuild\ncoverage\nPods\n");
    let mine = ["out/drawing.txt", "dist/letter.txt", "build/plan.txt", "coverage/insurance.txt", "target/goals.txt", "Pods/whales.txt"];
    for place in mine {
        write(&here.root.join(place), "mine\n");
    }
    write(&here.root.join("web/build/CMakeCache.txt"), "made\n");
    write(&here.root.join("web/out/_next/app.js"), "made\n");
    here.away().await.unwrap();
    here.go_on(&here.root).await.unwrap();
    for place in mine {
        assert_eq!(std::fs::read_to_string(here.root.join(place)).unwrap(), "mine\n", "{place}");
    }
    assert!(!here.root.join("web/build").exists() && !here.root.join("web/out").exists());
    let told = here.told("ses_one").unwrap();
    assert!(told.contains("(`web/build`, `web/out`)"), "{told}");
}

/// A repository in what Git ignores, also in what's left out: what's in it can be nowhere else, so
/// the worktree stays, whatever the repository says of itself.
#[tokio::test]
async fn another_repository_that_git_ignores_keeps_it_here() {
    let here = Here::new().await;
    for place in ["notes/tool", "node_modules/tool"] {
        let inner = here.root.join(place);
        std::fs::create_dir_all(inner.parent().unwrap()).unwrap();
        git_in(&here.root, &["clone", "-q", here.project.to_str().unwrap(), inner.to_str().unwrap()]);
        // (Which that repository ignores, and doesn't mention.)
        write(&inner.join(".env"), "KEY=1\n");
        stays(&here, &format!("another Git repository in it, at “{place}”")).await;
        assert_eq!(std::fs::read_to_string(inner.join(".env")).unwrap(), "KEY=1\n");
        std::fs::remove_dir_all(&inner).unwrap();
    }
    here.away().await.unwrap();
}

/// What the delete dialog names: what someone wrote that Git ignores, here and kept.
#[tokio::test]
async fn what_someone_wrote_that_git_ignores_is_named() {
    let here = Here::new().await;
    write(&here.root.join("node_modules/left/index.js"), "installed\n");
    write(&here.project.join(".git/info/exclude"), ".DS_Store\n*.tsbuildinfo\n");
    write(&here.root.join("data/.DS_Store"), "made\n");
    write(&here.root.join("web/app.tsbuildinfo"), "made\n");
    let git = super::Git;
    use kuvo_engine::WorktreeGit;
    assert_eq!(git.beside(&here.root).await.unwrap(), [""; 0]);
    write(&here.root.join(".env"), "KEY=1\n");
    write(&here.root.join("web/.env"), "KEY=1\n");
    write(&here.root.join("notes/deep/today.txt"), "mine\n");
    write(&here.root.join("research.log"), "mine\n");
    // (Not what Git doesn't ignore: that's a change nobody committed.)
    write(&here.root.join("draft.txt"), "mine\n");
    let mine = [".env", "notes", "research.log", "web/.env"];
    assert_eq!(git.beside(&here.root).await.unwrap(), mine);
    here.away().await.unwrap();
    let saved = here.records().restorable.remove(0);
    let (id, snapshot) = (saved.id.unwrap(), saved.snapshot.unwrap());
    assert_eq!(git.kept_beside(here.home.path(), &here.project, &id, &snapshot).await.unwrap(), mine, "just what's named is kept");
    here.go_on(&here.root).await.unwrap();
    assert_eq!(git.beside(&here.root).await.unwrap(), mine);
    assert!(!here.root.join("web/app.tsbuildinfo").exists());
}

/// From a backup, which holds the records and not what Git ignored: it comes back without that, and
/// its session is told.
#[tokio::test]
async fn one_restored_from_a_backup_says_what_isnt_there() {
    let here = Here::new().await;
    work(&here.root);
    here.away().await.unwrap();
    std::fs::remove_dir_all(here.home.path().join("box/put-away")).unwrap();
    here.go_on(&here.root).await.unwrap();
    assert_eq!(std::fs::read_to_string(here.root.join("code.txt")).unwrap(), "one\nstaged\nand not\n");
    assert!(!here.root.join(".env").exists());
    let told = here.told("ses_one").unwrap();
    assert!(told.contains("restored from a backup") && told.contains("Tell the user"), "{told}");
}

#[tokio::test]
async fn saved_files_stay_private_even_when_git_mirrors_and_prunes() {
    let here = Here::new().await;
    work(&here.root);
    let before = whole(&here.root);
    let blob = git_in(&here.root, &["hash-object", "web/new page é.txt"]);
    here.away().await.unwrap();
    let remote = tempfile::tempdir().unwrap();
    git_in(remote.path(), &["init", "--bare", "-q"]);
    git_in(&here.project, &["push", "--mirror", remote.path().to_str().unwrap()]);
    let has = |dir: &Path| git_command(dir).args(["cat-file", "-e", blob.trim()]).output().unwrap().status.success();
    assert!(!has(remote.path()), "the mirror received an untracked file");
    assert!(!has(&here.project), "a local clone can copy even unreachable objects");
    git_in(&here.project, &["reflog", "expire", "--expire=now", "--all"]);
    git_in(&here.project, &["gc", "-q", "--prune=now"]);
    here.go_on(&here.root).await.unwrap();
    assert_eq!(whole(&here.root), before);
    assert!(!has(&here.project));
}

#[tokio::test]
async fn saved_files_from_an_interrupted_beta_save_lose_the_project_ref_on_rollback() {
    for step in [Step::Kept, Step::Renamed] {
        let mut here = Here::new().await;
        work(&here.root);
        let before = whole(&here.root);
        at_step(&here, step, async |_| {}).await;
        let id = here.records().moving[0].id.clone();
        let name = room::reference(&here.root, &id);
        let store = super::super::put_away::Store::new(here.home.path(), &here.project, &id);
        let (commit, _) = store.unfinished(super::super::put_away::Git { low: false }).await.unwrap().unwrap();
        for entry in std::fs::read_dir(here.private().join("objects/pack")).unwrap() {
            let entry = entry.unwrap();
            std::fs::copy(entry.path(), here.project.join(".git/objects/pack").join(entry.file_name())).unwrap();
        }
        git_in(&here.project, &["update-ref", &name, &commit]);
        store.drop_pin(super::super::put_away::Git { low: false }, Some(&commit)).await.unwrap();
        here.restarted();
        here.owner.recover().await;
        assert!(!here.refs().contains(&name));
        assert_eq!(whole(&here.root), before);
        here.assert_settled();
    }
}

/// Make the earlier two-parent snapshot in the project's repository, with
/// the indexed and working versions different. The beta kept these same rows.
async fn beta_snapshot(here: &Here) -> (String, String) {
    write(&here.root.join("code.txt"), "indexed\n");
    git_in(&here.root, &["add", "code.txt"]);
    let staged = git_in(&here.root, &["write-tree"]);
    let parent = git_in(&here.root, &["commit-tree", staged.trim(), "-p", "HEAD", "-m", "index"]);
    write(&here.root.join("code.txt"), "edited\n");
    write(&here.root.join("new"), "draft");
    git_in(&here.root, &["add", "--all"]);
    let all = git_in(&here.root, &["write-tree"]);
    let snapshot = git_in(&here.root, &["commit-tree", all.trim(), "-p", "HEAD", "-p", parent.trim(), "-m", "saved"]);
    let head = git_in(&here.root, &["rev-parse", "HEAD"]);
    let id = "aba105";
    let name = room::reference(&here.root, id);
    git_in(&here.root, &["update-ref", &name, snapshot.trim()]);
    git_in(&here.project, &["worktree", "remove", "--force", here.root.to_str().unwrap()]);
    let kept = here.home.path().join("box/put-away").join(id);
    write(&kept.join("files/.env"), "kept");
    write(&kept.join("kept.json"), &json!({"formatVersion":1,"root":here.root,"project":here.project}).to_string());
    let mut rows = here.kept();
    let mut tree = rows["worktrees"].as_array_mut().unwrap().pop().unwrap();
    tree["snapshot"] = json!(snapshot.trim());
    tree["head"] = json!(head.trim());
    tree["id"] = json!(id);
    rows["restorable"] = json!([tree]);
    here.keep(&rows);
    (name, snapshot.trim().to_owned())
}

#[tokio::test]
async fn saved_files_from_a_beta_move_once_and_stay_readable_across_a_restart() {
    let mut here = Here::new().await;
    let (name, snapshot) = beta_snapshot(&here).await;
    let before = here.kept();
    git_in(&here.project, &["pack-refs", "--all"]);
    here.restarted();
    here.sweep().await;
    assert!(!here.refs().contains(&name));
    git_in(&here.project, &["reflog", "expire", "--expire=now", "--all"]);
    git_in(&here.project, &["gc", "--prune=now", "-q"]);
    // A stop after the old ref went but before the new location was recorded.
    here.keep(&before);
    here.restarted();
    here.sweep().await;
    assert!(here.records().restorable[0].private);
    assert_eq!(here.saved_git(&["show", &format!("{snapshot}:new")]), "draft");
    here.go_on(&here.root).await.unwrap();
    assert_eq!(git_in(&here.root, &["show", ":code.txt"]), "indexed\n");
    for (file, expected) in [("code.txt", "edited\n"), ("new", "draft"), (".env", "kept")] {
        assert_eq!(std::fs::read_to_string(here.root.join(file)).unwrap(), expected);
    }
}

#[tokio::test]
async fn saved_files_include_the_index_even_when_the_checkout_is_gone() {
    for tidy in [true, false] {
        let here = Here::new().await;
        write(&here.root.join("code.txt"), "only staged\n");
        git_in(&here.root, &["add", "code.txt"]);
        write(&here.root.join("code.txt"), "overwritten\n");
        std::fs::remove_dir_all(&here.root).unwrap();
        std::fs::create_dir(&here.root).unwrap();
        if tidy {
            here.away().await.unwrap();
            git_in(&here.project, &["gc", "-q", "--prune=now"]);
        }
        here.go_on(&here.root).await.unwrap();
        assert_eq!(git_in(&here.root, &["show", ":code.txt"]), "only staged\n");
    }
}

#[tokio::test]
async fn saved_files_survive_a_stop_after_copying_the_last_index() {
    let mut here = Here::new().await;
    write(&here.root.join("code.txt"), "only staged\n");
    git_in(&here.root, &["add", "code.txt"]);
    std::fs::remove_dir_all(&here.root).unwrap();
    at_step(&here, Step::Kept, async |_| {}).await;
    git_in(&here.project, &["worktree", "prune", "--expire=now"]);
    git_in(&here.project, &["gc", "-q", "--prune=now"]);
    here.restarted();
    here.go_on(&here.root).await.unwrap();
    assert_eq!(git_in(&here.root, &["show", ":code.txt"]), "only staged\n");
    here.assert_settled();
}

#[tokio::test]
async fn saved_files_include_work_done_beside_an_interrupted_restore() {
    for renamed in [false, true] {
        let mut here = Here::new().await;
        here.away().await.unwrap();
        let (reached, mut told) = tokio::sync::mpsc::unbounded_channel();
        *here.owner.steps.0.lock().unwrap() = Some(Box::new(move |step| step == Step::MadeAside && reached.send(()).is_ok()));
        tokio::select! {
            _ = here.owner.come_back(&here.root) => panic!("didn't stop"),
            _ = told.recv() => {}
        }
        let aside = here.records().moving[0].aside.clone();
        write(&aside.join("draft"), "mine");
        if renamed {
            // A stop inside Git after rename, before it changes the reverse link.
            std::fs::rename(&aside, &here.root).unwrap();
        }
        here.restarted();
        here.go_on(&here.root).await.unwrap();
        assert_eq!(std::fs::read_to_string(here.root.join("draft")).unwrap(), "mine");
        here.assert_settled();
    }
}

#[tokio::test]
async fn saved_files_wait_for_an_unavailable_project_before_expiring() {
    for beta in [false, true] {
        let mut here = Here::new().await;
        let name = if beta {
            beta_snapshot(&here).await.0
        } else {
            here.away().await.unwrap();
            git_in(&here.project, &["for-each-ref", "--format=%(refname)", "refs/kuvo/bases"]).trim().to_owned()
        };
        let mut rows = here.kept();
        let mut returned = rows["restorable"].as_array_mut().unwrap().pop().unwrap();
        returned["back"] = json!(1);
        rows["returned"] = json!([returned]);
        here.keep(&rows);
        // A broken link to an unavailable volume is inconclusive, unlike
        // deleting the project from an accessible drive.
        let unplugged = here.project.with_file_name("unplugged");
        std::fs::rename(&here.project, &unplugged).unwrap();
        symlink(here.project.with_file_name("offline"), &here.project).unwrap();
        here.restarted();
        here.sweep().await;
        assert_eq!(here.records().returned.len(), 1);
        if !beta { assert!(here.private().join("saved.json").is_file()); }
        std::fs::remove_file(&here.project).unwrap();
        std::fs::rename(unplugged, &here.project).unwrap();
        here.sweep().await;
        assert!(!here.refs().contains(&name));
        assert!(here.records().returned.is_empty());
    }
}

#[tokio::test]
async fn saved_files_expire_with_their_row_when_the_project_or_repository_is_gone() {
    for beta in [false, true] {
        for project_gone in [false, true] {
            let mut here = Here::new().await;
            if beta {
                beta_snapshot(&here).await;
            } else {
                write(&here.root.join(".env"), "kept");
                here.away().await.unwrap();
            }
            let saved = here.records().restorable.remove(0);
            let kept = here.home.path().join("box/put-away").join(saved.id.as_ref().unwrap());
            let pack = super::super::put_away::Store::new(here.home.path(), &here.project, &saved.pin()).path;
            assert!(kept.join("files/.env").exists());
            assert_eq!(pack.exists(), !beta);
            std::fs::remove_dir_all(if project_gone { here.project.clone() } else { here.project.join(".git") }).unwrap();
            here.agents.rows.lock().unwrap().clear();
            here.restarted();
            here.sweep().await;
            assert_eq!(here.records().restorable.len(), 1);
            assert!(kept.exists());
            here.alone_for(8).await;
            assert!(here.records().restorable.is_empty());
            assert!(!kept.exists() && !pack.exists());
        }
    }
}

#[tokio::test]
async fn saved_files_include_commits_deep_in_the_worktrees_history() {
    let here = Here::new().await;
    git_in(&here.root, &["checkout", "-q", "--detach"]);
    git_in(&here.root, &["commit", "-qm", "only in the log", "--allow-empty"]);
    let undone = git_in(&here.root, &["rev-parse", "HEAD"]);
    git_in(&here.root, &["reset", "--hard", "-q", "HEAD^"]);
    // Import a long, linear history cheaply. Switching through its commits leaves
    // more than 200 different names after the one that only this reflog knows.
    use std::io::Write;
    let mut import = git_command(&here.root).arg("fast-import").arg("--quiet")
        .stdin(std::process::Stdio::piped()).spawn().unwrap();
    let mut input = import.stdin.take().unwrap();
    for n in 1..=205 {
        writeln!(input, "commit refs/heads/long\ncommitter T <t@localhost> {n} +0000\ndata 1\nx\n").unwrap();
    }
    drop(input);
    assert!(import.wait().unwrap().success());
    let log = PathBuf::from(git_in(&here.root, &["rev-parse", "--absolute-git-dir"]).trim()).join("logs/HEAD");
    let mut file = std::fs::OpenOptions::new().append(true).open(log).unwrap();
    let head = git_in(&here.root, &["rev-parse", "HEAD"]);
    let mut old = head.trim();
    let history = git_in(&here.root, &["rev-list", "--reverse", "long"]);
    for next in history.lines().chain([head.trim()]) {
        writeln!(file, "{old} {next} T <t@localhost> 1700000000 +0000\tcheckout").unwrap();
        old = next;
    }
    drop(file);
    let other = here.root.with_file_name("other");
    let other = other.to_str().unwrap();
    git_in(&here.project, &["worktree", "add", "-q", "--detach", other, undone.trim()]);
    here.away().await.unwrap();
    git_in(&here.project, &["worktree", "remove", other]);
    git_in(&here.project, &["reflog", "expire", "--expire=now", "--all"]);
    git_in(&here.project, &["gc", "-q", "--prune=now"]);
    here.go_on(&here.root).await.unwrap();
    git_in(&here.root, &["cat-file", "-e", undone.trim()]);
}

#[tokio::test]
async fn saved_files_in_shallow_and_partial_clones_do_not_copy_history() {
    for kind in ["--depth=1", "--filter=blob:none", "--no-tags"] {
        let here = Here::new().await;
        let project = &here.project;
        let source = project.with_file_name("source");
        let root = here.root.to_str().unwrap();
        let mark = here.records().worktrees[0].mark.clone().unwrap();
        git_in(project, &["worktree", "remove", root]);
        git_in(project, &["branch", "-D", "kuvo/one"]);
        write(&project.join("old"), &"old".repeat(100_000));
        git_in(project, &["add", "old"]);
        git_in(project, &["commit", "-qm", "old content"]);
        let old = git_in(project, &["rev-parse", "HEAD:old"]);
        git_in(project, &["rm", "old"]);
        git_in(project, &["commit", "-qm", "base"]);
        git_in(project, &["config", "uploadpack.allowFilter", "true"]);
        git_in(project, &["config", "uploadpack.allowAnySHA1InWant", "true"]);
        std::fs::rename(project, &source).unwrap();
        git_in(&source, &["clone", "-q", "--no-local", kind, source.to_str().unwrap(), project.to_str().unwrap()]);
        git_in(project, &["worktree", "add", "-q", "-b", "kuvo/one", root]);
        kuvo_engine::set_mark(Path::new(git_in(&here.root, &["rev-parse", "--absolute-git-dir"]).trim()), &mark).unwrap();
        let shared = git_in(project, &["rev-parse", "HEAD"]);
        git_in(&here.root, &["commit", "-qm", "unique base", "--allow-empty"]);
        std::fs::rename(&source, source.with_file_name("offline")).unwrap();
        work(&here.root);
        let head = git_in(&here.root, &["rev-parse", "HEAD"]);
        let before = whole(&here.root);
        here.away().await.unwrap();
        let packs = here.private().join("objects/pack");
        for entry in std::fs::read_dir(packs).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().unwrap() == "idx" {
                let listed = git_in(project, &["verify-pack", "-v", path.to_str().unwrap()]);
                assert!(!listed.contains(shared.trim()) && !listed.contains(old.trim()), "{kind} copied shared history");
                assert!(listed.contains(head.trim()), "{kind} lost the unpublished commit");
            }
        }
        let bases = git_in(project, &["for-each-ref", "--format=%(refname)", "refs/kuvo/bases"]);
        let base = bases.lines().find(|name| name.ends_with(shared.trim())).unwrap();
        assert_eq!(git_in(project, &["rev-parse", base]), shared);
        git_in(project, &["update-ref", "-d", base.trim()]);
        here.sweep().await;
        assert_eq!(git_in(project, &["rev-parse", base.trim()]), shared);
        git_in(project, &["branch", "-D", "kuvo/one"]);
        git_in(project, &["reflog", "expire", "--expire=now", "--all"]);
        git_in(project, &["gc", "-q", "--prune=now"]);
        here.go_on(&here.root).await.unwrap();
        assert_eq!(whole(&here.root), before, "{kind}");
    }
}

#[tokio::test]
async fn saved_files_charge_the_private_pack_and_copies_against_bytes_freed() {
    let here = Here::new().await;
    write(&here.root.join(".env"), &"z".repeat(256 * 1024));
    write(&here.root.join("node_modules/one"), &"z".repeat(512 * 1024));
    let freed = here.away().await.unwrap();
    assert!(freed > 400 * 1024 && freed < 640 * 1024, "{freed}");
    here.go_on(&here.root).await.unwrap();
    assert!(change(here.home.path(), |records| records.returned[0].back = 1).await.is_ok());
    here.sweep().await;
    assert!(git_in(&here.project, &["for-each-ref", "refs/kuvo/bases"]).is_empty());
    assert!(std::fs::read_dir(here.home.path().join("box/put-away-git")).unwrap().next().is_none());
}

#[tokio::test]
async fn saved_files_resume_on_the_branch_after_an_unfinished_beta_checkout() {
    for edited in [false, true] {
        let mut here = Here::new().await;
        here.away().await.unwrap();
        let (reached, mut told) = tokio::sync::mpsc::unbounded_channel();
        *here.owner.steps.0.lock().unwrap() = Some(Box::new(move |step| step == Step::MadeAside && reached.send(()).is_ok()));
        tokio::select! {
            _ = here.owner.come_back(&here.root) => panic!("didn't stop"),
            _ = told.recv() => {}
        }
        // No confirmation of a completed checkout, as on a stop in Git or
        // an earlier version. Nothing is allowed to discard later edits.
        assert!(change(here.home.path(), |records| records.moving[0].ready = false).await.is_ok());
        let aside = here.records().moving[0].aside.clone();
        if edited {
            write(&aside.join(".env"), "kept");
            write(&aside.join("code.txt"), "only staged");
            git_in(&aside, &["add", "code.txt"]);
            write(&aside.join("code.txt"), "one\n");
        }
        here.restarted();
        here.go_on(&here.root).await.unwrap();
        if !edited { here.assert_settled(); }
        assert!(here.records().moving.is_empty());
        assert_eq!(git_in(&here.root, &["symbolic-ref", "--short", "HEAD"]).trim(), "kuvo/one");
        assert_eq!(aside.exists(), edited);
        if edited {
            assert!(git_in(&aside, &["branch", "--show-current"]).is_empty());
            assert_eq!(git_in(&aside, &["show", ":code.txt"]), "only staged");
            assert_eq!(std::fs::read_to_string(aside.join(".env")).unwrap(), "kept");
        }
    }
}

#[tokio::test]
async fn saved_files_fall_back_to_head_when_the_checkout_and_index_are_both_missing() {
    let here = Here::new().await;
    let dir = PathBuf::from(git_in(&here.root, &["rev-parse", "--absolute-git-dir"]).trim());
    std::fs::remove_dir_all(&here.root).unwrap();
    std::fs::remove_file(dir.join("index")).unwrap();
    here.go_on(&here.root).await.unwrap();
    assert_eq!(git_in(&here.root, &["show", ":code.txt"]), "one\n");
    assert_eq!(std::fs::read_to_string(here.root.join("code.txt")).unwrap(), "one\n");
    here.assert_settled();
}

#[tokio::test]
async fn saved_files_reuse_a_verified_pack_after_a_failed_beta_move() {
    let mut here = Here::new().await;
    let (name, _) = beta_snapshot(&here).await;
    let blocked = here.project.join(".git/refs/kuvo/bases");
    write(&blocked, "unavailable");
    here.sweep().await;
    assert!(here.refs().contains(&name));
    let packs = here.private().join("objects/pack");
    let pack = std::fs::read_dir(packs).unwrap().map(|e| e.unwrap().path())
        .find(|path| path.extension().is_some_and(|ext| ext == "pack")).unwrap();
    let held = here.home.path().join("before");
    std::fs::hard_link(&pack, &held).unwrap();
    std::fs::remove_file(&blocked).unwrap();
    here.restarted();
    here.sweep().await;
    assert!(!here.refs().contains(&name));
    use std::os::unix::fs::MetadataExt;
    assert_eq!(std::fs::metadata(held).unwrap().ino(), std::fs::metadata(pack).unwrap().ino());
    here.go_on(&here.root).await.unwrap();
    assert_eq!(std::fs::read_to_string(here.root.join("new")).unwrap(), "draft");
}

/// Exercise the session starter's real Git adapter. A hook can fail after Git has
/// registered a checkout. Cleanup must preserve the refusal and leave no new tree.
#[tokio::test]
async fn a_session_start_reports_why_git_refused_the_worktree() {
    let here = Here::new().await;
    let engine = here.owner.engine.clone().with_worktree_git(Arc::new(Git));
    let list = || git_in(&here.project, &["worktree", "list", "--porcelain"]);
    let before = list();
    let hook = here.project.join(".git/hooks/post-checkout");
    write(&hook, "#!/bin/sh\necho 'Cannot create the output directory' >&2\nexit 1\n");
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    let refusal = engine.create_worktree(&here.project).await.err().expect("checkout refused");
    // A gateway failure would tell the agent's tool to wait for a session that can't exist.
    assert_eq!(refusal.status(), StatusCode::BAD_REQUEST);
    let body = refusal.reply().checked_body("POST", "kuvo/sessions").await;
    let message = String::from_utf8_lossy(&body);
    assert!(message.contains("worktree") && message.contains("Cannot create the output directory"), "{message}");
    assert_eq!(list(), before);
}

#[tokio::test]
async fn a_session_start_keeps_the_reason_when_git_cannot_make_the_first_commit() {
    let home = tempfile::tempdir().unwrap();
    let project = home.path().join("empty");
    std::fs::create_dir_all(&project).unwrap();
    git_in(&project, &["init", "-q", "-b", "main"]);
    write(&project.join(".git/refs/heads/main.lock"), "held");
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap()
        .with_worktree_git(Arc::new(Git));
    let refusal = engine.create_worktree(&project).await.err().expect("locked ref");
    assert_eq!(refusal.status(), StatusCode::BAD_REQUEST);
    let body = refusal.reply().checked_body("POST", "kuvo/sessions").await;
    let message = String::from_utf8_lossy(&body);
    assert!(message.contains("worktree") && message.contains("main.lock"), "{message}");
    assert_eq!(std::fs::read_to_string(project.join(".git/refs/heads/main.lock")).unwrap(), "held");
}

mod recovery;
