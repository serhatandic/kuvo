//! `kuvo-box uninstall-windows`: Kuvo's uninstall, from the release the app carries, where this PC's
//! own Kuvo isn't running to be asked (`kuvo/removal`). `describe` says what removing it does, in
//! the same words; `keep` and `all` hand it to the same worker and say how it went. `ended` says how
//! one went that this PC's own Kuvo handed over before it stopped.

use std::{
    ffi::OsStr,
    io,
    path::Path,
    process::ExitCode,
    time::Duration,
};

use kuvo_os::platform::Account;
use kuvo_services::settings::removal_while_stopped;
use kuvo_setup::leaving::{self, Choice, Job, Places};
use kuvo_store::home::Home;
use serde_json::{Value, json};

/// How long the worker has for Kuvo's folder: one with a lot in it takes a while to erase.
const REMOVING: Duration = Duration::from_secs(600);

/// What's asked of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Asked {
    Describe,
    /// With the number of worktrees whose changes go, where the person said so.
    Remove(Choice, Option<u64>),
    Ended(Choice),
}

pub fn run(asked: Asked, name: &OsStr) -> ExitCode {
    let answer = answer(asked, Path::new(name)).unwrap_or_else(|error| json!({"result": "failed", "message": error.to_string()}));
    println!("{answer}");
    if answer["result"] == "failed" || answer["result"] == "refused" { ExitCode::FAILURE } else { ExitCode::SUCCESS }
}

fn answer(asked: Asked, name: &Path) -> Result<Value, Box<dyn std::error::Error>> {
    if name.file_name() != Some(name.as_os_str()) {
        return Err(io::Error::other("The Kuvo home has an invalid path.").into());
    }
    let home = Home::new(crate::install_fresh::profile(&Account::current()?)?.join(name))?;
    let alone = Places::for_account()?;
    if let Asked::Ended(choice) = asked {
        alone.wait_ended(choice, REMOVING)?;
        return Ok(json!({"result": "done"}));
    }
    let nothing = alone.only_the_app()?;
    // (Its Kuvo answers for itself where it runs.)
    if !nothing && Places::for_home(home.root())?.still_running()?.contains(&"server") {
        return Ok(json!({"running": true}));
    }
    let unfinished = alone.unfinished()?;
    let sheet = crate::runtime()?.block_on(removal_while_stopped::describe(home.root(), nothing, unfinished));
    let Asked::Remove(choice, discard) = asked else { return Ok(sheet) };
    if let Some(why) = removal_while_stopped::refusal(&sheet, choice, discard) {
        return Ok(json!({"result": "refused", "message": why}));
    }
    if nothing {
        leaving::hand_over_app(&alone)?;
        alone.wait_ended(Choice::All, REMOVING)?;
        return Ok(json!({"result": "done"}));
    }
    leaving::forget_failed(home.root());
    leaving::hand_over(home.root(), &Job { choice, after: 0, backup: None, left_setup: false, format_version: 1 })?;
    alone.wait_ended(choice, REMOVING)?;
    Ok(json!({"result": "done"}))
}
