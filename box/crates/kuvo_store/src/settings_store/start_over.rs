//! Starting over where the settings can't be read. Their file is moved aside as it is, never written
//! over, and an empty one takes its place.

use std::{fs, io, path::{Path, PathBuf}, sync::{Mutex, PoisonError}, time::{Duration, Instant, UNIX_EPOCH}};

use rusqlite::Connection;
use serde_json::{Map, Value, json};

use super::{APPROVAL, AREAS, BUSY, FAMILY, FILE, Open, SETTINGS, STEPS, Settings, UPDATES, bridge_files, read, replace, tell, with_all};
use crate::{files, kuvo_updates, locks::{self, FileLock}, new_sessions, settings, sqlite};

/// The new one, complete. While it's there, what can't be read is still to be moved aside: whoever
/// opens the settings next goes on with that.
const NEXT: &str = "box/settings-next.db";
const DRAFT: &str = "box/settings-next-draft.db";
/// Shared by everything that has the settings open, and one's alone while it moves their file.
const LOCK: &str = "box/.settings.lock";
const UPDATING: &str = "Kuvo is still checking its update on this computer. Try again in a few minutes.";

fn beside(file: &Path, end: &str) -> PathBuf {
    let mut name = file.as_os_str().to_owned();
    name.push(end);
    name.into()
}

pub(super) fn begun(home: &Path) -> io::Result<bool> {
    home.join(NEXT).try_exists()
}

/// Whether anything kept here can't be read.
fn unreadable(home: &Path) -> bool {
    AREAS.iter().any(|area| read(home, area).is_err()) || settings::load(home, false).is_err() || new_sessions::read_approvals(home).is_err()
}

/// What `tried` comes to, once nobody else is in its way.
fn wait<T>(tried: impl Fn() -> io::Result<Option<T>>) -> io::Result<T> {
    let until = Instant::now() + BUSY;
    loop {
        match tried() {
            Ok(Some(made)) => return Ok(made),
            Ok(None) => {}
            Err(error) if error.kind() == io::ErrorKind::WouldBlock && Instant::now() < until => std::thread::sleep(Duration::from_millis(10)),
            Err(error) => return Err(error),
        }
    }
}

/// Nothing's moved while this is held. What another one began to move is moved first.
pub(super) fn lease(home: &Path) -> io::Result<FileLock> {
    let lock = home.join(LOCK);
    wait(|| {
        if begun(home)? {
            let _alone = locks::try_file_lock(&lock)?;
            return finish(home).map(|()| None);
        }
        let held = locks::try_shared_file_lock(&lock)?;
        Ok((!begun(home)?).then_some(held))
    })
}

/// Moves what can't be read aside, and the new one in its place. Stopped anywhere, it's done from
/// there by the next call.
fn finish(home: &Path) -> io::Result<()> {
    let (file, next) = (home.join(FILE), home.join(NEXT));
    if !next.try_exists()? {
        return Ok(());
    }
    let aside = aside(home, &next)?;
    // (Its log goes with it: beside the new one, SQLite would write it into that.)
    for end in ["-wal", "-shm", ""] {
        moved(&beside(&file, end), &beside(&aside, end))?;
    }
    #[cfg(debug_assertions)]
    super::stop_for_test("moved-aside", "start-over", true);
    moved(&next, &file)
}

/// Where it goes, by when the new one was made: the same name each time this is gone on with.
fn aside(home: &Path, next: &Path) -> io::Result<PathBuf> {
    let made = fs::metadata(next)?.modified()?.duration_since(UNIX_EPOCH).unwrap_or_default().as_millis();
    Ok(home.join(format!("box/settings-unreadable-{made}.db")))
}

/// Moves a file that's there, and never over another.
fn moved(from: &Path, to: &Path) -> io::Result<()> {
    if !from.try_exists()? {
        return Ok(());
    }
    if to.try_exists()? {
        return Err(io::Error::new(io::ErrorKind::AlreadyExists, format!("{} is there already", to.display())));
    }
    files::replace_synced(from, to)
}

/// Starts over, where something here can't be read, with what `fill` keeps in the new settings. Where
/// it answers with an error all is as it was, but for `Interrupted`: that's gone on with later.
pub fn start_over(home: &Path, fill: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
    // (Asked for twice at once, the second finds what the first one made.)
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    if !unreadable(home) {
        return Ok(());
    }
    let settings = Settings::of(home);
    let mut kept = settings.connection.lock().unwrap_or_else(PoisonError::into_inner);
    // (No connection stays on the one that's moved.)
    *kept = None;
    let alone = wait(|| locks::try_file_lock(&home.join(LOCK)).map(Some))?;
    // (Going back, that version would have what it had before.)
    if kuvo_updates::on_trial(home) {
        return Err(io::Error::new(io::ErrorKind::ResourceBusy, UPDATING));
    }
    if !begun(home)? {
        make(home, fill).map_err(|error| match error {
            sqlite::Error::ReadLease(error) => error,
            sqlite::Error::Sql(error) | sqlite::Error::Open { source: error, .. } if error.sqlite_error_code() == Some(rusqlite::ErrorCode::DiskFull) => io::Error::new(io::ErrorKind::StorageFull, error),
            error => io::Error::other(error),
        }).inspect_err(|_| {
            for file in [NEXT, DRAFT] {
                drop(sqlite::remove_derived(&home.join(file)));
            }
        })?;
    }
    #[cfg(debug_assertions)]
    super::stop_for_test("made", "start-over", true);
    // (Where only the folder couldn't be synced after the last move, it's done.)
    if let Err(error) = finish(home) && begun(home)? {
        give_up(home).map_err(|error| io::Error::new(io::ErrorKind::Interrupted, error))?;
        return Err(error);
    }
    drop((alone, kept));
    tell(home, AREAS);
    Ok(())
}

/// Puts back what was moved, where the rest couldn't be.
fn give_up(home: &Path) -> io::Result<()> {
    let (file, next) = (home.join(FILE), home.join(NEXT));
    let aside = aside(home, &next)?;
    for end in ["", "-shm", "-wal"] {
        moved(&beside(&aside, end), &beside(&file, end))?;
    }
    fs::remove_file(next)
}

fn make(home: &Path, fill: impl FnOnce() -> io::Result<()>) -> Result<(), sqlite::Error> {
    crate::fence::check()?;
    let (draft, next) = (home.join(DRAFT), home.join(NEXT));
    sqlite::remove_derived(&draft)?;
    files::write_new(&draft, b"")?;
    let db = sqlite::open_wal(&draft, BUSY, FAMILY, STEPS)?;
    db.execute_batch("BEGIN IMMEDIATE")?;
    begin(&db, home)?;
    let (filled, Open { db, .. }, _) = with_all(home, Open { db, _lease: None }, fill);
    filled?;
    db.execute_batch("COMMIT")?;
    // (Closed, SQLite writes its log into it and takes that away: it's one file.)
    db.close().map_err(|(_, error)| error)?;
    if beside(&draft, "-wal").try_exists()? {
        return Err(io::Error::other("the new settings couldn't be closed").into());
    }
    // Two made within the same moment have names of their own. (Some disks keep whole seconds.)
    let file = fs::OpenOptions::new().write(true).open(&draft)?;
    while aside(home, &draft)?.try_exists()? {
        file.set_modified(file.metadata()?.modified()? + Duration::from_secs(1))?;
    }
    file.sync_all()?;
    drop(file);
    Ok(files::replace_synced(&draft, &next)?)
}

/// What new settings have before anything is chosen.
fn begin(db: &Connection, home: &Path) -> Result<(), sqlite::Error> {
    let nothing = Map::new();
    replace(db, SETTINGS, &nothing, &settings::own(Map::new(), true))?;
    // (Every conversation here counts as begun with approvals: one from before them would have Full Access.)
    replace(db, APPROVAL, &nothing, &Map::from_iter([("everywhere".to_owned(), Value::Null), ("since".to_owned(), json!(0))]))?;
    // (That one is also written out, for the updater: a computer isn't given betas for this.)
    if let Some(betas) = kuvo_updates::betas(home) {
        replace(db, UPDATES, &nothing, &Map::from_iter([("betas".to_owned(), Value::Bool(betas))]))?;
    }
    bridge_files::pass_over(db, home)
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use super::*;

    fn put(home: &Path, file: &str, text: &str) {
        files::write_atomic(&home.join(file), text.as_bytes()).unwrap();
    }

    /// What was moved aside, each file with what's in it.
    fn aside(home: &Path) -> BTreeMap<String, Vec<u8>> {
        fs::read_dir(home.join("box")).unwrap().map(|entry| entry.unwrap()).filter_map(|entry| {
            let name = entry.file_name().into_string().unwrap();
            name.starts_with("settings-unreadable-").then(|| (name, fs::read(entry.path()).unwrap()))
        }).collect()
    }

    #[test]
    fn starting_over_keeps_what_cant_be_read_each_time_and_brings_no_older_file_back() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        put(home, "box/work.json", r#"{"projectsFolder":"/before"}"#);
        put(home, "config/opencode/opencode.json", r#"{"model":"old/model"}"#);
        put(home, "box/kuvo-updates.json", r#"{"betas":false}"#);
        Settings::of(home).start().unwrap();
        start_over(home, || Ok(())).unwrap();
        assert!(aside(home).is_empty(), "nothing here can't be read");
        let first = "not a database at all ".repeat(100);
        put(home, FILE, &first);
        assert!(read(home, WORK).is_err());
        let mut told = changes(home, &[WORK]);
        start_over(home, || Ok(())).unwrap();
        assert!(std::pin::pin!(told.changed()).poll(&mut std::task::Context::from_waker(std::task::Waker::noop())).is_ready());
        for _ in 0..2 {
            assert_eq!(read(home, WORK).unwrap(), Map::new());
            assert_eq!(settings::load(home, true).unwrap(), Some(Map::new()));
            assert_eq!(kuvo_updates::chosen_betas(home).unwrap(), Some(false));
            Settings::of(home).start().unwrap();
        }
        let kept = aside(home);
        assert_eq!(kept.values().map(Vec::as_slice).collect::<Vec<_>>(), [first.as_bytes()]);
        // Again, and a setting alone is what's wrong: the first one stays beside it.
        change(home, SETTINGS, |kept| { kept.insert("permissions".into(), json!("by hand")); Ok(()) }).unwrap();
        start_over(home, || Ok(())).unwrap();
        assert_eq!(settings::load(home, true).unwrap(), Some(Map::new()));
        let both = aside(home);
        assert!(both.len() > kept.len() && kept.iter().all(|(name, bytes)| both.get(name) == Some(bytes)));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(home.join(FILE)).unwrap().permissions().mode() & 0o777, 0o600);
        }
    }

    #[test]
    fn stopped_anywhere_its_as_it_was_or_started_over_completely() {
        for moved_before in 0..=3 {
            let home = tempfile::tempdir().unwrap();
            let home = home.path();
            put(home, FILE, "damaged");
            // A draft that never got whole counts for nothing.
            put(home, DRAFT, "half");
            assert!(read(home, WORK).is_err());
            for (end, text) in [("-wal", "its log"), ("-shm", "its index")] {
                put(home, &format!("{FILE}{end}"), text);
            }
            make(home, || Ok(())).unwrap();
            let to = super::aside(home, &home.join(NEXT)).unwrap();
            for end in ["-wal", "-shm", ""].into_iter().take(moved_before) {
                moved(&beside(&home.join(FILE), end), &beside(&to, end)).unwrap();
            }
            assert_eq!(read(home, WORK).unwrap(), Map::new(), "{moved_before}");
            assert!(!begun(home).unwrap());
            assert_eq!(aside(home).into_values().collect::<Vec<_>>(), [&b"damaged"[..], b"its index", b"its log"]);
        }
    }

    #[cfg(unix)]
    #[test]
    fn where_it_cant_be_done_all_is_as_it_was() {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        put(home, FILE, "damaged");
        let allow = |mode| fs::set_permissions(home.join("box"), fs::Permissions::from_mode(mode)).unwrap();
        allow(0o500);
        let failed = start_over(home, || Ok(()));
        allow(0o700);
        assert!(failed.is_err());
        let files = || fs::read_dir(home.join("box")).unwrap().filter(|entry| !entry.as_ref().unwrap().path().ends_with(LOCK)).count();
        assert_eq!(files(), 1);
        assert_eq!(fs::read(home.join(FILE)).unwrap(), b"damaged");
        // What it was to begin with couldn't be kept.
        assert!(start_over(home, || Err(io::Error::other("no"))).is_err());
        assert_eq!(files(), 1);
        // Part of it was moved before it couldn't go on.
        make(home, || Ok(())).unwrap();
        let to = super::aside(home, &home.join(NEXT)).unwrap();
        moved(&home.join(FILE), &to).unwrap();
        give_up(home).unwrap();
        assert_eq!(files(), 1);
        assert_eq!(fs::read(home.join(FILE)).unwrap(), b"damaged");
    }

    /// Another program has the settings open: nothing's moved until it's done with them.
    #[test]
    fn nothing_is_moved_from_under_another_program() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        Settings::of(home).start().unwrap();
        change(home, APPROVAL, |kept| { kept.insert("since".into(), json!("by hand")); Ok(()) }).unwrap();
        let other = lease(home).unwrap();
        std::thread::scope(|threads| {
            let over = threads.spawn(|| start_over(home, || Ok(())));
            std::thread::sleep(Duration::from_millis(100));
            assert!(!over.is_finished() && !begun(home).unwrap() && aside(home).is_empty());
            drop(other);
            over.join().unwrap().unwrap();
        });
        assert_eq!(aside(home).len(), 1);
        // What was begun is gone on with by one of all that open the settings then, and nothing's lost.
        put(home, FILE, "damaged");
        make(home, || change(home, WORK, |kept| { kept.insert("projectsFolder".into(), json!("/new")); Ok(()) })).unwrap();
        std::thread::scope(|threads| {
            for _ in 0..8 {
                threads.spawn(|| drop(lease(home).unwrap()));
            }
        });
        assert_eq!(aside(home).len(), 2);
        assert_eq!(read(home, WORK).unwrap()["projectsFolder"], "/new");
    }

    #[test]
    fn it_waits_until_an_update_is_kept_and_no_conversation_is_from_before_approvals() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        put(home, FILE, "damaged");
        put(home, "run/previous", "versions/older/bin");
        assert_eq!(start_over(home, || Ok(())).unwrap_err().to_string(), UPDATING);
        assert_eq!(fs::read(home.join(FILE)).unwrap(), b"damaged");
        fs::remove_file(home.join("run/previous")).unwrap();
        start_over(home, || Ok(())).unwrap();
        assert_eq!(new_sessions::approvals(home)["since"], 0);
        assert_eq!(new_sessions::start(home).unwrap(), new_sessions::Start::default());
        // How sessions start is no answer to that alone.
        change(home, APPROVAL, |kept| { kept.insert("fullAccess".into(), json!("yes")); Ok(()) }).unwrap();
        start_over(home, || Ok(())).unwrap();
        assert!(new_sessions::read_approvals(home).is_ok());
    }
}
