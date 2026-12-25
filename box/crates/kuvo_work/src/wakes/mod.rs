//! Wake-ups and watches (PROTOCOL.md, `kuvo/wakes`): a conversation's or a bot's, kept in its
//! folder as `kuvo-wake` keeps them, listed, added, held, cancelled and sent now from any client,
//! and sent at their time by the resident itself, with no client connected.
//!
//! The TypeScript box ran `kuvo-wake fire`, a shell script, every minute. The Rust resident runs
//! the same round in-process (`fire`), on the same files, so an agent's own `kuvo-wake add` keeps
//! working beside it, and native Windows needs no shell for its wake-ups.

mod back;
pub mod check;
pub mod clock;
pub(crate) mod fire;
pub mod folder;
pub(crate) mod inbox;
pub(crate) mod routes;
pub mod verbs;

use kuvo_os::timer_fires::{self, Timer};
use std::{
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

use kuvo_engine::Engine;
use kuvo_server::Registry;
use kuvo_store::at_computer::Presence;
use tokio::{sync::watch, task::JoinHandle};

pub use fire::{next_wake, now};
pub use folder::{Listing, Roots};

/// What these routes answer whole.
pub const FEATURES: &[&str] = &["wakes", "wakes.edit", "wakes.events"];

/// Active watches run their check once a minute, and blocked wake-ups retry no sooner.
const ROUND: Duration = Duration::from_secs(60);

/// After a round that couldn't look at every folder, the next one comes this soon.
const SOON: Duration = Duration::from_secs(5);

/// This computer's wake-ups and watches.
#[derive(Clone)]
pub struct Wakes {
    inner: Arc<Inner>,
}

struct Inner {
    roots: Roots,
    engine: Engine,
    changes: watch::Sender<u64>,
    /// One that waits for the person was kept.
    waiting: watch::Sender<u64>,
    person: std::sync::OnceLock<watch::Receiver<Presence>>,
}

impl Wakes {
    pub fn new(home: &Path, engine: Engine) -> Self {
        Self {
            inner: Arc::new(Inner {
                roots: Roots::of(home),
                engine,
                changes: watch::channel(0).0,
                waiting: watch::channel(0).0,
                person: std::sync::OnceLock::new(),
            }),
        }
    }

    pub fn roots(&self) -> &Roots {
        &self.inner.roots
    }

    /// Whether the person is at one of their computers, for those that wait for them.
    pub fn use_person(&self, person: watch::Receiver<Presence>) {
        let _ = self.inner.person.set(person);
    }

    pub(crate) fn person(&self) -> Option<watch::Receiver<Presence>> {
        self.inner.person.get().cloned()
    }

    /// Tells those following wake-ups (and bots) that some changed here.
    pub fn changed(&self) {
        self.inner.changes.send_modify(|count| *count += 1);
    }

    /// A change made here, as it's made.
    pub fn changes(&self) -> watch::Receiver<u64> {
        self.inner.changes.subscribe()
    }

    pub fn register(&self, routes: &mut Registry) {
        routes::register(self.clone(), routes);
    }

    /// Sends this computer's wake-ups and watches at their time, until stopped.
    pub fn start(&self, bots: crate::bots::Bots) -> Firing {
        let (stop, stopping) = watch::channel(false);
        let wakes = self.clone();
        let task = tokio::spawn(async move {
            tokio::select! {
                () = wakes.clone().fire(stopping, bots) => {},
                () = wakes.follow_return() => {},
            }
        });
        Firing { stop, task }
    }

    async fn fire(self, mut stopping: watch::Receiver<bool>, bots: crate::bots::Bots) {
        let mut env = check::environment();
        kuvo_agents::login_path::for_agent(&mut env);
        let mut changes = self.changes();
        let mut pace = Pace::new(Instant::now());
        let mut watching: Option<JoinHandle<()>> = None;
        let mut files = kuvo_os::watch::FileSet::new(kuvo_os::watch::WatchHub::default());
        // Whether the next round is the first since this computer started or woke. (What came due as
        // it slept goes as it wakes: the time asleep isn't in the wait below.)
        let mut first = true;
        let mut resumes = kuvo_os::power::watch_resumes();
        loop {
            let roots = self.inner.roots.clone();
            let Watched { paths, folders, has_watches } = watched(&roots);
            // (The same list is bound already: `changed` binds again after each change it tells.)
            files.retarget(paths, folders);
            let now = fire::now();
            let due = tokio::task::spawn_blocking(move || next_wake(&roots))
                .await
                .ok()
                .flatten();
            let delay = pace.delay(due, now, has_watches);
            tokio::select! {
                _ = stopping.changed() => break,
                _ = changes.changed() => {},
                _ = files.changed() => {},
                Ok(()) = resumes.changed() => first = true,
                () = async { match delay { Some(delay) => timer_fires::sleep(Timer::WakesDue, delay).await, None => std::future::pending().await } } => {
                    let now = fire::now();
                    pace.ran(Instant::now(), now);
                    if !self.round(now, &env, &mut watching, &bots, std::mem::take(&mut first)).await {
                        pace.held_up(Instant::now());
                    }
                }
            }
            if *stopping.borrow() {
                break;
            }
        }
        if let Some(watching) = watching {
            watching.abort();
        }
    }

    /// False where it couldn't look at every folder (`fire::Round::wakes`).
    async fn round(
        &self,
        now: i64,
        env: &kuvo_os::platform::Environment,
        watching: &mut Option<JoinHandle<()>>,
        bots: &crate::bots::Bots,
        first: bool,
    ) -> bool {
        let roots = self.inner.roots.clone();
        let wanted = tokio::task::spawn_blocking(move || fire::wanted_by(&roots, now))
            .await
            .unwrap_or_default();
        let Some(engine) = wanted
            .then(|| self.inner.engine.agents_wake_engine())
            .flatten()
        else {
            return true;
        };
        let engine = Arc::new(engine);
        let mut roots = self.inner.roots.clone();
        if folder::names(&roots.bots).iter().any(|id| crate::bots::here::bot_id(id)) {
            for id in bots.scheduled_deletes(first).await {
                let session = folder::text(&roots.bots.join(&id).join("session"));
                if !session.trim().is_empty() {
                    roots.held.insert(session.trim().to_owned());
                }
                roots.held.insert(id);
            }
        }
        let whole = fire::Round {
            roots: &roots,
            reach: engine.as_ref(),
            now,
        }
        .wakes()
        .await;
        self.changed();
        if watching.as_ref().is_some_and(|task| !task.is_finished()) {
            return whole;
        }
        let (wakes, env) = (self.clone(), env.clone());
        let home = self.inner.roots.run.parent().map(Path::to_owned);
        *watching = Some(tokio::spawn(async move {
            let fence = home.as_deref().map_or(check::Fence::Off, check::Fence::of);
            fire::Round {
                roots: &roots,
                reach: engine.as_ref(),
                now,
            }
            .watches(&fence, &env)
            .await;
            wakes.changed();
        }));
        whole
    }
}

/// The files and folders whose change can change when the next round is due.
struct Watched {
    paths: Vec<std::path::PathBuf>,
    /// Each with whether its subfolders are watched too.
    folders: Vec<(std::path::PathBuf, bool)>,
    /// Whether any watch is active.
    has_watches: bool,
}

fn watched(roots: &Roots) -> Watched {
    let mut paths = vec![
        roots.run.join("off"),
        roots.run.join("paused"),
        roots.run.join("stopped"),
    ];
    // A Windows directory watch keeps a handle to the directory. Holding
    // one inside a bot's folder prevents moving that bot to Trash. Watch
    // the two stable roots recursively there, not the removable children.
    let mut folders = vec![
        (roots.bots.clone(), cfg!(windows)),
        (roots.sessions.clone(), cfg!(windows)),
    ];
    let mut has_watches = false;
    for (_, folder) in roots.folders() {
        if !cfg!(windows) {
            paths.extend(["session", "paused", "via", ".retry"].map(|name| folder.join(name)));
            folders.push((folder.join("wakes"), false));
            folders.push((folder.join("inbox"), true));
            paths.extend([".taking", ".took"].map(|name| folder.join(name)));
            folders.push((folder.join("watches"), true));
        }
        has_watches |= folder.join("session").exists()
            && !folder.join("paused").exists()
            && !folder::names(&folder.join("watches")).is_empty();
    }
    Watched { paths, folders, has_watches }
}

/// The wake-ups and watches that wait on this computer (held ones left out), followed as they change.
pub struct Scheduled {
    roots: Roots,
    files: kuvo_os::watch::FileSet,
}

impl Scheduled {
    pub fn new(home: &Path) -> Self {
        Self { roots: Roots::of(home), files: kuvo_os::watch::FileSet::new(kuvo_os::watch::WatchHub::default()) }
    }

    /// How many there are now. What's asked last is what [`Self::changed`] follows.
    pub fn count(&mut self) -> usize {
        let Watched { paths, folders, .. } = watched(&self.roots);
        self.files.retarget(paths, folders);
        self.roots
            .folders()
            .filter(|(_, folder)| folder.join("session").exists() && !folder.join("paused").exists())
            .map(|(_, folder)| {
                let wakes = folder::names(&folder.join("wakes"));
                wakes.iter().filter(|name| folder::WakeName::parse(name).is_some()).count() + folder::names(&folder.join("watches")).len()
            })
            .sum()
    }

    pub async fn changed(&mut self) {
        self.files.changed().await;
    }
}

/// When the resident's next round is due: at the soonest wake-up's time (one overdue goes at
/// once, unless it was already due at the last round, when it couldn't go: then a minute after
/// it, or `SOON` where that round couldn't look at every folder), and while there are watches, a minute after the last round, or after the resident
/// started (as the TypeScript box's first round was a minute on, unless a wake-up was due).
struct Pace {
    started: Instant,
    /// The last round: when, by the clock here and in seconds since 1970.
    last: Option<(Instant, i64)>,
    /// When what the last round couldn't look at is tried again.
    soon: Option<Instant>,
}

impl Pace {
    fn new(started: Instant) -> Self {
        Self {
            started,
            last: None,
            soon: None,
        }
    }

    fn ran(&mut self, at: Instant, now: i64) {
        self.last = Some((at, now));
        self.soon = None;
    }

    /// The round that ended `at` couldn't look at every folder.
    fn held_up(&mut self, at: Instant) {
        self.soon = Some(at + SOON);
    }

    fn delay(&self, due: Option<f64>, now: i64, has_watches: bool) -> Option<Duration> {
        let since = self.last.map_or(self.started, |last| last.0);
        let retry = ROUND.saturating_sub(since.elapsed());
        let wake = due.map(|due| {
            if due > now as f64 {
                Duration::from_secs_f64(due - now as f64)
            } else if self.last.is_some_and(|last| due <= last.1 as f64) {
                self.soon.map_or(retry, |soon| soon.saturating_duration_since(Instant::now()).min(retry))
            } else {
                Duration::ZERO
            }
        });
        match (wake, has_watches) {
            (Some(wake), true) => Some(wake.min(retry)),
            (None, true) => Some(retry),
            (wake, false) => wake,
        }
    }
}

/// The resident's wake-up rounds; `stop` lets a round already going finish first.
pub struct Firing {
    stop: watch::Sender<bool>,
    task: JoinHandle<()>,
}

impl Firing {
    pub async fn stop(self) {
        let _ = self.stop.send(true);
        let _ = self.task.await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000;

    /// Quit Kuvo says what waits here: each wake-up and watch of a bot or conversation that isn't held.
    #[tokio::test]
    async fn scheduled_counts_what_waits_here_and_says_when_it_changes() {
        let home = tempfile::tempdir().unwrap();
        let folder = |kind: &str, id: &str, session: bool| {
            let folder = home.path().join(kind).join(id);
            for inner in ["wakes", "watches/deploy"] {
                std::fs::create_dir_all(folder.join(inner)).unwrap();
            }
            std::fs::write(folder.join("wakes/1800000000-Wk1-1d@0900"), "Go").unwrap();
            if session {
                std::fs::write(folder.join("session"), id).unwrap();
            }
            folder
        };
        let bot = folder("bots", "bot_scout", true);
        let own = folder("wakes", "ses_own", true);
        folder("wakes", "ses_gone", false);
        let mut scheduled = Scheduled::new(home.path());
        assert_eq!(scheduled.count(), 4, "a folder without its conversation waits for nothing");
        std::fs::write(own.join("paused"), "").unwrap();
        tokio::time::timeout(Duration::from_secs(20), async {
            while scheduled.count() != 2 {
                scheduled.changed().await;
            }
            std::fs::remove_file(bot.join("wakes/1800000000-Wk1-1d@0900")).unwrap();
            while scheduled.count() != 1 {
                scheduled.changed().await;
            }
        })
        .await
        .unwrap();
    }

    /// What a wake-up round costs in its folders, at 192 of them (#5260): listing what to watch,
    /// binding it (each file and folder looked at), and asking for the same list again.
    /// `cargo test -p kuvo_work --lib wakes::tests::cost -- --ignored --nocapture`
    #[tokio::test]
    #[ignore = "a measurement"]
    async fn cost_of_a_round_among_192_wake_folders() {
        let home = tempfile::tempdir().unwrap();
        let roots = Roots::of(home.path());
        for n in 0..192 {
            let folder = roots.sessions.join(format!("ses_{n:026}"));
            std::fs::create_dir_all(folder.join("wakes")).unwrap();
            std::fs::create_dir_all(folder.join("watches")).unwrap();
            std::fs::write(folder.join("session"), format!("ses_{n:026}")).unwrap();
            std::fs::write(folder.join("wakes/1800000000-a.json"), b"{}").unwrap();
        }
        let Watched { paths, folders, .. } = watched(&roots);
        println!("{} files and {} folders watched", paths.len(), folders.len());
        let rounds = 50;
        let started = Instant::now();
        for _ in 0..rounds {
            std::hint::black_box(watched(&roots));
        }
        let listing = started.elapsed() / rounds;
        let mut files = kuvo_os::watch::FileSet::new(kuvo_os::watch::WatchHub::new(
            Duration::from_millis(500),
            Duration::from_secs(1),
            false,
        ));
        files.set_targets(paths.clone(), folders.clone());
        let started = Instant::now();
        for _ in 0..rounds {
            files.set_targets(paths.clone(), folders.clone());
        }
        let binding = started.elapsed() / rounds;
        let started = Instant::now();
        for _ in 0..rounds {
            assert!(!files.retarget(paths.clone(), folders.clone()));
        }
        let same = started.elapsed() / rounds;
        println!("listing {listing:?}, binding {binding:?}, the same list again {same:?}");
        println!(
            "a round woken by a change: before {:?} (listing and two bindings), after {:?} (listing, the same list, one binding)",
            listing + binding * 2,
            listing + same + binding
        );
    }

    // (On Windows the two stable roots are watched whole, whatever folders they hold.)
    #[cfg(not(windows))]
    #[tokio::test]
    async fn a_new_wake_folder_is_watched_and_an_unchanged_list_is_not_bound_again() {
        let home = tempfile::tempdir().unwrap();
        let roots = Roots::of(home.path());
        let folder = roots.sessions.join("ses_first");
        std::fs::create_dir_all(folder.join("wakes")).unwrap();
        std::fs::write(folder.join("session"), "ses_first").unwrap();
        let mut files = kuvo_os::watch::FileSet::new(kuvo_os::watch::WatchHub::new(
            Duration::from_millis(100),
            Duration::from_secs(1),
            false,
        ));
        let Watched { paths, folders, .. } = watched(&roots);
        assert!(files.retarget(paths, folders));
        let Watched { paths, folders, .. } = watched(&roots);
        assert!(!files.retarget(paths, folders), "the same folders");
        // Another conversation's wake-ups: its folder is in the list, which is bound again.
        let later = roots.sessions.join("ses_later");
        std::fs::create_dir_all(later.join("wakes")).unwrap();
        std::fs::write(later.join("session"), "ses_later").unwrap();
        let Watched { paths, folders, .. } = watched(&roots);
        assert!(folders.contains(&(later.join("wakes"), false)));
        assert!(files.retarget(paths, folders));
        let Watched { paths, folders, .. } = watched(&roots);
        assert!(!files.retarget(paths, folders));
    }

    #[test]
    fn a_box_just_started_checks_its_watches_a_minute_on() {
        let pace = Pace::new(Instant::now());
        let delay = pace.delay(None, NOW, true).expect("watches are checked");
        assert!(delay > Duration::from_secs(55), "checked after {delay:?}");
        // (A wake-up later than that doesn't bring them forward.)
        let later = pace.delay(Some((NOW + 7_200) as f64), NOW, true).unwrap();
        assert!(later > Duration::from_secs(55), "checked after {later:?}");
    }

    #[test]
    fn a_wake_up_overdue_at_start_goes_at_once_with_the_watches() {
        let pace = Pace::new(Instant::now());
        assert_eq!(
            pace.delay(Some((NOW - 10) as f64), NOW, true),
            Some(Duration::ZERO)
        );
        assert_eq!(
            pace.delay(Some((NOW - 10) as f64), NOW, false),
            Some(Duration::ZERO)
        );
    }

    #[test]
    fn a_wake_up_is_waited_for_and_nothing_waits_for_nothing() {
        let pace = Pace::new(Instant::now());
        assert_eq!(
            pace.delay(Some((NOW + 30) as f64), NOW, false),
            Some(Duration::from_secs(30))
        );
        assert_eq!(
            pace.delay(Some((NOW + 30) as f64), NOW, true),
            Some(Duration::from_secs(30))
        );
        assert_eq!(pace.delay(None, NOW, false), None);
    }

    #[test]
    fn one_that_couldnt_go_tries_a_minute_after_its_round_and_a_new_one_goes_at_once() {
        let mut pace = Pace::new(Instant::now());
        pace.ran(Instant::now(), NOW);
        let again = pace.delay(Some((NOW - 5) as f64), NOW + 1, false).unwrap();
        assert!(
            again > Duration::from_secs(55),
            "tried again after {again:?}"
        );
        assert_eq!(
            pace.delay(Some((NOW + 1) as f64), NOW + 1, false),
            Some(Duration::ZERO)
        );
        // Where something else had the folders all along, it's tried again within seconds, not at once.
        pace.held_up(Instant::now());
        let soon = pace.delay(Some((NOW - 5) as f64), NOW + 3, true).unwrap();
        assert!(soon <= SOON && soon > SOON - Duration::from_secs(1), "{soon:?}");
        pace.ran(Instant::now(), NOW + 8);
        assert!(pace.delay(Some((NOW - 5) as f64), NOW + 9, false).unwrap() > SOON);
        pace.ran(Instant::now(), NOW);
        let watches = pace.delay(None, NOW + 1, true).unwrap();
        assert!(
            watches > Duration::from_secs(55),
            "checked again after {watches:?}"
        );
    }
}
