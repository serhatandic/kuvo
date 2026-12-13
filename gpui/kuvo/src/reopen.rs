//! The installed app coming back as the version that opens now (Windows and Linux): its box put that
//! there, and the app that's open goes on as the one before until a person presses Restart, or closes it and
//! opens it again. It never goes by itself. Where Restart is pressed it comes back where it was:
//!
//! 1. The app notes where it was ([`Reopened`], in its own folder), starts its own program as what brings
//!    it back ([`bring_back`]), and quits.
//! 2. That waits for it to be gone, opens the launcher, and stays until the box has decided: the new
//!    version opened (it ends), or the app is the one before again (it opens that). It decides nothing. It
//!    has what the box hasn't, the person's own session with its screen.
//! 3. The app that opens comes back with what was noted, and it's forgotten once that one proved itself.

use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    rc::Rc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use gpui::{App, Bounds, Global, Pixels, WindowBounds, point, px, size};
use kuvo_installed_app::{App as InstalledApp, openings::Note};
use serde::{Deserialize, Serialize};

/// What the app's program is asked to bring the app back: the process that goes follows.
pub const BRINGS_BACK: &str = "--bring-back";

const FILE: &str = "reopen.json";
/// How long what was noted counts: an app opened much later is opened anew.
const COUNTS: Duration = Duration::from_secs(15 * 60);
/// How long the app that goes has to be gone.
const GOES: Duration = Duration::from_secs(60);
/// How long the box has to decide: longer than a version has to open, twice.
const DECIDES: Duration = Duration::from_secs(6 * 60);
/// How long nothing of the app is open before it's opened again.
const GONE: Duration = Duration::from_secs(3);
/// How long something else may hold the app's lock before this gives way to it (a setup, a removal).
const HELD: Duration = Duration::from_secs(3);

/// Where the window was.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Placed {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    #[serde(default)]
    pub maximized: bool,
    #[serde(default)]
    pub full_screen: bool,
}

impl Placed {
    pub fn of(bounds: WindowBounds) -> Self {
        let at = bounds.get_bounds();
        Self {
            x: at.origin.x.into(),
            y: at.origin.y.into(),
            width: at.size.width.into(),
            height: at.size.height.into(),
            maximized: matches!(bounds, WindowBounds::Maximized(_)),
            full_screen: matches!(bounds, WindowBounds::Fullscreen(_)),
        }
    }

    /// As a window is opened there; none where that isn't a place (a file that was changed).
    pub fn bounds(self) -> Option<WindowBounds> {
        let fine = [self.x, self.y, self.width, self.height].iter().all(|at| at.is_finite() && at.abs() < 100_000.) && self.width >= 100. && self.height >= 100.;
        let at: Bounds<Pixels> = Bounds { origin: point(px(self.x), px(self.y)), size: size(px(self.width), px(self.height)) };
        fine.then(|| match self {
            Self { full_screen: true, .. } => WindowBounds::Fullscreen(at),
            Self { maximized: true, .. } => WindowBounds::Maximized(at),
            _ => WindowBounds::Windowed(at),
        })
    }
}

/// What an app that restarts notes of itself.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Reopened {
    /// When (ms since 1970).
    at: u64,
    /// It was in front: it comes to the front again, and else it doesn't.
    pub front: bool,
    pub placed: Option<Placed>,
    /// What was typed and not sent, by conversation ("" for a new one's), as an app from before
    /// [`crate::unsent`] noted it.
    // COMPAT(2027-03-11): what the user's betas noted before `unsent`, kept so updating from one loses
    // nothing typed. Goes once no app from before it is updated from.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub written: BTreeMap<String, crate::unsent::Written>,
}

impl Reopened {
    pub fn new(front: bool, placed: Option<Placed>) -> Self {
        Self { at: now(), front, placed, written: Default::default() }
    }

    /// When it was noted (ms since 1970).
    pub fn at(&self) -> u64 {
        self.at
    }

    pub fn note(&self, folder: &Path) -> io::Result<()> {
        let (new, file) = (folder.join(format!("{FILE}.new")), folder.join(FILE));
        fs::create_dir_all(folder)?;
        let mut open = fs::File::options();
        open.create(true).truncate(true).write(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
        io::Write::write_all(&mut open.open(&new)?, &serde_json::to_vec(self)?)?;
        fs::rename(new, file)
    }

    /// What was noted, which this app comes back as. It stays until this app proved that it's open, or is
    /// closed ([`came_back`]): where it doesn't open, the one before it comes back with the same. Of what was
    /// noted long ago only the words count.
    pub fn read(folder: &Path) -> Option<Self> {
        let file = folder.join(FILE);
        let mut noted: Self = serde_json::from_slice(&fs::read(&file).ok()?).ok()?;
        let _ = CAME_FROM.set((file.clone(), noted.at));
        if now().saturating_sub(noted.at) >= COUNTS.as_millis() as u64 || noted.at > now() + 60_000 {
            if noted.written.is_empty() {
                let _ = fs::remove_file(file);
                return None;
            }
            (noted.front, noted.placed) = (true, None);
        }
        Some(noted)
    }
}

/// What this app came back with: where that's noted, and when it was.
static CAME_FROM: std::sync::OnceLock<(PathBuf, u64)> = std::sync::OnceLock::new();

/// This app is open: its window is drawn, or waits for something a person is told of. Its updater reads that in
/// the app's own folder, which proves a new version; nothing else of Kuvo's is needed. What it came back with
/// goes.
pub fn is_open() {
    static SAID: std::sync::Once = std::sync::Once::new();
    SAID.call_once(|| {
        std::thread::spawn(|| {
            #[cfg(target_os = "macos")]
            let found = mac_app().map(|(app, _)| (app, crate::updates::version().to_owned()));
            #[cfg(not(target_os = "macos"))]
            let found = std::env::current_exe().ok().and_then(|own| {
                let app = InstalledApp::around(&own)?;
                let version = app.version_of(&own)?;
                Some((app, version))
            });
            let Some((app, version)) = found else { return };
            while let Err(error) = app.note_open(&version, std::process::id()) {
                eprintln!("Kuvo couldn’t say that it’s open: {error}");
                std::thread::sleep(Duration::from_secs(5));
            }
            came_back();
        });
    });
}

/// This app is open, or closed by a person: what it came back with goes. (Not what it noted itself since, to
/// restart again.)
pub fn came_back() {
    if let Some((file, at)) = CAME_FROM.get() {
        forget(file, *at);
    }
}

fn forget(file: &Path, at: u64) {
    if fs::read(file).ok().and_then(|bytes| serde_json::from_slice::<Reopened>(&bytes).ok()).is_some_and(|noted| noted.at == at) {
        let _ = fs::remove_file(file);
    }
}

/// Whether there's a screen to open a window on. Without one the app draws nowhere, and that says nothing of
/// its version.
pub fn has_screen() -> bool {
    !cfg!(target_os = "linux") || ["WAYLAND_DISPLAY", "DISPLAY"].iter().any(|name| std::env::var_os(name).is_some_and(|display| !display.is_empty()))
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_millis() as u64)
}

/// This Mac's app, as its computer's Kuvo updates it: the app's folder in Kuvo's home (`~/.kuvo-code/app`),
/// and the bundle this program runs from. None for a build that doesn't update itself (one that names no
/// feed: a `cargo run`, a copy built to try), or isn't in a bundle.
#[cfg(target_os = "macos")]
pub fn mac_app() -> Option<(InstalledApp, PathBuf)> {
    use kuvo_installed_app::mac;
    let own = std::env::current_exe().ok()?;
    let contents = own.parent().filter(|folder| folder.ends_with("Contents/MacOS"))?.parent()?;
    let bundle = contents.parent()?.to_owned();
    if !mac::valid_bundle(&bundle.to_string_lossy()) || !mac::updates_itself(&bundle) {
        return None;
    }
    let home = kuvo_box::place::home_folder()?;
    let names = kuvo_box::install::names_for(&own, std::env::var("KUVO_DEMO_MACHINE_ROOT").ok().as_deref(), &home)?;
    Some((InstalledApp::mac(home.join(&names.root).join("app")), bundle))
}

/// A Mac's app begins: it says where it is and that it began, before anything that could fail.
#[cfg(target_os = "macos")]
pub fn mac_begins() -> Option<InstalledApp> {
    let (app, bundle) = mac_app()?;
    if let Err(error) = app.note_bundle(&bundle).and_then(|()| app.note_began(crate::updates::version())) {
        eprintln!("Kuvo couldn’t note that it opens: {error}");
    }
    Some(app)
}

/// Whether this app goes to come back ([`Restarts`]): as it quits, nothing else is started then.
static RESTARTING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// A Mac's app quits with a newer version waiting: its own program puts that in place once it's gone, as
/// macOS lets the app's own program change the app. (Its computer's Kuvo does the same where it may.)
#[cfg(target_os = "macos")]
pub fn mac_quits(app: &InstalledApp, waits: bool) {
    came_back();
    let _ = app.note_ended();
    if waits && !RESTARTING.load(std::sync::atomic::Ordering::SeqCst)
        && let Ok(own) = std::env::current_exe()
    {
        let mut command = Command::new(own);
        command.arg(PUTS_IN_PLACE).arg(std::process::id().to_string());
        let _ = detached(&mut command).spawn();
    }
}

/// What the app's program is asked to put the version that waits in place once it's gone, on a Mac.
pub const PUTS_IN_PLACE: &str = "--put-in-place-after";

/// What [`BRINGS_BACK`] and [`PUTS_IN_PLACE`] run on a Mac (`kuvo_installed_app::mac::bring_back`); an
/// administrator is asked for their password where one is needed, as macOS asks.
#[cfg(target_os = "macos")]
pub fn mac_brings_back(goes: u32, reopen: bool) -> i32 {
    use kuvo_installed_app::mac;
    let (Some((app, _)), Ok(own)) = (mac_app(), std::env::current_exe()) else { return 1 };
    mac::bring_back(&app, goes, reopen, &|arguments: &[String]| mac::ask_for_admin(&mac::as_admin_command(&own, arguments)))
}

/// This app as it's installed: how it restarts.
#[derive(Clone)]
pub struct Restarts {
    /// Goes, to come back as noted. Why it couldn't begin to.
    pub go: Rc<dyn Fn(&Reopened, &mut App) -> Result<(), String>>,
}

impl Global for Restarts {}

impl Restarts {
    /// Those of the installed app `program` belongs to, whose own folder is `folder`; none for a copy
    /// that isn't installed.
    pub fn of(program: PathBuf, folder: PathBuf) -> Option<Self> {
        InstalledApp::around(&program)?;
        Some(Self::going(program, folder))
    }

    /// A Mac's, where its computer's Kuvo updates it.
    #[cfg(target_os = "macos")]
    pub fn of_mac(program: PathBuf, folder: PathBuf) -> Option<Self> {
        mac_app()?;
        Some(Self::going(program, folder))
    }

    fn going(program: PathBuf, folder: PathBuf) -> Self {
        let go = move |noted: &Reopened, cx: &mut App| {
            noted.note(&folder).and_then(|()| begin(&program)).map_err(|error| format!("Kuvo couldn’t restart: {error}. Close it and open it again."))?;
            RESTARTING.store(true, std::sync::atomic::Ordering::SeqCst);
            cx.quit();
            Ok(())
        };
        Self { go: Rc::new(go) }
    }
}

/// Starts this app's own program to bring the app back: apart from it, and from its folder, which could
/// otherwise not be taken away.
fn begin(program: &Path) -> io::Result<()> {
    let mut command = Command::new(program);
    command.arg(BRINGS_BACK).arg(std::process::id().to_string());
    detached(&mut command).spawn().map(drop)
}

fn detached(command: &mut Command) -> &mut Command {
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

/// What [`BRINGS_BACK`] runs: waits for process `goes` to be gone, opens the app, and stays until the box
/// has decided whether the new version stays. It ends with 0 where the app was opened.
pub fn bring_back(program: &Path, goes: u32) -> i32 {
    let Some(app) = InstalledApp::around(program) else { return 1 };
    let own = app.version_of(program);
    // (Only the app itself is waited for: a number that's another program's by now isn't.)
    let runs = |id: u32| others(&app).contains(&id);
    let began = Instant::now();
    while runs(goes) {
        if began.elapsed() > GOES {
            return 1;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = app.note_restarts();
    let open = || detached(&mut Command::new(app.launcher())).spawn().is_ok();
    let mut opened = u32::from(open());
    let (began, mut seen, mut free) = (Instant::now(), Instant::now(), Instant::now());
    loop {
        // (Something is installing or removing it: it's that one's to open from here.)
        if matches!(app.lock(Duration::ZERO), Ok(Some(_))) {
            free = Instant::now();
        } else if free.elapsed() > HELD {
            return 0;
        }
        let open_now = !others(&app).is_empty();
        if open_now {
            seen = Instant::now();
        }
        let gone = seen.elapsed() > GONE;
        // It's decided: the new one stays, or the one before is what opens.
        if app.previous().is_none() {
            if app.current() == own && gone {
                return i32::from(!open());
            }
            if app.current() != own || open_now && began.elapsed() > GONE {
                return 0;
            }
        }
        // (It went before it said that it's open: once more, as a person would. Not where a person closed it.)
        if gone && opened < 2 && app.previous().is_some() {
            if was_closed(&app) {
                return 0;
            }
            opened += u32::from(open());
            seen = Instant::now();
        }
        if began.elapsed() > DECIDES {
            return 0;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// Whether the version that opens now was opened last and ended as it should.
fn was_closed(app: &InstalledApp) -> bool {
    let (notes, current) = (app.openings(), app.current());
    let last = notes.iter().rev().find_map(|note| match note {
        Note::Began { version, id, .. } if Some(version) == current.as_ref() => Some(*id),
        _ => None,
    });
    last.is_some_and(|id| notes.contains(&Note::Ended { id }))
}

/// The app's programs that run, but for this one. (On Windows its launcher's too, for the moment it takes.)
fn others(app: &InstalledApp) -> Vec<u32> {
    #[cfg(windows)]
    let running = app.running().unwrap_or_default();
    #[cfg(unix)]
    let running: Vec<u32> = app.running().into_iter().map(|(id, _)| id).collect();
    running.into_iter().filter(|id| *id != std::process::id()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_an_app_notes_as_it_goes_is_there_until_the_one_that_came_back_stays() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join(FILE);
        let place = Placed { x: 40., y: 60., width: 1200., height: 800., maximized: true, full_screen: false };
        let mut noted = Reopened::new(false, Some(place));
        noted.written.insert("ses_1".into(), crate::unsent::Written { words: "half a thought".into(), files: vec!["/a/picture.png".into()], ..Default::default() });
        noted.note(folder.path()).unwrap();
        // The new version doesn't open: the one before it comes back with the same.
        assert_eq!(Reopened::read(folder.path()), Some(noted.clone()));
        assert_eq!(Reopened::read(folder.path()), Some(noted.clone()));
        // It restarts again: what it came back with isn't what's noted now.
        forget(&file, noted.at - 1);
        assert!(file.exists());
        forget(&file, noted.at);
        assert_eq!(Reopened::read(folder.path()), None);
        // Opened long after: the words are still there, and nothing else counts.
        noted.at -= COUNTS.as_millis() as u64 + 1;
        noted.note(folder.path()).unwrap();
        let late = Reopened::read(folder.path()).unwrap();
        assert_eq!((late.front, late.placed, &late.written), (true, None, &noted.written));
        noted.written.clear();
        noted.note(folder.path()).unwrap();
        assert_eq!(Reopened::read(folder.path()), None);
        assert!(!file.exists());
    }

    #[test]
    fn a_window_is_put_only_where_one_can_be() {
        let place = Placed { x: 40., y: 60., width: 1200., height: 800., maximized: true, full_screen: false };
        assert!(matches!(place.bounds(), Some(WindowBounds::Maximized(_))));
        assert_eq!(Placed { width: f32::NAN, ..place }.bounds(), None);
        assert_eq!(Placed { x: 1e9, ..place }.bounds(), None);
    }
}
