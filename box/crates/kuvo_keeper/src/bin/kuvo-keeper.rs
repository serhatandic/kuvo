//! A keeper executable independent of the resident and its dependencies.

#[macro_use]
extern crate kuvo_log;

use std::{env, io, process::ExitCode};

use kuvo_keeper::{Command, SELECTOR, build_stamp};
use kuvo_os::platform::{Account, Environment, Platform};
use kuvo_store::home::Home;

fn main() -> ExitCode {
    build_stamp::retain();
    if env::args_os().skip(1).eq(["--build-stamp"]) {
        println!("{}", build_stamp::COMMIT.unwrap_or("development"));
        return ExitCode::SUCCESS;
    }
    kuvo_os::process::run_at_ordinary_priority();
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("kuvo-keeper: {error}");
            if kuvo_keeper::own::not_now(&error) { ExitCode::from(kuvo_keeper::own::NOT_NOW) } else { ExitCode::FAILURE }
        }
    }
}

fn run() -> io::Result<()> {
    let env: Environment = env::vars_os().collect();
    let profile = Account::current()?.home_folder(Platform::current(), &env)?;
    let root = env
        .get(std::ffi::OsStr::new("KUVO_HOME"))
        .map_or_else(|| profile.join(".kuvo-code"), std::path::PathBuf::from);
    let home = Home::new(root)?;
    // COMPAT(2027-03-11): Unix legacy installations still delegate the release trial to the shell
    // supervisor. Scheduled rescue additionally respects deliberate stops.
    // Goes when all supported peers, clients and rollback releases use the replacement.
    let args: Vec<_> = env::args().skip(1).collect();
    let command = if args == ["keep", "rescue"] {
        Command::Rescue
    } else if args == ["keep", "probe"] {
        Command::Probe
    } else if args == ["keep", "updates"] {
        // (How a keeper hands updates to the one it adopted.)
        Command::Updates
    } else if args == ["keep", "judge"] {
        Command::Judge
    } else if args == ["keep", "handover"] {
        Command::Handover
    } else if home.root().join(SELECTOR).is_file() {
        Command::Run
    } else {
        Command::Updates
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(kuvo_keeper::execute(
        &home,
        env,
        command,
        std::future::pending(),
    ))
}
