//! Worktrees put away and brought back, with real repositories in folders of the tests' own.

use super::{room::{Rule, Step}, *};
use kuvo_engine::{AgentAsk, AgentCall, AgentSessionRead, AgentSessionRow, AgentSessionSource, AgentWaiting};
use std::{
    collections::{BTreeMap, BTreeSet},
    os::unix::fs::{PermissionsExt, symlink},
    process::Command,
    sync::Mutex,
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
    _base: tempfile::TempDir,
    pub(super) project: PathBuf,
    pub(super) root: PathBuf,
    pub(super) agents: Arc<Agents>,
    pub(super) owner: Owner,
}

pub(super) fn git_in(folder: &Path, args: &[&str]) -> String {
    let out = Command::new(kuvo_os::git::program())
        .args(["-c", "user.name=T", "-c", "user.email=t@localhost", "-c", "protocol.file.allow=always"])
        .args(args)
        .current_dir(folder)
        .output()
        .unwrap();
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
        });
        let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(agents.clone());
        let here = Self { owner: on(engine, home.path()), home, _base: base, project, root, agents };
        here.record(&here.root, "kuvo/one").await;
        here.session("ses_one", &here.root, 0);
        here
    }

    pub(super) async fn record(&self, root: &Path, branch: &str) {
        let tree: Tree = serde_json::from_value(json!({"project":self.project,"root":root,"branch":branch,"base":"main"})).unwrap();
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

    pub(super) async fn away(&self) -> Result<u64, String> {
        self.away_as(Rule { keep: true, unused: None, or_merged: false, now: SystemTime::now(), low: false }).await
    }

    async fn away_as(&self, rule: Rule) -> Result<u64, String> {
        let rows = self.owner.engine.worktree_sessions().await.unwrap();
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

    fn refs(&self) -> String {
        git_in(&self.project, &["for-each-ref", "--format=%(refname) %(objectname)", "refs/kuvo", "refs/heads"])
    }

    /// Nothing of a worktree that's here is still kept, nor half done.
    pub(super) fn assert_settled(&self) {
        assert!(!self.refs().contains("refs/kuvo"), "{}", self.refs());
        assert_eq!(kuvo_store::files::list_of(&self.home.path().join("box/put-away")).len(), 0);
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
}

#[tokio::test]
async fn everything_someone_made_comes_back_as_it_was_and_only_packages_and_builds_dont() {
    let here = Here::new().await;
    work(&here.root);
    let before = whole(&here.root);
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
    let said = here.away().await.unwrap_err();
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

    // A repository of its own, also in a folder with a build's name.
    let here = Here::new().await;
    for place in ["inner", "dist"] {
        write(&here.root.join(place).join("file.txt"), "x\n");
        git_in(&here.root.join(place), &["init", "-q"]);
        write(&here.project.join(".git/info/exclude"), "dist\n");
        stays(&here, &format!("another Git repository in it, at “{place}”")).await;
        std::fs::remove_dir_all(here.root.join(place)).unwrap();
    }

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
    let merge = Command::new(kuvo_os::git::program()).args(["merge", "main"]).current_dir(&here.root).output().unwrap();
    assert!(!merge.status.success());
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

#[tokio::test]
async fn a_worktree_not_made_by_kuvo_and_the_projects_own_folder_are_never_put_away() {
    let here = Here::new().await;
    let theirs = here.root.with_file_name("theirs");
    git_in(&here.project, &["worktree", "add", "-q", theirs.to_str().unwrap()]);
    let rule = Rule { keep: true, unused: None, or_merged: false, now: SystemTime::now(), low: false };
    let rows = here.owner.engine.worktree_sessions().await.unwrap();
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
    assert!(here.away_as(unused(SystemTime::now() + 13 * DAY)).await.unwrap_err().contains("session was used"));
    // One in a folder of it, used two days before that.
    here.agents.rows.lock().unwrap().clear();
    here.session("ses_one", &here.root, 90);
    let recent = kuvo_store::now_ms_u64() + 13 * 86_400_000;
    here.agents.rows.lock().unwrap().push(json!({"id":"ses_two","title":"Two","location":{"directory":here.root.join("web")},"time":{"created":1,"activity":recent}}));
    assert!(here.away_as(unused(later)).await.unwrap_err().contains("session was used"));
    here.agents.rows.lock().unwrap().pop();
    // A file someone changed in an editor, and one a build made.
    for place in ["code.txt", "node_modules/fresh.js"] {
        write(&here.root.join(place), "changed\n");
        let file = std::fs::File::options().write(true).open(here.root.join(place)).unwrap();
        file.set_modified(SystemTime::now() + 13 * DAY).unwrap();
        assert!(here.away_as(unused(later)).await.unwrap_err().contains("files changed"), "{place}");
        file.set_modified(SystemTime::now()).unwrap();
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
        std::fs::write(here.home.path().join("run/queues.json"), json!({"ses_two":queue}).to_string()).unwrap();
        stays(&here, why).await;
    }
    std::fs::remove_file(here.home.path().join("run/queues.json")).unwrap();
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
    std::fs::rename(&moved, &here.project).unwrap();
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
    assert!(here.told("ses_one").unwrap().contains("wasn't committed isn't there"));

    // Without one, only its record goes; its branch never does.
    std::fs::remove_dir_all(&here.root).unwrap();
    here.agents.rows.lock().unwrap().clear();
    here.away().await.unwrap();
    assert!(here.records().restorable.is_empty());
    assert!(here.refs().contains("refs/heads/kuvo/one"));
    // Its disk not connected is no leftover.
    here.record(Path::new("/nowhere/at/all"), "kuvo/one").await;
    let rule = Rule { keep: true, unused: None, or_merged: false, now: SystemTime::now(), low: false };
    let said = here.owner.put_away(Path::new("/nowhere/at/all"), &[], rule).await.unwrap_err();
    assert_eq!(said.why, "Its folder isn’t there now.");
    assert_eq!(here.records().worktrees.len(), 1);
}

#[tokio::test]
async fn deleting_the_last_session_takes_what_was_kept_but_never_a_branch() {
    let here = Here::new().await;
    work(&here.root);
    let (_due, mut sweeps) = watch::channel(());
    here.away().await.unwrap();
    assert!(here.refs().contains("refs/kuvo/worktrees/one-"));
    here.agents.rows.lock().unwrap().clear();
    assert!(here.owner.sweep(&mut sweeps).await.is_ok());
    here.assert_settled();
    assert!(here.refs().contains("refs/heads/kuvo/one"));
}

/// The disk is full as it's being kept: a small one of the test's own.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn a_full_disk_leaves_it_as_it_was() {
    struct Disk(PathBuf);
    impl Drop for Disk {
        fn drop(&mut self) {
            let _ = Command::new("/usr/bin/hdiutil").args(["detach", "-force", "-quiet"]).arg(&self.0).status();
        }
    }
    let on = tempfile::tempdir().unwrap();
    let (image, mount) = (on.path().join("small.dmg"), on.path().join("disk"));
    std::fs::create_dir(&mount).unwrap();
    let made = |args: &[&str]| assert!(Command::new("/usr/bin/hdiutil").args(args).status().unwrap().success());
    made(&["create", "-quiet", "-size", "20m", "-fs", "HFS+", "-volname", "KuvoSmall", image.to_str().unwrap()]);
    made(&["attach", "-quiet", "-nobrowse", "-mountpoint", mount.to_str().unwrap(), image.to_str().unwrap()]);
    let disk = Disk(mount.clone());
    let here = Here::on_disk(tempfile::tempdir_in(&mount).unwrap(), tempfile::tempdir().unwrap()).await;
    work(&here.root);
    let noise: Vec<u8> = (0..30_000_000u32).map(|n| (n.wrapping_mul(2_654_435_761) >> 13) as u8).collect();
    std::fs::write(here.root.join("notes/noise"), noise).unwrap();
    stays(&here, "free space").await;
    std::fs::remove_file(here.root.join("notes/noise")).unwrap();
    here.away().await.unwrap();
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
    let rebase = ["-c", "user.name=T", "-c", "user.email=t@localhost", "rebase", "-q", "--root", "-x", "false"];
    assert!(!Command::new(kuvo_os::git::program()).args(rebase).current_dir(&other).output().unwrap().status.success());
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
    let records = here.home.path().join("box");
    let only = |mode| std::fs::set_permissions(&records, std::fs::Permissions::from_mode(mode)).unwrap();
    let closed = records.clone();
    *here.owner.steps.0.lock().unwrap() = Some(Box::new(move |now| {
        if now == Step::Moved {
            std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o500)).unwrap();
        }
        false
    }));
    let said = here.go_on(&here.root).await.unwrap_err();
    assert!(said.contains("couldn’t write down"), "{said}");
    only(0o700);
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
