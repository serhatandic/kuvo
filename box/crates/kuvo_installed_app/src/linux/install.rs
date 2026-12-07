//! Putting a version of the app there: the first one, a newer one, or the same one again. Everything
//! big happens beside what's installed, and what was there opens until `current` is replaced, in one
//! rename. Where a step fails, what was there before is there still.

use std::{
    ffi::OsStr,
    fs::{self, File},
    io::{self, Write as _},
    os::unix::{ffi::OsStrExt as _, fs::{OpenOptionsExt as _, PermissionsExt as _}},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

use super::{CARRIED_LAUNCHER, Command, Entries, MARK, PICTURE, RELEASE};
use crate::{App, CURRENT, PREVIOUS, PROGRAM, version};

/// Why it isn't installed. What was there before is there still.
#[derive(Debug)]
pub enum Failure {
    /// A newer Kuvo is installed (its version), and going back to this one wasn't asked for.
    Newer(String),
    /// Something that isn't Kuvo's is where its folder goes.
    NotOurs(PathBuf),
    /// The system refused, or something broke: what was being done, and why.
    Broke(&'static str, io::Error),
}

#[derive(Debug)]
pub struct Installed {
    /// The version that was there.
    pub before: Option<String>,
    pub command: Command,
}

fn doing(what: &'static str) -> impl Fn(io::Error) -> Failure {
    move |error| Failure::Broke(what, error)
}

/// Puts the unpacked `release`, Kuvo `version`, in `app`, with its `entries`. `unversioned`: the
/// version of an app from before versions, which it takes over. `older`: even where a newer one is
/// there. `stop`: set where the person stops it, which counts until the new version is put in place, and
/// comes back as a [`Failure::Broke`] that was interrupted. The app's [`Lock`](super::Lock) is held by
/// whoever asks.
pub fn put(app: &App, entries: &Entries, release: &Path, version: &str, unversioned: Option<&str>, older: bool, stop: &AtomicBool) -> Result<Installed, Failure> {
    let ours = app.installed();
    if !ours && !free(app.folder()).map_err(doing("look at Kuvo’s folder"))? {
        return Err(Failure::NotOurs(app.folder().to_owned()));
    }
    let before = app.current().or_else(|| unversioned.filter(|_| ours).map(str::to_owned));
    if !older
        && let Some(before) = &before
        && version::order(version, before) == Some(std::cmp::Ordering::Less)
    {
        return Err(Failure::Newer(before.clone()));
    }
    let earlier = ours.then(|| app.entries_noted(entries)).filter(|earlier| earlier.data() != entries.data());
    // (One that was cut short leaves its folder, with nothing in it to open.)
    let nothing_opens = !ours || before.is_none() && !app.launcher().exists();
    let mut undo = Undo { app, entries, earlier: earlier.as_ref(), first: nothing_opens, aside: None, put: None, selected: None, done: false };
    let making = doing("make Kuvo’s folder");
    let mark = || write_in_place(&app.folder().join(MARK), entries.data().as_os_str().as_bytes(), 0o644);
    // (Marked before there's anything in it: one cut short is always known as Kuvo's.)
    if !ours {
        fs::create_dir_all(app.folder()).and_then(|()| mark()).map_err(&making)?;
    }
    fs::create_dir_all(app.versions()).map_err(&making)?;
    finish_interrupted(app).map_err(&making)?;

    let whole = app.version_folder(version);
    let new = beside(&whole, NEW);
    copy_release(release, &new, stop).map_err(doing("copy Kuvo’s files"))?;
    let placing = doing("put the new version in its place");
    if whole.exists() {
        let kept = beside(&whole, OLD);
        fs::rename(&whole, &kept).map_err(&placing)?;
        undo.aside = Some((kept, whole.clone()));
    }
    fs::rename(&new, &whole).map_err(&placing)?;
    undo.put = Some(whole.clone());
    // (On the disk before anything names it: a power cut never leaves `current` naming half of it.)
    sync_folder(&app.versions()).map_err(&placing)?;

    let command = entries.write(app, &whole.join(PICTURE)).map_err(doing("add Kuvo to your apps"))?;
    // (Where they're somewhere else now, noted once they're there: cut short, the next one goes on.)
    if ours {
        mark().map_err(&placing)?;
    }
    // (Written before the switch, which then needs no space.)
    let launcher = fs::read(whole.join(CARRIED_LAUNCHER)).map_err(&placing)?;
    let launcher = if fs::read(app.launcher()).ok().as_ref() == Some(&launcher) { None } else { Some(write_beside(&app.launcher(), &launcher, 0o755).map_err(&placing)?) };
    undo.selected = Some([CURRENT, PREVIOUS].map(|name| (app.folder().join(name), fs::read(app.folder().join(name)).ok())));
    app.select(version, None).map_err(&placing)?;
    // (Last: until here an app from before versions opens as it did, from this very path.)
    if let Some(launcher) = launcher {
        fs::rename(launcher, app.launcher()).and_then(|()| sync_folder(app.folder())).map_err(&placing)?;
    }
    undo.done = true;

    if let Some(earlier) = &earlier {
        earlier.forget_menu();
    }
    entries.refresh();
    Ok(Installed { before, command })
}

impl App {
    /// Takes away what this version replaced: the other versions, and what an app from before
    /// versions left. One that's still open stays whole, and goes the next time.
    pub fn tidy(&self) {
        let open: Vec<PathBuf> = self.running().into_iter().filter_map(|(_, program)| program.parent().map(Path::to_owned)).collect();
        let keeps = [self.current(), self.previous()].map(|version| version.map(|version| self.version_folder(&version)));
        let folder = self.versions().canonicalize().unwrap_or_else(|_| self.versions());
        for other in fs::read_dir(self.versions()).into_iter().flatten().flatten() {
            let path = other.path();
            if !keeps.contains(&Some(path.clone())) && !open.contains(&folder.join(other.file_name())) {
                let _ = discard(&path);
            }
        }
        if self.current().is_some() && !open.iter().any(|program| Some(program.as_path()) == folder.parent()) {
            let _ = fs::remove_dir_all(self.folder.join(RELEASE));
            for file in [PICTURE, "install.sh"] {
                let _ = fs::remove_file(self.folder.join(file));
            }
        }
    }

    /// The entries it was installed with, where it noted them; else `otherwise`.
    pub(super) fn entries_noted(&self, otherwise: &Entries) -> Entries {
        let noted = fs::read(self.folder.join(MARK)).unwrap_or_default();
        otherwise.under(Path::new(OsStr::from_bytes(&noted)))
    }
}

/// Puts back what was there, where the install doesn't get to its end.
struct Undo<'a> {
    app: &'a App,
    entries: &'a Entries,
    /// Where they were, if somewhere else.
    earlier: Option<&'a Entries>,
    /// Nothing was there: all of it goes.
    first: bool,
    /// This same version, set aside: where it's kept, and where it was.
    aside: Option<(PathBuf, PathBuf)>,
    put: Option<PathBuf>,
    selected: Option<[(PathBuf, Option<Vec<u8>>); 2]>,
    done: bool,
}

impl Drop for Undo<'_> {
    fn drop(&mut self) {
        if self.done {
            return;
        }
        if self.first {
            self.entries.remove(self.app);
            let _ = fs::remove_dir_all(self.app.folder());
            return;
        }
        for (path, before) in self.selected.take().into_iter().flatten() {
            let _ = match before {
                Some(before) => write_in_place(&path, &before, 0o644),
                None => fs::remove_file(&path),
            };
        }
        if let Some(earlier) = self.earlier {
            let _ = write_in_place(&self.app.folder().join(MARK), earlier.data().as_os_str().as_bytes(), 0o644);
            self.entries.forget_menu();
        }
        // (Never the one that opens: where `current` couldn't be put back, it names this one, whole.)
        if let Some(put) = self.put.as_ref().filter(|put| self.aside.is_some() || self.app.current().map(|now| self.app.version_folder(&now)).as_ref() != Some(*put)) {
            let _ = discard(put);
        }
        if let Some((kept, whole)) = &self.aside {
            let _ = fs::rename(kept, whole);
        }
        let _ = finish_interrupted(self.app);
    }
}

/// Whether a folder can be made there: nothing is, or a folder with nothing in it but a mark that was
/// being written (an install cut short).
fn free(folder: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(folder) {
        Ok(there) if there.is_dir() => {
            let marking = beside(Path::new(MARK), NEW);
            Ok(fs::read_dir(folder)?.all(|entry| entry.is_ok_and(|entry| entry.file_name() == marking.as_os_str())))
        }
        Ok(_) => Ok(false),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(true),
        Err(error) => Err(error),
    }
}

/// Copies what a version is out of an unpacked release, and nothing else that's there, on to the
/// disk.
fn copy_release(release: &Path, to: &Path, stop: &AtomicBool) -> io::Result<()> {
    let go_on = || if stop.load(Ordering::Relaxed) { Err(io::Error::from(io::ErrorKind::Interrupted)) } else { Ok(()) };
    fs::create_dir(to)?;
    for file in [PROGRAM, CARRIED_LAUNCHER, PICTURE] {
        go_on()?;
        copy_file(&release.join(file), &to.join(file))?;
    }
    let (carried, box_release) = (release.join(RELEASE), to.join(RELEASE));
    fs::create_dir(&box_release)?;
    for entry in fs::read_dir(&carried)? {
        let name = entry?.file_name();
        go_on()?;
        copy_file(&carried.join(&name), &box_release.join(&name))?;
    }
    go_on()?;
    sync_folder(&box_release)?;
    sync_folder(to)
}

fn copy_file(from: &Path, to: &Path) -> io::Result<()> {
    let there = fs::symlink_metadata(from).map_err(|error| io::Error::new(error.kind(), format!("{}: {error}", from.display())))?;
    if !there.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, format!("{} isn’t a file", from.display())));
    }
    let mode = if there.permissions().mode() & 0o111 == 0 { 0o644 } else { 0o755 };
    let mut new = File::options().write(true).create_new(true).mode(mode).open(to)?;
    io::copy(&mut File::open(from)?, &mut new)?;
    new.sync_all()
}

/// Writes a file beside its place and renames it there, so it's always whole.
pub(super) fn write_in_place(path: &Path, bytes: &[u8], mode: u32) -> io::Result<()> {
    let new = write_beside(path, bytes, mode)?;
    fs::rename(&new, path).inspect_err(|_| drop(fs::remove_file(&new)))
}

/// Writes what `path` will be beside it, on to the disk; where that is.
fn write_beside(path: &Path, bytes: &[u8], mode: u32) -> io::Result<PathBuf> {
    let new = beside(path, NEW);
    let _ = fs::remove_file(&new);
    let mut file = File::options().write(true).create_new(true).mode(mode).open(&new)?;
    file.write_all(bytes).and_then(|()| file.sync_all()).inspect_err(|_| drop(fs::remove_file(&new)))?;
    Ok(new)
}

fn sync_folder(folder: &Path) -> io::Result<()> {
    File::open(folder)?.sync_all()
}

const NEW: &str = ".new";
const OLD: &str = ".old";
const GONE: &str = ".gone";

/// A path under another name, while what's there is being put there or taken away. A version under
/// its own name, or set aside (`.old`), is always whole; one that's half there is `.new` or `.gone`.
fn beside(path: &Path, what: &str) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_owned();
    name.push(what);
    path.with_file_name(name)
}

/// Takes a whole version away: out of its place in one step, then its files.
fn discard(version: &Path) -> io::Result<()> {
    let gone = beside(version, GONE);
    remove_folder(&gone)?;
    match fs::rename(version, &gone) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        moved => moved.and_then(|()| remove_folder(&gone)),
    }
}

pub(super) fn remove_folder(folder: &Path) -> io::Result<()> {
    match fs::remove_dir_all(folder) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        done => done,
    }
}

/// An install that was killed can leave a version half there, or one set aside with nothing in its
/// place: the first goes, the second goes back. So does what a removal left.
fn finish_interrupted(app: &App) -> io::Result<()> {
    remove_folder(&app.aside())?;
    for file in [app.launcher(), app.folder().join(CURRENT), app.folder().join(PREVIOUS), app.folder().join(MARK)] {
        match fs::remove_file(beside(&file, NEW)) {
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
