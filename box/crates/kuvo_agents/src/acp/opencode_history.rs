//! OpenCode conversations from before it was a coding agent here (the engine's), in OpenCode's own
//! database: listed from it, read-only, without starting OpenCode; taken into the agents' store
//! the first time one is opened, from the staged Mac database for its known schema or from
//! `opencode session export` for other versions. Each keeps its `ses_…` ID, which
//! is also its ACP session, so its next turn resumes it. Nothing in OpenCode's database is copied
//! over or rewritten here. An explicit deletion is sent to OpenCode's own API.

use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use rusqlite::{Connection, OpenFlags, OptionalExtension, Row};
use serde_json::{Map, Value, json};
use tokio::sync::Mutex;

use super::OpenCodeProgram;
use crate::{accounts::AgentKind, session_store::SessionStore};

/// How long an export may take: a long conversation is a few seconds.
const EXPORT: Duration = Duration::from_secs(120);
const BUSY: Duration = Duration::from_secs(2);
const COLUMNS: &str = "id, parent_id, project_id, directory, title, metadata, permission, agent, model, \
    cost, tokens_input, tokens_output, tokens_reasoning, tokens_cache_read, tokens_cache_write, \
    idle_outcome, time_created, time_updated, time_busy, time_idle, time_viewed, time_compacting, time_archived";

/// The computer's OpenCode conversations not yet in the agents' store.
#[derive(Clone)]
pub struct OpenCodeHistory(Arc<Inner>);

struct Inner {
    home: PathBuf,
    server: Option<crate::opencode::Server>,
    program: Option<OpenCodeProgram>,
    store: SessionStore,
    /// Two opens of the same conversation must share the entire import, including
    /// the interval between publishing its header and writing its messages.
    taking: std::sync::Mutex<BTreeMap<String, std::sync::Weak<Mutex<()>>>>,
    /// Every conversation in its database as last read (`all`), and the database's files' stamps
    /// then: read again only once they change.
    all: std::sync::Mutex<Option<(Stamps, Arc<Vec<Arc<Map<String, Value>>>>)>>,
    /// The conversation here that held each of OpenCode's when last seen. Only where to look
    /// first: its slot is read again before it's believed.
    holders: std::sync::Mutex<BTreeMap<String, String>>,
}

/// The stamps (which file, its size, when it was written) of the database and its write-ahead log.
type Stamps = [Option<(u64, u128, u64, i128)>; 6];

/// The private source belongs to Kuvo except for retired conversations.
/// The shared database belongs to the terminal except for known Kuvo IDs.
enum Scope {
    Private { retired: BTreeSet<String> },
    Native { owned: BTreeSet<String> },
}

impl Scope {
    fn includes(&self, id: &str) -> bool {
        match self {
            Self::Private { retired } => !retired.contains(id),
            Self::Native { owned } => owned.contains(id),
        }
    }
}

impl OpenCodeHistory {
    /// The resident agent roster is unavailable, but the saved native identity can still
    /// be verified by OpenCode's own history and API.
    pub async fn delete_native(&self, id: &str) {
        crate::opencode::delete_native_without_roster(
            &self.0.store, &self.0.home, self.0.server.as_ref(), id,
        ).await;
    }

    /// OpenCode's database in the box's `home` (its `data`), its program environment, to
    /// export with, and the store they go to.
    pub fn new(home: &Path, program: Option<OpenCodeProgram>, store: SessionStore) -> Self {
        Self(Arc::new(Inner {
            home: home.to_owned(),
            server: None,
            program,
            store,
            taking: Default::default(),
            all: std::sync::Mutex::default(),
            holders: std::sync::Mutex::default(),
        }))
    }

    pub fn with_server(mut self, server: Option<crate::opencode::Server>) -> Self {
        Arc::get_mut(&mut self.0).expect("new history").server = server;
        self
    }

    /// Take path and ownership from the same journal read. A committed migration
    /// between two separate reads must never expose unowned terminal rows.
    /// Lists show original imports only. Retention also follows current
    /// agent slots, including conversations that returned after a move.
    async fn view(&self, include_slots: bool) -> io::Result<(PathBuf, Scope)> {
        let home = &self.0.home;
        let Some(native) = kuvo_store::home::read_native_opencode(home)? else {
            let mut retired = kuvo_store::home::moved_opencode_sessions(home)?;
            if include_slots && !retired.is_empty() {
                let held = self.0.store.opencode_natives().await?;
                retired.retain(|id| !held.contains_key(id));
            }
            retired.extend(kuvo_store::home::removed_opencode_sessions(home)?);
            return Ok((kuvo_store::home::legacy_opencode_database(home), Scope::Private { retired }));
        };
        let mut owned = native.sessions;
        if include_slots {
            let held = self.0.store.opencode_natives().await?;
            owned.extend(held.keys().cloned());
            *self.0.holders.lock().expect("OpenCode's holders") = held;
            owned.retain(|id| !native.removed.contains(id));
        }
        Ok((native.database, Scope::Native { owned }))
    }

    /// The database `id` may be read from, as `view` decides it: none where it isn't ours. The
    /// other conversations' slots are read only for one the journal doesn't settle and the
    /// database has (a sweep asks for every conversation, most of them another agent's).
    async fn database_of(&self, id: &str) -> io::Result<Option<PathBuf>> {
        let Some(native) = kuvo_store::home::read_native_opencode(&self.0.home)? else {
            let home = &self.0.home;
            if kuvo_store::home::removed_opencode_sessions(home)?.contains(id)
                || (kuvo_store::home::moved_opencode_sessions(home)?.contains(id) && !self.held(id).await?)
            {
                return Ok(None);
            }
            return Ok(Some(kuvo_store::home::legacy_opencode_database(home)));
        };
        if let Some(ours) = settled(&native, id) {
            return Ok(ours.then_some(native.database));
        }
        let (database, session) = (native.database.clone(), id.to_owned());
        // (Only a database that says so: one that can't be read is for the reader to report.)
        if let Ok(Some(false)) = tokio::task::spawn_blocking(move || has(&database, &session)).await? {
            return Ok(None);
        }
        Ok(self.held(id).await?.then_some(native.database))
    }

    /// Whether a conversation here holds OpenCode's `id` now.
    async fn held(&self, id: &str) -> io::Result<bool> {
        let likely = self.0.holders.lock().expect("OpenCode's holders").get(id).cloned();
        let holder = self.0.store.opencode_holder(id, likely).await?;
        let held = holder.is_some();
        let mut holders = self.0.holders.lock().expect("OpenCode's holders");
        match holder {
            Some(holder) => holders.insert(id.to_owned(), holder),
            None => holders.remove(id),
        };
        Ok(held)
    }

    /// Native ids verified by the journal and the box's own agent slots.
    pub async fn native_ids(&self) -> io::Result<BTreeSet<String>> {
        match self.view(true).await?.1 {
            Scope::Private { .. } => Ok(BTreeSet::new()),
            Scope::Native { owned } => Ok(owned),
        }
    }

    /// Whether `id` is among `native_ids`, without reading every conversation's slot where the
    /// journal or the one that holds it says.
    pub async fn owns_native(&self, id: &str) -> io::Result<bool> {
        let Some(native) = kuvo_store::home::read_native_opencode(&self.0.home)? else {
            return Ok(false);
        };
        match settled(&native, id) {
            Some(ours) => Ok(ours),
            None => self.held(id).await,
        }
    }

    /// Every conversation in its database, each as its header (as `listed` gives them), shared:
    /// the same ones for as long as the database isn't written (#5263). Those the store has
    /// are among them.
    pub async fn all(&self) -> io::Result<Arc<Vec<Arc<Map<String, Value>>>>> {
        let view = self.view(false).await?;
        let database = &view.0;
        let stamp = |path: &Path| {
            kuvo_store::files::file_stamp(path)
                .ok()
                .flatten()
                .map(|stamp| (stamp.device, stamp.file, stamp.size, stamp.modified_ns))
        };
        let mut wal = database.as_os_str().to_owned();
        wal.push("-wal");
        let stamps = [stamp(&database), stamp(Path::new(&wal)), stamp(&self.0.home.join("data/opencode-native-migration.json")), stamp(&self.0.home.join("data/opencode-raw-sessions")), stamp(&self.0.home.join("data/opencode-removed-sessions")), stamp(&self.0.home.join("data/opencode-moved-sessions"))];
        if let Some((was, all)) = &*self.0.all.lock().expect("OpenCode's conversations")
            && *was == stamps
        {
            return Ok(Arc::clone(all));
        }
        let all = Arc::new(
            Self::listed_view(view, BTreeSet::new(), false).await?.into_iter().map(Arc::new).collect::<Vec<_>>(),
        );
        *self.0.all.lock().expect("OpenCode's conversations") = Some((stamps, Arc::clone(&all)));
        Ok(all)
    }

    /// Its conversations the store doesn't have (`kept`), each as its header: the fields OpenCode's
    /// server gave it, marked as OpenCode's.
    pub async fn listed(&self, kept: BTreeSet<String>) -> io::Result<Vec<Map<String, Value>>> {
        Self::listed_view(self.view(false).await?, kept, false).await
    }

    /// As `listed`, or an error where one of them can't be read.
    pub async fn every(&self, kept: BTreeSet<String>) -> io::Result<Vec<Map<String, Value>>> {
        Self::listed_view(self.view(false).await?, kept, true).await
    }

    async fn listed_view((database, scope): (PathBuf, Scope), kept: BTreeSet<String>, every: bool) -> io::Result<Vec<Map<String, Value>>> {
        tokio::task::spawn_blocking(move || {
            if every && let Err(error) = std::fs::metadata(&database) && error.kind() != io::ErrorKind::NotFound {
                return Err(error);
            }
            let Some(db) = open(&database)? else {
                return Ok(Vec::new());
            };
            let columns = header_columns(&db).map_err(io::Error::other)?;
            let mut query = db
                .prepare(&format!(
                    "SELECT {columns} FROM session_v2 ORDER BY time_created, id"
                ))
                .map_err(io::Error::other)?;
            let mut rows = Vec::new();
            for row in query.query_map([], header).map_err(io::Error::other)? {
                match row {
                    Ok(header) if header["id"].as_str().is_some_and(|id| !kept.contains(id) && scope.includes(id)) => rows.push(header),
                    Err(error) if every => return Err(io::Error::other(error)),
                    _ => {}
                }
            }
            Ok(rows)
        })
        .await?
    }

    /// An exhaustive read for retention: unreadable rows or metadata cannot look like
    /// deleted conversations. `stamp` changes with its rows. Do not start OpenCode to inspect the old database.
    pub async fn retention_headers(&self) -> io::Result<Vec<Map<String, Value>>> {
        let (database, scope) = self.view(true).await?;
        tokio::task::spawn_blocking(move || {
            let Some(db) = open_for_retention(&database)? else {
                return Ok(Vec::new());
            };
            // (None for one that's being written, and in a database from before one of these.)
            let settled = kuvo_store::now_ms() - 2000;
            let mut stamps = ["session_message", "session_part"].map(|table| {
                db.prepare(&format!("SELECT count(*) || '.' || ifnull(sum(time_updated), 0), ifnull(max(time_updated), 0) FROM {table} WHERE session_id = ?1")).ok()
            });
            let mut query = db.prepare("SELECT id, parent_id, metadata FROM session_v2")
                .map_err(io::Error::other)?;
            let mut rows = query.query([]).map_err(io::Error::other)?;
            let mut headers = Vec::new();
            while let Some(row) = rows.next().map_err(io::Error::other)? {
                let id: String = row.get(0).map_err(io::Error::other)?;
                if !scope.includes(&id) { continue; }
                let parent: Option<String> = row.get(1).map_err(io::Error::other)?;
                let metadata: Option<String> = row.get(2).map_err(io::Error::other)?;
                let mut header = Map::new();
                header.insert("id".into(), id.into());
                if let Some(parent) = parent {
                    header.insert("parentID".into(), parent.into());
                }
                if let Some(metadata) = metadata {
                    header.insert("metadata".into(), serde_json::from_str(&metadata)?);
                }
                let stamp: Option<Vec<String>> = stamps.iter_mut().map(|stamp| {
                    let (stamp, last): (String, i64) = stamp.as_mut()?.query_row([header["id"].as_str()], |row| Ok((row.get(0)?, row.get(1)?))).ok()?;
                    (last < settled).then_some(stamp)
                }).collect();
                if let Some(stamp) = stamp {
                    header.insert("stamp".into(), stamp.join(" ").into());
                }
                headers.push(header);
            }
            Ok(headers)
        }).await?
    }

    /// One conversation's header, as [`OpenCodeHistory::listed`] gives it; none where OpenCode has
    /// no such conversation.
    pub async fn header(&self, id: &str) -> io::Result<Option<Map<String, Value>>> {
        let Some(database) = self.database_of(id).await? else { return Ok(None); };
        let id = id.to_owned();
        tokio::task::spawn_blocking(move || {
            let Some(db) = open(&database)? else {
                return Ok(None);
            };
            let columns = header_columns(&db).map_err(io::Error::other)?;
            db.query_row(
                &format!("SELECT {columns} FROM session_v2 WHERE id = ?1"),
                [&id],
                header,
            )
            .optional()
            .map_err(io::Error::other)
        })
        .await?
    }

    /// One conversation's rows as OpenCode's server answers them, oldest first, read from its
    /// database only (nothing taken in, OpenCode never started); none where it has no such
    /// conversation. For a search: its words, before it's ever opened.
    pub async fn transcript(&self, id: &str) -> io::Result<Option<Vec<Value>>> {
        let Some(database) = self.database_of(id).await? else { return Ok(None); };
        let id = id.to_owned();
        tokio::task::spawn_blocking(move || {
            let mut rows = Vec::new();
            Ok(visit_transcript(&database, &id, &mut |row| rows.push(row))?.map(|()| rows))
        })
        .await?
    }

    /// The same rows, one at a time. `quiet`: on a thread that yields to other work.
    pub async fn visit_transcript(
        &self,
        id: &str,
        quiet: bool,
        mut visit: impl FnMut(Value) + Send + 'static,
    ) -> io::Result<Option<()>> {
        let Some(database) = self.database_of(id).await? else { return Ok(None); };
        let id = id.to_owned();
        kuvo_os::threads::off_runtime(quiet, move || visit_transcript(&database, &id, &mut visit)).await?
    }

    /// The transcript for retention must be complete, not a best-effort search result.
    pub async fn retention_transcript(&self, id: &str) -> io::Result<Option<Vec<Value>>> {
        let Some(database) = self.database_of(id).await? else { return Ok(None); };
        let id = id.to_owned();
        tokio::task::spawn_blocking(move || {
            let Some(db) = open_for_retention(&database)? else {
                return Ok(None);
            };
            let known = db.query_row("SELECT 1 FROM session_v2 WHERE id = ?1", [&id], |_| Ok(()))
                .optional().map_err(io::Error::other)?;
            if known.is_none() {
                return Ok(None);
            }
            let mut kept = crate::session_store::RetentionRows::default();
            kept.read(&db, "SELECT data FROM session_message WHERE session_id = ?1", [&id])?;
            let parts: bool = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='session_part')",
                [],
                |row| row.get(0),
            ).map_err(io::Error::other)?;
            if parts {
                kept.read(&db, "SELECT data FROM session_part WHERE session_id = ?1", [&id])?;
            }
            Ok(Some(kept.messages))
        }).await?
    }

    /// Visit the conversation's saved rows in bounded batches for retention.
    pub async fn visit_retention_transcript(
        &self,
        id: &str,
        mut visit: impl FnMut(&[Value]) + Send + 'static,
    ) -> io::Result<Option<()>> {
        let Some(database) = self.database_of(id).await? else { return Ok(None); };
        let id = id.to_owned();
        tokio::task::spawn_blocking(move || {
            let Some(db) = open_for_retention(&database)? else {
                return Ok(None);
            };
            let known = db.query_row("SELECT 1 FROM session_v2 WHERE id = ?1", [&id], |_| Ok(()))
                .optional().map_err(io::Error::other)?;
            if known.is_none() {
                return Ok(None);
            }
            crate::session_store::visit_retention_rows(
                &db,
                "SELECT data FROM session_message WHERE session_id = ?1",
                [&id],
                &mut visit,
            )?;
            let parts: bool = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='session_part')",
                [],
                |row| row.get(0),
            ).map_err(io::Error::other)?;
            if parts {
                crate::session_store::visit_retention_rows(
                    &db,
                    "SELECT data FROM session_part WHERE session_id = ?1",
                    [&id],
                    &mut visit,
                )?;
            }
            Ok(Some(()))
        }).await?
    }

    /// Takes `id` into the store, if it's one of OpenCode's and isn't there yet. False when
    /// OpenCode has no such conversation.
    pub async fn take(&self, id: &str) -> io::Result<bool> {
        let gate = {
            let mut gates = self.0.taking.lock().expect("conversation imports");
            gates.retain(|_, gate| gate.strong_count() != 0);
            if let Some(gate) = gates.get(id).and_then(std::sync::Weak::upgrade) {
                gate
            } else {
                let gate = Arc::new(Mutex::new(()));
                gates.insert(id.to_owned(), Arc::downgrade(&gate));
                gate
            }
        };
        let _one = gate.lock().await;
        if self.0.store.read(id).await?.is_some() {
            return Ok(true);
        }
        let Some(database) = self.database_of(id).await? else { return Ok(false); };
        let session = id.to_owned();
        let private = database == kuvo_store::home::legacy_opencode_database(&self.0.home);
        let Some(Inventory { count, staged }) =
            tokio::task::spawn_blocking(move || inventory(&database, &session)).await??
        else {
            return Ok(false);
        };
        // Opening one staged Mac conversation must not start the live server's
        // compatibility checks and transfer every conversation to the native store.
        // The same reader works whether or not an executable is installed.
        let exported = if private && staged.is_some() {
            None
        } else if let Some(program) = self.0.program.clone() {
            if let Some(server) = &self.0.server {
                server.with_export_program(|program| async move {
                    export(&program, id).await
                }).await?
            } else if let Some(executable) = kuvo_store::home::opencode_executable(&self.0.home) {
                let mut program = program;
                program.executable = executable;
                Some(export(&program, id).await?)
            } else { None }
        } else { None };
        let (mut info, messages) = if let Some(mut export) = exported {
            let Some(Value::Object(info)) = export.get_mut("info").map(Value::take) else {
                return Err(unreadable());
            };
            let Some(Value::Array(messages)) = export.get_mut("messages").map(Value::take) else {
                return Err(unreadable());
            };
            (info, messages)
        } else {
            let Some(info) = staged else {
                return Err(io::Error::new(io::ErrorKind::NotFound, "OpenCode isn’t on this computer."));
            };
            let messages = self.transcript(id).await?.ok_or_else(unreadable)?;
            (info, messages)
        };
        // (One whose rows don't all come is read again next time, never kept short.)
        if messages.len() != count {
            return Err(io::Error::other(format!(
                "OpenCode exported {} of the conversation’s {count} messages.",
                messages.len()
            )));
        }
        if info.get("id").and_then(Value::as_str) != Some(id) {
            return Err(unreadable());
        }
        mark(&mut info);
        let home = self.0.home.clone();
        let info = tokio::task::spawn_blocking(move || {
            let here = kuvo_store::session_rules::Here::read(&home, kuvo_os::mac_box::mac_home(&home));
            kuvo_store::session_rules::keep_former(&mut info, &here, false);
            info
        }).await?;
        self.0.store.create(info).await?;
        self.0.store.write_messages(id, messages).await?;
        let mut state = Map::new();
        state.insert("acpSession".into(), id.into());
        self.0
            .store
            .save_imported_state(id, AgentKind::OpenCode.provider(), state)
            .await?;
        Ok(true)
    }
}

fn visit_transcript(database: &Path, id: &str, visit: &mut dyn FnMut(Value)) -> io::Result<Option<()>> {
    let Some(db) = open(database)? else {
        return Ok(None);
    };
    // A single read snapshot covers message envelopes and split parts.
    let db = db.unchecked_transaction().map_err(io::Error::other)?;
    let known = db
        .query_row("SELECT 1 FROM session_v2 WHERE id = ?1", [id], |_| Ok(()))
        .optional()
        .map_err(io::Error::other)?;
    if known.is_none() {
        return Ok(None);
    }
    // 2.4.4 writes assistant content to session_part. The upstream
    // history reader joins it in ordinal order before inline content,
    // which an older engine may have appended to a split message.
    let split = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='session_part')",
        [],
        |row| row.get::<_, bool>(0),
    ).map_err(io::Error::other)?;
    let mut parts: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    if split {
        let mut query = db.prepare(
            "SELECT message_id, type, data FROM session_part WHERE session_id = ?1 ORDER BY message_id, ordinal",
        ).map_err(io::Error::other)?;
        let rows = query.query_map([id], |row| Ok((
            row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?,
        ))).map_err(io::Error::other)?;
        for row in rows {
            let (message, kind, data) = row.map_err(io::Error::other)?;
            let mut part: Map<String, Value> = serde_json::from_str(&data)?;
            part.insert("type".into(), kind.into());
            parts.entry(message).or_default().push(Value::Object(part));
        }
    }
    let mut query = db
        .prepare(
            "SELECT id, type, data FROM session_message WHERE session_id = ?1 ORDER BY seq",
        )
        .map_err(io::Error::other)?;
    let rows = query
        .query_map([id], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?)))
        .map_err(io::Error::other)?;
    for (id, kind, data) in rows.filter_map(Result::ok) {
        // (Its row is the message without its ID and type.)
        let Ok(Value::Object(mut row)) = serde_json::from_str::<Value>(&data) else { continue };
        if kind == "assistant" && let Some(mut split) = parts.remove(&id) {
            if let Some(Value::Array(inline)) = row.remove("content") {
                split.extend(inline);
            }
            row.insert("content".into(), Value::Array(split));
        }
        row.insert("id".into(), id.into());
        row.insert("type".into(), kind.into());
        visit(Value::Object(row));
    }
    Ok(Some(()))
}

/// Whether the journal alone says `id` is ours: one removed never is, one it lists is. Any other
/// is only where a conversation here holds it.
fn settled(native: &kuvo_store::home::NativeOpenCode, id: &str) -> Option<bool> {
    if native.removed.contains(id) {
        return Some(false);
    }
    native.sessions.contains(id).then_some(true)
}

/// A negative lookup in the same scope as the list. A shared database also
/// contains the terminal's own sessions. Only Kuvo's migration records count there.
pub(crate) fn recorded(home: &Path, id: &str) -> io::Result<bool> {
    let database = if let Some(native) = kuvo_store::home::read_native_opencode(home)? {
        if !native.sessions.contains(id) {
            return Ok(false);
        }
        native.database
    } else {
        let database = kuvo_store::home::legacy_opencode_database(home);
        if !database.try_exists()?
            || kuvo_store::home::removed_opencode_sessions(home)?.contains(id)
            || kuvo_store::home::moved_opencode_sessions(home)?.contains(id)
        {
            return Ok(false);
        }
        database
    };
    // Check only the ID. A malformed column mustn't hide this row or affect another.
    has(&database, id)?.ok_or_else(unreadable)
}

/// Whether the database has `id`; none where there's no database of today's to ask.
fn has(database: &Path, id: &str) -> io::Result<Option<bool>> {
    let Some(db) = open(database)? else {
        return Ok(None);
    };
    db.query_row("SELECT EXISTS(SELECT 1 FROM session_v2 WHERE id = ?1)", [id], |row| row.get(0))
        .map(Some)
        .map_err(io::Error::other)
}

fn unreadable() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "OpenCode’s export couldn’t be read.",
    )
}

/// COMPAT(2027-03-11): A released OpenCode 2.0.32 database has all these header columns except
/// time_busy. Its migration runs only once OpenCode starts. Read the old shape
/// without changing it or waiting for that migration; the field is optional.
/// Goes when supported upgrades, restores and rollbacks no longer need the old records.
fn header_columns(db: &Connection) -> rusqlite::Result<std::borrow::Cow<'static, str>> {
    let has_busy: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('session_v2') WHERE name = 'time_busy')",
        [],
        |row| row.get(0),
    )?;
    Ok(if has_busy {
        COLUMNS.into()
    } else {
        COLUMNS.replace("time_busy", "NULL AS time_busy").into()
    })
}

/// Its database, read-only; none where it has none (or none of today's sessions).
fn open(database: &Path) -> io::Result<Option<Connection>> {
    if !database.is_file() {
        return Ok(None);
    }
    let db = Connection::open_with_flags(
        database,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(io::Error::other)?;
    db.busy_timeout(BUSY).map_err(io::Error::other)?;
    let current: bool = db
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'session_v2'",
            [],
            |row| row.get::<_, i64>(0).map(|count| count > 0),
        )
        .map_err(io::Error::other)?;
    Ok(current.then_some(db))
}

/// Missing is the only reason to treat an old database as an empty inventory.
fn open_for_retention(database: &Path) -> io::Result<Option<Connection>> {
    match std::fs::metadata(database) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
        Ok(_) => open(database)?.map(Some).ok_or_else(unreadable),
    }
}

/// The message count and, for the staged Mac schema, its full export header.
struct Inventory {
    count: usize,
    staged: Option<Map<String, Value>>,
}

fn inventory(database: &Path, id: &str) -> io::Result<Option<Inventory>> {
    let Some(db) = open(database)? else {
        return Ok(None);
    };
    let known = db
        .query_row("SELECT 1 FROM session_v2 WHERE id = ?1", [id], |_| Ok(()))
        .optional()
        .map_err(io::Error::other)?;
    if known.is_none() {
        return Ok(None);
    }
    let count: i64 = db
        .query_row(
            "SELECT count(*) FROM session_message WHERE session_id = ?1",
            [id],
            |row| row.get(0),
        )
        .map_err(io::Error::other)?;
    let historical = db.query_row("SELECT count(*), max(id) FROM migration", [], |row| {
        Ok(row.get::<_, u64>(0)? == 59 && row.get::<_, String>(1)? == "20261030054400_job")
    }).unwrap_or(false);
    let staged = if historical {
        // The list projection omits a pending Undo and the fork boundary.
        // Both must survive the first open just as they do in a live export.
        let (mut info, revert, parent, boundary) = db.query_row(
            &format!("SELECT {COLUMNS}, revert, fork_session_id, fork_boundary FROM session_v2 WHERE id = ?1"),
            [id],
            |row| Ok((header(row)?, row.get::<_, Option<String>>("revert")?,
                row.get::<_, Option<String>>("fork_session_id")?, row.get::<_, Option<String>>("fork_boundary")?)),
        ).map_err(io::Error::other)?;
        if let Some(revert) = revert {
            info.insert("revert".into(), serde_json::from_str(&revert)?);
        }
        if let (Some(parent), Some(boundary)) = (parent, boundary) {
            let boundary: Value = serde_json::from_str(&boundary)?;
            info.insert("fork".into(), json!({"sessionID":parent, "boundary":boundary}));
        }
        Some(info)
    } else {
        None
    };
    Ok(Some(Inventory { count: usize::try_from(count).map_err(io::Error::other)?, staged }))
}

/// A conversation's row as OpenCode's server gave it (`Session.Info`): its fields where set.
fn header(row: &Row<'_>) -> rusqlite::Result<Map<String, Value>> {
    let text = |at: usize| row.get::<_, Option<String>>(at);
    let number = |at: usize| row.get::<_, Option<i64>>(at);
    let parsed = |at: usize| -> rusqlite::Result<Option<Value>> {
        Ok(text(at)?.and_then(|json| serde_json::from_str(&json).ok()))
    };
    let mut info = Map::new();
    info.insert("id".into(), row.get::<_, String>(0)?.into());
    if let Some(parent) = text(1)? {
        info.insert("parentID".into(), parent.into());
    }
    info.insert("projectID".into(), text(2)?.unwrap_or_default().into());
    if let Some(agent) = text(7)? {
        info.insert("agent".into(), agent.into());
    }
    if let Some(model) = parsed(8)? {
        info.insert("model".into(), model);
    }
    info.insert(
        "cost".into(),
        json!(row.get::<_, Option<f64>>(9)?.unwrap_or_default()),
    );
    let tokens = |at: usize| number(at).map(Option::unwrap_or_default);
    info.insert(
        "tokens".into(),
        json!({ "input": tokens(10)?, "output": tokens(11)?, "reasoning": tokens(12)?,
            "cache": { "read": tokens(13)?, "write": tokens(14)? } }),
    );
    if let Some(outcome) = text(15)? {
        info.insert("outcome".into(), outcome.into());
    }
    let mut time = Map::new();
    for (key, at) in [
        ("created", 16),
        ("updated", 17),
        ("busy", 18),
        ("idle", 19),
        ("viewed", 20),
        ("compacting", 21),
        ("archived", 22),
    ] {
        if let Some(when) = number(at)? {
            time.insert(key.into(), when.into());
        }
    }
    info.insert("time".into(), Value::Object(time));
    if let Some(title) = text(4)? {
        info.insert("title".into(), title.into());
    }
    let mut metadata = parsed(5)?;
    if let Some(Value::Object(metadata)) = &mut metadata {
        info.insert("metadata".into(), Value::Object(std::mem::take(metadata)));
    }
    if let Some(permissions) = parsed(6)? {
        info.insert("permissions".into(), permissions);
    }
    info.insert(
        "location".into(),
        json!({ "directory": text(3)?.unwrap_or_default() }),
    );
    mark(&mut info);
    Ok(info)
}

/// Marked as the OpenCode agent's, as the store marks its own.
fn mark(info: &mut Map<String, Value>) {
    let metadata = info
        .entry("metadata")
        .or_insert_with(|| Value::Object(Map::new()));
    if !metadata.is_object() {
        *metadata = Value::Object(Map::new());
    }
    metadata["kuvoAgent"] = AgentKind::OpenCode.name().into();
}

/// `opencode session export <id>` on its own server (`--standalone`: never OpenCode's background
/// service, so nothing stays running).
async fn export(program: &OpenCodeProgram, id: &str) -> io::Result<Value> {
    use kuvo_os::process::{Spawn, Stdio};
    use std::io::Read;
    let mut spawn = Spawn::new(program.executable.clone(), program.env.clone());
    spawn.args = ["session", "export", id, "--standalone"]
        .map(Into::into)
        .into();
    spawn.stdout = Stdio::Pipe;
    let printed = tokio::task::spawn_blocking(move || -> io::Result<(bool, Vec<u8>)> {
        let mut child = spawn.spawn()?;
        let mut stdout = child.stdout.take().ok_or_else(unreadable)?;
        let reading = std::thread::spawn(move || {
            let mut bytes = Vec::new();
            stdout.read_to_end(&mut bytes).map(|_| bytes)
        });
        let deadline = std::time::Instant::now() + EXPORT;
        while !child.has_exited().unwrap_or(true) && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        let status = child.stop(Duration::from_secs(3), |_| {})?;
        let bytes = reading.join().map_err(|_| unreadable())??;
        Ok((status.success(), bytes))
    })
    .await??;
    match printed {
        (true, bytes) => serde_json::from_slice(&bytes).map_err(|_| unreadable()),
        (false, _) => Err(io::Error::other(
            "OpenCode couldn’t export the conversation.",
        )),
    }
}

#[cfg(test)]
#[path = "opencode_history_tests.rs"]
mod tests;
