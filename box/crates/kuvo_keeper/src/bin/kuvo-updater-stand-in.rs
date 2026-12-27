//! An updater that doesn't work (or a box), for `protocol/conformance/updater-itself.test.mjs`: a real program in
//! a real release. How it's broken comes after its own bytes, in a last line `stand-in <how>`. It always
//! answers that it starts. Then it `crashes`, or is `blind`: a whole updater, but for the release feed. Never
//! in a release.

#[macro_use]
extern crate kuvo_log;

use std::process::ExitCode;

use kuvo_keeper::Command;
use kuvo_os::platform::Environment;
use kuvo_store::home::Home;

fn main() -> ExitCode {
    let bytes = std::fs::read(std::env::current_exe().expect("its own path")).expect("its own bytes");
    let last = bytes.trim_ascii_end().rsplit(|byte| *byte == b'\n').next().unwrap_or_default();
    let asked: Vec<String> = std::env::args().skip(1).collect();
    if asked == ["keep", "probe"] {
        println!("{}", kuvo_keeper::rescue::PROBE_ANSWER);
        return ExitCode::SUCCESS;
    }
    if asked.first().is_some_and(|asked| asked == "selftest") {
        println!("ok");
        return ExitCode::SUCCESS;
    }
    if last != b"stand-in blind" {
        return ExitCode::FAILURE;
    }
    // SAFETY: nothing else runs yet.
    unsafe { std::env::set_var("KUVO_TEST_RELEASE_FEED", "http://127.0.0.1:9/boxes.json") };
    let env: Environment = std::env::vars_os().collect();
    let home = Home::new(std::env::var_os("KUVO_HOME").expect("a home").into()).expect("a home");
    let command = match asked.get(1).map(String::as_str) {
        Some("handover") => Command::Handover,
        Some("updates") => Command::Updates,
        _ => Command::Run,
    };
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("a runtime");
    match runtime.block_on(kuvo_keeper::execute(&home, env, command, std::future::pending())) {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}
