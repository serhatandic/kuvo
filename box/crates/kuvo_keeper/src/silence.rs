//! Whether the box that runs goes on answering. One that hangs is still a running process, so the
//! keeper asks it now and then, and starts it again after two minutes without any answer.
//!
//! Only silence counts, never a wrong answer: whatever comes back, the box is at work. It counts from
//! the first answer of this start (a start may take its time), only while the computer is awake, and
//! begins again when it wakes.
use std::{
    io,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use kuvo_store::{files, home::Home};
use tokio::task::JoinHandle;

use crate::{lease, readiness, worker::Worker};

/// How often a box that answers is asked. (One that didn't is asked again at the next pulse.)
const EVERY_MS: i64 = 30_000;
/// How long one answer may take: far longer than a busy box needs.
const WAITS: Duration = Duration::from_secs(10);
/// How long it's silent before it's started again, and how many requests went unanswered in it.
const SILENT_MS: i64 = 120_000;
const MISSES: u32 = 3;
/// How often it's started again for that: past this, starting it again doesn't help.
const AT_MOST: usize = 3;
const WITHIN_MS: i64 = 60 * 60 * 1000;
/// How long a silent one has to stop when asked.
#[cfg(unix)]
const STOPS_WITHIN: Duration = Duration::from_secs(10);

/// What the requests so far say.
#[derive(Default)]
struct Silence {
    /// It answered since it started.
    answered: bool,
    /// When the first request it didn't answer was sent, and how many there were.
    since: Option<i64>,
    misses: u32,
}

impl Silence {
    fn begins_again(&mut self) {
        (self.since, self.misses) = (None, 0);
    }

    /// Takes in one request, sent at `asked` and settled at `now`: true once it's been silent too long.
    fn heard(&mut self, answered: bool, asked: i64, now: i64) -> bool {
        if answered {
            self.answered = true;
            self.begins_again();
            return false;
        }
        if !self.answered {
            return false;
        }
        self.misses += 1;
        let since = *self.since.get_or_insert(asked);
        self.misses >= MISSES && now - since >= SILENT_MS
    }
}

/// Asks one box until it falls silent.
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

    /// `answered`: it's known to have answered since it started.
    pub(crate) fn to(home: &Home, pid: u32, answered: bool) -> io::Result<Self> {
        let client = readiness::client(WAITS)?;
        let home = home.clone();
        Ok(Self { task: Some(tokio::spawn(until_silent(client, home, pid, answered))), silent: false })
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

async fn until_silent(client: reqwest::Client, home: Home, pid: u32, answered: bool) {
    let run = home.run();
    let mut silence = Silence { answered, ..Silence::default() };
    let mut next = i64::MIN;
    let mut looked: Option<(i64, SystemTime)> = None;
    loop {
        tokio::time::sleep(lease::PULSE).await;
        let Ok(asked) = lease::clock(&home) else { continue };
        if let Some((before, at)) = looked.replace((asked, SystemTime::now()))
            && slept(asked - before, at.elapsed().unwrap_or_default())
        {
            silence.begins_again();
        }
        if asked < next {
            continue;
        }
        // (A box whose record can't be read isn't one that's silent.)
        let Ok(Some(answers)) = readiness::answers(&client, &run, pid).await else { continue };
        let Ok(now) = lease::clock(&home) else { continue };
        if silence.heard(answers, asked, now) {
            return;
        }
        next = if answers { now + EVERY_MS } else { now };
    }
}

/// Watches the resident that a shell keeper or Kuvo Helper runs, from the updater beside it: both start
/// one that ended again, and neither sees one that hangs. This only ends it. It never returns.
pub(crate) async fn watch_shell_kept(home: &Home) {
    #[cfg(unix)]
    {
        let mut restarts = Restarts::open(&home.run());
        let mut watched = None;
        let mut listening = Listening::nowhere();
        loop {
            tokio::select! {
                () = tokio::time::sleep(lease::PULSE) => {},
                () = listening.falls_silent() => {},
            }
            // (One keeper judges a home, and a release on trial is judged by its trial.)
            let elsewhere = home.root().join(crate::SELECTOR).exists()
                || home.run().join("previous").exists()
                || home.root().join("backup/restoring").exists();
            let pid = if elsewhere { None } else { readiness::resident(home).ok().flatten() };
            if pid != watched {
                watched = pid;
                listening = pid.and_then(|pid| Listening::to(home, pid, false).ok()).unwrap_or_else(Listening::nowhere);
                continue;
            }
            let Some(pid) = pid.filter(|_| listening.silent()) else { continue };
            if restarts.one_more(kuvo_store::now_ms()) {
                eprintln!("Kuvo hasn't answered for two minutes: starting it again.");
                if let Err(error) = make_way(home, pid).await {
                    eprintln!("Stopping Kuvo, which doesn't answer: {error}");
                }
            }
            // (It's still there: it couldn't be stopped, or was started again often enough.)
            listening = Listening::to(home, pid, true).unwrap_or_else(|_| Listening::nowhere());
        }
    }
    #[cfg(not(unix))]
    {
        let _ = home;
        std::future::pending::<()>().await;
    }
}

/// Restart Kuvo, asked for by the person in front of a computer whose Kuvo stays silent: ends the
/// resident, which its keeper then starts again. One that answers after all, is still starting, or
/// whose release is being changed, is left alone. False where there was nothing to end.
pub async fn restart(home: &Home) -> io::Result<bool> {
    if crate::updater::switching(home) || home.root().join("backup/restoring").exists() {
        return Ok(false);
    }
    let Some(pid) = readiness::resident(home)? else { return Ok(false) };
    if readiness::starting(&home.run(), pid, kuvo_store::now_ms())? {
        return Ok(false);
    }
    // (One whose record names no server that can be asked is silent too: the person says so.)
    if readiness::answers(&readiness::client(WAITS)?, &home.run(), pid).await? == Some(true) {
        return Ok(false);
    }
    make_way(home, pid).await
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

/// When boxes were started again because they were silent. It's kept in a file for the keeper after
/// this one; where that can't be written, this one still knows.
pub(crate) struct Restarts {
    file: PathBuf,
    at: Vec<i64>,
}

impl Restarts {
    pub(crate) fn open(run: &Path) -> Self {
        let file = run.join("keeper-restarts.json");
        let at = files::read_state::<Vec<i64>>(&file).ok().flatten().unwrap_or_default();
        Self { file, at }
    }

    /// Notes one more, now, where one more may help: false where there were enough of them lately.
    pub(crate) fn one_more(&mut self, now: i64) -> bool {
        self.at.retain(|at| (0..WITHIN_MS).contains(&(now - at)));
        if self.at.len() >= AT_MOST {
            return false;
        }
        self.at.push(now);
        let written = serde_json::to_vec(&self.at).map_err(io::Error::from).and_then(|at| files::write_secret(&self.file, &at));
        if let Err(error) = written {
            eprintln!("Noting that Kuvo was started again: {error}");
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Requests every ten seconds from `from`, none answered: when it's called silent.
    fn silent_at(silence: &mut Silence, from: i64) -> Option<i64> {
        (0..30).map(|n| from + n * 10_000).find(|asked| silence.heard(false, *asked, asked + 10_000))
    }

    #[test]
    fn a_box_is_silent_after_two_minutes_without_an_answer() {
        let mut silence = Silence::default();
        assert!(!silence.heard(true, 0, 1));
        assert_eq!(silent_at(&mut silence, 30_000), Some(140_000), "two minutes from the first request it left");

        // One answer in between, and they begin again.
        let mut silence = Silence { answered: true, ..Silence::default() };
        for asked in (0..110_000).step_by(10_000) {
            assert!(!silence.heard(false, asked, asked + 10_000));
        }
        assert!(!silence.heard(true, 110_000, 119_000));
        assert_eq!(silent_at(&mut silence, 120_000), Some(230_000));

        // It never answered since it started: it's still starting.
        assert_eq!(silent_at(&mut Silence::default(), 0), None);

        // The keeper itself stood still between two requests: too few of them to say so.
        let mut silence = Silence { answered: true, ..Silence::default() };
        assert!(!silence.heard(false, 0, 10_000));
        assert!(!silence.heard(false, 500_000, 510_000));
        assert!(silence.heard(false, 510_000, 520_000));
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
        assert!(restarts.one_more(1_000_000));
        assert!(restarts.one_more(1_200_000));
        let mut next = Restarts::open(folder.path());
        assert!(next.one_more(1_400_000));
        assert!(!next.one_more(1_600_000));
        assert!(!next.one_more(1_000_000 + WITHIN_MS - 1));
        assert!(next.one_more(1_000_000 + WITHIN_MS), "the first is an hour ago");
        assert!(Restarts::open(folder.path()).one_more(1), "the clock was set back: they don't count");
    }
}
