//! What Windows' tasks run: it starts this home's updater (`kuvo_keeper::starter`). Built elsewhere too, for
//! the tests.
#![cfg_attr(windows, windows_subsystem = "windows")]

use kuvo_keeper::starter::{self, Why};

fn main() {
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    let why = match arguments.first().and_then(|first| first.to_str()) {
        Some("--rescue") => Why::Rescue,
        Some("--next") => Why::Next,
        _ => Why::SignIn,
    };
    // (It's in its installation's `bin` or `rescue`.)
    let home = std::env::current_exe().ok().and_then(|own| Some(own.parent()?.parent()?.to_owned()));
    std::process::exit(home.and_then(|home| starter::run(&home, why).ok()).unwrap_or(1));
}
