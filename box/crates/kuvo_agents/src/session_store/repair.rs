//! A turn an earlier resident left unfinished: its steps closed, its tools
//! stopped, and its end written.

use super::{SessionStore, TRANSCRIPT, read_header};
use crate::turn_projection::Bills;
use kuvo_store::{files, sqlite};
use serde_json::{Value, json};
use std::{
    io::{self, ErrorKind},
    path::Path,
    time::Duration,
};

/// The last turn of a conversation whose end isn't written yet.
pub struct OpenTurn {
    /// The row that began it: your message, a note from the app, or a summary.
    pub start: Value,
    /// What it wrote since, oldest first.
    pub rows: Vec<Value>,
}

/// Rows that begin a turn.
fn begins_turn(row: &Value) -> bool {
    matches!(
        row["type"].as_str(),
        Some("user" | "synthetic" | "compaction")
    )
}

enum Tail {
    Open(OpenTurn),
    Idle(Value),
    Empty,
}

/// Only the final unsaved rows, and only while the child's database is held.
/// The idle row carries the totals needed to finish the header after a crash.
const CHILD_END: &str = "child-end-v1.json";
const CHILD_END_LIMIT: usize = 64 * 1024 * 1024;

/// A broken journal cannot be fixed by retrying. Keep one copy for
/// inspection, leaving the usual repair free to close an interrupted turn.
/// Failure to read the file, header or database is still retryable.
fn pending_child_end(folder: &Path, id: &str) -> io::Result<Option<(Vec<Value>, Value)>> {
    let file = folder.join(CHILD_END);
    if !file.try_exists()? {
        return Ok(None);
    }
    let _guard = super::lock_conversation(&folder.with_file_name(format!(".{id}.lock")), folder)?;
    let aside = |why: &str| {
        files::replace_synced(&file, &folder.join("child-end-v1.damaged"))?;
        eprintln!("Kuvo set aside the saved subagent end in {id}: {why}");
        Ok(None)
    };
    match std::fs::metadata(&file) {
        Ok(info) if info.len() > CHILD_END_LIMIT as u64 => return aside("file too large"),
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
        Ok(_) => {}
    }
    let bytes = std::fs::read(&file)?;
    let Ok(mut rows) = serde_json::from_slice::<Vec<Value>>(&bytes) else {
        return aside("invalid JSON");
    };
    let Some(idle) = rows.last().filter(|row| row["type"] == "idle"
        && row["time"]["created"].is_u64()
        && matches!(row["outcome"].as_str(), Some("succeeded" | "failed" | "interrupted")))
    else { return aside("missing or invalid end") };
    if rows.iter().any(|row| row["id"].as_str().is_none_or(str::is_empty) || !row["type"].is_string()) {
        return aside("invalid message");
    }
    if !read_header(folder, id)?.is_some_and(|header| header.parent().is_some_and(super::valid_id)) {
        return aside("missing subagent parent");
    }
    // A crash after commit must never write these steps again over later work.
    let idle = idle.clone();
    if super::read_row(folder, idle["id"].as_str().expect("validated ID"))?.is_some() {
        rows.clear();
    }
    Ok(Some((rows, idle)))
}

enum Find {
    End,
    Start(Option<String>),
    // An interrupted turn can contain several prompts and retry notices.
    // Include them all, back to the preceding idle, for its final bill.
    Interrupted,
}

impl Tail {
    fn open(self) -> Option<OpenTurn> {
        if let Self::Open(turn) = self { Some(turn) } else { None }
    }
}

// The final transcript commit precedes the header. A summary has its own
// idle row but never changes the outcome of the conversation's last turn.
fn missing_outcome(folder: &Path, header: &super::SessionHeader, idle: &Value) -> io::Result<bool> {
    let Some(at) = idle["time"]["created"].as_u64() else { return Ok(false) };
    let Some(outcome @ ("succeeded" | "failed" | "interrupted")) = idle["outcome"].as_str() else {
        return Ok(false);
    };
    let recorded = header.shared_fields().get("time").and_then(|t| t["idle"].as_u64());
    if recorded.is_some_and(|t| t > at || t == at && header.outcome() == Some(outcome)) {
        return Ok(false);
    }
    if let Some((turn, _)) = idle["id"].as_str().and_then(|id| id.strip_prefix("msg_"))
        .and_then(|id| id.rsplit_once('_'))
        && super::read_row(folder, turn)?.is_some_and(|start| start["type"] == "compaction")
    {
        return Ok(false);
    }
    Ok(true)
}

// An end commits before its header. Its total is absolute, so it can be
// installed twice safely, including when both writes have the same clock
// time. A fork inherits the rows but starts its own usage at zero.
fn missing_usage<'a>(header: &super::SessionHeader, idle: &'a Value) -> Option<&'a Value> {
    let fields = header.shared_fields();
    let at = idle["time"]["created"].as_u64()?;
    let totals = &idle["metadata"]["kuvo"]["usageThrough"];
    if !idle["time"]["usageSession"].is_null()
        || !totals["tokens"].is_object() || !totals["cost"].is_number()
        || fields.get("time").and_then(|time| time["idle"].as_u64()).is_some_and(|written| written > at)
    {
        return None;
    }
    let missing_reading = totals["costReadings"].as_object().is_some_and(|readings| {
        readings.iter().any(|(key, value)| fields.get("costReadings").and_then(|saved| saved.get(key)) != Some(value))
    });
    (missing_reading || fields.get("tokens") != Some(&totals["tokens"]) || fields.get("cost") != Some(&totals["cost"]))
        .then_some(totals)
}

impl SessionStore {
    pub(crate) async fn keep_child_end(&self, id: &str, rows: &[Value]) -> io::Result<()> {
        let bytes = serde_json::to_vec(rows)?;
        if bytes.len() > CHILD_END_LIMIT {
            return Err(io::Error::new(ErrorKind::InvalidData, "The subagent's pending end is too large."));
        }
        let kept = self.mutate_existing(id, move |folder| {
            files::write_new(&folder.join(CHILD_END), &bytes)
        }).await?;
        if kept { Ok(()) } else { Err(ErrorKind::NotFound.into()) }
    }

    pub(crate) async fn forget_child_end(&self, id: &str) {
        if let Some(folder) = self.folder(id)
            && let Err(error) = tokio::task::spawn_blocking(move || files::remove_file_synced(&folder.join(CHILD_END)))
                .await.map_err(io::Error::other).and_then(|result| result)
        {
            eprintln!("Kuvo could not remove the saved subagent end in {id}: {error}");
        }
    }

    /// A previous writer can have acknowledged its journal while its final
    /// commit is still waiting. Recover a journal it left if the commit failed.
    pub(crate) async fn before_child_turn(&self, id: &str) -> io::Result<()> {
        self.background().child_end_saved(id).await;
        self.recover_child_end(id).await
    }

    /// Before a parent can replay or a restart can mark the child interrupted.
    pub(crate) async fn recover_child_end(&self, id: &str) -> io::Result<()> {
        let Some(folder) = self.folder(id) else { return Ok(()) };
        let session = id.to_owned();
        let Some((rows, idle)) = tokio::task::spawn_blocking(move || pending_child_end(&folder, &session)).await??
            else { return Ok(()) };
        if !rows.is_empty() && !self.write_rows(id, rows).await? {
            return Err(ErrorKind::NotFound.into());
        }
        self.repair_idle(id, idle).await?;
        self.forget_child_end(id).await;
        Ok(())
    }

    /// The conversation's last turn when it has no end yet. None when it
    /// ended, or when the conversation isn't here.
    pub(crate) async fn open_turn(&self, id: &str) -> io::Result<Option<OpenTurn>> {
        self.tail(id, Find::Start(None)).await.map(Tail::open)
    }

    pub(crate) async fn open_turn_for(&self, id: &str, turn: &str) -> io::Result<Option<OpenTurn>> {
        self.tail(id, Find::Start(Some(turn.to_owned()))).await.map(Tail::open)
    }

    /// During startup two versions may have left different turns for the
    /// same conversation. Consult the transcript before migrating either.
    pub(crate) fn still_open(&self, id: &str, turn: &str) -> io::Result<bool> {
        let folder = self.folder(id).ok_or(ErrorKind::InvalidInput)?;
        Ok(matches!(tail(&folder, Find::Start(Some(turn.to_owned())))?, Tail::Open(_)))
    }

    async fn tail(&self, id: &str, find: Find) -> io::Result<Tail> {
        let Some(folder) = self.folder(id) else { return Ok(Tail::Empty) };
        let id = id.to_owned();
        tokio::task::spawn_blocking(move || {
            let Some(header) = read_header(&folder, &id)? else { return Ok(Tail::Empty) };
            let end = tail(&folder, find)?;
            if let Tail::Idle(idle) = &end
                && !missing_outcome(&folder, &header, idle)?
                && missing_usage(&header, idle).is_none()
            {
                return Ok(Tail::Empty);
            }
            Ok(end)
        }).await?
    }

    pub(crate) async fn last_turn_end(&self, id: &str) -> io::Result<Option<Value>> {
        if self.edit_pending(id) {
            return Err(ErrorKind::WouldBlock.into());
        }
        self.prepare(id).await;
        let Some(folder) = self.folder(id) else { return Ok(None) };
        tokio::task::spawn_blocking(move || {
            Ok(match tail(&folder, Find::End)? {
                Tail::Idle(row) => Some(row),
                _ => None,
            })
        }).await?
    }

    // Queue recovery cannot assume the last header write succeeded, even
    // while the disk is still full and repair cannot write it again.
    pub(crate) async fn last_succeeded(&self, id: &str) -> io::Result<bool> {
        let Some(folder) = self.folder(id) else { return Ok(false) };
        let id = id.to_owned();
        tokio::task::spawn_blocking(move || {
            let Some(header) = read_header(&folder, &id)? else { return Ok(false) };
            if let Tail::Idle(idle) = tail(&folder, Find::End)?
                && missing_outcome(&folder, &header, &idle)?
            {
                return Ok(idle["outcome"] == "succeeded");
            }
            Ok(header.outcome() == Some("succeeded"))
        }).await?
    }

    async fn repair_idle(&self, id: &str, idle: Value) -> io::Result<bool> {
        // Check again under the conversation lock. A later turn or an edit
        // might have replaced this end while the repair was waiting.
        self.mutate_existing_with_access(id, false, move |folder, header| {
            if !matches!(tail(folder, Find::End)?, Tail::Idle(last) if last == idle) {
                return Ok(false);
            }
            let outcome = missing_outcome(folder, &header, &idle)?;
            let totals = missing_usage(&header, &idle);
            if !outcome && totals.is_none() { return Ok(false) }
            let mut fields = header.into_fields();
            if outcome {
                fields.insert("outcome".into(), idle["outcome"].clone());
            }
            if let Some(totals) = totals {
                Bills::install(&mut fields, totals);
            }
            let time = fields.entry("time").or_insert_with(|| json!({}));
            if let Some(time) = time.as_object_mut() {
                time.insert("idle".into(), idle["time"]["created"].clone());
            }
            files::write_atomic_confirmed(&folder.join("session.json"),
                &serde_json::to_vec(&super::FORMAT.encode(fields))?)?;
            Ok(true)
        }).await.map(Option::unwrap_or_default)
    }

    /// A turn the resident stopped in the middle of (it quit, or was
    /// replaced and the next couldn't take the turn up): its steps closed,
    /// its tools stopped, and its end marked interrupted. A summary that
    /// waited for it is dropped, unless it was held for the next resident.
    /// Whether anything changed.
    pub async fn repair(&self, id: &str) -> io::Result<bool> {
        self.recover_child_end(id).await?;
        let open = match self.tail(id, Find::Interrupted).await? {
            Tail::Open(open) => open,
            Tail::Idle(idle) => return self.repair_idle(id, idle).await,
            Tail::Empty => return Ok(false),
        };
        let mut bills = Bills::default();
        for row in std::iter::once(&open.start).chain(&open.rows) {
            if row["time"]["usageSession"].is_null() && let Some(id) = row["id"].as_str() {
                bills.restore(id, row);
            }
        }
        let Some(header) = self.read(id).await? else { return Ok(false) };
        let totals = bills.through(header.shared_fields());
        let mut rows = open.rows;
        let mut changed = close_rows(&mut rows);
        let at = rows
            .last()
            .or(Some(&open.start))
            .and_then(|row| {
                row["time"]["completed"]
                    .as_u64()
                    .or_else(|| row["time"]["created"].as_u64())
            })
            // An undated turn didn't become active when we repaired it.
            // Zero leaves it undated for the decision to resume its line.
            .unwrap_or(0);
        changed.push(json!({
            "type":"idle", "id":SessionStore::make_id("msg")?, "time":{"created":at},
            "outcome":"interrupted", "reason":"restart",
            "metadata":{"kuvo":{"usageThrough":totals, "interruptedTurn":open.start["id"]}},
        }));
        self.edit_line(id, |line| {
            let before = line.inputs.len();
            line.inputs
                .retain(|input| !input.is_compaction() || input.held);
            ((), line.inputs.len() != before)
        })
        .await?;
        if !self.write_rows(id, changed).await? {
            return Ok(false);
        }
        self.change_header(id, move |header| {
            header.insert("outcome".into(), json!("interrupted"));
            Bills::install(header, &totals);
            let time = header.entry("time").or_insert_with(|| json!({}));
            if let Some(time) = time.as_object_mut() {
                time.insert("idle".into(), json!(at));
            }
        })
        .await
    }

    /// Take rows out of a conversation's transcript.
    pub async fn remove_messages(&self, id: &str, ids: Vec<String>) -> io::Result<bool> {
        if ids.is_empty() {
            return Ok(true);
        }
        self.mutate_existing(id, move |folder| {
            let file = folder.join(TRANSCRIPT);
            if !file.try_exists()? {
                return Ok(());
            }
            let _rewriting = super::rewrites::begin(folder);
            let mut db = super::open_transcript(&file)?;
            let transaction = db.transaction().map_err(io::Error::other)?;
            for id in &ids {
                transaction
                    .execute("DELETE FROM message WHERE id = ?1", [id])
                    .map_err(io::Error::other)?;
            }
            transaction.commit().map_err(io::Error::other)?;
            let mut agent = super::read_agent(folder)?;
            if super::handover::receipts::remove(&mut agent, &ids.iter().map(String::as_str).collect()) {
                kuvo_store::files::write_atomic(&folder.join("agent.json"), &serde_json::to_vec(&agent)?)?;
            }
            Ok(())
        })
        .await
    }
}

fn tail(folder: &Path, find: Find) -> io::Result<Tail> {
    let file = folder.join(TRANSCRIPT);
    let mut after = Vec::new();
    let interrupted = |rows: &mut Vec<Value>| {
        if !matches!(find, Find::Interrupted) { return None; }
        let start = rows.iter().rposition(begins_turn)?;
        rows.truncate(start + 1);
        let start = rows.pop()?;
        rows.reverse();
        Some(Tail::Open(OpenTurn { start, rows: std::mem::take(rows) }))
    };
    let mut visit = |row: Value| -> Option<Tail> {
        // A card answer can be appended after crash repair. Like other
        // notices it neither opens a turn nor hides the last turn's end.
        if row["type"] == "synthetic" && row["metadata"]["kuvo"]["notice"] == true {
            return None;
        }
        if row["type"] == "idle" {
            return interrupted(&mut after).or(Some(Tail::Idle(row)));
        }
        if matches!(find, Find::End) {
            // A setting can change between turns. Its notice neither starts
            // a turn nor makes an old queue recent again.
            if matches!(row["type"].as_str(), Some("model-switched" | "agent-switched" | "system")) {
                return None;
            }
            return Some(Tail::Empty);
        }
        if let Find::Start(exact) = &find
            && begins_turn(&row) && exact.as_deref().is_none_or(|id| row["id"].as_str() == Some(id))
        {
            after.reverse();
            return Some(Tail::Open(OpenTurn {
                start: row,
                rows: std::mem::take(&mut after),
            }));
        }
        after.push(row);
        None
    };
    if file.try_exists()? {
        let db =
            sqlite::open_agent_index(&file, Duration::from_secs(1)).map_err(io::Error::other)?;
        let mut statement = db
            .prepare("SELECT body FROM message ORDER BY position DESC")
            .map_err(io::Error::other)?;
        let mut rows = statement.query([]).map_err(io::Error::other)?;
        while let Some(row) = rows.next().map_err(io::Error::other)? {
            let body: String = row.get(0).map_err(io::Error::other)?;
            if let Some(found) = visit(serde_json::from_str(&body)?) {
                return Ok(found);
            }
        }
        return Ok(interrupted(&mut after).unwrap_or(Tail::Empty));
    }
    let Some(bytes) = files::read(&folder.join("messages.json"))? else {
        return Ok(Tail::Empty);
    };
    let rows: Vec<Value> = serde_json::from_slice(&bytes)
        .map_err(|error| io::Error::new(ErrorKind::InvalidData, error))?;
    for row in rows.into_iter().rev() {
        if let Some(found) = visit(row) {
            return Ok(found);
        }
    }
    Ok(interrupted(&mut after).unwrap_or(Tail::Empty))
}

/// Close what a turn cut short left open: its steps, and the tools, commands
/// and summaries under way in it. The rows that changed.
pub(crate) fn close_rows(rows: &mut [Value]) -> Vec<Value> {
    let mut changed = Vec::new();
    for row in rows.iter_mut() {
        let mut touched = false;
        match row["type"].as_str() {
            Some("assistant") => {
                if row["time"]["completed"].is_null() {
                    let at = row["time"]["streamed"]
                        .as_u64()
                        .or_else(|| row["time"]["created"].as_u64());
                    row["time"]["completed"] = json!(at);
                    touched = true;
                }
                if let Some(parts) = row["content"].as_array_mut() {
                    for part in parts {
                        let status = part["state"]["status"].as_str();
                        if part["type"] != "tool"
                            || !matches!(status, Some("running" | "streaming"))
                        {
                            continue;
                        }
                        let running = status == Some("running");
                        let mut state = json!({
                            "status":"error",
                            "input": if running { part["state"]["input"].clone() } else { json!({}) },
                            "error":{"type":"aborted","message":"Stopped."},
                            "content":[],
                        });
                        if running && !part["state"]["metadata"].is_null() {
                            state["metadata"] = part["state"]["metadata"].clone();
                        }
                        part["state"] = state;
                        touched = true;
                    }
                }
            }
            Some("compaction" | "shell") if row["status"] == "running" => {
                row["status"] = json!("failed");
                row["time"]["completed"] = row["time"]["created"].clone();
                touched = true;
            }
            _ => {}
        }
        if touched {
            changed.push(row.clone());
        }
    }
    changed
}
