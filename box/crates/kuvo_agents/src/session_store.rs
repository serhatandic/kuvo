//! The session header and vendor state stored with each coding conversation.

use crate::session::{SessionContext, VendorState};
use kuvo_store::{files, format::ObjectFormat, locks::{LineLock, OwnedLock}, sqlite};
use serde_json::{Map, Value};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, ErrorKind},
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum VendorSave {
    Continued,
    Imported,
    Fresh,
}

mod activity;
mod aliases;
mod answers;
mod arrays;
mod branch;
pub mod carry;
mod edit_resend;
pub(crate) use edit_resend::sent_file;
pub use edit_resend::BY_PERSON;
mod handover;
mod job;
mod line;
mod listed;
mod metadata;
mod native_earlier;
pub(crate) mod native_delete;
mod native_owned;
mod own_changes;
pub use own_changes::{Going, Memory, MemoryFile, OwnChanges, Rewinding, Stands, Stays};
pub use metadata::can_move_project;
mod pictures;
mod projection;
mod repair;
mod replied;
mod rewrites;
mod scan;
mod snapshot_notes;
mod subagents;
mod switching;
mod told;
pub(crate) mod titles;
mod undo_rows;
mod whose_files;
pub(crate) use snapshot_notes::TurnSnapshots;

pub use line::Line;
pub use projection::legacy_insight;
pub use repair::OpenTurn;
pub(crate) use repair::close_rows;

pub use metadata::{NewSession, SessionPatch, Viewed};

const FORMAT: ObjectFormat = ObjectFormat::additive("Coding-agent session");
pub(crate) const TRANSCRIPT: &str = "messages-v1.sqlite";

/// A folder without a header may still contain the conversation. Only a definite
/// absence counts, including when the header is damaged or belongs to another ID.
fn has_files(folder: &Path) -> bool {
    [TRANSCRIPT, "messages.json", "session.json"].iter().any(|name| {
        !fs::symlink_metadata(folder.join(name)).is_err_and(|error| error.kind() == ErrorKind::NotFound)
    })
}

/// Confirm a miss from the display list without reading or importing any conversation.
/// The list can omit one it couldn't decode, in either store.
pub async fn recorded(home: &Path, id: &str) -> io::Result<bool> {
    if !valid_id(id) {
        return Err(ErrorKind::InvalidInput.into());
    }
    let (home, id) = (home.to_owned(), id.to_owned());
    tokio::task::spawn_blocking(move || {
        if has_files(&home.join("agents/sessions").join(&id)) {
            return Ok(true);
        }
        crate::acp::opencode_history::recorded(&home, &id)
    }).await?
}

#[derive(Clone, Copy)]
pub enum MessageOrder {
    OldestFirst,
    NewestFirst,
}

pub struct MessagePage {
    pub messages: Vec<Value>,
    pub more: bool,
}

enum MessagesToRead {
    One(String),
    Page { after: Option<String>, limit: u32, order: MessageOrder },
}

#[derive(Clone)]
pub struct SessionHeader {
    id: String,
    /// Shared: a listing hands out the headers it keeps without copying each (#5263).
    fields: std::sync::Arc<Map<String, Value>>,
    /// Only for old Auto choices: the last maker actually recorded in a listed transcript.
    listed_model: Option<std::sync::Arc<Value>>,
}

impl SessionHeader {
    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn directory(&self) -> Option<&str> {
        self.fields.get("location")?.get("directory")?.as_str()
    }

    /// How its last turn ended: `succeeded`, `failed` or `interrupted`.
    pub fn outcome(&self) -> Option<&str> {
        self.fields.get("outcome")?.as_str()
    }

    /// The conversation that started this one, for a subagent's.
    pub fn parent(&self) -> Option<&str> {
        self.fields.get("parentID")?.as_str()
    }

    /// The conversation it's a side chat of (`kuvo.sideOf`): a session of its own, beside it.
    pub fn side_of(&self) -> Option<&str> {
        self.fields.get("metadata")?.get("kuvo")?.get("sideOf")?.as_str().filter(|id| !id.is_empty())
    }

    /// When it was started (ms), where it says.
    pub fn created(&self) -> u64 {
        self.fields.get("time").and_then(|time| time.get("created")).and_then(Value::as_u64).unwrap_or_default()
    }

    pub fn into_fields(self) -> Map<String, Value> {
        std::sync::Arc::unwrap_or_clone(self.fields)
    }

    /// Its fields as kept, shared rather than copied: the same `Arc` while it's unchanged.
    pub fn shared_fields(&self) -> &std::sync::Arc<Map<String, Value>> {
        &self.fields
    }

    /// The last real model for an old Auto selection, cached with the listed transcript.
    pub fn listed_model(&self) -> Option<&Value> {
        self.listed_model.as_deref()
    }
}

/// Takes a message out of a conversation's line, its row in the conversation by now, and says it
/// was delivered: the session, the message, that row, and how it left.
pub(crate) type ReadMessages = std::sync::Arc<
    dyn Fn(String, String, Value, crate::inbox::Left) -> crate::runtime::AdapterCall<'static, ()> + Send + Sync,
>;

#[derive(Clone)]
pub struct SessionStore {
    root: PathBuf,
    ask_book: std::sync::Arc<std::sync::OnceLock<crate::live_asks::LiveAsks>>,
    child_settings: tokio::sync::watch::Sender<Option<crate::permissions::turn::Settings>>,
    snapshots: crate::snapshots::Snapshots,
    /// Who takes back what an agent changed outside its folder, once the box has it.
    own: std::sync::Arc<std::sync::OnceLock<std::sync::Arc<dyn OwnChanges>>>,
    /// The conversations whose agents' own changes are still to be settled as Kuvo starts.
    unsettled: std::sync::Arc<tokio::sync::watch::Sender<std::collections::BTreeSet<String>>>,
    /// Each conversation's own line for what takes its messages back (`rewinding`).
    rewinding: own_changes::Lines,
    /// What the agents keep going besides each conversation's turn, given to each thread.
    background: crate::background::Background,
    /// Kuvo's own calls that wait for the person, by conversation.
    person_waits: crate::person_waits::PersonWaits,
    /// Where agents offer turns they began on its own, given to each thread.
    own_turns: crate::session::OwnTurns,
    /// How the resident takes a message its agent read out of the line, while there is one.
    reads: std::sync::Arc<std::sync::Mutex<Option<ReadMessages>>>,
    /// The conversations an earlier resident may have left mid-turn, each repaired as its
    /// messages are first needed (`repair_when_needed`), not before.
    unrepaired: std::sync::Arc<
        std::sync::Mutex<
            std::collections::BTreeMap<String, std::sync::Arc<tokio::sync::OnceCell<()>>>,
        >,
    >,
    /// The headers as last listed: a listing reads again only those whose files moved.
    listed: listed::Listed,
    /// Recoverable model hints for the next outcome. A read never publishes a header.
    listed_windows: std::sync::Arc<std::sync::Mutex<std::collections::VecDeque<metadata::ListedWindow>>>,
    told_rows: told::ToldRows,
    /// Counts each saved change to any conversation's line, for those listing what waits there.
    lines: tokio::sync::watch::Sender<u64>,
    /// A different choice of agent, or a change to where a waiting line belongs.
    pub(crate) selections: tokio::sync::broadcast::Sender<String>,
    kept_lines: line::kept::KeptLines,
    /// Durable transcript writes, for a tool that reaches its MCP server
    /// before the native event stream has projected its running block.
    messages: tokio::sync::watch::Sender<u64>,
    /// This process's deletes take the native delete lock one at a time, so only one thread ever
    /// waits on it however many conversations are being deleted.
    deleting: std::sync::Arc<tokio::sync::Semaphore>,
}

/// What the box marks on a row by its steps' calls, kept as the agent rewrites the row.
const STEP_MARKS: [&str; 5] = ["startedSessions", "answeredSessions", "sendResults", "toolResults", "answeredAsks"];

impl SessionStore {
    pub fn new(root: PathBuf) -> Self {
        let snapshot_root = if root.ends_with("agents/sessions") {
            root.parent().expect("agents folder").join("snapshots")
        } else {
            root.join(".snapshots")
        };
        Self {
            kept_lines: line::kept::KeptLines::of(&root),
            root,
            ask_book: Default::default(),
            child_settings: tokio::sync::watch::channel(None).0,
            snapshots: crate::snapshots::Snapshots::new(snapshot_root),
            own: Default::default(),
            unsettled: Default::default(),
            rewinding: Default::default(),
            background: crate::background::Background::default(),
            person_waits: Default::default(),
            own_turns: crate::session::OwnTurns::deferred(),
            reads: Default::default(),
            unrepaired: Default::default(),
            listed: Default::default(),
            listed_windows: Default::default(),
            told_rows: Default::default(),
            lines: tokio::sync::watch::channel(0).0,
            selections: tokio::sync::broadcast::channel(64).0,
            messages: tokio::sync::watch::channel(0).0,
            deleting: std::sync::Arc::new(tokio::sync::Semaphore::new(1)),
        }
    }

    /// Keeps the projects' files kept for Undo packed, and gone with their projects: a look
    /// soon after start and now and then.
    pub fn keep_snapshots_small(&self) -> tokio::task::JoinHandle<()> {
        let store = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(crate::snapshots::FIRST_LOOK).await;
            loop {
                if let Err(error) = store.look_after_snapshots().await {
                    eprintln!("Looking after the projects' kept files: {error}");
                }
                tokio::time::sleep(crate::snapshots::NEXT_LOOK).await;
            }
        })
    }

    /// One look at the stores. Every snapshot is taken in the folder a conversation's record
    /// names, so a store from before that none names can't be undone into. While a record
    /// can't be read, no store from before goes.
    pub(crate) async fn look_after_snapshots(&self) -> io::Result<()> {
        if let Err(error) = self.retry_native_removals().await {
            eprintln!("Checking pending native transcript removals: {error}");
        }
        let root = self.root.clone();
        // (Only a store from before each kept its own list needs the conversations' notes.)
        let joining = self.snapshots.any_without_roots()?;
        let scan = tokio::task::spawn_blocking(
            move || -> io::Result<Option<(Vec<PathBuf>, Vec<(PathBuf, String, u64)>)>> {
                let entries = match fs::read_dir(&root) {
                    Err(error) if error.kind() == ErrorKind::NotFound => {
                        return Ok(Some((Vec::new(), Vec::new())));
                    }
                    entries => entries?,
                };
                let mut named = Vec::new();
                let mut legacy = Vec::new();
                for entry in entries {
                    let entry = entry?;
                    let Some(id) = entry
                        .file_name()
                        .into_string()
                        .ok()
                        .filter(|id| valid_id(id))
                    else {
                        continue;
                    };
                    // An interrupted edit owns a rollback tree even if it is
                    // older than the ordinary seven-day history.
                    if edit_resend::pending(&entry.path()) {
                        return Err(io::Error::new(
                            ErrorKind::WouldBlock,
                            "A message edit is awaiting recovery.",
                        ));
                    }
                    let header = match read_header(&entry.path(), &id) {
                        Ok(Some(header)) => header,
                        Ok(None) => continue,
                        Err(_) => return Ok(None),
                    };
                    let Some(directory) = header.directory().map(PathBuf::from) else {
                        continue;
                    };
                    if !joining {
                        named.push(directory);
                        continue;
                    }
                    let agent = match read_agent(&entry.path()) {
                        Ok(agent) => agent,
                        Err(error) => {
                            eprintln!("Reading snapshot references: {error}");
                            return Ok(None);
                        }
                    };
                    let fallback = header
                        .fields
                        .get("time")
                        .and_then(|time| time["created"].as_u64())
                        .unwrap_or_default();
                    let notes = match undo_rows::read(&entry.path(), |undo| undo.notes(undo_rows::About::Files)) {
                        Ok(notes) => notes,
                        Err(error) => {
                            eprintln!("Reading snapshot references: {error}");
                            return Ok(None);
                        }
                    };
                    for note in notes.into_values() {
                        if let Some(tree) = note.before {
                            legacy.push((directory.clone(), tree, note.at.unwrap_or(fallback)));
                        }
                    }
                    if let Some(tree) = agent.get("revertNow").and_then(Value::as_str) {
                        legacy.push((
                            directory.clone(),
                            tree.to_owned(),
                            agent
                                .get("revertAt")
                                .and_then(Value::as_u64)
                                .unwrap_or(fallback),
                        ));
                    }
                    named.push(directory);
                }
                Ok(Some((named, legacy)))
            },
        )
        .await??;
        self.snapshots
            .look_after(
                scan.as_ref().map(|(named, _)| named.as_slice()),
                scan.is_none(),
            )
            .await?;
        self.snapshots
            .prune(
                scan.as_ref().map(|(_, legacy)| legacy.as_slice()),
                crate::turn_projection::now(),
            )
            .await
    }

    /// Turns agents begin on their own go to `own_turns` (the resident's).
    pub(crate) fn with_own_turns(
        self,
        sender: tokio::sync::mpsc::UnboundedSender<crate::session::OwnTurn>,
        routines: tokio::sync::mpsc::UnboundedSender<crate::session::RoutineAdmission>,
    ) -> Self {
        // Contexts restored before the resident started share this endpoint.
        self.own_turns.connect(sender, routines);
        self
    }

    /// None as the resident stops.
    pub(crate) fn set_reads(&self, reads: Option<ReadMessages>) {
        *self.reads.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = reads;
    }

    pub(crate) fn mark_own_handover(&self) {
        self.own_turns.mark_handover();
    }

    pub(crate) fn ask_book(&self) -> crate::live_asks::LiveAsks {
        self.ask_book
            .get_or_init(|| crate::live_asks::LiveAsks::start_with(Some(self.root.clone())))
            .clone()
    }
    /// An ask can be repeated by its holder after a crash or update. Keep its first appearance
    /// in its own conversation's folder, under the same turn-scoped ID that answers use. Only the
    /// newest 256 are kept; answered asks may replay too, until the agent hears the answer.
    pub(crate) async fn remember_ask_time(
        root: PathBuf,
        session: String,
        id: String,
        now: u64,
    ) -> io::Result<u64> {
        if !valid_id(&session) {
            return Ok(now);
        }
        let folder = root.join(&session);
        tokio::task::spawn_blocking(move || -> io::Result<u64> {
            let lock = folder.with_file_name(format!(".{session}.lock"));
            let _guard = lock_conversation(&lock, &folder)?;
            if !folder.join("session.json").is_file() {
                return Ok(now);
            }
            let file = folder.join("ask-times.json");
            let mut dates: std::collections::BTreeMap<String, u64> = match files::read(&file)? {
                Some(bytes) => serde_json::from_slice(&bytes)?,
                None => Default::default(),
            };
            if let Some(at) = dates.get(&id) {
                return Ok(*at);
            }
            // Leave room for the new ask, even on two requests in the same millisecond.
            if dates.len() >= 256 {
                let mut oldest: Vec<_> = dates.iter().map(|(id, at)| (*at, id.clone())).collect();
                oldest.sort_unstable();
                for (_, id) in oldest.into_iter().take(dates.len() - 255) {
                    dates.remove(&id);
                }
            }
            dates.insert(id, now);
            files::write_secret(&file, &serde_json::to_vec(&dates)?)?;
            Ok(now)
        })
        .await?
    }

    pub(crate) fn set_child_settings(&self, settings: crate::permissions::turn::Settings) {
        self.child_settings.send_replace(Some(settings));
    }
    pub(crate) async fn child_settings(&self) -> io::Result<crate::permissions::turn::Settings> {
        let mut settings = self.child_settings.subscribe();
        settings
            .wait_for(Option::is_some)
            .await
            .map_err(io::Error::other)?
            .clone()
            .ok_or(ErrorKind::NotConnected.into())
    }

    /// The conversations `ids`, each repaired (`repair`) and its Codex citations read when its
    /// messages are first read or written: one nobody opens stays as it was.
    pub fn repair_when_needed(&self, ids: impl IntoIterator<Item = String>) {
        let mut pending = self.unrepaired.lock().expect("unrepaired");
        for id in ids {
            pending.entry(id).or_default();
        }
    }

    /// The conversation `id`, if it's still waiting for that, repaired and its title's Codex
    /// citations read (`codex::read_kept_title`), before its messages are used. Each reads only
    /// the newest rows or the header: never the whole transcript.
    async fn prepare(&self, id: &str) {
        let pending = self.unrepaired.lock().expect("unrepaired").get(id).cloned();
        let Some(pending) = pending else {
            return;
        };
        pending
            .get_or_init(|| async {
                // Determine recency before repair writes an idle row and changes the file time.
                if let Err(error) = self.recover_snapshots(id).await {
                    eprintln!("Kuvo could not close the unfinished snapshots in {id}: {error}");
                }
                if let Err(error) = self.repair(id).await {
                    eprintln!("Kuvo could not close the unfinished turn in {id}: {error}");
                }
                if let Err(error) = crate::codex::read_kept_title(self, id).await {
                    eprintln!("Kuvo could not read Codex's citations in {id}: {error}");
                }
            })
            .await;
        let mut pending_repairs = self.unrepaired.lock().expect("unrepaired");
        if pending_repairs
            .get(id)
            .is_some_and(|current| std::sync::Arc::ptr_eq(current, &pending))
        {
            pending_repairs.remove(id);
        }
    }

    /// What the agents keep going besides each conversation's own turn.
    pub fn background(&self) -> &crate::background::Background {
        &self.background
    }

    /// Kuvo's own calls that wait for the person, which what they write ends.
    pub fn person_waits(&self) -> &crate::person_waits::PersonWaits {
        &self.person_waits
    }

    pub async fn read(&self, id: &str) -> io::Result<Option<SessionHeader>> {
        let Some(folder) = self.folder(id) else {
            return Ok(None);
        };
        let id = id.to_owned();
        tokio::task::spawn_blocking(move || {
            conversation_header(&folder, &id)
                .map(|header| header.map(|header| activity::fill(&folder, header).0))
        })
        .await?
    }

    pub async fn side_ids(&self, session: &str) -> io::Result<std::collections::BTreeSet<String>> {
        Ok(self.headers().await?.iter()
            .filter(|header| header.parent().is_none_or(str::is_empty) && header.side_of() == Some(session))
            .map(|header| header.id().to_owned()).collect())
    }

    /// Recheck the same saved fields whether the agent service is up or down.
    pub async fn as_seen(&self, id: &str, seen: &kuvo_protocol::session_menu::Read, turn: Option<String>) -> io::Result<bool> {
        let Some(header) = self.read(id).await? else { return Ok(false) };
        let fields = header.shared_fields();
        let used = fields.get("time").and_then(|t| t["activity"].as_u64().or_else(|| t["updated"].as_u64()));
        Ok(header.created() == seen.created
            && fields.get("title").and_then(Value::as_str).unwrap_or_default() == seen.title
            && (turn.is_some() || used.unwrap_or_default() == seen.used)
            && self.menu_work(id, turn).await? == seen.work)
    }

    /// The headers, in order of their ids, as the folder has them now.
    pub async fn headers(&self) -> io::Result<Vec<SessionHeader>> {
        Ok(std::sync::Arc::unwrap_or_clone(self.listed_headers(true).await?))
    }

    /// The headers, in order of their ids, shared: the same listing for as long as none of them
    /// changed, came or went. What changes shows once the folder's watch tells of it, or this
    /// store wrote it (#5263).
    pub async fn listing(&self) -> io::Result<std::sync::Arc<Vec<SessionHeader>>> {
        self.listed_headers(false).await
    }

    /// The headers, all of them: an error where one can't be read, which the others leave out. For
    /// whoever would take one that's missing for deleted.
    pub async fn every_header(&self) -> io::Result<Vec<SessionHeader>> {
        let headers = self.with_ids(|store, ids| store.listed.all(&store.root, ids)).await?;
        Ok(std::sync::Arc::unwrap_or_clone(headers))
    }

    async fn listed_headers(&self, whole: bool) -> io::Result<std::sync::Arc<Vec<SessionHeader>>> {
        self.with_ids(move |store, ids| store.listed.headers(&store.root, ids, whole)).await
    }

    async fn with_ids(
        &self,
        read: impl FnOnce(&Self, &dyn Fn() -> io::Result<Vec<String>>) -> io::Result<std::sync::Arc<Vec<SessionHeader>>> + Send + 'static,
    ) -> io::Result<std::sync::Arc<Vec<SessionHeader>>> {
        self.listed.follow(&self.root).await;
        let store = self.clone();
        tokio::task::spawn_blocking(move || {
            // (The folder's conversations, read only when every one is looked at again.)
            let ids = || {
                let entries = match fs::read_dir(&store.root) {
                    Ok(entries) => entries,
                    Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
                    Err(error) => return Err(error),
                };
                let mut ids = Vec::new();
                for entry in entries {
                    if let Ok(id) = entry?.file_name().into_string()
                        && valid_id(&id)
                    {
                        ids.push(id);
                    }
                }
                Ok(ids)
            };
            read(&store, &ids)
        })
        .await?
    }

    /// An exhaustive, uncached inventory for deleting attachment files. Unlike a display
    /// listing, one unreadable conversation must stop the sweep rather than disappear.
    /// Each comes with its transcript's stamp ([`transcript_stamp`]).
    pub async fn retention_stamps(&self) -> io::Result<BTreeMap<String, Option<String>>> {
        let root = self.root.clone();
        tokio::task::spawn_blocking(move || {
            let entries = match fs::read_dir(&root) {
                Ok(entries) => entries,
                Err(error) if error.kind() == ErrorKind::NotFound => return Ok(BTreeMap::new()),
                Err(error) => return Err(error),
            };
            let mut stamps = BTreeMap::new();
            for entry in entries {
                let entry = entry?;
                if let Ok(id) = entry.file_name().into_string()
                    && valid_id(&id)
                {
                    read_header(&entry.path(), &id)?.ok_or_else(|| {
                        io::Error::new(ErrorKind::InvalidData, format!("Missing conversation header: {id}"))
                    })?;
                    let stamp = transcript_stamp(&entry.path())?;
                    stamps.insert(id, stamp);
                }
            }
            Ok(stamps)
        })
        .await?
    }

    /// Read every saved message without adopting or fixing the transcript during the sweep.
    pub async fn retention_transcript(&self, id: &str) -> io::Result<Option<Vec<Value>>> {
        let Some(folder) = self.folder(id) else {
            return Ok(None);
        };
        let id = id.to_owned();
        tokio::task::spawn_blocking(move || {
            if read_header(&folder, &id)?.is_none() {
                return Ok(None);
            }
            let db = folder.join(TRANSCRIPT);
            let messages = if db.try_exists()? {
                let db = sqlite::open_agent_index(&db, Duration::from_secs(1))
                    .map_err(io::Error::other)?;
                let mut kept = RetentionRows::default();
                kept.read(&db, "SELECT body FROM message", [])?;
                kept.messages
            } else {
                let file = folder.join("messages.json");
                match fs::metadata(&file) {
                    Ok(metadata) if metadata.len() > MAX_RETENTION_BYTES as u64 => {
                        return Err(retention_limit());
                    }
                    Err(error) if error.kind() != ErrorKind::NotFound => return Err(error),
                    _ => {}
                }
                let messages = legacy_page(&folder, None, MAX_RETENTION_ROWS as u32, MessageOrder::OldestFirst)?;
                if messages.len() > MAX_RETENTION_ROWS {
                    return Err(retention_limit());
                }
                if messages.iter().any(|row| !row.is_object()) {
                    return Err(io::Error::new(ErrorKind::InvalidData, "Unreadable conversation message."));
                }
                messages
            };
            Ok(Some(messages))
        })
        .await?
    }

    /// Read every saved message in bounded batches during the sweep, without
    /// loading an arbitrarily large transcript into memory.
    pub async fn visit_retention_transcript(
        &self,
        id: &str,
        mut visit: impl FnMut(&[Value]) + Send + 'static,
    ) -> io::Result<Option<()>> {
        let Some(folder) = self.folder(id) else {
            return Ok(None);
        };
        let id = id.to_owned();
        tokio::task::spawn_blocking(move || {
            if read_header(&folder, &id)?.is_none() {
                return Ok(None);
            }
            let db = folder.join(TRANSCRIPT);
            if db.try_exists()? {
                let db = sqlite::open_agent_index(&db, Duration::from_secs(1))
                    .map_err(io::Error::other)?;
                visit_retention_rows(&db, "SELECT body FROM message", [], &mut visit)?;
                // (An array still beside it is what a release before the database would read.)
                if let Some(array) = files::read(&folder.join("messages.json"))? {
                    visit(&[Value::String(String::from_utf8_lossy(&array).into_owned())]);
                }
            } else {
                visit_legacy_retention(&folder, &mut visit)?;
            }
            Ok(Some(()))
        })
        .await?
    }

    /// What a turn of `provider`'s agent opens the conversation with: its
    /// own slot of the saved state, beside the inbox and the other agents'.
    /// Older automatic selections used the last actual maker.
    pub async fn holding_model(
        &self,
        id: &str,
        selected: Option<&Value>,
    ) -> io::Result<Option<Value>> {
        if !selected.is_some_and(|model| model["providerID"] == "auto") {
            return Ok(selected.cloned());
        }
        let folder = self.folder(id).ok_or(ErrorKind::NotFound)?;
        tokio::task::spawn_blocking(move || last_assistant_model(&folder, None)).await?
    }

    pub(crate) async fn maker_model(
        &self,
        id: &str,
        provider: &str,
    ) -> io::Result<Option<crate::session::ModelRef>> {
        let folder = self.folder(id).ok_or(ErrorKind::NotFound)?;
        let provider = provider.to_owned();
        let id = id.to_owned();
        tokio::task::spawn_blocking(move || {
            let Some(header) = read_header(&folder, &id)? else {
                return Ok(None);
            };
            let model = last_assistant_model(&folder, Some(&provider))?.or_else(|| {
                header
                    .fields
                    .get("model")
                    .filter(|model| model["providerID"].as_str() == Some(&provider))
                    .cloned()
            });
            Ok(model.and_then(|model| serde_json::from_value(model).ok()))
        })
        .await?
    }

    /// Read a saved agent slot without preparing or resuming its conversation.
    pub async fn saved_state(&self, id: &str, provider: &str) -> io::Result<Option<VendorState>> {
        let Some(folder) = self.folder(id) else { return Ok(None) };
        let id = id.to_owned();
        let provider = crate::accounts::Provider::slot(provider);
        tokio::task::spawn_blocking(move || {
            let Some(header) = read_header(&folder, &id)? else { return Ok(None) };
            let agent = read_agent(&folder)?;
            Ok(Some(slot_state(&folder, &header, &agent, &provider)?))
        }).await?
    }

    pub async fn context(&self, id: &str, provider: &str) -> io::Result<Option<SessionContext>> {
        self.prepare(id).await;
        let Some(folder) = self.folder(id) else {
            return Ok(None);
        };
        let id = id.to_owned();
        let provider = crate::accounts::Provider::slot(provider);
        let background = self.background.clone();
        let person_waits = self.person_waits.clone();
        let own_turns = self.own_turns.clone();
        let completion_inbox = Some(self.clone());
        tokio::task::spawn_blocking(move || {
            let Some(header) = read_header(&folder, &id)? else {
                return Ok(None);
            };
            let directory = header.directory().ok_or_else(|| {
                io::Error::new(
                    ErrorKind::InvalidData,
                    format!("The saved session {id} has no working directory."),
                )
            })?;
            let mut agent = read_agent(&folder)?;
            if !agent.contains_key("threads") && !legacy_state(&agent).is_empty() {
                // Migrate before the new message is recorded: the old agent has seen the
                // whole conversation as it stood, not the message about to be sent.
                let lock = folder.with_file_name(format!(".{id}.lock"));
                let _guard = lock_conversation(&lock, &folder)?;
                let Some(header) = read_header(&folder, &id)? else {
                    return Ok(None);
                };
                agent = read_agent(&folder)?;
                if !agent.contains_key("threads") {
                    slots(&folder, &header, &mut agent)?;
                    files::write_atomic(&folder.join("agent.json"), &serde_json::to_vec(&agent)?)?;
                }
            }
            let state = slot_state(&folder, &header, &agent, &provider)?;
            Ok(Some(SessionContext {
                session_id: id,
                directory: PathBuf::from(directory),
                state,
                background,
                person_waits,
                own_turns,
                completion_inbox,
            }))
        })
        .await?
    }

    pub async fn message_page(
        &self,
        id: &str,
        after: Option<String>,
        limit: u32,
        order: MessageOrder,
    ) -> io::Result<Option<MessagePage>> {
        self.read_messages(id, MessagesToRead::Page { after, limit, order }).await
    }

    /// One row by its own ID, with the same edit checks and projection as a page.
    pub async fn message(&self, id: &str, message: &str) -> io::Result<Option<Value>> {
        Ok(self.read_messages(id, MessagesToRead::One(message.to_owned())).await?
            .and_then(|mut page| page.messages.pop()))
    }

    async fn read_messages(&self, id: &str, which: MessagesToRead) -> io::Result<Option<MessagePage>> {
        if self.edit_pending(id) {
            return Err(io::Error::new(
                ErrorKind::WouldBlock,
                "A message edit is being settled.",
            ));
        }
        self.prepare(id).await;
        let Some(folder) = self.folder(id) else {
            return Ok(None);
        };
        let id = id.to_owned();
        let attachments = self.attachments();
        let lock = self.root.join(format!(".{id}.lock"));
        tokio::task::spawn_blocking(move || {
            if conversation_header(&folder, &id)?.is_none() {
                return Ok(None);
            }
            let db = folder.join(TRANSCRIPT);
            if !db.try_exists()? && folder.join("messages.json").try_exists()? {
                // COMPAT(2027-03-11): A transcript kept as one array (an older release's) is taken into the database
                // as it's first read, once: every page after reads only its own rows, not the
                // whole array again. (The array goes once that's checked: `arrays`.) Where it can't
                // be now (another read or write taking it in, a full disk), it's read as before.
                // Goes when supported upgrades, restores and rollbacks no longer need the old records.
                match adopt_legacy(&folder, &id, &lock, attachments.as_deref()) {
                    Ok(true) => {}
                    Ok(false) => return Ok(None),
                    Err(error) => {
                        eprintln!("Kuvo could not take in the saved transcript of {id}: {error}")
                    }
                }
            }
            let (messages, limit) = match which {
                MessagesToRead::One(row) => (read_row(&folder, &row)?.into_iter().collect(), 1),
                MessagesToRead::Page { after, limit, order } => {
                    let rows = if db.try_exists()? {
                        query_messages(&db, after.as_deref(), limit, order)?
                    } else {
                        legacy_page(&folder, after.as_deref(), limit, order)?
                    };
                    (rows, limit)
                }
            };
            let mut page = MessagePage {
                messages,
                more: false,
            };
            page.more = page.messages.len() > limit as usize;
            page.messages.truncate(limit as usize);
            for message in &mut page.messages {
                close_ended_thinking(message);
                crate::codex::read_kept_reply(message);
            }
            if edit_resend::pending(&folder) {
                return Err(io::Error::new(
                    ErrorKind::WouldBlock,
                    "A message edit is being settled.",
                ));
            }
            Ok(Some(page))
        })
        .await?
    }

    /// The conversation's messages as `message_page` reads them, oldest first and one at a time: a
    /// long one is never in memory whole, and one kept as an older release's array stays that.
    /// `quiet`: on a thread that yields to other work. None: there's no such conversation.
    pub async fn visit_messages(
        &self,
        id: &str,
        quiet: bool,
        mut visit: impl FnMut(Value) + Send + 'static,
    ) -> io::Result<Option<()>> {
        let settling = || io::Error::new(ErrorKind::WouldBlock, "A message edit is being settled.");
        if self.edit_pending(id) {
            return Err(settling());
        }
        self.prepare(id).await;
        let Some(folder) = self.folder(id) else {
            return Ok(None);
        };
        let id = id.to_owned();
        let read = move || {
            if conversation_header(&folder, &id)?.is_none() {
                return Ok(None);
            }
            let mut each = |mut message: Value| {
                close_ended_thinking(&mut message);
                crate::codex::read_kept_reply(&mut message);
                visit(message);
            };
            let db = folder.join(TRANSCRIPT);
            if db.try_exists()? {
                let db = sqlite::open_agent_index(&db, Duration::from_secs(1)).map_err(io::Error::other)?;
                let mut rows = db.prepare("SELECT body FROM message ORDER BY position").map_err(io::Error::other)?;
                let mut rows = rows.query([]).map_err(io::Error::other)?;
                while let Some(row) = rows.next().map_err(io::Error::other)? {
                    let body = row.get_ref(0).map_err(io::Error::other)?;
                    each(serde_json::from_str(body.as_str().map_err(io::Error::other)?)?);
                }
            } else {
                visit_legacy_retention(&folder, &mut |rows: &[Value]| rows.iter().cloned().for_each(&mut each))?;
            }
            if edit_resend::pending(&folder) {
                return Err(settling());
            }
            Ok(Some(()))
        };
        kuvo_os::threads::off_runtime(quiet, read).await?
    }

    /// Save `provider`'s vendor state into its slot only while the session
    /// still exists. A late native frame after deletion must never recreate
    /// its previous session folder. The inbox and other agents' slots stay.
    pub async fn save_state(
        &self,
        id: &str,
        provider: &str,
        state: VendorState,
    ) -> io::Result<bool> {
        self.save_vendor_state(id, provider, state, VendorSave::Continued)
            .await
    }

    /// Import a native conversation together with its transcript: the native
    /// agent already knows every imported message.
    pub(crate) async fn save_imported_state(
        &self,
        id: &str,
        provider: &str,
        state: VendorState,
    ) -> io::Result<bool> {
        self.save_vendor_state(id, provider, state, VendorSave::Imported)
            .await
    }

    pub(crate) async fn save_fresh_state(
        &self,
        id: &str,
        provider: &str,
        state: VendorState,
    ) -> io::Result<bool> {
        self.save_vendor_state(id, provider, state, VendorSave::Fresh)
            .await
    }

    async fn save_vendor_state(
        &self,
        id: &str,
        provider: &str,
        state: VendorState,
        kind: VendorSave,
    ) -> io::Result<bool> {
        let session = id.to_owned();
        let provider = crate::accounts::Provider::slot(provider);
        // An older box can be selected again until this update is confirmed.
        let store_children = subagents::has_children(&state)
            && !self.home().as_deref().is_some_and(kuvo_store::kuvo_updates::on_trial);
        let place = self.undo_place(id);
        self.mutate_existing(id, move |folder| {
            let header = read_header(folder, &session)?.ok_or(ErrorKind::NotFound)?;
            // (First: its new conversation never has the places of the one before.)
            if kind == VendorSave::Fresh || kind == VendorSave::Imported {
                place.forget_agent(folder, &provider)?;
            }
            // Opening a transcript can take older Undo notes out of agent.json.
            // Do that before reading the slot to be saved.
            let mut db = if store_children { place.opened(folder)? } else { None };
            let mut agent = read_agent(folder)?;
            slots(folder, &header, &mut agent)?;
            let before = native_earlier::held(&agent);
            let threads = slots(folder, &header, &mut agent)?;
            let slot = threads
                .entry(provider)
                .or_insert_with(|| Value::Object(Map::new()));
            let slot = slot.as_object_mut().ok_or_else(|| {
                io::Error::new(ErrorKind::InvalidData, "The saved agent slot is not an object.")
            })?;
            let mut state = state;
            let changed = subagents::save(db.as_mut(), slot, &mut state, kind == VendorSave::Continued)?;
            slot.insert("state".into(), Value::Object(state));
            if kind == VendorSave::Fresh || kind == VendorSave::Imported {
                slot.remove("seen");
                slot.remove("seenSteers");
            }
            if kind == VendorSave::Imported
                && let Some(last) = last_message_id(folder)?
            {
                slot.insert("seen".into(), last.into());
            }
            native_earlier::keep(&mut agent, before);
            files::write_atomic_confirmed(&folder.join("agent.json"), &serde_json::to_vec(&agent)?)?;
            if changed {
                subagents::retire(folder, &agent)?;
            }
            Ok(())
        })
        .await
    }

    /// Kuvo's instructions for the conversation (its worktree, the
    /// computer it moved to, its project's folders), as its agent is told
    /// them: each entry in order, a paragraph apart. For a bot's, with its own skills as they are
    /// in its folder now.
    pub async fn instructions(&self, id: &str, home: &Path) -> io::Result<String> {
        let Some(folder) = self.folder(id) else {
            return Ok(String::new());
        };
        let (id, home) = (id.to_owned(), home.to_owned());
        tokio::task::spawn_blocking(move || {
            let entries = instruction_entries(&folder, &id)?;
            let agent = read_agent(&folder)?;
            let skills = read_header(&folder, &id)?
                .and_then(|header| crate::bot_memory::bot_folder(&home, &id, &header.fields))
                .and_then(|bot| crate::bot_skills::told(&home, &bot));
            // (Then its bot's memory, as the conversation was given it.)
            Ok(entries
                .values()
                .filter_map(Value::as_str)
                .chain(skills.as_deref())
                .chain(crate::bot_memory::told(&agent))
                .filter(|text| !text.is_empty())
                .collect::<Vec<_>>()
                .join("\n\n"))
        })
        .await?
    }

    /// As a turn of a bot's conversation starts: what it's given of its memory brought up to date
    /// (`crate::bot_memory::at_start`). `None` for a conversation that isn't a bot's; else what's
    /// to be said ahead of its message.
    pub(crate) async fn memory_at_start(
        &self,
        id: &str,
        home: &Path,
        agent_kind: &str,
        prompt: bool,
    ) -> io::Result<Option<Option<String>>> {
        let (home, session, kind) = (home.to_owned(), id.to_owned(), agent_kind.to_owned());
        let done = self
            .mutate_existing_with(id, move |folder| {
                let Some(header) = read_header(folder, &session)? else {
                    return Ok(None);
                };
                let Some(bot) = crate::bot_memory::bot_folder(&home, &session, &header.fields)
                else {
                    return Ok(None);
                };
                let Some(words) = crate::bot_memory::Words::read(&home) else {
                    return Ok(None);
                };
                let place = crate::bot_memory::place(&home);
                let mut agent = read_agent(folder)?;
                let start = crate::bot_memory::Start {
                    folder: &bot,
                    agent: &kind,
                    place: &place,
                    prompt,
                    now: kuvo_store::now_ms_u64(),
                };
                let (changed, note) = crate::bot_memory::at_start(&mut agent, &words, &start);
                if changed {
                    files::write_atomic(&folder.join("agent.json"), &serde_json::to_vec(&agent)?)?;
                }
                Ok(Some(note))
            })
            .await?;
        Ok(done.flatten())
    }

    /// As a turn of a bot's conversation ends (`crate::bot_memory::at_end`), `failed` or not, and
    /// `done` or not (one the user stopped is neither).
    pub(crate) async fn memory_at_end(&self, id: &str, home: &Path, failed: bool, done: bool) -> io::Result<()> {
        let (home, session) = (home.to_owned(), id.to_owned());
        self.mutate_existing(id, move |folder| {
            let Some(header) = read_header(folder, &session)? else {
                return Ok(());
            };
            let Some(bot) = crate::bot_memory::bot_folder(&home, &session, &header.fields) else {
                return Ok(());
            };
            let mut agent = read_agent(folder)?;
            let named = |since| memory_named_since(folder, since);
            if crate::bot_memory::at_end(&mut agent, &bot, failed, done, &named)? {
                files::write_atomic(&folder.join("agent.json"), &serde_json::to_vec(&agent)?)?;
            }
            Ok(())
        })
        .await
        .map(|_| ())
    }

    /// Kuvo's instructions for the conversation (`kuvoInstructions`); none for one not here.
    pub async fn kuvo_instructions(&self, id: &str) -> io::Result<Option<Map<String, Value>>> {
        let session = id.to_owned();
        self.mutate_existing_with(id, move |folder| instruction_entries(folder, &session)).await
    }

    /// One of Kuvo's instructions for the conversation (`kuvoInstructions`), set or taken
    /// away (`None`). False for one not here.
    pub async fn set_instruction(
        &self,
        id: &str,
        key: &str,
        text: Option<String>,
    ) -> io::Result<bool> {
        let key = key.to_owned();
        self.mutate_existing(id, move |folder| {
            let mut agent = read_agent(folder)?;
            let entries = agent
                .entry("kuvoInstructions")
                .or_insert_with(|| Value::Object(Map::new()));
            let entries = entries.as_object_mut().ok_or_else(|| {
                io::Error::new(ErrorKind::InvalidData, "The saved instructions are not an object.")
            })?;
            match text {
                Some(text) => entries.insert(key, Value::String(text)),
                None => entries.remove(&key),
            };
            files::write_atomic(&folder.join("agent.json"), &serde_json::to_vec(&agent)?)
        })
        .await
    }

    pub fn message_changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.messages.subscribe()
    }

    /// Another number after each change to the conversation's earlier steps (`rewrites`), for what's
    /// counted from its transcript: good while this is what it was before the rows were read. `None` while a
    /// change is being saved.
    pub fn rewrites(&self, id: &str) -> Option<u64> {
        rewrites::now(&self.folder(id)?)
    }

    pub async fn write_messages(&self, id: &str, rows: Vec<Value>) -> io::Result<bool> {
        self.write_messages_waiting(id, rows, WRITE_BUSY).await
    }

    /// `write_messages`, waiting at most `busy` for a database another holds: refused then as
    /// held (`database_held`).
    pub(crate) async fn write_messages_waiting(
        &self,
        id: &str,
        rows: Vec<Value>,
        busy: Duration,
    ) -> io::Result<bool> {
        self.prepare(id).await;
        self.write_rows_with_checkpoint(id, rows, None, busy, Vec::new()).await
    }

    /// Intermediate rows share their WAL checkpoint. Only the timer saving unfinished
    /// text may defer a flush until the next FULL commit.
    /// It waits at most `busy` for a database another holds, as `write_messages_waiting`.
    pub(crate) async fn write_turn_progress(
        &self,
        id: &str,
        rows: Vec<Value>,
        batch: &sqlite::WalBatch,
        busy: Duration,
        skipped_notices: &[String],
    ) -> io::Result<bool> {
        self.prepare(id).await;
        let written = self.write_rows_with_checkpoint(id, rows, Some(batch.clone()), busy, skipped_notices.to_vec()).await;
        if !matches!(written, Ok(true)) {
            batch.finish();
        }
        written
    }

    /// `write_messages`, as a repair writes them: without repairing first.
    pub(crate) async fn write_rows(&self, id: &str, rows: Vec<Value>) -> io::Result<bool> {
        self.write_rows_with_checkpoint(id, rows, None, WRITE_BUSY, Vec::new()).await
    }

    async fn write_rows_with_checkpoint(
        &self,
        id: &str,
        mut rows: Vec<Value>,
        progress: Option<sqlite::WalBatch>,
        busy: Duration,
        skipped_notices: Vec<String>,
    ) -> io::Result<bool> {
        let attachments = self.attachments();
        let session = id.to_owned();
        let written = self.mutate_existing_with_access(id, false, move |folder, header| {
            if let Some(attachments) = &attachments {
                for row in &mut rows {
                    pictures::retain(attachments, &session, row);
                }
            }
            // A summary written: a bot's conversation is given its memory again next turn.
            let summary = rows
                .iter()
                .rev()
                .find(|row| row["type"] == "compaction" && row["status"] == "completed")
                .and_then(|row| row["id"].as_str())
                .map(str::to_owned);
            if let Some(summary) = summary {
                let mut agent = read_agent(folder)?;
                if crate::bot_memory::summarised(&mut agent, &summary) {
                    files::write_atomic(&folder.join("agent.json"), &serde_json::to_vec(&agent)?)?;
                }
            }
            let ends = rows.iter().filter(|row| row["type"] == "idle").cloned().collect::<Vec<_>>();
            write_messages_waiting(
                folder,
                rows,
                attachments.as_deref().map(|path| (path, session.as_str())),
                progress.as_ref(),
                busy,
                &skipped_notices,
            )?;
            replied::note(folder, header, &ends)
        })
        .await?;
        let written = written.is_some();
        if written && self.messages.receiver_count() > 0 {
            self.messages.send_modify(|revision| *revision = revision.wrapping_add(1));
        }
        Ok(written)
    }

    /// Where a box keeps attachments (`<home>/attachments`), for a store in the box's own
    /// `agents/sessions`.
    fn attachments(&self) -> Option<PathBuf> {
        Some(self.home()?.join("attachments"))
    }

    /// The box's home, for a store in its own `agents/sessions`.
    pub(crate) fn home(&self) -> Option<PathBuf> {
        let agents = self.root.parent()?;
        (self.root.file_name()? == "sessions" && agents.file_name()? == "agents")
            .then(|| agents.parent().map(Path::to_path_buf))
            .flatten()
    }

    /// A retry must seal the removal even if the session directory is already absent.
    pub async fn confirm_absent(&self, id: &str) -> io::Result<bool> {
        let folder = self.folder(id).ok_or(ErrorKind::InvalidInput)?;
        tokio::task::spawn_blocking(move || match std::fs::symlink_metadata(&folder) {
            Ok(_) => Ok(false),
            Err(error) if error.kind() == ErrorKind::NotFound => {
                kuvo_store::files::seal_state(&folder)?;
                Ok(true)
            }
            Err(error) => Err(error),
        }).await?
    }

    pub async fn delete(&self, id: &str) -> io::Result<bool> {
        self.delete_with_native(id, async {}).await
    }

    /// Serialize explicit deletions across the store, including a maker's
    /// native API. Otherwise two conversations sharing a native ID could both
    /// see the other's reference and leave the transcript behind.
    pub async fn delete_with_native(
        &self,
        id: &str,
        native: impl std::future::Future<Output = ()> + Send,
    ) -> io::Result<bool> {
        self.delete_retired(id, false, native).await
    }

    // Only the conversation actor can end a failed recovery. It has
    // fenced off live edits and retired the conversation before this call.
    pub(crate) async fn delete_retired(
        &self,
        id: &str,
        recovering: bool,
        native: impl std::future::Future<Output = ()> + Send,
    ) -> io::Result<bool> {
        let Some(folder) = self.folder(id) else { return Ok(false) };
        if !native_delete::folder_is_plain(&self.root, &folder)? {
            return Ok(false);
        }
        let _deleting = self.native_delete_lock().await?;
        if !native_delete::folder_is_plain(&self.root, &folder)? {
            return Ok(false);
        }
        if !recovering && self.edit_pending(id) {
            return Err(io::Error::new(ErrorKind::WouldBlock, "A message edit is being settled."));
        }
        let (check, session) = (folder.clone(), id.to_owned());
        if tokio::task::spawn_blocking(move || native_delete::readable(&check, &session)).await? {
            native.await;
            self.release_opencode_ownership(id, false).await?;
        }
        let (root, lines) = (self.root.clone(), self.kept_lines.clone());
        let id_owned = id.to_owned();
        let outputs = self.home().and_then(|home| crate::saved_outputs::folder(&crate::saved_outputs::root(&home), id));
        // Recheck the header under the same writer and edit fences as any other change.
        let listed = self.listed.clone();
        let lock = root.join(format!(".{id}.lock"));
        let deleted = tokio::task::spawn_blocking(move || -> io::Result<bool> {
            let _deleting = _deleting;
            let _guard = lock_conversation(&lock, &folder)?;
            if !native_delete::folder_is_plain(&root, &folder)? { return Ok(false); }
            if !can_retire(&folder, &id_owned)? {
                return Ok(false);
            }
            if !recovering && edit_resend::pending(&folder) {
                return Err(io::Error::new(ErrorKind::WouldBlock, "A message edit is being settled."));
            }
            let pending = native_delete::prepare(&root, &folder, &id_owned)?;
            // (What its commands printed: what can't go now goes after its week.)
            if let Some(outputs) = outputs {
                let _ = std::fs::remove_dir_all(outputs);
            }
            let _rewriting = rewrites::begin(&folder);
            lines.forget(&id_owned)?;
            let result = native_delete::retire(&root, &folder, pending);
            listed.written(&id_owned);
            result.map(|()| true)
        }).await??;
        if deleted {
            self.selection_changed(id);
        }
        if deleted && let Some(home) = self.home() {
            crate::cursor::folders::let_go(home, id.to_owned());
        }
        Ok(deleted)
    }

    /// The store's lock on explicit deletions, waited for up to two minutes as before. This
    /// process's deletes wait their turn first, so only the turn's one thread waits on the file
    /// lock, on a thread of its own rather than the capped blocking pool. The thread keeps the
    /// turn if its waiting task is dropped.
    async fn native_delete_lock(&self) -> io::Result<(OwnedLock, tokio::sync::OwnedSemaphorePermit)> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(120);
        let turn = tokio::time::timeout_at(deadline, self.deleting.clone().acquire_owned())
            .await
            .map_err(|_| io::Error::from(ErrorKind::WouldBlock))?
            .map_err(io::Error::other)?;
        let lock = self.root.join(".native-delete.lock");
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        kuvo_os::threads::own_thread("kuvo-native-delete", move || {
            OwnedLock::acquire(&lock, left).map(|lock| (lock, turn))
        })
        .await?
    }

    /// Read native OpenCode ownership from saved agent records for read-only
    /// consumers (usage, backup). Never infer ownership from terminal DB rows.
    pub fn native_opencode_ids_from_disk(home: &Path, native: &kuvo_store::home::NativeOpenCode) -> io::Result<std::collections::BTreeSet<String>> {
        let root = home.join("agents/sessions");
        let mut ids = native.sessions.clone();
        match std::fs::read_dir(&root) {
            Ok(entries) => for entry in entries {
                let entry = entry?;
                let name = entry.file_name();
                let Some(id) = name.to_str().filter(|id| id.starts_with("ses_")) else { continue; };
                let folder = entry.path();
                if !entry.file_type()?.is_dir() || !native_delete::folder_is_plain(&root, &folder)? {
                    continue;
                }
                let Some(header) = read_header(&folder, id)? else { continue; };
                let metadata = header.shared_fields().get("metadata").unwrap_or(&Value::Null);
                if metadata["kuvoSubagent"] == true
                    && metadata["kuvoAgent"].as_str().is_some_and(|agent| agent.eq_ignore_ascii_case("opencode"))
                    && header.parent().is_some()
                {
                    ids.insert(id.to_owned());
                }
                let state = slot_state(&folder, &header, &read_agent(&folder)?, crate::accounts::AgentKind::OpenCode.provider())?;
                if let Some(id) = state.get("opencodeSession").or_else(|| state.get("acpSession")).and_then(Value::as_str) {
                    ids.insert(id.to_owned());
                }
            },
            Err(error) if error.kind() == ErrorKind::NotFound => {},
            Err(error) => return Err(error),
        }
        ids.retain(|id| !native.removed.contains(id));
        Ok(ids)
    }

    async fn release_opencode_ownership(&self, id: &str, moved: bool) -> io::Result<()> {
        // In the shared native database the user's terminal keeps its rows.
        // Seal our ownership removal even for a saved subagent without a slot.
        if let Some(home) = self.root.ends_with("agents/sessions")
            .then(|| self.root.parent().and_then(Path::parent)).flatten()
            && let Some(header) = self.read(id).await?
        {
            let provider = crate::accounts::AgentKind::OpenCode.provider();
            let state = self.saved_state(id, provider).await?.unwrap_or_default();
            let metadata = header.shared_fields().get("metadata").unwrap_or(&Value::Null);
            let known = state.get("opencodeSession").or_else(|| state.get("acpSession")).and_then(Value::as_str)
                .or_else(|| (metadata["kuvoAgent"].as_str().is_some_and(|agent| agent.eq_ignore_ascii_case("opencode"))).then_some(id));
            if let Some(native) = known
                // A Mac import can be opened and retired before the first live
                // turn. Its source row will also be in the eventual journal.
                && (kuvo_store::home::read_native_opencode(home)?.is_some()
                    || (state.get("acpSession").and_then(Value::as_str) == Some(native)
                        && kuvo_store::home::legacy_opencode_database(home).is_file()))
                && !self.native_id_is_shared(id, crate::accounts::AgentKind::OpenCode, native).await?
            {
                if moved {
                    kuvo_store::home::forget_moved_native_opencode_session(home, native)?;
                } else {
                    kuvo_store::home::forget_native_opencode_session(home, native)?;
                }
            }
            // Those it had before are let go only with the conversation's own deletion (a move
            // leaves them as they are), and never keep it from being deleted.
            if !moved && let Err(error) = self.release_earlier_opencode(home, id).await {
                eprintln!("Could not let go of earlier OpenCode conversations of {id}: {error}");
            }
        }
        Ok(())
    }

    async fn release_earlier_opencode(&self, home: &Path, id: &str) -> io::Result<()> {
        if kuvo_store::home::read_native_opencode(home)?.is_none() {
            return Ok(());
        }
        for native in self.earlier_opencode(id).await? {
            kuvo_store::home::forget_native_opencode_session(home, &native)?;
        }
        Ok(())
    }

    /// A moved conversation keeps its native files until the move's rollback window expires.
    pub async fn retire_moved(&self, id: &str) -> io::Result<bool> {
        let Some(folder) = self.folder(id) else { return Ok(false) };
        if !native_delete::folder_is_plain(&self.root, &folder)? {
            return Ok(false);
        }
        // The last owner may be retiring on another move or explicit delete.
        // Keep the shared-reference check and portable retirement in one lock.
        let _deleting = self.native_delete_lock().await?;
        if !native_delete::folder_is_plain(&self.root, &folder)? {
            return Ok(false);
        }
        if self.edit_pending(id) {
            return Err(io::Error::new(ErrorKind::WouldBlock, "A message edit is being settled."));
        }
        self.release_opencode_ownership(id, true).await?;
        let (session, lines) = (id.to_owned(), self.kept_lines.clone());
        self.mutate_existing(id, move |folder| {
            let _rewriting = rewrites::begin(folder);
            lines.forget(&session)?;
            sqlite::retire_agent_session(folder)
        }).await
    }

    async fn mutate_existing(
        &self,
        id: &str,
        change: impl FnOnce(&Path) -> io::Result<()> + Send + 'static,
    ) -> io::Result<bool> {
        Ok(self.mutate_existing_with(id, change).await?.is_some())
    }

    async fn mutate_existing_with<T: Send + 'static>(
        &self,
        id: &str,
        change: impl FnOnce(&Path) -> io::Result<T> + Send + 'static,
    ) -> io::Result<Option<T>> {
        self.mutate_existing_with_access(id, false, move |folder, _| change(folder)).await
    }

    /// Only the edit transaction and its recovery can write while its journal exists.
    async fn mutate_during_edit(
        &self,
        id: &str,
        change: impl FnOnce(&Path) -> io::Result<()> + Send + 'static,
    ) -> io::Result<bool> {
        Ok(self
            .mutate_existing_with_access(id, true, move |folder, _| change(folder))
            .await?
            .is_some())
    }

    async fn mutate_existing_with_access<T: Send + 'static>(
        &self,
        id: &str,
        editing: bool,
        change: impl FnOnce(&Path, SessionHeader) -> io::Result<T> + Send + 'static,
    ) -> io::Result<Option<T>> {
        let Some(folder) = self.folder(id) else {
            return Ok(None);
        };
        let lock = self.root.join(format!(".{id}.lock"));
        let id = id.to_owned();
        let listed = self.listed.clone();
        tokio::task::spawn_blocking(move || {
            let _guard = lock_conversation(&lock, &folder)?;
            if editing {
                sqlite::close_progress(&folder);
            }
            let Some(header) = read_header(&folder, &id)? else {
                return Ok(None);
            };
            if !editing && edit_resend::pending(&folder) {
                return Err(io::Error::new(
                    ErrorKind::WouldBlock,
                    "A message edit is being settled.",
                ));
            }
            let changed = change(&folder, header).map(Some);
            listed.written(&id);
            changed
        })
        .await?
    }

    pub(crate) fn folder(&self, id: &str) -> Option<PathBuf> {
        valid_id(id).then(|| self.root.join(id))
    }

    /// Whether another writer holds the conversation now (its lock taken): a change to it would
    /// wait. Only looked at, never taken: a lock its owner left behind reads as held, and is taken
    /// back by `until_free`. (One taken just after is waited for, as any change waits.)
    pub(crate) async fn busy(&self, id: &str) -> bool {
        if !valid_id(id) {
            return false;
        }
        let lock = self.root.join(format!(".{id}.lock"));
        // (On Windows a lock its owner is removing refuses to be looked at: held, as one is.)
        !matches!(tokio::fs::symlink_metadata(&lock).await, Err(error) if error.kind() == ErrorKind::NotFound)
    }

    /// Once no other writer holds the conversation: true. False once one has kept it 30 seconds
    /// (beyond a move into its database, waited for as every change waits for it), or it can't be
    /// looked at (a moment on, so a caller doesn't ask again at once).
    pub(crate) async fn until_free(&self, id: &str) -> bool {
        let Some(folder) = self.folder(id) else {
            return true;
        };
        let lock = self.root.join(format!(".{id}.lock"));
        // A thread of its own, not the capped blocking pool: it can wait 30 seconds and more, once
        // for each busy conversation.
        let taken = kuvo_os::threads::own_thread("kuvo-conversation-free", move || loop {
            let then = MOVING_IN.now(&folder);
            match OwnedLock::acquire(&lock, Duration::from_secs(30)) {
                Err(error) if error.kind() == ErrorKind::WouldBlock && MOVING_IN.waited_out(&folder, then) => {}
                Err(error) if error.kind() == ErrorKind::WouldBlock => return false,
                Err(_) => {
                    std::thread::sleep(Duration::from_secs(1));
                    return false;
                }
                Ok(_) => return true,
            }
        })
        .await;
        taken.unwrap_or(false)
    }
}

/// A moved chat's project-folder instructions are derived from its committed
/// header so no turn sees instructions for a destination that wasn't saved.
fn instruction_entries(folder: &Path, id: &str) -> io::Result<Map<String, Value>> {
    let agent = read_agent(folder)?;
    let mut entries = agent.get("kuvoInstructions").and_then(Value::as_object).cloned().unwrap_or_default();
    if let Some(header) = read_header(folder, id)?
        && let Some(directory) = header.directory()
        && let Some(note) = header.fields.get("metadata").and_then(|notes| notes.pointer("/kuvo/projectFoldersInstruction"))
        && note["directory"].as_str() == Some(directory)
        && let Some(folders) = note["folders"].as_array()
        && !folders.is_empty()
    {
        let name = |path: &str| Path::new(path).file_name()
            .map(|name| name.to_string_lossy().into_owned()).unwrap_or_else(|| path.to_owned());
        let listed = folders.iter().filter_map(Value::as_str)
            .map(|path| format!("- {}: {path}", name(path))).collect::<Vec<_>>().join("\n");
        entries.insert("kuvo.project-folders".into(), format!(
            "This project spans several folders. You work in its main folder, {} ({directory}). These folders belong to the project too, and you can read, search and change files in them the same way:\n{listed}\nWhen the user mentions one of these folders by name, they mean that folder.", name(directory)).into());
    }
    Ok(entries)
}

/// Where a conversation's header is.
pub(crate) fn header_file(home: &Path, id: &str) -> Option<PathBuf> {
    valid_id(id).then(|| home.join("agents/sessions").join(id).join("session.json"))
}

/// Read the portable conversation's own saved limit without opening its agent.
pub(crate) fn saved_header(home: &Path, id: &str) -> Option<Map<String, Value>> {
    if !valid_id(id) { return None; }
    read_header(&home.join("agents/sessions").join(id), id).ok().flatten()
        .map(SessionHeader::into_fields)
}

/// An explicit deletion can retire a folder with a broken JSON header.
/// A different ID, an unsupported format or an I/O failure must leave it alone.
fn can_retire(folder: &Path, id: &str) -> io::Result<bool> {
    let path = folder.join("session.json");
    if !native_delete::plain_file(&path) {
        return Ok(false);
    }
    let Some(bytes) = files::read(&path)? else { return Ok(false) };
    let Ok(value) = serde_json::from_slice(&bytes) else { return Ok(true) };
    let saved = FORMAT.decode(value).map_err(|error| io::Error::new(ErrorKind::InvalidData, error))?;
    Ok(saved.fields.get("id").and_then(Value::as_str) == Some(id))
}

fn read_header(folder: &Path, id: &str) -> io::Result<Option<SessionHeader>> {
    Ok(FORMAT
        .read(&folder.join("session.json"))
        .map_err(|error| io::Error::new(ErrorKind::InvalidData, error))?
        .filter(|saved| saved.fields.get("id").and_then(Value::as_str) == Some(id))
        .map(|saved| SessionHeader {
            id: id.to_owned(),
            fields: std::sync::Arc::new(saved.fields),
            listed_model: None,
        }))
}

// A reader can still have the address from a list made before the header was lost.
fn conversation_header(folder: &Path, id: &str) -> io::Result<Option<SessionHeader>> {
    let header = read_header(folder, id)?;
    if header.is_none() && has_files(folder) {
        return Err(io::Error::new(ErrorKind::InvalidData, "The session header is missing or belongs to another conversation."));
    }
    Ok(header)
}

/// Native conversation keys an agent kept at the top of `agent.json` before
/// each agent had its own slot.
const LEGACY: [&str; 7] = [
    "claudeSession",
    "claudeStarted",
    "codexThread",
    "acpSession",
    "acpInstructed",
    "cursorAgent",
    "cursorInstructed",
];

/// The bridge's per-conversation record of its agents (`agent.json`).
/// Only a missing record starts empty; an unreadable record must stay untouched.
pub fn read_agent(folder: &Path) -> io::Result<Map<String, Value>> {
    Ok(files::read_record(&folder.join("agent.json"), |bytes| {
        let mut agent = serde_json::from_slice(bytes).map_err(|error| io::Error::new(ErrorKind::InvalidData, error))?;
        validate_agent(&agent).map_err(|reason| io::Error::new(ErrorKind::InvalidData, reason))?;
        undo_rows::resolve_redo(folder, &mut agent)?;
        Ok(agent)
    })?.unwrap_or_default())
}

/// Read the shapes Kuvo owns without discarding future fields or the vendor's own keys.
/// Old records without slots (the native IDs at the top level) and records without an
/// inbox are valid. A present container of the wrong type, however, isn't an empty one.
fn validate_agent(agent: &Map<String, Value>) -> Result<(), String> {
    fn strings(value: &Value) -> bool {
        value
            .as_array()
            .is_some_and(|values| values.iter().all(Value::is_string))
    }
    if let Some(threads) = agent.get("threads") {
        let threads = threads.as_object().ok_or("threads must be an object")?;
        for (provider, slot) in threads {
            let slot = slot
                .as_object()
                .ok_or_else(|| format!("threads.{provider} must be an object"))?;
            if !slot.get("state").is_some_and(Value::is_object) {
                return Err(format!("threads.{provider}.state must be an object"));
            }
            if slot
                .get("seen")
                .is_some_and(|seen| !seen.is_string() && !seen.is_null())
            {
                return Err(format!("threads.{provider}.seen must be a message ID"));
            }
            if slot.get("seenSteers").is_some_and(|seen| !strings(seen)) {
                return Err(format!(
                    "threads.{provider}.seenSteers must be a list of message IDs"
                ));
            }
        }
    }
    if agent.get("missedPrompts").is_some_and(|ids| !strings(ids)) {
        return Err("missedPrompts must be a list of message IDs".into());
    }
    if let Some(saved) = agent.get("promptReceipts") {
        handover::receipts::validate(saved)?;
    }
    if let Some(inbox) = agent.get("inbox") {
        let inputs = inbox.as_array().ok_or("inbox must be an array")?;
        for (index, input) in inputs.iter().enumerate() {
            let _: crate::inbox::Input = serde::Deserialize::deserialize(input)
                .map_err(|error| format!("inbox[{index}]: {error}"))?;
        }
    }
    for field in ["cancelledPromptHandoffs", "kuvoInstructions"] {
        if agent.get(field).is_some_and(|value| {
            !value
                .as_object()
                .is_some_and(|entries| entries.values().all(Value::is_string))
        }) {
            return Err(format!("{field} must be an object of strings"));
        }
    }
    Ok(())
}

fn slot_state(
    folder: &Path,
    header: &SessionHeader,
    agent: &Map<String, Value>,
    provider: &str,
) -> io::Result<VendorState> {
    let state = |slot: Option<&Value>| {
        slot.and_then(|slot| slot.get("state"))
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default()
    };
    if let Some(threads) = agent.get("threads") {
        let slot = threads.get(provider);
        let mut state = state(slot);
        if let Some(rows) = slot.and_then(|slot| slot.get(subagents::ROWS)) {
            subagents::restore(folder, rows, &mut state)?;
        }
        return Ok(state);
    }
    let legacy = legacy_state(agent);
    if legacy.is_empty() || legacy_owner(folder, header)?.as_deref() != Some(provider) {
        return Ok(VendorState::new());
    }
    Ok(legacy)
}

/// The slots, made from the single agent's state of before if need be.
fn slots<'a>(
    folder: &Path,
    header: &SessionHeader,
    agent: &'a mut Map<String, Value>,
) -> io::Result<&'a mut Map<String, Value>> {
    if !agent.contains_key("threads") {
        let legacy = legacy_state(agent);
        let mut threads = Map::new();
        if !legacy.is_empty()
            && let Some(owner) = legacy_owner(folder, header)?
        {
            let mut slot = serde_json::json!({ "state": legacy });
            if let Some(last) = last_message_id(folder)? {
                slot["seen"] = last.into();
            }
            threads.insert(crate::accounts::Provider::slot(&owner), slot);
        }
        for key in LEGACY {
            agent.shift_remove(key);
        }
        agent.insert("threads".into(), Value::Object(threads));
    }
    agent
        .get_mut("threads")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| io::Error::new(ErrorKind::InvalidData, "The saved threads are not an object."))
}

/// Plan every native lane against the same inclusive cutoff while the old
/// transcript is still available. No maker is contacted inside the transaction.
/// `before`: how far each agent had been told the conversation before the first removed row.
fn cut_threads(
    folder: &Path,
    header: &SessionHeader,
    agent: &mut Map<String, Value>,
    cut: &CutRows,
    roster: Option<&crate::roster::Roster>,
    before: &std::collections::BTreeMap<String, Value>,
) -> io::Result<()> {
    let directory = Path::new(header.directory().ok_or(ErrorKind::NotFound)?);
    let removed_ids: std::collections::HashSet<_> = cut
        .removed
        .iter()
        .filter_map(|row| row["id"].as_str())
        .collect();
    handover::receipts::remove(agent, &removed_ids);
    slots(folder, header, agent)?;
    let held = native_earlier::held(agent);
    let threads = slots(folder, header, agent)?;
    // (A slot it can't read is refused, never dropped: its native IDs stay as they were.)
    if threads.values().any(|slot| !slot.is_object()) {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "The saved agent slot is not an object.",
        ));
    }
    threads.retain(|provider, slot| {
        let Some(entry) =
            roster.and_then(|roster| roster.find(&crate::accounts::Provider::of_model(provider)?))
        else {
            return false;
        };
        let Some(slot) = slot.as_object_mut() else {
            return false;
        };
        let Some(state) = slot.get("state").and_then(Value::as_object).cloned() else {
            return false;
        };
        let Some(state) = entry
            .agent
            .rewind_state(header.id(), directory, state, &cut.removed)
        else {
            return false;
        };
        if let Some(checkpoint) = before.get(provider) {
            // This is the cursor before the whole native prompt, including its
            // handover of other makers' replies or previously missed steers.
            slot.remove("seen");
            if let Some(seen) = checkpoint["seen"]
                .as_str()
                .filter(|seen| !removed_ids.contains(seen))
            {
                slot.insert("seen".into(), Value::String(seen.into()));
            }
            let steers: Vec<_> = checkpoint["seenSteers"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|id| id.as_str().is_some_and(|id| !removed_ids.contains(id)))
                .cloned()
                .collect();
            slot.insert("seenSteers".into(), Value::Array(steers));
        } else {
            // COMPAT(2027-03-11): Older boxes didn't save the pre-prompt cursor. An ordinary
            // completed single-prompt turn on this maker is a known boundary;
            // ambiguous mixed-maker or steered history takes portable replay.
            // Goes when all supported peers, clients and rollback releases use the replacement.
            let seen_removed = slot
                .get("seen")
                .and_then(Value::as_str)
                .is_some_and(|seen| removed_ids.contains(seen));
            if seen_removed {
                if let Some(last) = &cut.kept_last {
                    if cut.legacy_provider.as_deref() != Some(provider.as_str()) {
                        return false;
                    }
                    slot.insert("seen".into(), Value::String(last.clone()));
                } else {
                    slot.remove("seen");
                }
            } else if slot.get("seen").is_none() && cut.kept_last.is_some() {
                return false;
            }
            slot.remove("seenSteers");
        }
        // Both agents discard their child sessions on a rewind. The old rows
        // remain available to a rollback of this edit until the next state save.
        slot.shift_remove(subagents::ROWS);
        slot.insert("state".into(), Value::Object(state));
        true
    });
    // (A slot that goes leaves its native conversation behind.)
    native_earlier::keep(agent, held);
    Ok(())
}

struct CutRows {
    removed: Vec<Value>,
    kept_last: Option<String>,
    legacy_provider: Option<String>,
}

/// Read the actual rows that disappear and enough of the retained boundary to
/// recognize a single completed native turn in a pre-checkpoint transcript.
fn cut_rows(db: &rusqlite::Connection, cut: &str) -> io::Result<CutRows> {
    let mut stmt = db.prepare("SELECT body FROM message WHERE position >= (SELECT position FROM message WHERE id=?1) ORDER BY position").map_err(io::Error::other)?;
    let removed = stmt
        .query_map([cut], |row| row.get::<_, String>(0))
        .map_err(io::Error::other)?
        .map(|row| -> io::Result<Value> {
            Ok(serde_json::from_str(&row.map_err(io::Error::other)?)?)
        })
        .collect::<io::Result<Vec<_>>>()?;
    let mut stmt = db.prepare("SELECT body FROM message WHERE position < (SELECT position FROM message WHERE id=?1) ORDER BY position DESC").map_err(io::Error::other)?;
    let mut rows = stmt.query([cut]).map_err(io::Error::other)?;
    let mut next = || -> io::Result<Option<Value>> {
        rows.next()
            .map_err(io::Error::other)?
            .map(|row| {
                Ok(serde_json::from_str(
                    &row.get::<_, String>(0).map_err(io::Error::other)?,
                )?)
            })
            .transpose()
    };
    let last = next()?;
    let kept_last = last
        .as_ref()
        .and_then(|row| row["id"].as_str())
        .map(str::to_owned);
    let mut legacy_provider = None;
    if last
        .as_ref()
        .is_some_and(|row| row["type"] == "idle" && row["outcome"] == "succeeded")
    {
        let mut users = 0;
        let mut provider: Option<String> = None;
        let mut mixed = false;
        while let Some(row) = next()? {
            match row["type"].as_str() {
                Some("idle") => break,
                Some("user") => users += 1,
                Some("assistant") => {
                    if let Some(id) = row["model"]["providerID"].as_str() {
                        let id = crate::accounts::Provider::slot(id);
                        mixed |= provider.as_ref().is_some_and(|prior| prior != &id);
                        provider = Some(id);
                    } else {
                        mixed = true;
                    }
                }
                _ => {}
            }
        }
        if users == 1 && !mixed {
            legacy_provider = provider;
        }
    }
    Ok(CutRows {
        removed,
        kept_last,
        legacy_provider,
    })
}

fn legacy_state(agent: &Map<String, Value>) -> VendorState {
    LEGACY
        .into_iter()
        .filter_map(|key| Some((key.to_owned(), agent.get(key)?.clone())))
        .collect()
}

/// The agent that wrote the conversation's replies (the session's model may
/// have moved since), or its model's for one without replies.
fn legacy_owner(folder: &Path, header: &SessionHeader) -> io::Result<Option<String>> {
    let replied = last_assistant_model(folder, None)?
        .and_then(|model| model["providerID"].as_str().map(str::to_owned));
    let owner = replied.or_else(|| {
        header
            .fields
            .get("model")?
            .get("providerID")?
            .as_str()
            .map(str::to_owned)
    });
    Ok(owner.filter(|owner| !owner.is_empty() && owner != "auto"))
}

fn last_message_id(folder: &Path) -> io::Result<Option<String>> {
    let db = folder.join(TRANSCRIPT);
    if db.try_exists()? {
        use rusqlite::OptionalExtension;
        let db = sqlite::open_agent_index(&db, Duration::from_secs(1)).map_err(io::Error::other)?;
        return db
            .query_row(
                "SELECT id FROM message ORDER BY position DESC LIMIT 1",
                [],
                |row| row.get(0),
            )
            .optional()
            .map(|row: Option<Option<String>>| row.flatten())
            .map_err(io::Error::other);
    }
    let Some(raw) = files::read(&folder.join("messages.json"))? else {
        return Ok(None);
    };
    let rows: Vec<Value> = serde_json::from_slice(&raw)?;
    Ok(rows
        .last()
        .and_then(|row| row["id"].as_str())
        .map(str::to_owned))
}

fn last_assistant_model(folder: &Path, provider: Option<&str>) -> io::Result<Option<Value>> {
    let db = folder.join(TRANSCRIPT);
    if db.try_exists()? {
        let db = sqlite::open_agent_index(&db, Duration::from_secs(1)).map_err(io::Error::other)?;
        let mut query = db
            .prepare(
                "SELECT json_extract(body, '$.model') FROM message WHERE json_extract(body, '$.type') = 'assistant'
                 AND (?1 IS NULL OR json_extract(body, '$.model.providerID')=?1) ORDER BY position DESC LIMIT 1",
            )
            .map_err(io::Error::other)?;
        let mut rows = query.query([provider]).map_err(io::Error::other)?;
        return match rows.next().map_err(io::Error::other)? {
            Some(row) => {
                let model: Option<String> = row.get(0).map_err(io::Error::other)?;
                model
                    .map(|body| serde_json::from_str(&body))
                    .transpose()
                    .map_err(io::Error::other)
            }
            None => Ok(None),
        };
    }
    let Some(raw) = files::read(&folder.join("messages.json"))? else {
        return Ok(None);
    };
    let rows: Vec<Value> = serde_json::from_slice(&raw)?;
    Ok(rows
        .iter()
        .rev()
        .find(|row| {
            row["type"] == "assistant"
                && provider
                    .is_none_or(|provider| row["model"]["providerID"].as_str() == Some(provider))
        })
        .and_then(|row| row.get("model").cloned()))
}

/// A step that has ended has no thinking under way: what was saved before its thinking was
/// closed with it reads closed, when the step ended.
fn close_ended_thinking(row: &mut Value) {
    let ended = &row["time"]["completed"];
    if row["type"] != "assistant" || ended.is_null() {
        return;
    }
    let ended = ended.clone();
    for part in row
        .get_mut("content")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
    {
        if part["type"] == "reasoning" && part["time"]["completed"].is_null() {
            if !part["time"].is_object() {
                part["time"] = Value::Object(Map::new());
            }
            part["time"]["completed"] = ended.clone();
        }
    }
}

// The sweep may run at startup. Do not load an arbitrarily large conversation into memory;
// if this complete read is not practical, retain the files rather than guessing.
const MAX_RETENTION_BYTES: usize = 32 * 1024 * 1024;
const MAX_RETENTION_ROWS: usize = 32 * 1024;

fn retention_limit() -> io::Error {
    io::Error::other("The conversation is too large to account for its attachments.")
}

#[derive(Default)]
pub(crate) struct RetentionRows {
    pub(crate) messages: Vec<Value>,
    bytes: usize,
}

impl RetentionRows {
    pub(crate) fn read(
        &mut self,
        db: &rusqlite::Connection,
        sql: &str,
        parameters: impl rusqlite::Params,
    ) -> io::Result<()> {
        let mut query = db.prepare(sql).map_err(io::Error::other)?;
        let mut rows = query.query(parameters).map_err(io::Error::other)?;
        while let Some(row) = rows.next().map_err(io::Error::other)? {
            let raw = row.get_ref(0).map_err(io::Error::other)?;
            let data = raw.as_str().map_err(io::Error::other)?;
            self.bytes = self.bytes.saturating_add(data.len());
            if self.bytes > MAX_RETENTION_BYTES || self.messages.len() >= MAX_RETENTION_ROWS {
                return Err(retention_limit());
            }
            let value: Value = serde_json::from_str(data)?;
            if !value.is_object() {
                return Err(io::Error::new(ErrorKind::InvalidData, "Unreadable conversation message."));
            }
            self.messages.push(value);
        }
        Ok(())
    }
}

const RETENTION_BATCH_ROWS: usize = 256;
const RETENTION_BATCH_BYTES: usize = 1024 * 1024;

/// Says when the transcript in `folder` changes: the size and time of each of its files. None while
/// it's being written: a disk may give two changes at once the same time.
fn transcript_stamp(folder: &Path) -> io::Result<Option<String>> {
    let settled = SystemTime::now() - Duration::from_secs(2);
    let mut stamp = String::new();
    // (The log first: what's folded into the database meanwhile shows there.)
    for name in ["messages-v1.sqlite-wal", TRANSCRIPT, "messages.json"] {
        match fs::metadata(folder.join(name)) {
            // (Reading a database can leave an empty log beside it.)
            Ok(file) if file.len() == 0 => stamp.push_str("- "),
            Ok(file) => {
                let at = file.modified()?;
                if at > settled {
                    return Ok(None);
                }
                let at = at.duration_since(SystemTime::UNIX_EPOCH).map_err(io::Error::other)?.as_nanos();
                stamp.push_str(&format!("{}.{at} ", file.len()));
            }
            Err(error) if error.kind() == ErrorKind::NotFound => stamp.push_str("- "),
            Err(error) => return Err(error),
        }
    }
    Ok(Some(stamp))
}

/// Visit every transcript row in bounded batches. A malformed row stops the
/// sweep so files referenced by unreadable data stay in place.
pub(crate) fn visit_retention_rows(
    db: &rusqlite::Connection,
    sql: &str,
    parameters: impl rusqlite::Params,
    visit: &mut impl FnMut(&[Value]),
) -> io::Result<()> {
    let mut query = db.prepare(sql).map_err(io::Error::other)?;
    let mut rows = query.query(parameters).map_err(io::Error::other)?;
    let mut batch = Vec::new();
    let mut bytes = 0usize;
    let mut done = false;
    while !done {
        while batch.len() < RETENTION_BATCH_ROWS && bytes < RETENTION_BATCH_BYTES {
            let Some(row) = rows.next().map_err(io::Error::other)? else {
                done = true;
                break;
            };
            let raw = row.get_ref(0).map_err(io::Error::other)?;
            let data = raw.as_str().map_err(io::Error::other)?;
            let value: Value = serde_json::from_str(data)?;
            if !value.is_object() {
                return Err(io::Error::new(ErrorKind::InvalidData, "Unreadable conversation message."));
            }
            bytes = bytes.saturating_add(data.len());
            batch.push(value);
        }
        if !batch.is_empty() {
            visit(&batch);
            batch.clear();
            bytes = 0;
        }
    }
    Ok(())
}

fn visit_legacy_retention(
    folder: &Path,
    visit: &mut impl FnMut(&[Value]),
) -> io::Result<()> {
    match fs::File::open(folder.join("messages.json")) {
        Ok(file) => visit_legacy_rows(file, visit),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn visit_legacy_rows(file: fs::File, visit: &mut impl FnMut(&[Value])) -> io::Result<()> {
    use serde::de::{SeqAccess, Visitor};
    use std::fmt;

    struct Stream<'a, F: FnMut(&[Value])> {
        visit: &'a mut F,
        batch: Vec<Value>,
    }
    impl<'de, F: FnMut(&[Value])> Visitor<'de> for Stream<'_, F> {
        type Value = ();
        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("a saved conversation array")
        }
        fn visit_seq<A: SeqAccess<'de>>(mut self, mut rows: A) -> Result<(), A::Error> {
            while let Some(row) = rows.next_element::<Value>()? {
                if !row.is_object() {
                    return Err(serde::de::Error::custom("Unreadable conversation message."));
                }
                self.batch.push(row);
                if self.batch.len() >= RETENTION_BATCH_ROWS {
                    (self.visit)(&self.batch);
                    self.batch.clear();
                }
            }
            if !self.batch.is_empty() {
                (self.visit)(&self.batch);
            }
            Ok(())
        }
    }
    let mut reader = serde_json::Deserializer::from_reader(io::BufReader::new(file));
    serde::de::Deserializer::deserialize_seq(
        &mut reader,
        Stream { visit, batch: Vec::new() },
    )
    .and_then(|()| reader.end())
    .map_err(|error| io::Error::new(ErrorKind::InvalidData, error.to_string()))
}

fn query_messages(
    db: &Path,
    after: Option<&str>,
    limit: u32,
    order: MessageOrder,
) -> io::Result<Vec<Value>> {
    let db = sqlite::open_agent_index(db, Duration::from_secs(1)).map_err(io::Error::other)?;
    let (direction, compared) = match order {
        MessageOrder::OldestFirst => ("ASC", ">"),
        MessageOrder::NewestFirst => ("DESC", "<"),
    };
    let limit = i64::from(limit) + 1;
    let sql = if after.is_some() {
        format!(
            "SELECT body FROM message WHERE position {compared} (
                SELECT position FROM message WHERE id = ?1 ORDER BY position {direction} LIMIT 1
            ) ORDER BY position {direction} LIMIT ?2"
        )
    } else {
        format!("SELECT body FROM message ORDER BY position {direction} LIMIT ?1")
    };
    let mut query = db.prepare(&sql).map_err(io::Error::other)?;
    let mut rows = match after {
        Some(id) => query.query((id, limit)),
        None => query.query([limit]),
    }
    .map_err(io::Error::other)?;
    let mut messages = Vec::new();
    while let Some(row) = rows.next().map_err(io::Error::other)? {
        let body: String = row.get(0).map_err(io::Error::other)?;
        messages.push(serde_json::from_str(&body)?);
    }
    Ok(messages)
}

/// Whether a change was refused only because another connection holds the transcript database:
/// nothing of it was saved, and the same change can be made again.
pub(crate) fn database_held(error: &io::Error) -> bool {
    let Some(inner) = error.get_ref() else { return false };
    let sql = match inner.downcast_ref::<sqlite::Error>() {
        Some(sqlite::Error::Open { source, .. } | sqlite::Error::Sql(source)) => Some(source),
        Some(_) => None,
        None => inner.downcast_ref::<rusqlite::Error>(),
    };
    sql.and_then(rusqlite::Error::sqlite_error_code) == Some(rusqlite::ErrorCode::DatabaseBusy)
}

/// The transcript database, for writing.
fn open_transcript(file: &Path) -> io::Result<rusqlite::Connection> {
    open_transcript_for_write(file, None, WRITE_BUSY)
}

/// How long a write to a transcript waits for a database another holds, unless its writer says.
const WRITE_BUSY: Duration = Duration::from_secs(1);

fn transcript_schema(db: &rusqlite::Connection) -> rusqlite::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS message(
            position INTEGER PRIMARY KEY, id TEXT, body TEXT NOT NULL,
            insight TEXT, artifacts TEXT
        );
        CREATE INDEX IF NOT EXISTS message_id ON message(id);",
    )
}

fn open_transcript_for_write(
    file: &Path,
    progress: Option<&sqlite::WalBatch>,
    busy: Duration,
) -> io::Result<rusqlite::Connection> {
    if progress.is_none() && let Some(folder) = file.parent() {
        sqlite::close_progress(folder);
    }
    // (`undo_rows` takes it to its version itself, once an earlier Kuvo can't come back.)
    let mut db = sqlite::open_wal_up_to(file, busy, "Coding-agent transcript", &[transcript_schema], undo_rows::VERSION, progress)
        .map_err(io::Error::other)?;
    transcript_indexes(&mut db)?;
    Ok(db)
}

fn transcript_indexes(db: &mut rusqlite::Connection) -> io::Result<()> {
    // An additive index understood by newer readers. Keep the transcript format at v1:
    // older Rust and TypeScript writers can still read/update message, and SQLite records
    // their changes too. One current revision a position, not a growing write journal.
    let indexed:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='insight_revision')",[],|r|r.get(0)).map_err(io::Error::other)?;
    if !indexed {
        let tx = db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(io::Error::other)?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS insight_revision(id INTEGER PRIMARY KEY CHECK(id=1), generation TEXT NOT NULL, revision INTEGER NOT NULL);
             INSERT OR IGNORE INTO insight_revision VALUES(1,lower(hex(randomblob(16))),0);
             CREATE TABLE IF NOT EXISTS insight_change(position INTEGER PRIMARY KEY, revision INTEGER NOT NULL);
             CREATE INDEX IF NOT EXISTS insight_change_revision ON insight_change(revision);
             CREATE TRIGGER IF NOT EXISTS insight_message_insert AFTER INSERT ON message WHEN NEW.insight IS NOT NULL BEGIN
               UPDATE insight_revision SET revision=revision+1 WHERE id=1;
               INSERT INTO insight_change VALUES(NEW.position,(SELECT revision FROM insight_revision WHERE id=1)) ON CONFLICT(position) DO UPDATE SET revision=excluded.revision;
             END;
             CREATE TRIGGER IF NOT EXISTS insight_message_update AFTER UPDATE OF insight ON message WHEN OLD.insight IS NOT NEW.insight BEGIN
               UPDATE insight_revision SET revision=revision+1 WHERE id=1;
               INSERT INTO insight_change VALUES(NEW.position,(SELECT revision FROM insight_revision WHERE id=1)) ON CONFLICT(position) DO UPDATE SET revision=excluded.revision;
             END;
             CREATE TRIGGER IF NOT EXISTS insight_message_delete AFTER DELETE ON message WHEN OLD.insight IS NOT NULL BEGIN
               UPDATE insight_revision SET revision=revision+1 WHERE id=1;
               INSERT INTO insight_change VALUES(OLD.position,(SELECT revision FROM insight_revision WHERE id=1)) ON CONFLICT(position) DO UPDATE SET revision=excluded.revision;
             END;"
        ).map_err(io::Error::other)?;
        tx.commit().map_err(io::Error::other)?;
    }
    aliases::advance(db).map_err(io::Error::other)?;
    Ok(())
}

fn write_messages(folder: &Path, rows: Vec<Value>) -> io::Result<()> {
    write_messages_retaining(folder, rows, None, None)
}

/// The transcript row `row` of the conversation kept in `folder`, as saved.
fn read_row(folder: &Path, row: &str) -> io::Result<Option<Value>> {
    use rusqlite::OptionalExtension;
    let transcript = folder.join(TRANSCRIPT);
    if transcript.try_exists()? {
        let db = sqlite::open_agent_index(&transcript, Duration::from_secs(1))
            .map_err(io::Error::other)?;
        let body: Option<String> = db
            .query_row(
                "SELECT body FROM message WHERE id = ?1 ORDER BY position DESC LIMIT 1",
                [row],
                |found| found.get(0),
            )
            .optional()
            .map_err(io::Error::other)?;
        return body
            .map(|body| serde_json::from_str(&body).map_err(io::Error::from))
            .transpose();
    }
    let Some(raw) = files::read(&folder.join("messages.json"))? else {
        return Ok(None);
    };
    let rows: Vec<Value> = serde_json::from_slice(&raw)?;
    Ok(rows.into_iter().find(|each| each["id"] == row))
}
fn write_messages_retaining(
    folder: &Path,
    rows: Vec<Value>,
    pictures: Option<(&Path, &str)>,
    progress: Option<&sqlite::WalBatch>,
) -> io::Result<()> {
    write_messages_waiting(folder, rows, pictures, progress, WRITE_BUSY, &[])
}

fn write_messages_waiting(
    folder: &Path,
    rows: Vec<Value>,
    pictures: Option<(&Path, &str)>,
    progress: Option<&sqlite::WalBatch>,
    busy: Duration,
    skipped_notices: &[String],
) -> io::Result<()> {
    let mut references = None;
    let settled = rows.iter().rev().find(|row| row["type"] == "idle")
        .and_then(|row| row["id"].as_str()).map(str::to_owned);
    let destination = folder.join(TRANSCRIPT);
    // COMPAT(2027-03-11): Seed a staging database when adopting a legacy array. An interrupted
    // import leaves the legacy transcript authoritative until the rename.
    // Goes when supported upgrades, restores and rollbacks no longer need the old records.
    let staging = (!destination.try_exists()?)
        .then(|| tempfile::tempdir_in(folder))
        .transpose()?;
    if staging.is_some() {
        sqlite::close_progress(folder);
    }
    // (Only taken in, it's as old as the conversation: an unfinished turn is judged by it.)
    let used = (staging.is_some() && rows.is_empty())
        .then(|| fs::metadata(folder.join("messages.json")).and_then(|about| about.modified()).ok())
        .flatten();
    // (A long array takes a while: a write meanwhile waits for it, `lock_conversation`.)
    let _moving = (staging.is_some() && folder.join("messages.json").try_exists()?).then(|| MOVING_IN.begin(folder));
    let file = staging
        .as_ref()
        .map_or_else(|| destination.clone(), |dir| dir.path().join(TRANSCRIPT));
    let progress = progress.filter(|_| staging.is_none());
    let mut db = if staging.is_some() {
        // No reader opens this private copy. A cut leaves the original array in charge.
        files::create_empty_unflushed(&file)?;
        let mut db = sqlite::open_for_move(&file, busy)?;
        db.execute_batch("PRAGMA synchronous=OFF; PRAGMA journal_mode=DELETE;")
            .map_err(io::Error::other)?;
        transcript_schema(&db).map_err(io::Error::other)?;
        db.pragma_update(None, "user_version", 1).map_err(io::Error::other)?;
        transcript_indexes(&mut db)?;
        db
    } else {
        open_transcript_for_write(&file, progress, busy)?
    };
    // Each reopen can rebuild the WAL index from the entire log. A passive
    // checkpoint alone leaves that log in place. Let SQLite checkpoint and
    // retire it on last close once it reaches 384 KiB (about 96 4 KiB pages).
    const PROGRESS_WAL_BYTES: u64 = 384 * 1024;
    let keep = progress.filter(|_| {
        settled.is_none() && fs::metadata(folder.join(format!("{TRANSCRIPT}-wal")))
            .is_ok_and(|wal| wal.len() < PROGRESS_WAL_BYTES)
    });
    db.set_db_config(
        rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
        keep.is_some(),
    ).map_err(io::Error::other)?;
    let transaction = match progress {
        Some(batch) => batch.begin(&mut db),
        None => db.transaction(),
    }.map_err(io::Error::other)?;
    if staging.is_some() {
        import_legacy(folder, &transaction, pictures)?;
    }
    // (Said from before a changed row is saved until this write is done.)
    let mut rewriting = None;
    // Only a successful replay supersedes a missing notice. Never remove
    // a retry boundary, a user message or an answer at the same position.
    if !skipped_notices.is_empty() && rows.iter().any(|r| r["type"] == "idle" && r["outcome"] == "succeeded") {
        rewriting = Some(rewrites::begin(folder));
        let mut remove = transaction.prepare_cached(
            "DELETE FROM message WHERE id = ?1 AND json_extract(body, '$.type') = 'synthetic'
             AND json_extract(body, '$.metadata.kuvo.notice') = 1
             AND json_extract(body, '$.metadata.kuvo.nativeAttempt') IS NOT 1"
        ).map_err(io::Error::other)?;
        for id in skipped_notices {
            remove.execute([id]).map_err(io::Error::other)?;
        }
    }
    {
        let newest: Option<i64> = transaction
            .query_row("SELECT MAX(position) FROM message", [], |row| row.get(0))
            .map_err(io::Error::other)?;
        let mut earlier = transaction.prepare_cached(
            "SELECT CASE WHEN position < ?2 THEN body END FROM message WHERE id = ?1 ORDER BY position DESC LIMIT 1"
        ).map_err(io::Error::other)?;
        let mut write = transaction
            .prepare_cached(
                "INSERT INTO message(position, id, body, insight, artifacts)
                 VALUES (COALESCE(
                     (SELECT position FROM message WHERE id = ?1 ORDER BY position DESC LIMIT 1),
                     (SELECT COALESCE(MAX(position) + 1, 0) FROM message)
                 ), ?1, ?2, ?3, ?4)
                 ON CONFLICT(position) DO UPDATE SET
                     body = excluded.body, insight = excluded.insight, artifacts = excluded.artifacts
                 WHERE body <> excluded.body OR insight IS NOT excluded.insight OR artifacts IS NOT excluded.artifacts",
            )
            .map_err(io::Error::other)?;
        let mut kept_marks = transaction.prepare_cached(
            "SELECT json_extract(body, '$.metadata.kuvo') FROM message WHERE id = ?1 AND json_type(body, '$.metadata.kuvo') = 'object' ORDER BY position DESC LIMIT 1"
        ).map_err(io::Error::other)?;
        for mut body in rows {
            let id = body["id"]
                .as_str()
                .filter(|id| !id.is_empty())
                .ok_or_else(|| {
                    io::Error::new(ErrorKind::InvalidInput, "The transcript message has no ID.")
                })?.to_owned();
            // Tool completion replaces a projected row. Keep starts marked by the box while
            // the agent was still running, including multiple calls in the same row.
            if body["type"] == "assistant" {
                use rusqlite::OptionalExtension;
                let prior: Option<String> = kept_marks.query_row([&id], |row| row.get(0))
                    .optional().map_err(io::Error::other)?.flatten();
                if let Some(prior) = prior {
                    let mut metadata: Map<String, Value> = serde_json::from_str(&prior)?;
                    for key in STEP_MARKS {
                        let Some(Value::Object(mut marks)) = metadata.remove(key) else { continue; };
                        if !body["metadata"].is_object() { body["metadata"] = serde_json::json!({}); }
                        if !body["metadata"]["kuvo"].is_object() { body["metadata"]["kuvo"] = serde_json::json!({}); }
                        if let Some(new) = body["metadata"]["kuvo"][key].as_object_mut() {
                            marks.append(new);
                        }
                        body["metadata"]["kuvo"][key] = Value::Object(marks);
                    }
                }
            }
            if rewriting.is_none() {
                use rusqlite::OptionalExtension;
                let before: Option<String> = earlier.query_row((&id, newest), |row| row.get(0))
                    .optional().map_err(io::Error::other)?.flatten();
                if let Some(before) = before
                    && rewrites::steps_changed(&serde_json::from_str(&before)?, &body)
                {
                    rewriting = Some(rewrites::begin(folder));
                }
            }
            let encoded = serde_json::to_string(&body)?;
            if references.is_none() && kuvo_store::attachment_changes::may_reference(encoded.as_bytes()) {
                references = Some(kuvo_store::attachment_changes::begin());
            }
            write
                .execute((
                    id,
                    encoded,
                    encoded_projection(&body, projection::View::Insight)?,
                    encoded_projection(&body, projection::View::Artifacts)?,
                ))
                .map_err(io::Error::other)?;
        }
    }
    transaction.commit().map_err(io::Error::other)?;
    // A failed summary can be rebuilt. Never roll back or fail the transcript for it.
    if let Some(end) = settled {
        let _ = handover::summary::checkpoint(&mut db, &end);
    }
    if staging.is_some() {
        // No rows were written in WAL mode. Finish the single file before sealing
        // its bytes and both names. An error here publishes nothing.
        let mode: String = db.query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0)).map_err(io::Error::other)?;
        if !mode.eq_ignore_ascii_case("wal") {
            return Err(io::Error::other("The imported transcript could not use WAL."));
        }
        db.close().map_err(|(_, error)| io::Error::other(error))?;
        files::write_generated_new(&destination, |target| {
            io::copy(&mut fs::File::open(file)?, target)?;
            used.map_or(Ok(()), |used| target.set_modified(used))
        })?;
    } else if let Some(batch) = keep {
        batch.keep_progress(&file, db);
    }
    drop(rewriting);
    Ok(())
}

/// COMPAT(2027-03-11): A streaming legacy import keeps one message in memory, and leaves the array as
/// it was. The DB is not published until complete.
/// Goes when supported upgrades, restores and rollbacks no longer need the old records.
fn import_legacy(
    folder: &Path,
    transaction: &rusqlite::Transaction<'_>,
    picture_home: Option<(&Path, &str)>,
) -> io::Result<()> {
    use serde::de::{SeqAccess, Visitor};
    struct Import<'a, 'db> {
        insert: rusqlite::Statement<'db>,
        pictures: Option<(&'a Path, &'a str)>,
    }
    impl<'de> Visitor<'de> for Import<'_, '_> {
        type Value = ();
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("saved transcript array")
        }
        fn visit_seq<A: SeqAccess<'de>>(mut self, mut rows: A) -> Result<(), A::Error> {
            let mut position = 0;
            while let Some(mut body) = rows.next_element::<Value>()? {
                if let Some((folder, id)) = self.pictures {
                    pictures::retain(folder, id, &mut body);
                }
                self.insert
                    .execute((
                        position,
                        body["id"].as_str(),
                        serde_json::to_string(&body).map_err(serde::de::Error::custom)?,
                        encoded_projection(&body, projection::View::Insight)
                            .map_err(serde::de::Error::custom)?,
                        encoded_projection(&body, projection::View::Artifacts)
                            .map_err(serde::de::Error::custom)?,
                    ))
                    .map_err(serde::de::Error::custom)?;
                position += 1;
            }
            Ok(())
        }
    }
    let file = match fs::File::open(folder.join("messages.json")) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let insert = transaction
        .prepare("INSERT INTO message(position,id,body,insight,artifacts) VALUES(?1,?2,?3,?4,?5)")
        .map_err(io::Error::other)?;
    let mut reader = serde_json::Deserializer::from_reader(io::BufReader::new(file));
    serde::de::Deserializer::deserialize_seq(
        &mut reader,
        Import {
            insert,
            pictures: picture_home,
        },
    )?;
    Ok(reader.end()?)
}

fn encoded_projection(body: &Value, view: projection::View) -> io::Result<Option<String>> {
    projection::project(body, view)
        .map(|value| serde_json::to_string(&value).map_err(Into::into))
        .transpose()
}

/// The conversations whose array transcript is being moved into their database now, in this
/// process, by folder. A long one takes seconds under the conversation's lock, longer than a write
/// waits for that lock: a write then waits for the move to end instead of failing.
static MOVING_IN: MovingIn = MovingIn {
    folders: std::sync::Mutex::new(std::collections::BTreeMap::new()),
    ended: std::sync::Condvar::new(),
};

struct MovingIn {
    /// Each folder moved in since this process started: how many moves of it are under way now,
    /// and how many have begun.
    folders: std::sync::Mutex<std::collections::BTreeMap<PathBuf, (usize, u64)>>,
    ended: std::sync::Condvar,
}

/// A move under way, until it's dropped.
struct Moving(PathBuf);

impl MovingIn {
    fn folders(&self) -> std::sync::MutexGuard<'_, std::collections::BTreeMap<PathBuf, (usize, u64)>> {
        self.folders.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn begin(&self, folder: &Path) -> Moving {
        let mut folders = self.folders();
        let (moving, begun) = folders.entry(folder.to_owned()).or_default();
        *moving += 1;
        *begun += 1;
        Moving(folder.to_owned())
    }

    /// How many moves of `folder` had begun, and whether one is under way.
    fn now(&self, folder: &Path) -> (u64, bool) {
        self.folders().get(folder).map_or((0, false), |(moving, begun)| (*begun, *moving > 0))
    }

    /// Whether a move of `folder` may have held its lock since `then` was read (one under way
    /// then, or now, or begun since): if one is under way now, once it's ended.
    fn waited_out(&self, folder: &Path, then: (u64, bool)) -> bool {
        let mut folders = self.folders();
        let Some((moving, begun)) = folders.get(folder).copied() else { return false };
        if moving > 0 {
            folders = self
                .ended
                .wait_while(folders, |folders| folders.get(folder).is_some_and(|(moving, _)| *moving > 0))
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            drop(folders);
            return true;
        }
        then.1 || begun != then.0
    }
}

impl Drop for Moving {
    fn drop(&mut self) {
        if let Some((moving, _)) = MOVING_IN.folders().get_mut(&self.0) {
            *moving = moving.saturating_sub(1);
        }
        MOVING_IN.ended.notify_all();
    }
}

/// Whether a tool call naming its bot's `MEMORY.md` ended in this conversation at `since` (ms) or
/// later. Only the messages since then are read, newest first.
fn memory_named_since(folder: &Path, since: u64) -> io::Result<bool> {
    let file = folder.join(TRANSCRIPT);
    if !file.try_exists()? {
        return Ok(false);
    }
    let db = sqlite::open_agent_index(&file, Duration::from_secs(1)).map_err(io::Error::other)?;
    let mut statement = db
        .prepare("SELECT body FROM message ORDER BY position DESC")
        .map_err(io::Error::other)?;
    let rows = statement
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(io::Error::other)?;
    for body in rows {
        let row: Value = serde_json::from_str(&body.map_err(io::Error::other)?)?;
        if row["type"] != "assistant" {
            continue;
        }
        let named = row["content"].as_array().into_iter().flatten()
            .filter_map(crate::bot_memory::named_at)
            .any(|ended| ended >= since);
        if named {
            return Ok(true);
        }
        if row["time"]["completed"].as_u64().is_some_and(|ended| ended < since) {
            return Ok(false);
        }
    }
    Ok(false)
}

/// The conversation's `lock`, for a change to it (or a read of its line) in `folder`: taken in
/// turn behind this program's own changes to it, however long each takes, then waited for a second
/// for another program's, or for as long as its array transcript is being moved into its database.
/// (A refusal is another program holding it: never this box's own change under way.)
pub(crate) fn lock_conversation(lock: &Path, folder: &Path) -> io::Result<LineLock> {
    loop {
        let then = MOVING_IN.now(folder);
        match LineLock::acquire(lock, Duration::from_secs(1)) {
            Err(error) if error.kind() == ErrorKind::WouldBlock && MOVING_IN.waited_out(folder, then) => {}
            taken => return taken,
        }
    }
}

/// The array transcript in `folder` taken into its database, under the conversation's `lock`;
/// false where the conversation is gone.
fn adopt_legacy(
    folder: &Path,
    id: &str,
    lock: &Path,
    attachments: Option<&Path>,
) -> io::Result<bool> {
    let _guard = OwnedLock::acquire(lock, Duration::from_secs(1))?;
    if read_header(folder, id)?.is_none() {
        return Ok(false);
    }
    if !folder.join(TRANSCRIPT).try_exists()? {
        write_messages_retaining(folder, vec![], attachments.map(|path| (path, id)), None)?;
    }
    Ok(true)
}

fn legacy_page(
    folder: &Path,
    after: Option<&str>,
    limit: u32,
    order: MessageOrder,
) -> io::Result<Vec<Value>> {
    use serde::de::{IgnoredAny, SeqAccess, Visitor};
    use std::{collections::VecDeque, fmt};

    struct Page<'a> {
        after: Option<&'a str>,
        limit: usize,
        order: MessageOrder,
    }

    impl<'de> Visitor<'de> for Page<'_> {
        type Value = Vec<Value>;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("a saved conversation array")
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut rows: A) -> Result<Self::Value, A::Error> {
            if matches!(self.order, MessageOrder::OldestFirst) {
                let mut found = self.after.is_none();
                let mut page = Vec::new();
                while let Some(row) = rows.next_element::<Value>()? {
                    if found {
                        page.push(row);
                        if page.len() == self.limit {
                            while rows.next_element::<IgnoredAny>()?.is_some() {}
                            break;
                        }
                    } else if row["id"].as_str() == self.after {
                        found = true;
                    }
                }
                return Ok(page);
            }
            // A newest-first page retains only its bounded window, not the transcript.
            // If an old array repeats an ID, the newest occurrence is the cursor.
            let mut window = VecDeque::new();
            let mut page = None;
            while let Some(row) = rows.next_element::<Value>()? {
                if self.after.is_some() && row["id"].as_str() == self.after {
                    page = Some(window.clone());
                }
                if window.len() == self.limit {
                    window.pop_front();
                }
                window.push_back(row);
            }
            Ok(if self.after.is_none() {
                window
            } else {
                page.unwrap_or_default()
            }
            .into_iter()
            .rev()
            .collect())
        }
    }

    let file = match fs::File::open(folder.join("messages.json")) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut reader = serde_json::Deserializer::from_reader(io::BufReader::new(file));
    let page = serde::de::Deserializer::deserialize_seq(
        &mut reader,
        Page {
            after,
            limit: (limit as usize).saturating_add(1),
            order,
        },
    )?;
    reader.end()?;
    Ok(page)
}

pub(crate) fn valid_id(id: &str) -> bool {
    id.strip_prefix("ses_").is_some_and(|suffix| {
        !suffix.is_empty()
            && suffix
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_cut_private_conversion_never_shadows_the_original_array() {
        for damage in [None, Some(""), Some("SQLite format 3")] {
            let home = tempfile::tempdir().unwrap();
            let folder = home.path().join("ses_import");
            fs::create_dir(&folder).unwrap();
            let abandoned = tempfile::tempdir_in(&folder).unwrap();
            if let Some(damage) = damage {
                fs::write(abandoned.path().join(TRANSCRIPT), damage).unwrap();
            }
            let original = json!({"id":"msg_old","type":"user","text":"kept"});
            fs::write(folder.join("messages.json"), json!([original]).to_string()).unwrap();
            write_messages(&folder, Vec::new()).unwrap();
            assert_eq!(read_row(&folder, "msg_old").unwrap(), Some(original));
        }
    }

    #[test]
    fn progress_writer_is_shared_only_until_a_failure_or_the_last_write() {
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().join("ses_writing");
        fs::create_dir(&folder).unwrap();
        let file = folder.join(TRANSCRIPT);
        let lease = home.path().join(".transcript-readers/ses_writing");
        let batch = sqlite::WalBatch::default();
        let save = |id: &str| write_messages_waiting(&folder, vec![json!({"id":id,"type":"user","text":id})], None, Some(&batch), Duration::ZERO, &[]);
        write_messages(&folder, vec![json!({"id":"start"})]).unwrap();
        save("one").unwrap();
        save("two").unwrap();
        let db = open_transcript_for_write(&file, Some(&batch), WRITE_BUSY).unwrap();
        assert!(db.total_changes() >= 2, "both commits used this connection");
        drop(db);

        let reader = sqlite::open_agent_index(&file, WRITE_BUSY).unwrap();
        save("three").unwrap();
        let count: i64 = reader.query_row("SELECT count(*) FROM message", [], |r| r.get(0)).unwrap();
        assert_eq!(count, 4);
        drop(reader);
        let closed = || kuvo_store::locks::try_file_lock(&lease).is_ok();
        assert!(!closed());
        let other = rusqlite::Connection::open(&file).unwrap();
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        assert!(database_held(&save("busy").unwrap_err()));
        assert!(closed());
        drop(other);
        save("four").unwrap();
        assert!(!closed());
        write_messages(&folder, vec![json!({"id":"end"})]).unwrap();
        assert!(closed());
        save("again").unwrap();
        drop(batch);
        assert!(closed());
        assert!(read_row(&folder, "busy").unwrap().is_none());
    }

    #[test]
    fn a_progress_commit_survives_its_writer_stopping_without_close() {
        const HOME: &str = "KUVO_TEST_STOP_PROGRESS_WRITER";
        if let Some(folder) = std::env::var_os(HOME) {
            let batch = sqlite::WalBatch::default();
            for (id, save) in [("first", batch.clone()), ("last", batch.streaming_text())] {
                write_messages_retaining(Path::new(&folder), vec![json!({"id":id,"type":"assistant","text":id})], None, Some(&save)).unwrap();
            }
            std::process::exit(0);
        }
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().join("ses_exit");
        fs::create_dir(&folder).unwrap();
        write_messages(&folder, vec![json!({"id":"initial"})]).unwrap();
        let reader = sqlite::open_agent_index(&folder.join(TRANSCRIPT), WRITE_BUSY).unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("a_progress_commit_survives_its_writer_stopping_without_close")
            .env(HOME, &folder).status().unwrap();
        assert!(status.success());
        let count: i64 = reader.query_row("SELECT count(*) FROM message", [], |r| r.get(0)).unwrap();
        assert_eq!(count, 3);
        drop(reader);
        assert_eq!(read_row(&folder, "last").unwrap().unwrap()["text"], "last");
    }

    #[tokio::test]
    async fn progress_after_retirement_goes_to_the_new_conversation() {
        let root = tempfile::tempdir().unwrap();
        let store = SessionStore::new(root.path().to_owned());
        let id = "ses_returning";
        let header = json!({"id":id,"time":{"created":1},"location":{"directory":root.path()}});
        let batch = sqlite::WalBatch::default();
        for name in ["original", "replacement"] {
            store.create(header.as_object().unwrap().clone()).await.unwrap();
            store.write_messages(id, vec![json!({"id":name})]).await.unwrap();
            assert!(store.write_turn_progress(id, vec![json!({"id":"live","text":name})], &batch, WRITE_BUSY, &[]).await.unwrap());
            if name == "original" {
                assert!(store.retire_moved(id).await.unwrap());
            }
        }
        let folder = root.path().join(id);
        assert!(read_row(&folder, "original").unwrap().is_none());
        assert_eq!(read_row(&folder, "live").unwrap().unwrap()["text"], "replacement");
    }

    #[test]
    fn a_long_reply_batches_checkpoints_without_replaying_the_entire_turn() {
        let home = tempfile::tempdir().unwrap();
        let folder = home.path();
        let wal = folder.join(format!("{TRANSCRIPT}-wal"));
        write_messages(folder, vec![json!({"id":"sent", "type":"user", "text":"Keep this"})]).unwrap();
        let batch = sqlite::WalBatch::default();
        let mut largest = 0;
        let mut checkpoints = 0;
        for i in 1..=40 {
            let row = json!({"id":"reply", "type":"assistant",
                "content":[{"type":"text", "text":"x".repeat(i * 1024)}]});
            write_messages_retaining(folder, vec![row], None, Some(&batch)).unwrap();
            if wal.try_exists().unwrap() {
                largest = largest.max(fs::metadata(&wal).unwrap().len());
            } else {
                checkpoints += 1;
            }
        }
        assert!(largest < 768 * 1024, "reopening had to replay {largest} bytes");
        assert!(checkpoints < 10, "{checkpoints} checkpoints for 40 progress writes");
        assert_eq!(read_row(folder, "sent").unwrap().unwrap()["text"], "Keep this");
        assert_eq!(read_row(folder, "reply").unwrap().unwrap()["content"][0]["text"], "x".repeat(40 * 1024));
    }

    // A sweep trusts what it knew of a transcript only while its stamp stays: none while it's being
    // written, and another after any write, also one still in the log.
    #[test]
    fn a_transcripts_stamp_changes_with_each_write_and_not_with_a_read() {
        let home = tempfile::tempdir().unwrap();
        let folder = home.path();
        let settle = |ago: u64| {
            let at = SystemTime::now() - Duration::from_secs(ago);
            for file in fs::read_dir(folder).unwrap() {
                fs::File::options().write(true).open(file.unwrap().path()).unwrap().set_modified(at).unwrap();
            }
            transcript_stamp(folder).unwrap().expect("a stamp once it's settled")
        };
        fs::write(folder.join("messages.json"), r#"[{"id":"old","type":"user","text":"Before"}]"#).unwrap();
        assert_eq!(transcript_stamp(folder).unwrap(), None, "being written");
        let mut stamps = vec![settle(60)];
        let batch = sqlite::WalBatch::default();
        for (n, progress) in [None, Some(&batch), Some(&batch), None].into_iter().enumerate() {
            let row = json!({"id":"reply", "type":"assistant", "content":[{"type":"text", "text":format!("{n}")}]});
            write_messages_retaining(folder, vec![row], None, progress).unwrap();
            stamps.push(settle(50 - n as u64));
            read_row(folder, "reply").unwrap().unwrap();
            assert_eq!(transcript_stamp(folder).unwrap().as_ref(), stamps.last(), "a read changes nothing");
        }
        let all = stamps.len();
        stamps.dedup();
        assert_eq!(stamps.len(), all, "{stamps:?}");
    }

    // Undo and edit cut every agent's native lane in one go: a slot that isn't an object refuses
    // the cut and keeps the record as it was, rather than going quietly with its native IDs.
    #[test]
    fn a_cut_refuses_a_slot_it_cannot_read_and_keeps_every_slot() {
        let folder = tempfile::tempdir().unwrap();
        let header = SessionHeader {
            id: "ses_cut".into(),
            listed_model: None,
            fields: std::sync::Arc::new(
                json!({"id":"ses_cut","location":{"directory":folder.path()}})
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
        };
        let saved = json!({"threads":{
            "codex-cli":"not a slot",
            "claude-code":{"state":{"claudeSession":"kept"},"seen":"msg_before"},
        }});
        let mut agent = saved.as_object().unwrap().clone();
        let cut = CutRows {
            removed: vec![json!({"id":"msg_cut","type":"user"})],
            kept_last: Some("msg_before".into()),
            legacy_provider: None,
        };
        let error = cut_threads(folder.path(), &header, &mut agent, &cut, None, &Default::default()).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidData);
        assert_eq!(Value::Object(agent), saved);
    }

    // An older release's conversation, kept as one array, is moved into its database once, under
    // its lock: a long one takes seconds. A message written to it meanwhile waits for the move and
    // is kept after what was moved, not turned away after the lock's usual second.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_message_written_while_its_conversation_moves_in_waits_and_is_kept() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("ses_moving");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("session.json"), br#"{"id":"ses_moving"}"#).unwrap();
        let rows: Vec<_> = (0..50).map(|n| json!({"id": format!("msg_{n:02}"), "type": "user", "text": format!("Message {n}")})).collect();
        fs::write(folder.join("messages.json"), serde_json::to_vec(&rows).unwrap()).unwrap();
        let store = SessionStore::new(temp.path().to_owned());

        // The move, as a first read or write makes it, taking longer than a write waits for a lock.
        let (lock, moved) = (temp.path().join(".ses_moving.lock"), folder.clone());
        let (began, begun) = std::sync::mpsc::channel();
        let mover = std::thread::spawn(move || {
            let _held = OwnedLock::acquire(&lock, Duration::from_secs(1)).unwrap();
            let _moving = MOVING_IN.begin(&moved);
            began.send(()).unwrap();
            write_messages_retaining(&moved, vec![], None, None).unwrap();
            std::thread::sleep(Duration::from_millis(1500));
        });
        begun.recv().unwrap();
        let written = store
            .write_messages("ses_moving", vec![json!({"id": "msg_new", "type": "user", "text": "Written meanwhile"})])
            .await;
        mover.join().unwrap();
        assert!(written.unwrap(), "the message is written once the move ends");
        let page = store.message_page("ses_moving", None, 2, MessageOrder::NewestFirst).await.unwrap().unwrap();
        let ids: Vec<_> = page.messages.iter().map(|row| row["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["msg_new", "msg_49"]);
    }

    #[tokio::test]
    async fn messages_visited_one_at_a_time_are_those_its_pages_have() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("ses_visited");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("session.json"), br#"{"id":"ses_visited"}"#).unwrap();
        // (One with thinking that ended long ago, which its pages close.)
        let mut rows: Vec<_> = (0..150).map(|n| json!({"id": format!("msg_{n:03}"), "type": "user", "text": format!("Message {n} ☕ \"quoted\"")})).collect();
        rows.push(json!({"id": "msg_last", "type": "assistant", "time": {"created": 1, "completed": 2}, "content": [
            {"type": "reasoning", "text": "Hm.", "time": {"created": 1}}, {"type": "text", "text": "Done."}]}));
        fs::write(folder.join("messages.json"), serde_json::to_vec(&rows).unwrap()).unwrap();
        let store = SessionStore::new(temp.path().to_owned());
        let visited = async |quiet| {
            let all = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let each = all.clone();
            store.visit_messages("ses_visited", quiet, move |row| each.lock().unwrap().push(row)).await.unwrap().unwrap();
            std::mem::take(&mut *all.lock().unwrap())
        };
        let array = visited(true).await;
        assert!(folder.join("messages.json").exists(), "a search moved it");
        let pages = store.message_page("ses_visited", None, 200, MessageOrder::OldestFirst).await.unwrap().unwrap().messages;
        assert_eq!(pages.len(), 151);
        assert_eq!(array, pages);
        assert!(folder.join(TRANSCRIPT).exists());
        for quiet in [false, true] {
            assert_eq!(visited(quiet).await, pages);
        }
        assert!(store.visit_messages("ses_unknown", false, |_| {}).await.unwrap().is_none());
    }

    // On the box's runtime, its blocking pool capped (`kuvo_os::threads`): more busy conversations
    // than the pool has threads each wait for their writer to let go, and short blocking work
    // (a send's file write, say) still runs at once meanwhile; once the writers let go, every wait
    // says the conversation is free.
    #[test]
    fn waiting_for_many_busy_conversations_leaves_the_capped_pool_free() {
        let runtime = kuvo_os::threads::runtime().unwrap();
        runtime.block_on(async {
            let root = tempfile::tempdir().unwrap();
            let store = SessionStore::new(root.path().to_owned());
            let busy = kuvo_os::threads::BLOCKING_THREADS + 16;
            let held = (0..busy)
                .map(|n| OwnedLock::acquire(&root.path().join(format!(".ses_busy{n}.lock")), Duration::ZERO).unwrap())
                .collect::<Vec<_>>();
            let waiting = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let waits = (0..busy)
                .map(|n| {
                    let (store, waiting) = (store.clone(), waiting.clone());
                    tokio::spawn(async move {
                        // (Counted in the same step that starts its wait.)
                        waiting.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        store.until_free(&format!("ses_busy{n}")).await
                    })
                })
                .collect::<Vec<_>>();
            while waiting.load(std::sync::atomic::Ordering::SeqCst) < busy {
                tokio::task::yield_now().await;
            }
            // (Each wait is held by its writer: none is done.)
            assert!(waits.iter().all(|wait| !wait.is_finished()));
            // Twice the pool's worth of short work, all of it done well within the waits' 30 s.
            let started = std::time::Instant::now();
            let short = (0..kuvo_os::threads::BLOCKING_THREADS * 2)
                .map(|_| tokio::task::spawn_blocking(|| std::thread::sleep(Duration::from_millis(20))))
                .collect::<Vec<_>>();
            for job in short {
                tokio::time::timeout(Duration::from_secs(10), job).await.expect("short work runs while conversations are busy").unwrap();
            }
            assert!(started.elapsed() < Duration::from_secs(10));
            drop(held);
            for wait in waits {
                assert!(tokio::time::timeout(Duration::from_secs(10), wait).await.expect("a wait ends once its writer lets go").unwrap());
            }
        });
    }
}
