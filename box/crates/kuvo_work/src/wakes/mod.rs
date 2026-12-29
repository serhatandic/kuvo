//! Wake-ups and watches (PROTOCOL.md, `kuvo/wakes`): a conversation's or a bot's, kept in this
//! computer's one database of them (`kuvo_store::wakes`), listed, added, held, cancelled and sent
//! now from any client, and sent at their time by the resident itself, with no client connected.
//! Only the resident changes them: an agent's tools and its `kuvo-wake` (`command`) both ask it.

mod back;
pub(crate) mod changes;
pub mod check;
pub mod clock;
pub mod command;
pub(crate) mod fire;
pub mod folder;
pub mod listing;
mod places;
mod watch_policy;
mod routes;
#[cfg(test)]
mod stand_in;
mod undone;
pub mod verbs;

pub(crate) use watch_policy::By;

use kuvo_os::{timer_fires::{self, Timer}, watch::{FileSet, WatchHub}};
use std::{
    collections::{BTreeSet, HashSet},
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

use kuvo_engine::Engine;
use kuvo_server::Registry;
use kuvo_store::{at_computer::Presence, kuvo_updates::on_trial, sqlite, wakes::from_files};
use tokio::{sync::watch, task::JoinHandle};

pub use fire::now;
pub use places::{Places, Scheduled};
pub(crate) use changes::summary_of;
pub(crate) use undone::passed;

/// What these routes answer whole.
pub const FEATURES: &[&str] = &["wakes", "wakes.edit", "wakes.events"];

/// Active watches run their check once a minute, and blocked wake-ups retry no sooner.
const ROUND: Duration = Duration::from_secs(60);

/// What couldn't be read or saved is tried again this soon.
const SOON: Duration = Duration::from_secs(5);

/// How long wake-ups wait for a version on trial to stay. (One sent by then isn't sent again should
/// the version before come back: it goes by its name, which its conversation takes once.)
const TRIAL: Duration = Duration::from_secs(180);

/// This computer's wake-ups and watches.
#[derive(Clone)]
pub struct Wakes {
    inner: Arc<Inner>,
}

struct Inner {
    places: Places,
    engine: Engine,
    /// Held as one is sent and settled, and by each change that must not cross that.
    turn: tokio::sync::Mutex<()>,
    taken: watch::Sender<Taken>,
    // The rental's idle decision sees the same exclusions as the firing
    // round. None while awaiting answers, then just the named bots.
    checked: watch::Sender<Option<HashSet<String>>>,
    edit_finished: tokio::sync::Notify,
    /// One that waits for the person was kept.
    waiting: watch::Sender<u64>,
    person: std::sync::OnceLock<watch::Receiver<Presence>>,
}

/// What the version before kept as files.
#[derive(Clone, Copy, Debug)]
pub enum Taken {
    /// Not taken in yet: nothing is known.
    No,
    /// Taken in, while the files still count should this version go back.
    Tried(from_files::TakenIn),
    Yes,
}

impl Taken {
    /// Whether what's due goes, this long after Kuvo started.
    fn goes(&self, since: Duration) -> bool {
        match self {
            Self::No => false,
            Self::Tried(_) => since >= TRIAL,
            Self::Yes => true,
        }
    }

    /// Never settle during preparation, even when the marker disappears
    /// during the copy. The first round after admission finishes the move.
    pub async fn stage(home: &Path) -> Result<Self, sqlite::Error> {
        let home = home.to_owned();
        tokio::task::spawn_blocking(move || from_files::take_in(&home, kuvo_store::now_ms()).map(Self::Tried))
            .await.map_err(std::io::Error::other)?
    }

    /// Taken in as Kuvo starts at `home`, before anything asks for them. An error: this version, on
    /// trial, has no room to keep them, so the one before is to go on.
    pub async fn at_start(home: &Path) -> Result<Self, sqlite::Error> {
        let to = home.to_owned();
        match tokio::task::spawn_blocking(move || Self::No.go_on(&to)).await.map_err(std::io::Error::other)? {
            Err(error) if error.full() && on_trial(home) => Err(error),
            Err(error) => {
                eprintln!("Kuvo could not take in the wake-ups of the version before yet: {error}");
                Ok(Self::No)
            }
            taken => taken,
        }
    }

    /// Takes them in, and settles that once this version stays for good. Blocking.
    pub(crate) fn go_on(self, home: &Path) -> Result<Self, sqlite::Error> {
        let now = kuvo_store::now_ms();
        let taken = match self {
            Self::Yes => return Ok(self),
            Self::Tried(taken) => taken,
            Self::No => from_files::take_in(home, now)?,
        };
        // (A later update changes nothing: both versions keep them in the database.)
        if on_trial(home) && from_files::tried(home)? {
            return Ok(Self::Tried(taken));
        }
        from_files::settle(home, now, &taken)?;
        Ok(Self::Yes)
    }
}

impl Wakes {
    pub fn new(home: &Path, engine: Engine, taken: Taken) -> Self {
        Self::with_places(Places::of(home), engine, taken)
    }

    pub fn with_places(places: Places, engine: Engine, taken: Taken) -> Self {
        Self {
            inner: Arc::new(Inner {
                places,
                engine,
                turn: Default::default(),
                taken: watch::channel(taken).0,
                checked: watch::channel(Some(HashSet::new())).0,
                edit_finished: Default::default(),
                waiting: watch::channel(0).0,
                person: std::sync::OnceLock::new(),
            }),
        }
    }

    /// What a bot's folder brought with it, taken in where the bot is whole. False where some
    /// couldn't be yet. Blocking.
    pub(crate) fn take_carried(&self) -> Result<bool, sqlite::Error> {
        use crate::bots::{deleting, here::BotHere};
        let places = self.places();
        from_files::take_carried(&places.home, |id| BotHere::read(&places.bots, id).is_none() || !matches!(deleting(&places.bots.join(id)), Ok(false)))
    }

    pub(crate) fn places(&self) -> &Places {
        &self.inner.places
    }

    /// When one goes or a watch's check runs next (s), as far as that's known. Blocking.
    pub fn next(&self) -> Option<i64> {
        let checked = self.inner.checked.borrow().clone();
        let at = now();
        self.places().runnable(checked.as_ref(), at).unwrap_or(Some(at))
    }

    /// Release the heartbeat exclusion now. Recheck before firing because
    /// another computer may still have a change for the same bot. A finish
    /// that crosses an outstanding check must also get a fresh round.
    pub(crate) fn bot_edit_finished(&self, bot: &str) {
        self.inner.checked.send_modify(|checked| {
            if checked.as_mut().is_none_or(|held| held.remove(bot)) {
                self.inner.edit_finished.notify_one();
            }
        });
    }

    /// Whether the person is at one of their computers, for those that wait for them.
    pub fn use_person(&self, person: watch::Receiver<Presence>) {
        let _ = self.inner.person.set(person);
    }

    pub(crate) fn person(&self) -> Option<watch::Receiver<Presence>> {
        self.inner.person.get().cloned()
    }

    /// Told after each change to them.
    pub fn changes(&self) -> watch::Receiver<u64> {
        self.places().database.changes()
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
        let started = Instant::now();
        let mut changes = self.changes();
        let mut ordinary = Pace::new(started);
        let mut scheduled = Pace::new(started);
        let mut watching = None;
        let mut bot_watches = None;
        // Keep polling the original question across file changes and
        // ordinary wake-ups. No firing lock is held while a peer answers.
        let mut checking: Option<futures_util::future::BoxFuture<'_, Option<HashSet<String>>>> = None;
        let mut files = FileSet::new(WatchHub::default());
        let places = self.places();
        files.set_targets(["previous", "keeper-rollback"].map(|mark| places.run.join(mark)).into(), vec![(places.bots.clone(), false)]);
        let mut said = String::new();
        // Whether all older files were taken in.
        let mut all_in = true;
        // Whether the next round is the first since this computer started or woke. (What came due as
        // it slept goes as it wakes: the time asleep isn't in the wait below.)
        let mut first = true;
        let mut resumes = kuvo_os::power::watch_resumes();
        loop {
            changes.borrow_and_update();
            let wakes = self.clone();
            let upcoming = tokio::task::spawn_blocking(move || wakes.upcoming()).await;
            let now = fire::now();
            let mut check_bots = false;
            let delay = match upcoming {
                Ok(Ok((sessions, jobs, whole))) => {
                    said.clear();
                    all_in = whole;
                    let next = |pace: &Pace, due: Due| match *self.inner.taken.borrow() {
                        Taken::Yes => pace.delay(due.at, now, due.watches),
                        _ => pace.delay(due.at, now, false).map(|delay| delay.max(TRIAL.saturating_sub(started.elapsed()))),
                    };
                    let regular = next(&ordinary, sessions);
                    let bot = if checking.is_none() { next(&scheduled, jobs) } else { None };
                    check_bots = bot.is_some_and(|at| regular.is_none_or(|other| at < other));
                    regular.into_iter().chain(bot).chain((!whole).then_some(ROUND)).min()
                }
                Ok(Err(error)) => {
                    let error = error.to_string();
                    if error != said {
                        eprintln!("Kuvo could not read the wake-ups: {error}");
                        said = error;
                    }
                    Some(SOON)
                }
                Err(_) => Some(SOON),
            };
            tokio::select! {
                _ = stopping.changed() => break,
                _ = changes.changed() => {},
                _ = files.changed() => {},
                _ = self.inner.edit_finished.notified(), if checking.is_none() => {
                    scheduled.soon = Some(Instant::now());
                }
                Ok(()) = resumes.changed() => {
                    first = true;
                    checking = None;
                }
                answer = async { match &mut checking {
                    Some(check) => check.await,
                    None => std::future::pending().await,
                }} => {
                    checking = None;
                    self.inner.checked.send_replace(answer.clone());
                    let now = fire::now();
                    scheduled.ran(Instant::now(), now);
                    if let Some(held) = answer && self.inner.taken.borrow().goes(started.elapsed()) {
                        first = false;
                        if !self.round(now, &env, &mut bot_watches, Some(held)).await {
                            scheduled.held_up(Instant::now());
                        }
                    } else {
                        scheduled.held_up(Instant::now());
                    }
                }
                () = async { match delay { Some(delay) => timer_fires::sleep(Timer::WakesDue, delay).await, None => std::future::pending().await } } => {
                    if !said.is_empty() || !self.inner.taken.borrow().goes(started.elapsed()) {
                        continue;
                    }
                    if !all_in {
                        let wakes = self.clone();
                        let _ = tokio::task::spawn_blocking(move || wakes.take_carried()).await;
                    }
                    if check_bots {
                        self.inner.checked.send_replace(None);
                        checking = Some(Box::pin(bots.scheduled_deletes(first)));
                    } else {
                        let now = fire::now();
                        ordinary.ran(Instant::now(), now);
                        if !self.round(now, &env, &mut watching, None).await {
                            ordinary.held_up(Instant::now());
                        }
                    }
                }
            }
            if *stopping.borrow() { break; }
        }
        for task in [watching, bot_watches].into_iter().flatten() { task.abort(); }
    }

    /// A bot waiting for a remote edit must not hide the next ordinary
    /// conversation's deadline. Read both from the same local snapshot.
    fn upcoming(&self) -> Result<(Due, Due, bool), sqlite::Error> {
        let taken = *self.inner.taken.borrow();
        if !matches!(taken, Taken::Yes) {
            self.inner.taken.send_replace(taken.go_on(&self.places().home)?);
        }
        let whole = self.take_carried()?;
        let places = self.places();
        let active = places.active()?;
        let bot_sessions = places.bot_sessions();
        places.database.read(|tables| {
            let (mut ordinary, mut bots) = (Due::default(), Due::default());
            for (place, session) in active {
                let due = if place.session.is_none() || bot_sessions.contains_key(&session) { &mut bots } else { &mut ordinary };
                if let Some(at) = tables.next_due(&place.id)? {
                    let at = at.max(place.retry.map_or(0, |retry| retry.0));
                    due.at = Some(due.at.map_or(at, |old| old.min(at)));
                }
                due.watches |= tables.count(&place.id)?.1 > 0;
            }
            Ok((ordinary, bots, whole))
        })
    }

    /// False where something couldn't be read or saved (`fire::Round::wakes`).
    async fn round(
        &self,
        now: i64,
        env: &kuvo_os::platform::Environment,
        watching: &mut Option<JoinHandle<()>>,
        checked: Option<HashSet<String>>,
    ) -> bool {
        let Some(engine) = self.inner.engine.agents_wake_engine() else {
            return true;
        };
        let places = self.places();
        let jobs = if checked.is_some() { fire::Jobs::Bots } else { fire::Jobs::Conversations };
        let held: BTreeSet<_> = checked.unwrap_or_default().into_iter().collect();
        let whole = fire::Round { places, turn: &self.inner.turn, reach: &engine, now, jobs, held: held.clone() }.wakes().await;
        if !matches!(*self.inner.taken.borrow(), Taken::Yes) || watching.as_ref().is_some_and(|task| !task.is_finished()) {
            return whole;
        }
        let (wakes, env) = (self.clone(), env.clone());
        *watching = Some(tokio::spawn(async move {
            fire::Round { places: wakes.places(), turn: &wakes.inner.turn, reach: &engine, now, jobs, held }.watches(&env).await;
        }));
        whole
    }
}

#[derive(Default)]
struct Due {
    at: Option<i64>,
    watches: bool,
}

/// When the resident's next round is due: at the soonest wake-up's time (one overdue goes at
/// once, unless it was already due at the last round, when it couldn't go: then a minute after
/// it, or `SOON` where that round couldn't read or save something), and while there are watches, a
/// minute after the last round, or after the resident started.
struct Pace {
    started: Instant,
    /// The last round: when, by the clock here and in seconds since 1970.
    last: Option<(Instant, i64)>,
    /// When what the last round couldn't settle is tried again.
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

    /// The round that ended `at` couldn't read or save something.
    fn held_up(&mut self, at: Instant) {
        self.soon = Some(at + SOON);
    }

    fn delay(&self, due: Option<i64>, now: i64, has_watches: bool) -> Option<Duration> {
        let since = self.last.map_or(self.started, |last| last.0);
        let retry = ROUND.saturating_sub(since.elapsed());
        let wake = due.map(|due| {
            if due > now {
                Duration::from_secs((due - now) as u64)
            } else if self.last.is_some_and(|last| due <= last.1) {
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
    use kuvo_store::wakes::{Contents, Place, Watch};

    const NOW: i64 = 1_800_000_000;

    /// While the update is on trial, looking again at files that couldn't be read sends nothing early.
    #[test]
    fn on_trial_what_is_due_waits() {
        let home = tempfile::tempdir().unwrap();
        let tried = Taken::Tried(from_files::take_in(home.path(), NOW).unwrap());
        assert_eq!([Taken::No.goes(TRIAL), tried.goes(ROUND), tried.goes(TRIAL), Taken::Yes.goes(Duration::ZERO)], [false, false, true, true]);
    }

    /// What can't be read yet isn't none: not in how many wait, nor for a conversation while its bot
    /// can't be told.
    #[test]
    fn what_cant_be_read_isnt_said_to_be_none() {
        let home = tempfile::tempdir().unwrap();
        let _taken = from_files::take_in(home.path(), NOW).unwrap();
        let (places, mut scheduled) = (Places::of(home.path()), Scheduled::new(home.path()));
        let unread = |ids: &str| places.database.write(|tables| tables.put_state("unread", ids)).unwrap();
        assert_eq!((scheduled.count(), places.place_of("ses_a").unwrap()), (Some(0), None));
        unread(r#"["ses_b"]"#);
        assert_eq!((scheduled.count(), places.place_of("ses_a").unwrap(), places.place_of("ses_b").is_err()), (None, None, true));
        unread(r#"["bots/"]"#);
        assert!(places.place_of("ses_a").is_err());
        // One that has its own is no bot's.
        let own = Place { id: "ses_a".into(), session: Some("ses_a".into()), ..Place::default() };
        places.database.write(|tables| tables.put_place(&own)).unwrap();
        assert_eq!(places.place_of("ses_a").unwrap(), Some(own));
        // A bot whose conversation can't be read can be anyone's.
        unread("[]");
        std::fs::create_dir_all(places.bots.join("bot_a/session")).unwrap();
        assert_eq!((places.place_of("ses_a").is_ok(), places.place_of("ses_c").is_err()), (true, true));
    }

    /// Quit Kuvo says what waits here: each wake-up and watch of a bot or conversation that isn't held.
    #[tokio::test]
    async fn scheduled_counts_what_waits_here_and_says_when_it_changes() {
        let home = tempfile::tempdir().unwrap();
        let places = Places::of(home.path());
        let mut scheduled = Scheduled::new(home.path());
        assert_eq!(scheduled.count(), None, "the files of the version before aren't read yet");
        let _taken = from_files::take_in(home.path(), 0).unwrap();
        let kept = |id: &str, session: Option<&str>| {
            let wake = changes::new_wake(&jiff::tz::TimeZone::UTC, "Wk1".into(), now() + 600, None, None, "Go").unwrap();
            let watch = Watch {
                letters: "Wt1".into(), every: "5m".into(), check: "date".into(), note: "Go".into(), summary: None, next: NOW, reading: Default::default(),
            };
            let place = Place { id: id.into(), session: session.map(Into::into), ..Place::default() };
            places.database.write(|tables| tables.put_all(&Contents { place, wakes: vec![wake], watches: vec![watch], sent: vec![], undo: vec![] })).unwrap();
        };
        std::fs::create_dir_all(home.path().join("bots/bot_scout")).unwrap();
        std::fs::write(home.path().join("bots/bot_scout/session"), "ses_scout").unwrap();
        kept("bot_scout", None);
        kept("ses_own", Some("ses_own"));
        kept("bot_gone", None);
        assert_eq!(scheduled.count(), Some(4), "a bot that's gone waits for nothing");
        kuvo_store::wakes::hold_archived(home.path(), "ses_own", true).unwrap();
        tokio::time::timeout(Duration::from_secs(5), scheduled.changed()).await.unwrap();
        assert_eq!(scheduled.count(), Some(2));
        kept("ses_scout", Some("ses_scout"));
        let held = HashSet::from(["bot_scout".to_owned()]);
        let overdue = now() + 1200;
        assert_eq!(places.runnable(None, overdue).unwrap(), None);
        assert_eq!(places.runnable(Some(&held), overdue).unwrap(), None);
        assert!(places.runnable(Some(&HashSet::new()), overdue).unwrap().is_some());
        kuvo_store::wakes::hold_archived(home.path(), "ses_scout", true).unwrap();
        places.database.write(|tables| tables.remove_wake("bot_scout", "Wk1")).unwrap();
        tokio::time::timeout(Duration::from_secs(5), scheduled.changed()).await.unwrap();
        assert_eq!(scheduled.count(), Some(1));
    }

    #[test]
    fn a_check_of_due_bots_preserves_the_next_broker_deadline() {
        let home = tempfile::tempdir().unwrap();
        let places = Places::of(home.path());
        let _taken = from_files::take_in(home.path(), 0).unwrap();
        let at = now() + 120;
        for (id, due) in [("bot_busy", at), ("bot_later", at + 600)] {
            let folder = places.bots.join(id);
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("session"), format!("ses_{id}")).unwrap();
            let wake = changes::new_wake(&jiff::tz::TimeZone::UTC, "Wk1".into(), due, None, None, "Go").unwrap();
            let place = Place { id: id.into(), ..Place::default() };
            places.database.write(|tables| tables.put_all(&Contents {
                place, wakes: vec![wake], watches: vec![], sent: vec![], undo: vec![],
            })).unwrap();
        }
        assert_eq!(places.runnable(None, at).unwrap(), Some(at + 600));
        let later = changes::new_wake(&jiff::tz::TimeZone::UTC, "Wk2".into(), at + 300, None, None, "Again").unwrap();
        places.database.write(|tables| tables.put_wake("bot_busy", &later)).unwrap();
        assert_eq!(places.runnable(None, at).unwrap(), Some(at + 300));
        let held = HashSet::from(["bot_busy".into()]);
        assert_eq!(places.runnable(Some(&held), at).unwrap(), Some(at + 300));
        assert_eq!(places.runnable(Some(&HashSet::new()), at).unwrap(), Some(at));
    }

    #[test]
    fn a_box_just_started_checks_its_watches_a_minute_on() {
        let pace = Pace::new(Instant::now());
        let delay = pace.delay(None, NOW, true).expect("watches are checked");
        assert!(delay > Duration::from_secs(55), "checked after {delay:?}");
        // (A wake-up later than that doesn't bring them forward.)
        let later = pace.delay(Some(NOW + 7_200), NOW, true).unwrap();
        assert!(later > Duration::from_secs(55), "checked after {later:?}");
    }

    #[test]
    fn a_wake_up_overdue_at_start_goes_at_once_with_the_watches() {
        let pace = Pace::new(Instant::now());
        assert_eq!(
            pace.delay(Some(NOW - 10), NOW, true),
            Some(Duration::ZERO)
        );
        assert_eq!(
            pace.delay(Some(NOW - 10), NOW, false),
            Some(Duration::ZERO)
        );
    }

    #[test]
    fn a_wake_up_is_waited_for_and_nothing_waits_for_nothing() {
        let pace = Pace::new(Instant::now());
        assert_eq!(
            pace.delay(Some(NOW + 30), NOW, false),
            Some(Duration::from_secs(30))
        );
        assert_eq!(
            pace.delay(Some(NOW + 30), NOW, true),
            Some(Duration::from_secs(30))
        );
        assert_eq!(pace.delay(None, NOW, false), None);
    }

    #[test]
    fn one_that_couldnt_go_tries_a_minute_after_its_round_and_a_new_one_goes_at_once() {
        let mut pace = Pace::new(Instant::now());
        pace.ran(Instant::now(), NOW);
        let again = pace.delay(Some(NOW - 5), NOW + 1, false).unwrap();
        assert!(
            again > Duration::from_secs(55),
            "tried again after {again:?}"
        );
        assert_eq!(
            pace.delay(Some(NOW + 1), NOW + 1, false),
            Some(Duration::ZERO)
        );
        // Where something couldn't be read or saved, it's tried again within seconds, not at once.
        pace.held_up(Instant::now());
        let soon = pace.delay(Some(NOW - 5), NOW + 3, true).unwrap();
        assert!(soon <= SOON && soon > SOON - Duration::from_secs(1), "{soon:?}");
        pace.ran(Instant::now(), NOW + 8);
        assert!(pace.delay(Some(NOW - 5), NOW + 9, false).unwrap() > SOON);
        pace.ran(Instant::now(), NOW);
        let watches = pace.delay(None, NOW + 1, true).unwrap();
        assert!(
            watches > Duration::from_secs(55),
            "checked again after {watches:?}"
        );
    }
}
