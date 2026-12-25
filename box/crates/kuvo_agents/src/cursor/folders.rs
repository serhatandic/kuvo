//! Each conversation's own folder: all that Grok Build's SDK keeps of it on this computer (its
//! store, its transcripts and its subagents'), in `sessions/<the conversation's ID>` of its
//! account's folder. The conversation's deletion takes the folder. What a deletion couldn't take,
//! or a move left behind, goes with the next `sweep`.
//!
//! Before, all conversations shared one store and one data folder for each account. Nothing reads
//! or writes those any more: they go once the update can't be taken back (`retire_shared`).

use std::{
    collections::{BTreeSet, HashSet},
    fs, io,
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex, PoisonError},
    time::Duration,
};

use base64::Engine as _;
use kuvo_os::platform::{self, Environment, Platform};
use kuvo_store::{home::Home, sqlite};
use regex::bytes::Regex;
use serde_json::Value;

use crate::{
    accounts::{Accounts, AgentKind},
    hold::Directory,
    session_store::{SessionStore, native_delete::plain_chain, valid_id},
};

const SESSIONS: &str = "sessions";
/// The first worker that keeps each conversation in its own folder (`cursorAdapter`).
pub(super) const OWN_FOLDERS: u64 = 4;

/// One conversation's own folder.
pub(super) struct Folder(PathBuf);

impl Folder {
    pub fn of(account_folder: &Path, session: &str) -> Self {
        Self(account_folder.join(SESSIONS).join(session))
    }
    /// The SDK's agents, runs and checkpoints (`JsonlLocalAgentStore`).
    pub fn store(&self) -> PathBuf {
        self.0.join("store")
    }
    /// The SDK's data folder (`CURSOR_DATA_DIR`): the transcripts, by project.
    pub fn data(&self) -> PathBuf {
        self.0.join("data")
    }
    /// What the SDK's warm-up keeps.
    pub fn state(&self) -> PathBuf {
        self.0.join("state")
    }
    pub fn make(&self) -> io::Result<()> {
        for folder in [&self.0, &self.store(), &self.data()] {
            kuvo_store::files::private_folder(folder)?;
        }
        Ok(())
    }
}

/// The folder of each account there is, the default one first.
fn account_folders(home: &Home) -> io::Result<Vec<PathBuf>> {
    let accounts = Accounts::for_home(home);
    let mut folders = vec![home.root().join("agents/cursor")];
    for account in accounts.read()?.iter().filter(|account| account.kind == AgentKind::Cursor) {
        folders.extend(accounts.home(account).filter(|folder| !folders.contains(folder)));
    }
    Ok(folders)
}

/// Each conversation's own folder there is, with its conversation's ID. Never a link, nor
/// anything that isn't named for a conversation.
fn own_folders(home: &Home) -> io::Result<Vec<(String, PathBuf)>> {
    let mut found = Vec::new();
    for account in account_folders(home)? {
        let sessions = account.join(SESSIONS);
        if !plain_chain(home.root(), &sessions)? {
            continue;
        }
        for entry in fs::read_dir(&sessions)? {
            let entry = entry?;
            if let Ok(id) = entry.file_name().into_string()
                && valid_id(&id)
                && plain_chain(home.root(), &entry.path())?
            {
                found.push((id, entry.path()));
            }
        }
    }
    Ok(found)
}

/// Takes the folders of a conversation that was just deleted, once its worker is gone. The deletion
/// doesn't wait for it, and what can't go now goes with a later sweep.
pub(crate) fn let_go(home: PathBuf, session: String) {
    tokio::spawn(async move {
        if let Err(error) = take(home, session.clone()).await {
            eprintln!("What Grok Build kept of {session} stays for now: {error}");
        }
    });
}

async fn take(home: PathBuf, session: String) -> io::Result<()> {
    let home = Home::new(home)?;
    let (listed, of) = (home.clone(), session.clone());
    let folders = tokio::task::spawn_blocking(move || {
        io::Result::Ok(own_folders(&listed)?.into_iter().filter(|(id, _)| *id == of).collect::<Vec<_>>())
    })
    .await??;
    if folders.is_empty() {
        return Ok(());
    }
    // (One stopped in the middle of a turn may write a little longer, and make the folder again.)
    stop_workers(&home, "session", &session).await?;
    kuvo_os::threads::own_thread("grok-build-folder", move || {
        let user = user_folder();
        folders.iter().try_for_each(|(_, folder)| remove(&home, user.as_deref(), &session, folder))
    })
    .await?
}

/// How long a worker told to stop may take: its holder ends it by force after 15 seconds.
const STOPS_WITHIN: Duration = Duration::from_secs(30);

/// Has each of Grok Build's workers that still runs with `value` as its note `name` stopped, and
/// waits until it's gone. (One that was closed but ignored it would go on for 15 minutes.)
pub(super) async fn stop_workers(home: &Home, name: &str, value: &str) -> io::Result<()> {
    let holders = Directory::for_home(home);
    let mut asked = HashSet::new();
    let mut unsure = None;
    let stopped = async {
        loop {
            // (A record that goes as they're read makes reading them fail: they're read again.)
            match holders.retention_records().await {
                Ok(mut left) => {
                    left.retain(|record| {
                        let note = |name: &str| record.meta.get(name).and_then(Value::as_str);
                        record.exited.is_none() && note("kind") == Some("cursor") && note(name) == Some(value)
                    });
                    if left.is_empty() {
                        return;
                    }
                    unsure = None;
                    for record in left {
                        if !asked.contains(&record.id) {
                            match holders.stop(&record) {
                                Ok(()) => drop(asked.insert(record.id)),
                                Err(error) => unsure = Some(error),
                            }
                        }
                    }
                }
                Err(error) => unsure = Some(error),
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };
    if tokio::time::timeout(STOPS_WITHIN, stopped).await.is_ok() {
        return Ok(());
    }
    Err(unsure.unwrap_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "its worker still runs")))
}

/// Takes the folders of conversations this computer doesn't have. Does nothing where that can't
/// be told for certain: the conversations or the agents that run can't all be read, or there are
/// none at all. `waiting`: those a move still keeps the files of.
pub async fn sweep(home: &Home, sessions: &SessionStore, waiting: &BTreeSet<String>) -> io::Result<()> {
    sweep_for(home, user_folder(), sessions, waiting).await
}

async fn sweep_for(
    home: &Home,
    user: Option<PathBuf>,
    sessions: &SessionStore,
    waiting: &BTreeSet<String>,
) -> io::Result<()> {
    let listed = home.clone();
    let folders = tokio::task::spawn_blocking(move || own_folders(&listed)).await??;
    if folders.is_empty() {
        return Ok(());
    }
    let known: HashSet<String> =
        sessions.retention_headers().await?.iter().map(|header| header.id().to_owned()).collect();
    if known.is_empty() {
        return Ok(());
    }
    for (id, folder) in folders {
        if known.contains(&id) || waiting.contains(&id) || running(home).await?.contains(&id) {
            continue;
        }
        let (home, user, saved) = (home.clone(), user.clone(), sessions.folder(&id));
        kuvo_os::threads::own_thread("grok-build-folder", move || {
            // (Asked again right before: it may have come back since they were listed.)
            let gone = saved.is_some_and(|saved| {
                matches!(fs::symlink_metadata(saved), Err(error) if error.kind() == io::ErrorKind::NotFound)
            });
            if gone && let Err(error) = remove(&home, user.as_deref(), &id, &folder) {
                eprintln!("What Grok Build kept of {id} stays for now: {error}");
            }
        })
        .await?;
    }
    Ok(())
}

/// The conversations Grok Build's workers that still run have open.
async fn running(home: &Home) -> io::Result<HashSet<String>> {
    let mut sessions = HashSet::new();
    for record in Directory::for_home(home).retention_records().await? {
        if record.exited.is_none() {
            sessions.extend(record.meta.get("session").and_then(Value::as_str).map(str::to_owned));
        }
    }
    Ok(sessions)
}

/// Takes the store and data folder all conversations shared before each had its own, once this
/// update can't be taken back and no worker from before it runs. False while it's too early.
pub async fn retire_shared(home: &Home) -> io::Result<bool> {
    let listed = home.clone();
    let shared = tokio::task::spawn_blocking(move || shared_folders(&listed)).await??;
    if shared.is_empty() {
        return Ok(true);
    }
    for record in Directory::for_home(home).retention_records().await? {
        if record.exited.is_none()
            && record.meta.get("kind").and_then(Value::as_str) == Some("cursor")
            && !keeps_own_folders(&record.meta)
        {
            return Ok(false);
        }
    }
    let home = home.clone();
    kuvo_os::threads::own_thread("grok-build-shared", move || {
        for folder in shared {
            if kuvo_store::kuvo_updates::on_trial(home.root()) {
                return Ok(false);
            }
            remove_folder(&home, &folder)?;
        }
        Ok(true)
    })
    .await?
}

/// Whether the worker these notes are of keeps its conversation in the conversation's own folder.
pub(super) fn keeps_own_folders(meta: &crate::hold::Metadata) -> bool {
    meta.get("cursorAdapter").and_then(Value::as_u64).is_some_and(|adapter| adapter >= OWN_FOLDERS)
}

fn shared_folders(home: &Home) -> io::Result<Vec<PathBuf>> {
    let mut shared = Vec::new();
    for account in account_folders(home)? {
        shared.push(account.join("agents"));
    }
    shared.push(home.root().join("agents/cursor/data"));
    let mut found = Vec::new();
    for folder in shared {
        if plain_chain(home.root(), &folder)? {
            found.push(folder);
        }
    }
    Ok(found)
}

fn remove_folder(home: &Home, folder: &Path) -> io::Result<()> {
    let relative = folder.strip_prefix(home.root()).map_err(io::Error::other)?;
    kuvo_os::files::remove_plain_beneath(home.root(), relative, true)
}

/// One goes at a time, so none is being taken while another's records are compared with it.
static TAKING: Mutex<()> = Mutex::new(());

/// A conversation's own folder, and the long tool output only it names (`outputs`).
fn remove(home: &Home, user: Option<&Path>, session: &str, folder: &Path) -> io::Result<()> {
    let _taking = TAKING.lock().unwrap_or_else(PoisonError::into_inner);
    let taken = user.map_or(Ok(()), |user| {
        for file in outputs(home, user, session, folder)? {
            kuvo_os::files::remove_plain_beneath(user, file.strip_prefix(user).map_err(io::Error::other)?, false)?;
        }
        io::Result::Ok(())
    });
    if let Err(error) = taken {
        eprintln!("The long tool output Grok Build kept of {session} stays: {error}");
    }
    remove_folder(home, folder)
}

/// The user's folder as the SDK finds it (the worker is given the same environment).
fn user_folder() -> Option<PathBuf> {
    let env: Environment = crate::login_path::agent_environment();
    platform::Account::current().ok()?.home_folder(Platform::current(), &env).ok()?.canonicalize().ok()
}

/// The tool output too long for the conversation, which the SDK writes to
/// `~/.cursor/projects/<project>/agent-tools/<uuid>.txt` whatever its data folder is. That folder
/// is the user's own Cursor's too: only plain files of this conversation's projects that its own
/// records name and no other conversation does. An error where that can't be told for certain.
fn outputs(home: &Home, user: &Path, session: &str, folder: &Path) -> io::Result<Vec<PathBuf>> {
    let mut found: Vec<(String, PathBuf)> = Vec::new();
    let transcripts = folder.join("data/projects");
    if !plain_chain(home.root(), &transcripts)? {
        return Ok(Vec::new());
    }
    for project in fs::read_dir(&transcripts)? {
        // (The SDK names a project's folder the same way in both places.)
        let tools = user.join(".cursor/projects").join(project?.file_name()).join("agent-tools");
        if !plain_chain(user, &tools)? {
            continue;
        }
        for entry in fs::read_dir(&tools)? {
            let entry = entry?;
            if let Some(name) = entry.file_name().to_str().and_then(|name| name.strip_suffix(".txt"))
                && is_output(name)
                && fs::symlink_metadata(entry.path())?.is_file()
            {
                found.push((name.to_owned(), entry.path()));
            }
        }
    }
    if found.is_empty() {
        return Ok(Vec::new());
    }
    let named = names_in(folder)?;
    found.retain(|(name, _)| named.contains(name));

    let mut others = shared_folders(home)?;
    others.extend(own_folders(home)?.into_iter().map(|(_, other)| other).filter(|other| other != folder));
    for other in others {
        if found.is_empty() {
            return Ok(Vec::new());
        }
        let named = names_in(&other)?;
        found.retain(|(name, _)| !named.contains(name));
    }
    // (Last, as it reads the most: an agent that was handed this conversation can name one too.)
    if !found.is_empty() {
        let mut names: Vec<_> = found.iter().map(|(name, _)| name.clone()).collect();
        forget_told(&home.root().join("agents/sessions"), session, &mut names)?;
        found.retain(|(name, _)| names.contains(name));
    }
    Ok(found.into_iter().map(|(_, path)| path).collect())
}

fn is_output(name: &str) -> bool {
    name.len() == 36 && uuid::Uuid::parse_str(name).is_ok()
}

/// Drops the names that the messages of a conversation other than `session` have in them.
fn forget_told(sessions: &Path, session: &str, names: &mut Vec<String>) -> io::Result<()> {
    for entry in fs::read_dir(sessions)? {
        let entry = entry?;
        let other = entry.file_name();
        if names.is_empty() {
            break;
        }
        if other.to_str().is_none_or(|other| !valid_id(other) || other == session) {
            continue;
        }
        let database = entry.path().join(crate::session_store::TRANSCRIPT);
        if database.try_exists()? {
            let db = match sqlite::open_agent_index(&database, Duration::from_secs(5)) {
                Ok(db) => db,
                // (It's being deleted itself.)
                Err(sqlite::Error::Retiring(_)) => continue,
                Err(error) => return Err(io::Error::other(error)),
            };
            let mut query =
                db.prepare("SELECT EXISTS(SELECT 1 FROM message WHERE instr(body, ?1))").map_err(io::Error::other)?;
            let mut kept = Vec::new();
            for name in names.drain(..) {
                if !query.query_row([&name], |row| row.get::<_, bool>(0)).map_err(io::Error::other)? {
                    kept.push(name);
                }
            }
            *names = kept;
        } else if let Some(messages) = kuvo_store::files::read(&entry.path().join("messages.json"))? {
            let told = names_among(&messages);
            names.retain(|name| !told.contains(name));
        }
    }
    Ok(())
}

/// The long tool output the SDK's records in `folder` name. An error if one can't be read whole.
fn names_in(folder: &Path) -> io::Result<HashSet<String>> {
    let mut named = HashSet::new();
    let mut folders = vec![folder.to_owned()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(&folder)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            if kind.is_dir() {
                folders.push(entry.path());
            } else if kind.is_file() {
                // (The SDK replaces its files as it writes: the draft of one may be gone by now.)
                let Some(bytes) = kuvo_store::files::read(&entry.path())? else { continue };
                named.extend(names_among(&bytes));
                if entry.path().extension().is_some_and(|kind| kind == "ndjson") {
                    for line in bytes.split(|byte| *byte == b'\n').filter(|line| !line.trim_ascii().is_empty()) {
                        let row: Value = serde_json::from_slice(line)?;
                        // (What a checkpoint holds is kept as base64.)
                        if let Some(blob) = row.get("dataBase64").and_then(Value::as_str) {
                            let blob = base64::engine::general_purpose::STANDARD.decode(blob).map_err(io::Error::other)?;
                            named.extend(names_among(&blob));
                        }
                    }
                }
            }
        }
    }
    Ok(named)
}

/// Each `<uuid>` of an `agent-tools/<uuid>.txt` in `bytes`, whichever way its separator is written.
fn names_among(bytes: &[u8]) -> HashSet<String> {
    static NAMED: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"agent-tools[/\\]+([0-9a-fA-F-]{36})\.txt").expect("a valid pattern"));
    NAMED
        .captures_iter(bytes)
        .filter_map(|found| std::str::from_utf8(&found[1]).ok().map(str::to_owned))
        .collect()
}

#[cfg(test)]
#[path = "folders_tests.rs"]
mod tests;
