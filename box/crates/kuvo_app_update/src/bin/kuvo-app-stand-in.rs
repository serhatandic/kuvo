//! A stand-in for the installed app, for `protocol/conformance/app-updates.test.mjs`: a real program in a
//! real version's folder, that opens nothing. What it is comes after its own bytes, as the test packs it:
//! a last line `stand-in <version> <how it opens>`. Never in a release.
//!
//! It opens as the app does (`Kuvo` while `previous` is there notes that it began), then `stays`,
//! `crashes`, or, asked for its version, `lies`. `--hold <app's folder>` holds the app's lock until its
//! input ends, as a setup does.

use std::{
    io::Read as _,
    path::Path,
    process::ExitCode,
    time::Duration,
};

use kuvo_app_update::ASKED;
use kuvo_installed_app::App;

fn main() -> ExitCode {
    let own = std::env::current_exe().expect("its own path");
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    if let [hold, folder] = &arguments[..]
        && hold == "--hold"
    {
        let _held = App::at(Path::new(folder)).lock(Duration::from_secs(10)).expect("a lock").expect("nothing else holds it");
        eprintln!("held");
        let _ = std::io::stdin().read_to_end(&mut Vec::new());
        return ExitCode::SUCCESS;
    }
    let bytes = std::fs::read(&own).expect("its own bytes");
    let last = bytes.trim_ascii_end().rsplit(|byte| *byte == b'\n').next().unwrap_or_default();
    let text = String::from_utf8_lossy(last).into_owned();
    let words: Vec<&str> = text.split(' ').collect();
    let ["stand-in", version, opens] = words[..] else {
        eprintln!("This stand-in wasn’t packed as a version.");
        return ExitCode::FAILURE;
    };
    if arguments.first().is_some_and(|first| first == ASKED) {
        println!("{}", if opens == "lies" { "0.0.1" } else { version });
        return if opens == "fails" { ExitCode::FAILURE } else { ExitCode::SUCCESS };
    }
    if let Some(app) = App::around(&own) {
        app.note_began(version).expect("its note");
    }
    if opens == "crashes" {
        return ExitCode::FAILURE;
    }
    println!("open {version}");
    let _ = std::io::stdin().read_to_end(&mut Vec::new());
    if let Some(app) = App::around(&own) {
        app.note_ended().expect("its note");
    }
    ExitCode::SUCCESS
}
