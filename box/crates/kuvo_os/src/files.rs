//! The file system where systems differ: renames that publish, replace or exchange, links,
//! modes and owners, opening a file without following a link or waiting on a pipe, file
//! identities, and paths and errors as Node names them. Callers carry no `cfg` of their own.

#[cfg(unix)]
#[path = "files/unix.rs"]
mod imp;
#[cfg(windows)]
#[path = "files/windows.rs"]
mod imp;
#[cfg(debug_assertions)]
#[path = "files/said.rs"]
mod said;

pub use imp::*;

use std::{
    fs::{self, File, Metadata, OpenOptions},
    io,
    path::{Path, PathBuf},
};

/// Puts `from` in the place of `to`, whatever is there.
pub fn replace(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(debug_assertions)]
    said::replacing(from, to);
    imp::replace(from, to)
}

/// Hands a file's or a folder's writes to its disk (see each system's own).
pub fn write_out(path: &Path, folder: bool) -> io::Result<()> {
    note_wait(path);
    imp::write_out(path, folder)
}

/// Hands the names in a folder to its disk, as `write_out` does.
pub fn sync_dir(folder: &Path) -> io::Result<()> {
    note_wait(folder);
    imp::sync_dir(folder)
}

/// For the scenarios that count what's saved: a debug build says a wait for the disk made
/// elsewhere than here.
pub fn note_wait(_path: &Path) {
    #[cfg(debug_assertions)]
    said::waited(_path);
}

/// As `note_wait`, for bytes added to a file that stays.
pub fn note_added(_path: &Path, _bytes: usize) {
    #[cfg(debug_assertions)]
    said::added(_path, _bytes);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryKind {
    File,
    Directory,
    Link,
    Other,
}

/// Keep operations on direct children tied to one real directory. Unix uses
/// descriptor-relative operations. Windows denies directory deletion and
/// renaming for the lifetime of the handle.
pub struct PinnedDirectory {
    handle: File,
    path: PathBuf,
}

impl PinnedDirectory {
    pub fn open(path: &Path) -> io::Result<Self> {
        Ok(Self { handle: imp::hold_directory(path)?, path: path.to_owned() })
    }

    pub fn check(&self) -> io::Result<()> {
        let current = imp::hold_directory(&self.path)?;
        let a = opened_file_stamp(&self.handle)?;
        let b = opened_file_stamp(&current)?;
        if (a.device, a.file) != (b.device, b.file) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Ok(())
    }

    pub fn publish(&self, name: &str, bytes: &[u8], replace: bool) -> io::Result<()> {
        self.publish_checked(name, bytes, replace, None, || Ok(()))
    }

    fn check_child(&self, name: impl AsRef<std::ffi::OsStr>) -> io::Result<()> {
        let name = name.as_ref();
        if Path::new(name).file_name() != Some(name) || name.as_encoded_bytes().contains(&b':') {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        self.check()
    }
}

/// Whether two full paths name one folder here: the same path, or one that differs only in the case
/// of its letters where the disk says both are the same folder. Never by the spelling alone: on a
/// disk that tells `App` from `app` they're two folders, whichever system it is. One that isn't
/// there, or can't be looked at, is only the folder it's spelled as.
pub fn same_folder(one: &Path, other: &Path) -> bool {
    one == other || (same_but_for_case(one, other) && one_on_disk(one, other))
}

/// Whether `inside` is `folder` or in it, its folders told as `same_folder` does.
pub fn folder_holds(folder: &Path, inside: &Path) -> bool {
    if inside.starts_with(folder) {
        return true;
    }
    let deeper = inside.components().count().checked_sub(folder.components().count());
    deeper.and_then(|deeper| inside.ancestors().nth(deeper)).is_some_and(|there| same_folder(folder, there))
}

fn same_but_for_case(one: &Path, other: &Path) -> bool {
    let (mut one, mut other) = (one.components(), other.components());
    loop {
        match (one.next(), other.next()) {
            (None, None) => return true,
            (Some(a), Some(b)) if a == b => {}
            (Some(a), Some(b)) => {
                let lower = |part: std::path::Component<'_>| part.as_os_str().to_str().map(str::to_lowercase);
                if lower(a).is_none_or(|a| lower(b) != Some(a)) {
                    return false;
                }
            }
            _ => return false,
        }
    }
}

fn one_on_disk(one: &Path, other: &Path) -> bool {
    let at = |path: &Path| {
        let stamp = file_stamp(path).ok()?;
        (path.is_dir() && stamp.file != 0).then_some((stamp.device, stamp.file))
    };
    at(one).is_some_and(|one| at(other) == Some(one))
}

/// Native identity and revision of an input to a resumable local index.
/// Replacing a file changes identity even when its size and mtime are kept.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct FileStamp {
    pub device: u64,
    pub file: u128,
    pub created_ns: Option<i128>,
    pub modified_ns: i128,
    pub changed_ns: i128,
    pub size: u64,
}

impl FileStamp {
    /// Whether a directory scan starting at this time can distinguish a
    /// later rename by its timestamp. Allow for a coarse kernel clock tick
    /// (up to 10 ms on Linux and 15.625 ms on Windows). Never one without a time: the top folder of
    /// a FAT or exFAT disk has none on a Mac, and doesn't change with its names.
    pub fn predates_scan(&self, start: std::time::SystemTime) -> bool {
        // (Whole seconds only: a disk that keeps no finer time, some of them only every other one.)
        let coarse = self.modified_ns % 1_000_000_000 == 0 && self.changed_ns % 1_000_000_000 == 0;
        // (exFAT keeps steps of 10 ms.)
        let steps = self.modified_ns % 10_000_000 == 0 && self.changed_ns % 10_000_000 == 0;
        let tick_ns = if coarse { 2_000_000_000 } else if cfg!(target_os = "macos") && !steps { 1_000 } else { 20_000_000 };
        if self.modified_ns <= 0 || self.changed_ns <= 0 {
            return false;
        }
        start.duration_since(std::time::UNIX_EPOCH).is_ok_and(|elapsed| {
            self.modified_ns.max(self.changed_ns) < elapsed.as_nanos() as i128 - tick_ns
        })
    }

    /// When the file last changed in a way a retained-work stamp tracks. Unix keeps
    /// the inode change time. Windows moves its change time for metadata the box
    /// itself touches on every start, so there the last write time stands for it.
    pub fn retained_change_ns(&self) -> i128 {
        if cfg!(windows) {
            self.modified_ns
        } else {
            self.changed_ns
        }
    }
}

/// The space on the file system a folder is on, in bytes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DiskSpace {
    /// What this account may still write.
    pub available: u64,
    pub total: u64,
}

/// The folder a path is in; `.` for a bare name.
pub fn parent(path: &Path) -> io::Result<&Path> {
    path.parent()
        .map(|parent| {
            if parent.as_os_str().is_empty() {
                Path::new(".")
            } else {
                parent
            }
        })
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path has no parent"))
}

/// Opens a file to read without following a link at its leaf or waiting on a pipe's writer.
/// Windows has no pipes in folders to wait on; a link there is refused by looking first.
pub fn open_plain(file: &Path) -> io::Result<File> {
    if cfg!(windows) && fs::symlink_metadata(file)?.file_type().is_symlink() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    no_follow_no_wait(OpenOptions::new().read(true)).open(file)
}

/// Opens a file to read without waiting on a pipe's writer.
pub fn open_without_waiting(path: &Path) -> io::Result<File> {
    no_wait(OpenOptions::new().read(true)).open(path)
}

/// Copies the link at `from` to `to`, as a folder's or a file's as it was (Windows makes them
/// apart).
pub fn copy_link(from: &Path, to: &Path, info: &Metadata) -> io::Result<()> {
    symlink(&fs::read_link(from)?, to, link_to_folder(info))
}

/// Removes the link at `link` itself, never what it points at (Windows keeps a folder's link as a
/// folder entry). Anything there that isn't a link is refused.
pub fn remove_link(link: &Path) -> io::Result<()> {
    let info = fs::symlink_metadata(link)?;
    if !info.file_type().is_symlink() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    if link_to_folder(&info) {
        fs::remove_dir(link)
    } else {
        fs::remove_file(link)
    }
}

/// Whether the account may run a program at `file`, as PATH search does: on Windows a file
/// without an extension is tried with PATHEXT's.
pub fn find_runnable(file: &Path) -> Option<PathBuf> {
    let found = |path: &Path| fs::metadata(path).is_ok_and(|info| info.is_file());
    if found(file) && may_run(file) {
        return Some(file.to_path_buf());
    }
    if cfg!(windows) && file.extension().is_none() {
        let extensions = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
        for extension in extensions
            .split(';')
            .filter(|extension| !extension.is_empty())
        {
            let mut candidate = file.as_os_str().to_os_string();
            candidate.push(extension);
            let path = PathBuf::from(candidate);
            if found(&path) {
                return Some(path);
            }
        }
    }
    None
}

/// A real path as Node's `realpath` names it: Windows gives a verbatim one (`\\?\C:\a`,
/// `\\?\UNC\host\share`); Node gives `C:\a` and `\\host\share`.
pub fn node_real_path(path: PathBuf) -> PathBuf {
    if !cfg!(windows) {
        return path;
    }
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    match text.strip_prefix(r"\\?\") {
        Some(rest) => PathBuf::from(rest),
        None => path,
    }
}

/// The error Node reports for `at`: Windows answers listing a link that leads round to itself
/// as "not a folder", where libuv reads the link and says it loops, as following it does.
pub fn node_loop_error(at: &Path) -> Option<io::Error> {
    // ERROR_CANT_RESOLVE_FILENAME: a link that leads round to itself.
    const LOOP: i32 = 1921;
    (cfg!(windows)
        && fs::symlink_metadata(at).is_ok_and(|info| info.file_type().is_symlink())
        && fs::metadata(at)
            .err()
            .and_then(|error| error.raw_os_error())
            == Some(LOOP))
    .then(|| io::Error::from_raw_os_error(LOOP))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A time tells of a later change only once it's older than its disk's own steps, and a folder
    /// without one never does (the top of a FAT or exFAT disk on a Mac).
    #[test]
    fn a_time_tells_of_a_change_only_past_its_disks_steps() {
        let now = std::time::UNIX_EPOCH + std::time::Duration::from_nanos(1_800_000_000_123_456_789);
        let tells = |changed_ns: i128| {
            FileStamp { device: 1, file: 1, created_ns: None, modified_ns: changed_ns, changed_ns, size: 0 }.predates_scan(now)
        };
        assert!(!tells(0));
        assert!(!tells(-1_000_000_000));
        // Whole seconds, steps of 10 ms, and finer times.
        assert!(!tells(1_799_999_999_000_000_000) && tells(1_799_999_997_000_000_000));
        assert!(!tells(1_800_000_000_120_000_000) && tells(1_800_000_000_090_000_000));
        assert!(!tells(1_800_000_000_123_456_788) && tells(1_800_000_000_100_000_001));
    }

    #[test]
    fn pinned_publish_leaves_a_concurrent_edit_and_cleans_the_draft() {
        let root = tempfile::tempdir().unwrap();
        let dir = PinnedDirectory::open(root.path()).unwrap();
        let file = root.path().join("notes.md");
        fs::write(&file, "before").unwrap();
        let result = dir.publish_checked("notes.md", b"mine", true, None, || {
            fs::write(&file, "another edit")?;
            Err(io::ErrorKind::AlreadyExists.into())
        });
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read_to_string(file).unwrap(), "another edit");
        assert_eq!(dir.entries().unwrap().len(), 1);
    }

    #[test]
    fn letter_case_never_makes_two_folders_one() {
        let root = tempfile::tempdir().unwrap();
        let (upper, lower) = (root.path().join("App"), root.path().join("app"));
        fs::create_dir_all(upper.join("Sub")).unwrap();
        // (Whether this disk tells the two apart is asked of it: a Mac's or Windows' may.)
        let one = lower.exists();
        assert_eq!(same_folder(&upper, &lower), one);
        assert_eq!(folder_holds(&upper, &lower.join("sub")), one);
        assert_eq!(folder_holds(&lower, &upper.join("Sub")), one);
        assert!(same_folder(&upper, &upper) && folder_holds(&upper, &upper.join("Sub")));
        if !one {
            fs::create_dir(&lower).unwrap();
            assert!(!same_folder(&upper, &lower) && !folder_holds(&upper, &lower.join("Sub")));
        }
        // Folders that aren't there are only what they're spelled as, and so is any other name.
        let gone = root.path().join("Gone");
        assert!(same_folder(&gone, &gone) && !same_folder(&gone, &root.path().join("gone")));
        assert!(!same_folder(&upper, &root.path().join("App2")) && !folder_holds(&upper, root.path()));
    }

    #[test]
    fn removing_a_link_leaves_what_it_points_at_and_refuses_a_real_entry() {
        let root = tempfile::tempdir().unwrap();
        let (folder, file) = (root.path().join("folder"), root.path().join("file"));
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("inside"), "kept").unwrap();
        fs::write(&file, "kept").unwrap();
        let (to_folder, to_file) = (root.path().join("to-folder"), root.path().join("to-file"));
        // Windows makes links only with Developer Mode or the right privilege.
        if symlink(&folder, &to_folder, true).is_err() {
            return;
        }
        symlink(&file, &to_file, false).unwrap();

        remove_link(&to_folder).unwrap();
        remove_link(&to_file).unwrap();

        assert!(fs::symlink_metadata(&to_folder).is_err());
        assert!(fs::symlink_metadata(&to_file).is_err());
        assert_eq!(fs::read(folder.join("inside")).unwrap(), b"kept");
        assert!(remove_link(&file).is_err() && remove_link(&folder).is_err());
        assert_eq!(fs::read(&file).unwrap(), b"kept");
    }
}
