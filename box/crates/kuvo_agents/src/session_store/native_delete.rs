//! Retire native transcripts using the saved vendor identity, never the Kuvo
//! session ID or a whole shared project/account directory.

use super::{SessionHeader, SessionStore, native_earlier, read_agent, read_header, slots, valid_id};
use crate::accounts::{Accounts, AgentKind, Provider};
use kuvo_store::home::Home;
use serde_json::{Map, Value};
use std::{
    fs, io,
    path::{Component, Path, PathBuf},
};

pub(super) fn identity(kind: AgentKind, state: &Map<String, Value>) -> Option<&str> {
    let key = match kind {
        AgentKind::Claude => "claudeSession",
        AgentKind::Codex => "codexThread",
        AgentKind::Cursor => "cursorAgent",
        AgentKind::OpenCode => "opencodeSession",
        AgentKind::Grok | AgentKind::Antigravity => "acpSession",
    };
    state
        .get(key)
        .or_else(|| {
            (kind == AgentKind::OpenCode)
                .then(|| state.get("acpSession"))
                .flatten()
        })?
        .as_str()
}

fn plain_header(folder: &Path, id: &str) -> io::Result<Option<SessionHeader>> {
    match fs::symlink_metadata(folder.join("session.json")) {
        Ok(meta) if meta.is_file() && !linked(&meta) => {
            read_header(folder, id)?.map(Some).ok_or_else(|| {
                io::Error::other("Native conversation header does not identify its folder")
            })
        }
        Ok(_) => Err(io::Error::other(
            "Native conversation header is not a plain file",
        )),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Its agents' record, only from a plain file (none reads as an empty one).
fn record(folder: &Path) -> io::Result<Map<String, Value>> {
    let record = folder.join("agent.json");
    match fs::symlink_metadata(&record) {
        Ok(meta) if !meta.is_file() || linked(&meta) => {
            return Err(io::Error::other(
                "Native conversation record is not a plain file",
            ));
        }
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    read_agent(folder)
}

/// What its slots name now.
fn lanes(
    folder: &Path,
    header: &SessionHeader,
    agent: &mut Map<String, Value>,
) -> io::Result<Vec<(Provider, String)>> {
    Ok(slots(folder, header, agent)?
        .iter()
        .filter_map(|(name, slot)| {
            let provider = Provider::of_model(name)?;
            let native = identity(provider.kind, slot.get("state")?.as_object()?)?.to_owned();
            Some((provider, native))
        })
        .collect())
}

fn shared(root: &Path, id: &str, kind: AgentKind, native: &str) -> io::Result<bool> {
    if !plain_chain(store_anchor(root), root)? {
        return Err(io::Error::other("Session store is not a plain directory"));
    }
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(other) = name.to_str().filter(|name| valid_id(name) && *name != id) else {
            continue;
        };
        let meta = fs::symlink_metadata(entry.path())?;
        if linked(&meta) {
            return Err(io::Error::other("Another session record is linked"));
        }
        if !meta.is_dir() {
            continue;
        }
        if let Some(header) = plain_header(&entry.path(), other)? {
            let mut agent = record(&entry.path())?;
            // (One it had before counts too: it still names it.)
            if native_earlier::claims(&agent, kind, native)?
                || lanes(&entry.path(), &header, &mut agent)?
                    .iter()
                    .any(|(p, n)| p.kind == kind && n.eq_ignore_ascii_case(native))
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

impl SessionStore {
    pub(crate) fn native_record_is_plain(&self, id: &str) -> io::Result<bool> {
        let Some(folder) = self.folder(id) else {
            return Ok(false);
        };
        if !plain_chain(store_anchor(&self.root), &folder)? || plain_header(&folder, id)?.is_none()
        {
            return Ok(false);
        }
        match fs::symlink_metadata(folder.join("agent.json")) {
            Ok(meta) => Ok(meta.is_file() && !linked(&meta)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e),
        }
    }

    pub async fn native_id_is_shared(
        &self,
        id: &str,
        kind: AgentKind,
        native: &str,
    ) -> io::Result<bool> {
        let (root, id, native) = (self.root.clone(), id.to_owned(), native.to_owned());
        tokio::task::spawn_blocking(move || shared(&root, &id, kind, &native)).await?
    }
}

fn store_anchor(root: &Path) -> &Path {
    if root.ends_with("agents/sessions") {
        root.parent().and_then(Path::parent).unwrap_or(root)
    } else {
        root
    }
}

pub(super) fn folder_is_plain(root: &Path, folder: &Path) -> io::Result<bool> {
    plain_chain(store_anchor(root), folder)
}

pub(super) fn retire(root: &Path, folder: &Path, id: &str) -> io::Result<()> {
    // Only an actual box store has agent account settings alongside it.
    let Some(base) = root
        .parent()
        .filter(|_| root.ends_with("agents/sessions"))
        .and_then(Path::parent)
    else {
        return Ok(());
    };
    let home = Home::new(base.to_owned())?;
    if !plain_chain(home.root(), folder)? {
        return Err(io::Error::other("Session folder is not a plain directory"));
    }
    let Some(header) = plain_header(folder, id)? else {
        return Ok(());
    };
    let accounts = Accounts::for_home(&home);
    let mut agent = record(folder)?;
    let mut threads = lanes(folder, &header, &mut agent)?;
    match native_earlier::threads(&agent) {
        Ok(earlier) => {
            for thread in earlier {
                if !threads
                    .iter()
                    .any(|(p, n)| *p == thread.0 && n.eq_ignore_ascii_case(&thread.1))
                {
                    threads.push(thread);
                }
            }
        }
        Err(error) => eprintln!("Keeping the earlier native conversations of {id}: {error}"),
    }
    for (provider, native) in threads {
        if provider.kind == AgentKind::OpenCode {
            continue;
        }
        let is_shared = match shared(root, id, provider.kind, &native) {
            Ok(shared) => shared,
            Err(error) => {
                eprintln!(
                    "Could not verify ownership of {} transcript for {id}: {error}",
                    provider.kind.name()
                );
                continue;
            }
        };
        if is_shared {
            eprintln!(
                "Keeping shared {} transcript for {id}",
                provider.kind.name()
            );
            continue;
        }
        if let Err(error) = remove(&home, &accounts, &header, &provider, &native) {
            eprintln!(
                "Could not identify or remove {} transcript for {id}: {error}",
                provider.kind.name()
            );
        }
    }
    Ok(())
}

fn remove(
    home: &Home,
    accounts: &Accounts,
    header: &SessionHeader,
    provider: &Provider,
    native: &str,
) -> io::Result<()> {
    let kind = provider.kind;
    let valid = match kind {
        AgentKind::Claude | AgentKind::Codex => {
            native.len() == 36 && uuid::Uuid::parse_str(native).is_ok()
        }
        _ => {
            !native.is_empty()
                && native.len() <= 128
                && native
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        }
    };
    if !valid {
        return Err(io::Error::other("Unrecognized native conversation ID"));
    }
    if matches!(kind, AgentKind::Cursor | AgentKind::OpenCode) {
        return Err(io::Error::other(
            "Native store uses shared files that cannot be safely rewritten while other conversations may run",
        ));
    }
    let agents = home.root().join("agents");
    let mut homes = Vec::new();
    if provider.account != "default" {
        if !plain_chain(home.root(), &agents)? || !plain_file(&agents.join("accounts.json")) {
            return Err(io::Error::other(
                "Agent account settings are not a plain file",
            ));
        }
        let account = accounts
            .read()?
            .into_iter()
            .find(|a| a.provider() == *provider)
            .ok_or_else(|| io::Error::other("Agent account is no longer configured"))?;
        homes.extend(accounts.home(&account));
    } else {
        match kind {
            AgentKind::Claude => {
                if let Some(directory) = header.directory() {
                    homes.extend(crate::claude::config_home(Path::new(directory), None));
                }
                homes.push(agents.join("claude/home"));
            }
            AgentKind::Codex => {
                homes.extend(crate::codex::codex_home(None));
                homes.push(agents.join("codex/home"));
            }
            AgentKind::Grok => {
                homes.extend(crate::acp::grok_home(&std::env::vars_os().collect(), None));
            }
            AgentKind::Antigravity => homes.push(agents.join("antigravity")),
            _ => unreachable!(),
        }
    }
    let mut found = false;
    for path in homes {
        // Trust the box root (which may live under macOS's /var alias), but
        // reject links in every component below it, including the agent home.
        let anchor = if path.starts_with(home.root()) {
            home.root()
        } else {
            path.as_path()
        };
        if !path.is_absolute() || path.components().any(|p| p == Component::ParentDir) {
            continue;
        }
        if !plain_chain(anchor, &path)? {
            continue;
        }
        found |= match kind {
            AgentKind::Claude => {
                let mut any = false;
                for project in dirs(anchor, &path.join("projects"))? {
                    any |= remove_exact(anchor, &project.join(format!("{native}.jsonl")), false)?;
                    any |= remove_exact(anchor, &project.join(native), true)?;
                }
                // Claude also keeps undo data, hooks and tasks by this native
                // session UUID, and a debug log and agent-specific todo files.
                for sub in ["file-history", "session-env", "tasks"] {
                    any |= remove_exact(anchor, &path.join(sub).join(native), true)?;
                }
                any |= remove_exact(
                    anchor,
                    &path.join("debug").join(format!("{native}.txt")),
                    false,
                )?;
                any |= matching_files(anchor, &path.join("todos"), |name| {
                    name.strip_prefix(&format!("{native}-agent-"))
                        .and_then(|tail| tail.strip_suffix(".json"))
                        .is_some_and(|agent| {
                            !agent.is_empty()
                                && agent
                                    .bytes()
                                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
                        })
                })?;
                any
            }
            AgentKind::Codex => {
                let mut any = rollouts(anchor, &path.join("archived_sessions"), native)?;
                let sessions = path.join("sessions");
                any |= rollouts(anchor, &sessions, native)?;
                for year in dirs(anchor, &sessions)? {
                    for month in dirs(anchor, &year)? {
                        for day in dirs(anchor, &month)? {
                            any |= rollouts(anchor, &day, native)?;
                        }
                    }
                }
                any |= matching_files(anchor, &path.join("shell_snapshots"), |name| {
                    let Some(tail) = name.strip_prefix(native) else {
                        return false;
                    };
                    matches!(tail, ".sh" | ".ps1")
                        || tail.strip_prefix(".tmp-").is_some_and(numeric)
                        || tail
                            .strip_prefix('.')
                            .and_then(|s| s.strip_suffix(".sh").or_else(|| s.strip_suffix(".ps1")))
                            .is_some_and(numeric)
                })?;
                any
            }
            AgentKind::Grok => {
                let mut any = false;
                for workspace in dirs(anchor, &path.join("sessions"))? {
                    let session = workspace.join(native);
                    if plain_chain(anchor, &session)? && plain_file(&session.join("updates.jsonl"))
                    {
                        any |= remove_exact(anchor, &session, true)?;
                    }
                }
                any
            }
            AgentKind::Antigravity => {
                let acp = path.join("profile/antigravity-acp");
                let mut any = false;
                for suffix in [".db", ".db-wal", ".db-shm", ".db-journal", ".meta"] {
                    any |= remove_exact(
                        anchor,
                        &acp.join("conversations").join(format!("{native}{suffix}")),
                        false,
                    )?;
                }
                any |= remove_exact(anchor, &acp.join("brain").join(native), true)?;
                any
            }
            _ => unreachable!(),
        };
    }
    if !found {
        return Err(io::Error::other("No matching native files found"));
    }
    Ok(())
}

fn linked(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

fn plain_chain(anchor: &Path, path: &Path) -> io::Result<bool> {
    let relative = path.strip_prefix(anchor).map_err(io::Error::other)?;
    let mut current = anchor.to_owned();
    for part in std::iter::once(None).chain(relative.components().map(Some)) {
        if let Some(Component::Normal(name)) = part {
            current.push(name);
        } else if part.is_some() {
            return Ok(false);
        }
        match fs::symlink_metadata(&current) {
            Ok(meta) if meta.is_dir() && !linked(&meta) => {}
            Ok(meta) if linked(&meta) => {
                eprintln!(
                    "Keeping linked native conversation path {}",
                    current.display()
                );
                return Ok(false);
            }
            Ok(_) => return Ok(false),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(e),
        }
    }
    Ok(true)
}

fn plain_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_file() && !linked(&m))
}

fn dirs(anchor: &Path, folder: &Path) -> io::Result<Vec<PathBuf>> {
    if !plain_chain(anchor, folder)? {
        return Ok(Vec::new());
    }
    let mut result = Vec::new();
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        if plain_chain(anchor, &entry.path())? {
            result.push(entry.path());
        }
    }
    Ok(result)
}

fn remove_exact(anchor: &Path, path: &Path, directory: bool) -> io::Result<bool> {
    if !plain_chain(
        anchor,
        path.parent()
            .ok_or_else(|| io::Error::other("Missing parent"))?,
    )? {
        return Ok(false);
    }
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    if linked(&meta) {
        eprintln!("Keeping linked native conversation path {}", path.display());
        return Ok(false);
    }
    if directory && meta.is_dir() {
        kuvo_os::files::remove_plain_beneath(
            anchor,
            path.strip_prefix(anchor).map_err(io::Error::other)?,
            true,
        )?;
    } else if !directory && meta.is_file() {
        kuvo_os::files::remove_plain_beneath(
            anchor,
            path.strip_prefix(anchor).map_err(io::Error::other)?,
            false,
        )?;
    } else {
        return Ok(false);
    }
    Ok(true)
}

fn numeric(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit())
}

fn rollouts(anchor: &Path, folder: &Path, native: &str) -> io::Result<bool> {
    matching_files(anchor, folder, |name| {
        let Some(stem) = name
            .strip_suffix(".jsonl.zst")
            .or_else(|| name.strip_suffix(".jsonl"))
        else {
            return false;
        };
        let Some(stem) = stem.strip_prefix("rollout-") else {
            return false;
        };
        // Exactly the vendor's timestamp followed by the thread UUID, and
        // optionally a distinct rollout UUID (e.g. after a revert).
        let Some(timestamp) = stem.get(..19) else {
            return false;
        };
        if !timestamp.bytes().enumerate().all(|(i, b)| match i {
            4 | 7 | 13 | 16 => b == b'-',
            10 => b == b'T',
            _ => b.is_ascii_digit(),
        }) {
            return false;
        }
        let Some(thread) = stem.get(19..).and_then(|s| s.strip_prefix('-')) else {
            return false;
        };
        let Some(tail) = thread.strip_prefix(native) else {
            return false;
        };
        tail.is_empty()
            || tail
                .strip_prefix('_')
                .is_some_and(|id| id.len() == 36 && uuid::Uuid::parse_str(id).is_ok())
    })
}

fn matching_files(
    anchor: &Path,
    folder: &Path,
    matches: impl Fn(&str) -> bool,
) -> io::Result<bool> {
    if !plain_chain(anchor, folder)? {
        return Ok(false);
    }
    let mut found = false;
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        if entry.file_name().to_str().is_some_and(&matches) {
            found |= remove_exact(anchor, &entry.path(), false)?;
        }
    }
    Ok(found)
}
