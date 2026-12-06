//! `kuvo-box uninstall-windows`: Kuvo's uninstall, from the release the app carries, where this PC's
//! own Kuvo isn't running to be asked (`kuvo/removal`). `describe` says what removing it does, in
//! the same words; `keep` and `all` hand it to the same worker and say how it went.

use std::{
    ffi::OsStr,
    io,
    path::Path,
    process::ExitCode,
    time::{Duration, Instant},
};

use kuvo_os::platform::Account;
use kuvo_services::settings::removal_while_stopped;
use kuvo_setup::leaving::{self, Choice, Job, Places};
use kuvo_store::home::Home;
use serde_json::{Value, json};

/// How long the worker has for Kuvo's folder: one with a lot in it takes a while to erase.
const REMOVING: Duration = Duration::from_secs(600);

pub fn run(choice: Option<Choice>, name: &OsStr, discard: Option<u64>) -> ExitCode {
    let answer = answer(choice, Path::new(name), discard).unwrap_or_else(|error| json!({"result": "failed", "message": error.to_string()}));
    println!("{answer}");
    if answer["result"] == "failed" || answer["result"] == "refused" { ExitCode::FAILURE } else { ExitCode::SUCCESS }
}

fn answer(choice: Option<Choice>, name: &Path, discard: Option<u64>) -> Result<Value, Box<dyn std::error::Error>> {
    if name.file_name() != Some(name.as_os_str()) {
        return Err(io::Error::other("The Kuvo home has an invalid path.").into());
    }
    let home = Home::new(crate::install_fresh::profile(&Account::current()?)?.join(name))?;
    let alone = Places::for_account()?;
    let nothing = alone.only_the_app()?;
    // (Its Kuvo answers for itself where it runs.)
    if !nothing && Places::for_home(home.root())?.still_running()?.contains(&"server") {
        return Ok(json!({"running": true}));
    }
    let sheet = crate::runtime()?.block_on(removal_while_stopped::describe(home.root(), nothing));
    let Some(choice) = choice else { return Ok(sheet) };
    if let Some(why) = removal_while_stopped::refusal(&sheet, choice, discard) {
        return Ok(json!({"result": "refused", "message": why}));
    }
    if nothing {
        leaving::hand_over_app(&alone)?;
        return Ok(json!({"result": "done"}));
    }
    let _ = kuvo_store::files::remove_file_synced(&home.root().join(leaving::FAILED));
    leaving::hand_over(home.root(), &Job { choice, after: 0, backup: None, format_version: 1 })?;
    // (Its folder kept or gone is what's waited for: the app itself goes once its windows have.)
    let until = Instant::now() + REMOVING;
    loop {
        if let Some(problem) = leaving::failed(home.root()) {
            return Ok(json!({"result": "failed", "message": problem}));
        }
        let done = match choice {
            Choice::Keep => !home.root().join(leaving::JOB).exists(),
            Choice::All => !home.root().exists(),
        };
        if done {
            return Ok(json!({"result": "done"}));
        }
        if Instant::now() >= until {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "Kuvo hasn’t finished removing itself. Look again later.").into());
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}
