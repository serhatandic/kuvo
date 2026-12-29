//! Retire native transcripts using the saved vendor identity, never the Kuvo
//! session ID or a whole shared project/account directory.

use super::{
    SessionHeader, SessionStore, native_earlier, read_agent, read_header, slots, valid_id,
};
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
        AgentKind::Antigravity => "acpSession",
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

/// Within one locked maintenance pass every receipt sees the same inventory,
/// including the same refusal if a conversation cannot be read.
type Inventory = std::sync::OnceLock<io::Result<Owners>>;

#[derive(Default)]
struct Owners(std::collections::HashSet<(Option<AgentKind>, String)>);

impl Owners {
    fn claims(&self, kind: AgentKind, native: &str) -> bool {
        let id = native.to_ascii_lowercase();
        self.0.contains(&(Some(kind), id.clone())) || self.0.contains(&(None, id))
    }
}

fn shared(root: &Path, id: &str, kind: AgentKind, native: &str) -> io::Result<bool> {
    Ok(owners(root, id)?.claims(kind, native))
}

fn owners(root: &Path, id: &str) -> io::Result<Owners> {
    let mut found = Owners::default();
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
            // Unknown earlier providers can own an ID of any kind.
            for (provider, native) in native_earlier::entries(&agent)? {
                found.0.insert((
                    Provider::parse(provider).map(|p| p.kind),
                    native.to_ascii_lowercase(),
                ));
            }
            for (provider, native) in lanes(&entry.path(), &header, &mut agent)? {
                found
                    .0
                    .insert((Some(provider.kind), native.to_ascii_lowercase()));
            }
        } else if entry.path().join("agent.json").try_exists()? {
            return Err(io::Error::other("Another session has no readable header"));
        }
    }
    Ok(found)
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

pub(super) fn readable(folder: &Path, id: &str) -> bool {
    plain_header(folder, id).is_ok_and(|header| header.is_some()) && record(folder).is_ok()
}

const PENDING: &str = "native-removals";

/// A receipt has an identity, never a deletion path. Re-resolve accounts and
/// check ownership again after a restart just as on the first attempt.
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Pending {
    format_version: u32,
    session: String,
    provider: String,
    native: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    directory: Option<String>,
}

impl Pending {
    fn name(&self) -> io::Result<String> {
        use sha2::{Digest, Sha256};
        Ok(format!(
            "{}.json",
            hex::encode(Sha256::digest(serde_json::to_vec(self)?))
        ))
    }

    fn finish(&self, root: &Path, path: &Path, inventory: &Inventory) -> io::Result<()> {
        if self.format_version != 1
            || !valid_id(&self.session)
            || path.file_name() != Some(self.name()?.as_ref())
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        // Old authority to delete must not follow a reused name indefinitely.
        // Expiry removes only the receipt, never an uncertain transcript.
        const RETRY_FOR: std::time::Duration = std::time::Duration::from_secs(30 * 86_400);
        if fs::symlink_metadata(path)?
            .modified()?
            .elapsed()
            .is_ok_and(|age| age >= RETRY_FOR)
        {
            return kuvo_store::files::remove_file_synced(path);
        }
        // A conversation might have returned since the deletion.
        match fs::symlink_metadata(root.join(&self.session)) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
            Ok(_) => return kuvo_store::files::remove_file_synced(path),
        }
        let provider = Provider::parse(&self.provider).ok_or(io::ErrorKind::InvalidData)?;
        if !valid_native(provider.kind, &self.native) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let home = Home::new(store_anchor(root).to_owned())?;
        let accounts = Accounts::for_home(&home);
        let managed = if provider.account != "default" {
            let agents = home.root().join("agents");
            if !plain_chain(home.root(), &agents)? || !plain_file(&agents.join("accounts.json")) {
                return Err(io::Error::other("Account settings are unavailable"));
            }
            let Some(account) = accounts
                .read()?
                .into_iter()
                .find(|a| a.provider() == provider)
            else {
                // A readable roster no longer lists it. Never act on a future account of this name.
                return kuvo_store::files::remove_file_synced(path);
            };
            Some(accounts.home(&account).ok_or(io::ErrorKind::InvalidData)?)
        } else {
            None
        };
        let all = inventory
            .get_or_init(|| owners(root, ""))
            .as_ref()
            .map_err(|error| io::Error::new(error.kind(), error.to_string()))?;
        if !all.claims(provider.kind, &self.native) {
            remove(
                &home,
                managed,
                self.directory.as_deref(),
                &provider,
                &self.native,
            )?;
        }
        // A shared thread belongs to its remaining owner, who will retire it.
        kuvo_store::files::remove_file_synced(path)
    }
}

type Removals = Vec<(PathBuf, Pending)>;

/// Save the work before the session's only record of the thread can go.
/// A full disk leaves the original conversation in place.
pub(super) fn prepare(root: &Path, folder: &Path, id: &str) -> io::Result<Removals> {
    let mut pending = Vec::new();
    if !root.ends_with("agents/sessions") {
        return Ok(pending);
    }
    if !folder_is_plain(root, folder)? {
        return Err(io::Error::other("Session folder is not a plain directory"));
    }
    let identifiable = || -> io::Result<_> {
        let header = plain_header(folder, id)?.ok_or(io::ErrorKind::NotFound)?;
        let mut agent = record(folder)?;
        let threads = lanes(folder, &header, &mut agent)?;
        Ok((header, agent, threads))
    };
    let (header, agent, mut threads) = match identifiable() {
        Ok(found) => found,
        Err(error) => {
            // A broken record cannot authorize any native deletion. It must
            // not prevent explicitly retiring the portable conversation.
            eprintln!("Keeping unidentified native conversations of {id}: {error}");
            return Ok(pending);
        }
    };
    match native_earlier::threads(&agent) {
        Ok(earlier) => threads.extend(earlier),
        Err(error) => eprintln!("Keeping the earlier native conversations of {id}: {error}"),
    }
    publish(root, id)?;
    let directory = staging(root, id);
    let mut seen = std::collections::HashSet::new();
    for (provider, native) in threads {
        if !valid_native(provider.kind, &native)
            || !seen.insert((provider.clone(), native.to_ascii_lowercase()))
        {
            continue;
        }
        let request = Pending {
            format_version: 1,
            session: id.into(),
            directory: if provider.kind == AgentKind::Claude && provider.account == "default" {
                header.directory().map(str::to_owned)
            } else {
                None
            },
            provider: provider.to_string(),
            native,
        };
        let path = directory.join(request.name()?);
        kuvo_store::files::create_private_dirs(&directory)?;
        if !plain_chain(store_anchor(root), &directory)? {
            return Err(io::ErrorKind::InvalidData.into());
        }
        kuvo_store::files::write_secret(&path, &serde_json::to_vec(&request)?)?;
        pending.push((path, request));
    }
    Ok(pending)
}

fn staging(root: &Path, id: &str) -> PathBuf {
    root.with_file_name(PENDING).join("retiring").join(id)
}

/// Only the atomic rename into this directory proves deletion. An absent
/// original is insufficient: the conversation could have moved instead.
fn publish(root: &Path, id: &str) -> io::Result<()> {
    let stage = staging(root, id);
    if !directory_or_missing(store_anchor(root), &stage)? {
        return Ok(());
    }
    let detached = stage.join("session");
    let committed = directory_or_missing(store_anchor(root), &detached)?;
    for entry in fs::read_dir(&stage)?.collect::<io::Result<Vec<_>>>()? {
        let path = entry.path();
        if path.extension().is_none_or(|ext| ext != "json") {
            continue;
        }
        if !plain_file(&path) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let request =
            kuvo_store::files::read_json::<Pending>(&path)?.ok_or(io::ErrorKind::InvalidData)?;
        let name = request.name()?;
        if request.format_version != 1
            || request.session != id
            || path.file_name() != Some(name.as_ref())
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        if committed {
            kuvo_store::files::replace_synced(&path, &root.with_file_name(PENDING).join(name))?;
        } else {
            kuvo_store::files::remove_file_synced(&path)?;
        }
    }
    if committed {
        kuvo_store::files::remove_tree_synced(&detached)?;
    }
    kuvo_store::files::remove_empty_dir_synced(&stage)
}

pub(super) fn retire(root: &Path, folder: &Path, pending: Removals) -> io::Result<()> {
    let Some((_, first)) = pending.first() else {
        return kuvo_store::sqlite::retire_agent_session(folder);
    };
    let detached = staging(root, &first.session).join("session");
    kuvo_store::sqlite::detach_agent_session(folder, &detached)?;
    if let Err(error) = publish(root, &first.session) {
        eprintln!("Will finish retiring {}: {error}", first.session);
        return Ok(());
    }
    let inventory = Inventory::new();
    for (path, request) in pending {
        let path = root.with_file_name(PENDING).join(path.file_name().unwrap());
        if let Err(error) = request.finish(root, &path, &inventory) {
            eprintln!(
                "Will retry native transcript removal for {}: {error}",
                request.session
            );
        }
    }
    Ok(())
}

impl SessionStore {
    pub(super) async fn retry_native_removals(&self) -> io::Result<()> {
        let root = self.root.clone();
        if !root.ends_with("agents/sessions") {
            return Ok(());
        }
        let directory = root.with_file_name(PENDING);
        if !plain_chain(store_anchor(&root), &directory)? {
            return Ok(());
        }
        let deleting = self.native_delete_lock().await?;
        tokio::task::spawn_blocking(move || {
            let _deleting = deleting;
            let retiring = directory.join("retiring");
            if directory_or_missing(store_anchor(&root), &retiring)? {
                for entry in fs::read_dir(retiring)? {
                    let name = entry?.file_name();
                    if let Some(id) = name.to_str().filter(|name| valid_id(name))
                        && let Err(error) = publish(&root, id)
                    {
                        eprintln!("Could not finish retiring {id}: {error}");
                    }
                }
            }
            let inventory = Inventory::new();
            for entry in fs::read_dir(&directory)? {
                let path = entry?.path();
                if path.extension().is_none_or(|ext| ext != "json") || !plain_file(&path) {
                    continue;
                }
                let result = kuvo_store::files::read_json::<Pending>(&path).and_then(|pending| {
                    if let Some(request) = pending {
                        request.finish(&root, &path, &inventory)?;
                    }
                    Ok(())
                });
                if let Err(error) = result {
                    eprintln!("Could not yet retire a native transcript: {error}");
                }
            }
            Ok(())
        })
        .await?
    }
}

fn valid_native(kind: AgentKind, native: &str) -> bool {
    match kind {
        AgentKind::Claude | AgentKind::Codex => {
            native.len() == 36 && uuid::Uuid::parse_str(native).is_ok()
        }
        AgentKind::Antigravity => {
            !native.is_empty()
                && native.len() <= 128
                && native
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        }
        // OpenCode uses its own API. Grok Build goes with the session directory.
        AgentKind::Cursor | AgentKind::OpenCode => false,
    }
}

fn remove(
    home: &Home,
    managed: Option<PathBuf>,
    directory: Option<&str>,
    provider: &Provider,
    native: &str,
) -> io::Result<()> {
    let kind = provider.kind;
    let agents = home.root().join("agents");
    let mut homes = Vec::new();
    if let Some(path) = managed {
        homes.push(path);
    } else {
        match kind {
            AgentKind::Claude => {
                if let Some(directory) = directory {
                    homes.extend(crate::claude::config_home(Path::new(directory), None));
                }
                homes.push(agents.join("claude/home"));
            }
            AgentKind::Codex => {
                homes.extend(crate::codex::codex_home(None));
                homes.push(agents.join("codex/home"));
            }
            AgentKind::Antigravity => homes.push(agents.join("antigravity")),
            _ => unreachable!(),
        }
    }
    for path in homes {
        // Trust the box root (which may live under macOS's /var alias), but
        // reject links in every component below it, including the agent home.
        let anchor = if path.starts_with(home.root()) {
            home.root()
        } else {
            path.as_path()
        };
        if !path.is_absolute() || path.components().any(|p| p == Component::ParentDir) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        if !plain_chain(anchor, &path)? {
            if provider.account != "default" {
                return Err(io::ErrorKind::NotFound.into());
            }
            continue;
        }
        match kind {
            AgentKind::Claude => {
                for project in dirs(anchor, &path.join("projects"))? {
                    remove_exact(anchor, &project.join(format!("{native}.jsonl")), false)?;
                    remove_exact(anchor, &project.join(native), true)?;
                }
                // Claude also keeps undo data, hooks and tasks by this native
                // session UUID, and a debug log and agent-specific todo files.
                for sub in ["file-history", "session-env", "tasks"] {
                    remove_exact(anchor, &path.join(sub).join(native), true)?;
                }
                remove_exact(
                    anchor,
                    &path.join("debug").join(format!("{native}.txt")),
                    false,
                )?;
                matching_files(anchor, &path.join("todos"), |name| {
                    name.strip_prefix(&format!("{native}-agent-"))
                        .and_then(|tail| tail.strip_suffix(".json"))
                        .is_some_and(|agent| {
                            !agent.is_empty()
                                && agent
                                    .bytes()
                                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
                        })
                })?;
            }
            AgentKind::Codex => {
                rollouts(anchor, &path.join("archived_sessions"), native)?;
                let sessions = path.join("sessions");
                rollouts(anchor, &sessions, native)?;
                for year in dirs(anchor, &sessions)? {
                    for month in dirs(anchor, &year)? {
                        for day in dirs(anchor, &month)? {
                            rollouts(anchor, &day, native)?;
                        }
                    }
                }
                matching_files(anchor, &path.join("shell_snapshots"), |name| {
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
            }
            AgentKind::Antigravity => {
                let acp = path.join("profile/antigravity-acp");
                for suffix in [".db", ".db-wal", ".db-shm", ".db-journal", ".meta"] {
                    remove_exact(
                        anchor,
                        &acp.join("conversations").join(format!("{native}{suffix}")),
                        false,
                    )?;
                }
                remove_exact(anchor, &acp.join("brain").join(native), true)?;
            }
            _ => unreachable!(),
        };
    }
    // Already absent is success, including after a stop before the receipt went.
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

pub(crate) fn plain_chain(anchor: &Path, path: &Path) -> io::Result<bool> {
    inspect_chain(anchor, path, false)
}

/// A link, special file or broken home is not evidence the transcript is gone.
fn directory_or_missing(anchor: &Path, path: &Path) -> io::Result<bool> {
    inspect_chain(anchor, path, true)
}

fn inspect_chain(anchor: &Path, path: &Path, strict: bool) -> io::Result<bool> {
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
            Ok(_) if strict => return Err(io::ErrorKind::InvalidData.into()),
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

pub(super) fn plain_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_file() && !linked(&m))
}

fn dirs(anchor: &Path, folder: &Path) -> io::Result<Vec<PathBuf>> {
    if !plain_chain(anchor, folder)? {
        return Ok(Vec::new());
    }
    let mut result = Vec::new();
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let metadata = fs::symlink_metadata(entry.path())?;
        if linked(&metadata) {
            continue;
        }
        if metadata.is_dir() {
            result.push(entry.path());
        }
    }
    Ok(result)
}

fn remove_exact(anchor: &Path, path: &Path, directory: bool) -> io::Result<()> {
    if !plain_chain(
        anchor,
        path.parent()
            .ok_or_else(|| io::Error::other("Missing parent"))?,
    )? {
        return Ok(());
    }
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    if linked(&meta) {
        return Ok(());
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
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(())
}

fn numeric(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit())
}

fn rollouts(anchor: &Path, folder: &Path, native: &str) -> io::Result<()> {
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

fn matching_files(anchor: &Path, folder: &Path, matches: impl Fn(&str) -> bool) -> io::Result<()> {
    if !plain_chain(anchor, folder)? {
        return Ok(());
    }
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        if entry.file_name().to_str().is_some_and(&matches) {
            remove_exact(anchor, &entry.path(), false)?;
        }
    }
    Ok(())
}
