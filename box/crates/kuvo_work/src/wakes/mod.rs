//! Wake-ups and watches (PROTOCOL.md, `kuvo/wakes`): a conversation's or a bot's, kept in its
//! folder as `kuvo-wake` keeps them, listed, added, held, cancelled and sent now from any client,
//! and sent at their time by the resident itself, with no client connected.
//!
//! The TypeScript box ran `kuvo-wake fire`, a shell script, every minute. The Rust resident runs
//! the same round in-process (`fire`), on the same files, so an agent's own `kuvo-wake add` keeps
//! working beside it, and native Windows needs no shell for its wake-ups.

pub mod check;
pub mod clock;
pub(crate) mod fire;
pub mod folder;
mod inbox;
mod routes;
pub mod verbs;

use kuvo_os::timer_fires::{self, Timer};
use std::{
    collections::HashSet,
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use kuvo_engine::Engine;
use kuvo_server::Registry;
use tokio::{sync::watch, task::JoinHandle};

pub use fire::{next_wake, now};
pub use folder::{Listing, Roots};

/// What these routes answer whole.
pub const FEATURES: &[&str] = &["wakes", "wakes.edit", "wakes.events"];

/// Active watches run their check once a minute, and blocked wake-ups retry no sooner.
const ROUND: Duration = Duration::from_secs(60);

/// This computer's wake-ups and watches.
#[derive(Clone)]
pub struct Wakes {
    inner: Arc<Inner>,
}

struct Inner {
    roots: Roots,
    engine: Engine,
    changes: watch::Sender<u64>,
    /// Wake-ups being sent with Wake Up Now, so a second tap doesn't send one twice.
    waking_now: Mutex<HashSet<String>>,
}

impl Wakes {
    pub fn new(home: &Path, engine: Engine) -> Self {
        Self {
            inner: Arc::new(Inner {
                roots: Roots::of(home),
                engine,
                changes: watch::channel(0).0,
                waking_now: Mutex::new(HashSet::new()),
            }),
        }
    }

    pub fn roots(&self) -> &Roots {
        &self.inner.roots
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
    pub fn start(&self) -> Firing {
        let (stop, stopping) = watch::channel(false);
        let task = tokio::spawn(self.clone().fire(stopping));
        Firing { stop, task }
    }

    async fn fire(self, mut stopping: watch::Receiver<bool>) {
        let env = check::environment();
        let mut changes = self.changes();
        let mut pace = Pace::new(Instant::now());
        let mut watching: Option<JoinHandle<()>> = None;
        let mut files = kuvo_os::watch::FileSet::new(kuvo_os::watch::WatchHub::default());
        loop {
            let roots = self.inner.roots.clone();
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
                    paths.extend(
                        ["session", "paused", "via", ".retry"].map(|name| folder.join(name)),
                    );
                    folders.push((folder.join("wakes"), false));
                    folders.push((folder.join("watches"), true));
                }
                has_watches |= folder.join("session").exists()
                    && !folder.join("paused").exists()
                    && !folder::names(&folder.join("watches")).is_empty();
            }
            files.set_targets(paths, folders);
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
                () = async { match delay { Some(delay) => timer_fires::sleep(Timer::WakesDue, delay).await, None => std::future::pending().await } } => {
                    let now = fire::now();
                    pace.ran(Instant::now(), now);
                    self.round(now, &env, &mut watching).await;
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

    async fn round(
        &self,
        now: i64,
        env: &kuvo_os::platform::Environment,
        watching: &mut Option<JoinHandle<()>>,
    ) {
        let roots = self.inner.roots.clone();
        let wanted = tokio::task::spawn_blocking(move || fire::wanted_by(&roots, now))
            .await
            .unwrap_or_default();
        let Some(engine) = wanted
            .then(|| self.inner.engine.agents_wake_engine())
            .flatten()
        else {
            return;
        };
        let engine = Arc::new(engine);
        fire::Round {
            roots: &self.inner.roots,
            reach: engine.as_ref(),
            now,
        }
        .wakes()
        .await;
        self.changed();
        if watching.as_ref().is_some_and(|task| !task.is_finished()) {
            return;
        }
        let (wakes, env) = (self.clone(), env.clone());
        let home = self.inner.roots.run.parent().map(Path::to_owned);
        *watching = Some(tokio::spawn(async move {
            let fence = home.as_deref().map_or(check::Fence::Off, check::Fence::of);
            fire::Round {
                roots: &wakes.inner.roots,
                reach: engine.as_ref(),
                now,
            }
            .watches(&fence, &env)
            .await;
            wakes.changed();
        }));
    }
}

/// When the resident's next round is due: at the soonest wake-up's time (one overdue goes at
/// once, unless it was already due at the last round, when it couldn't go: then a minute after
/// it), and while there are watches, a minute after the last round, or after the resident
/// started (as the TypeScript box's first round was a minute on, unless a wake-up was due).
struct Pace {
    started: Instant,
    /// The last round: when, by the clock here and in seconds since 1970.
    last: Option<(Instant, i64)>,
}

impl Pace {
    fn new(started: Instant) -> Self {
        Self {
            started,
            last: None,
        }
    }

    fn ran(&mut self, at: Instant, now: i64) {
        self.last = Some((at, now));
    }

    fn delay(&self, due: Option<f64>, now: i64, has_watches: bool) -> Option<Duration> {
        let since = self.last.map_or(self.started, |last| last.0);
        let retry = ROUND.saturating_sub(since.elapsed());
        let wake = due.map(|due| {
            if due > now as f64 {
                Duration::from_secs_f64(due - now as f64)
            } else if self.last.is_some_and(|last| due <= last.1 as f64) {
                retry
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
        let watches = pace.delay(None, NOW + 1, true).unwrap();
        assert!(
            watches > Duration::from_secs(55),
            "checked again after {watches:?}"
        );
    }
}
