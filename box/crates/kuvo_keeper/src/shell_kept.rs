//! A home its shell keeper runs (`kuvo-start`: Linux, WSL 2 and a machine's home on a Mac). While
//! Kuvo is marked off there the keeper starts nothing, but it doesn't stop the resident it started,
//! which runs in a session of its own: a removal stops that here. The keeper itself stays until the
//! removal is over. In WSL 2 it's what keeps the distribution running, and where a removal can't go
//! on, it starts Kuvo again once the mark goes.

use std::{ffi::OsStr, io, time::Duration};

use kuvo_os::{
    platform::Environment,
    process::{AdoptedProcess, ProcessIdentity, Spawn},
};
use kuvo_server::ServeRecord;
use kuvo_store::{files, home::Home};

/// Whether this home's keeper is the shell one: not the native keeper's, nor a Mac's own, which
/// Kuvo Helper runs. Both stop their resident themselves.
pub fn here(home: &Home) -> bool {
    crate::shell_keeper(&home.bin()).is_file()
        && !home.root().join(crate::SELECTOR).exists()
        && !kuvo_os::mac_box::mac_home(home.root())
}

/// Marks Kuvo off, the keeper left waiting.
pub fn mark_off(home: &Home) -> io::Result<()> {
    files::write_secret(&home.run().join("off"), b"")?;
    for needed in ["link.needed", "serve.needed"] {
        files::remove_file_synced(&home.run().join(needed))?;
    }
    Ok(())
}

/// The keeper waiting here, if it runs.
pub fn keeper(home: &Home) -> Option<ProcessIdentity> {
    let pid = files::text_of(&home.run().join("box.pid"))?.trim().parse().ok()?;
    ProcessIdentity::read(pid).ok().flatten()
}

/// Lets the keeper go: it leaves at its next round.
pub fn release(home: &Home) -> io::Result<()> {
    files::remove_file_synced(&home.run().join("box.pid"))
}

/// Stops the resident recorded here: that very process, which is this home's own `kuvo-box` and
/// holds its client lock. Marked off first, it stops its coding agents with it.
pub fn stop_resident(home: &Home, grace: Duration) -> io::Result<()> {
    let Some(record) = files::read(&home.run().join("serve.json"))? else {
        return Ok(());
    };
    let pid = serde_json::from_slice::<ServeRecord>(&record)?.pid;
    opened(home, pid)?.map_or(Ok(()), |mut resident| resident.stop(grace))
}

/// Stops the resident that's this process for its keeper to start the next, which takes up its coding
/// agents: false where it isn't one of this home's any more.
pub(crate) fn make_way(home: &Home, pid: u32, grace: Duration) -> io::Result<bool> {
    let Some(mut resident) = opened(home, pid)? else { return Ok(false) };
    // (Said before it's asked: one that still hears it stops its agents otherwise. Where it can't be
    // said, on a full disk, it gets no time to: its agents outlive it as they outlive a crash.)
    let grace = match crate::worker::announce_next(&home.run(), resident.identity()) {
        Ok(()) => grace,
        Err(error) => {
            eprintln!("Naming the resident that makes way: {error}");
            Duration::ZERO
        }
    };
    resident.stop(grace)?;
    Ok(true)
}

fn opened(home: &Home, pid: u32) -> io::Result<Option<AdoptedProcess>> {
    let root = home.root().canonicalize()?;
    let owner = format!("owner-{pid}-");
    AdoptedProcess::open(
        pid,
        None,
        |program| {
            program.starts_with(&root)
                && program.file_name().is_some_and(|name| name.to_string_lossy().starts_with("kuvo-box"))
                && std::fs::read_dir(root.join("run/.client-owner"))
                    .into_iter()
                    .flatten()
                    .flatten()
                    .any(|entry| entry.file_name().to_string_lossy().starts_with(&owner))
        },
        None,
    )
}

/// Stops the check of Kuvo's files the keeper began, if it's at it: it puts back what it finds missing,
/// the startup entries and Kuvo's folder among it. (Marked off, another does nothing.)
pub fn stop_repair(home: &Home, grace: Duration) -> io::Result<()> {
    let Some(pid) = files::text_of(&home.run().join("repair.pid")).and_then(|pid| pid.trim().parse().ok()).filter(|pid| *pid != std::process::id()) else {
        return Ok(());
    };
    let root = home.root().canonicalize()?;
    // (While its shell hasn't become it yet, it finds Kuvo marked off.)
    let repair = match AdoptedProcess::open(pid, None, |program| program.starts_with(&root) && program.file_name().is_some_and(|name| name.to_string_lossy().starts_with("kuvo-box")), None) {
        // (Its note stays after it: the number may be another account's program by now.)
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => None,
        repair => repair?,
    };
    repair.map_or(Ok(()), |mut repair| repair.stop(grace))
}

/// Starts this home's shell keeper again, as it starts with the computer, and leaves it running.
pub async fn start(home: &Home) -> io::Result<()> {
    // (In WSL 2 it's Windows' sign-in task's; where Windows doesn't answer, it runs without it.)
    #[cfg(target_os = "linux")]
    if home.run().join("wsl-task").exists() {
        match crate::wsl_task::WslTask::for_home(home).await {
            Ok(None) => {}
            Ok(Some(task)) => match task.register(home).await {
                Ok(()) => return Ok(()),
                Err(error) => eprintln!("Starting Windows’ sign-in task: {error}"),
            },
            Err(error) => eprintln!("Finding Windows’ sign-in task: {error}"),
        }
    }
    let account = kuvo_os::files::parent(home.root())?;
    // (Nothing of the resident's own environment: only what the keeper has at a restart.)
    let mut env: Environment = std::env::vars_os()
        .filter(|(name, _)| name == OsStr::new("PATH") || ["WSL_", "KUVO_TEST_"].iter().any(|kept| name.to_string_lossy().starts_with(kept)))
        .collect();
    env.insert("HOME".into(), account.as_os_str().into());
    let mut keeper = Spawn::new("/bin/sh", env);
    keeper.args = vec![crate::shell_keeper(&home.bin()).into_os_string(), "keep".into()];
    keeper.cwd = Some(home.root().to_owned());
    keeper.spawn()?.leave_running_on_drop();
    Ok(())
}
