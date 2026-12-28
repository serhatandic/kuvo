//! What the cards say of real repositories and real histories in a made-up home folder, at a time
//! and in a time zone given. Only the agents and Kuvo's own conversations are said, not run.

#[cfg(unix)]
#[path = "../../../../test/program.rs"]
mod test_program;

use std::{
    collections::BTreeMap,
    fs::{self, File},
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use jiff::{Timestamp, tz};
use kuvo_engine::{AgentSessionRead, AgentSessionRow, AgentSessionSource, Engine};
use kuvo_os::platform::Platform;
use serde_json::json;

use super::*;
use crate::files::real;

const MINUTE: u64 = 60 * 1000;
const HOUR: u64 = 60 * MINUTE;
const DAY: u64 = 24 * HOUR;
/// December 27, 2026 at 10:00, three hours east of Greenwich.
const NOW: u64 = 1_798_354_800_000;
/// However slow the machine the tests run on is.
const PATIENT: Limits = Limits { finding: Duration::from_secs(60), git: Duration::from_secs(60), whole: Duration::from_secs(60) };

/// A computer with a home folder of its own, this box's folder in it and one for temporary files.
struct Made {
    _scratch: Option<tempfile::TempDir>,
    home: PathBuf,
    computer: Computer,
    kuvo: Arc<Mutex<Vec<(PathBuf, u64, AgentKind)>>>,
    now: Arc<Mutex<u64>>,
    searches: Arc<AtomicUsize>,
}

impl Made {
    fn new(platform: Platform) -> Self {
        // (Not `.tmp…`: nothing in a hidden folder is yours.)
        let scratch = tempfile::Builder::new().prefix("first-jobs").tempdir().unwrap();
        let root = real(scratch.path()).unwrap();
        fs::create_dir_all(root.join("sam").join("kuvo").join("tmp")).unwrap();
        fs::create_dir(root.join("temporary")).unwrap();
        Self { _scratch: Some(scratch), ..Self::of(&root, platform) }
    }

    fn of(root: &Path, platform: Platform) -> Self {
        let home = root.join("sam");
        let computer = Computer {
            home: home.clone(),
            box_home: home.join("kuvo"),
            platform,
            temporary: vec![root.join("temporary")],
            claude: vec![home.join(".claude").join("projects")],
            codex: vec![home.join(".codex").join("sessions")],
        };
        Self { _scratch: None, home, computer, kuvo: Arc::default(), now: Arc::new(Mutex::new(NOW)), searches: Arc::default() }
    }

    fn here() -> Self {
        Self::new(Platform::Linux)
    }

    fn finder(&self, limits: Limits) -> FirstJobs {
        let (kuvo, searches, now) = (self.kuvo.clone(), self.searches.clone(), self.now.clone());
        let worked = move |_| {
            searches.fetch_add(1, Ordering::SeqCst);
            let worked = locked(&kuvo).iter().map(|(folder, when, agent)| Worked { folder: folder.clone(), when: *when, agent: Some(*agent) }).collect();
            std::future::ready(worked).boxed()
        };
        let clock = move || Timestamp::from_millisecond(*locked(&now) as i64).unwrap().to_zoned(tz::TimeZone::fixed(tz::offset(3)));
        FirstJobs::on(self.computer.clone(), worked, clock, limits)
    }

    /// The answer, as its contract says, which leaves everything in the home folder as it was.
    async fn ask(&self, agents: &[Agent]) -> Value {
        self.ask_within(PATIENT, agents).await
    }

    async fn ask_within(&self, limits: Limits, agents: &[Agent]) -> Value {
        let before = self.as_it_is();
        let answer = self.finder(limits).answer(async { agents.to_vec() }, "This Mac").await;
        self.is_still(&before);
        serde_json::from_value::<kuvo_protocol::routes::get_kuvo_first_jobs::Status200>(answer.clone()).unwrap();
        answer
    }

    /// The home folder as it is. (In its own folder for temporary files, Kuvo may put some, not
    /// leave any.)
    fn as_it_is(&self) -> BTreeMap<PathBuf, (SystemTime, Vec<u8>)> {
        let mut all = as_it_is(&self.home);
        all.remove(&self.computer.box_home.join("tmp"));
        all
    }

    fn is_still(&self, before: &BTreeMap<PathBuf, (SystemTime, Vec<u8>)>) {
        let after = self.as_it_is();
        let changed: Vec<_> = before.iter().filter(|(file, is)| after.get(*file) != Some(is)).chain(after.iter().filter(|(file, _)| !before.contains_key(*file))).map(|(file, _)| file).collect();
        assert!(changed.is_empty(), "changed by asking: {changed:?}");
    }

    /// A repository with one commit, made `ago` (ms).
    fn repository(&self, at: &str, ago: u64) -> Repository {
        Repository::made(self.home.join(at), ago)
    }

    /// Kuvo's own conversation in a folder, last changed `ago` (ms).
    fn kuvo(&self, folder: &Path, agent: AgentKind, ago: u64) {
        locked(&self.kuvo).push((folder.to_owned(), NOW - ago, agent));
    }

    /// A session you had with Claude Code yourself in a folder, `said` its messages in your place:
    /// each what it holds, or its whole line.
    fn claude(&self, ran_in: &Path, ago: u64, said: &[Value]) {
        let cwd = ran_in.to_str().unwrap();
        let folder = self.computer.claude[0].join(cwd.replace(['/', '\\', ':', '.'], "-"));
        let mut lines = vec![json!({ "type": "queue-operation", "operation": "enqueue" }), json!({ "type": "file-history-snapshot" })];
        lines.extend(said.iter().map(|said| {
            let mut line = if said.is_object() { said.clone() } else { json!({ "isSidechain": false, "message": { "role": "user", "content": said } }) };
            (line["type"], line["cwd"]) = ("user".into(), cwd.into());
            line
        }));
        lines.push(json!({ "type": "assistant", "cwd": cwd, "message": { "role": "assistant", "content": [{ "type": "text", "text": "Done." }] } }));
        history(&folder.join(format!("{ago}.jsonl")), &lines, ago);
    }

    /// One you had with Codex: how it was started, and its events.
    fn codex(&self, ran_in: &Path, ago: u64, source: Value, events: &[Value]) {
        let mut lines = vec![json!({ "type": "session_meta", "payload": { "id": "1", "cwd": ran_in, "source": source } })];
        lines.push(json!({ "type": "response_item", "payload": { "type": "message", "role": "user", "content": [{ "type": "input_text", "text": "<environment_context>…</environment_context>" }] } }));
        lines.extend(events.iter().map(|event| json!({ "type": "event_msg", "payload": event })));
        history(&self.computer.codex[0].join("2026").join("12").join("26").join(format!("rollout-{}.jsonl", NOW - ago)), &lines, ago);
    }
}

fn history(file: &Path, lines: &[Value], ago: u64) {
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, lines.iter().map(|line| format!("{line}\n")).collect::<String>()).unwrap();
    changed_at(file, NOW - ago);
}

fn changed_at(file: &Path, at: u64) {
    File::options().append(true).open(file).unwrap().set_modified(UNIX_EPOCH + Duration::from_millis(at)).unwrap();
}

struct Repository(PathBuf);

impl Repository {
    fn made(folder: PathBuf, ago: u64) -> Self {
        fs::create_dir_all(&folder).unwrap();
        let made = Self(real(&folder).unwrap());
        made.git(ago, &["-c", "init.defaultBranch=main", "init", "-q", "--template="]);
        made.write("README.md", "Hello\n");
        made.commit("Begin", ago);
        made
    }

    fn git(&self, ago: u64, args: &[&str]) -> String {
        let date = format!("{} +0300", (NOW - ago) / 1000);
        let ran = Command::new("git")
            .args(["-c", "user.name=Sam", "-c", "user.email=sam@example.com", "-c", "commit.gpgSign=false", "-c", "protocol.file.allow=always"])
            .args(args)
            .current_dir(&self.0)
            .envs([("GIT_CONFIG_GLOBAL", "/dev/null"), ("GIT_CONFIG_NOSYSTEM", "1"), ("GIT_AUTHOR_DATE", &date), ("GIT_COMMITTER_DATE", &date)])
            .output()
            .unwrap();
        assert!(ran.status.success(), "{args:?}: {}", String::from_utf8_lossy(&ran.stderr));
        String::from_utf8(ran.stdout).unwrap().trim().to_owned()
    }

    fn write(&self, name: &str, text: impl AsRef<[u8]>) {
        let file = self.0.join(name);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    }

    fn commit(&self, words: &str, ago: u64) {
        self.git(ago, &["add", "-A"]);
        self.git(ago, &["commit", "-q", "--allow-empty", "-m", words]);
        changed_at(&self.0.join(".git").join("logs").join("HEAD"), NOW - ago);
    }

    fn branch(&self, name: &str) {
        self.git(0, &["checkout", "-q", "-b", name]);
    }

    fn at(&self) -> &str {
        self.0.to_str().unwrap()
    }
}

/// Everything in a folder, with its bytes and when it changed.
fn as_it_is(folder: &Path) -> BTreeMap<PathBuf, (SystemTime, Vec<u8>)> {
    let mut all = BTreeMap::new();
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let is = entry.metadata().unwrap();
        if is.is_dir() {
            all.extend(as_it_is(&entry.path()));
        }
        all.insert(entry.path(), (is.modified().unwrap(), if is.is_file() { fs::read(entry.path()).unwrap() } else { Vec::new() }));
    }
    all
}

fn numbered(lines: std::ops::Range<usize>) -> String {
    lines.map(|line| format!("line {line}\n")).collect()
}

fn agent(kind: AgentKind, signed_in: bool) -> Agent {
    Agent { kind, service: Some(kind.name().into()), signed_in }
}

fn both() -> [Agent; 2] {
    [agent(AgentKind::Claude, true), agent(AgentKind::Codex, true)]
}

fn jobs(answer: &Value) -> &[Value] {
    answer["jobs"].as_array().unwrap()
}

/// What each card is about: its kind and its project's name.
fn about(answer: &Value) -> Vec<(&str, &str)> {
    let about = jobs(answer).iter().map(|job| (job["kind"].as_str().unwrap(), job["project"].as_str().unwrap_or_default()));
    about.map(|(kind, project)| (kind, project.rsplit(['/', '\\']).next().unwrap())).collect()
}

fn job<'a>(answer: &'a Value, kind: &str) -> &'a Value {
    jobs(answer).iter().find(|job| job["kind"] == kind).unwrap_or_else(|| panic!("no {kind} in {answer:#}"))
}

#[tokio::test]
async fn what_you_have_in_hand_is_offered() {
    let made = Made::here();
    let payments = made.repository("Projects/payments-api", 5 * DAY);
    payments.write("src/refunds.ts", numbered(0..20));
    payments.commit("Refunds", 4 * DAY);
    payments.write("src/refunds.ts", numbered(8..62));
    payments.write("src/refunds.test.ts", numbered(0..61));
    made.kuvo(&payments.0, AgentKind::Codex, MINUTE);
    let web = made.repository("Projects/web", 9 * DAY);
    web.branch("checkout-v2");
    for (at, words) in ["Checkout as it was", "Two steps", "One step", "One page instead of three"].iter().enumerate() {
        web.commit(words, (8 - at as u64) * DAY);
    }
    made.claude(&web.0, 2 * HOUR, &[json!("Make the checkout one page")]);
    let infra = made.repository("Projects/infra", 40 * DAY);
    infra.commit("Bigger disks", 37 * DAY);
    infra.commit("Backups evry night", 36 * DAY);
    infra.git(36 * DAY, &["commit", "-q", "--amend", "--allow-empty", "-m", "Backups every night"]);
    infra.branch("later");
    infra.git(0, &["checkout", "-q", "main"]);
    made.claude(&infra.0, 36 * DAY, &[json!("Back it up every night")]);

    let answer = made.ask(&both()).await;
    let at = |days: u64| NOW - days * DAY;
    assert_eq!(answer, json!({
        "line": "From your projects on this Mac. These only read, nothing is changed.",
        "found": 3,
        "jobs": [
            {
                "id": format!("changes:{}", payments.at()), "kind": "changes", "title": "Check my changes",
                "on": "Codex in payments-api", "agent": "codex-cli", "service": "codex", "project": payments.at(),
                "fact": "2 files changed, not committed",
                "files": [{ "name": "refunds.ts", "added": 42, "removed": 8 }, { "name": "refunds.test.ts", "added": 61 }],
                "message": "Go over my uncommitted changes in ~/Projects/payments-api with Codex and tell me what’s missing. Don’t change anything yet.",
            },
            {
                "id": format!("merge:{}", web.at()), "kind": "merge", "title": "Is checkout-v2 ready to merge?",
                "on": "Claude Code in web", "agent": "claude-code", "service": "claude", "project": web.at(),
                "fact": "4 commits ahead of main",
                "commits": [{ "words": "One page instead of three", "at": at(5) }, { "words": "One step", "at": at(6) }, { "words": "Two steps", "at": at(7) }],
                "message": "Is checkout-v2 in ~/Projects/web ready to merge? Have Claude Code look it over. Don’t change anything yet.",
            },
            {
                "id": format!("left:{}", infra.at()), "kind": "left", "title": "Where did I leave off?",
                "on": "Claude Code in infra", "agent": "claude-code", "service": "claude", "project": infra.at(),
                "fact": "Nothing since November 21",
                "commits": [{ "words": "Backups every night", "at": at(36) }, { "words": "Bigger disks", "at": at(37) }, { "words": "Begin", "at": at(40) }],
                "message": "Where did I leave off in ~/Projects/infra? Have Claude Code look. Don’t change anything yet.",
            },
        ],
    }));
}

#[tokio::test]
async fn changes_are_told_file_by_file() {
    let made = Made::here();
    let app = made.repository("Projects/app", 9 * DAY);
    app.write(".gitignore", "ignored/\n");
    app.write("long.txt", numbered(0..20));
    app.write("moved.txt", numbered(0..10));
    app.write("gone.txt", numbered(0..6));
    app.write("picture.png", b"\x89PNG\0one");
    app.write("touched.txt", "As it was\n");
    app.commit("Files", 8 * DAY);
    app.write("long.txt", numbered(8..62));
    app.git(0, &["mv", "moved.txt", "renamed.txt"]);
    app.write("renamed.txt", numbered(0..12));
    fs::remove_file(app.0.join("gone.txt")).unwrap();
    app.write("picture.png", b"\x89PNG\0other");
    app.write("new/ignored/log.txt", numbered(0..99));
    app.write("new/one.txt", "a\nb\nc");
    app.write("new/two.bin", [b"\0".as_slice(), &[b'\n'; 99]].concat());
    app.write("new/long.text", "a\n".repeat(128 * 1024));
    for file in 0..=100 {
        app.write(&format!("filled/{file}"), numbered(0..9));
    }
    // (Only touched since: what git keeps about it stays as it is.)
    changed_at(&app.0.join("touched.txt"), NOW - DAY);
    app.git(0, &["config", "core.fsmonitor", "true"]);
    let pictures = made.repository("Projects/pictures", 7 * DAY);
    pictures.write("README.md", b"\0");
    pictures.write("a\u{202e}b/c\u{7}d", "");
    // What's new in a repository of its own inside another is none of that one's.
    let quiet = made.repository("Projects/quiet", 5 * DAY);
    quiet.git(5 * DAY, &["submodule", "--quiet", "add", app.at(), "lib"]);
    quiet.commit("With a library", 5 * DAY);
    quiet.write("lib/long.txt", "");
    quiet.git(0, &["worktree", "add", "-q", ".claude/worktrees/fix"]);
    quiet.write(".claude/worktrees/fix/new.txt", "New\n");
    Repository::made(quiet.0.join("tool"), DAY);

    let answer = made.ask(&both()).await;
    assert_eq!(about(&answer), [("changes", "pictures"), ("changes", "app"), ("left", "quiet")]);
    let told = |at: usize| (&jobs(&answer)[at]["fact"], &jobs(&answer)[at]["files"]);
    assert_eq!(told(0), (&json!("2 files changed, not committed"), &json!([{ "name": "README.md" }, { "name": "c d" }])));
    assert_eq!(told(1), (&json!("8 files changed, not committed"), &json!([
        { "name": "long.txt", "added": 42, "removed": 8 },
        { "name": "gone.txt", "removed": 6 },
        { "name": "renamed.txt", "added": 2 },
        { "name": "one.txt", "added": 3 },
    ])));
}

#[tokio::test]
async fn a_branch_is_held_against_the_default_one() {
    let remote = |repository: &Repository, name: &str| {
        let head = repository.git(0, &["rev-parse", "HEAD"]);
        repository.git(0, &["update-ref", &format!("refs/remotes/origin/{name}"), &head]);
    };
    // The one the remote says, whatever it's called.
    let made = Made::here();
    let web = made.repository("Projects/web", 9 * DAY);
    web.commit("Released", 8 * DAY);
    remote(&web, "release/2");
    web.git(0, &["symbolic-ref", "refs/remotes/origin/HEAD", "refs/remotes/origin/release/2"]);
    web.branch("feature");
    web.commit(&format!("Fix\tthe \u{202e}thing\u{7} {}", "again ".repeat(30)), 2 * DAY);
    let answer = made.ask(&both()).await;
    let long = format!("Fix the thing {}aga…", "again ".repeat(17));
    assert_eq!(job(&answer, "merge")["fact"], "1 commit ahead of release/2");
    assert_eq!(job(&answer, "merge")["commits"], json!([{ "words": long, "at": NOW - 2 * DAY }]));
    assert_eq!(long.chars().count(), 120);

    // Its title has room for what the branch is about, the message for all of it.
    let made = Made::here();
    let web = made.repository("Projects/web", 9 * DAY);
    web.branch("sam/one-page-checkout-with-the-tax-shown");
    web.commit("One page", DAY);
    let answer = made.ask(&both()).await;
    assert_eq!(job(&answer, "merge")["title"], "Is one-page-checkout-with-the-… ready to merge?");
    assert!(job(&answer, "merge")["message"].as_str().unwrap().starts_with("Is sam/one-page-checkout-with-the-tax-shown in ~/Projects/web ready to merge?"));

    // Its copy of it: this one's is ahead, with what isn't pushed.
    let made = Made::here();
    let web = made.repository("Projects/web", 9 * DAY);
    remote(&web, "main");
    web.commit("Not pushed", 7 * DAY);
    web.branch("feature");
    web.commit("Its own", 3 * DAY);
    let answer = made.ask(&both()).await;
    assert_eq!(job(&answer, "merge")["fact"], "2 commits ahead of main");
    assert_eq!(job(&answer, "merge")["commits"], json!([{ "words": "Its own", "at": NOW - 3 * DAY }, { "words": "Not pushed", "at": NOW - 7 * DAY }]));

    // None of these is about to be merged: the default one itself, a commit itself, a branch with
    // nothing of its own, one left alone for long and one with no default to go by.
    let made = Made::here();
    let main = made.repository("Projects/main", 9 * DAY);
    remote(&main, "main");
    main.commit("Not pushed", DAY);
    let detached = made.repository("Projects/detached", 9 * DAY);
    detached.git(0, &["checkout", "-q", "--detach"]);
    detached.commit("On its own", DAY);
    made.repository("Projects/same", 9 * DAY).branch("feature");
    let old = made.repository("Projects/old", 200 * DAY);
    old.branch("feature");
    old.commit("Long ago", 91 * DAY);
    let other = made.repository("Projects/other", 9 * DAY);
    other.git(0, &["branch", "-q", "-m", "mine"]);
    other.branch("feature");
    other.commit("Its own", DAY);
    for repository in [&main, &detached, &old, &other] {
        made.kuvo(&repository.0, AgentKind::Codex, MINUTE);
    }
    assert!(jobs(&made.ask(&both()).await).iter().all(|job| job["kind"] == "left"));
}

#[tokio::test]
async fn however_you_got_there_a_project_is_one() {
    let made = Made::here();
    let app = made.repository("code/app", 5 * DAY);
    app.write("web/index.html", "Hello\n");
    app.commit("A page", 4 * DAY);
    let worktree = made.home.join("elsewhere").join("app-fix");
    app.git(0, &["worktree", "add", "-q", "-b", "fix", worktree.to_str().unwrap()]);
    #[cfg(unix)]
    std::os::unix::fs::symlink(&app.0, made.home.join("code").join("app-too")).unwrap();
    made.kuvo(&app.0, AgentKind::Cursor, 3 * HOUR);
    made.claude(&app.0.join("web"), 2 * HOUR, &[json!("A page, please")]);
    made.codex(&worktree, HOUR, json!("cli"), &[json!({ "type": "user_message", "message": "Fix it" })]);

    let answer = made.ask(&[agent(AgentKind::Claude, true), agent(AgentKind::Codex, true), agent(AgentKind::Cursor, true)]).await;
    assert_eq!(about(&answer), [("left", "app"), ("folder", ""), ("new", "")]);
    assert_eq!((&job(&answer, "left")["project"], &job(&answer, "left")["on"]), (&json!(app.at()), &json!("Codex in app")));
    // A worktree an agent made in there and has taken away since was the project's too.
    made.kuvo(&app.0.join(".claude").join("worktrees").join("gone"), AgentKind::Claude, MINUTE);
    let answer = made.ask(&both()).await;
    assert_eq!((answer["found"].as_u64(), &job(&answer, "left")["on"]), (Some(1), &json!("Claude Code in app")));
}

#[tokio::test]
async fn what_isnt_a_project_of_yours_is_left_out() {
    let made = Made::here();
    Repository::made(made.home.clone(), DAY);
    fs::create_dir_all(made.home.join("Projects").join("notes")).unwrap();
    let mut worked = vec![made.home.clone(), made.home.join("Projects").join("notes"), made.home.join("Projects").join("gone"), made.home.ancestors().last().unwrap().to_owned()];
    for not_yours in [".dotfiles", "kuvo/bots/helper", "Projects/app/node_modules/dep", "Projects/.old/app"] {
        worked.push(made.repository(not_yours, DAY).0);
    }
    worked.push(Repository::made(made.computer.temporary[0].join("scratch"), DAY).0);
    for folder in &worked {
        made.kuvo(folder, AgentKind::Claude, MINUTE);
    }
    assert_eq!(made.ask(&both()).await, json!({
        "line": "I didn’t find a project on this Mac yet. Where’s your code?",
        "found": 0,
        "jobs": [
            {
                "id": "folder", "kind": "folder", "title": "Choose a folder", "on": "A project that’s on this Mac", "fact": "Or drop one on this window",
                "message": "Take a look at {folder} and tell me what’s there and where we could start. Don’t change anything yet.",
            },
            {
                "id": "clone", "kind": "clone", "title": "Clone a repository", "on": "One that’s online", "fact": "From GitHub, GitLab or anywhere",
                "begins": "Clone this repository and tell me what’s in it: ",
            },
            {
                "id": "new", "kind": "new", "title": "Start something new", "on": "In an empty folder", "fact": "Tell me what it should do",
                "ideas": ["A page that shows my runs", "A script that sorts my photos", "A small game for the kids"],
                "begins": "Start something new in an empty folder: ",
            },
        ],
    }));
}

/// On a Mac each of these folders asks you first: the repositories in them have changes, a branch and
/// commits, and none of that is told, nor needed.
#[cfg(unix)]
#[tokio::test]
async fn a_folder_the_system_asks_about_is_told_by_its_agents_alone() {
    use std::os::unix::fs::symlink;
    let made = Made::new(Platform::Mac);
    let app = made.repository("Documents/app", 40 * DAY);
    app.branch("feature");
    app.commit("Not to be read", DAY);
    app.write("README.md", "Not to be read\n");
    fs::create_dir(made.home.join("Projects")).unwrap();
    symlink("../Documents/app", made.home.join("Projects").join("link")).unwrap();
    app.git(0, &["worktree", "add", "-q", "-b", "fix", made.home.join("Projects").join("app-fix").to_str().unwrap()]);
    app.git(0, &["clone", "-q", "--shared", ".", made.home.join("Projects").join("shared").to_str().unwrap()]);
    fs::write(made.home.join("Projects").join("shared").join("new.txt"), "Git would look there to tell of this\n").unwrap();

    let meta = json!({ "isMeta": true, "message": { "role": "user", "content": "Base directory for this skill: x" } });
    let command = "<command-name>/clear</command-name>\n<command-message>clear</command-message>\n<command-args></command-args>";
    made.claude(&app.0, 30 * HOUR, &[json!(command), meta, json!("<system-reminder>\nBe brief.\n</system-reminder>\nFix the login page\nand the footer")]);
    let opened = json!({ "type": "text", "text": "<ide_opened_file>a.ts</ide_opened_file>" });
    made.claude(&app.0, 2 * DAY, &[json!([opened, { "type": "text", "text": format!("Why is {}?", "it so slow ".repeat(9)) }])]);
    made.claude(&app.0, 3 * DAY, &[json!("[Message from Kuvo Foreman: look into it]")]);
    made.codex(&app.0, 4 * DAY, json!("cli"), &[json!({ "type": "user_message", "message": "Add a dark theme" })]);
    made.claude(&app.0, 5 * DAY, &[json!("One too many")]);
    // (Through a link, and in other letters than the disk has.)
    made.repository("Desktop/Site", DAY);
    let site = made.home.join("site");
    symlink(made.home.join("desktop").join("Site"), &site).unwrap();
    made.codex(&site, 3 * DAY, json!("vscode"), &[json!({ "type": "item_completed", "item": { "type": "UserMessage", "content": [
        { "type": "text", "text": "# Context from my IDE setup:\n## Open tabs:\n- a.ts\n## My request for Codex:\nMake the header smaller" },
    ] } })]);
    made.codex(&site, 5 * DAY, json!({ "subagent": "review" }), &[json!({ "type": "user_message", "message": "Not yours" })]);
    // Nothing plain to say of these: no project of its own, the apps' own, and nobody's history.
    made.claude(&made.home.join("Documents"), HOUR, &[json!("Sort these")]);
    made.claude(&made.home.join("Library").join("Application Support").join("x"), HOUR, &[json!("What is this?")]);
    made.kuvo(&made.home.join("Documents").join("other"), AgentKind::Cursor, HOUR);

    let answer = made.ask(&both()).await;
    let rows = |at: usize| (&jobs(&answer)[at]["fact"], &jobs(&answer)[at]["commits"]);
    assert_eq!(about(&answer), [("left", "app"), ("left", "Site"), ("folder", "")]);
    assert_eq!(rows(0), (&json!("Last worked on yesterday"), &json!([
        { "words": "Fix the login page", "at": NOW - 30 * HOUR },
        { "words": format!("Why is {}it so…", "it so slow ".repeat(6)), "at": NOW - 2 * DAY },
        { "words": "Add a dark theme", "at": NOW - 4 * DAY },
    ])));
    assert_eq!(rows(1), (&json!("Nothing since December 24"), &json!([{ "words": "Make the header smaller", "at": NOW - 3 * DAY }])));
    assert_eq!(jobs(&answer)[0]["message"], "Where did I leave off in ~/Documents/app? Have Claude Code look. Don’t change anything yet.");

    // And by a process the system ends at its first look into them, if only for whether something
    // is there.
    #[cfg(target_os = "macos")]
    {
        let root = made.home.parent().unwrap();
        let ends = format!("(version 1)(allow default)(deny file* (subpath {:?}) (subpath {:?}) (with send-signal SIGKILL))", made.home.join("Documents"), made.home.join("Desktop"));
        let ran = Command::new("/usr/bin/sandbox-exec")
            .args(["-p", &ends])
            .arg(std::env::current_exe().unwrap())
            .args(["--exact", "first_jobs::tests::asked_in_a_process_of_its_own", "--ignored"])
            .env("FIRST_JOBS_TEST_ROOT", root)
            .output()
            .unwrap();
        assert!(ran.status.success(), "{}: {}", ran.status, String::from_utf8_lossy(&ran.stderr));
        assert_eq!(serde_json::from_slice::<Value>(&fs::read(root.join("answer.json")).unwrap()).unwrap(), answer);
    }
}

/// git-lfs keeps a whole copy of a changed file to compare it, in the repository unless it's told
/// where else.
#[cfg(unix)]
#[tokio::test]
async fn a_file_git_lfs_has_leaves_no_copy_in_its_repository() {
    use std::os::unix::fs::PermissionsExt;
    let made = Made::new(Platform::Mac);
    let site = made.repository("Projects/site", 9 * DAY);
    site.write(".gitattributes", "*.psd filter=lfs\n");
    site.write("cover.psd", "As it was\n");
    site.commit("A cover", 8 * DAY);
    site.write("cover.psd", "Different\n");
    let root = made.home.parent().unwrap();
    let programs = root.join("programs");
    fs::create_dir(&programs).unwrap();
    let lfs = programs.join("git-lfs");
    test_program::write(&lfs, format!("#!/bin/sh\necho \"$1\" >>{:?}\ncopies=$(git config lfs.storage) || copies=$(git rev-parse --absolute-git-dir)/lfs\nmkdir -p \"$copies/objects\"\ntee \"$copies/objects/$$\" | cksum\n", root.join("ran"))).unwrap();
    fs::set_permissions(&lfs, fs::Permissions::from_mode(0o755)).unwrap();
    let settings = root.join("gitconfig");
    fs::write(&settings, "[filter \"lfs\"]\n\tclean = git-lfs clean -- %f\n\tsmudge = git-lfs smudge -- %f\n\trequired = true\n").unwrap();

    let before = made.as_it_is();
    let path = std::env::join_paths(std::iter::once(programs).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap()))).unwrap();
    let ran = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "first_jobs::tests::asked_in_a_process_of_its_own", "--ignored"])
        .envs([("FIRST_JOBS_TEST_ROOT", root.as_os_str()), ("GIT_CONFIG_GLOBAL", settings.as_os_str()), ("PATH", &path)])
        .output()
        .unwrap();
    assert!(ran.status.success(), "{}: {}", ran.status, String::from_utf8_lossy(&ran.stderr));
    made.is_still(&before);
    assert!(fs::read_to_string(root.join("ran")).unwrap().lines().all(|did| did == "clean"), "it compared them");
    let answer: Value = serde_json::from_slice(&fs::read(root.join("answer.json")).unwrap()).unwrap();
    assert_eq!((about(&answer)[0], &job(&answer, "changes")["fact"]), (("changes", "site"), &json!("1 file changed, not committed")));
}

#[cfg(unix)]
#[tokio::test]
#[ignore = "run by the tests that need one"]
async fn asked_in_a_process_of_its_own() {
    let Some(root) = std::env::var_os("FIRST_JOBS_TEST_ROOT").map(PathBuf::from) else { return };
    let made = Made::of(&root, Platform::Mac);
    made.kuvo(&made.home.join("Documents").join("other"), AgentKind::Cursor, HOUR);
    let answer = made.finder(PATIENT).answer(async { both().to_vec() }, "This Mac").await;
    fs::write(root.join("answer.json"), answer.to_string()).unwrap();
}

#[tokio::test]
async fn with_nobody_signed_in_each_is_asked_who_should_do_it() {
    let made = Made::here();
    let infra = made.repository("Projects/infra", 36 * DAY);
    made.claude(&infra.0, 36 * DAY, &[json!("Look after it")]);
    let answer = made.ask(&[]).await;
    assert_eq!(answer["line"], "From your projects on this Mac. Nothing is changed until you say so.");
    assert_eq!((about(&answer), &answer["found"]), (vec![("left", "infra"), ("folder", ""), ("new", "")], &json!(1)));
    assert_eq!(jobs(&answer)[0], json!({
        "id": format!("left:{}", infra.at()), "kind": "left", "title": "Where did I leave off?", "on": "infra", "project": infra.at(),
        "fact": "Nothing since November 21", "commits": [{ "words": "Begin", "at": NOW - 36 * DAY }],
        "message": "Where did I leave off in ~/Projects/infra? Don’t change anything yet.",
    }));

    let payments = made.repository("Projects/payments-api", DAY);
    payments.write("a.ts", "");
    let answer = made.ask(&[]).await;
    assert_eq!(answer["line"], "From your projects on this Mac. Nothing is changed until you say so.");
    assert_eq!((about(&answer), &answer["found"]), (vec![("changes", "payments-api"), ("left", "infra"), ("folder", "")], &json!(2)));

    let web = made.repository("Projects/web", 2 * DAY);
    web.branch("checkout-v2");
    web.commit("One page", DAY);
    let answer = made.ask(&[]).await;
    assert_eq!(answer["line"], "From your projects on this Mac. Pick one, and I’ll ask which agent should do it.");
    assert_eq!((about(&answer), &answer["found"]), (vec![("changes", "payments-api"), ("merge", "web"), ("left", "infra")], &json!(3)));
    let messages: Vec<_> = jobs(&answer).iter().map(|job| job["message"].as_str().unwrap()).collect();
    assert_eq!(messages[..2], [
        "Go over my uncommitted changes in ~/Projects/payments-api and tell me what’s missing. Don’t change anything yet.",
        "Is checkout-v2 in ~/Projects/web ready to merge? Don’t change anything yet.",
    ]);
}

#[tokio::test]
async fn a_job_goes_to_who_can_take_it() {
    use AgentKind::*;
    let made = Made::here();
    let web = made.repository("Projects/web", DAY);
    made.kuvo(&web.0, Claude, HOUR);
    let finder = made.finder(PATIENT);
    for (agents, picked) in [
        (&[(Codex, true), (Claude, true)][..], Some("claude-code")),
        // Who last worked there is signed out.
        (&[(OpenCode, true), (Cursor, true), (Codex, true)], Some("codex-cli")),
        (&[(OpenCode, true), (Antigravity, true), (Cursor, true)], Some("cursor")),
        // It's on its way: waited for where it's the only one that is.
        (&[(Codex, true), (Claude, false)], Some("claude-code")),
        (&[(Codex, true), (Claude, false), (Cursor, false)], Some("codex-cli")),
        // None is signed in, some are on their way.
        (&[(OpenCode, false), (Claude, false), (Codex, false)], Some("codex-cli")),
        (&[(OpenCode, false)], Some("opencode-agent")),
        (&[], None),
    ] {
        let agents: Vec<Agent> = agents.iter().map(|(kind, signed_in)| agent(*kind, *signed_in)).collect();
        let answer = finder.answer(async { agents.clone() }, "This Mac").await;
        assert_eq!(job(&answer, "left")["agent"].as_str(), picked, "{agents:?}");
    }
}

#[tokio::test]
async fn each_is_in_a_project_of_its_own_where_it_can_be() {
    let made = Made::here();
    let one = made.repository("Projects/one", 8 * DAY);
    one.branch("feature");
    one.commit("Its own", 9 * HOUR);
    one.write("a.txt", "a\n");
    // All of it is in one project.
    assert_eq!(about(&made.ask(&both()).await), [("changes", "one"), ("merge", "one"), ("left", "one")]);
    // Each kind there is comes before another project. And you left off where nothing was done for a
    // while, rather than yesterday.
    for (name, days) in [("yesterday", 1), ("last-week", 7), ("long-ago", 70)] {
        made.repository(&format!("Projects/{name}"), days * DAY);
    }
    assert_eq!(about(&made.ask(&both()).await), [("changes", "one"), ("merge", "one"), ("left", "last-week")]);
    // The latest changes are where the only branch to merge is: those of another project are shown.
    made.repository("Projects/two", 2 * DAY).write("a.txt", "a\n");
    assert_eq!(about(&made.ask(&both()).await), [("changes", "two"), ("merge", "one"), ("left", "last-week")]);
    // With no branch to merge, another project's changes stand in.
    one.git(0, &["checkout", "-q", "main"]);
    assert_eq!(about(&made.ask(&both()).await), [("changes", "one"), ("changes", "two"), ("left", "last-week")]);
}

#[tokio::test]
async fn when_it_was_last_worked_on_goes_by_your_days() {
    let made = Made::here();
    // At half past eleven at night, when it was still early evening in Greenwich.
    let web = made.repository("Projects/web", 10 * HOUR + 30 * MINUTE);
    let said = async |now: u64| {
        *locked(&made.now) = now;
        job(&made.ask(&both()).await, "left")["fact"].as_str().unwrap().to_owned()
    };
    assert_eq!(said(NOW - 10 * HOUR - 10 * MINUTE).await, "Last commit today");
    assert_eq!(said(NOW - 9 * HOUR - 30 * MINUTE).await, "Last commit yesterday");
    assert_eq!(said(NOW + 2 * DAY).await, "Nothing since December 26");
    assert_eq!(said(NOW + 10 * DAY).await, "Nothing since December 26, 2026");
    // An agent worked there later, and nothing was committed: that's when you left off.
    made.kuvo(&web.0, AgentKind::Claude, 0);
    assert_eq!(said(NOW).await, "Last worked on today");
    assert_eq!(said(NOW + DAY).await, "Last worked on yesterday");
    assert_eq!(said(NOW + 3 * DAY).await, "Nothing since December 27");
}

#[tokio::test]
async fn what_was_found_stands_for_a_minute() {
    let made = Made::here();
    let web = made.repository("Projects/web", DAY);
    web.write("a.txt", "a\n");
    let finder = made.finder(PATIENT);
    let ask = |agents: &[Agent]| {
        let (finder, agents) = (finder.clone(), agents.to_vec());
        async move {
            let answer = finder.answer(async { agents }, "This Mac").await;
            let job = job(&answer, "changes");
            (job["fact"].as_str().unwrap().to_owned(), job["agent"].as_str().map(str::to_owned))
        }
    };
    let said = |files: &str, agent: Option<&str>| (files.to_owned(), agent.map(str::to_owned));
    let searches = || made.searches.load(Ordering::SeqCst);
    // Two ask at once, one of them before an agent is signed in to.
    let (one, other) = tokio::join!(ask(&both()), ask(&[]));
    assert_eq!((one, other, searches()), (said("1 file changed, not committed", Some("codex-cli")), said("1 file changed, not committed", None), 1));
    web.write("b.txt", "b\n");
    *locked(&made.now) += MINUTE - 1;
    assert_eq!((ask(&[]).await, searches()), (said("1 file changed, not committed", None), 1));
    *locked(&made.now) += 1;
    assert_eq!((ask(&[]).await, searches()), (said("2 files changed, not committed", None), 2));
}

/// With no time to look anywhere, nothing found isn't told as nothing there, nor does it stand.
#[tokio::test]
async fn a_search_that_ran_out_of_time_says_so() {
    let made = Made::here();
    let (cut, whole) = (made.finder(Limits { finding: Duration::ZERO, ..PATIENT }), made.finder(PATIENT));
    let line = async |finder: &FirstJobs| finder.answer(async { both().to_vec() }, "This Mac").await["line"].as_str().unwrap().to_owned();
    for searches in 1..=2 {
        assert_eq!(line(&cut).await, "I couldn’t look everywhere on this Mac in time. Where’s your code?");
        assert_eq!(made.searches.load(Ordering::SeqCst), searches);
    }
    for _ in 0..2 {
        assert_eq!(line(&whole).await, "I didn’t find a project on this Mac yet. Where’s your code?");
        assert_eq!(made.searches.load(Ordering::SeqCst), 3);
    }
}

/// Git waits for one repository's index for good: its own time is up, or the whole answer's.
#[cfg(unix)]
#[tokio::test]
async fn a_slow_or_broken_repository_holds_nothing_up() {
    let made = Made::here();
    let home = Repository::made(made.home.clone(), 9 * DAY);
    home.write("notes.txt", "Your home folder's own\n");
    let slow = made.repository("Projects/slow", 9 * DAY);
    slow.write("README.md", "Changed\n");
    let index = slow.0.join(".git").join("index");
    fs::remove_file(&index).unwrap();
    assert!(Command::new("mkfifo").arg(&index).status().unwrap().success());
    let broken = made.repository("Projects/broken", 8 * DAY);
    broken.write("README.md", "Changed\n");
    broken.write(".git/HEAD", "Not a branch\n");
    let web = made.repository("Projects/web", 7 * DAY);
    web.write("README.md", "Changed\n");
    for (repository, ago) in [(&broken, MINUTE), (&web, HOUR), (&slow, 4 * DAY)] {
        made.kuvo(&repository.0, AgentKind::Claude, ago);
    }
    let (soon, agents) = (Duration::from_secs(3), both());
    let asked = async { (made.ask_within(Limits { git: soon, ..PATIENT }, &agents).await, made.ask_within(Limits { whole: soon, ..PATIENT }, &agents).await) };
    let (git, whole) = tokio::time::timeout(PATIENT.whole / 2, asked).await.expect("neither waits for the other's limit");
    assert_eq!(about(&git), [("changes", "web"), ("left", "broken"), ("left", "slow")]);
    assert_eq!(whole, git);
}

#[tokio::test]
async fn hundreds_of_repositories_are_looked_through_in_time() {
    let made = Made::here();
    let commit = "1111111111111111111111111111111111111111";
    for at in 0..900 {
        let git = made.home.join(if at % 2 == 0 { "Projects" } else { "src" }).join(format!("old-{at}")).join(".git");
        for folder in ["objects", "refs", "logs"] {
            fs::create_dir_all(git.join(folder)).unwrap();
        }
        fs::write(git.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        let log = git.join("logs").join("HEAD");
        fs::write(&log, format!("{commit} {commit} Sam <sam@example.com> {} +0300\tcommit: Old\n", (NOW - 99 * DAY) / 1000)).unwrap();
        changed_at(&log, NOW - 99 * DAY);
    }
    for at in 0..12 {
        let recent = made.repository(&format!("Projects/recent-{at}"), 9 * DAY);
        for file in 0..200 {
            recent.write(&format!("src/{file}.txt"), numbered(0..50));
        }
        recent.commit("Files", 8 * DAY);
        if at == 10 {
            recent.branch("feature");
        }
        recent.commit("Latest", 7 * DAY);
        if at == 11 {
            recent.write("src/1.txt", "Changed\n");
        }
        made.kuvo(&recent.0, AgentKind::Codex, (at + 1) * HOUR);
    }
    let began = std::time::Instant::now();
    let answer = made.finder(LIMITS).answer(async { both().to_vec() }, "This Mac").await;
    let took = began.elapsed();
    eprintln!("Of 912 repositories, 12 looked at in {} ms", took.as_millis());
    // (However slow this machine is, it ends by itself, with what it knows.)
    assert!(took < 2 * LIMITS.whole && answer["found"] == 3, "{took:?}: {answer:#}");
    assert_eq!(about(&made.ask(&both()).await), [("changes", "recent-11"), ("merge", "recent-10"), ("left", "recent-0")]);
}

#[tokio::test]
async fn your_agents_histories_are_read_where_you_keep_them() {
    let mut made = Made::here();
    let (web, api) = (made.repository("work/web", 5 * DAY), made.repository("work/api", 5 * DAY));
    made.computer.claude = vec![made.home.join("claude-home").join("projects")];
    made.computer.codex = vec![made.home.join("codex-work").join("sessions")];
    made.claude(&web.0, HOUR, &[json!("Hello")]);
    made.codex(&api.0, 2 * HOUR, json!("cli"), &[]);
    let kept_in = [("CLAUDE_CONFIG_DIR", "~/claude-work, ~/claude-home".into()), ("CODEX_HOME", made.home.join("codex-work").into_os_string())];
    made.computer = Computer::here(&made.home, &made.computer.box_home, &kept_in.map(|(name, folder): (_, std::ffi::OsString)| (name.into(), folder)).into_iter().collect());
    assert_eq!(about(&made.ask(&both()).await), [("left", "web"), ("left", "api"), ("folder", "")]);
}

/// Where the coding agents' conversations are kept, read once it may be.
struct Store(Vec<Value>, tokio::sync::Semaphore);

impl AgentSessionSource for Store {
    fn inventory(&self) -> AgentSessionRead<'_> {
        Box::pin(async {
            let _may = self.1.acquire().await.unwrap();
            Ok(self.0.iter().map(|header| AgentSessionRow { header: header.as_object().unwrap().clone(), running: false }).collect())
        })
    }
}

/// Of Kuvo's own list, those in your projects, each with its agent.
#[tokio::test]
async fn kuvos_own_conversations_are_waited_for_where_it_just_started() {
    let home = tempfile::tempdir().unwrap();
    let web = home.path().join("web");
    fs::create_dir(home.path().join("box")).unwrap();
    fs::write(home.path().join("box").join("projects.json"), json!({ "projects": [{ "directory": web }] }).to_string()).unwrap();
    let conversation = |id: &str, folder: &Path, provider: &str, time: Value| {
        json!({ "id": id, "location": { "directory": folder }, "model": { "providerID": provider, "id": "a-model" }, "time": time })
    };
    let conversations = vec![
        conversation("ses_codex", &web, "codex-cli@work", json!({ "created": 1, "activity": 30 })),
        conversation("ses_opencode", &web, "anthropic", json!({ "created": 1, "activity": 20 })),
        conversation("ses_auto", &web, "auto", json!({ "created": 1, "activity": 10 })),
        conversation("ses_archived", &web, "claude-code", json!({ "created": 1, "activity": 40, "archived": 50 })),
        conversation("ses_chat", &home.path().join("elsewhere"), "claude-code", json!({ "created": 1, "activity": 40 })),
    ];
    let store = Arc::new(Store(conversations, tokio::sync::Semaphore::new(0)));
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(store.clone());
    let sessions = engine.register(&mut kuvo_server::Registry::new());
    // (No longer than it may take.)
    assert!(worked(sessions.clone(), Instant::now()).await.is_empty());
    let mut asked = std::pin::pin!(worked(sessions, Instant::now() + PATIENT.finding));
    assert!(futures_util::poll!(asked.as_mut()).is_pending());
    store.1.add_permits(1);
    let mut known: Vec<_> = asked.await.into_iter().map(|worked| (worked.when, worked.agent, worked.folder)).collect();
    known.sort_by_key(|(when, ..)| *when);
    assert_eq!(known, [(10, None, web.clone()), (20, Some(AgentKind::OpenCode), web.clone()), (30, Some(AgentKind::Codex), web)]);
}
