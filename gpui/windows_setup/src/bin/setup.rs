//! `KuvoSetup.exe`: installs Kuvo for this account and opens it. Run again it updates or repairs.
//!
//! - `--quiet`: no window, and Kuvo isn't opened (but where it was open, it's opened again). What
//!   happened is said on standard output, and by how it ends: 0 installed, 1 not, 2 asked wrongly,
//!   3 a newer Kuvo is installed, 4 this isn't Windows 11.
//! - `--older`: installs this version even where a newer one is installed.

#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
fn main() {
    std::process::exit(setup::main());
}

#[cfg(not(windows))]
fn main() {
    eprintln!("This is Kuvo's setup on Windows.");
    std::process::exit(1);
}

#[cfg(windows)]
mod setup {
    use std::{
        io::{self, Write as _},
        thread,
        time::{Duration, Instant},
    };

    use kuvo_windows_app::{App, processes};
    use kuvo_windows_setup::{
        install::{self, Failure, Follow, Installed},
        payload::{CARRIED, Payload},
        system,
        window::{self, Answers, Follower, Shows},
    };

    /// How long a removal that's finishing has to finish.
    const FINISHING: Duration = Duration::from_secs(90);
    /// How long Kuvo has to show its window once it's opened.
    const OPENING: Duration = Duration::from_secs(40);

    const CLOSE: u16 = 1;
    const AGAIN: u16 = 2;
    const OLDER: u16 = 3;
    const OPEN: u16 = 4;

    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    struct Asked {
        quiet: bool,
        older: bool,
    }

    pub fn main() -> i32 {
        let mut asked = Asked::default();
        for argument in std::env::args().skip(1) {
            match argument.as_str() {
                "--quiet" => asked.quiet = true,
                "--older" => asked.older = true,
                _ => {
                    say("usage: KuvoSetup [--quiet] [--older]");
                    return 2;
                }
            }
        }
        if asked.quiet { quiet(asked.older) } else { windowed(asked.older) }
    }

    /// Said where there's somewhere to say it: a setup that's clicked has no console.
    fn say(words: &str) {
        let _ = writeln!(io::stdout(), "{words}");
    }

    fn quiet(older: bool) -> i32 {
        struct Quietly;
        impl Follow for Quietly {
            fn at(&mut self, _: f64) {}
            fn cancelled(&self) -> bool {
                false
            }
        }
        match installed(older, &mut Quietly) {
            Ok(Installed { app, was_open }) => {
                say(&format!("Kuvo {} is installed in {}.", install::installed(&app).unwrap_or_default(), app.folder().display()));
                if was_open {
                    let _ = system::open(&app);
                }
                0
            }
            Err(trouble) => {
                let Said { title, body, .. } = trouble.said();
                say(&format!("{title}. {body}"));
                trouble.ends_with()
            }
        }
    }

    /// Why it isn't installed.
    enum Trouble {
        /// This PC runs an older Windows, by its name.
        OldWindows(String),
        /// Another setup, or a removal, is at it and didn't end.
        Busy,
        Failed(Failure),
    }

    struct Said {
        title: String,
        body: String,
        buttons: Vec<(String, u16)>,
    }

    impl Trouble {
        fn ends_with(&self) -> i32 {
            match self {
                Trouble::OldWindows(_) => 4,
                Trouble::Failed(Failure::Newer(_)) => 3,
                _ => 1,
            }
        }

        /// What happened and what to do, in plain words.
        fn said(&self) -> Said {
            let version = Payload::read(CARRIED).map_or("this version", |payload| payload.version);
            let close = || ("Close".to_owned(), CLOSE);
            let again = || vec![("Try Again".to_owned(), AGAIN), close()];
            let not = "Kuvo wasn’t installed";
            let unchanged = "Nothing was changed on this PC.";
            let (title, body, buttons) = match self {
                Trouble::OldWindows(name) => ("Kuvo needs Windows 11".to_owned(), format!("This PC has {name}, so Kuvo can’t be installed on it. {unchanged}"), vec![close()]),
                Trouble::Busy => (not.to_owned(), format!("Kuvo is being installed or removed on this PC already. Wait until that’s done, then try again. {unchanged}"), again()),
                Trouble::Failed(Failure::Newer(there)) => ("A newer Kuvo is installed".to_owned(), format!("This PC has Kuvo {there}. This setup has the older {version}, so nothing was changed."), vec![("Open Kuvo".to_owned(), OPEN), ("Install the Older One".to_owned(), OLDER)]),
                Trouble::Failed(Failure::Open) => ("Kuvo is still open".to_owned(), format!("It didn’t close when the setup asked it to. Close Kuvo, then try again. {unchanged}"), again()),
                Trouble::Failed(Failure::Space { needed, free }) => ("There isn’t enough space".to_owned(), format!("Kuvo needs {} free, and this disk has {}. Free up some space, then try again. {unchanged}", megabytes(*needed, true), megabytes(*free, false)), again()),
                Trouble::Failed(Failure::Broke(doing, error)) => (not.to_owned(), format!("The setup couldn’t {doing}: {} {unchanged}", why(error)), again()),
                Trouble::Failed(Failure::Cancelled) => (not.to_owned(), unchanged.to_owned(), again()),
            };
            Said { title, body, buttons }
        }
    }

    fn megabytes(bytes: u64, up: bool) -> String {
        const MB: u64 = 1024 * 1024;
        format!("{} MB", if up { bytes.div_ceil(MB) } else { bytes / MB })
    }

    /// Why Windows refused, with what to do about the reasons people meet.
    fn why(error: &io::Error) -> String {
        let code = error.raw_os_error();
        match code {
            // Access is denied; it's in use by another program.
            Some(5 | 32) => "Windows didn’t allow it. A security program may be holding the file, or this account may not be allowed to install apps. Wait a moment, then try again.".into(),
            // The disk is full.
            Some(39 | 112) => "the disk is full. Free up some space, then try again.".into(),
            // Blocked as a virus, by a policy, or by Smart App Control.
            Some(225 | 1260 | 4551) => "Windows Security blocked it. Download Kuvo again from kuvo.run, then try again.".into(),
            // (A file in its folder's place, which no other try gets past.)
            _ if App::of_this_account().is_ok_and(|app| app.folder().is_file()) => "a file called Kuvo is where its folder goes, in AppData\\Local\\Programs. Move or delete it, then try again.".into(),
            _ if error.kind() == io::ErrorKind::InvalidData || error.kind() == io::ErrorKind::UnexpectedEof => "this setup isn’t whole. Download Kuvo again from kuvo.run, then try again.".into(),
            _ => {
                let said = error.to_string();
                // (Windows' own words come with their number: "… (os error 3)".)
                let said = said.split(" (os error").next().unwrap_or_default().trim_end_matches('.');
                format!("{said}{}. Try again.", code.map(|code| format!(" (error {code})")).unwrap_or_default())
            }
        }
    }

    /// Installs, once nothing else is changing the app.
    fn installed(older: bool, follow: &mut dyn Follow) -> Result<Installed, Trouble> {
        if let Some(name) = system::older_windows() {
            return Err(Trouble::OldWindows(name));
        }
        let broke = |doing| move |error| Trouble::Failed(Failure::Broke(doing, error));
        let payload = Payload::read(CARRIED).map_err(broke("read the app it carries"))?;
        let app = App::of_this_account().map_err(broke("find where to install"))?;
        let locked = broke("see whether Kuvo is being removed");
        let lock = match app.lock(Duration::ZERO).map_err(&locked)? {
            Some(lock) => Some(lock),
            // (A removal that's done waits for its own window to be closed.)
            None => {
                let _ = app.close(Duration::from_secs(5));
                app.lock(FINISHING).map_err(&locked)?
            }
        };
        let Some(_lock) = lock else { return Err(Trouble::Busy) };
        install::install(&app, &payload, older, follow).map_err(Trouble::Failed)
    }

    fn windowed(older: bool) -> i32 {
        if window::bring_open_one() {
            return 0;
        }
        let follower = Follower::new();
        let shows = working();
        Working(follower.clone()).start(older);
        if window::run(shows, follower.clone(), Box::new(Working(follower))).is_ok() { 0 } else { 1 }
    }

    fn working() -> Shows {
        let carried = Payload::read(CARRIED).map(|payload| payload.version).ok();
        let there = App::of_this_account().ok().and_then(|app| install::installed(&app));
        let doing = match (&there, carried) {
            (None, _) => "Installing Kuvo…",
            (Some(there), Some(carried)) if there == carried => "Repairing Kuvo…",
            _ => "Updating Kuvo…",
        };
        Shows::Work { title: doing.to_owned(), line: carried.map(|version| format!("Version {version}")).unwrap_or_default() }
    }

    /// The setup at work behind its window.
    struct Working(Follower);

    impl Follow for Working {
        fn at(&mut self, part: f64) {
            self.0.at(part);
        }

        fn cancelled(&self) -> bool {
            self.0.cancelled()
        }
    }

    impl Working {
        fn start(&self, older: bool) {
            let follower = self.0.clone();
            thread::spawn(move || {
                let shows = match installed(older, &mut Working(follower.clone())) {
                    Ok(Installed { app, .. }) => opened(&app, &follower),
                    Err(Trouble::Failed(Failure::Cancelled)) => Shows::Gone,
                    Err(trouble) => {
                        let Said { title, body, buttons } = trouble.said();
                        Shows::Said { title, body, buttons }
                    }
                };
                follower.show(shows);
            });
        }
    }

    /// Opens Kuvo, with the window there until Kuvo's own is.
    fn opened(app: &App, follower: &Follower) -> Shows {
        follower.show(Shows::Work { title: "Opening Kuvo…".into(), line: install::installed(app).map(|version| format!("Version {version}")).unwrap_or_default() });
        let until = Instant::now() + OPENING;
        let started = system::open(app);
        while started.is_ok() && Instant::now() < until {
            if app.running().unwrap_or_default().into_iter().any(|id| processes::window_of(id).is_some()) {
                return Shows::Gone;
            }
            thread::sleep(Duration::from_millis(100));
        }
        Shows::Said { title: "Kuvo is installed".into(), body: "It hasn’t opened yet. Open Kuvo from the Start menu.".into(), buttons: vec![("Close".into(), CLOSE)] }
    }

    impl Answers for Working {
        fn pressed(&mut self, button: u16) {
            match button {
                AGAIN | OLDER => {
                    self.0.again();
                    self.0.show(working());
                    self.start(button == OLDER);
                }
                OPEN => {
                    if let Ok(app) = App::of_this_account() {
                        let _ = system::open(&app);
                    }
                    self.0.show(Shows::Gone);
                }
                _ => self.0.show(Shows::Gone),
            }
        }

        fn cancel(&mut self) {
            self.0.cancel();
        }
    }
}
