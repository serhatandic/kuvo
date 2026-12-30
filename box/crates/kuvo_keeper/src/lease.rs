//! COMPAT(2027-03-11): Recoverable, process-identified ownership of the keeper and staging locks.
//! Keep the original kernel locks so an older release cannot write alongside
//! a newer one. An expired lease authorizes stopping its verified owner, never
//! unlinking a live kernel lock.
//! Goes when all supported peers, clients and rollback releases use the replacement.
use std::{
    io,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant},
};

use crate::moved;
use kuvo_os::process::{AdoptedProcess, ProcessIdentity, ProcessState};
use kuvo_store::{files, home::Home, locks};
use serde::{Deserialize, Serialize};

pub(crate) use kuvo_store::rental::{KEEPER, SELECTION, STAGING, UPDATER};
pub(crate) const PULSE: Duration = Duration::from_secs(5);
const EXPIRES_MS: i64 = 60_000;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    identity: ProcessIdentity,
    executable: PathBuf,
    home: PathBuf,
    heartbeat: i64,
    #[serde(default)]
    observed: bool,
}

pub(crate) fn clock(home: &Home) -> io::Result<i64> {
    let now = kuvo_os::process::awake_millis()?;
    if std::env::var_os("KUVO_TEST_LEASE_CLOCK").is_some()
        && crate::prepare_command::is_scratch(home).unwrap_or(false)
        && let Ok(Some(offset)) =
            files::read_state::<i64>(&home.run().join("test-keeper-lease-clock.json"))
    {
        return Ok(now.saturating_add(offset));
    }
    Ok(now)
}

/// How long to wait between two looks at that clock: a test moves it on much faster than time goes by.
pub(crate) fn pulse() -> Duration {
    if std::env::var_os("KUVO_TEST_LEASE_CLOCK").is_some() { Duration::from_millis(200) } else { PULSE }
}

/// Where a running program is. (Linux adds " (deleted)" once its file was replaced, as the rescue program's is
/// under the updater that runs from it.)
fn located(program: &Path) -> io::Result<PathBuf> {
    program.canonicalize().or_else(|error| {
        match program.to_str().and_then(|path| path.strip_suffix(" (deleted)")) {
            Some(path) if cfg!(target_os = "linux") => Path::new(path).canonicalize(),
            _ => Err(error),
        }
    })
}

fn role(name: &str) -> moved::Role {
    match name {
        STAGING => moved::Role::Staging,
        SELECTION => moved::Role::Selection,
        _ => moved::Role::Keeper,
    }
}

fn retired(path: &Path) -> bool {
    path.ancestors().any(|dir| dir.ends_with("ascii-lazy/retired"))
}

// The disk may unlink a retired name even while this process is staging
// a release. Record the verified installed program, never that temporary name.
fn lease_program(home: &Home, name: &str, identity: &ProcessIdentity) -> io::Result<PathBuf> {
    let current = std::env::current_exe()?;
    if cfg!(target_os = "linux") && retired(&current)
        && let Some(installed) = moved::program(home.root(), identity, role(name))
    {
        return Ok(installed);
    }
    located(&current)
}

fn record_path(home: &Home, name: &str) -> PathBuf {
    home.run().join(format!("{name}.owner.json"))
}

fn observation_path(home: &Home, name: &str, pid: u32) -> PathBuf {
    home.run().join(format!("{name}.observed-{pid}.json"))
}

// Called only with the original kernel lock held. A later acquisition by
// the same old process must start a new observation interval.
fn clear_observations(home: &Home, name: &str) -> io::Result<()> {
    let prefix = format!("{name}.observed-");
    for entry in std::fs::read_dir(home.run())? {
        let entry = entry?;
        if entry.file_name().to_str().is_some_and(|file| {
            file.strip_prefix(&prefix)
                .and_then(|rest| rest.strip_suffix(".json"))
                .is_some_and(|pid| pid.parse::<u32>().is_ok())
        }) {
            files::remove_file_synced(&entry.path())?;
        }
    }
    Ok(())
}

pub(crate) struct Lease {
    _file: locks::FileLock,
    home: Home,
    name: &'static str,
    record: Mutex<(Record, Instant)>,
}

// A released updater holds only the file. When that file has been retired
// we can get both new locks while it is still writing. Respect its live
// lease both before clearing a record and before publishing a new one.
fn try_lock(home: &Home, name: &str) -> io::Result<locks::FileLock> {
    let lock = locks::try_file_lock(&home.run().join(name))?;
    #[cfg(target_os = "linux")]
    if name == UPDATER
        && kuvo_os::rental::rented(home.root())
        && let Some(saved) = files::read_state::<Record>(&record_path(home, name))?
        && saved.home == home.root().canonicalize()?
        && saved.identity.state() == ProcessState::Live
    {
        return Err(io::ErrorKind::WouldBlock.into());
    }
    Ok(lock)
}

impl Lease {
    pub(crate) fn take(home: &Home, name: &'static str) -> io::Result<Self> {
        let file = try_lock(home, name)?;
        clear_observations(home, name)?;
        let identity = ProcessIdentity::read(std::process::id())?
            .ok_or_else(|| io::Error::other("Couldn't identify the lease owner"))?;
        let record = Record {
            executable: lease_program(home, name, &identity)?,
            identity,
            home: home.root().canonicalize()?,
            heartbeat: clock(home)?,
            observed: false,
        };
        files::write_secret(&record_path(home, name), &serde_json::to_vec(&record)?)?;
        Ok(Self {
            _file: file,
            home: home.clone(),
            name,
            record: Mutex::new((record, Instant::now())),
        })
    }

    /// Renew only on progress by the owner. The original kernel lock
    /// serializes publication with the next owner; no auxiliary lock can
    /// prevent rescue if this process is suspended during publication.
    pub(crate) fn pulse(&self) -> io::Result<()> {
        let mut saved = self
            .record
            .lock()
            .map_err(|_| io::Error::other("Update lease heartbeat was interrupted"))?;
        if saved.1.elapsed() < PULSE {
            return Ok(());
        }
        saved.0.heartbeat = clock(&self.home)?;
        // Not flushed: it matters only while this process runs. A power cut frees the lock, and
        // whoever takes it next writes its own record without reading this one.
        files::write_atomic_unflushed(
            &record_path(&self.home, self.name),
            &serde_json::to_vec(&saved.0)?,
        )?;
        saved.1 = Instant::now();
        Ok(())
    }

    pub(crate) async fn heartbeat(&self) {
        loop {
            tokio::time::sleep(PULSE).await;
            if let Err(error) = self.pulse() {
                eprintln!("Renewing Kuvo's update lease: {error}");
            }
        }
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        // The original lock is still held until the fields are dropped.
        let _ = files::remove_file_synced(&record_path(&self.home, self.name));
    }
}

// The previous release did not record its lock owner. On Unix confirm the
// identified process actually owns/opens this exact kernel lock file before
// starting a grace interval. Never infer it merely from a PID file.
#[cfg(target_os = "linux")]
fn legacy_holds_lock(home: &Home, name: &str, pid: u32) -> bool {
    let path = home.run().join(name);
    let directory = kuvo_store::rental::lock_directory(&path)
        .and_then(|dir| dir.canonicalize().ok());
    let lock = path.canonicalize().ok();
    holds_write_lock(pid, |p, _| {
        Some(p) == lock.as_deref() || Some(p) == directory.as_deref()
    })
}

#[cfg(target_os = "linux")]
fn holds_write_lock(pid: u32, matches: impl Fn(&Path, &Path) -> bool) -> bool {
    use std::fs;
    let Ok(entries) = fs::read_dir(format!("/proc/{pid}/fd")) else {
        return false;
    };
    entries.flatten().any(|entry| {
        fs::read_link(entry.path()).is_ok_and(|p| matches(&p, &entry.path()))
            && fs::read_to_string(format!(
                "/proc/{pid}/fdinfo/{}",
                entry.file_name().to_string_lossy()
            ))
            .is_ok_and(|text| {
                text.lines().any(|line| {
                    if !line.starts_with("lock:") {
                        return false;
                    }
                    let parts = line.split_whitespace().collect::<Vec<_>>();
                    parts.windows(4).any(|entry| {
                        entry[..3] == ["FLOCK", "ADVISORY", "WRITE"]
                            && entry[3].parse::<u32>() == Ok(pid)
                    })
                })
            })
    })
}

// A released updater publishes both records while it holds the file lock.
// Retired names can be arbitrary or deleted. Check the still-open file and
// its writer through the same descriptor. Recovery also verifies the program.
#[cfg(target_os = "linux")]
fn retired_updater_lock(home: &Home, record: &Record) -> io::Result<bool> {
    Ok(!record.observed
        && kuvo_os::rental::rented(home.root())
        && files::read_state::<ProcessIdentity>(&home.run().join(crate::updater::OWNER))?
            .as_ref() == Some(&record.identity)
        && updater_command(&record.identity)
        && holds_write_lock(record.identity.pid, |path, fd| {
            retired(path) && std::fs::metadata(fd).is_ok_and(|info| info.is_file())
        }))
}

#[cfg(target_os = "macos")]
fn legacy_holds_lock(home: &Home, name: &str, pid: u32) -> bool {
    use std::io::Read as _;
    use std::process::{Command, Stdio};
    let Ok(lock) = home.run().join(name).canonicalize() else {
        return false;
    };
    // Darwin's file-lock reporting does not identify flock owners. A locked
    // inode with exactly one live descriptor owner is sufficient evidence.
    let Ok(mut child) = Command::new("/usr/sbin/lsof")
        .args(["-nP", "-S", "2", "-Fp", "--"])
        .arg(lock)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(Some(_)) | Err(_) => return false,
            Ok(None) if Instant::now() < until => std::thread::sleep(Duration::from_millis(20)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
    let mut output = String::new();
    if child
        .stdout
        .take()
        .is_none_or(|pipe| pipe.take(4096).read_to_string(&mut output).is_err())
    {
        return false;
    }
    let owners = output
        .lines()
        .filter_map(|line| line.strip_prefix('p')?.parse::<u32>().ok())
        .collect::<Vec<_>>();
    !owners.is_empty() && owners.iter().all(|owner| *owner == pid)
}
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn legacy_holds_lock(_home: &Home, _name: &str, _pid: u32) -> bool {
    false
}

/// The pre-lease staging writer was the resident. Establish a bounded first
/// observation of the verified selected resident, not of an arbitrary PID or
/// a process merely opening the lock file. Its old kernel lock is still the
/// final authority; a different owner is never guessed.
fn legacy_resident(home: &Home, name: &str) -> io::Result<Option<Record>> {
    let Some(release) = crate::fleet::selected(home)? else {
        return Ok(None);
    };
    let executable = release.executable(home.root()).canonicalize()?;
    let worker = files::read_state::<serde_json::Value>(&home.run().join("keeper-resident.json"))?;
    let resident = worker
        .as_ref()
        .and_then(|row| serde_json::from_value::<ProcessIdentity>(row["identity"].clone()).ok());
    let serve = files::read_process::<kuvo_server::ServeRecord>(&home.run().join("serve.json"))
        .ok()
        .flatten()
        .and_then(|record| ProcessIdentity::read(record.pid).ok().flatten());
    // The shell keeper's separate repair process can also hold the staging lock.
    let repair = files::text_of(&home.run().join("repair.pid"))
        .and_then(|pid| pid.trim().parse::<u32>().ok())
        .and_then(|pid| ProcessIdentity::read(pid).ok().flatten());
    let updater = files::read_state::<ProcessIdentity>(&home.run().join("keeper-updater-owner"))?;
    let mut found = None;
    for identity in [resident, serve, repair, updater].into_iter().flatten() {
        if identity.pid == std::process::id() || !legacy_holds_lock(home, name, identity.pid) {
            continue;
        }
        if AdoptedProcess::open(
            identity.pid,
            Some(&identity.start_identity),
            |actual| actual.canonicalize().is_ok_and(|path| path == executable),
            None,
        )?
        .is_some()
        {
            found = Some(identity);
            break;
        }
    }
    let Some(identity) = found else {
        return Ok(None);
    };
    Ok(Some(Record {
        identity,
        executable,
        home: home.root().canonicalize()?,
        heartbeat: clock(home)?,
        observed: true,
    }))
}

fn updater_command(owner: &ProcessIdentity) -> bool {
    owner.command_line().ok().flatten().is_some_and(|line| {
        matches!(line.args(), [_, keep, verb] if keep == "keep" && (verb == "updates" || verb == "rescue"))
    })
}

/// The idle census excludes this updater and its children, even after their
/// files move. While the next owner proves itself, the last verified updater
/// is still waiting for it. Only count that exact live parent as part of Kuvo.
pub fn rental_updater(home: &Home) -> Option<u32> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let owner = files::read_state::<ProcessIdentity>(&home.run().join(crate::updater::OWNER)).ok()??;
    if !updater_command(&owner) {
        return None;
    }
    #[cfg(target_os = "linux")]
    if let Ok(Some(previous)) = files::read_state::<ProcessIdentity>(&home.run().join(crate::updater::VERIFIED))
        && previous != owner
        && kuvo_os::process::parent(owner.pid).ok().flatten().as_ref() == Some(&previous)
        && previous.launched_for(home.root()).unwrap_or(false)
        && updater_command(&previous)
        && owner.state() == ProcessState::Live
    {
        return Some(previous.pid);
    }
    Some(owner.pid)
}

// A pre-lease keeper was recorded with its start identity, but didn't
// update a heartbeat. Only a due signed release permits observing it for
// takeover. Require the executable to belong to this installation.
fn legacy_keeper(home: &Home, name: &str, owner_file: &str) -> io::Result<Option<Record>> {
    let Some(identity) = files::read_state::<ProcessIdentity>(&home.run().join(owner_file))? else {
        return Ok(None);
    };
    if identity.pid == std::process::id() || !legacy_holds_lock(home, name, identity.pid) {
        return Ok(None);
    }
    let root = home.root().canonicalize()?;
    let mut executable = None;
    let verified = AdoptedProcess::open(
        identity.pid,
        Some(&identity.start_identity),
        |actual| {
            let Ok(actual) = located(actual) else {
                return false;
            };
            let allowed = actual.starts_with(root.join("versions"))
                || actual.starts_with(root.join("bin"))
                || actual.starts_with(root.join("rescue"))
                || actual.starts_with(root.join("updater"));
            if allowed {
                executable = Some(actual);
            }
            allowed
        },
        None,
    )?;
    let heartbeat = clock(home)?;
    Ok(verified.and_then(|_| {
        executable.map(|executable| Record {
            identity,
            executable,
            home: root,
            heartbeat,
            observed: true,
        })
    }))
}

/// COMPAT(2027-03-11): Recover the kernel lock only by proving its existing owner gone. Legacy
/// staging locks have no record; the first observation starts their grace.
/// Goes when supported upgrades, restores and rollbacks no longer need the old records.
pub(crate) fn recover(home: &Home, name: &'static str, observe_legacy: bool) -> io::Result<bool> {
    recover_at(home, name, observe_legacy, clock(home)?)
}

fn recover_at(home: &Home, name: &'static str, observe_legacy: bool, now: i64) -> io::Result<bool> {
    let record_path = record_path(home, name);
    match try_lock(home, name) {
        Ok(_lock) => {
            files::remove_file_synced(&record_path)?;
            clear_observations(home, name)?;
            return Ok(true);
        }
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
        Err(error) => return Err(error),
    }
    let saved = files::read_state::<Record>(&record_path)?
        .filter(|record| record.identity.state() != ProcessState::Stale);
    let (record, published) = if let Some(record) = saved {
        (record, record_path.clone())
    } else if observe_legacy {
        let observed = match name {
            KEEPER => legacy_keeper(home, name, "keeper-owner")?,
            UPDATER => legacy_keeper(home, name, "keeper-updater-owner")?,
            STAGING => legacy_resident(home, name)?,
            SELECTION => {
                if let Some(owner) = legacy_keeper(home, name, "keeper-owner")? {
                    Some(owner)
                } else if let Some(owner) = legacy_keeper(home, name, "keeper-updater-owner")? {
                    Some(owner)
                } else {
                    legacy_resident(home, name)?
                }
            }
            _ => None,
        };
        let Some(observed) = observed else {
            return Ok(false);
        };
        let published = observation_path(home, name, observed.identity.pid);
        match files::read_state::<Record>(&published)? {
            Some(previous) if previous.identity == observed.identity => (previous, published),
            _ => {
                files::write_secret(&published, &serde_json::to_vec(&observed)?)?;
                return Ok(false);
            }
        }
    } else {
        return Ok(false);
    };
    if record.home != home.root().canonicalize()?
        || (record.observed && !observe_legacy)
        || record.identity.pid == std::process::id()
        || record.identity.state() != ProcessState::Live
        || now.saturating_sub(record.heartbeat) < EXPIRES_MS
    {
        return Ok(false);
    }
    let original = !cfg!(unix) || legacy_holds_lock(home, name, record.identity.pid);
    if !original {
        #[cfg(target_os = "linux")]
        if name != UPDATER || !retired_updater_lock(home, &record)? {
            return Ok(false);
        }
        #[cfg(not(target_os = "linux"))]
        return Ok(false);
    }
    // A resident's job is separately named; retaining it permits the same
    // bounded group/job stop used for ordinary release handover.
    let worker = files::read_state::<serde_json::Value>(&home.run().join("keeper-resident.json"))?;
    let job = worker
        .as_ref()
        .filter(|row| {
            serde_json::from_value::<ProcessIdentity>(row["identity"].clone())
                .ok()
                .as_ref()
                == Some(&record.identity)
        })
        .and_then(|row| row["job"].as_str());
    let Some(mut owner) = AdoptedProcess::open(
        record.identity.pid,
        Some(&record.identity.start_identity),
        |actual| {
            (original && located(actual).is_ok_and(|path| path == record.executable))
                || moved::program(&record.home, &record.identity, role(name)).as_ref()
                    == Some(&record.executable)
        },
        job,
    )?
    else {
        return Ok(false);
    };
    #[cfg(target_os = "linux")]
    if !original && !retired_updater_lock(home, &record)? {
        return Ok(false);
    }
    // COMPAT(2027-03-11): A renewed or replaced lease invalidates this recovery decision. Legacy
    // observations never overwrite the active owner's record.
    // Goes when supported upgrades, restores and rollbacks no longer need the old records.
    if files::read_state::<Record>(&published)?.as_ref() != Some(&record)
        || (record.observed
            && files::read_state::<Record>(&record_path)?
                .is_some_and(|current| current.identity.state() == ProcessState::Live))
    {
        return Ok(false);
    }
    let served = files::read_process::<kuvo_server::ServeRecord>(&home.run().join("serve.json"))
        .ok()
        .flatten()
        .is_some_and(|serve| serve.pid == record.identity.pid);
    if (name == STAGING || name == SELECTION) && (job.is_some() || served) {
        // Preserve the resident's holders even if a forgotten update stops it.
        let _ = crate::worker::announce_next(&home.run(), &record.identity);
    }
    eprintln!("Kuvo: an update lease expired ({name}); stopping its verified owner.");
    owner.stop_group(crate::worker::STOP_GRACE)?;
    // Process exit can be visible immediately before the kernel releases
    // its descriptors. Wait for the original lock, not just the PID.
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        match try_lock(home, name) {
            Ok(_lock) => {
                files::remove_file_synced(&record_path)?;
                clear_observations(home, name)?;
                return Ok(true);
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock && Instant::now() < until => {
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(false),
            Err(error) => return Err(error),
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{
        fs,
        os::unix::process::CommandExt,
        process::{Child, Command, Stdio},
    };

    pub(super) struct Started(pub(super) Child);
    impl Drop for Started {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn rental_recognizes_the_updater_after_its_program_and_lock_move() -> io::Result<()> {
        use std::io::Read;

        let scratch = tempfile::tempdir()?;
        let home = Home::new(scratch.path().join("home"))?;
        let program = home.root().join("rescue/kuvo-box");
        let lock = home.run().join(UPDATER);
        let owner = home.run().join("keeper-updater-owner");
        fs::create_dir_all(home.run())?;
        fs::create_dir_all(program.parent().unwrap())?;
        crate::test_program::copy("/bin/sh", &program)?;
        // flock execs the copied shell, so the PID, executable, arguments
        // and locked descriptor all belong to the same live process.
        fs::write(home.root().join("keep"), "printf '!'; read -r done\n")?;
        let start = |verb: &str| -> io::Result<Started> {
            let mut child = Started(Command::new("flock")
                .env_clear()
                .env("HOME", home.root())
                .current_dir(home.root())
                .args(["--no-fork", "--nonblock"])
                .arg(&lock)
                .arg(&program)
                .args(["keep", verb])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .process_group(0)
                .spawn()?);
            let mut ready = [0];
            child.0.stdout.take().unwrap().read_exact(&mut ready)?;
            Ok(child)
        };
        for verb in ["updates", "rescue"] {
            let updater = start(verb)?;
            let pid = updater.0.id();
            let identity = ProcessIdentity::read(pid)?.unwrap();
            files::write_secret(&owner, &serde_json::to_vec(&identity)?)?;
            assert_eq!(rental_updater(&home), Some(pid));

            let retired = scratch.path().join(verb);
            fs::create_dir(&retired)?;
            fs::rename(&program, retired.join("kuvo-box"))?;
            fs::rename(&lock, retired.join(UPDATER))?;
            crate::test_program::copy("/bin/sh", &program)?;
            fs::write(&lock, b"")?;
            assert_eq!(fs::read_link(format!("/proc/{pid}/exe"))?, retired.join("kuvo-box"));
            let descriptors = fs::read_dir(format!("/proc/{pid}/fd"))?;
            assert!(descriptors.flatten().any(|fd| {
                fs::read_link(fd.path()).is_ok_and(|path| path == retired.join(UPDATER))
            }));
            assert!(!legacy_holds_lock(&home, UPDATER, pid));
            assert_eq!(rental_updater(&home), Some(pid), "moved {verb} updater");
            assert!(legacy_keeper(&home, UPDATER, "keeper-updater-owner")?.is_none());

            let mut stale = identity;
            stale.start_identity.push('0');
            files::write_secret(&owner, &serde_json::to_vec(&stale)?)?;
            assert_eq!(rental_updater(&home), None, "reused PID");
            fs::write(&owner, b"{")?;
            assert_eq!(rental_updater(&home), None);
            fs::remove_file(&owner)?;
            assert_eq!(rental_updater(&home), None);
        }

        let other = start("work")?;
        let identity = ProcessIdentity::read(other.0.id())?.unwrap();
        files::write_secret(&owner, &serde_json::to_vec(&identity)?)?;
        assert_eq!(rental_updater(&home), None, "another command is work");
        Ok(())
    }

    // This process stands in for the earlier release's writer. It owns the
    // original kernel lock and never responds to a graceful stop.
    #[test]
    fn held_stage_process_stand_in() {
        let Ok(root) = std::env::var("KUVO_TEST_HELD_STAGE_HOME") else {
            return;
        };
        let home = Home::new(PathBuf::from(root)).unwrap();
        let name = if std::env::var_os("KUVO_TEST_HELD_SELECTION").is_some() {
            SELECTION
        } else {
            STAGING
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let _signal =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).unwrap();
            let _lease = if std::env::var_os("KUVO_TEST_HELD_STAGE_LEASE").is_some() {
                Some(Lease::take(&home, name).unwrap())
            } else {
                None
            };
            let _legacy = if _lease.is_none() {
                Some(locks::try_file_lock(&home.run().join(name)).unwrap())
            } else {
                None
            };
            fs::write(home.run().join("stage-blocker-ready"), b"").unwrap();
            std::future::pending::<()>().await;
        });
    }

    fn rehearse_hung_stage(leased: bool, name: &'static str) {
        let scratch = tempfile::tempdir().unwrap();
        let home = Home::new(scratch.path().join("home")).unwrap();
        fs::create_dir_all(home.run()).unwrap();
        let release: crate::Release = "versions/0.8.0-beta.57-123456789abc/bin".parse().unwrap();
        let program = release.executable(home.root());
        fs::create_dir_all(program.parent().unwrap()).unwrap();
        crate::test_program::copy(std::env::current_exe().unwrap(), &program).unwrap();
        fs::write(home.root().join(crate::SELECTOR), release.to_string()).unwrap();
        let mut command = Command::new(&program);
        command
            .env_clear()
            .env("HOME", scratch.path())
            .env("KUVO_TEST_HELD_STAGE_HOME", home.root())
            .args([
                "--exact",
                "lease::tests::held_stage_process_stand_in",
                "--nocapture",
            ])
            .stdin(Stdio::null())
            .process_group(0);
        if leased {
            command.env("KUVO_TEST_HELD_STAGE_LEASE", "1");
        }
        if name == SELECTION {
            command.env("KUVO_TEST_HELD_SELECTION", "1");
        }
        let mut child = Started(command.spawn().unwrap());
        let deadline = Instant::now() + Duration::from_secs(15);
        while !home.run().join("stage-blocker-ready").exists() {
            assert!(Instant::now() < deadline && child.0.try_wait().unwrap().is_none());
            std::thread::sleep(Duration::from_millis(20));
        }
        let identity = ProcessIdentity::read(child.0.id()).unwrap().unwrap();
        files::write_secret(
            &home.run().join("keeper-resident.json"),
            &serde_json::to_vec(&serde_json::json!({
                "identity":identity,"release":release.to_string(),"job":"stage-blocker"
            }))
            .unwrap(),
        )
        .unwrap();
        let now = clock(&home).unwrap();
        assert!(!recover_at(&home, name, true, now).unwrap());
        assert!(!recover_at(&home, name, true, now - EXPIRES_MS).unwrap());
        assert_eq!(identity.state(), ProcessState::Live);
        assert!(
            Lease::take(&home, name).is_err(),
            "the kernel lock must remain held"
        );
        let started = Instant::now();
        assert!(recover_at(&home, name, true, now + EXPIRES_MS + 1000).unwrap());
        assert!(started.elapsed() >= Duration::from_secs(8));
        assert_eq!(identity.state(), ProcessState::Stale);
        let _taken = Lease::take(&home, name).unwrap();
        assert_eq!(
            files::read_state::<Record>(&record_path(&home, name))
                .unwrap()
                .unwrap()
                .identity
                .pid,
            std::process::id()
        );
        eprintln!(
            "expired {} {name} owner stopped and lock reclaimed in {:?}",
            if leased { "leased" } else { "legacy" },
            started.elapsed()
        );
    }

    #[test]
    fn a_heartbeat_a_power_cut_left_half_written_stops_no_one() {
        let root = tempfile::tempdir().unwrap();
        let home = Home::new(root.path().to_owned()).unwrap();
        std::fs::create_dir_all(home.run()).unwrap();
        let record = record_path(&home, UPDATER);
        let read = || files::read_state::<Record>(&record).unwrap().unwrap();

        let lease = Lease::take(&home, UPDATER).unwrap();
        let first = read().heartbeat;
        lease.record.lock().unwrap().1 -= PULSE;
        std::thread::sleep(Duration::from_millis(5));
        lease.pulse().unwrap();
        assert!(read().heartbeat > first);
        drop(lease);

        for left in [&b""[..], b"{\"identity\":"] {
            std::fs::write(&record, left).unwrap();
            assert!(recover_at(&home, UPDATER, false, clock(&home).unwrap()).unwrap());
            assert!(!record.exists());
            std::fs::write(&record, left).unwrap();
            let _taken = Lease::take(&home, UPDATER).unwrap();
            assert_eq!(read().identity.pid, std::process::id());
        }
    }

    #[test]
    fn a_hung_leased_staging_writer_is_stopped_before_the_lock_is_reused() {
        rehearse_hung_stage(true, STAGING);
    }

    #[test]
    fn a_hung_predecessors_unmarked_staging_lock_is_recovered_after_observation() {
        rehearse_hung_stage(false, STAGING);
    }

    #[test]
    fn an_expired_selection_lease_cannot_prevent_switching() {
        rehearse_hung_stage(true, SELECTION);
    }
}

#[cfg(all(test, target_os = "linux"))]
mod moving_disk_tests;
