//! Kuvo makes room by itself: a worktree nobody used for two weeks is put away, and where the disk
//! is almost full, those unused longest until there's room. One at a time, behind everything else,
//! and only while nobody needs the computer. What's asked for on the Storage page goes the same way.

use super::{
    super::put_away::Stays,
    Owner, Tree, read,
    room::{self, Rule, left_empty, unused_sessions},
};
use kuvo_os::{files::DiskSpace, timer_fires};
use kuvo_store::folders::real;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};

const DAY: Duration = Duration::from_secs(86_400);
/// Put away once nobody used it for this long.
const UNUSED: Duration = Duration::from_secs(14 * 86_400);
/// Where the disk is almost full, one used within this long still stays.
pub(crate) const AT_LEAST: Duration = DAY;
/// Once the box runs, everything else starts first.
const FIRST: Duration = Duration::from_secs(600);
const EVERY: Duration = Duration::from_secs(600);
/// One that was found to stay isn't looked through again before this.
pub(super) const AGAIN: Duration = Duration::from_secs(3600);
/// More of the processors at work than this, and somebody needs them.
const NEEDED: f64 = 0.75;
const GB: u64 = 1_000_000_000;

/// Below this much free, a disk is almost full.
pub(crate) fn almost_full(space: &DiskSpace) -> u64 {
    (10 * GB).min(space.total / 10)
}

/// The computer as a round finds it.
pub(super) struct Around<'a> {
    pub(super) now: SystemTime,
    pub(super) space: &'a (dyn Fn(&Path) -> Option<DiskSpace> + Sync),
    /// Somebody needs the computer.
    pub(super) needed: &'a (dyn Fn() -> bool + Sync),
}

/// What the Storage page asked for, as far as it is.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Job {
    pub(crate) going: bool,
    pub(crate) of: usize,
    pub(crate) done: usize,
    pub(crate) bytes: u64,
    /// Those that stayed: which, and why.
    pub(crate) stayed: Vec<(PathBuf, String)>,
    /// The one being put away now.
    now: Option<PathBuf>,
    pub(crate) ended: Option<Instant>,
}

/// What's asked for and not begun yet, each with how long nobody may have used it.
pub(super) type Wanted = VecDeque<(PathBuf, Option<Duration>)>;

/// Whether this box makes room by itself in `home`: a build someone develops with never does in the
/// Kuvo they use.
pub(super) fn by_itself(home: &Path, account: &Path) -> bool {
    !cfg!(debug_assertions) || real(home) != real(&account.join(".kuvo-code"))
}

pub(super) fn watch(owner: Owner) {
    tokio::spawn(async move {
        let mut refused = BTreeMap::new();
        let mut wait = FIRST;
        loop {
            timer_fires::sleep(timer_fires::Timer::WorktreesMakeRoom, wait).await;
            wait = EVERY;
            let engine = owner.engine.clone();
            let around = Around {
                now: SystemTime::now(),
                space: &|folder| kuvo_os::files::disk_space(folder).ok(),
                needed: &move || match kuvo_os::process::load() {
                    Some(load) => load >= NEEDED,
                    None => !engine.running_sessions().is_empty(),
                },
            };
            owner.round(&around, &mut refused).await;
        }
    });
}

impl Owner {
    /// Puts away what's due, longest unused first. `refused`: those found to stay, and when.
    pub(super) async fn round(&self, around: &Around<'_>, refused: &mut BTreeMap<PathBuf, Instant>) {
        refused.retain(|_, at| at.elapsed() < AGAIN);
        let Ok(records) = read(&self.home) else { return };
        let trees: Vec<_> = records.worktrees.into_iter().filter(|tree| tree.root.is_dir() && !refused.contains_key(&tree.root)).collect();
        if trees.is_empty() {
            return;
        }
        let Ok(rows) = self.conversations().await else { return };
        let filling = |tree: &Tree, times: u64| {
            (around.space)(&tree.root).is_some_and(|space| space.available < times * almost_full(&space))
        };
        let mut due: Vec<(SystemTime, Tree, bool)> = trees
            .into_iter()
            .filter_map(|tree| {
                let here = tree.among(&rows);
                let used = room::last_used(&here)?;
                let full = filling(&tree, 1);
                let unused = if full { AT_LEAST } else { UNUSED };
                let due = left_empty(&tree.root) || unused_sessions(&here, unused, around.now).is_ok();
                due.then_some((used, tree, full))
            })
            .collect();
        due.sort_by(|one, other| (one.0, &one.1.root).cmp(&(other.0, &other.1.root)));
        for (used, tree, full) in due {
            let long = around.now.duration_since(used).unwrap_or_default() >= UNUSED;
            // (There's room again: what's left waits its two weeks.)
            let full = full && filling(&tree, 2);
            if !long && !full && !left_empty(&tree.root) {
                continue;
            }
            if !full && (around.needed)() {
                return;
            }
            let unused = Some(if full { AT_LEAST } else { UNUSED });
            let rule = Rule { keep: true, unused, or_merged: false, now: around.now, low: true };
            if self.put_away_noted(&tree.root, &rows, rule).await.is_err() {
                refused.insert(tree.root, Instant::now());
            }
        }
    }

    pub(crate) fn job(&self) -> Job {
        self.job.borrow().clone()
    }

    /// Those asked for that haven't gone yet.
    pub(crate) fn asked(&self) -> BTreeSet<PathBuf> {
        let wanted = self.wanted.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        wanted.iter().map(|(root, _)| root.clone()).chain(self.job.borrow().now.clone()).collect()
    }

    pub(crate) fn job_changes(&self) -> tokio::sync::watch::Receiver<Job> {
        self.job.subscribe()
    }

    /// Puts these away now, after what was asked for before. `ended`: once all of it is done.
    pub(crate) fn make_room(&self, asked: Vec<(PathBuf, Option<Duration>)>, ended: impl FnOnce() + Send + 'static) {
        let mut wanted = self.wanted.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let now = self.job.borrow().now.clone();
        let asked: Vec<_> = asked.into_iter().filter(|(root, _)| now.as_ref() != Some(root) && !wanted.iter().any(|(other, _)| other == root)).collect();
        if asked.is_empty() {
            return;
        }
        let more = asked.len();
        wanted.extend(asked);
        let mut starts = false;
        self.job.send_modify(|job| {
            if !job.going {
                *job = Job { going: true, ..Job::default() };
                starts = true;
            }
            job.of += more;
        });
        if !starts {
            return;
        }
        let owner = self.clone();
        tokio::spawn(async move {
            while let Some((root, unused)) = owner.next_wanted() {
                let rule = Rule { keep: true, unused, or_merged: true, now: SystemTime::now(), low: false };
                let gone = match owner.conversations().await {
                    Ok(rows) => owner.put_away_noted(&root, &rows, rule).await,
                    Err(_) => Err(Stays::for_now("Its sessions can’t be read right now.")),
                };
                owner.job.send_modify(|job| match gone {
                    Ok(bytes) => {
                        job.done += 1;
                        job.bytes += bytes;
                    }
                    Err(stays) => job.stayed.push((root, stays.why)),
                });
            }
            ended();
        });
    }

    /// What's next, or the job is over: one or the other, so nothing asked for meanwhile is left.
    fn next_wanted(&self) -> Option<(PathBuf, Option<Duration>)> {
        let mut wanted = self.wanted.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let next = wanted.pop_front();
        self.job.send_modify(|job| {
            job.now = next.as_ref().map(|(root, _)| root.clone());
            if next.is_none() {
                job.going = false;
                job.ended = Some(Instant::now());
            }
        });
        next
    }
}

/// How a worktree stands for whoever wants room.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Stands {
    /// Nobody needs it at hand.
    Done,
    /// Used lately. It can go all the same.
    Lately,
    /// An agent or a command works in it.
    AtWork,
    /// In use otherwise, or something about it keeps it here.
    Stays(String),
}

/// A worktree as the Storage page has it.
#[derive(Clone, Debug)]
pub(crate) struct Seen {
    pub(crate) root: PathBuf,
    pub(crate) project: PathBuf,
    pub(crate) branch: String,
    /// The title of its session used last.
    pub(crate) title: Option<String>,
    pub(crate) used: Option<u64>,
    pub(crate) stands: Stands,
    /// How long nobody may have used it for it to go with those that are done with.
    pub(crate) unused: Option<Duration>,
}

/// A worktree put away that no session goes on in, as the Storage page has it.
#[derive(Clone, Debug)]
pub(crate) struct Alone {
    pub(crate) root: PathBuf,
    pub(crate) project: PathBuf,
    pub(crate) branch: String,
    pub(crate) bytes: Option<u64>,
    /// How long it's still kept.
    pub(crate) left: Duration,
}

impl Owner {
    /// Those put away whose sessions are deleted, while they're kept. Never one the person agreed
    /// goes with its last session, or one whose folder someone else deleted.
    pub(crate) fn alone(&self) -> std::io::Result<Vec<Alone>> {
        let records = read(&self.home).map_err(|_| std::io::Error::other("The worktree records can't be read."))?;
        let now = kuvo_store::now_ms_u64();
        let kept = records.restorable.into_iter().filter(|saved| saved.snapshot.is_some() && (saved.id.is_none() || saved.tree.named != saved.id));
        Ok(kept
            .filter_map(|saved| {
                let left = (saved.alone_since? + super::KEPT_FOR_MS).checked_sub(now).filter(|left| *left > 0)?;
                Some(Alone { root: saved.tree.root, project: saved.tree.project, branch: saved.tree.branch, bytes: saved.bytes, left: Duration::from_millis(left) })
            })
            .collect())
    }

    /// Puts one of them back where it was.
    pub(crate) async fn put_back(&self, root: &Path) -> Result<(), kuvo_server::Refusal> {
        self.restore(&serde_json::json!({"folder": root})).await.map(drop)
    }
}

#[derive(Clone, Default)]
struct Assessment {
    seen: Vec<Seen>,
    look: Vec<(usize, Tree)>,
    next_unused: Option<SystemTime>,
}

/// A display read only. Putting a worktree away always asks for a fresh inventory.
struct Check {
    trees: Vec<Tree>,
    catalog: kuvo_engine::SessionCatalog,
    job: Job,
    result: tokio::sync::watch::Receiver<Reading>,
}

#[derive(Clone)]
struct Reading {
    finished: Option<tokio::time::Instant>,
    /// Keep the last answer during a refresh. Empty before the first check,
    /// None after a failed one, even if an earlier check succeeded.
    answer: Option<Assessment>,
}

impl Check {
    /// A turn elsewhere, or another thought from a running agent, doesn't change
    /// which worktrees can go. Compare both folders in case a session moved.
    fn changed(&self, catalog: &kuvo_engine::SessionCatalog) -> bool {
        let (before, now) = (self.catalog.revision(), catalog.revision());
        let since = match (before, now) {
            (None, None) => return false,
            (Some(old), Some(new)) if old.epoch == new.epoch && (new.floor..=new.seq).contains(&old.seq) => old.seq,
            _ => return true,
        };
        let here = |row: &kuvo_engine::ListedRow<'_>| self.trees.iter().any(|tree|
            Path::new(row.directory()).starts_with(&tree.root));
        catalog.rows_since(Some(since)).any(|(id, row)| {
            let old = self.catalog.row(id);
            if !here(&row) && !old.as_ref().is_some_and(here) { return false; }
            old.is_none_or(|old| old.directory() != row.directory() || old.kind() != row.kind()
                || old.title() != row.title() || old.updated() != row.updated()
                || ["running", "asked", "archived", "parent"].iter().any(|key| old.fact(key) != row.fact(key))
                || is_merged_pull(old) != is_merged_pull(row))
        }) || catalog.gone_since(Some(since)).any(|(id, _, _)| self.catalog.row(id).as_ref().is_some_and(here))
    }
}

fn is_merged_pull(row: kuvo_engine::ListedRow<'_>) -> bool {
    row.fact("pull").is_some_and(|pull| pull["state"] == "merged")
}

/// The sessions whose pull request is merged.
pub(crate) fn merged(catalog: &kuvo_engine::SessionCatalog) -> BTreeSet<String> {
    catalog.rows().filter(|(_, row)| is_merged_pull(*row))
        .map(|(id, _)| id.to_owned()).collect()
}

impl Owner {
    fn present(&self) -> std::io::Result<Vec<Tree>> {
        let records = read(&self.home).map_err(|_| std::io::Error::other("The worktree records can't be read."))?;
        Ok(records.worktrees.into_iter().filter(|tree| !left_empty(&tree.root)).collect())
    }

    /// The list never waits for session files, their watches, or Git. Until the sessions
    /// are checked, even a worktree that looks unused stays.
    pub(crate) fn for_storage(&self, catalog: &kuvo_engine::SessionCatalog) -> std::io::Result<(Vec<Seen>, bool)> {
        let trees = self.present()?;
        let job = self.job();
        let mut current = self.merges.check.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if trees.is_empty() {
            *current = None;
            return Ok((Vec::new(), true));
        }
        let previous = if let Some(check) = current.as_mut() {
            let Reading { finished, answer } = check.result.borrow().clone();
            let Some(at) = finished else { return Ok(self.show(&trees, answer)); };
            let due = at.elapsed() >= Duration::from_secs(10);
            if check.trees == trees && check.job == job {
                if !due { return Ok(self.show(&trees, answer)); }
                if answer.as_ref().is_some_and(|a| a.next_unused.is_none_or(|at| at > SystemTime::now()))
                    && !check.changed(catalog)
                {
                    check.catalog = catalog.clone();
                    return Ok(self.show(&trees, answer));
                }
            }
            answer
        } else {
            Some(Assessment::default())
        };
        let pending = self.show(&trees, previous.clone());
        let Ok(permit) = kuvo_os::rental::enter_quiet() else { return Ok(pending) };
        let (send, result) = tokio::sync::watch::channel(Reading { finished: None, answer: previous });
        *current = Some(Check { trees: trees.clone(), catalog: catalog.clone(), job, result });
        let owner = self.clone();
        let merged = merged(catalog);
        tokio::spawn(async move {
            let _permit = permit;
            tokio::select! {
                () = send.closed() => {}
                checked = tokio::time::timeout(Duration::from_secs(30), owner.assess(trees, &merged)) => {
                    let reading = Reading {
                        finished: Some(tokio::time::Instant::now()),
                        answer: checked.ok().and_then(Result::ok),
                    };
                    if send.send(reading).is_ok() {
                        owner.merges.changed.send_replace(());
                    }
                }
            }
        });
        Ok(pending)
    }

    fn show(&self, trees: &[Tree], answer: Option<Assessment>) -> (Vec<Seen>, bool) {
        let failed = answer.is_none();
        let (seen, mut ready) = self.with_merges(answer.unwrap_or_default());
        if seen.len() == trees.len() && seen.iter().zip(trees).all(|(row, tree)| row.root == tree.root) {
            return (seen, ready);
        }
        let mut known: BTreeMap<_, _> = seen.into_iter().map(|row| (row.root.clone(), row)).collect();
        let rows = trees.iter().map(|tree| known.remove(&tree.root).unwrap_or_else(|| {
            let why = if failed {
                "The sessions here couldn’t be read."
            } else {
                ready = false;
                "Looking for worktrees you’re done with…"
            };
            Seen {
                root: tree.root.clone(), project: tree.project.clone(), branch: tree.branch.clone(),
                title: None, used: None, stands: Stands::Stays(why.to_owned()), unused: None,
            }
        })).collect();
        (rows, ready)
    }

    /// The worktrees whose folders are here, checked anew. `merged`: the sessions whose pull request
    /// is. Whether Git sees one's work merged is looked up behind, so the second answer says if all of
    /// it's in.
    pub(crate) async fn seen(&self, merged: &BTreeSet<String>) -> std::io::Result<(Vec<Seen>, bool)> {
        let checked = self.assess(self.present()?, merged).await?;
        Ok(self.with_merges(checked))
    }

    async fn assess(&self, trees: Vec<Tree>, merged: &BTreeSet<String>) -> std::io::Result<Assessment> {
        if trees.is_empty() {
            return Ok(Assessment::default());
        }
        let rows = self.conversations().await?;
        let now = SystemTime::now();
        let mut seen = Vec::with_capacity(trees.len());
        let mut look = Vec::new();
        let mut next_unused = None;
        for tree in trees {
            let here = tree.among(&rows);
            let last = here.iter().filter(|row| row.independent).max_by_key(|row| row.used);
            let why = self.stays_because(&tree.root);
            let mut unused = Some(AT_LEAST);
            let stands = match self.engine.worktree_use(&here).await? {
                Some(kuvo_engine::WorktreeUse::Working | kuvo_engine::WorktreeUse::LeftRunning) => Stands::AtWork,
                Some(other) => Stands::Stays(room::in_use(other).why),
                None if last.is_none() => Stands::Stays(room::NO_SESSION.to_owned()),
                None if let Some(why) = why => Stands::Stays(why),
                None if here.iter().any(|row| merged.contains(&row.session)) => {
                    unused = None;
                    Stands::Done
                }
                None if unused_sessions(&here, AT_LEAST, now).is_ok() => Stands::Done,
                None => {
                    if let Some(at) = room::last_used(&here).and_then(|used| used.checked_add(AT_LEAST)) {
                        next_unused = Some(at.min(next_unused.unwrap_or(at)));
                    }
                    look.push((seen.len(), tree.clone()));
                    Stands::Lately
                }
            };
            seen.push(Seen {
                title: last.map(|row| row.title.clone()).filter(|title| !title.is_empty()),
                used: here.iter().filter_map(|row| row.used).max(),
                root: tree.root,
                project: tree.project,
                branch: tree.branch,
                stands,
                unused,
            });
        }
        Ok(Assessment { seen, look, next_unused })
    }

    fn with_merges(&self, Assessment { mut seen, look, .. }: Assessment) -> (Vec<Seen>, bool) {
        let (at, trees): (Vec<_>, Vec<_>) = look.into_iter().unzip();
        let merged = self.merges.of(trees);
        for (at, merged) in at.into_iter().zip(merged.iter().flatten()) {
            if *merged {
                seen[at].stands = Stands::Done;
                seen[at].unused = None;
            }
        }
        (seen, merged.is_some())
    }
}

/// Whether Git sees all of a worktree's own commits in its project's branch and nothing changed
/// since, looked up behind the page that asks.
#[derive(Default)]
pub(crate) struct Merges {
    check: std::sync::Mutex<Option<Check>>,
    scan: std::sync::Mutex<Option<Scan>>,
    pub(crate) changed: tokio::sync::watch::Sender<()>,
}

struct Scan {
    trees: Vec<Tree>,
    last: Option<Vec<bool>>,
    result: tokio::sync::watch::Receiver<Option<(Instant, Vec<bool>)>>,
}

impl Merges {
    fn of(&self, trees: Vec<Tree>) -> Option<Vec<bool>> {
        if trees.is_empty() {
            return Some(Vec::new());
        }
        let mut current = self.scan.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut last = None;
        if let Some(scan) = current.as_ref().filter(|scan| scan.trees == trees) {
            match &*scan.result.borrow() {
                Some((at, merged)) if at.elapsed() < Duration::from_secs(60) => return Some(merged.clone()),
                Some((_, merged)) => last = Some(merged.clone()),
                None => return scan.last.clone(),
            }
        }
        // (Asked about others, the scan before is dropped with its receiver, and stops.)
        let Ok(permit) = kuvo_os::rental::inspect() else { return last };
        let (send, result) = tokio::sync::watch::channel(None);
        *current = Some(Scan { trees: trees.clone(), last: last.clone(), result });
        let changed = self.changed.clone();
        tokio::spawn(async move {
            let _permit = permit;
            let look = async {
                let mut merged = Vec::with_capacity(trees.len());
                for tree in &trees {
                    merged.push(is_merged(tree).await);
                }
                merged
            };
            tokio::select! {
                () = send.closed() => {}
                merged = look => if send.send(Some((Instant::now(), merged))).is_ok() { changed.send_replace(()); }
            }
        });
        last
    }
}

pub(super) async fn is_merged(tree: &Tree) -> bool {
    // (One with no commit of its own is new, not merged.)
    let own = super::git(&tree.root, &["log", "-g", "-n", "50", "--format=%gs", "HEAD"]).await;
    own.is_some_and(|log| log.lines().any(|line| line.starts_with("commit")))
        && super::ahead(tree).await == Some(0)
        && super::dirty(tree).await == Some(false)
}
