//! `Kuvo.exe`, the one path of Kuvo's Windows knows: its Start menu entry, its links and its
//! uninstall all run this, and it runs whichever version `current` names with what it was given. So
//! a new version changes nothing of Windows', and this rarely changes itself.

#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
fn main() {
    kuvo_windows_setup::system::use_system_libraries();
    use std::{env, process::Command, time::Duration};

    use kuvo_installed_app::{App, console, links};
    use windows::{
        Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, MB_ICONERROR, MB_ICONINFORMATION, MB_OK, MESSAGEBOX_STYLE, MessageBoxW},
        core::{HSTRING, w},
    };

    let says = |words: &str, kind: MESSAGEBOX_STYLE| {
        // SAFETY: a plain message with strings of this program's own.
        unsafe { MessageBoxW(None, &HSTRING::from(words), w!("Kuvo"), MB_OK | kind) };
        std::process::exit(1);
    };
    let arguments = links::given(env::args_os().skip(1).map(|argument| argument.to_string_lossy().into_owned()));
    let verb = arguments.first().is_some_and(|first| first.starts_with("--"));
    let app = env::current_exe().ok().and_then(|own| Some(App::at(own.parent()?)));
    if verb {
        console::join();
    } else if app.as_ref().is_some_and(|app| app.lock(Duration::from_secs(10)).is_ok_and(|lock| lock.is_none())) {
        // (Opened now, it would be taken away as it's used, or set this PC up again.)
        says("Kuvo is being installed or removed right now. Try again in a moment.", MB_ICONINFORMATION);
    }
    // (The version before it, where the current one won't start.)
    let started = app.and_then(|app| {
        app.openable().find_map(|program| {
            let mut command = Command::new(program);
            command.args(&arguments);
            // (Never from the app's own folder, which couldn't be replaced while it's open.)
            if let Some(home) = env::var_os("USERPROFILE") {
                command.current_dir(home);
            }
            command.spawn().ok()
        })
    });
    let Some(mut child) = started else {
        return says("Some of Kuvo’s files are missing. Download Kuvo from kuvo.run and run its setup again: it puts them back and keeps your sessions and settings.", MB_ICONERROR);
    };
    // (This was opened by a person's click; the app it opens may come to the front for it.)
    // SAFETY: a plain call with a process ID.
    let _ = unsafe { AllowSetForegroundWindow(child.id()) };
    // (Something it's asked to do, `--uninstall --quiet` say, is waited for and answered as the
    // app answers it. The app itself, opened, isn't.)
    if verb {
        std::process::exit(child.wait().ok().and_then(|status| status.code()).unwrap_or(1));
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("This is Kuvo's launcher on Windows.");
    std::process::exit(1);
}
