//! Stops SQLite before each of its writes and removals, as a killed Kuvo would have.

use std::{ffi::{CStr, OsStr, c_char, c_int, c_void}, fs::{self, File}, io, mem::ManuallyDrop, os::{fd::FromRawFd, unix::{ffi::OsStrExt, fs::MetadataExt}}, path::{Path, PathBuf}, sync::{Mutex, MutexGuard, Once, OnceLock, PoisonError}};

use rusqlite::ffi::{sqlite3_syscall_ptr, sqlite3_vfs_find};
use tempfile::TempDir;

type Write = unsafe extern "C" fn(c_int, *const c_void, usize) -> isize;
type WriteAt = unsafe extern "C" fn(c_int, *const c_void, usize, i64) -> isize;
type Unlink = unsafe extern "C" fn(*const c_char) -> c_int;

static WRITE: OnceLock<Write> = OnceLock::new();
static WRITE_AT: OnceLock<WriteAt> = OnceLock::new();
static UNLINK: OnceLock<Unlink> = OnceLock::new();
static WATCHED: Mutex<Option<(PathBuf, Vec<TempDir>)>> = Mutex::new(None);
static ONE: Mutex<()> = Mutex::new(());

fn hold<T>(kept: &Mutex<T>) -> MutexGuard<'_, T> {
    kept.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Every state `home` was in between two steps of SQLite's, from here until `ended`.
pub struct Cuts(#[expect(dead_code, reason = "one is watched at a time")] MutexGuard<'static, ()>);

impl Cuts {
    pub fn of(home: &Path) -> Self {
        let one = hold(&ONE);
        static WATCHING: Once = Once::new();
        WATCHING.call_once(watch);
        *hold(&WATCHED) = Some((home.canonicalize().expect("a home"), vec![]));
        Self(one)
    }

    /// A copy of the home for each, the last one as it is now.
    pub fn ended(self) -> Vec<TempDir> {
        keep(|_| true);
        hold(&WATCHED).take().expect("watched until now").1
    }
}

/// `touches`: whether the step is in the home that's watched. (Other tests use SQLite meanwhile.)
fn keep(touches: impl FnOnce(&Path) -> bool) {
    if let Some((home, cuts)) = &mut *hold(&WATCHED) && touches(home) {
        let cut = tempfile::tempdir().expect("a folder for the copy");
        copy(home, cut.path()).expect("the home is copied");
        cuts.push(cut);
    }
}

fn has(folder: &Path, file: (u64, u64)) -> bool {
    fs::read_dir(folder).into_iter().flatten().flatten().any(|entry| {
        entry.metadata().is_ok_and(|about| (about.dev(), about.ino()) == file || about.is_dir() && has(&entry.path(), file))
    })
}

fn copy(from: &Path, to: &Path) -> io::Result<()> {
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let to = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            fs::create_dir(&to)?;
            copy(&entry.path(), &to)?;
        } else if entry.file_type()?.is_file() {
            match fs::copy(entry.path(), to) {
                // (One of Kuvo's own drafts, that has its name by now.)
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                copied => drop(copied?),
            }
        }
    }
    Ok(())
}

fn keep_before_writing(file: c_int) {
    // SAFETY: SQLite has the file open through this call, and it isn't closed here.
    let open = ManuallyDrop::new(unsafe { File::from_raw_fd(file) });
    keep(|home| open.metadata().is_ok_and(|about| has(home, (about.dev(), about.ino()))));
}

unsafe extern "C" fn write(file: c_int, bytes: *const c_void, count: usize) -> isize {
    keep_before_writing(file);
    // SAFETY: SQLite's own arguments go on to the call it would have made.
    unsafe { WRITE.get().expect("known before it's replaced")(file, bytes, count) }
}

unsafe extern "C" fn write_at(file: c_int, bytes: *const c_void, count: usize, at: i64) -> isize {
    keep_before_writing(file);
    // SAFETY: as above.
    unsafe { WRITE_AT.get().expect("known before it's replaced")(file, bytes, count, at) }
}

unsafe extern "C" fn unlink(path: *const c_char) -> c_int {
    // SAFETY: SQLite gives the path as a C string.
    let named = Path::new(OsStr::from_bytes(unsafe { CStr::from_ptr(path) }.to_bytes()));
    keep(|home| named.starts_with(home));
    // SAFETY: SQLite's own argument goes on to the call it would have made.
    unsafe { UNLINK.get().expect("known before it's replaced")(path) }
}

fn watch() {
    let _open = rusqlite::Connection::open_in_memory().expect("SQLite starts");
    // SAFETY: SQLite's Unix files make these calls through a table meant for this. Each function
    // has the signature of the one it takes the place of, which stays in use for the call itself.
    // (How it writes differs by system: only the calls it was built with are in the table. `off_t`
    // has 64 bits on each of ours. SQLite reads the table without a lock: another test that has a
    // file open meanwhile finds the one call or the other there, and both do the same to its file.)
    unsafe {
        let vfs = sqlite3_vfs_find(std::ptr::null());
        let made = |name: &CStr| (*vfs).xGetSystemCall.expect("a table of calls")(vfs, name.as_ptr());
        let replace = |name: &CStr, with: sqlite3_syscall_ptr| {
            assert_eq!((*vfs).xSetSystemCall.expect("a table of calls")(vfs, name.as_ptr(), with), rusqlite::ffi::SQLITE_OK);
        };
        let call = made(c"write").expect("SQLite writes");
        WRITE.get_or_init(|| std::mem::transmute::<unsafe extern "C" fn(), Write>(call));
        replace(c"write", Some(std::mem::transmute::<Write, unsafe extern "C" fn()>(write)));
        for name in [c"pwrite", c"pwrite64"] {
            if let Some(call) = made(name) {
                WRITE_AT.get_or_init(|| std::mem::transmute::<unsafe extern "C" fn(), WriteAt>(call));
                replace(name, Some(std::mem::transmute::<WriteAt, unsafe extern "C" fn()>(write_at)));
            }
        }
        let call = made(c"unlink").expect("SQLite removes its journal");
        UNLINK.get_or_init(|| std::mem::transmute::<unsafe extern "C" fn(), Unlink>(call));
        replace(c"unlink", Some(std::mem::transmute::<Unlink, unsafe extern "C" fn()>(unlink)));
    }
}
