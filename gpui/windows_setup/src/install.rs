//! Installing the app, or updating or repairing the one that's there. Everything big happens beside
//! what's installed; then the app is closed and a few renames put the new version in its place. A
//! setup that fails, or is cancelled, puts back what it changed.

use std::{
    fs, io,
    os::windows::process::CommandExt as _,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use kuvo_windows_app::{
    App, PROGRAM,
    entry::{self, Entry},
    links, registry,
    removal::remove_folder,
    shortcut, version,
};

use crate::{
    payload::Payload,
    system,
};

/// The launcher, as a version carries it.
const CARRIED_LAUNCHER: &str = "launcher.exe";
/// How long the open app has to close once it's asked to.
const CLOSING: Duration = Duration::from_secs(20);
/// What's left free beside the app itself: it sets up this PC's Kuvo as it first opens.
const ROOM: u64 = 300 * 1024 * 1024;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// What the setup is told as it goes.
pub trait Follow {
    /// How far it is, from 0 to 1.
    fn at(&mut self, part: f64);
    /// Whether it's been cancelled. Not asked any more once the new version goes in its place.
    fn cancelled(&self) -> bool;
}

/// Why nothing was installed. What was there before is there still, as it was.
#[derive(Debug)]
pub enum Failure {
    Cancelled,
    /// A newer Kuvo is installed (its version), and going back to this one wasn't asked for.
    Newer(String),
    /// The open app didn't close.
    Open,
    /// The disk has `free` bytes, of the `needed`.
    Space { needed: u64, free: u64 },
    /// Windows refused, or something broke: what was being done, and why.
    Broke(&'static str, io::Error),
}

type Done<T> = Result<T, Failure>;

/// What was installed.
#[derive(Debug)]
pub struct Installed {
    pub app: App,
    /// Whether the app was open before, and was closed for this.
    pub was_open: bool,
}

fn doing(what: &'static str) -> impl Fn(io::Error) -> Failure {
    move |error| Failure::Broke(what, error)
}

/// The version that's installed in `app`, where one is.
pub fn installed(app: &App) -> Option<String> {
    app.current().filter(|version| app.program(version).is_some())
}

/// Puts the app `payload` carries in `app`, and tells Windows about it. `older`: even where a newer
/// one is there.
pub fn install(app: &App, payload: &Payload, older: bool, follow: &mut dyn Follow) -> Done<Installed> {
    let before = installed(app);
    if let Some(there) = &before
        && !older
        && version::order(payload.version, there) == Some(std::cmp::Ordering::Less)
    {
        return Err(Failure::Newer(there.clone()));
    }
    let mut changes = Changes::default();
    match put(app, payload, before.is_none(), &mut changes, follow) {
        Ok(()) => {
            tidy(app, payload.version);
            Ok(Installed { app: app.clone(), was_open: changes.closed })
        }
        Err(failure) => {
            let was_open = changes.closed;
            changes.undo();
            if was_open {
                let _ = system::open(app);
            }
            Err(failure)
        }
    }
}

fn put(app: &App, payload: &Payload, first: bool, changes: &mut Changes, follow: &mut dyn Follow) -> Done<()> {
    let making = doing("make Kuvo’s folder");
    changes.make(&app.versions()).map_err(&making)?;
    finish_interrupted(app).map_err(&making)?;
    let needed = payload.bytes + if first { ROOM } else { 0 };
    let free = system::free_bytes(app.folder()).map_err(&making)?;
    if free < needed {
        return Err(Failure::Space { needed, free });
    }
    let whole = app.version_folder(payload.version);
    let new = beside(&whole, NEW);
    changes.made.push(Change::Version(new.clone()));
    let total = payload.bytes.max(1) as f64;
    let unpacked = payload.unpack(&new, &mut |done| {
        follow.at(0.9 * (done as f64 / total).min(1.));
        !follow.cancelled()
    });
    if follow.cancelled() {
        return Err(Failure::Cancelled);
    }
    unpacked.map_err(doing("unpack Kuvo"))?;
    for part in [PROGRAM, CARRIED_LAUNCHER] {
        if !new.join(part).is_file() {
            return Err(Failure::Broke("unpack Kuvo", io::Error::new(io::ErrorKind::NotFound, format!("{part} isn’t in this setup"))));
        }
    }
    // (From here it's a moment, and whole: it isn't cancelled halfway.)
    if !app.running().map_err(doing("see whether Kuvo is open"))?.is_empty() {
        if !app.close(CLOSING).map_err(doing("close Kuvo"))? {
            return Err(Failure::Open);
        }
        changes.closed = true;
    }
    follow.at(0.92);
    let placing = doing("put the new version in its place");
    if whole.exists() {
        let kept = beside(&whole, OLD);
        patiently(|| fs::rename(&whole, &kept)).map_err(&placing)?;
        changes.made.push(Change::Aside { kept, whole: whole.clone() });
    }
    patiently(|| fs::rename(&new, &whole)).map_err(&placing)?;
    changes.made.push(Change::Version(whole.clone()));
    for file in [app.launcher(), app.folder().join("previous"), app.folder().join("current")] {
        changes.file(file).map_err(&placing)?;
    }
    put_launcher(app, &whole.join(CARRIED_LAUNCHER)).map_err(&placing)?;
    app.select(payload.version, None).map_err(&placing)?;
    follow.at(0.95);
    changes.made.push(Change::Links(links::registered()));
    register_links(&whole.join(PROGRAM)).map_err(doing("register Kuvo’s links"))?;
    follow.at(0.98);
    let adding = doing("add Kuvo to the Start menu");
    changes.file(shortcut::path().map_err(&adding)?).map_err(&adding)?;
    shortcut::write(app).map_err(&adding)?;
    let before = Entry::read();
    changes.made.push(Change::Entry(before.clone()));
    let kilobytes = (payload.bytes + fs::metadata(app.launcher()).map_or(0, |launcher| launcher.len())).div_ceil(1024);
    let day = before.filter(|entry| entry.is_of(app) && !entry.day.is_empty()).map_or_else(system::today, |entry| entry.day);
    Entry { folder: app.folder().to_owned(), version: payload.version.to_owned(), kilobytes: u32::try_from(kilobytes).unwrap_or(u32::MAX), day }.write().map_err(doing("add Kuvo to Installed apps"))?;
    follow.at(1.);
    Ok(())
}

/// The launcher this version carries in the app's own folder, in one step; left alone where it's the
/// same one.
fn put_launcher(app: &App, carried: &Path) -> io::Result<()> {
    if fs::read(app.launcher()).ok() == Some(fs::read(carried)?) {
        return Ok(());
    }
    let new = app.launcher().with_extension("exe.new");
    fs::copy(carried, &new)?;
    patiently(|| fs::rename(&new, app.launcher()))
}

/// The app registers its own links, as it does when it opens.
fn register_links(program: &Path) -> io::Result<()> {
    let mut registering = Command::new(program).arg("--register-links").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).creation_flags(CREATE_NO_WINDOW).spawn()?;
    // (Its first run is also Windows' first look at it, which can take a while.)
    let until = Instant::now() + Duration::from_secs(60);
    loop {
        match registering.try_wait()? {
            Some(status) if status.success() => return Ok(()),
            Some(status) => return Err(io::Error::other(format!("Kuvo ended with {status}"))),
            None if Instant::now() >= until => {
                let _ = registering.kill();
                let _ = registering.wait();
                return Err(io::Error::new(io::ErrorKind::TimedOut, "Kuvo didn’t answer"));
            }
            None => std::thread::sleep(Duration::from_millis(20)),
        }
    }
}

/// A file that was just written or closed may be held a moment by a virus scan: asked for again
/// for a few seconds before it's a failure.
fn patiently<T>(mut act: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        match act() {
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied || error.raw_os_error() == Some(32) => {
                if Instant::now() >= until {
                    return Err(error);
                }
                std::thread::sleep(Duration::from_millis(200));
            }
            done => return done,
        }
    }
}

const NEW: &str = ".new";
const OLD: &str = ".old";

/// A version's folder under another name, while it's being put there or taken away.
fn beside(folder: &Path, what: &str) -> PathBuf {
    let mut name = folder.file_name().unwrap_or_default().to_owned();
    name.push(what);
    folder.with_file_name(name)
}

/// A setup that was killed (the PC lost power) can leave a version half unpacked, or one set aside
/// with nothing in its place: the first goes, the second goes back.
fn finish_interrupted(app: &App) -> io::Result<()> {
    for left in fs::read_dir(app.versions())? {
        let left = left?.path();
        let name = left.file_name().unwrap_or_default().to_string_lossy().into_owned();
        if let Some(whole) = name.strip_suffix(OLD).map(|whole| left.with_file_name(whole))
            && !whole.exists()
        {
            fs::rename(&left, whole)?;
        } else if name.ends_with(NEW) || name.ends_with(OLD) {
            remove_folder(&left)?;
        }
    }
    Ok(())
}

/// Only the version just installed stays, once it's all in place. (What can't go now, the next
/// setup takes.)
fn tidy(app: &App, version: &str) {
    let keeps = app.version_folder(version);
    for other in fs::read_dir(app.versions()).into_iter().flatten().flatten() {
        if other.path() != keeps {
            let _ = patiently(|| fs::remove_dir_all(other.path()));
        }
    }
}

/// What was changed, to put back where the setup doesn't finish.
enum Change {
    /// A folder this made.
    Made(PathBuf),
    /// A version this is putting there.
    Version(PathBuf),
    /// A version set aside: where it's kept, and where it was.
    Aside { kept: PathBuf, whole: PathBuf },
    /// A file, and what was in it (none: it wasn't there).
    File { path: PathBuf, before: Option<Vec<u8>> },
    /// What opened links.
    Links(Option<String>),
    /// What Installed apps said.
    Entry(Option<Entry>),
}

#[derive(Default)]
struct Changes {
    made: Vec<Change>,
    /// The app was open, and was closed for this.
    closed: bool,
}

impl Changes {
    fn make(&mut self, folder: &Path) -> io::Result<()> {
        let missing: Vec<&Path> = folder.ancestors().take_while(|part| !part.exists()).collect();
        for part in missing.into_iter().rev() {
            fs::create_dir(part)?;
            self.made.push(Change::Made(part.to_owned()));
        }
        // (A file by that name isn't a folder to install in.)
        if folder.is_dir() { Ok(()) } else { Err(io::Error::new(io::ErrorKind::AlreadyExists, format!("{} is there, and isn’t a folder", folder.display()))) }
    }

    /// Notes `path` as it is, before it's changed.
    fn file(&mut self, path: PathBuf) -> io::Result<()> {
        let before = match fs::read(&path) {
            Ok(bytes) => Some(bytes),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        self.made.push(Change::File { path, before });
        Ok(())
    }

    /// Puts everything back, the last change first. (What can't be is left: the failure is said.)
    fn undo(self) {
        for change in self.made.into_iter().rev() {
            let _ = match change {
                // (Only where it's empty: nothing that isn't this setup's goes.)
                Change::Made(folder) => fs::remove_dir(folder),
                Change::Version(folder) => remove_folder(&folder),
                Change::Aside { kept, whole } => patiently(|| fs::rename(&kept, &whole)),
                Change::File { path, before: Some(bytes) } => patiently(|| fs::write(&path, &bytes)),
                Change::File { path, before: None } => patiently(|| fs::remove_file(&path)),
                Change::Links(before) => match before.as_deref().and_then(links::program_of) {
                    Some(program) => links::register(program),
                    None => registry::delete_tree(links::KEY),
                },
                Change::Entry(Some(before)) => before.write(),
                Change::Entry(None) => entry::delete(),
            };
        }
    }
}
