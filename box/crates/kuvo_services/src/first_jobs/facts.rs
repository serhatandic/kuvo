//! What a project says of itself: what's changed in it and not committed, what its branch has that
//! the default one hasn't, and what was committed last; and, where it isn't looked into, what you
//! asked your agents there. Read as it is: git takes no lock, writes no index and runs nothing the
//! repository names (`git/safe.rs`).

use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
    io::{Read, Seek, SeekFrom},
    path::Path,
    time::Duration,
};

use kuvo_agents::accounts::AgentKind;
use kuvo_os::files::open_plain;
use serde_json::Value;
use tokio::time::Instant;

use super::{
    by,
    projects::{ITS_SESSIONS, Project, Session, lines},
};
use crate::git::safe::{self, Intent};

/// With these a repository stays exactly as it is: git doesn't start its watcher there, which puts
/// files in it, or note in the index which files it found unchanged, as a diff does on its own.
const UNTOUCHED: [&str; 4] = ["-c", "core.fsmonitor=false", "-c", "diff.autoRefreshIndex=false"];

/// How many files, and how many commits or sessions, a card shows.
const FILES: usize = 4;
const LINES: usize = 3;
/// How long anything a repository says may be, and what you asked an agent.
const MOST_WORDS: usize = 120;
const MOST_ASKED: usize = 80;
/// The most of HEAD's log that's read, from its end.
const MOST_OF_A_LOG: u64 = 64 * 1024;
/// A new file's lines are counted up to this size, and in this many of them.
const MOST_COUNTED: u64 = 256 * 1024;
const COUNTED: usize = 50;
/// A new folder counts as its files up to this many. One with more was filled by something (a
/// `venv` nobody ignored): it's one, as git lists it.
const IN_A_FOLDER: usize = 100;
/// The default branch, where the remote names none.
const DEFAULTS: [&str; 4] = ["main", "master", "trunk", "develop"];
/// A branch nobody has committed to for this long (ms) isn't about to be merged.
const LEFT_ALONE: u64 = 90 * 24 * 60 * 60 * 1000;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Changes {
    pub count: usize,
    /// Those with the most lines changed, the new ones after the others.
    pub files: Vec<File>,
}

/// A changed file's name (a new folder's ends with `/`), with the lines added to it and taken out
/// of it, where there are any and it has lines.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct File {
    pub name: String,
    pub added: Option<u64>,
    pub removed: Option<u64>,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Merge {
    pub branch: String,
    pub into: String,
    pub ahead: u64,
    pub commits: Vec<Line>,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Left {
    /// When something was last committed there, and when an agent last worked there (ms), as far as
    /// that's known: it may have worked there since, with nothing committed.
    pub committed: Option<u64>,
    pub worked: Option<u64>,
    /// Its latest commits, or what you asked your agents where it isn't looked into.
    pub lines: Vec<Line>,
}

impl Left {
    /// When anything was last done there.
    pub fn last(&self) -> u64 {
        self.committed.max(self.worked).unwrap_or(0)
    }
}

/// A commit or a session: what it's called, and when it was (ms).
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Line {
    pub words: String,
    pub at: u64,
}

/// What was committed last in the repository `git`, by the end of HEAD's own log: git isn't started
/// for it. `worked`: when an agent last worked there.
pub(super) fn left(git: &Path, worked: Option<u64>) -> Option<Left> {
    let mut log = open_plain(&git.join("logs").join("HEAD")).ok()?;
    let from = log.metadata().ok()?.len().saturating_sub(MOST_OF_A_LOG);
    log.seek(SeekFrom::Start(from)).ok()?;
    let mut read = Vec::new();
    log.take(MOST_OF_A_LOG).read_to_end(&mut read).ok()?;
    let read = String::from_utf8_lossy(&read);
    // (Begun in the middle of one, its first line isn't whole.)
    let whole = if from > 0 { read.split_once('\n')?.1 } else { &read };
    let (mut commits, mut replaced) = (Vec::new(), HashSet::new());
    for entry in whole.lines().rev() {
        let Some((what, Logged { old, new, at, words })) = logged(entry) else { continue };
        if what != "commit" && !what.starts_with("commit (") {
            continue;
        }
        // (One amended since isn't there any more: the one in its place is.)
        let gone = replaced.contains(new);
        if what == "commit (amend)" {
            replaced.insert(old);
        }
        let words = plain(words, MOST_WORDS);
        if !gone && !words.is_empty() {
            commits.push(Line { words, at });
        }
        if commits.len() == LINES {
            break;
        }
    }
    Some(Left { committed: Some(commits.first()?.at), worked, lines: commits })
}

struct Logged<'a> {
    old: &'a str,
    new: &'a str,
    at: u64,
    words: &'a str,
}

/// An entry of HEAD's log, by what was done: `<old> <new> <who> <seconds> <zone>\t<what>: <words>`.
fn logged(entry: &str) -> Option<(&str, Logged<'_>)> {
    let (who, said) = entry.split_once('\t')?;
    let (what, words) = said.split_once(": ")?;
    let mut commits = who.split(' ');
    let (old, new) = (commits.next()?, commits.next()?);
    let seconds: u64 = who.rsplit(' ').nth(1)?.parse().ok()?;
    Some((what, Logged { old, new, at: seconds.saturating_mul(1000), words }))
}

/// What you asked your agents there, in the latest sessions. None where none of them says it plainly.
pub(super) fn asked(project: &Project) -> Option<Left> {
    let mut sessions: Vec<&Session> = project.sessions.iter().collect();
    sessions.sort_by_key(|session| Reverse(session.at));
    let lines = sessions.into_iter().take(ITS_SESSIONS).filter_map(|session| Some(Line { words: first_words(session)?, at: session.at }));
    let lines: Vec<Line> = lines.take(LINES).collect();
    (!lines.is_empty()).then_some(Left { committed: None, worked: Some(project.when), lines })
}

/// The first line of the first message you wrote in a session.
fn first_words(session: &Session) -> Option<String> {
    for line in lines(&session.file) {
        // (Another agent's: nothing in it is yours.)
        if line["payload"]["source"].get("subagent").is_some() {
            return None;
        }
        if let Some(words) = messages(session.agent, &line).into_iter().find_map(yours) {
            // (What's said in your place is in brackets: a bot's message, a turn that was stopped.)
            return (!words.starts_with('[')).then(|| plain(words, MOST_ASKED));
        }
    }
    None
}

/// The texts of a message in your place, where a session's line is one.
fn messages(agent: AgentKind, line: &Value) -> Vec<&str> {
    let said = match (agent, line["type"].as_str()) {
        (AgentKind::Claude, Some("user")) if !["isMeta", "isSidechain", "isCompactSummary"].iter().any(|not| line[*not] == true) => {
            &line["message"]["content"]
        }
        (AgentKind::Codex, Some("event_msg")) if line["payload"]["type"] == "user_message" => &line["payload"]["message"],
        (AgentKind::Codex, Some("event_msg")) if line["payload"]["item"]["type"] == "UserMessage" => &line["payload"]["item"]["content"],
        _ => &Value::Null,
    };
    match said {
        Value::String(text) => vec![text],
        Value::Array(parts) => parts.iter().filter_map(|part| part["text"].as_str()).collect(),
        _ => Vec::new(),
    }
}

/// The first line you wrote of a message, past what an agent's program puts before it, each in tags
/// of its own (`<system-reminder>`, `<command-name>`). None where nothing in it is yours.
fn yours(text: &str) -> Option<&str> {
    let mut text = text.trim_start();
    while let Some(inside) = text.strip_prefix('<') {
        let tag = inside.split(|end: char| !(end.is_ascii_alphanumeric() || "-_".contains(end))).next().filter(|tag| !tag.is_empty())?;
        text = inside.split_once(&format!("</{tag}>"))?.1.trim_start();
    }
    if text.starts_with("Caveat: The messages below were generated") {
        return None;
    }
    // (Codex in an editor says first what's open there.)
    if text.starts_with("# Context from my IDE setup:") {
        text = text.split_once("## My request for Codex:")?.1;
    }
    text.lines().map(str::trim).find(|line| !line.is_empty())
}

/// What git says in a project's folder. None where it says no, or nothing within `limit`, what's
/// read of the repository's settings before it included.
async fn git(folder: &Path, args: &[&str], limit: Duration) -> Option<String> {
    let args: Vec<&str> = UNTOUCHED.iter().chain(args).copied().collect();
    // Where the project's own repository is broken, git would go by one its folder is in (your home
    // folder's), whose changes aren't its own.
    let above = folder.parent()?.to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/");
    // (And a clone that left files' contents with its remote doesn't fetch them for this.)
    let env = [("GIT_CEILING_DIRECTORIES", above.as_str()), ("GIT_NO_LAZY_FETCH", "1")];
    let ran = safe::run(folder, &args, Intent::Own, &env, limit);
    let ran = tokio::time::timeout(limit, ran).await.ok()?.ok()?;
    ran.status.success().then(|| String::from_utf8_lossy(&ran.stdout).into_owned())
}

/// The branch a project is on, where anything is committed: `Some(None)` on a commit itself.
pub(super) async fn branch(folder: &Path, limit: Duration) -> Option<Option<String>> {
    let said = git(folder, &["rev-parse", "HEAD", "--symbolic-full-name", "HEAD"], limit).await?;
    Some(said.lines().nth(1)?.strip_prefix("refs/heads/").map(str::to_owned))
}

/// What `branch`, which the project is on, has that the default one hasn't.
pub(super) async fn merge(folder: &Path, branch: &str, now: u64, limit: Duration) -> Option<Merge> {
    let mut asked = vec!["for-each-ref".to_owned(), "--format=%(refname) %(symref)".into(), "refs/remotes/origin/HEAD".into()];
    asked.extend(DEFAULTS.iter().flat_map(|name| [format!("refs/heads/{name}"), format!("refs/remotes/origin/{name}")]));
    let refs = git(folder, &asked.iter().map(String::as_str).collect::<Vec<_>>(), limit).await?;
    let refs: Vec<(&str, &str)> = refs.lines().filter_map(|each| each.split_once(' ')).collect();
    let has = |name: &str| refs.iter().any(|(each, _)| *each == name);
    let origins = refs.iter().find(|(name, _)| *name == "refs/remotes/origin/HEAD").and_then(|(_, to)| to.strip_prefix("refs/remotes/origin/"));
    let into = origins.or_else(|| DEFAULTS.into_iter().find(|name| has(&format!("refs/heads/{name}"))))?;
    if into == branch {
        return None;
    }
    let (here, remote) = (format!("refs/heads/{into}"), format!("refs/remotes/origin/{into}"));
    let own = format!("{}..HEAD", if origins.is_some() || has(&remote) { remote } else { here });
    let ahead: u64 = git(folder, &["rev-list", "--count", &own, "--"], limit).await?.trim().parse().ok().filter(|count| *count > 0)?;
    let latest = format!("--max-count={LINES}");
    let latest = git(folder, &["rev-list", &latest, "--encoding=UTF-8", "--format=%ct %s", &own, "--"], limit).await?;
    // (Each is two lines: `commit <id>`, then what was asked for.)
    let commits = latest.lines().skip(1).step_by(2).filter_map(|commit| {
        let (seconds, words) = commit.split_once(' ')?;
        Some(Line { words: plain(words, MOST_WORDS), at: seconds.parse::<u64>().ok()?.saturating_mul(1000) })
    });
    let commits: Vec<Line> = commits.collect();
    (now.saturating_sub(commits.first()?.at) <= LEFT_ALONE)
        .then(|| Merge { branch: plain(branch, MOST_WORDS), into: plain(into, MOST_WORDS), ahead, commits })
}

/// What's changed in a project since its last commit, its new files among it. git-lfs puts a whole
/// copy of a changed file in the repository to compare it: it goes `aside` instead.
pub(super) async fn changes(folder: &Path, limit: Duration, aside: &Path) -> Option<Changes> {
    let copies = format!("lfs.storage={}", aside.to_str()?);
    // (A submodule with work of its own in it isn't a change of this one's.)
    let status = ["-c", &copies, "status", "--porcelain", "-z", "--untracked-files=normal", "--ignore-submodules=all"];
    let status = git(folder, &status, limit).await?;
    let (changed, new) = listed(&status);
    let (counted, new) = tokio::join!(
        async {
            let asked = ["-c", &copies, "diff", "--numstat", "-z", "--find-renames", "--ignore-submodules=all", "HEAD", "--"];
            if changed.is_empty() { None } else { git(folder, &asked, limit).await }
        },
        new_files(folder, new, limit),
    );
    let count = changed.len() + new.len();
    if count == 0 {
        return None;
    }
    // (Told by name alone where git doesn't count their lines in time.)
    let counted = counted.as_deref().map(numbers).filter(|files| !files.is_empty());
    let changed = counted.unwrap_or_else(|| changed.iter().map(|path| File::named(path)).collect());
    let mut files: Vec<(bool, File)> = changed.into_iter().map(|file| (false, file)).chain(new.into_iter().map(|file| (true, file))).collect();
    files.sort_by_key(|(_, file)| Reverse(file.added.unwrap_or(0) + file.removed.unwrap_or(0)));
    files.truncate(FILES);
    // (Of those, the new ones last, as git lists them.)
    files.sort_by_key(|(new, _)| *new);
    Some(Changes { count, files: files.into_iter().map(|(_, file)| file).collect() })
}

/// The new files `git status` lists in a project, those in a new folder each for itself.
async fn new_files(folder: &Path, new: Vec<&str>, limit: Duration) -> Vec<File> {
    let asked = ["ls-files", "--others", "--exclude-standard", "-z"];
    let every = if new.iter().any(|path| path.ends_with('/')) { git(folder, &asked, limit).await } else { None };
    let new = match &every {
        Some(every) => each_new(new, every),
        None => new,
    };
    let paths: Vec<_> = new.iter().take(COUNTED).map(|path| folder.join(path)).collect();
    let lines = by(Instant::now() + limit, move || paths.iter().map(|file| lines_in(file)).collect::<Vec<_>>()).await;
    let lines = lines.into_iter().chain(std::iter::repeat(None));
    new.iter().zip(lines).map(|(path, added)| File { added, ..File::named(path) }).collect()
}

impl File {
    /// The file at a path in the repository, which git writes with `/` everywhere.
    fn named(path: &str) -> Self {
        let name = path.trim_end_matches('/').rfind('/').map_or(path, |parent| &path[parent + 1..]);
        Self { name: plain(name, MOST_WORDS), added: None, removed: None }
    }
}

/// What `git status --porcelain -z` lists: the files changed, and the new ones, where a whole new
/// folder is one and ends with `/`.
fn listed(status: &str) -> (Vec<&str>, Vec<&str>) {
    let (mut changed, mut new) = (Vec::new(), Vec::new());
    let mut entries = status.split('\0');
    while let Some(entry) = entries.next() {
        let Some((how, path)) = entry.split_at_checked(3) else { continue };
        let kind = if how == "?? " { &mut new } else { &mut changed };
        kind.push(path);
        // (One that was moved is followed by where it was.)
        if how.contains(['R', 'C']) {
            entries.next();
        }
    }
    (changed, new)
}

/// The new files, each new folder as those in it (`every`: every new file there is), or as itself
/// where they're many.
fn each_new<'a>(new: Vec<&'a str>, every: &'a str) -> Vec<&'a str> {
    let mut folders: HashMap<&str, Vec<&str>> = new.iter().filter(|path| path.ends_with('/')).map(|path| (*path, Vec::new())).collect();
    // (A repository of its own in there, like a worktree an agent made, ends with `/` too: it's no
    // file of this one.)
    for file in every.split('\0').filter(|file| !file.ends_with('/')) {
        let folder = file.match_indices('/').map(|(at, _)| &file[..=at]).find(|folder| folders.contains_key(folder));
        if let Some(files) = folder.and_then(|folder| folders.get_mut(folder)).filter(|files| files.len() <= IN_A_FOLDER) {
            files.push(file);
        }
    }
    let files_of = |path: &'a str| folders.remove(path).filter(|files| files.len() <= IN_A_FOLDER).unwrap_or_else(|| vec![path]);
    new.into_iter().flat_map(files_of).collect()
}

/// What `git diff --numstat -z` says: each changed file with its lines added and removed.
fn numbers(said: &str) -> Vec<File> {
    let mut files = Vec::new();
    let mut entries = said.split('\0');
    while let Some(entry) = entries.next() {
        let mut parts = entry.splitn(3, '\t');
        let (Some(added), Some(removed), Some(path)) = (parts.next(), parts.next(), parts.next()) else { continue };
        // (One that was moved: where it was, then where it is.)
        let path = if path.is_empty() { entries.nth(1).unwrap_or_default() } else { path };
        let lines = |count: &str| count.parse().ok().filter(|count| *count > 0);
        files.push(File { added: lines(added), removed: lines(removed), ..File::named(path) });
    }
    files
}

/// How many lines a new file has, where it's text and not too long to say.
fn lines_in(file: &Path) -> Option<u64> {
    let opened = open_plain(file).ok()?;
    if !opened.metadata().is_ok_and(|is| is.is_file() && is.len() < MOST_COUNTED) {
        return None;
    }
    let mut read = Vec::new();
    opened.take(MOST_COUNTED).read_to_end(&mut read).ok()?;
    let ends = read.iter().filter(|byte| **byte == b'\n').count() + usize::from(read.last().is_some_and(|last| *last != b'\n'));
    (ends > 0 && !read.contains(&0)).then_some(ends as u64)
}

/// Words a repository or a history holds, as a card may show them: on one line, with nothing in
/// them that draws otherwise than it reads, cut at `most` characters.
pub(super) fn plain(words: &str, most: usize) -> String {
    let words = kuvo_peers::calls::plain(&words.replace(char::is_control, " "), usize::MAX);
    if words.chars().count() <= most {
        return words;
    }
    let cut: String = words.chars().take(most - 1).collect();
    format!("{}…", cut.trim_end())
}
