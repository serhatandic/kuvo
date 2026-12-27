//! A stand-in for the installed app, for `protocol/conformance/app-updates.test.mjs`: a real program in a
//! real version's folder, that opens nothing. What it is comes after its own bytes, as the test packs it:
//! a last line `stand-in <version> <how it opens>`. Never in a release.
//!
//! It opens as the app does (`Kuvo` while `previous` is there notes that it began), then `stays`,
//! `crashes`, or, asked for its version, `lies`. `--hold <app's folder>` holds the app's lock until its
//! input ends, as a setup does.
//!
//! On a Mac it's the program of a real bundle the test made (`mac`), opened by macOS, and does what the
//! app does there.

#[macro_use]
extern crate kuvo_log;

use std::{
    io::Read as _,
    path::Path,
    process::ExitCode,
    time::Duration,
};

use kuvo_installed_app::{ASKED, App};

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
    // (In a Mac's bundle it's said beside it, in Resources: a signed program can't have bytes after it.)
    let beside = own.parent().and_then(Path::parent).map(|contents| contents.join("Resources/test-stand-in"));
    let text = match beside.and_then(|beside| std::fs::read_to_string(beside).ok()) {
        Some(text) => text.trim().to_owned(),
        None => {
            let bytes = std::fs::read(&own).expect("its own bytes");
            let last = bytes.trim_ascii_end().rsplit(|byte| *byte == b'\n').next().unwrap_or_default();
            String::from_utf8_lossy(last).into_owned()
        }
    };
    let words: Vec<&str> = text.split(' ').collect();
    let ["stand-in", version, opens] = words[..] else {
        eprintln!("This stand-in wasn’t packed as a version.");
        return ExitCode::FAILURE;
    };
    if arguments.first().is_some_and(|first| first == ASKED) {
        println!("{}", if opens == "lies" { "0.0.1" } else { version });
        return if opens == "fails" { ExitCode::FAILURE } else { ExitCode::SUCCESS };
    }
    #[cfg(target_os = "macos")]
    if let Some(done) = mac::run(&own, &arguments, version, opens) {
        return done;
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

/// The stand-in in a Mac's bundle, which names the app's folder in `Contents/Resources/test-app-folder`.
/// It's opened by macOS, so nothing it's given comes in its environment: the test asks it in a file in the
/// app's folder (`test-<process>`) to `close`, `restart` (as Restart to Update does), `restart-stuck` (the same,
/// and it never goes) or `quit` (as ⌘Q does, with a version waiting). Run with `--another-account` it's a copy
/// that stays open and says nothing here, as another account's. `Contents/Resources/test-admin`, where it's there, stands in for an
/// administrator: what's run as one is run by it.
#[cfg(target_os = "macos")]
mod mac {
    use std::{
        path::{Path, PathBuf},
        process::{Command, ExitCode, Stdio},
        time::Duration,
    };

    use kuvo_installed_app::{App, mac};

    pub fn run(own: &Path, arguments: &[String], version: &str, opens: &str) -> Option<ExitCode> {
        let contents = own.parent()?.parent()?;
        let bundle = contents.parent()?.to_owned();
        let folder = std::fs::read_to_string(contents.join("Resources/test-app-folder")).ok()?;
        let app = if contents.join("Resources/test-admin").is_file() { App::mac_fixture(folder.trim()) } else { App::mac(folder.trim()) };
        let admin = |arguments: &[String]| match std::fs::read_to_string(contents.join("Resources/test-admin")) {
            Ok(script) => {
                let mut asks = Command::new(script.trim());
                asks.arg(own).arg(mac::AS_ADMIN).args(arguments);
                Some(asks)
            }
            Err(_) => mac::asks_for_admin(&mac::as_admin_command(own, arguments)),
        };
        let code = |code: i32| Some(ExitCode::from(u8::try_from(code).unwrap_or(1)));
        match arguments {
            [first, goes] if first == "--bring-back" => return code(mac::bring_back(&app, goes.parse().ok()?, true, &admin)),
            [first, goes] if first == "--put-in-place-after" => return code(mac::bring_back(&app, goes.parse().ok()?, false, &admin)),
            [only] if only == "--another-account" => loop {
                std::thread::sleep(Duration::from_secs(1));
            },
            [first, rest @ ..] if first == mac::AS_ADMIN && contents.join("Resources/test-admin").is_file() => {
                // (An administrator is another account.)
                use std::io::Write as _;
                let others = std::fs::File::options().create(true).append(true).open(app.folder().join("test-another-account"));
                writeln!(others.ok()?, "{}", std::process::id()).ok()?;
                return code(mac::put_in_place_as(App::mac_fixture, rest));
            }
            [first, rest @ ..] if first == mac::AS_ADMIN => return code(mac::put_in_place_as_admin(rest)),
            _ => {}
        }
        app.note_bundle(&bundle).expect("where it is");
        app.note_began(version).expect("its note");
        if opens == "crashes" {
            return Some(ExitCode::FAILURE);
        }
        std::thread::sleep(Duration::from_millis(300));
        if opens == "stays" {
            app.note_open(version, std::process::id()).expect("that it's open");
        }
        let asked = PathBuf::from(folder.trim()).join(format!("test-{}", std::process::id()));
        loop {
            std::thread::sleep(Duration::from_millis(100));
            let Ok(what) = std::fs::read_to_string(&asked) else { continue };
            let _ = std::fs::remove_file(&asked);
            let helper = match what.trim() {
                "restart" | "restart-stuck" => Some("--bring-back"),
                "quit" => Some("--put-in-place-after"),
                _ => None,
            };
            if let Some(helper) = helper {
                use std::os::unix::process::CommandExt as _;
                Command::new(own).arg(helper).arg(std::process::id().to_string()).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).process_group(0).spawn().expect("its helper");
            }
            while what.trim() == "restart-stuck" {
                std::thread::sleep(Duration::from_secs(1));
            }
            app.note_ended().expect("its note");
            return Some(ExitCode::SUCCESS);
        }
    }
}
