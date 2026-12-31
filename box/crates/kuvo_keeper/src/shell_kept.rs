//! A home its shell keeper runs (`kuvo-start`: Linux, WSL 2 and a machine's home on a Mac). While
//! Kuvo is marked off there the keeper starts nothing, but it doesn't stop the resident it started,
//! which runs in a session of its own: a removal stops that here. The keeper itself stays until the
//! removal is over. In WSL 2 it's what keeps the distribution running, and where a removal can't go
//! on, it starts Kuvo again once the mark goes.

use std::{ffi::OsStr, io, time::Duration};

use kuvo_os::{
    platform::Environment,
    process::{AdoptedProcess, ChildGroup, ProcessIdentity, Spawn},
};
use kuvo_server::ServeRecord;
use kuvo_store::{files, home::Home};

use crate::{Release, moved};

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
    keeps(pid)
}

/// The process of this number, where it's a shell keeper: after a restart it may be another program's.
fn keeps(pid: u32) -> Option<ProcessIdentity> {
    let process = ProcessIdentity::read(pid).ok().flatten()?;
    let keeps = match process.command_line() {
        Ok(line) => line?.args().windows(2).any(|args| {
            args[1] == "keep"
                && std::path::Path::new(&args[0]).file_name().is_some_and(|name| name == "kuvo-start" || name == ".kuvo-start-keeper")
        }),
        // (Not to be told: taken for one, so a removal waits for it.)
        Err(_) => true,
    };
    keeps.then_some(process)
}

/// Lets the keeper go: it leaves at its next round.
pub fn release(home: &Home) -> io::Result<()> {
    files::remove_file_synced(&home.run().join("box.pid"))
}

/// Stops the resident recorded here: that very process, which is this home's own `kuvo-box` and
/// holds its client lock. Marked off first, it stops its coding agents with it.
pub fn stop_resident(home: &Home, grace: Duration) -> io::Result<()> {
    let Some(record) = files::read_process::<ServeRecord>(&home.run().join("serve.json"))? else {
        return Ok(());
    };
    opened(home, record.pid)?.map_or(Ok(()), |mut resident| resident.stop(grace))
}

/// Stops the resident that's this process for its keeper to start the next, which takes up its coding
/// agents: false where it isn't one of this home's any more.
pub(crate) fn make_way(home: &Home, pid: u32, grace: Duration) -> io::Result<bool> {
    let Some(mut resident) = opened(home, pid)? else { return Ok(false) };
    // (Said before it's asked: one that still hears it stops its agents otherwise. Where that can't be
    // written, the next one couldn't write its files either: this one stays.)
    crate::worker::announce_next(&home.run(), resident.identity())?;
    resident.stop(grace)?;
    Ok(true)
}

/// The shell stops the outgoing resident by command line. A rental must
/// identify it for handover first, even if the disk has moved the executable.
pub(crate) fn outgoing(home: &Home, current: &Release) -> io::Result<Option<ProcessIdentity>> {
    let rental = cfg!(target_os = "linux") && kuvo_os::rental::rented(home.root());
    let record = match files::read_process::<ServeRecord>(&home.run().join("serve.json")) {
        Ok(Some(record)) => record,
        Err(error) if rental => return Err(error),
        _ => return Ok(None),
    };
    let resident = match ProcessIdentity::read(record.pid) {
        Ok(Some(resident)) => resident,
        Err(error) if rental => return Err(error),
        _ => return Ok(None),
    };
    if let Ok(expected) = current.executable(home.root()).canonicalize() {
        let actual = resident.executable_path().ok().flatten()
            .and_then(|path| path.canonicalize().ok());
        if actual.as_ref() == Some(&expected) {
            return Ok(Some(resident));
        }
        if rental && record.start_identity.as_ref().is_none_or(|start| start == &resident.start_identity)
            && moved::program(home.root(), &resident, moved::Role::Resident).as_ref() == Some(&expected)
        {
            return Ok(Some(resident));
        }
    }
    if rental && holds_home(home.root(), record.pid) {
        return Err(io::Error::other("Couldn't verify the running resident for handover"));
    }
    Ok(None)
}

fn holds_home(root: &std::path::Path, pid: u32) -> bool {
    let owner = format!("owner-{pid}-");
    std::fs::read_dir(root.join("run/.client-owner"))
        .into_iter()
        .flatten()
        .flatten()
        .any(|entry| entry.file_name().to_string_lossy().starts_with(&owner))
}

fn opened(home: &Home, pid: u32) -> io::Result<Option<AdoptedProcess>> {
    let root = home.root().canonicalize()?;
    AdoptedProcess::open(
        pid,
        None,
        |program| {
            let original = program.starts_with(&root)
                && program.file_name().is_some_and(|name| name.to_string_lossy().starts_with("kuvo-box"));
            let moved = || {
                let record = files::read_process::<ServeRecord>(&home.run().join("serve.json")).ok()??;
                if record.pid != pid { return None; }
                let identity = ProcessIdentity { pid, start_identity: record.start_identity? };
                moved::program(&root, &identity, moved::Role::Resident)
            };
            holds_home(&root, pid) && (original || moved().is_some())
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

/// `kuvo-start keep` at an agent's low priority, which it can't raise, asks for a keeper from here.
const ASKED: &str = "keeper.asked";
/// The request once it's taken up, so the one that asks knows to wait on: with the new keeper's number.
const TAKEN: &str = "keeper.taken";

/// Starts the keeper for one that was started from an agent's shell: this updater runs at the ordinary
/// priority, and so does what it starts. It never returns.
pub(crate) async fn start_when_asked(home: &Home) {
    let mut started: Vec<ChildGroup> = Vec::new();
    loop {
        tokio::time::sleep(crate::lease::pulse()).await;
        // (One that ended is let go of: its parent has to look.)
        started.retain(|keeper| !keeper.has_exited().unwrap_or(true));
        if kuvo_os::process::lowered() || home.run().join("off").exists() {
            continue;
        }
        match start_for_the_one_that_asks(home) {
            Ok(keeper) => started.extend(keeper),
            Err(error) => eprintln!("Starting Kuvo’s keeper: {error}"),
        }
    }
}

/// None where no keeper asks any more, or another runs by now: a request left behind starts nothing.
fn start_for_the_one_that_asks(home: &Home) -> io::Result<Option<ChildGroup>> {
    let (asked, taken) = (home.run().join(ASKED), home.run().join(TAKEN));
    let number = |path: &std::path::Path| files::text_of(path).and_then(|pid| pid.trim().parse().ok());
    if !asked.exists() {
        return Ok(None);
    }
    let asks = number(&asked).and_then(keeps);
    // (One that goes on through an update is the recorded keeper itself.)
    if asks.is_none() || keeper(home).is_some_and(|runs| Some(runs) != asks) {
        files::remove_file_synced(&asked)?;
        return Ok(None);
    }
    // (One started for another that asked is still coming up: it answers this one too.)
    if number(&taken).and_then(keeps).is_some_and(|coming| Some(coming) != asks) {
        return Ok(None);
    }
    // (The one that asks takes its request back the same way: only one of the two succeeds.)
    match std::fs::rename(&asked, &taken) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        renamed => renamed?,
    }
    let started = spawn(home).and_then(|started| {
        files::write_secret(&taken, started.identity().pid.to_string().as_bytes())?;
        Ok(started)
    });
    if started.is_err() {
        // (It waits for nothing then.)
        files::remove_file_synced(&taken)?;
    }
    started.map(Some)
}

/// `kuvo-start pause` from an agent's shell leaves this mark: what stops Kuvo there may start it again,
/// as a switch by hand does, and then nothing at the ordinary priority would be left to do so.
const FROM_AN_AGENT: &str = "paused.low";
const WAITS: std::time::Duration = std::time::Duration::from_secs(600);

/// After an agent's stop, an updater that let go of everything else waits a while to start the keeper.
pub(crate) async fn start_after_an_agents_stop(home: &Home) {
    let run = home.run();
    let mark = run.join(FROM_AN_AGENT);
    if kuvo_os::process::lowered() {
        return;
    }
    let until = tokio::time::Instant::now() + WAITS;
    while mark.exists() && !run.join("off").exists() && tokio::time::Instant::now() < until {
        match start_for_the_one_that_asks(home) {
            Ok(None) => {}
            Ok(Some(_)) => return,
            Err(error) => return eprintln!("Starting Kuvo’s keeper: {error}"),
        }
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    }
    // (Nobody waits any more: a later start doesn't count on it.)
    let _ = files::remove_file_synced(&mark);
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
    spawn(home).map(drop)
}

/// (Never the claim, which is used once.)
const RENTAL: [&str; 3] = ["KUVO_RENTAL_ID", "KUVO_RENTAL_BROKER", "KUVO_RENTAL_CGROUP_CONFINED"];

fn spawn(home: &Home) -> io::Result<ChildGroup> {
    let account = kuvo_os::files::parent(home.root())?;
    // (Nothing of the resident's own environment: only what the keeper has at a restart, and what a
    // sandbox's service gives it.)
    let mut env: Environment = std::env::vars_os()
        .filter(|(name, _)| name == OsStr::new("PATH") || RENTAL.iter().any(|kept| name == OsStr::new(kept)) || ["WSL_", "KUVO_TEST_"].iter().any(|kept| name.to_string_lossy().starts_with(kept)))
        .collect();
    env.insert("HOME".into(), account.as_os_str().into());
    let mut keeper = Spawn::new("/bin/sh", env);
    keeper.args = vec![crate::shell_keeper(&home.bin()).into_os_string(), "keep".into()];
    keeper.cwd = Some(home.root().to_owned());
    let log = std::fs::OpenOptions::new().create(true).append(true).open(home.run().join("keeper.log"))?;
    keeper.stdout = kuvo_os::process::Stdio::File(log.try_clone()?);
    keeper.stderr = kuvo_os::process::Stdio::File(log);
    let mut keeper = keeper.spawn()?;
    keeper.leave_running_on_drop();
    Ok(keeper)
}
