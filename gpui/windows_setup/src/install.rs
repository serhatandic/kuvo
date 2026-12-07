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

use kuvo_installed_app::{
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
    fn cancelled(&self) -> bool;
    /// From here it's a moment, and whole: it can't be cancelled any more. Whether it wasn't already.
    fn settle(&mut self) -> bool;
}

/// What Windows is told of the app, and says of it (`RealWindows`; a test's keeps it to itself).
pub trait Windows {
    /// What opens links now: its command.
    fn links(&self) -> Option<String>;
    fn register_links(&self, program: &Path) -> io::Result<()>;
    fn put_links_back(&self, before: Option<&str>) -> io::Result<()>;
    fn shortcut(&self) -> io::Result<PathBuf>;
    fn write_shortcut(&self, app: &App) -> io::Result<()>;
    fn entry(&self) -> Option<Entry>;
    fn write_entry(&self, entry: &Entry) -> io::Result<()>;
    fn delete_entry(&self) -> io::Result<()>;
}

pub struct RealWindows;

impl Windows for RealWindows {
    fn links(&self) -> Option<String> {
        links::registered()
    }

    fn register_links(&self, program: &Path) -> io::Result<()> {
        register_links(program)
    }

    fn put_links_back(&self, before: Option<&str>) -> io::Result<()> {
        match before.and_then(links::program_of) {
            Some(program) => links::register(program),
            None => registry::delete_tree(links::KEY),
        }
    }

    fn shortcut(&self) -> io::Result<PathBuf> {
        shortcut::path()
    }

    fn write_shortcut(&self, app: &App) -> io::Result<()> {
        shortcut::write(app)
    }

    fn entry(&self) -> Option<Entry> {
        Entry::read()
    }

    fn write_entry(&self, entry: &Entry) -> io::Result<()> {
        entry.write()
    }

    fn delete_entry(&self) -> io::Result<()> {
        entry::delete()
    }
}

/// Why it isn't installed.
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

/// Nothing was installed.
#[derive(Debug)]
pub struct NotInstalled {
    pub failure: Failure,
    /// What was there before is there still, as it was; else some of it couldn't be put back.
    pub put_back: bool,
    /// The app was open, and was closed for this.
    pub was_open: bool,
}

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

/// The version that's there or should be: one that's damaged (a security program took its
/// program) is still the one a setup would go back from.
fn known(app: &App, windows: &dyn Windows) -> Option<String> {
    app.current().or_else(|| windows.entry().filter(|entry| entry.is_of(app)).map(|entry| entry.version))
}

/// Puts the app `payload` carries in `app`, and tells Windows about it. `older`: even where a newer
/// one is there.
pub fn install(app: &App, payload: &Payload, older: bool, windows: &dyn Windows, follow: &mut dyn Follow) -> Result<Installed, NotInstalled> {
    if let Some(there) = known(app, windows)
        && !older
        && version::order(payload.version, &there) == Some(std::cmp::Ordering::Less)
    {
        return Err(NotInstalled { failure: Failure::Newer(there), put_back: true, was_open: false });
    }
    let mut changes = Changes::default();
    match put(app, payload, installed(app).is_none(), &mut changes, windows, follow) {
        Ok(()) => {
            tidy(app, payload.version);
            Ok(Installed { app: app.clone(), was_open: changes.closed })
        }
        Err(failure) => {
            let was_open = changes.closed;
            Err(NotInstalled { failure, put_back: changes.undo(windows), was_open })
        }
    }
}

fn put(app: &App, payload: &Payload, first: bool, changes: &mut Changes, windows: &dyn Windows, follow: &mut dyn Follow) -> Done<()> {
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
    changes.made.push(Change::Rubbish(new.clone()));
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
    if !follow.settle() {
        return Err(Failure::Cancelled);
    }
    let open = app.is_open().map_err(doing("see whether Kuvo is open"))?;
    if !app.close(CLOSING).map_err(doing("close Kuvo"))? {
        return Err(Failure::Open);
    }
    changes.closed = open;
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
        changes.made.push(Change::Rubbish(being_written(&file)));
        changes.file(file).map_err(&placing)?;
    }
    put_launcher(app, &whole.join(CARRIED_LAUNCHER)).map_err(&placing)?;
    app.select(payload.version, None).map_err(&placing)?;
    follow.at(0.95);
    changes.made.push(Change::Links(windows.links()));
    windows.register_links(&whole.join(PROGRAM)).map_err(doing("register Kuvo’s links"))?;
    follow.at(0.98);
    let adding = doing("add Kuvo to the Start menu");
    changes.file(windows.shortcut().map_err(&adding)?).map_err(&adding)?;
    windows.write_shortcut(app).map_err(&adding)?;
    let before = windows.entry();
    changes.made.push(Change::Entry(before.clone()));
    let kilobytes = (payload.bytes + fs::metadata(app.launcher()).map_or(0, |launcher| launcher.len())).div_ceil(1024);
    let day = before.filter(|entry| entry.is_of(app) && !entry.day.is_empty()).map_or_else(system::today, |entry| entry.day);
    let entry = Entry { folder: app.folder().to_owned(), version: payload.version.to_owned(), kilobytes: u32::try_from(kilobytes).unwrap_or(u32::MAX), day };
    windows.write_entry(&entry).map_err(doing("add Kuvo to Installed apps"))?;
    follow.at(1.);
    Ok(())
}

/// Where a file of the app's is written before it takes its place.
fn being_written(file: &Path) -> PathBuf {
    let mut name = file.file_name().unwrap_or_default().to_owned();
    name.push(".new");
    file.with_file_name(name)
}

/// The launcher this version carries in the app's own folder, in one step; left alone where it's the
/// same one.
fn put_launcher(app: &App, carried: &Path) -> io::Result<()> {
    if fs::read(app.launcher()).ok() == Some(fs::read(carried)?) {
        return Ok(());
    }
    let new = being_written(&app.launcher());
    fs::copy(carried, &new)?;
    fs::File::options().write(true).open(&new)?.sync_all()?;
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
const GONE: &str = ".gone";

/// A version's folder under another name, while it's being put there or taken away. A version under
/// its own name, or set aside (`.old`), is always whole; one that's half there is `.new` or `.gone`.
fn beside(folder: &Path, what: &str) -> PathBuf {
    let mut name = folder.file_name().unwrap_or_default().to_owned();
    name.push(what);
    folder.with_file_name(name)
}

/// Takes a whole version away: out of its place in one step, then its files. Where that step can't
/// be done it's all still there.
fn discard(version: &Path) -> io::Result<()> {
    let gone = beside(version, GONE);
    remove_folder(&gone)?;
    match patiently(|| fs::rename(version, &gone)) {
        Err(error) if error.kind() == io::ErrorKind::NotFound && !version.exists() => return Ok(()),
        moved => moved?,
    }
    remove_folder(&gone)
}

/// A setup that was killed (the PC lost power) can leave a version half there, or one set aside with
/// nothing in its place: the first goes, the second goes back. So does what a removal left.
fn finish_interrupted(app: &App) -> io::Result<()> {
    remove_folder(&app.aside())?;
    for file in [app.launcher(), app.folder().join("previous"), app.folder().join("current")] {
        match fs::remove_file(being_written(&file)) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
    }
    for left in fs::read_dir(app.versions())? {
        let left = left?.path();
        let name = left.file_name().unwrap_or_default().to_string_lossy().into_owned();
        if let Some(whole) = name.strip_suffix(OLD).map(|whole| left.with_file_name(whole)) {
            if whole.exists() { discard(&left)? } else { fs::rename(&left, whole)? }
        } else if name.ends_with(NEW) || name.ends_with(GONE) {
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
            let _ = discard(&other.path());
        }
    }
}

/// What was changed, to put back where the setup doesn't finish.
enum Change {
    /// A folder this made.
    Made(PathBuf),
    /// What's only there while it works: a version half unpacked, a file not in its place yet.
    Rubbish(PathBuf),
    /// A version this put there.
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

    /// Puts everything back, the last change first; whether all of it is.
    fn undo(self, windows: &dyn Windows) -> bool {
        let mut all = true;
        for change in self.made.into_iter().rev() {
            let undone = match change {
                // (Only where it's empty: nothing that isn't this setup's goes.)
                Change::Made(folder) => patiently(|| fs::remove_dir(&folder)),
                Change::Rubbish(path) if path.is_dir() => remove_folder(&path),
                Change::Rubbish(path) => patiently(|| gone(fs::remove_file(&path))),
                Change::Version(folder) => discard(&folder),
                Change::Aside { kept, whole } => patiently(|| fs::rename(&kept, &whole)),
                Change::File { path, before: Some(bytes) } => put_back(&path, &bytes),
                Change::File { path, before: None } => patiently(|| gone(fs::remove_file(&path))),
                Change::Links(before) => windows.put_links_back(before.as_deref()),
                Change::Entry(Some(before)) => windows.write_entry(&before),
                Change::Entry(None) => windows.delete_entry(),
            };
            all &= undone.is_ok();
        }
        all
    }
}

/// A file as it was, in one step; left alone where it's so already.
fn put_back(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if fs::read(path).is_ok_and(|now| now == bytes) {
        return Ok(());
    }
    let new = being_written(path);
    fs::write(&new, bytes)?;
    fs::File::options().write(true).open(&new)?.sync_all()?;
    patiently(|| fs::rename(&new, path))
}

/// One that isn't there is gone.
fn gone(removed: io::Result<()>) -> io::Result<()> {
    match removed {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        removed => removed,
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::{Cell, RefCell}, collections::BTreeMap};

    use super::*;

    /// What Windows knows, kept to the test; `fails` at one thing.
    #[derive(Clone, Default)]
    struct Told {
        shortcut: PathBuf,
        links: RefCell<Option<String>>,
        entry: RefCell<Option<Entry>>,
        fails: &'static str,
        failed: Cell<bool>,
    }

    impl Told {
        fn unless(&self, what: &str) -> io::Result<()> {
            if self.fails == what { Err(io::Error::other("the test's")) } else { Ok(()) }
        }
    }

    impl Windows for Told {
        fn links(&self) -> Option<String> {
            self.links.borrow().clone()
        }
        fn register_links(&self, program: &Path) -> io::Result<()> {
            // (It may fail having done some of it.)
            *self.links.borrow_mut() = Some(program.display().to_string());
            self.unless("links")
        }
        fn put_links_back(&self, before: Option<&str>) -> io::Result<()> {
            *self.links.borrow_mut() = before.map(str::to_owned);
            Ok(())
        }
        fn shortcut(&self) -> io::Result<PathBuf> {
            Ok(self.shortcut.clone())
        }
        fn write_shortcut(&self, app: &App) -> io::Result<()> {
            fs::write(&self.shortcut, app.launcher().display().to_string())?;
            self.unless("shortcut")
        }
        fn entry(&self) -> Option<Entry> {
            self.entry.borrow().clone()
        }
        fn write_entry(&self, entry: &Entry) -> io::Result<()> {
            *self.entry.borrow_mut() = Some(entry.clone());
            // (Putting it back isn't what fails.)
            if self.failed.replace(true) { Ok(()) } else { self.unless("entry") }
        }
        fn delete_entry(&self) -> io::Result<()> {
            *self.entry.borrow_mut() = None;
            Ok(())
        }
    }

    #[derive(Default)]
    struct Quietly {
        cancels: bool,
    }

    impl Follow for Quietly {
        fn at(&mut self, _: f64) {}
        fn cancelled(&self) -> bool {
            false
        }
        fn settle(&mut self) -> bool {
            !self.cancels
        }
    }

    fn packed(version: &str, words: &str) -> Vec<u8> {
        let folder = tempfile::tempdir().unwrap();
        fs::write(folder.path().join(PROGRAM), format!("{version} {words}")).unwrap();
        fs::write(folder.path().join(CARRIED_LAUNCHER), format!("launcher {version}")).unwrap();
        let mut packed = Vec::new();
        crate::payload::pack(version, folder.path(), &mut packed).unwrap();
        packed
    }

    struct Pc {
        folder: tempfile::TempDir,
        app: App,
        told: Told,
    }

    impl Pc {
        fn new() -> Self {
            let folder = tempfile::tempdir().unwrap();
            let told = Told { shortcut: folder.path().join("Kuvo.lnk"), ..Told::default() };
            Self { app: App::in_local_data(folder.path()), folder, told }
        }

        fn install(&self, packed: &[u8], older: bool) -> Result<Installed, NotInstalled> {
            install(&self.app, &Payload::read(packed).unwrap(), older, &self.told, &mut Quietly::default())
        }

        /// Every file and folder there, and what Windows knows.
        fn all(&self) -> (BTreeMap<PathBuf, Option<Vec<u8>>>, Option<String>, Option<Entry>) {
            let mut all = BTreeMap::new();
            let mut folders = vec![self.folder.path().to_owned()];
            while let Some(folder) = folders.pop() {
                for entry in fs::read_dir(folder).unwrap() {
                    let path = entry.unwrap().path();
                    let is_dir = path.is_dir();
                    all.insert(path.clone(), (!is_dir).then(|| fs::read(&path).unwrap()));
                    if is_dir {
                        folders.push(path);
                    }
                }
            }
            (all, self.told.links(), self.told.entry())
        }
    }

    /// A first install, an update and a repair that fail late leave everything as it was.
    #[test]
    fn a_setup_that_fails_puts_back_whatever_was_there() {
        for there in [None, Some("0.8.0"), Some("0.8.1")] {
            for fails in ["links", "shortcut", "entry"] {
                let mut pc = Pc::new();
                if let Some(version) = there {
                    pc.install(&packed(version, "installed"), false).unwrap();
                }
                let before = pc.all();
                pc.told.fails = fails;
                pc.told.failed.set(false);
                let failed = pc.install(&packed("0.8.1", "new"), false).unwrap_err();
                assert!(matches!(failed.failure, Failure::Broke(..)) && failed.put_back, "{failed:?}");
                assert_eq!(pc.all(), before, "over {there:?}, failing at {fails}");
                // (And the next one goes in.)
                pc.told.fails = "";
                pc.install(&packed("0.8.1", "new"), false).unwrap();
                assert_eq!(fs::read_to_string(pc.app.opens().unwrap()).unwrap(), "0.8.1 new");
                assert_eq!(fs::read_dir(pc.app.versions()).unwrap().count(), 1);
            }
        }
    }

    #[test]
    fn a_setup_cancelled_just_before_the_switch_changes_nothing() {
        let pc = Pc::new();
        pc.install(&packed("0.8.0", "installed"), false).unwrap();
        let before = pc.all();
        let packed = packed("0.8.1", "new");
        let failed = install(&pc.app, &Payload::read(&packed).unwrap(), false, &pc.told, &mut Quietly { cancels: true }).unwrap_err();
        assert!(matches!(failed.failure, Failure::Cancelled) && failed.put_back);
        assert_eq!(pc.all(), before);
    }

    /// A new version something holds open can't be taken out again: the app still opens, and it's
    /// said that it isn't all as it was.
    #[test]
    fn a_rollback_that_cant_finish_says_so_and_leaves_an_app_that_opens() {
        struct Holds(Told, RefCell<Option<fs::File>>);
        impl Windows for Holds {
            fn links(&self) -> Option<String> {
                self.0.links()
            }
            fn register_links(&self, program: &Path) -> io::Result<()> {
                *self.1.borrow_mut() = Some(fs::File::open(program)?);
                Err(io::Error::other("the test's"))
            }
            fn put_links_back(&self, before: Option<&str>) -> io::Result<()> {
                self.0.put_links_back(before)
            }
            fn shortcut(&self) -> io::Result<PathBuf> {
                self.0.shortcut()
            }
            fn write_shortcut(&self, app: &App) -> io::Result<()> {
                self.0.write_shortcut(app)
            }
            fn entry(&self) -> Option<Entry> {
                self.0.entry()
            }
            fn write_entry(&self, entry: &Entry) -> io::Result<()> {
                self.0.write_entry(entry)
            }
            fn delete_entry(&self) -> io::Result<()> {
                self.0.delete_entry()
            }
        }
        let pc = Pc::new();
        pc.install(&packed("0.8.1", "installed"), false).unwrap();
        let holds = Holds(pc.told.clone(), RefCell::default());
        let repair = packed("0.8.1", "new");
        let failed = install(&pc.app, &Payload::read(&repair).unwrap(), false, &holds, &mut Quietly::default()).unwrap_err();
        assert!(!failed.put_back);
        assert!(pc.app.opens().is_some_and(|program| program.is_file()), "a whole version opens");
        drop(holds.1.take());
        pc.install(&repair, false).unwrap();
        assert_eq!(fs::read_dir(pc.app.versions()).unwrap().count(), 1);
    }

    /// What a setup killed at any moment leaves, the next one finishes or puts back.
    #[test]
    fn a_setup_that_was_killed_is_tidied_by_the_next() {
        let pc = Pc::new();
        pc.install(&packed("0.8.1", "installed"), false).unwrap();
        let whole = pc.app.version_folder("0.8.1");
        // Half unpacked, and half deleted.
        for half in [beside(&whole, NEW), beside(&pc.app.version_folder("0.8.0"), GONE)] {
            fs::create_dir(&half).unwrap();
            fs::write(half.join("box"), "half").unwrap();
        }
        fs::write(being_written(&pc.app.launcher()), "half").unwrap();
        // Between the two renames of a repair: nothing is in its place.
        fs::rename(&whole, beside(&whole, OLD)).unwrap();
        // An older setup doesn't take it for a PC with no Kuvo.
        let older = pc.install(&packed("0.8.0", "older"), false).unwrap_err();
        assert!(matches!(older.failure, Failure::Newer(there) if there == "0.8.1"));
        finish_interrupted(&pc.app).unwrap();
        assert_eq!(fs::read_to_string(pc.app.opens().unwrap()).unwrap(), "0.8.1 installed");
        assert_eq!(fs::read_dir(pc.app.versions()).unwrap().count(), 1);
        assert!(!being_written(&pc.app.launcher()).exists());
        pc.install(&packed("0.8.0", "older"), true).unwrap();
        assert_eq!(fs::read_to_string(pc.app.opens().unwrap()).unwrap(), "0.8.0 older");
    }
}
