use kuvo_os::platform::{Account, Environment, Platform, box_home};
use std::{
    io,
    path::{Path, PathBuf},
};

/// Locations inside the frozen machine layout. The move owns the retired
/// app-folder paths and environment overrides used to find its sources.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Home(PathBuf);

impl Home {
    pub fn new(root: PathBuf) -> io::Result<Self> {
        if !root.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Kuvo home must be absolute",
            ));
        }
        Ok(Self(root))
    }

    pub fn resolve(account: &Account, platform: Platform, env: &Environment) -> io::Result<Self> {
        Self::new(box_home(account, platform, env)?)
    }

    pub fn root(&self) -> &Path {
        &self.0
    }
    pub fn run(&self) -> PathBuf {
        self.0.join("run")
    }
    pub fn settings(&self) -> PathBuf {
        self.0.join("box")
    }
    pub fn bin(&self) -> PathBuf {
        self.0.join("bin")
    }
    pub fn engine_data(&self) -> PathBuf {
        self.0.join("data/opencode")
    }
    pub fn bots(&self) -> PathBuf {
        self.0.join("bots")
    }
    pub fn wakes(&self) -> PathBuf {
        self.0.join("wakes")
    }
    pub fn groups(&self) -> PathBuf {
        self.0.join("groups")
    }
    pub fn chats(&self) -> PathBuf {
        self.0.join("chats")
    }
    pub fn attachments(&self) -> PathBuf {
        self.0.join("attachments")
    }
    pub fn search(&self) -> PathBuf {
        self.0.join("search")
    }
    pub fn updates(&self) -> PathBuf {
        self.0.join("updates")
    }
    pub fn integrations(&self) -> PathBuf {
        self.0.join("integrations")
    }
}

/// A file Kuvo's release carries beside its programs (`bot-words.json`). `bin` is that release's own
/// where it's a link to it; on Windows it's a folder of the few programs that never change place, and
/// the release is the one `active-release` names.
pub fn carried(root: &Path, name: &str) -> PathBuf {
    let here = root.join("bin").join(name);
    if here.exists() {
        return here;
    }
    crate::files::text_of(&root.join("active-release"))
        .map(|target| target.trim().to_owned())
        .filter(|target| target.starts_with("versions/") && target.ends_with("/bin") && !target.contains(".."))
        .map(|target| root.join(target).join(name))
        .filter(|file| file.exists())
        .unwrap_or(here)
}

/// OpenCode releases are installed side by side under the historical engine directory.
pub fn opencode_executable(root: &Path) -> Option<PathBuf> {
    let name = if cfg!(windows) { "opencode.exe" } else { "opencode" };
    let engine = root.join("engine");
    if !std::fs::symlink_metadata(&engine).ok()?.is_dir() { return None; }
    std::fs::read_dir(engine).ok()?.flatten()
        .filter_map(|entry| {
            if !entry.file_type().ok()?.is_dir() { return None; }
            let version = entry.file_name().into_string().ok()?;
            let parts = version.split('.').map(str::parse::<u64>).collect::<Result<Vec<_>, _>>().ok()?;
            let executable = entry.path().join(name);
            (parts.len() == 3 && executable.is_file()).then_some((parts, executable))
        })
        .max_by(|a, b| a.0.cmp(&b.0)).map(|(_, path)| path)
}

/// Location and ownership of OpenCode history after the one-time native-store cutover.
/// A partial migration is not a switch: old readers continue using the retained source.
#[derive(serde::Deserialize)]
pub struct NativeOpenCode {
    version: u32,
    pub database: PathBuf,
    pub sessions: std::collections::BTreeSet<String>,
    pub complete: bool,
    #[serde(skip)]
    pub removed: std::collections::BTreeSet<String>,
    #[serde(skip)]
    pub moved: std::collections::BTreeSet<String>,
}

pub fn read_native_opencode(root: &Path) -> io::Result<Option<NativeOpenCode>> {
    let path = root.join("data/opencode-native-migration.json");
    let state: NativeOpenCode = match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            if root.join("data/opencode-native-complete-v1").try_exists()? {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "OpenCode migration record is missing."));
            }
            return Ok(None);
        },
        Err(error) => return Err(error),
    };
    if state.version != 1 || !state.database.is_absolute() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "OpenCode migration path is invalid."));
    }
    if !state.complete { return Ok(None); }
    let mut state = state;
    state.sessions.extend(opencode_id_files(&root.join("data/opencode-raw-sessions"))?);
    state.removed = removed_opencode_sessions(root)?;
    state.moved = moved_opencode_sessions(root)?;
    state.sessions.retain(|id| !state.removed.contains(id) && !state.moved.contains(id));
    Ok(Some(state))
}

/// Imports can be deleted or moved before the first live turn switches databases.
/// The same receipts apply to the retained source and to the native journal.
pub fn removed_opencode_sessions(root: &Path) -> io::Result<std::collections::BTreeSet<String>> {
    opencode_id_files(&root.join("data/opencode-removed-sessions"))
}

pub fn moved_opencode_sessions(root: &Path) -> io::Result<std::collections::BTreeSet<String>> {
    opencode_id_files(&root.join("data/opencode-moved-sessions"))
}

fn opencode_id_files(folder: &Path) -> io::Result<std::collections::BTreeSet<String>> {
    let mut ids = std::collections::BTreeSet::new();
    match std::fs::read_dir(folder) {
        Ok(entries) => for entry in entries {
            let entry = entry?;
            if entry.file_type()?.is_file()
                && let Some(id) = entry.file_name().to_str().filter(|id| valid_opencode_id(id))
            {
                ids.insert(id.to_owned());
            }
        },
        Err(error) if error.kind() == io::ErrorKind::NotFound => {},
        Err(error) => return Err(error),
    }
    Ok(ids)
}

pub fn native_opencode(root: &Path) -> Option<NativeOpenCode> {
    read_native_opencode(root).ok().flatten()
}

pub fn legacy_opencode_database(root: &Path) -> PathBuf {
    std::env::var_os("KUVO_ENGINE_DATA")
        .filter(|value| !value.is_empty())
        .map_or_else(|| root.join("data/opencode"), PathBuf::from)
        .join("opencode.db")
}

pub fn opencode_database(root: &Path) -> PathBuf {
    match read_native_opencode(root) {
        Ok(Some(state)) => state.database,
        Ok(None) => legacy_opencode_database(root),
        // Never resurrect the retained private credentials/history because
        // a cutover record is unreadable.
        Err(_) => root.join("run/agents/opencode/unavailable-db"),
    }
}

/// COMPAT(2027-03-11): The legacy raw API can still create a Kuvo-owned session. Record its id
/// before acknowledging creation so none of the terminal's rows becomes owned.
/// Goes when supported upgrades, restores and rollbacks no longer need the old records.
pub fn remember_raw_opencode_session(root: &Path, id: &str) -> io::Result<()> {
    if !valid_opencode_id(id) {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "Unrecognized OpenCode conversation ID."));
    }
    let folder = root.join("data/opencode-raw-sessions");
    crate::files::private_folder(&folder)?;
    crate::files::write_atomic(&folder.join(id), b"")
}

/// Remove Kuvo's ownership of a session, not the terminal's database row.
/// OpenCode's recursive delete does not offer a cross-process conditional
/// ownership check; an unrelated child could appear before the delete commits.
pub fn forget_native_opencode_session(root: &Path, id: &str) -> io::Result<()> {
    record_opencode_id(&root.join("data/opencode-removed-sessions"), id)
}

/// A moved session may later return with a new explicit local agent slot.
/// Retire the old migration-list receipt without forbidding that new ownership.
pub fn forget_moved_native_opencode_session(root: &Path, id: &str) -> io::Result<()> {
    record_opencode_id(&root.join("data/opencode-moved-sessions"), id)
}

fn record_opencode_id(folder: &Path, id: &str) -> io::Result<()> {
    if !valid_opencode_id(id) {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "Unrecognized OpenCode conversation ID."));
    }
    crate::files::private_folder(folder)?;
    crate::files::write_atomic(&folder.join(id), b"")
}

fn valid_opencode_id(id: &str) -> bool {
    id.starts_with("ses_") && id.len() > 4 && id.len() <= 128
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_release_carries_is_found_where_bin_isnt_a_link_to_it() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let release = root.join("versions/0.8.0-0123456789ab/bin");
        std::fs::create_dir_all(&release).unwrap();
        std::fs::create_dir_all(root.join("bin")).unwrap();
        std::fs::write(release.join("bot-words.json"), "{}").unwrap();
        assert_eq!(carried(root, "bot-words.json"), root.join("bin/bot-words.json"), "no release is selected");
        std::fs::write(root.join("active-release"), "versions/0.8.0-0123456789ab/bin\n").unwrap();
        assert_eq!(std::fs::read_to_string(carried(root, "bot-words.json")).unwrap(), "{}");
        std::fs::write(root.join("bin/bot-words.json"), "own").unwrap();
        assert_eq!(std::fs::read_to_string(carried(root, "bot-words.json")).unwrap(), "own");
    }
}
