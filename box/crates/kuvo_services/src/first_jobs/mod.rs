//! Three things to do first (PROTOCOL.md, `kuvo/first-jobs`): what a new setup's Chief offers under
//! "What should we do first?", found in your own projects on this computer. It only reads: nothing
//! in a project changes, nothing is sent and nothing is kept on disk. And it's quick, however many
//! projects there are and however big: what isn't known within a few seconds is left out.

mod facts;
mod projects;
mod words;

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};

use futures_util::{
    FutureExt, StreamExt,
    future::{BoxFuture, Shared},
};
use jiff::Zoned;
use kuvo_agents::accounts::{AgentKind, Provider};
use kuvo_engine::{LocalSessions, SessionCatalog};
use serde_json::Value;
use tokio::time::{Instant, timeout_at};

use crate::git::safe;
use facts::{Changes, Left, Merge};
use projects::{Computer, Project, Sources, Worked, each_once};
pub use words::Agent;

/// How many projects are looked at, the latest first, and how many of them at once.
const LOOKED_AT: usize = 12;
const AT_ONCE: usize = 4;
/// How many jobs are offered.
const OFFERED: usize = 3;
/// How long what was found stands (ms).
const STANDS: i64 = 60 * 1000;
/// A project where nothing was done for this long (ms) is one you may have lost the thread of.
const A_WHILE: u64 = 3 * 24 * 60 * 60 * 1000;

/// How long it may take.
#[derive(Clone, Copy)]
struct Limits {
    /// Finding the projects.
    finding: Duration,
    /// One git, or reading what the projects' own files say.
    git: Duration,
    whole: Duration,
}

const LIMITS: Limits = Limits { finding: Duration::from_millis(1200), git: Duration::from_millis(1200), whole: Duration::from_secs(3) };
/// How much longer what ends by itself is waited for, unless a disk holds it up.
const ENDS: Duration = Duration::from_millis(200);

/// Finds them, and keeps what it found for a minute: asked again (an agent was signed in to), only
/// the agents and the words are new.
#[derive(Clone)]
pub struct FirstJobs(Arc<Finder>);

struct Finder {
    computer: Computer,
    /// Where Kuvo's own conversations worked, as far as that's known by then.
    worked: Box<dyn Fn(Instant) -> BoxFuture<'static, Vec<Worked>> + Send + Sync>,
    clock: Box<dyn Fn() -> Zoned + Send + Sync>,
    limits: Limits,
    kept: Mutex<Option<Kept>>,
}

type Search = Shared<BoxFuture<'static, Arc<Found>>>;

/// What a search found, and whether it got to look at `all` it meant to.
#[derive(Default)]
struct Found {
    jobs: Vec<Job>,
    all: bool,
}

/// A search, under way or done, and when it began (ms).
struct Kept {
    search: Search,
    began: i64,
}

/// Something to do in a project.
struct Job {
    folder: PathBuf,
    name: String,
    /// The folder as you'd write it (`~/Projects/web`).
    place: String,
    /// The agent that last worked there.
    agent: Option<AgentKind>,
    says: Says,
}

enum Says {
    Changes(Changes),
    Merge(Merge),
    Left(Left),
}

/// What there can be to do in a project, in the order it's shown.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Changes,
    Merge,
    Left,
}

/// A project, with what there is to do in it as far as that's known.
struct Seen {
    project: Project,
    changes: Option<Changes>,
    merge: Option<Merge>,
    left: Option<Left>,
}

impl FirstJobs {
    /// Those on this computer, for the person whose home folder is `home`. `box_home`: this box's
    /// own folder.
    pub fn new(home: &Path, box_home: &Path, sessions: LocalSessions) -> Self {
        let computer = Computer::here(home, box_home, &std::env::vars_os().collect());
        Self::on(computer, move |until| worked(sessions.clone(), until).boxed(), Zoned::now, LIMITS)
    }

    fn on(
        computer: Computer,
        worked: impl Fn(Instant) -> BoxFuture<'static, Vec<Worked>> + Send + Sync + 'static,
        clock: impl Fn() -> Zoned + Send + Sync + 'static,
        limits: Limits,
    ) -> Self {
        Self(Arc::new(Finder { computer, worked: Box::new(worked), clock: Box::new(clock), limits, kept: Mutex::default() }))
    }

    /// The answer, as `agents` (read meanwhile) stand now. `computer`: this one, as whoever asks
    /// calls it.
    pub async fn answer(&self, agents: impl Future<Output = Vec<Agent>>, computer: &str) -> Value {
        let (found, agents) = tokio::join!(self.found(), agents);
        words::answer(&found, &agents, computer, &(self.0.clock)())
    }

    /// What was found less than a minute ago or is being looked for now, else what a new search
    /// finds. A search goes on where whoever asked for it is gone; one that ran out of time with
    /// nothing found says nothing about the next.
    fn found(&self) -> Search {
        let now = (self.0.clock)().timestamp().as_millisecond();
        let mut kept = locked(&self.0.kept);
        if let Some(kept) = &*kept
            && (0..STANDS).contains(&(now - kept.began))
            && !kept.search.peek().is_some_and(|found| found.jobs.is_empty() && !found.all)
        {
            return kept.search.clone();
        }
        let search = tokio::spawn(self.0.clone().search(now.max(0) as u64));
        let search = async move { Arc::new(search.await.unwrap_or_default()) }.boxed().shared();
        *kept = Some(Kept { search: search.clone(), began: now });
        search
    }
}

impl Finder {
    async fn search(self: Arc<Self>, now: u64) -> Found {
        let began = Instant::now();
        let (finding, whole) = (began + self.limits.finding, began + self.limits.whole);
        let computer = self.computer.clone();
        let Some(sources) = by(finding, move || Some(Arc::new(Sources::of(computer, finding.into_std())))).await else {
            return Found::default();
        };
        // (Each on its own, so a disk that doesn't answer takes no other's with it.)
        let from = |read: fn(&Sources) -> Vec<Project>| {
            let sources = sources.clone();
            by(finding, move || read(&sources))
        };
        let there = sources.clone();
        let kuvo = async {
            // (Half of the time at most: the rest is to see where they lead.)
            let worked = (self.worked)(began + self.limits.finding / 2).await;
            by(finding, move || there.kuvo(worked)).await
        };
        // (Where running git would have macOS ask to install it, the projects' own files say it all.)
        let has_git = by(finding, || !safe::asks_to_install());
        let temporary = self.computer.box_home.join("tmp");
        let aside = by(finding, move || {
            std::fs::create_dir_all(&temporary).ok()?;
            tempfile::Builder::new().prefix("first-jobs-").tempdir_in(temporary).ok()
        });
        let (kuvo, claude, codex, repositories, has_git, aside) = tokio::join!(
            kuvo,
            from(Sources::claude),
            from(Sources::codex),
            from(Sources::repositories),
            has_git,
            aside,
        );
        // (What was cut short ended then.)
        let found_all = Instant::now() < finding;
        let projects = each_once(kuvo.into_iter().chain(claude).chain(codex).chain(repositories));
        let looking = Instant::now();
        let read = looking + self.limits.git;
        let seen = Mutex::new(by(read, move || by_their_files(projects, read)).await);
        // (Each thing is noted as it's known, so what is by the end counts.)
        let count = if has_git { locked(&seen).len() } else { 0 };
        let put = aside.as_ref().map(tempfile::TempDir::path);
        let looks = futures_util::stream::iter(0..count).for_each_concurrent(AT_ONCE, |at| look(&seen, at, now, self.limits.git, put));
        let _ = timeout_at(whole, looks).await;
        let all = found_all && looking.elapsed() < self.limits.git.min(self.limits.whole);
        by(whole, move || drop(aside)).await;
        let mut seen = seen.into_inner().unwrap_or_else(|poisoned| poisoned.into_inner());
        Found { jobs: picked(&seen, now).into_iter().filter_map(|(kind, at)| seen[at].job(kind, &sources)).collect(), all }
    }
}

/// What `read` finds on a thread of its own, which ends by itself at `until`: nothing where a disk
/// holds it up beyond that.
async fn by<T: Default + Send + 'static>(until: Instant, read: impl FnOnce() -> T + Send + 'static) -> T {
    timeout_at(until + ENDS, tokio::task::spawn_blocking(read)).await.ok().and_then(Result::ok).unwrap_or_default()
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Where Kuvo's own conversations on projects worked, but for those you archived. Just started,
/// Kuvo is still reading its list of them: it's waited for until `until`.
async fn worked(mut sessions: LocalSessions, until: Instant) -> Vec<Worked> {
    let is_read = |catalog: SessionCatalog| catalog.is_listed() && catalog.pending().is_empty();
    let _ = timeout_at(until, async { while !is_read(sessions.catalog()) && sessions.changed().await {} }).await;
    let catalog = sessions.catalog();
    let projects = catalog.rows().filter(|(_, row)| row.kind() == "project" && !row.flag("archived"));
    projects
        .map(|(_, row)| Worked {
            folder: row.text("project").filter(|project| Path::new(project).is_absolute()).unwrap_or(row.directory()).into(),
            when: row.updated(),
            agent: row.model_provider().and_then(Provider::of_model).map(|provider| provider.kind),
        })
        .collect()
}

/// The projects to look at, with what their own files say without git. One that isn't looked into
/// counts only where its agents' histories say what you asked there.
fn by_their_files(projects: Vec<Project>, until: Instant) -> Vec<Seen> {
    let seen = projects.into_iter().take_while(|_| Instant::now() < until).filter_map(|project| {
        let left = match &project.git {
            Some(git) => facts::left(git, project.agent.map(|_| project.when)),
            None => Some(facts::asked(&project)?),
        };
        Some(Seen { project, changes: None, merge: None, left })
    });
    seen.take(LOOKED_AT).collect()
}

/// What git says of one of them, the quick part first. `aside`: where what git runs may put things.
async fn look(seen: &Mutex<Vec<Seen>>, at: usize, now: u64, limit: Duration, aside: Option<&Path>) {
    let folder = {
        let project = &locked(seen)[at].project;
        project.git.is_some().then(|| project.folder.clone())
    };
    let Some(folder) = folder else { return };
    let Some(branch) = facts::branch(&folder, limit).await else { return };
    if let Some(branch) = branch {
        let merge = facts::merge(&folder, &branch, now, limit).await;
        locked(seen)[at].merge = merge;
    }
    let Some(aside) = aside else { return };
    let changes = facts::changes(&folder, limit, aside).await;
    locked(seen)[at].changes = changes;
}

impl Seen {
    fn has(&self, kind: Kind) -> bool {
        match kind {
            Kind::Changes => self.changes.is_some(),
            Kind::Merge => self.merge.is_some(),
            Kind::Left => self.left.is_some(),
        }
    }

    fn job(&mut self, kind: Kind, sources: &Sources) -> Option<Job> {
        let says = match kind {
            Kind::Changes => Says::Changes(self.changes.take()?),
            Kind::Merge => Says::Merge(self.merge.take()?),
            Kind::Left => Says::Left(self.left.take()?),
        };
        let folder = self.project.folder.clone();
        let name = folder.file_name()?.to_string_lossy().into_owned();
        Some(Job { place: sources.shown(&folder), folder, name, agent: self.project.agent, says })
    }
}

/// The jobs to offer, each with its project's place among those seen: one of each kind there is, in
/// as many projects as can be, and of those the latest. Where no project has a kind, one that has
/// no job yet stands in with another.
fn picked(seen: &[Seen], now: u64) -> Vec<(Kind, usize)> {
    let of = |kind: Kind| (0..seen.len()).filter(|at| seen[*at].has(kind)).collect::<Vec<_>>();
    let mut left = of(Kind::Left);
    // You may have lost the thread of one where nothing was done for a while.
    left.sort_by_key(|at| seen[*at].left.as_ref().is_some_and(|left| now.saturating_sub(left.last()) < A_WHILE));
    let all = [(Kind::Changes, of(Kind::Changes)), (Kind::Merge, of(Kind::Merge)), (Kind::Left, left)];
    let mut choices: Vec<Vec<(Kind, usize)>> = vec![Vec::new()];
    for (kind, found) in all.iter().filter(|(_, found)| !found.is_empty()) {
        let with = |choice: Vec<_>| found.iter().map(move |at| [&choice[..], &[(*kind, *at)]].concat());
        choices = choices.into_iter().flat_map(with).collect();
    }
    let projects = |choice: &Vec<(Kind, usize)>| choice.iter().map(|(_, at)| at).collect::<HashSet<_>>().len();
    // (The first of those with the most.)
    let mut picked = choices.into_iter().rev().max_by_key(projects).unwrap_or_default();
    for (kind, at) in all.iter().flat_map(|(kind, found)| found.iter().map(|at| (*kind, *at))) {
        if picked.len() < OFFERED && picked.iter().all(|(_, taken)| *taken != at) {
            picked.push((kind, at));
        }
    }
    picked.sort();
    picked
}

#[cfg(test)]
mod tests;
