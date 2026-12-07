//! The installed app coming back as the version that opens now (Windows and Linux): its box put that
//! there, and the app that's open goes on as the one before until it restarts. It does so by itself at a
//! quiet moment ([`Home`](crate::Home) says when), and comes back where it was.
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
    /// Out of the way, in the taskbar (known on Windows).
    #[serde(default)]
    pub minimized: bool,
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
            minimized: false,
        }
    }

    /// The same behind the others: a window that opens filling the screen takes it. It fills it again once
    /// somebody comes to it.
    pub fn behind(self) -> Self {
        Self { maximized: false, full_screen: false, ..self }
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
    /// The version it restarts into. One that comes back as another doesn't try that again by itself.
    pub into: String,
    /// It was in front: it comes to the front again, and else it doesn't.
    pub front: bool,
    pub placed: Option<Placed>,
    /// What was written and not sent, by conversation ("" for a new one's).
    #[serde(default)]
    pub written: BTreeMap<String, Written>,
}

/// What's in a composer and not sent: its words, and the files added to it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Written {
    pub words: String,
    #[serde(default)]
    pub files: Vec<PathBuf>,
}

impl Reopened {
    pub fn new(into: impl Into<String>, front: bool, placed: Option<Placed>) -> Self {
        Self { at: now(), into: into.into(), front, placed, written: Default::default() }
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
            (noted.into, noted.front, noted.placed) = (String::new(), true, None);
        }
        Some(noted)
    }
}

/// What this app came back with: where that's noted, and when it was.
static CAME_FROM: std::sync::OnceLock<(PathBuf, u64)> = std::sync::OnceLock::new();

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

/// Whether the app can come back while something else is in front, without taking the keyboard from it. On
/// Windows it says itself that it stays behind. On Linux the desktop decides, and most give it to a window
/// that opens: so there only where nobody uses the computer, as far as the desktop says (GNOME and KDE do).
pub fn comes_back_quietly() -> bool {
    if !cfg!(target_os = "linux") {
        return true;
    }
    [
        ("org.gnome.Mutter.IdleMonitor", "/org/gnome/Mutter/IdleMonitor/Core", "org.gnome.Mutter.IdleMonitor.GetIdletime"),
        ("org.freedesktop.ScreenSaver", "/ScreenSaver", "org.freedesktop.ScreenSaver.GetSessionIdleTime"),
    ]
    .into_iter()
    .filter_map(|(who, at, asked)| {
        let said = Command::new("dbus-send").args(["--session", "--print-reply=literal", "--reply-timeout=1000"]).arg(format!("--dest={who}")).args([at, asked]).stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
        idle(&String::from_utf8_lossy(&said.stdout)).filter(|_| said.status.success())
    })
    .any(|idle| idle >= crate::home::QUIET)
}

/// How long nobody used the computer, as `dbus-send` prints it: a number's kind, and the milliseconds.
fn idle(said: &str) -> Option<Duration> {
    said.split_whitespace().last()?.parse().ok().map(Duration::from_millis)
}

/// Whether `window` is the one that's used now. On Windows as the system says it: what the window heard of
/// itself last may be older.
pub fn is_in_front(window: &gpui::Window) -> bool {
    #[cfg(windows)]
    // SAFETY: only asks which window is in front.
    if handle(window).is_some_and(|window| unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow() } != window) {
        return false;
    }
    window.is_window_active()
}

/// Whether `window` is out of the way, in the taskbar.
#[cfg(windows)]
pub fn is_minimized(window: &gpui::Window) -> bool {
    // SAFETY: asked of this app's own open window.
    handle(window).is_some_and(|window| unsafe { windows_sys::Win32::UI::WindowsAndMessaging::IsIconic(window) } != 0)
}

#[cfg(not(windows))]
pub fn is_minimized(_: &gpui::Window) -> bool {
    false
}

/// Puts a window that just opened behind the others, or in the taskbar where it was there.
#[cfg(windows)]
pub fn put_behind(window: &gpui::Window, minimized: bool) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{HWND_BOTTOM, SW_SHOWMINNOACTIVE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowPos, ShowWindowAsync};
    let Some(window) = handle(window) else { return };
    // SAFETY: this app's own open window, only put behind others: it's neither moved nor activated.
    unsafe {
        if minimized {
            ShowWindowAsync(window, SW_SHOWMINNOACTIVE);
        } else {
            SetWindowPos(window, HWND_BOTTOM, 0, 0, 0, 0, SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE);
        }
    }
}

#[cfg(not(windows))]
pub fn put_behind(_: &gpui::Window, _: bool) {}

#[cfg(windows)]
fn handle(window: &gpui::Window) -> Option<windows_sys::Win32::Foundation::HWND> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::Win32(handle) => Some(handle.hwnd.get() as _),
        _ => None,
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

/// This app as it's installed: how it restarts, and what it came back with.
#[derive(Clone)]
pub struct Restarts {
    /// Goes, to come back as noted. Why it couldn't begin to.
    pub go: Rc<dyn Fn(&Reopened, &mut App) -> Result<(), String>>,
    /// What it came back with, where it did.
    pub reopened: Option<Reopened>,
}

impl Global for Restarts {}

impl Restarts {
    /// Those of the installed app `program` belongs to, whose own folder is `folder`; none for a copy
    /// that isn't installed.
    pub fn of(program: PathBuf, folder: PathBuf, reopened: Option<Reopened>) -> Option<Self> {
        InstalledApp::around(&program)?;
        let go = move |noted: &Reopened, cx: &mut App| {
            noted.note(&folder).and_then(|()| begin(&program)).map_err(|error| format!("Kuvo couldn’t restart: {error}. Close it and open it again."))?;
            cx.quit();
            Ok(())
        };
        Some(Self { go: Rc::new(go), reopened })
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
        let place = Placed { x: 40., y: 60., width: 1200., height: 800., maximized: true, full_screen: false, minimized: false };
        let mut noted = Reopened::new("0.8.1", false, Some(place));
        noted.written.insert("ses_1".into(), Written { words: "half a thought".into(), files: vec!["/a/picture.png".into()] });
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
        assert_eq!((late.into.as_str(), late.front, late.placed, &late.written), ("", true, None, &noted.written));
        noted.written.clear();
        noted.note(folder.path()).unwrap();
        assert_eq!(Reopened::read(folder.path()), None);
        assert!(!file.exists());
    }

    #[test]
    fn what_a_desktop_says_of_its_use_is_read() {
        assert_eq!(idle("   uint64 61234\n"), Some(Duration::from_millis(61_234)));
        assert_eq!(idle(""), None);
        assert_eq!(idle("Error org.freedesktop.DBus.Error.ServiceUnknown"), None);
    }

    #[test]
    fn a_window_is_put_only_where_one_can_be() {
        let place = Placed { x: 40., y: 60., width: 1200., height: 800., maximized: true, full_screen: false, minimized: false };
        assert!(matches!(place.bounds(), Some(WindowBounds::Maximized(_))));
        assert_eq!(Placed { width: f32::NAN, ..place }.bounds(), None);
        assert_eq!(Placed { x: 1e9, ..place }.bounds(), None);
    }
}
