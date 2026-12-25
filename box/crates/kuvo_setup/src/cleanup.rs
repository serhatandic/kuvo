//! Credential cleanup for machine homes. An unlink is acknowledged only after
//! supported stores are empty and their parent directories have been synced.

use std::{
    fs, io,
    path::Path,
    time::{Duration, Instant},
};

use kuvo_store::files::{erase_tree, remove_file_synced};
use rusqlite::{Connection, OpenFlags};

use crate::storage::Files;

pub(crate) fn clear(files: &Files) -> io::Result<()> {
    let _copy = crate::seed::lock(files)?;
    for name in [
        "KUVO_ENGINE_DATA",
        "KUVO_ENGINE_DB_FOLDER",
        "KUVO_AGENTS_HOME",
        "KUVO_KEYS",
        "KUVO_INTEGRATIONS",
        "KUVO_HOST_URL",
    ] {
        if std::env::var_os(name).is_some_and(|value| !value.is_empty()) {
            return Err(io::Error::other(
                "unlink needs the relocated credential store",
            ));
        }
    }
    if std::env::var("KUVO_KEYS_ON_HOST").as_deref() == Ok("1") {
        return Err(io::Error::other("unlink needs the host's key helper"));
    }
    clear_in(files, true)
}

/// The sign-ins kept in the folder, cleared by a removal (`leaving`) once the Keychain's and the
/// keyring's items its accounts named have been signed out and nothing of Kuvo's runs.
pub(crate) fn clear_stores(files: &Files) -> io::Result<()> {
    let _copy = crate::seed::lock(files)?;
    remove_file_synced(&files.path(crate::set_up_on::NOTE))?;
    let cleared = clear_in(files, false);
    // (Antigravity's sign-ins are in its own profile, in the folder.)
    let profile = files.path("agents/antigravity/profile");
    let gone = metadata(&profile).and_then(|there| there.map_or(Ok(()), |_| erase(&profile)));
    cleared.and(gone)
}

/// What was cleared so far: one sign-in that can't be doesn't keep the rest, and the first is told at
/// the end.
struct Cleared(io::Result<()>);

impl Cleared {
    fn and(&mut self, done: io::Result<()>) {
        if self.0.is_ok() {
            self.0 = done;
        }
    }

    /// A folder's entries: none where it can't be read, which is told.
    fn entries(&mut self, root: &Path, folder: &Path) -> Vec<fs::DirEntry> {
        entries(root, folder).unwrap_or_else(|error| {
            self.and(Err(error));
            Vec::new()
        })
    }
}

/// `mac_helper`: on a Mac, Claude Code's added accounts keep their sign-ins in the Keychain, which
/// only a removal signs out first (`leaving`); a plain unlink refuses there, as it did.
fn clear_in(files: &Files, mac_helper: bool) -> io::Result<()> {
    let root = files.path("").canonicalize()?;
    let mut cleared = Cleared(Ok(()));
    let engine = root.join("data/opencode");
    for entry in cleared.entries(&root, &engine) {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if starts_with_file(name, "auth.json") {
            cleared.and(remove_file_synced(&entry.path()));
        } else if name.starts_with("opencode") && name.ends_with(".db") {
            cleared.and(clear_engine_file(&engine, &entry, name));
        }
    }
    // (OpenCode's old databases, and what's kept of them, have sign-ins too.)
    for entry in cleared.entries(&root, &root.join("data/opencode-migration")) {
        if entry.file_type().is_ok_and(|kind| kind.is_file()) && entry.path().extension().is_some_and(|kind| kind == "db") {
            cleared.and(clear_engine(&entry.path()));
        }
    }
    let agents = root.join("agents");
    for each in kuvo_store::secret_places::AGENTS_WITH_SIGN_INS.iter().copied() {
        let folder = agents.join(each);
        if mac_helper && kuvo_os::platform::ON_MAC && each == "claude" && metadata(&folder)?.is_some() {
            return Err(io::Error::other("unlink needs the Mac credential helper"));
        }
        clear_agent(&root, &folder, each == "claude", &mut cleared);
    }
    for relative in ["integrations", "keys", "box/keys", "box/bot-keys"] {
        cleared.and(clear_place(&root, relative, erase));
    }
    for relative in ["run/seeded.json", "run/.ssh-fresh-add", "run/.ssh-copied-sign-ins.json"] {
        cleared.and(clear_place(&root, relative, remove_file_synced));
    }
    cleared.0
}

fn clear_place(root: &Path, relative: &str, remove: impl FnOnce(&Path) -> io::Result<()>) -> io::Result<()> {
    let path = root.join(relative);
    if metadata(&path)?.is_none() {
        return Ok(());
    }
    parent_in_home(root, &path)?;
    remove(&path)
}

/// All of a folder of sign-ins that can go.
fn erase(folder: &Path) -> io::Result<()> {
    erase_tree(folder, Instant::now() + Duration::from_secs(5)).map_err(io::Error::from)
}

fn clear_engine_file(engine: &Path, entry: &fs::DirEntry, name: &str) -> io::Result<()> {
    if !entry.file_type()?.is_file() {
        return Err(io::Error::other("invalid engine credential database"));
    }
    for suffix in ["-wal", "-shm", "-journal"] {
        if let Some(found) = metadata(&engine.join(format!("{name}{suffix}")))?
            && !found.is_file()
        {
            return Err(io::Error::other("invalid engine credential sidecar"));
        }
    }
    clear_engine(&entry.path())
}

/// The tables OpenCode keeps sign-ins in.
const SIGN_IN_TABLES: [&str; 4] = ["credential", "account_state", "account", "control_account"];

fn clear_engine(path: &Path) -> io::Result<()> {
    let mut db = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(io::Error::other)?;
    db.busy_timeout(Duration::from_secs(5))
        .map_err(io::Error::other)?;
    db.pragma_update(None, "trusted_schema", false)
        .map_err(io::Error::other)?;
    db.pragma_update(None, "secure_delete", true)
        .map_err(io::Error::other)?;
    db.pragma_update(None, "synchronous", "FULL")
        .map_err(io::Error::other)?;
    let tx = db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(io::Error::other)?;
    let mut has = Vec::new();
    for table in SIGN_IN_TABLES {
        let there: bool = tx
            .query_row("SELECT EXISTS (SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?1)", [table], |row| row.get(0))
            .map_err(io::Error::other)?;
        if there {
            tx.execute(&format!("DELETE FROM {table}"), []).map_err(io::Error::other)?;
            ensure_empty(&tx, table)?;
            has.push(table);
        }
    }
    tx.commit().map_err(io::Error::other)?;
    let busy: i64 = db
        .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get(0))
        .map_err(io::Error::other)?;
    if busy != 0 {
        return Err(io::Error::other("credential WAL is busy"));
    }
    for table in has {
        ensure_empty(&db, table)?;
    }
    Ok(())
}

fn ensure_empty(db: &Connection, table: &str) -> io::Result<()> {
    let remains: bool = db
        .query_row(&format!("SELECT EXISTS (SELECT 1 FROM {table})"), [], |row| {
            row.get(0)
        })
        .map_err(io::Error::other)?;
    if remains {
        return Err(io::Error::other("engine credentials remain"));
    }
    Ok(())
}

fn clear_agent(root: &Path, folder: &Path, claude_root: bool, cleared: &mut Cleared) {
    for entry in cleared.entries(root, folder) {
        let path = entry.path();
        let name = entry.file_name();
        if claude_root && name == "tokens" {
            cleared.and(erase(&path));
        } else if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            clear_agent(root, &path, false, cleared);
        } else if name.to_str().is_some_and(|name| {
            name.starts_with(".auth-")
                || kuvo_store::secret_places::AGENT_SIGN_IN_FILES
                    .iter()
                    .any(|file| starts_with_file(name, file))
        }) {
            cleared.and(remove_file_synced(&path));
        }
    }
}

fn starts_with_file(name: &str, file: &str) -> bool {
    name == file
        || name
            .strip_prefix(file)
            .is_some_and(|suffix| suffix.starts_with('.'))
}

fn metadata(path: &Path) -> io::Result<Option<fs::Metadata>> {
    match path.symlink_metadata() {
        Ok(info) => Ok(Some(info)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn parent_in_home(root: &Path, path: &Path) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("invalid credential path"))?;
    if !parent.starts_with(root) || parent.canonicalize()? != parent {
        return Err(io::Error::other("a credential folder was redirected"));
    }
    Ok(())
}

fn entries(root: &Path, folder: &Path) -> io::Result<Vec<fs::DirEntry>> {
    match metadata(folder)? {
        Some(info) if info.is_dir() => {
            parent_in_home(root, folder)?;
            fs::read_dir(folder)?.collect()
        }
        Some(_) => Err(io::Error::other("invalid credential directory")),
        None => Ok(Vec::new()),
    }
}
