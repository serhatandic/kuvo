//! The independent release updater, resident supervisor and installed-release selector.
//!
//! The keeper checks the installed channel, stages verified complete packs and
//! switches executable code. It records the trial and never restores a data snapshot.

#[macro_use]
extern crate kuvo_log;

mod admission;
pub use admission::Admission;
pub mod app;
pub mod build_stamp;
pub mod live_services;
#[cfg(unix)]
pub mod crontab;
mod fetch;
pub mod fleet;
mod lease;
mod moved;
#[cfg(all(test, unix))]
#[path = "../../../test/program.rs"]
mod test_program;
pub mod own;
pub mod pause;
#[cfg(target_os = "macos")]
pub mod left_running;
#[cfg(target_os = "macos")]
pub mod mac_helper;
pub mod manifest;
pub mod marketplace_key;
pub mod prepare_command;
mod readiness;
mod release;
pub mod rescue;
mod retirement;
#[cfg(unix)]
pub mod shell_kept;
pub mod silence;
pub mod staging;
pub mod starter;
pub mod stone;
pub mod update_status;
pub mod updater;
mod worker;
#[cfg(target_os = "linux")]
pub mod wsl_task;

#[cfg(windows)]
pub mod windows;

pub use lease::rental_updater;
pub use readiness::{note_serving, note_startup, resident_info, resident_info_diagnostic, resident_runs};
pub use release::Release;
pub use retirement::lease_running_release;
pub use worker::{
    helper_returns, next_resident_coming, recover_abandoned, spent_next_resident, wait_for_helper,
    wait_for_stop,
};

use kuvo_os::timer_fires::{self, Timer};
use std::{
    future::Future,
    io,
    path::PathBuf,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use kuvo_os::{
    platform::Environment,
    process::{ProcessIdentity, ProcessState},
};
use kuvo_store::{files, home::Home, locks};
use serde::{Deserialize, Serialize};
use tokio::time::{self, Instant};

use worker::Worker;

/// Native installations use a plain file. It can be replaced even while a reader
/// opened with FILE_SHARE_DELETE still holds the old contents.
pub const SELECTOR: &str = "active-release";

/// COMPAT(2027-03-11): Rust packs keep a second signed keeper that released Macs never replace.
/// Goes once no supported upgrade, repair or rollback can reach this older installation.
#[cfg(unix)]
pub fn shell_keeper(bin: &std::path::Path) -> PathBuf {
    let saved = bin.join(".kuvo-start-keeper");
    if bin.join("kuvo-box").is_file() && saved.is_file() {
        saved
    } else {
        bin.join("kuvo-start")
    }
}

#[derive(Debug)]
pub enum Command {
    Run,
    Updates,
    Rescue,
    Handover,
    /// Start, read this home and say so: how a keeper is tried before it replaces another.
    Probe,
    /// Asked of the updater before one that hasn't proved itself (`own::judge`).
    Judge,
    Select(Release),
    Pause,
    Off,
}

const ROUND: Duration = Duration::from_secs(1);
const RESTART: Duration = Duration::from_secs(15);

struct Installation {
    home: PathBuf,
    run: PathBuf,
    selector: PathBuf,
    previous: PathBuf,
    reverting: PathBuf,
    worker: PathBuf,
}

#[derive(Deserialize, Serialize, PartialEq)]
struct Handover {
    from: ProcessIdentity,
    to: ProcessIdentity,
    resident: ProcessIdentity,
}

/// A record this box needs as written: one it can't read is an error, naming the file.
use kuvo_store::files::{read_json as read_record, read_state};

enum Trial {
    Checking(Release),
    Reverting(Release),
}

impl Trial {
    fn previous_to_restore(&self, started: Option<Instant>) -> Option<&Release> {
        match self {
            Self::Reverting(previous) => Some(previous),
            Self::Checking(previous)
                if started.is_some_and(|at| at.elapsed() >= fleet::keeper_trial_limit()) =>
            {
                Some(previous)
            }
            Self::Checking(_) => None,
        }
    }
}

impl Installation {
    fn open(home: &Home) -> io::Result<Self> {
        let run = home.run();
        files::create_private_dirs(&run)?;
        Ok(Self {
            home: home.root().to_owned(),
            selector: home.root().join(SELECTOR),
            previous: run.join("previous"),
            reverting: run.join("keeper-rollback"),
            worker: run.join("keeper-resident.json"),
            run,
        })
    }

    fn selected(&self) -> io::Result<Release> {
        Release::read(&self.selector)?.ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "No Kuvo release has been selected")
        })
    }

    async fn lock_selection(&self) -> io::Result<lease::Lease> {
        let home = Home::new(self.home.clone())?;
        let until = Instant::now() + Duration::from_secs(5);
        loop {
            match lease::Lease::take(&home, lease::SELECTION) {
                Err(error)
                    if error.kind() == io::ErrorKind::WouldBlock && Instant::now() < until =>
                {
                    time::sleep(Duration::from_millis(20)).await;
                }
                result => return result,
            }
        }
    }

    async fn select(&self, next: Release, only_newer: bool) -> io::Result<()> {
        let _lock = self.lock_selection().await?;
        next.validate(&self.home)?;
        let current = Release::read(&self.selector)?;
        if only_newer
            && current.as_ref().is_some_and(|current| {
                prepare_command::version_order(next.version())
                    <= prepare_command::version_order(current.version())
            })
        {
            return Ok(());
        }
        let previous = Release::read(&self.previous)?;
        if self.reverting.try_exists()? || (previous.is_some() && previous != current) {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "A Kuvo release is on trial",
            ));
        }
        if self.pending_handover()?.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "Kuvo's keeper is handing over",
            ));
        }
        if current.as_ref() == Some(&next) {
            return Ok(());
        }
        if let Some(current) = current {
            current.write(&self.previous)?;
        }
        next.write(&self.selector)
    }

    async fn selection(&self) -> io::Result<(Release, Option<Trial>)> {
        let _lock = self.lock_selection().await?;
        let current = self.selected()?;
        let previous = Release::read(&self.previous)?;
        let reverting = Release::read(&self.reverting)?;
        if let Some(failed) = reverting {
            if failed == current {
                return previous
                    .filter(|previous| previous != &current)
                    .map(|previous| (current, Some(Trial::Reverting(previous))))
                    .ok_or_else(|| io::Error::other("A failed trial has no previous release"));
            }
            if previous
                .as_ref()
                .is_some_and(|previous| previous != &current)
            {
                return Err(io::Error::other(
                    "Unexpected release selected during rollback",
                ));
            }
            self.finish_rollback()?;
            return Ok((current, None));
        }
        if previous.as_ref() == Some(&current) {
            // The selector never moved before the updater stopped.
            files::remove_file_synced(&self.previous)?;
            return Ok((current, None));
        }
        Ok((current, previous.map(Trial::Checking)))
    }

    async fn confirm(&self, selected: &Release) -> io::Result<()> {
        let _lock = self.lock_selection().await?;
        if &self.selected()? == selected {
            if let Some(previous) = Release::read(&self.previous)? {
                let home = Home::new(self.home.clone())?;
                if let Err(error) = update_status::note_last(
                    &home,
                    kuvo_store::now_ms(),
                    update_status::Outcome::Updated {
                        from: previous.version().into(),
                        to: selected.version().into(),
                    },
                ) {
                    eprintln!("Recording the confirmed release: {error}");
                }
            }
            files::remove_file_synced(&self.run.join("update-cannot"))?;
            for name in ["update-cannot-reason", "update-cannot-log"] {
                if let Err(error) = files::remove_file_synced(&self.run.join(name)) {
                    eprintln!("Removing the previous trial's diagnostics: {error}");
                }
            }
            files::remove_file_synced(&self.previous)?;
        }
        Ok(())
    }

    async fn rollback(&self, failed: &Release, previous: &Release, reason: &str) -> io::Result<()> {
        let _lock = self.lock_selection().await?;
        if &self.selected()? != failed || Release::read(&self.previous)?.as_ref() != Some(previous)
        {
            return Err(io::Error::other(
                "The selected release changed during rollback",
            ));
        }
        previous.validate(&self.home)?;
        // Publish the rollback decision before touching the selector or the public refusal.
        // A crash at any later step must finish this rollback, even if the bad release
        // is able to answer on a subsequent launch.
        failed.write(&self.reverting)?;
        // Rollback propagates pre-epoch clock errors rather than recording a clamped time.
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(io::Error::other)?;
        let explanation = format!("{}{}\n", failed.refusal(now.as_secs()), reason);
        // Keep evidence before publishing the refusal, without making a diagnostic
        // write a prerequisite for restoring a working release.
        if let Err(error) = files::write_secret(
            &self.run.join("update-cannot-reason"),
            explanation.as_bytes(),
        ) {
            eprintln!("Recording the failed trial's reason: {error}");
        }
        files::write_secret(
            &self.run.join("update-cannot"),
            failed.refusal(now.as_secs()).as_bytes(),
        )?;
        previous.write(&self.selector)?;
        self.finish_rollback()?;
        // (Told after the selector is sealed: the report never stands in for the rollback.)
        if let Err(error) = update_status::note_rollback(
            &Home::new(self.home.clone())?,
            previous.version(),
            failed.version(),
        ) {
            eprintln!("Recording the rollback: {error}");
        }
        Ok(())
    }

    fn finish_rollback(&self) -> io::Result<()> {
        files::remove_file_synced(&self.run.join("update-engine-hold.json"))?;
        files::remove_file_synced(&self.previous)?;
        files::remove_file_synced(&self.reverting)
    }

    fn prepare_start(&self) -> io::Result<()> {
        if self.home.join("backup/restoring").try_exists()? {
            return Err(io::Error::other(
                "Finish the Kuvo backup restore before starting workers.",
            ));
        }
        Ok(())
    }

    fn pending_handover(&self) -> io::Result<Option<Handover>> {
        Ok(read_record::<Handover>(&self.run.join("keeper-handover"))?
            .filter(|handover| handover.to.state() != ProcessState::Stale))
    }

    async fn request_handover(
        &self,
        successor: &ProcessIdentity,
    ) -> io::Result<(Handover, Worker)> {
        let _selection = self.lock_selection().await?;
        if self.previous.try_exists()?
            || self.reverting.try_exists()?
            || self.run.join("off").try_exists()?
            || self.run.join("paused").try_exists()?
            || self.pending_handover()?.is_some()
        {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "Kuvo's keeper is busy",
            ));
        }
        let predecessor = read_record::<ProcessIdentity>(&self.run.join("keeper-owner"))?
            .filter(|owner| owner.state() == ProcessState::Live)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "No keeper is running to hand over"))?;
        // Hold the resident (and on Windows its job) before asking the old keeper
        // to drop its handle. A failed open must leave the old keeper in charge.
        let worker = Worker::adopt(&self.home, &self.worker)?
            .filter(|resident| resident.identity().state() == ProcessState::Live)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "No live resident to hand over"))?;
        if worker.release != self.selected()? {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "Kuvo is switching releases",
            ));
        }
        let handover = Handover {
            from: predecessor,
            to: successor.clone(),
            resident: worker.identity().clone(),
        };
        files::write_secret(
            &self.run.join("keeper-handover"),
            &serde_json::to_vec(&handover)?,
        )?;
        Ok((handover, worker))
    }

    /// Asks the keeper that runs to hand over. An updater that replaces another one waits where that can't
    /// be just now: the box starts, or switches. None: there's no keeper any more, so nothing to hand over.
    async fn handed_over(
        &self,
        successor: &ProcessIdentity,
    ) -> io::Result<Option<(Handover, Worker)>> {
        let replaces = own::here(&Home::new(self.home.clone())?);
        let until = Instant::now() + own::HANDS_OVER;
        loop {
            match self.request_handover(successor).await {
                Err(error) if replaces && error.kind() == io::ErrorKind::NotFound => return Ok(None),
                Err(error) if replaces && own::not_now(&error) && Instant::now() < until => {
                    time::sleep(Duration::from_millis(250)).await;
                }
                asked => return asked.map(Some),
            }
        }
    }

    async fn supervise(
        &self,
        env: Environment,
        shutdown: impl Future<Output = ()>,
        handing_over: bool,
        rescuing: bool,
    ) -> io::Result<()> {
        self.prepare_start()?;
        let identity = ProcessIdentity::read(std::process::id())?
            .ok_or_else(|| io::Error::other("Couldn't identify the keeper"))?;
        let transfer = if handing_over {
            self.handed_over(&identity).await?
        } else {
            None
        };
        let mut until = Instant::now() + Duration::from_secs(15);
        let mut ended = false;
        let home = Home::new(self.home.clone())?;
        let owner = loop {
            match lease::Lease::take(&home, lease::KEEPER) {
                Ok(lock) => break lock,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock && transfer.is_none() => {
                    if rescuing {
                        // A healthy supervisor can outlive the separate updater
                        // it handed work to. The scheduled rescue also restores
                        // that updater, without taking over the resident.
                        let profile = kuvo_os::platform::Account::current()?
                            .home_folder(kuvo_os::platform::Platform::current(), &env)?;
                        return tokio::select! {
                            result = updater::Updater::standalone(&home, &profile, &env, true) => result,
                            () = shutdown => Ok(()),
                        };
                    }
                    return Ok(());
                }
                Err(error)
                    if error.kind() == io::ErrorKind::WouldBlock && Instant::now() < until =>
                {
                    time::sleep(Duration::from_millis(100)).await;
                }
                // (One that doesn't make way: an updater that's gone back from may be broken in any way.
                // The box goes on, whose job is held here already.)
                Err(error)
                    if error.kind() == io::ErrorKind::WouldBlock
                        && !ended
                        && own::here(&home)
                        && let Some((handover, _)) = &transfer =>
                {
                    ended = true;
                    until = Instant::now() + Duration::from_secs(15);
                    own::end(&home, handover.from.clone()).await?;
                }
                Err(error) => return Err(error),
            }
        };
        if rescuing && !rescue::allowed(&Home::new(self.home.clone())?) {
            return Ok(());
        }
        let owner_path = self.run.join("keeper-owner");
        let pid_path = self.run.join("box.pid");
        let worker;
        {
            let _selection = self.lock_selection().await?;
            let pending = self.pending_handover()?;
            worker = if let Some((handover, resident)) = transfer {
                if pending.as_ref() != Some(&handover) {
                    return Err(io::Error::other(
                        "Keeper handover changed before it finished",
                    ));
                }
                Some(resident)
            } else {
                if pending.is_some() {
                    return Ok(());
                }
                if !rescuing && !self.run.join("off").try_exists()? {
                    files::remove_file_synced(&self.run.join("paused"))?;
                }
                Worker::adopt(&self.home, &self.worker)?
            };
            files::write_secret(&owner_path, &serde_json::to_vec(&identity)?)?;
            files::write_secret(&pid_path, format!("{}\n", identity.pid).as_bytes())?;
            files::remove_file_synced(&self.run.join("keeper-handover"))?;
        }
        if own::here(&home)
            && let Err(error) = own::begins(&home)
        {
            eprintln!("Noting which updater runs: {error}");
        }
        // Registration is bounded but can still be slower than a normal
        // resident trial. It must not delay the keeper's actual work.
        let rescue_home = Home::new(self.home.clone())?;
        let rescue_env = env.clone();
        let registration = tokio::task::spawn_blocking(move || {
            rescue::install_best_effort(&rescue_home, &rescue_env);
        });
        let updating = (|| -> io::Result<_> {
            let profile = kuvo_os::platform::Account::current()?
                .home_folder(kuvo_os::platform::Platform::current(), &env)?;
            let home = Home::new(self.home.clone())?;
            let Some(updater) = updater::Updater::for_home(&home, &profile) else {
                return Ok(None);
            };
            if own::here(&home) {
                let (record, this, env) = (self.run.join("keeper-updater-owner"), identity.clone(), env.clone());
                return Ok(Some(tokio::spawn(async move {
                    let lock = own::takes_updates(&home).await;
                    if let Err(error) = serde_json::to_vec(&this).map_err(io::Error::from).and_then(|this| files::write_secret(&record, &this)) {
                        eprintln!("Recording the updater's ownership: {error}");
                    }
                    updater.run(lock, env).await;
                })));
            }
            let lock = match lease::Lease::take(&home, lease::UPDATER) {
                Ok(lock) => lock,
                // A transitional updater already owns this installation.
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(None),
                Err(error) => return Err(error),
            };
            files::write_secret(
                &self.run.join("keeper-updater-owner"),
                &serde_json::to_vec(&identity)?,
            )?;
            Ok(Some(tokio::spawn(updater.run(lock, env.clone()))))
        })()
        .unwrap_or_else(|error| {
            eprintln!("Starting Kuvo's independent updater: {error}");
            None
        });
        let result = self.rounds(env, shutdown, &identity, worker, &owner).await;
        if let Some(task) = updating {
            task.abort();
            let _ = task.await;
            if let Err(error) = updater::release_ownership(&Home::new(self.home.clone())?) {
                eprintln!("Removing the updater's ownership record: {error}");
            }
        }
        // Do not terminate while a scheduler operation may still publish an
        // entry. Uninstall also waits for these ownership and install locks.
        if let Err(error) = registration.await {
            eprintln!("Kuvo rescue registration stopped: {error}");
        }
        let cleanup = files::remove_file_synced(&pid_path)
            .and_then(|()| files::remove_file_synced(&owner_path));
        result.and(cleanup)
    }

    async fn rounds(
        &self,
        env: Environment,
        shutdown: impl Future<Output = ()>,
        identity: &ProcessIdentity,
        mut worker: Option<Worker>,
        owner: &lease::Lease,
    ) -> io::Result<()> {
        let client = readiness::probe_client()?;
        let mut trial_started = None;
        let mut trial_reason = None;
        let mut selected = None;
        let mut next_start = Instant::now();
        let mut files = kuvo_os::watch::FileSet::new(kuvo_os::watch::WatchHub::default());
        files.set_files(vec![
            self.selector.clone(),
            self.previous.clone(),
            self.reverting.clone(),
            self.run.join("off"),
            self.run.join("paused"),
            self.run.join("keeper-handover"),
            self.run.join("serve.json"),
        ]);
        let home = Home::new(self.home.clone())?;
        let mut restarts = silence::Restarts::open(&self.run);
        let mut listening = silence::Listening::nowhere();
        let mut watched = None;
        // The last resident ended without anyone asking for it.
        let mut ended = false;
        let mut exited = None;
        let mut deadline = Some(Instant::now());
        tokio::pin!(shutdown);
        loop {
            tokio::select! {
                () = &mut shutdown => return Ok(()),
                _ = tokio::time::sleep(lease::PULSE) => {},
                _ = files.changed() => {},
                _ = async { match deadline { Some(at) => timer_fires::sleep_until(Timer::KeeperDeadline, at).await, None => std::future::pending().await } } => {},
                _ = async { match &mut exited { Some(exit) => { let _ = exit.await; }, None => std::future::pending().await } } => { watched = None; exited = None; },
                () = listening.falls_silent() => {},
            }
            if let Err(error) = owner.pulse() {
                eprintln!("Renewing Kuvo's keeper lease: {error}");
            }
            if self.run.join("off").try_exists()? || self.run.join("paused").try_exists()? {
                self.stop(&mut worker, false).await?;
                return Ok(());
            }
            if let Some(handover) = self.pending_handover()?
                && &handover.from == identity
                && handover.to.state() == ProcessState::Live
                && worker.as_ref().is_some_and(|resident| {
                    resident.identity() == &handover.resident
                        && resident.identity().state() == ProcessState::Live
                })
            {
                return Ok(());
            }
            let (current, trial) = match self.selection().await {
                // No prior release exists until the installer publishes the very first selector.
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    self.stop(&mut worker, false).await?;
                    return Err(error);
                }
                // The disk takes no files: the box that runs goes on, and so does its keeper, which it
                // would end with on Windows.
                Err(error)
                    if worker.is_some()
                        && matches!(error.kind(), io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded | io::ErrorKind::ReadOnlyFilesystem | io::ErrorKind::PermissionDenied) =>
                {
                    eprintln!("Reading which release runs: {error}");
                    // (What it was silent for is over by the time there's room.)
                    if listening.silent()
                        && let Some(resident) = &worker
                    {
                        listening = silence::Listening::to(&home, resident.identity().pid)?;
                    }
                    deadline = None;
                    continue;
                }
                result => result?,
            };
            if selected.as_ref() != Some(&current) {
                selected = Some(current.clone());
                trial_started = None;
                trial_reason = None;
                next_start = Instant::now();
            }
            if let Some(resident) = &mut worker
                && let Some(reason) = resident.finished()?
            {
                // The previous release can exit while the selector changes.
                // Only a failure of this release delays its next start.
                if resident.release == current {
                    trial_reason = Some(reason);
                    next_start = Instant::now() + RESTART;
                }
                worker = None;
                ended = true;
                files::remove_file_synced(&self.worker)?;
            }
            if worker.as_ref().is_some_and(|worker| worker.release != current) {
                // (The one that runs stays until the other could write its files. Its trial begins then.)
                if let Err(error) = silence::takes_files(&self.run) {
                    eprintln!("Kuvo isn't changed to another release, which couldn't write its files: {error}");
                    deadline = Some(Instant::now() + RESTART);
                    continue;
                }
                self.stop(&mut worker, true).await?;
                next_start = Instant::now();
            }
            if let Some(trial) = &trial {
                if let Some(previous) = trial.previous_to_restore(trial_started) {
                    let reason = if matches!(trial, Trial::Reverting(_)) {
                        // A restarted keeper must not replace the original reason.
                        files::text_of(&self.run.join("update-cannot-reason"))
                            .and_then(|entry| {
                                let mut lines = entry.lines();
                                let header = lines.next()?;
                                // Without the published refusal from this attempt, a
                                // surviving sidecar may belong to an earlier retry.
                                let refusal = files::text_of(&self.run.join("update-cannot"))?;
                                if header != refusal.trim_end() {
                                    return None;
                                }
                                let matching = header
                                    .split_whitespace()
                                    .skip(1)
                                    .eq(current.refusal(0).split_whitespace().skip(1));
                                matching.then(|| lines.next().map(str::to_owned)).flatten()
                            })
                            .unwrap_or_else(|| "Finishing an interrupted rollback".into())
                    } else {
                        format!(
                            "No resident answered within {} seconds: {}",
                            fleet::keeper_trial_limit().as_secs(),
                            trial_reason.as_deref().unwrap_or("No health check completed")
                        )
                    };
                    self.stop(&mut worker, true).await?;
                    self.rollback(&current, previous, &reason).await?;
                    // Even if the same release is selected again before the
                    // next round, it cannot inherit this trial's deadline.
                    selected = None;
                    deadline = Some(Instant::now());
                    continue;
                }
                if let Some(resident) = &worker {
                    // A restarted keeper may have adopted the selected resident.
                    trial_started.get_or_insert_with(Instant::now);
                    match readiness::check(&client, &self.run, resident.identity().pid).await? {
                        Ok(_) => self.confirm(&current).await?,
                        Err(reason) => trial_reason = Some(reason),
                    }
                }
            }
            // A release on trial is judged above. One that has worked, and hangs, is started again as it is.
            if listening.silent()
                && let Some(pid) = worker.as_ref().map(|resident| resident.identity().pid)
            {
                let mut stays = true;
                if trial.is_none() {
                    match restarts.may_end(kuvo_store::now_ms()) {
                        Ok(()) => {
                            eprintln!("{}", silence::ENDED);
                            match self.stop(&mut worker, true).await {
                                Ok(()) => stays = false,
                                Err(error) => {
                                    eprintln!("Stopping Kuvo, which doesn't answer: {error}");
                                    worker = Worker::adopt(&self.home, &self.worker)?;
                                }
                            }
                            next_start = Instant::now() + RESTART;
                        }
                        Err(stays) => eprintln!("{stays}"),
                    }
                }
                if stays {
                    // (It's kept as it is, and listened to from the beginning.)
                    listening = silence::Listening::to(&home, pid)?;
                }
            }
            // (Looked for each time one would be started: it may still be opening the first time, and
            // the one started beside it then ends by itself.)
            #[cfg(unix)]
            if worker.is_none() && Instant::now() >= next_start {
                match Worker::adopt_unrecorded(&self.home, &self.worker) {
                    Ok(Some(resident)) => {
                        eprintln!("Kuvo's keeper found the box a keeper before it had started.");
                        worker = Some(resident);
                        // Its release and its health are judged as any other's, in the next round.
                        deadline = Some(Instant::now());
                        continue;
                    }
                    Ok(None) => {}
                    Err(error) => eprintln!("Looking for a box that already runs: {error}"),
                }
            }
            if worker.is_none() && Instant::now() >= next_start {
                self.prepare_start()?;
                // The first attempt starts the trial. Further attempts share its deadline.
                if trial.is_some() {
                    trial_started.get_or_insert_with(Instant::now);
                }
                match Worker::start(&self.home, &self.worker, current, env.clone()) {
                    Ok(resident) => {
                        worker = Some(resident);
                        trial_reason = None;
                        if std::mem::take(&mut ended) {
                            restarts.started(kuvo_store::now_ms());
                        }
                    }
                    Err(error) => {
                        eprintln!("Starting the selected Kuvo release: {error}");
                        trial_reason = Some(format!("The resident could not start ({:?})", error.kind()));
                        next_start = Instant::now() + RESTART;
                    }
                }
            }
            let id = worker.as_ref().map(|worker| worker.identity().clone());
            if watched != id {
                exited = id.as_ref().and_then(|id| id.watch_exit().ok());
                listening = match &id {
                    Some(id) => silence::Listening::to(&home, id.pid)?,
                    None => silence::Listening::nowhere(),
                };
                watched = id;
            }
            // Trial probes and restart backoff have real deadlines. A healthy resident needs
            // neither; only kernels without a process-wait facility use the old fallback.
            deadline = if worker.is_none() {
                Some(next_start)
            } else if trial.is_some() || exited.is_none() {
                Some(Instant::now() + ROUND)
            } else {
                None
            };
        }
    }

    /// Stop the resident it keeps: for good, or (`next`) for another to take its place.
    async fn stop(&self, worker: &mut Option<Worker>, next: bool) -> io::Result<()> {
        if let Some(worker) = worker.take() {
            worker.stop(&self.run, next).await?;
        }
        files::remove_file_synced(&self.worker)
    }

    async fn stop_when_unowned(&self) -> io::Result<()> {
        let _owner = match locks::try_file_lock(&self.run.join(".keeper.lock")) {
            Ok(lock) => lock,
            // The active keeper sees the marker and shuts down its own child.
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(()),
            Err(error) => return Err(error),
        };
        let mut worker = Worker::adopt(&self.home, &self.worker)?;
        // (Off or paused: it stops for good.)
        self.stop(&mut worker, false).await?;
        files::remove_file_synced(&self.run.join("box.pid"))
    }

    async fn pause(&self) -> io::Result<()> {
        if cfg!(unix)
            && !kuvo_os::mac_box::mac_home(&self.home)
        {
            return Err(io::Error::other(
                "Only a Mac's own box is stopped until it next starts.",
            ));
        }
        pause::mark(&self.run)?;
        self.stop_when_unowned().await
    }

    async fn off(&self) -> io::Result<()> {
        files::write_secret(&self.run.join("off"), b"")?;
        for path in ["link.needed", "serve.needed"] {
            files::remove_file_synced(&self.run.join(path))?;
        }
        self.stop_when_unowned().await
    }
}

pub async fn execute(
    home: &Home,
    env: Environment,
    command: Command,
    shutdown: impl Future<Output = ()>,
) -> io::Result<()> {
    if matches!(command, Command::Rescue) {
        if !rescue::allowed(home) {
            return Ok(());
        }
        // The scheduled job can recover even if both the old resident and its
        // keeper's event loop are unresponsive.
        for name in [lease::KEEPER, lease::UPDATER, lease::SELECTION] {
            if let Err(error) = lease::recover(home, name, updater::due(home)) {
                eprintln!("Recovering Kuvo's keeper lease: {error}");
            }
        }
        updater::recover_due_locks(home);
    }
    let installation = Installation::open(home)?;
    match command {
        Command::Run => installation.supervise(env, shutdown, false, false).await,
        Command::Rescue if home.root().join(SELECTOR).is_file() => {
            installation.supervise(env, shutdown, false, true).await
        }
        Command::Updates | Command::Rescue => {
            if matches!(command, Command::Updates) {
                // COMPAT(2027-03-11): Compatibility start must register rescue even if an older
                // updater is still alive across the release switch.
                // Goes when all supported peers, clients and rollback releases use the replacement.
                rescue::install_best_effort(home, &env);
            }
            let profile = kuvo_os::platform::Account::current()?
                .home_folder(kuvo_os::platform::Platform::current(), &env)?;
            tokio::select! {
                result = updater::Updater::standalone(home, &profile, &env, matches!(command, Command::Rescue)) => result,
                () = shutdown => Ok(()),
            }
        }
        Command::Handover => installation.supervise(env, shutdown, true, false).await,
        Command::Probe => {
            fleet::installed(home)?;
            installation.pending_handover()?;
            println!("{}", rescue::PROBE_ANSWER);
            Ok(())
        }
        Command::Judge => {
            let profile = kuvo_os::platform::Account::current()?
                .home_folder(kuvo_os::platform::Platform::current(), &env)?;
            let Some(updater) = updater::Updater::for_home(home, &profile) else {
                return Ok(());
            };
            own::judge(home, updater.reads_feed()).await
        }
        Command::Select(release) => installation.select(release, false).await,
        Command::Pause => installation.pause().await,
        Command::Off => installation.off().await,
    }
}
