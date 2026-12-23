//! Whether the box that runs is well. One that hangs is still a running process, so the keeper listens to
//! it, and starts it again once it has shown no sign of life for too long.
//!
//! A box is starting, answering or silent. Each step of its start and each answer, however late and
//! whatever it says, is a sign of life. Silent is one that gave none for as long as what it's at may take
//! (`Hearing::may_take`). Only time the computer was awake and the box could run counts.
//!
//! Whatever ends a box has to know first that another can start: its files can be written, and it hasn't
//! been started again too often. All starts after an end that nobody asked for count under that one limit.
use std::{
    future::Future,
    io,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use kuvo_store::{files, home::Home, moving, starting::{MOVING_MS, STEP_MS}};
use tokio::task::JoinHandle;

use crate::{
    lease,
    readiness::{self, Start},
    worker::Worker,
};

/// How often a box that answers is asked.
const EVERY_MS: i64 = 30_000;
/// How long a box may give no answer, or not say how far its start is.
const SILENT_MS: i64 = 120_000;
/// How long before it would be silent it's asked once more, beside the request that still waits.
const AGAIN_MS: i64 = 60_000;
/// The most that counts between two looks: a keeper that stood still itself heard nothing meanwhile.
const LOOK_MS: i64 = 30_000;
/// How often it's started again: past this, starting it again doesn't help.
const AT_MOST: usize = 3;
const WITHIN_MS: i64 = 60 * 60 * 1000;
/// How long the person who asks for a restart waits for a box that's only slow.
const ANSWERS_WITHIN: Duration = Duration::from_secs(30);
/// What a box that starts needs to write its own files.
const ROOM: usize = 1024 * 1024;
/// How long a silent one has to stop when asked.
#[cfg(unix)]
const STOPS_WITHIN: Duration = Duration::from_secs(10);

/// What a look at a box finds.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Signs {
    start: Start,
    /// It says it's bringing data over.
    moving: bool,
    /// Someone stopped its process where it stands: that's no hang.
    paused: bool,
}

/// What was heard of one box so far.
#[derive(Default)]
struct Hearing {
    /// It answered since it started, or says it takes requests.
    answers: bool,
    /// How long it gave no sign of life.
    quiet: i64,
    looked: Option<i64>,
    last: Option<Signs>,
}

impl Hearing {
    /// How long what it's at may take without a sign of life.
    fn may_take(&self, signs: &Signs) -> i64 {
        match signs.start {
            _ if signs.moving => MOVING_MS,
            _ if self.answers => SILENT_MS,
            Start::At { .. } => STEP_MS,
            Start::Over | Start::Unsaid => SILENT_MS,
        }
    }

    /// Takes in one look, at `now`: true once it's been silent too long. `answered`: an answer came since
    /// the last look; `slept`: the computer did.
    fn silent(&mut self, now: i64, answered: bool, slept: bool, signs: Signs) -> bool {
        self.answers |= answered || signs.start == Start::Over;
        let since = now - self.looked.replace(now).unwrap_or(now);
        if answered || slept || signs.paused || self.last.as_ref() != Some(&signs) {
            self.quiet = 0;
        } else {
            self.quiet += since.clamp(0, LOOK_MS);
        }
        let silent = self.quiet >= self.may_take(&signs);
        self.last = Some(signs);
        silent
    }

    /// Whether it will be soon.
    fn soon(&self) -> bool {
        self.last.as_ref().is_some_and(|signs| self.quiet + AGAIN_MS >= self.may_take(signs))
    }
}

/// A box as it's listened to.
trait Heard: Send + 'static {
    fn now(&self) -> Option<i64>;
    /// None: there's nothing to go by just now.
    fn signs(&self) -> Option<Signs>;
    /// Whether anything came back. It waits for as long as the box takes.
    fn answers(&self) -> impl Future<Output = bool> + Send + 'static;
}

struct Resident {
    client: reqwest::Client,
    home: Home,
    pid: u32,
}

impl Heard for Resident {
    fn now(&self) -> Option<i64> {
        lease::clock(&self.home).ok()
    }

    fn signs(&self) -> Option<Signs> {
        let run = self.home.run();
        Some(Signs {
            start: readiness::start(&run, self.pid).ok()?,
            moving: moving::since(&run, self.pid).is_some(),
            paused: kuvo_os::process::paused(self.pid).unwrap_or(false),
        })
    }

    fn answers(&self) -> impl Future<Output = bool> + Send + 'static {
        let (client, run, pid) = (self.client.clone(), self.home.run(), self.pid);
        async move { readiness::answers(&client, &run, pid).await.ok().flatten() == Some(true) }
    }
}

/// Listens to one box until it falls silent.
pub(crate) struct Listening {
    task: Option<JoinHandle<()>>,
    silent: bool,
}

impl Drop for Listening {
    fn drop(&mut self) {
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

impl Listening {
    pub(crate) fn nowhere() -> Self {
        Self { task: None, silent: false }
    }

    pub(crate) fn to(home: &Home, pid: u32) -> io::Result<Self> {
        // (The hearing says when it was too long, not the request.)
        let client = readiness::client(Duration::from_millis(MOVING_MS as u64))?;
        let heard = Resident { client, home: home.clone(), pid };
        Ok(Self { task: Some(tokio::spawn(until_silent(heard))), silent: false })
    }

    /// Ends once the box is silent; never where there's none, or it was said already.
    pub(crate) async fn falls_silent(&mut self) {
        match &mut self.task {
            Some(task) => {
                // (A task that broke off says nothing about the box.)
                self.silent = task.await.is_ok();
                self.task = None;
            }
            None => std::future::pending().await,
        }
    }

    pub(crate) fn silent(&self) -> bool {
        self.silent
    }
}

/// One request at a time, kept waiting: a late answer is an answer. That one alone may be what's stuck, so
/// before the box counts as silent another, on a connection of its own, has had a minute too.
async fn until_silent(heard: impl Heard) {
    let mut hearing = Hearing::default();
    let mut asking = tokio::task::JoinSet::new();
    let mut again = tokio::task::JoinSet::new();
    let mut next = i64::MIN;
    let mut looked: Option<(i64, SystemTime)> = None;
    loop {
        tokio::time::sleep(lease::pulse()).await;
        let (Some(now), Some(signs)) = (heard.now(), heard.signs()) else { continue };
        let slept = looked
            .replace((now, SystemTime::now()))
            .is_some_and(|(before, at)| slept(now - before, at.elapsed().unwrap_or_default()));
        let answered = [&mut asking, &mut again].into_iter().filter_map(|request| request.try_join_next()).filter(|answer| matches!(answer, Ok(true))).count() > 0;
        if answered {
            asking = tokio::task::JoinSet::new();
            next = now + EVERY_MS;
        }
        // (Whether it still starts is seen by its steps. Nothing is asked of it for the time between two
        // requests either: that isn't silence.)
        let resting = asking.is_empty() && now < next;
        if hearing.silent(now, answered || resting, slept, signs) {
            return;
        }
        if asking.is_empty() && now >= next {
            asking.spawn(heard.answers());
        }
        if !hearing.soon() {
            again = tokio::task::JoinSet::new();
        } else if again.is_empty() {
            again.spawn(heard.answers());
        }
    }
}

/// Watches the resident that a shell keeper or Kuvo Helper runs, from the updater beside it: both start
/// one that ended again, and neither sees one that hangs. This only ends it. It never returns.
pub(crate) async fn watch_shell_kept(home: &Home) {
    #[cfg(unix)]
    {
        let mut restarts = Restarts::open(&home.run());
        let mut watched = None;
        // The one before, where nobody asked for its end.
        let mut before = None;
        let mut listening = Listening::nowhere();
        loop {
            tokio::select! {
                () = tokio::time::sleep(lease::PULSE) => {},
                () = listening.falls_silent() => {},
            }
            // (One keeper judges a home, and a release on trial is judged by its trial.)
            let run = home.run();
            let elsewhere = home.root().join(crate::SELECTOR).exists()
                || home.root().join("backup/restoring").exists()
                || ["previous", "off", "paused"].iter().any(|mark| run.join(mark).exists());
            let pid = if elsewhere { None } else { readiness::resident(home).ok().flatten() };
            if elsewhere {
                before = None;
            }
            if pid != watched {
                watched = pid;
                if let Some(pid) = pid
                    && before.replace(pid).is_some_and(|before| before != pid)
                {
                    restarts.started(kuvo_store::now_ms());
                }
                listening = pid.and_then(|pid| Listening::to(home, pid).ok()).unwrap_or_else(Listening::nowhere);
                continue;
            }
            let Some(pid) = pid.filter(|_| listening.silent()) else { continue };
            match restarts.may_end(kuvo_store::now_ms()) {
                Ok(()) => {
                    eprintln!("{ENDED}");
                    match make_way(home, pid).await {
                        // (The start after this one is counted already.)
                        Ok(_) => before = None,
                        Err(error) => eprintln!("Stopping Kuvo, which doesn't answer: {error}"),
                    }
                }
                Err(stays) => eprintln!("{stays}"),
            }
            // (Where it's still there, it's listened to from the beginning.)
            listening = Listening::to(home, pid).unwrap_or_else(|_| Listening::nowhere());
        }
    }
    #[cfg(not(unix))]
    {
        let _ = home;
        std::future::pending::<()>().await;
    }
}

pub(crate) const ENDED: &str = "Kuvo gives no sign of life: starting it again.";

/// What came of Restart Kuvo.
#[derive(Debug)]
pub enum Restarted {
    Done,
    /// There was nothing to end: none runs, it answers, or it's still starting.
    Nothing,
    /// It's bringing data over, and goes on with that.
    Moving,
    /// It's left as it is: the next one couldn't write its files.
    NoRoom(io::Error),
}

/// Whether the resident says it's bringing data over, and hasn't for longer than that may take.
pub fn bringing_data_over(home: &Home) -> bool {
    readiness::resident(home)
        .ok()
        .flatten()
        .is_some_and(|pid| moving::since(&home.run(), pid).is_some_and(|at| kuvo_store::now_ms() - at < MOVING_MS) && matches!(kuvo_os::process::ProcessIdentity::read(pid), Ok(Some(_))))
}

/// Restart Kuvo, asked for by the person in front of a computer whose Kuvo stays silent: ends the
/// resident, which its keeper then starts again. One that answers after all, is still starting, or
/// whose release is being changed, is left alone.
pub async fn restart(home: &Home) -> io::Result<Restarted> {
    if crate::updater::switching(home) || home.root().join("backup/restoring").exists() {
        return Ok(Restarted::Nothing);
    }
    let Some(pid) = readiness::resident(home)? else { return Ok(Restarted::Nothing) };
    let (run, now) = (home.run(), kuvo_store::now_ms());
    // (One whose record names no server that can be asked is silent too: the person says so.)
    let begun = match readiness::start(&run, pid)? {
        Start::Over => None,
        Start::At { reached, .. } => Some((reached, STEP_MS)),
        Start::Unsaid => readiness::started_at(&run, pid)?.map(|at| (at, SILENT_MS)),
    };
    // (One that brings data over may well answer, and one that doesn't isn't waited for.)
    let moving = bringing_data_over(home);
    if !moving && begun.is_some_and(|(at, may_take)| now - at < may_take) {
        return Ok(Restarted::Nothing);
    }
    let within = if moving { ANSWERS_WITHIN / 10 } else { ANSWERS_WITHIN };
    if readiness::answers(&readiness::client(within)?, &run, pid).await? == Some(true) {
        return Ok(Restarted::Nothing);
    }
    if moving {
        return Ok(Restarted::Moving);
    }
    if let Err(error) = takes_files(&run) {
        return Ok(Restarted::NoRoom(error));
    }
    // (It may have begun to while it was waited for.)
    if bringing_data_over(home) {
        return Ok(Restarted::Moving);
    }
    Ok(if make_way(home, pid).await? { Restarted::Done } else { Restarted::Nothing })
}

/// Ends the resident that's this process for the next one, which its keeper starts and which takes up
/// its coding agents. False where it isn't there any more.
async fn make_way(home: &Home, pid: u32) -> io::Result<bool> {
    // (The native keeper's own way, on every system: its record names the resident.)
    if home.root().join(crate::SELECTOR).exists() {
        let recorded = Worker::adopt(home.root(), &home.run().join("keeper-resident.json"))?;
        let Some(resident) = recorded.filter(|resident| resident.identity().pid == pid) else { return Ok(false) };
        resident.stop(&home.run(), true).await?;
        return Ok(true);
    }
    #[cfg(unix)]
    {
        let home = home.clone();
        tokio::task::spawn_blocking(move || crate::shell_kept::make_way(&home, pid, STOPS_WITHIN)).await.map_err(io::Error::other)?
    }
    #[cfg(not(unix))]
    Ok(false)
}

/// Whether more time went by than this computer was awake for.
fn slept(awake_ms: i64, passed: Duration) -> bool {
    passed.as_millis() as i64 - awake_ms > 5_000
}

/// Whether a box that starts now could write its files.
pub(crate) fn takes_files(run: &Path) -> io::Result<()> {
    let draft = run.join("keeper-room");
    let written = files::write_atomic(&draft, &vec![b' '; ROOM]);
    let gone = files::remove_file_synced(&draft);
    written.and(gone)
}

/// Why a silent box is left as it is.
#[derive(Debug)]
pub(crate) enum Stays {
    TooOften,
    NoRoom(io::Error),
}

impl std::fmt::Display for Stays {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Stays::TooOften => write!(f, "Kuvo gives no sign of life. It was started again {AT_MOST} times within an hour, so it's left as it is: use Restart Kuvo in the app, or restart this computer."),
            Stays::NoRoom(error) => write!(f, "Kuvo gives no sign of life. It's left as it is, as the next one couldn't write its files ({error}): make room on this computer's disk."),
        }
    }
}

/// When boxes were started again, after an end that nobody asked for. It's kept in a file for the
/// keeper after this one; where that can't be written, this one still knows.
pub(crate) struct Restarts {
    run: PathBuf,
    file: PathBuf,
    at: Vec<i64>,
}

impl Restarts {
    pub(crate) fn open(run: &Path) -> Self {
        let file = run.join("keeper-restarts.json");
        let at = files::read_state::<Vec<i64>>(&file).ok().flatten().unwrap_or_default();
        Self { run: run.to_owned(), file, at }
    }

    /// Whether a silent box may end now for another to start, which is counted here: only where that one
    /// can write its files, and not too often.
    pub(crate) fn may_end(&mut self, now: i64) -> Result<(), Stays> {
        self.at.retain(|at| (0..WITHIN_MS).contains(&(now - at)));
        if self.at.len() >= AT_MOST {
            return Err(Stays::TooOften);
        }
        takes_files(&self.run).map_err(Stays::NoRoom)?;
        self.at.push(now);
        self.write().map_err(|error| {
            self.at.pop();
            Stays::NoRoom(error)
        })
    }

    /// One was started after the last had ended by itself.
    pub(crate) fn started(&mut self, now: i64) {
        self.at.retain(|at| (0..WITHIN_MS).contains(&(now - at)));
        self.at.push(now);
        if let Err(error) = self.write() {
            eprintln!("Noting that Kuvo was started again: {error}");
        }
    }

    fn write(&self) -> io::Result<()> {
        files::write_secret(&self.file, &serde_json::to_vec(&self.at)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex, atomic::{AtomicU32, Ordering}};

    /// A box as a test has it, on tokio's made-up time.
    #[derive(Clone)]
    struct Told {
        begun: tokio::time::Instant,
        /// How long each answer takes; none: it never comes.
        takes: Arc<Mutex<Option<Duration>>>,
        signs: Arc<Mutex<Signs>>,
        asked: Arc<AtomicU32>,
        /// Whether this request, by its number, is never answered.
        stuck: fn(u32) -> bool,
    }

    impl Told {
        fn new(start: Start, takes: Option<u64>) -> Self {
            Self {
                begun: tokio::time::Instant::now(),
                takes: Arc::new(Mutex::new(takes.map(Duration::from_secs))),
                signs: Arc::new(Mutex::new(Signs { start, moving: false, paused: false })),
                asked: Arc::default(),
                stuck: |_| false,
            }
        }

        /// Whether it's called silent within so many seconds, and after how many.
        async fn silent_within(&self, seconds: u64) -> Option<u64> {
            let from = self.begun.elapsed();
            tokio::time::timeout(Duration::from_secs(seconds), until_silent(self.clone())).await.ok()?;
            Some((self.begun.elapsed() - from).as_secs())
        }
    }

    impl Heard for Told {
        fn now(&self) -> Option<i64> {
            Some(self.begun.elapsed().as_millis() as i64)
        }

        fn signs(&self) -> Option<Signs> {
            Some(self.signs.lock().unwrap().clone())
        }

        fn answers(&self) -> impl Future<Output = bool> + Send + 'static {
            let nth = self.asked.fetch_add(1, Ordering::Relaxed);
            let takes = self.takes.lock().unwrap().filter(|_| !(self.stuck)(nth));
            async move {
                match takes {
                    Some(takes) => tokio::time::sleep(takes).await,
                    None => std::future::pending().await,
                }
                true
            }
        }
    }

    fn at(step: &str) -> Start {
        Start::At { reached: 0, step: step.into() }
    }

    #[tokio::test(start_paused = true)]
    async fn a_box_that_answers_late_is_never_silent() {
        for takes in [0, 25, 100] {
            let busy = Told::new(Start::Over, Some(takes));
            assert_eq!(busy.silent_within(600).await, None, "each answer takes {takes} s");
            assert!(busy.asked.load(Ordering::Relaxed) >= 4);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn one_that_gives_no_answer_is_silent_after_two_minutes() {
        let hung = Told::new(Start::Over, None);
        let after = hung.silent_within(600).await.expect("it's silent");
        assert!((120..=150).contains(&after), "{after}");
        assert_eq!(hung.asked.load(Ordering::Relaxed), 2, "one request was kept waiting, and one more was asked");

        // It hangs after it answered.
        let hangs = Told::new(Start::Over, Some(1));
        let then = hangs.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(300)).await;
            *then.takes.lock().unwrap() = None;
        });
        let after = hangs.silent_within(900).await.expect("it's silent");
        assert!((420..=460).contains(&after), "{after}");
    }

    #[tokio::test(start_paused = true)]
    async fn one_request_that_is_stuck_says_nothing_of_a_box_that_answers_others() {
        let mut stuck = Told::new(Start::Over, Some(1));
        stuck.stuck = |nth| nth == 0;
        assert_eq!(stuck.silent_within(3600).await, None);
        // Every second one is, time and again.
        stuck.stuck = |nth| nth % 2 == 0;
        assert_eq!(stuck.silent_within(3600).await, None);
    }

    /// On a real port: the first request is taken and never answered, and the next one is.
    #[tokio::test]
    async fn each_request_has_a_connection_of_its_own() {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let home = tempfile::tempdir().unwrap();
        let port = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let run = home.path().join("run");
        std::fs::create_dir_all(&run).unwrap();
        let pid = std::process::id();
        let record = serde_json::json!({"formatVersion":1,"pid":pid,"port":port.local_addr().unwrap().port(),"password":"none","kept":false,"startedAt":0,"generation":uuid::Uuid::new_v4()});
        std::fs::write(run.join("serve.json"), record.to_string()).unwrap();
        let box_ = Resident { client: readiness::client(Duration::from_secs(60)).unwrap(), home: Home::new(home.path().to_owned()).unwrap(), pid };
        let first = tokio::spawn(box_.answers());
        let (_held, _) = port.accept().await.unwrap();
        let answers = async {
            for _ in 0..2 {
                let (mut other, _) = port.accept().await.unwrap();
                let _ = other.read(&mut [0; 4096]).await.unwrap();
                other.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\n{}").await.unwrap();
                tokio::spawn(async move { let _ = other.read(&mut [0; 4096]).await; std::future::pending::<()>().await });
            }
        };
        let asked = async { (box_.answers().await, box_.answers().await) };
        let ((), others) = tokio::time::timeout(Duration::from_secs(20), async { tokio::join!(answers, asked) }).await.unwrap();
        assert_eq!(others, (true, true));
        assert!(!first.is_finished());
        first.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn a_start_is_silent_once_it_stays_at_one_step() {
        let stuck = Told::new(at("Opening the setup and link"), None);
        let after = stuck.silent_within(3600).await.expect("it's silent");
        assert!((180..=195).contains(&after), "{after}");

        // One that moves on has its whole time at each step.
        let slow = Told::new(at("0"), None);
        let steps = slow.clone();
        let moves = tokio::spawn(async move {
            for step in 1..=10 {
                tokio::time::sleep(Duration::from_secs(150)).await;
                steps.signs.lock().unwrap().start = at(&step.to_string());
            }
        });
        assert_eq!(slow.silent_within(1500).await, None);
        moves.abort();

        // One that says nothing of its start has no longer than one that runs.
        let mute = Told::new(Start::Unsaid, None);
        let after = mute.silent_within(3600).await.expect("it's silent");
        assert!((120..=135).contains(&after), "{after}");

        // One that brings data over has far longer, and not forever.
        for start in [at("Tidying saved projects"), Start::Over] {
            let moves = Told::new(start, None);
            moves.signs.lock().unwrap().moving = true;
            let after = moves.silent_within(3600).await.expect("it's silent");
            assert!((1800..=1815).contains(&after), "{after}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn one_that_was_stopped_where_it_stands_isnt_silent() {
        let debugged = Told::new(Start::Over, None);
        debugged.signs.lock().unwrap().paused = true;
        assert_eq!(debugged.silent_within(3600).await, None);
        debugged.signs.lock().unwrap().paused = false;
        assert!(debugged.silent_within(200).await.is_some());
    }

    #[test]
    fn only_time_it_could_have_answered_in_counts() {
        let signs = || Signs { start: Start::Over, moving: false, paused: false };
        let mut hearing = Hearing::default();
        assert!(!hearing.silent(0, false, false, signs()));
        assert!(!hearing.silent(3_600_000, false, false, signs()), "the keeper itself stood still");
        assert!(!hearing.silent(3_660_000, false, false, signs()));
        assert!(!hearing.silent(3_690_000, false, true, signs()), "the computer slept");
        assert!((1..=3).all(|n| !hearing.silent(3_690_000 + n * 30_000, false, false, signs())));
        assert!(hearing.silent(3_810_000, false, false, signs()));
    }

    #[test]
    fn a_computer_that_slept_is_told_from_one_that_was_awake() {
        assert!(!slept(5_000, Duration::from_millis(5_020)));
        assert!(!slept(15_000, Duration::from_secs(15)));
        assert!(slept(5_000, Duration::from_secs(3_600)));
        assert!(!slept(5_000, Duration::ZERO), "its clock was set back");
    }

    #[test]
    fn a_box_is_started_again_three_times_an_hour_whoever_keeps_it() {
        let folder = tempfile::tempdir().unwrap();
        let mut restarts = Restarts::open(folder.path());
        assert!(restarts.may_end(1_000_000).is_ok());
        restarts.started(1_200_000);
        let mut next = Restarts::open(folder.path());
        assert!(next.may_end(1_400_000).is_ok());
        assert!(matches!(next.may_end(1_600_000), Err(Stays::TooOften)));
        assert!(next.may_end(1_000_000 + WITHIN_MS - 1).is_err());
        assert!(next.may_end(1_000_000 + WITHIN_MS).is_ok(), "the first is an hour ago");
        assert!(Restarts::open(folder.path()).may_end(1).is_ok(), "the clock was set back: they don't count");
        assert!(!folder.path().join("keeper-room").exists());
    }

    #[cfg(unix)]
    #[test]
    fn nothing_ends_where_the_next_one_couldnt_write_its_files() {
        use std::os::unix::fs::PermissionsExt as _;
        let folder = tempfile::tempdir().unwrap();
        let may = |mode| std::fs::set_permissions(folder.path(), std::fs::Permissions::from_mode(mode)).unwrap();
        let mut restarts = Restarts::open(folder.path());
        may(0o500);
        for now in 1..=5 {
            assert!(matches!(restarts.may_end(now), Err(Stays::NoRoom(_))));
        }
        may(0o700);
        assert!(restarts.may_end(6).is_ok(), "those weren't counted");
        assert_eq!(restarts.at, [6]);
    }
}
