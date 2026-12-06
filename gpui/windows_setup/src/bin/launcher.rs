//! `Kuvo.exe`, the one path of Kuvo's Windows knows: its Start menu entry, its links and its
//! uninstall all run this, and it runs whichever version `current` names with what it was given. So
//! a new version changes nothing of Windows', and this rarely changes itself.

#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
fn main() {
    use std::{env, process::Command};

    use kuvo_windows_app::App;
    use windows::{
        Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, MB_ICONERROR, MB_OK, MessageBoxW},
        core::w,
    };

    let arguments: Vec<_> = env::args_os().skip(1).collect();
    let program = env::current_exe().ok().and_then(|own| App::at(own.parent()?).opens());
    let started = program.map(|program| {
        let mut command = Command::new(program);
        command.args(&arguments);
        // (Never from the app's own folder, which couldn't be replaced while it's open.)
        if let Some(home) = env::var_os("USERPROFILE") {
            command.current_dir(home);
        }
        command.spawn()
    });
    let Some(Ok(mut child)) = started else {
        // SAFETY: a plain message with strings of this program's own.
        unsafe { MessageBoxW(None, w!("Some of Kuvo’s files are missing. Download Kuvo from kuvo.run and run its setup again: it puts them back and keeps your sessions and settings."), w!("Kuvo"), MB_OK | MB_ICONERROR) };
        std::process::exit(1);
    };
    // (This was opened by a person's click; the app it opens may come to the front for it.)
    // SAFETY: a plain call with a process ID.
    let _ = unsafe { AllowSetForegroundWindow(child.id()) };
    // (Something it's asked to do, `--uninstall --quiet` say, is waited for and answered as the
    // app answers it. The app itself, opened, isn't.)
    if arguments.iter().any(|argument| argument.to_string_lossy().starts_with("--")) {
        std::process::exit(child.wait().ok().and_then(|status| status.code()).unwrap_or(1));
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("This is Kuvo's launcher on Windows.");
    std::process::exit(1);
}
