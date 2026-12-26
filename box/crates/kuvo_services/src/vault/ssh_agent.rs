//! Kuvo's SSH agent listens on stable sockets for its running holders and
//! exact conversations. The socket, not a command's working directory,
//! identifies the caller; private keys stay with the vault.
use kuvo_os::{
    process::{ProcessIdentity, ProcessState},
    timer_fires::{self, Timer},
    watch::{Options, Subscription, WatchHub},
};
use kuvo_store::vault_ssh::{self, Registration};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    fs, io,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::{Notify, Semaphore, mpsc},
    task::JoinHandle,
    time::Instant,
};
use tokio_util::sync::CancellationToken;

use super::{
    How, Item, Kind, Resident,
    activity::{Action, Entry},
    broker::{Allowed, Where},
    helper::millis,
    identity::Identity,
    ssh_keys::{Key, put, read_number, read_string},
};

const MAX_PACKET: usize = 256 * 1024;

pub(super) struct Agents {
    task: JoinHandle<()>,
    marker: PathBuf,
}

/// How often the registrations are looked at until their folder is watched.
const UNWATCHED: Duration = Duration::from_millis(100);

impl Agents {
    pub(super) async fn start(resident: Arc<Resident>) -> io::Result<Option<Self>> {
        let notes = vault_ssh::notes(&resident.broker.home);
        Self::watching(resident, async move {
            let watches = WatchHub::default();
            let changes = watches.subscribe(&notes, Options::default()).await?;
            Ok((watches, changes))
        })
    }

    /// Nothing that starts with this waits for `watch`, which can take macOS many seconds: until
    /// it's there, the registrations are looked at again and again.
    fn watching(
        resident: Arc<Resident>,
        watch: impl Future<Output = io::Result<(WatchHub, Subscription)>> + Send + 'static,
    ) -> io::Result<Option<Self>> {
        let home = &resident.broker.home;
        if !vault_ssh::path_supported(home) { return Ok(None); }
        let notes = vault_ssh::notes(home);
        kuvo_store::files::create_private_dirs(&notes)?;
        let sockets = Folder::new(home)?;
        let marker = home.join("run/ssh-agents-ready");
        let process = ProcessIdentity::read(std::process::id())?
            .ok_or_else(|| io::Error::other("Cannot identify the vault resident"))?;
        kuvo_store::files::private_folder(&home.join("run"))?;
        kuvo_store::files::write_atomic_unflushed(&marker, &serde_json::to_vec(&process)?)?;
        let unwatched = marker.clone();
        let task = tokio::spawn(async move {
            tokio::pin!(watch);
            let mut changes: Option<(WatchHub, Subscription)> = None;
            let mut agents = HashMap::new();
            let mut exits = HashMap::new();
            let activity = Arc::new(Notify::new());
            loop {
                let retry = reconcile(
                    &notes,
                    &sockets,
                    &mut agents,
                    &mut exits,
                    &resident,
                    &activity,
                );
                let retry = match &changes {
                    Some(_) => retry,
                    None => Some(Instant::now() + UNWATCHED),
                };
                tokio::select! {
                    _ = async { match retry {
                        Some(at) => timer_fires::sleep_until(Timer::VaultSshAgents, at).await,
                        None => std::future::pending().await,
                    } } => {}
                    watched = &mut watch, if changes.is_none() => match watched {
                        Ok(watched) => changes = Some(watched),
                        Err(error) => {
                            eprintln!("The vault's SSH agents couldn't start: {error}");
                            let _ = kuvo_store::files::remove_file_synced(&unwatched);
                            break;
                        }
                    },
                    event = async { match &mut changes {
                        Some((_, changes)) => changes.recv().await,
                        None => std::future::pending().await,
                    } } => if event.is_none() { break; },
                    _ = activity.notified() => {},
                }
            }
        });
        Ok(Some(Self { task, marker }))
    }
}

impl Drop for Agents {
    fn drop(&mut self) {
        self.task.abort();
        let _ = kuvo_store::files::remove_file_synced(&self.marker);
    }
}

#[derive(Clone, PartialEq, Eq)]
enum Caller {
    Registered(Registration),
    // A previous released box can leave a per-session registration. The
    // recorded conversation still supplies its identity; never infer a bot
    // or project from the folder written in this note alone.
    // COMPAT(2027-03-11): Read the earlier session-scoped SSH identity names. Goes when supported upgrades, restores and rollbacks no longer need the old records.
    LegacySession(String),
}

impl Caller {
    fn read(name: &str, path: &Path) -> Option<Self> {
        if !fs::symlink_metadata(path).ok()?.is_file() {
            return None;
        }
        let bytes = kuvo_store::files::read(path).ok()??;
        if let Ok(registration) = serde_json::from_slice::<Registration>(&bytes) {
            return (registration.name().ok()?.as_str() == name)
                .then_some(Self::Registered(registration));
        }
        // Only the historical scenario fixture writes bare session notes.
        // Real holder registrations always carry a live process identity.
        if std::env::var_os("KUVO_TEST_VAULT_STORE").is_none() {
            return None;
        }
        name.strip_prefix("ses_")
            .filter(|id| {
                (1..=80).contains(&id.len())
                    && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            })
            .map(|_| Self::LegacySession(name.into()))
    }

    fn process(&self) -> Option<&ProcessIdentity> {
        match self {
            Self::Registered(registration) => registration.process(),
            Self::LegacySession(_) => None,
        }
    }

    async fn identity(&self, resident: &Resident) -> Option<Identity> {
        let reader = &resident.broker.reader;
        if let Self::LegacySession(session) = self {
            let identity = reader.caller(session).await;
            return (identity.bot.is_some() || identity.folder.is_some()).then_some(identity);
        }
        let Self::Registered(registration) = self else {
            unreachable!()
        };
        if registration
            .process()
            .is_some_and(|process| process.state() != ProcessState::Live)
        {
            return None;
        }
        let (holder, sessions, shared) = match registration {
            Registration::Holder {
                holder,
                process,
                session,
            } => {
                let home = kuvo_store::home::Home::new(resident.broker.home.clone()).ok()?;
                let record = kuvo_agents::hold::Directory::for_home(&home).record(holder);
                let (sessions, shared) = if let Some(record) = record {
                    if record.pid != process.pid {
                        return None;
                    }
                    if let Some(known) = record
                        .meta
                        .get("session")
                        .and_then(serde_json::Value::as_str)
                    {
                        if session.as_deref() != Some(known) { return None; }
                        (vec![known.to_owned()], false)
                    } else {
                        // Shared servers know their active turns. Background
                        // Codex commands can also be using the process.
                        let mut sessions: BTreeSet<String> = record
                            .turns()
                            .unwrap_or_default()
                            .into_values()
                            .map(|turn| turn.session)
                            .collect();
                        if let Some(background) = record
                            .meta
                            .get("backgroundSessions")
                            .and_then(serde_json::Value::as_object)
                        {
                            sessions.extend(background.keys().cloned());
                        }
                        // An idle conversation may have left a command running.
                        // Active turns are a hint for activity, not proof of caller.
                        (sessions.into_iter().collect(), true)
                    }
                } else {
                    // Just before the holder publishes its initial record.
                    // Its own live process registered the dedicated session.
                    (session.iter().cloned().collect(), session.is_none())
                };
                (holder.clone(), sessions, shared)
            }
            Registration::Thread {
                holder,
                process,
                session,
            } => {
                let home = kuvo_store::home::Home::new(resident.broker.home.clone()).ok()?;
                let record = kuvo_agents::hold::Directory::for_home(&home).record(holder)?;
                if record.pid != process.pid {
                    return None;
                }
                (holder.clone(), vec![session.clone()], false)
            }
            // (No conversation: ambiguous, so only a grant that needs none lets it sign.)
            Registration::Clone { id, .. } => (format!("clone-{id}"), Vec::new(), true),
            Registration::OpenCode { id, .. } => {
                let record: kuvo_agents::opencode::server::Record = serde_json::from_slice(
                    &fs::read(resident.broker.home.join("run/agents/opencode/server.json")).ok()?,
                )
                .ok()?;
                if record.ssh_registration.as_deref() != Some(id.as_str())
                    || record.identity().state() != ProcessState::Live
                {
                    return None;
                }
                (
                    format!("opencode-{id}"),
                    reader.running_native_roots().await,
                    true,
                )
            }
        };
        let mut attributed = None;
        for session in sessions {
            let caller = reader.caller(&session).await;
            if caller.root.is_empty() || (caller.bot.is_none() && caller.folder.is_none()) {
                return Some(Identity {
                    holder: Some(holder),
                    ambiguous: true,
                    ..Identity::default()
                });
            }
            if attributed
                .as_ref()
                .is_some_and(|known: &Identity| known.root != caller.root)
            {
                return Some(Identity {
                    holder: Some(holder),
                    ambiguous: true,
                    ..Identity::default()
                });
            }
            attributed = Some(caller);
        }
        Some(match attributed {
            Some(mut identity) => {
                identity.holder = Some(holder);
                identity.ambiguous = shared;
                if shared {
                    // The conversation is an activity hint only. It cannot
                    // authorize a bot/project grant or imply the caller is a seat.
                    identity.bot = None;
                    identity.folder = None;
                    identity.group = None;
                    identity.seat = false;
                }
                identity
            }
            None => Identity {
                holder: Some(holder),
                ambiguous: true,
                ..Identity::default()
            },
        })
    }
}

struct Job {
    caller: Caller,
    ended: Arc<AtomicBool>,
    handle: JoinHandle<()>,
}
impl Drop for Job {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

type ProcessKey = (u32, String);
struct ExitWatch(JoinHandle<()>);
impl Drop for ExitWatch {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn reconcile(
    notes: &Path,
    sockets: &Folder,
    agents: &mut HashMap<String, Job>,
    exits: &mut HashMap<ProcessKey, ExitWatch>,
    resident: &Arc<Resident>,
    activity: &Arc<Notify>,
) -> Option<Instant> {
    let Ok(entries) = fs::read_dir(notes) else {
        return None;
    };
    let mut retry = None;
    let mut live = HashSet::new();
    let mut live_processes = HashSet::new();
    for entry in entries.flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let Some(caller) = Caller::read(&name, &entry.path()) else {
            continue;
        };
        if let Some(process) = caller.process() {
            match process.state() {
                ProcessState::Stale => {
                    vault_ssh::retire(&resident.broker.home, &name);
                    continue;
                }
                ProcessState::Unknown => {
                    retry = Some(Instant::now() + Duration::from_secs(5));
                    continue;
                }
                ProcessState::Live => {}
            }
            let key = (process.pid, process.start_identity.clone());
            live_processes.insert(key.clone());
            // One kernel exit notification for a holder, even if many of its
            // Codex threads have their own sockets.
            if !exits.contains_key(&key) {
                match process.watch_exit() {
                    Ok(exit) => {
                        let notices = activity.clone();
                        exits.insert(
                            key,
                            ExitWatch(tokio::spawn(async move {
                                let _ = exit.await;
                                notices.notify_one();
                            })),
                        );
                    }
                    Err(_) => retry = Some(Instant::now() + Duration::from_secs(5)),
                }
            }
        }
        live.insert(name.clone());
        if agents
            .get(&name)
            .is_some_and(|job| job.caller == caller && !job.ended.load(Ordering::Relaxed))
        {
            continue;
        }
        agents.remove(&name);
        let Ok(listener) = sockets.listen(&name) else {
            retry = Some(Instant::now() + Duration::from_secs(1));
            continue;
        };
        let source = Arc::new(Source {
            caller: caller.clone(),
            resident: resident.clone(),
            keys: Arc::default(),
        });
        let ended = Arc::new(AtomicBool::new(false));
        let finished = ended.clone();
        let notices = activity.clone();
        let handle = tokio::spawn(async move {
            accept(listener, source).await;
            finished.store(true, Ordering::Relaxed);
            notices.notify_one();
        });
        agents.insert(
            name,
            Job {
                caller,
                ended,
                handle,
            },
        );
    }
    agents.retain(|name, _| live.contains(name));
    exits.retain(|key, task| live_processes.contains(key) && !task.0.is_finished());
    retry
}

#[cfg(unix)]
mod unix;
#[cfg(unix)]
use unix::{Folder, Socket};

#[cfg(windows)]
type Socket = kuvo_os::ipc::Listener;

#[cfg(windows)]
struct Folder(PathBuf);

#[cfg(windows)]
impl Folder {
    fn new(home: &Path) -> io::Result<Self> {
        Ok(Self(home.to_owned()))
    }

    fn listen(&self, name: &str) -> io::Result<Socket> {
        vault_ssh::pipe(&self.0, name)?.bind()
    }
}

async fn accept(mut socket: Socket, source: Arc<Source>) {
    let mut connections = tokio::task::JoinSet::new();
    let limit = Arc::new(Semaphore::new(16));
    loop {
        tokio::select! {
            result = socket.accept() => {
                let Ok(stream) = result else { break };
                if let Ok(permit) = limit.clone().try_acquire_owned() {
                    let source = source.clone();
                    connections.spawn(async move { let _permit = permit; let _ = connection(stream, source).await; });
                }
            }
            _ = connections.join_next(), if !connections.is_empty() => {},
        }
    }
}

async fn connection(stream: kuvo_os::ipc::LocalStream, source: Arc<Source>) -> io::Result<()> {
    let (mut reader, mut writer) = tokio::io::split(stream);
    let active = Semaphore::new(4);
    let (send, mut queue) = mpsc::channel(4);
    let cancel = CancellationToken::new();
    let reading = async {
        loop {
            let length = reader.read_u32().await? as usize;
            if length == 0 || length > MAX_PACKET {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let mut packet = vec![0; length];
            reader.read_exact(&mut packet).await?;
            let permit = active.try_acquire().map_err(io::Error::other)?;
            send.try_send((packet, permit))
                .map_err(|_| io::ErrorKind::InvalidData)?;
        }
    };
    let writing = async {
        while let Some((packet, _permit)) = queue.recv().await {
            let answer = respond(&source, &packet, &cancel).await;
            writer.write_u32(answer.len() as u32).await?;
            writer.write_all(&answer).await?;
        }
        Ok(())
    };
    let result = tokio::select! { answer = reading => answer, answer = writing => answer };
    cancel.cancel();
    result
}

async fn respond(source: &Source, packet: &[u8], cancel: &CancellationToken) -> Vec<u8> {
    match packet[0] {
        11 => {
            let keys = source.list().await;
            let mut answer = vec![12];
            answer.extend_from_slice(&(keys.len() as u32).to_be_bytes());
            for (item, key) in keys {
                put(&mut answer, &key.blob);
                put(&mut answer, item.name.as_bytes());
            }
            answer
        }
        13 => {
            let mut body = &packet[1..];
            if let Some((blob, data, flags)) = sign_request(&mut body)
                && body.is_empty()
                && let Some(signature) = source.sign(blob, data, flags, cancel).await
            {
                let mut answer = vec![14];
                put(&mut answer, &signature);
                return answer;
            }
            vec![5]
        }
        _ => vec![5],
    }
}

fn sign_request<'a>(body: &mut &'a [u8]) -> Option<(&'a [u8], &'a [u8], u32)> {
    let blob = read_string(body)?;
    let data = read_string(body)?;
    let flags = if body.is_empty() {
        0
    } else {
        read_number(body)?
    };
    Some((blob, data, flags))
}

struct Parsed {
    changed: u64,
    revision: Option<String>,
    key: Option<Arc<Key>>,
}

struct Source {
    caller: Caller,
    resident: Arc<Resident>,
    keys: Arc<Mutex<HashMap<String, Parsed>>>,
}

fn is_ssh(item: &Item) -> bool {
    item.kind == Kind::Key && item.fields.iter().any(|field| field == "private_key")
}

impl Source {
    async fn keys(&self, caller: &Identity, list: bool) -> Vec<(Item, Arc<Key>)> {
        let (keys, caller) = (self.keys.clone(), caller.clone());
        self.resident
            .on_lane(move |resident| resident.with(|local| {
                let caller = &caller;
                let mut cached = keys
                    .lock()
                    .map_err(|_| super::Error::refused(503, "The SSH agent stopped."))?;
                if local.vault.locked() {
                    cached.clear();
                    return Ok(Vec::new());
                }
                if list
                    && local
                        .vault
                        .paused_for(
                            caller.bot.as_ref().map(|bot| bot.id.as_str()),
                            Some(&caller.root),
                        )?
                        .is_some()
                {
                    cached.clear();
                    return Ok(Vec::new());
                }
                let grants = local.vault.grants()?;
                let items = local.vault.items()?;
                let current: HashSet<_> = items.iter().map(|item| item.id.as_str()).collect();
                cached.retain(|id, _| current.contains(id.as_str()));
                let mut found = Vec::new();
                for item in items {
                    if !is_ssh(&item) {
                        continue;
                    }
                    if list {
                        if local.vault.item_paused(&item.id)?.is_some() { continue; }
                        let grant = caller.grant(&item, &grants, false);
                        if caller.ambiguous && grant != Some(How::Own) {
                            continue;
                        }
                        if grant.is_none()
                            && !resident.broker.has_once(caller, &item, false)
                        {
                            continue;
                        }
                    }
                    let slot = cached.entry(item.id.clone()).or_insert(Parsed {
                        changed: u64::MAX,
                        revision: None,
                        key: None,
                    });
                    if slot.changed != item.changed || slot.revision != item.revision {
                        let private = local
                            .vault
                            .values(&item.id)
                            .ok()
                            .and_then(|mut values| values.remove("private_key"));
                        *slot = Parsed {
                            changed: item.changed,
                            revision: item.revision.clone(),
                            key: private
                                .and_then(|private| Key::read(&private).ok())
                                .map(Arc::new),
                        };
                    }
                    if let Some(key) = &slot.key {
                        found.push((item, key.clone()));
                    }
                }
                Ok(found)
            }))
            .await
            .unwrap_or_default()
    }

    async fn list(&self) -> Vec<(Item, Arc<Key>)> {
        match self.caller.identity(&self.resident).await {
            Some(caller) => self.keys(&caller, true).await,
            None => Vec::new(),
        }
    }

    async fn sign(
        &self,
        blob: &[u8],
        data: &[u8],
        flags: u32,
        cancel: &CancellationToken,
    ) -> Option<Vec<u8>> {
        let caller = self.caller.identity(&self.resident).await?;
        // Distinct kept items can have identical public keys. Prefer an
        // eligible copy rather than hiding it behind a denied duplicate.
        let candidates: Vec<_> = self.keys(&caller, false).await.into_iter().filter(|(_, key)| key.blob == blob).collect();
        let (ranked, asking) = (candidates.iter().map(|(item, _)| item.clone()).collect::<Vec<_>>(), caller.clone());
        let index = self.resident.on_lane(move |resident| resident.with(|local| {
            let caller = &asking;
            let grants = local.vault.grants()?;
            let mut best = None;
            for (index, item) in ranked.iter().enumerate() {
                let grant = caller.grant(item, &grants, false);
                let rank = if local.vault.item_paused(&item.id)?.is_some() { 0 }
                    else if grant == Some(How::Own) { 3 }
                    else if !caller.ambiguous && resident.broker.has_once(caller, item, false) { 2 }
                    else if !caller.ambiguous && grant == Some(How::Ask) { 1 }
                    else { 0 };
                if best.is_none_or(|(_, kept)| rank > kept) { best = Some((index, rank)); }
            }
            Ok(best.map(|(index, _)| index))
        })).await.ok()??;
        let (item, key) = candidates.into_iter().nth(index)?;
        let place = Where {
            program: Some("ssh".into()),
            ..Where::default()
        };
        let allowed = self
            .resident
            .authorize(&item, &caller, &place, false, cancel)
            .await
            .ok()?
            .ok()?;
        // An answer to an ask cannot outlive its conversation or a changed
        // copy. Check the live attribution again and keep the final grant,
        // signature and activity on the vault's serialized boundary.
        let current_caller = self.caller.identity(&self.resident).await?;
        if caller.holder != current_caller.holder || caller.ambiguous != current_caller.ambiguous
            || (!caller.ambiguous && (caller.root != current_caller.root
                || caller.bot.as_ref().map(|bot| &bot.id) != current_caller.bot.as_ref().map(|bot| &bot.id)
                || caller.folder != current_caller.folder || caller.group != current_caller.group || caller.seat != current_caller.seat)) {
            return None;
        }
        // The active-conversation hint may change on a shared socket. Its
        // unscoped permission never depended on that hint.
        let caller = current_caller;
        let data = data.to_vec();
        self.resident
            .block(move |local| {
                let Some(current) = local.vault.item(&item.id)? else {
                    return Ok(None);
                };
                if current.changed != item.changed
                    || current.revision != item.revision
                    || local.vault.locked()
                    || local.vault.item_paused(&item.id)?.is_some()
                    || local
                        .vault
                        .paused_for(
                            caller.bot.as_ref().map(|bot| bot.id.as_str()),
                            Some(&caller.root),
                        )?
                        .is_some()
                {
                    return Ok(None);
                }
                if caller.ambiguous && !matches!(allowed, Allowed::Own) { return Ok(None); }
                if !matches!(allowed, Allowed::Once)
                    && caller.grant(&current, &local.vault.grants()?, false) != Some(How::Own)
                {
                    return Ok(None);
                }
                let signature = key.sign(&data, flags)?;
                let now = millis();
                let entry = Entry::agent(
                    Action::Used,
                    Some(&current),
                    &caller,
                    &place,
                    Some(allowed.as_str()),
                    None,
                    now,
                )?;
                local.vault.note_used(&current.id, now, entry)?;
                Ok(Some(signature))
            })
            .await
            .ok()
            .flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::Who;

    #[test]
    fn a_cut_holder_registration_identifies_no_ssh_caller() {
        let root = tempfile::tempdir().unwrap();
        let name = "holder-a0f7f8ca58ab";
        let path = root.path().join(name);
        assert!(Caller::read(name, &path).is_none());
        for bytes in ["", r#"{"holder":"a0f7f8ca58ab","#] {
            fs::write(&path, bytes).unwrap();
            assert!(Caller::read(name, &path).is_none());
        }
    }

    #[tokio::test]
    async fn a_live_stream_rechecks_permission_before_signing_with_a_listed_key() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path();
        let resident = Resident::new_fixture(home, home.into(), home, None);
        let given = serde_json::json!({"kind":"key", "name":"Fixture", "generate":"ed25519"});
        let item = resident
            .with(|local| {
                local.vault.make()?;
                local
                    .vault
                    .add_logged(given.as_object().unwrap().clone(), 1, Some("test".into()))
            })
            .unwrap();
        let source = Arc::new(Source {
            caller: Caller::Registered(Registration::Clone {
                id: "0123456789ab".into(),
                process: ProcessIdentity::read(std::process::id()).unwrap().unwrap(),
            }),
            resident: resident.clone(),
            keys: Arc::default(),
        });
        // Smaller than either packet, to force fragmented reads and writes.
        let (mut client, server) = tokio::io::duplex(8);
        let task = tokio::spawn(connection(Box::new(server), source));
        let list = exchange(&mut client, &[11]).await;
        assert_eq!(&list[..5], &[12, 0, 0, 0, 1]);
        let mut sign = vec![13];
        put(&mut sign, read_string(&mut &list[5..]).unwrap());
        put(&mut sign, b"fixture");
        sign.extend_from_slice(&0u32.to_be_bytes());
        assert_eq!(exchange(&mut client, &sign).await[0], 14);
        resident
            .with(|local| {
                local
                    .vault
                    .set_grant(&item.id, Who::Bots { bots: true }, None, 2, vec![])
            })
            .unwrap();
        assert_eq!(exchange(&mut client, &sign).await, [5]);
        assert_eq!(exchange(&mut client, &[11]).await, [12, 0, 0, 0, 0]);
        client.write_u32(MAX_PACKET as u32 + 1).await.unwrap();
        assert_eq!(
            task.await.unwrap().unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }

    /// macOS can take many seconds to watch a folder. Whoever asks for the agent meanwhile gets it.
    #[tokio::test]
    async fn an_agent_asked_for_before_its_folder_is_watched_is_there() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path();
        kuvo_store::files::create_private_dirs(&home.join("run")).unwrap();
        let resident = Resident::new_fixture(home, home.into(), home, None);
        let agents = Agents::watching(resident, std::future::pending()).unwrap().unwrap();
        // The second comes after the look the agents start with, which had found the first.
        for id in ["0123456789ab", "ba9876543210"] {
            let clone = Registration::Clone {
                id: id.into(),
                process: ProcessIdentity::read(std::process::id()).unwrap().unwrap(),
            };
            let socket = vault_ssh::register(home, &clone).unwrap();
            assert!(vault_ssh::ready_within(home, &socket, Duration::from_secs(10)).await, "{id}");
        }
        drop(agents);
    }

    async fn exchange(client: &mut tokio::io::DuplexStream, packet: &[u8]) -> Vec<u8> {
        client.write_u32(packet.len() as u32).await.unwrap();
        client.write_all(packet).await.unwrap();
        let mut answer = vec![0; client.read_u32().await.unwrap() as usize];
        client.read_exact(&mut answer).await.unwrap();
        answer
    }
}
