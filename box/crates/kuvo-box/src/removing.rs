//! `kuvo-box remove-kuvo`: Kuvo removed from this computer, as its resident handed it over
//! (`kuvo/removal`, `kuvo_setup::leaving`). It runs outside the resident: it waits for the
//! resident that started it to finish its answer, stops the keeper and the resident for good,
//! takes the startup entries away, and then keeps or erases Kuvo's folder.

use std::{
    env,
    process::ExitCode,
    time::{Duration, Instant},
};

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
    let places = Places::for_home(home.root())?;
    // (The resident answers its client first, then goes when the keeper is told.)
    wait_gone(job.after, Duration::from_secs(5));
    // (Off: the keeper stops its resident for good, and nothing starts it again.)
    if let Err(error) = crate::runtime()?.block_on(kuvo_keeper::execute(
        home,
        env::vars_os().collect(),
        kuvo_keeper::Command::Off,
        std::future::pending(),
    )) {
        eprintln!("Stopping Kuvo’s keeper: {error}");
    }
    wait_gone(job.after, STOPPING);
    let mut startup = || leaving::remove_startup(home).map(drop);
    let deadline = Instant::now() + STOPPING;
    let result = loop {
        let running = leaving::still_running(home.root())?;
        if running.is_empty() || Instant::now() >= deadline {
            break leaving::finish(&places, job.choice, job.backup.as_ref(), &mut startup);
        }
        std::thread::sleep(Duration::from_millis(200));
    };
    // (Windows: this copy of the worker beside the folder goes once it has exited.)
    #[cfg(windows)]
    leaving::forget_worker();
    match result {
        Ok(report) => {
            println!("{}", serde_json::to_string(&report)?);
            Ok(ExitCode::SUCCESS)
        }
        Err(error) => {
            eprintln!("Removing Kuvo from this computer: {error}");
            // (What didn't happen is noted where the sheet reads it once Kuvo starts there again.)
            let note = serde_json::json!({"choice": job.choice, "problems": [error.to_string()]});
            let _ = kuvo_store::files::write_atomic(
                &home.root().join(leaving::FAILED),
                note.to_string().as_bytes(),
            );
            Ok(ExitCode::FAILURE)
        }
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
