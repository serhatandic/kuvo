//! The installed app coming back as the version that opens now, on Windows and Linux: what the app's own
//! program does once a person pressed Restart to Update (`--bring-back`). It outlives the app that goes, opens
//! the launcher, and stays until the updater has decided: the new version opened, or the app is the one before
//! again, which it opens. It decides nothing. Whatever comes of the update, a person has an app again: it goes
//! by what runs, and opens the app until it does, unless the person closed it.
//! (A Mac's: `mac::bring_back`.)

use std::{
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

use crate::{App, openings};

/// How long the app that goes has for that, before it's ended: a person waits for it to come back.
const GOES: Duration = Duration::from_secs(20);
/// How long one that's asked to end has for that.
const ENDS: Duration = Duration::from_secs(5);
/// How long the updater has to decide: longer than a version has to open, twice.
const DECIDES: Duration = Duration::from_secs(6 * 60);
/// How long nothing of the app is open before it's opened again.
const GONE: Duration = Duration::from_secs(3);
const LOOKS: Duration = Duration::from_millis(250);
/// How long something else may hold the app's lock before this goes from Windows, where it's in the way of a
/// setup and a removal: it runs from the app's folder.
#[cfg(windows)]
const HELD: Duration = Duration::from_secs(3);
/// How long it's waited for elsewhere, before the app is opened all the same.
#[cfg(unix)]
const HELD: Duration = Duration::from_secs(60);
/// How long a launcher that waits (Windows') has, before the app is opened again.
const LAUNCHES: Duration = Duration::from_secs(15);
/// How often it's opened until it runs.
const OPENS: u32 = 5;

/// Waits for process `goes` to be gone, opens the app `program` is of, and stays until the updater has decided
/// whether the new version stays. It ends with 0 where a person has the app, or closed it.
pub fn bring_back(program: &Path, goes: u32) -> i32 {
    within(program, goes, GOES)
}

/// The app as this opens it.
struct Opens<'a> {
    app: &'a App,
    /// This program, the version before.
    own: &'a Path,
    times: u32,
    at: Instant,
    /// The one before was opened as it is, without the launcher.
    own_opened: bool,
    started: Vec<Child>,
}

impl Opens<'_> {
    /// Opens it once more: by its launcher, and as this program at last, or where that can't be started.
    fn again(&mut self) {
        self.times += 1;
        self.at = Instant::now();
        let launcher = (self.times < OPENS).then(|| detached(&mut Command::new(self.app.launcher())).spawn().ok()).flatten();
        self.own_opened = launcher.is_none();
        self.started.extend(launcher.or_else(|| detached(&mut Command::new(self.own)).spawn().ok()));
    }

    /// The versions that run now. (What this started and ended is let go of first: it would count as running
    /// to the launcher, which goes back from a version that crashed.)
    fn running(&mut self) -> Vec<Option<String>> {
        self.started.retain_mut(|started| matches!(started.try_wait(), Ok(None)));
        others(self.app).into_iter().map(|(_, program)| self.app.version_of(&program)).collect()
    }
}

fn within(program: &Path, goes: u32, limit: Duration) -> i32 {
    let Some(app) = App::around(program) else { return 1 };
    // (Only the app itself is waited for: a number that's another program's by now isn't. It was told to quit,
    // and what's typed is kept as it's typed: ending it is all that's left.)
    if !went(&app, goes, limit) {
        end(&app, goes);
    }
    let _ = app.note_restarts();
    let since = openings::now();
    let tried = app.current().filter(|_| app.previous().is_some());
    let mut opens = Opens { app: &app, own: program, times: 0, at: Instant::now(), own_opened: false, started: Vec::new() };
    opens.again();
    let (began, mut seen, mut free) = (Instant::now(), Instant::now(), Instant::now());
    loop {
        std::thread::sleep(LOOKS);
        // (Looked at each time: what the app noted goes once its version is confirmed.)
        if app.closed_since(since) {
            return 0;
        }
        let running = opens.running();
        if !running.is_empty() || launches(&app) && opens.at.elapsed() < LAUNCHES {
            seen = Instant::now();
        }
        // (Something installs, removes or updates it: nothing is opened meanwhile, and it has a moment after,
        // as a setup opens the app itself.)
        if matches!(app.lock(Duration::ZERO), Ok(Some(_))) {
            free = Instant::now();
        } else if free.elapsed() < HELD {
            seen = Instant::now();
        } else if cfg!(windows) {
            // (The launcher waits for it, and says so where that takes long.)
            if running.is_empty() && !launches(&app) {
                opens.again();
            }
            return 0;
        }
        if seen.elapsed() > GONE {
            // (All of it is gone: it was removed.)
            if opens.times == OPENS || app.opens().is_none() && !program.is_file() {
                return 1;
            }
            opens.again();
            seen = Instant::now();
        }
        if running.is_empty() {
            continue;
        }
        // The new version runs and is confirmed: from here a person closes it.
        if tried.is_some() && tried == app.current() && app.previous().is_none() && running.contains(&tried) {
            return 0;
        }
        if opens.at.elapsed() < GONE {
            continue;
        }
        // It runs, and stays: it's decided, or it's the one before, which the launcher went back to by itself.
        let current = running.contains(&app.current());
        if if current { app.previous().is_none() } else { opens.own_opened || app.crashes() } || began.elapsed() > DECIDES {
            return 0;
        }
    }
}

/// Whether process `id` of the app went within `limit`.
fn went(app: &App, id: u32, limit: Duration) -> bool {
    let until = Instant::now() + limit;
    while others(app).iter().any(|(other, _)| *other == id) {
        if Instant::now() >= until {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    true
}

/// Ends process `id` of the app, which didn't quit.
fn end(app: &App, id: u32) {
    #[cfg(unix)]
    for signal in [libc::SIGTERM, libc::SIGKILL] {
        if let Ok(number) = i32::try_from(id)
            && others(app).iter().any(|(other, _)| *other == id)
        {
            // SAFETY: a plain call, with the number of a process this account runs.
            unsafe { libc::kill(number, signal) };
        }
        if went(app, id, ENDS) {
            return;
        }
    }
    #[cfg(windows)]
    {
        crate::processes::end_one(app.folder(), id);
        went(app, id, ENDS);
    }
}

/// The app's programs that run, but for this one, by their numbers.
fn others(app: &App) -> Vec<(u32, PathBuf)> {
    #[cfg(windows)]
    let mut running = app.open_programs();
    #[cfg(unix)]
    let mut running = app.running();
    running.retain(|(id, _)| *id != std::process::id());
    running
}

/// Whether the launcher is at it: Windows' waits for what changes the app, and may have something to say.
fn launches(app: &App) -> bool {
    #[cfg(windows)]
    return app.launcher_runs();
    #[cfg(unix)]
    {
        let _ = app;
        false
    }
}

/// `command` as a program apart from this one, and from its folder, which could otherwise not be taken away.
pub fn detached(command: &mut Command) -> &mut Command {
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        // DETACHED_PROCESS, CREATE_NEW_PROCESS_GROUP
        command.creation_flags(0x0000_0008 | 0x0000_0200);
    }
    if let Some(home) = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }) {
        command.current_dir(home);
    }
    command
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::{fs, io::Write as _, os::unix::{fs::PermissionsExt as _, process::CommandExt as _}};

    /// An app whose programs run until they're ended, 0.8.0 open and 0.8.1 what opens; and one of its own that
    /// goes only when it's killed.
    fn app(folder: &Path) -> (App, PathBuf, std::process::Child) {
        let app = App::at(folder.join("kuvo"));
        for version in ["0.8.0", "0.8.1"] {
            fs::create_dir_all(app.version_folder(version)).unwrap();
            fs::copy("/usr/bin/yes", app.version_folder(version).join(crate::PROGRAM)).unwrap();
        }
        fs::write(app.launcher(), format!("#!/bin/sh\nexec \"{0}/versions/$(cat '{0}/current')/kuvo\"\n", app.folder().display())).unwrap();
        fs::set_permissions(app.launcher(), fs::Permissions::from_mode(0o755)).unwrap();
        app.select("0.8.1", None).unwrap();
        let own = app.program("0.8.0").unwrap();
        let mut stuck = Command::new(&own);
        // SAFETY: only sets a signal aside, between fork and exec.
        unsafe { stuck.stdout(Stdio::null()).pre_exec(|| { libc::signal(libc::SIGTERM, libc::SIG_IGN); Ok(()) }) };
        let stuck = stuck.spawn().unwrap();
        (app, own, stuck)
    }

    /// The versions that run, ended.
    fn ran(app: &App) -> Vec<PathBuf> {
        app.running().into_iter().map(|(id, program)| {
            // SAFETY: a process this test started.
            unsafe { libc::kill(i32::try_from(id).unwrap(), libc::SIGKILL) };
            program
        }).collect()
    }

    #[test]
    fn an_app_that_never_quits_is_ended_and_the_new_version_opens() {
        let folder = tempfile::tempdir().unwrap();
        let (app, own, mut stuck) = app(folder.path());
        let id = stuck.id();
        let reaped = std::thread::spawn(move || stuck.wait().unwrap());
        assert_eq!(within(&own, id, Duration::from_millis(300)), 0);
        assert!(!reaped.join().unwrap().success());
        assert_eq!(ran(&app), [app.program("0.8.1").unwrap().canonicalize().unwrap()]);
    }

    /// 0.8.1 on trial with nothing that decides, opened by the launcher that ships. Each time it runs, `then`
    /// has it for a moment, and ends it.
    fn on_trial(folder: &Path, then: impl Fn(&App, u32) + Send + 'static) -> (App, PathBuf, u32) {
        let (app, own, mut old) = app(folder);
        fs::write(app.launcher(), include_str!("linux/launcher.sh")).unwrap();
        app.select("0.8.1", Some("0.8.0")).unwrap();
        old.kill().unwrap();
        old.wait().unwrap();
        let its = app.clone();
        std::thread::spawn(move || while its.launcher().exists() {
            for (id, program) in its.running() {
                if its.version_of(&program).as_deref() == Some("0.8.1") {
                    std::thread::sleep(Duration::from_millis(600));
                    let began = openings::now();
                    fs::File::options().create(true).append(true).open(its.openings_file()).unwrap().write_all(format!("began 0.8.1 {id} {began}\n").as_bytes()).unwrap();
                    then(&its, id);
                    // SAFETY: a process this test started.
                    unsafe { libc::kill(i32::try_from(id).unwrap(), libc::SIGKILL) };
                    while its.running().iter().any(|(other, _)| *other == id) {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        });
        (app, own, old.id())
    }

    #[test]
    fn a_new_version_that_crashes_with_no_updater_running_gives_way_to_the_one_before() {
        let folder = tempfile::tempdir().unwrap();
        let (app, own, old) = on_trial(folder.path(), |_, _| ());
        let began = Instant::now();
        assert_eq!(within(&own, old, GOES), 0);
        assert_eq!(ran(&app), [app.program("0.8.0").unwrap().canonicalize().unwrap()]);
        assert!(began.elapsed() < Duration::from_secs(60), "{:?}", began.elapsed());
    }

    #[test]
    fn an_app_a_person_closes_stays_closed() {
        let folder = tempfile::tempdir().unwrap();
        let (app, own, old) = on_trial(folder.path(), |app, id| {
            fs::File::options().append(true).open(app.openings_file()).unwrap().write_all(format!("ended {id}\n").as_bytes()).unwrap();
        });
        assert_eq!(within(&own, old, GOES), 0);
        assert_eq!((ran(&app).len(), app.openings().iter().filter(|note| matches!(note, openings::Note::Began { .. })).count()), (0, 1));
    }

    #[test]
    fn an_app_closed_as_its_version_is_confirmed_stays_closed() {
        // (What it noted goes as it's confirmed; closed after that, it notes nothing.)
        for closed_first in [true, false] {
            let folder = tempfile::tempdir().unwrap();
            let opened = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
            let times = opened.clone();
            let (app, own, old) = on_trial(folder.path(), move |app, id| {
                times.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if closed_first {
                    fs::File::options().append(true).open(app.openings_file()).unwrap().write_all(format!("ended {id}\n").as_bytes()).unwrap();
                    std::thread::sleep(Duration::from_millis(600));
                }
                app.select("0.8.1", None).unwrap();
                app.forget_openings().unwrap();
                std::thread::sleep(Duration::from_millis(600));
            });
            assert_eq!(within(&own, old, GOES), 0);
            // (Until the one that was seen last has ended.)
            std::thread::sleep(Duration::from_secs(2));
            assert_eq!((ran(&app).len(), opened.load(std::sync::atomic::Ordering::SeqCst)), (0, 1), "{closed_first}");
        }
    }

    #[test]
    fn what_holds_the_app_for_a_while_is_waited_for_and_the_app_opens_then() {
        let folder = tempfile::tempdir().unwrap();
        let (app, own, old) = on_trial(folder.path(), |app, _| {
            // It went back meanwhile, and what did that is at it for longer.
            if let Some(held) = app.lock(Duration::ZERO).unwrap() {
                app.select("0.8.0", None).unwrap();
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_secs(6));
                    drop(held);
                });
            }
        });
        assert_eq!(within(&own, old, GOES), 0);
        assert!(app.lock(Duration::ZERO).unwrap().is_some());
        assert_eq!(ran(&app), [app.program("0.8.0").unwrap().canonicalize().unwrap()]);
    }

    #[test]
    fn an_app_whose_launcher_cant_be_started_comes_back_all_the_same() {
        let folder = tempfile::tempdir().unwrap();
        let (app, own, mut stuck) = app(folder.path());
        fs::set_permissions(app.launcher(), fs::Permissions::from_mode(0o644)).unwrap();
        stuck.kill().unwrap();
        stuck.wait().unwrap();
        assert_eq!(within(&own, stuck.id(), Duration::from_millis(300)), 0);
        assert_eq!(ran(&app), [own.canonicalize().unwrap()]);
    }
}
