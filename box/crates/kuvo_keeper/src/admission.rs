//! Admission belongs to this resident, this selection and this trial. Only
//! the keeper may end the trial. Losing it (including the shell's one-way
//! switch to Rust) must never look like winning just because a file vanished.
use std::{io, path::Path, time::Duration};

use kuvo_os::timer_fires::{self, Timer};
use kuvo_os::watch::{FileSet, WatchHub};
use kuvo_server::{Resident, ServeRecord};
use kuvo_store::{files, home::Home, kuvo_updates};

use crate::{Installation, Release};

/// None on ordinary starts. In particular they never take a selection lock,
/// create a watcher, or start a second request loop.
pub struct Admission {
    install: Installation,
    release: Release,
    native: bool,
    trial: String,
}

fn lost() -> io::Error {
    io::Error::other("This start was not the one the keeper confirmed.")
}

fn selection(install: &Installation) -> io::Result<(Release, bool)> {
    if let Some(release) = Release::read(&install.selector)? {
        return Ok((release, true));
    }
    let target = std::fs::read_link(install.home.join("bin"))?;
    Ok((target.to_str().ok_or_else(lost)?.parse()?, false))
}

impl Admission {
    /// Direct writers from before the resident owned these requests (e.g.
    /// `box key` over SSH) have no connection on which a winner can answer.
    /// Refuse the command before consuming its input.
    pub fn require_open(home: &Path) -> io::Result<()> {
        if kuvo_updates::switching(home) {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        Ok(())
    }

    /// The legacy settings client can keep stdin open across a switch.
    /// Exclude selection for the short write, never for that input wait.
    pub fn direct_write(home: &Home) -> io::Result<kuvo_store::locks::FileLock> {
        files::create_private_dirs(&home.run())?;
        let lock = kuvo_store::locks::try_file_lock(&home.run().join(crate::lease::SELECTION))?;
        Self::require_open(home.root())?;
        Ok(lock)
    }

    pub fn at_start(home: &Home) -> io::Result<Option<Self>> {
        if !kuvo_updates::switching(home.root()) {
            return Ok(None);
        }
        let install = Installation::open(home)?;
        let trial = kuvo_updates::trial(&install.run)?.ok_or_else(lost)?;
        let (release, native) = selection(&install)?;
        if install.reverting.try_exists()? {
            return Err(lost());
        }
        Ok(Some(Self {
            install,
            release,
            native,
            trial,
        }))
    }

    /// Use the released keeper's local probe, including its PID/build and
    /// generation checks. The Mac shell also checks its selected Helper.
    pub async fn wait(self, resident: &mut Resident, build: &str) -> io::Result<()> {
        // Only the actual selected executable can pass the keeper's probe.
        if self.release.executable(&self.install.home).canonicalize()?
            != std::env::current_exe()?.canonicalize()?
        {
            return Err(lost());
        }
        let generation = resident.record().generation;
        files::write_atomic_unflushed_if_changed(&self.install.run.join("link.version"), build.as_bytes())?;
        resident
            .wait_for_commit(build, self.committed(generation))
            .await
    }

    async fn committed(self, generation: uuid::Uuid) -> io::Result<()> {
        let install = &self.install;
        let mut watch = FileSet::new(WatchHub::default());
        watch.set_files(vec![install.previous.clone(), install.reverting.clone()]);
        loop {
            if install.reverting.try_exists()? {
                return Err(lost());
            }
            match kuvo_updates::trial(&install.run)? {
                Some(stamp) if stamp == self.trial => {}
                Some(_) => return Err(lost()),
                None => break,
            }
            tokio::select! {
                _ = watch.written() => {},
                // A missed notification (including a keeper restart) cannot
                // strand the resident. A timeout never counts as a decision.
                _ = timer_fires::sleep(Timer::KeeperDeadline, Duration::from_secs(1)) => {},
            }
        }
        // The native keeper removes previous under this lock. Do not race its
        // directory flush. The released shell removes it last, without a flush.
        let _lock = if self.native {
            Some(install.lock_selection().await?)
        } else {
            None
        };
        let serving =
            files::read_process::<ServeRecord>(&install.run.join("serve.json"))?.ok_or_else(lost)?;
        if serving.pid != std::process::id()
            || serving.generation != generation
            || kuvo_updates::switching(&install.home)
            || selection(install)? != (self.release, self.native)
            || install.run.join("update-cannot").try_exists()?
        {
            return Err(lost());
        }
        kuvo_store::fence::check()?;
        files::sync_parent(&install.previous)
    }
}
