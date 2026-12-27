//! `kuvo-box remove-kuvo`: Kuvo removed from this computer, as its resident handed it over
//! (`kuvo/removal`, `kuvo_setup::leaving`). It runs outside the resident: it waits for the
//! resident that started it to finish its answer, stops the keeper and the resident for good,
//! takes the startup entries away, and then keeps or erases Kuvo's folder.

use std::{
    env, io,
    process::ExitCode,
    time::{Duration, Instant},
};

#[cfg(unix)]
use kuvo_keeper::shell_kept;
use kuvo_os::process::{ProcessIdentity, ProcessState};
use kuvo_setup::leaving::{self, Job, Places};
use kuvo_store::home::Home;

use crate::Outcome;

/// How long the keeper and the resident have to stop.
const STOPPING: Duration = Duration::from_secs(60);

pub fn run(home: &Home) -> Outcome {
    let Some(job) = Job::read(home.root())? else {
        eprintln!("No removal was asked on this computer.");
        return Ok(ExitCode::FAILURE);
    };
    // (Another that's at it already goes on, with its notes.)
    #[cfg(unix)]
    let removing = hold(home)?;
    #[cfg(unix)]
    let keeper = shell_kept::here(home).then(|| shell_kept::keeper(home));
    // (Its places are read while its folder is there to say them.)
    let removed = Places::for_home(home.root());
    let result = removed.as_ref().map_err(|error| io::Error::new(error.kind(), error.to_string())).and_then(|places| remove(home, &job, places.clone()));
    // (Windows: this copy of the worker beside the folder goes once it has exited.)
    #[cfg(windows)]
    leaving::forget_worker(job.choice == leaving::Choice::All && result.is_ok());
    match result {
        Ok(report) => {
            // (The folder kept: its keeper has nothing more to wait for.)
            #[cfg(unix)]
            if keeper.is_some()
                && home.run().is_dir()
                && let Err(error) = shell_kept::release(home)
            {
                eprintln!("Stopping Kuvo’s keeper: {error}");
            }
            println!("{}", serde_json::to_string(&report)?);
            // (It's removed: what waits for that goes on, and so does a new install.)
            #[cfg(unix)]
            {
                drop(removing);
                let places = Places::for_account()?;
                places.after_the_app(job.choice)?;
                #[cfg(target_os = "macos")]
                if let Ok(places) = &removed {
                    places.after_the_mac_app(job.choice)?;
                }
                places.forget_noted();
            }
            Ok(ExitCode::SUCCESS)
        }
        Err(error) => {
            eprintln!("Removing Kuvo from this computer: {error}");
            let startable = leaving::give_up(home.root(), &job, &error);
            // (Kuvo Helper runs a Mac's own, and has gone: nothing else starts it again.)
            #[cfg(target_os = "macos")]
            if startable
                && keeper.is_none()
                && let Ok(places) = &removed
                && let Err(error) = places.start_again()
            {
                eprintln!("Starting Kuvo again: {error}");
            }
            // (The keeper that waited starts Kuvo now; one that has gone is started again.)
            #[cfg(unix)]
            if startable
                && let Some(keeper) = keeper
                && !keeper.is_some_and(|keeper| keeper.state() == ProcessState::Live)
                && let Err(error) = crate::runtime()?.block_on(shell_kept::start(home))
            {
                eprintln!("Starting Kuvo again: {error}");
            }
            #[cfg(unix)]
            if !startable {
                Places::for_account()?.forget_noted();
            }
            #[cfg(not(unix))]
            let _ = startable;
            Ok(ExitCode::FAILURE)
        }
    }
}

/// How long the worker has to end: a folder with a lot in it takes a while to erase.
#[cfg(target_os = "macos")]
const REMOVING: Duration = Duration::from_secs(600);

/// `kuvo-box removal-ended`: waits for the removal that this Mac's Kuvo handed over before it stopped, and
/// says how it ended to its app, which goes to the Trash last.
#[cfg(target_os = "macos")]
pub fn ended(choice: leaving::Choice) -> ExitCode {
    let ended = Places::for_account().and_then(|places| {
        let left = places.wait_ended(choice, REMOVING)?;
        let shown = kuvo_services::config::shown_root(&places.home);
        Ok((!left.is_empty()).then(|| {
            let done = match choice {
                leaving::Choice::Keep => format!("Your sessions and bots stay in {shown}."),
                leaving::Choice::All => "Everything else Kuvo kept on this Mac is gone.".to_owned(),
            };
            format!("{done} {}", left.join(" "))
        }))
    });
    let (answer, code) = match ended {
        Ok(None) => (serde_json::json!({"result": "done"}), ExitCode::SUCCESS),
        Ok(Some(line)) => (serde_json::json!({"result": "done", "line": line}), ExitCode::SUCCESS),
        Err(error) if error.kind() == io::ErrorKind::TimedOut => (serde_json::json!({"result": "failed", "message": error.to_string()}), ExitCode::FAILURE),
        // (Its worker starts Kuvo again.)
        Err(error) => {
            let again = "To try again, choose Remove once Kuvo has started here. If it doesn’t start, quit the app and open it again.";
            (serde_json::json!({"result": "failed", "message": format!("{} {again}", leaving::told(&error))}), ExitCode::FAILURE)
        }
    };
    println!("{answer}");
    code
}

/// The removal's mark, held. (Whoever looks whether one is under way holds it for a moment.)
#[cfg(unix)]
fn hold(home: &Home) -> io::Result<kuvo_store::locks::FileLock> {
    let until = Instant::now() + Duration::from_secs(3);
    loop {
        match leaving::hold(home.root()) {
            Err(error) if error.kind() == io::ErrorKind::WouldBlock && Instant::now() < until => std::thread::sleep(Duration::from_millis(50)),
            held => return held,
        }
    }
}

#[cfg_attr(not(unix), allow(unused_mut))]
fn remove(home: &Home, job: &Job, mut places: Places) -> io::Result<leaving::Report> {
    // (No install puts the app back while it's being taken away.)
    #[cfg(windows)]
    let _changing = places.changing();
    #[cfg(unix)]
    let _changing = places.changing()?;
    // (The resident answers its client first, then goes when the keeper is told.)
    wait_gone(job.after, Duration::from_secs(5));
    #[cfg(unix)]
    {
        places.keeper_waits = shell_kept::here(home);
    }
    stop(home, places.keeper_waits)?;
    wait_gone(job.after, STOPPING);
    let mut startup = || leaving::remove_startup(home).map(drop);
    let deadline = Instant::now() + STOPPING;
    while !places.still_running()?.is_empty() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(200));
        // (One its keeper was starting just as it was marked off.)
        #[cfg(unix)]
        if places.keeper_waits {
            stop_resident(home);
        }
    }
    leaving::finish(&places, job.choice, job.backup.as_ref(), &mut startup)
}

/// Kuvo stopped for good, and nothing starts it again: by its keeper, or here where the shell
/// keeper runs it, which only waits.
fn stop(home: &Home, _keeper_waits: bool) -> io::Result<()> {
    #[cfg(unix)]
    if _keeper_waits {
        shell_kept::mark_off(home)?;
        stop_resident(home);
        shell_kept::stop_repair(home, STOPPING)?;
        return Ok(());
    }
    if let Err(error) = crate::runtime()?.block_on(kuvo_keeper::execute(
        home,
        env::vars_os().collect(),
        kuvo_keeper::Command::Off,
        std::future::pending(),
    )) {
        eprintln!("Stopping Kuvo’s keeper: {error}");
    }
    Ok(())
}

#[cfg(unix)]
fn stop_resident(home: &Home) {
    if let Err(error) = shell_kept::stop_resident(home, STOPPING) {
        eprintln!("Stopping Kuvo here: {error}");
    }
}

/// Waits until the process `pid` has gone, for at most `limit`.
fn wait_gone(pid: u32, limit: Duration) {
    let deadline = Instant::now() + limit;
    while Instant::now() < deadline
        && ProcessIdentity::read(pid).is_ok_and(|live| live.is_some_and(|live| live.state() == ProcessState::Live))
    {
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// `kuvo-box remove-app`: the app taken off a PC that has no Kuvo set up.
#[cfg(windows)]
pub fn app_alone() -> Outcome {
    let places = Places::for_account()?;
    let result = leaving::remove_app_alone(&places);
    if let Err(error) = &result {
        let job = Job { choice: leaving::Choice::All, after: 0, backup: None, left_setup: false, format_version: 1 };
        leaving::give_up(&places.home, &job, error);
    }
    leaving::forget_worker(result.is_ok());
    println!("{}", serde_json::to_string(&result?)?);
    Ok(ExitCode::SUCCESS)
}
