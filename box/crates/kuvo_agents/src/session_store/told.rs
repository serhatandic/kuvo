//! Which of a conversation's rows say what can be edited: those written by someone, and its
//! summaries. Kept for the pages read next, so one far back costs no more than the newest: only
//! what was added since is looked through again.

use std::{
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
};

use kuvo_store::message_scan::{MessageScan, Scanned};
use memchr::memmem;
use serde_json::Value;

use super::{SessionStore, rewrites, snapshot_notes::{Marks, written_by_you}};

/// How many conversations' rows are kept.
const KEPT: usize = 16;

#[derive(Clone, Debug)]
pub(super) struct Told {
    pub(super) position: i64,
    pub(super) id: Box<str>,
    /// When a user row was written.
    pub(super) at: Option<u64>,
    pub(super) kind: Kind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Yours,
    /// Another agent's letter, a wake-up, the box's note.
    NotYours,
    /// One that didn't fail (one under way may yet be kept).
    Summary,
}

/// Oldest first, up to row `through`, good while the conversation's `rewrites` are these. (Never the
/// newest row: that one can be written again without counting as a change.)
struct Kept {
    rewrites: u64,
    through: i64,
    rows: Arc<Vec<Told>>,
}

/// One conversation's, held while its rows are looked through: whoever else asks waits for that.
type Slot = Arc<tokio::sync::Mutex<Option<Kept>>>;

/// By folder, the last used last.
#[derive(Clone, Default)]
pub(super) struct ToldRows {
    kept: Arc<Mutex<Vec<(PathBuf, Slot)>>>,
    /// How many rows were looked through.
    #[cfg(test)]
    looked: Arc<std::sync::atomic::AtomicI64>,
}

impl ToldRows {
    fn slot(&self, folder: &Path) -> Slot {
        let mut all = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        let slot = all.iter().position(|(of, _)| of == folder).map(|at| all.remove(at).1).unwrap_or_default();
        all.push((folder.to_owned(), slot.clone()));
        let over = all.len().saturating_sub(KEPT);
        all.drain(..over);
        slot
    }
}

#[derive(Default)]
struct Looking(Mutex<(i64, Vec<Told>)>);

impl MessageScan for Looking {
    /// (Read here as it's kept: a message that waits for its agent counts, though no page has it.)
    fn wants(&self, position: i64, body: &[u8]) -> bool {
        let told = (memmem::find(body, br#""user""#).is_some() || memmem::find(body, br#""compaction""#).is_some()).then(|| told(position, body)).flatten();
        let mut found = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        found.0 = found.0.max(position);
        found.1.extend(told);
        false
    }

    fn take(&self, _: i64, _: Value) {}

    fn stopped(&self) -> bool {
        false
    }
}

fn told(position: i64, body: &[u8]) -> Option<Told> {
    let row: Value = serde_json::from_slice(body).ok()?;
    let kind = match row["type"].as_str()? {
        "user" if written_by_you(&Marks::of(row.pointer("/metadata/kuvo")), row["text"].as_str().unwrap_or_default()) => Kind::Yours,
        "user" => Kind::NotYours,
        "compaction" if row["status"] != "failed" => Kind::Summary,
        _ => return None,
    };
    Some(Told { position, id: row["id"].as_str()?.into(), at: row["time"]["created"].as_u64(), kind })
}

impl SessionStore {
    /// None: there's no telling just now (its rows are being changed), or no such conversation.
    pub(super) async fn told(&self, id: &str) -> io::Result<Option<Arc<Vec<Told>>>> {
        let Some(folder) = self.folder(id) else { return Ok(None) };
        let slot = self.told_rows.slot(&folder);
        let mut kept = slot.lock().await;
        let Some(now) = rewrites::now(&folder) else { return Ok(None) };
        let before = kept.as_ref().filter(|kept| kept.rewrites == now);
        let (through, mut rows) = before.map_or((-1, Arc::default()), |kept| (kept.through, kept.rows.clone()));
        let looking = Arc::new(Looking::default());
        // (A pending edit's rows aren't read: nothing can be edited then either.)
        if self.scan_messages(id, Scanned::After(through), looking.clone()).await?.is_none() {
            return Ok(None);
        }
        let (last, mut new) = std::mem::take(&mut *looking.0.lock().unwrap_or_else(PoisonError::into_inner));
        #[cfg(test)]
        self.told_rows.looked.fetch_add(last - through, std::sync::atomic::Ordering::SeqCst);
        if !new.is_empty() {
            new.sort_unstable_by_key(|row| row.position);
            Arc::make_mut(&mut rows).extend(new);
        }
        if rewrites::now(&folder) != Some(now) {
            return Ok(None);
        }
        let through = through.max(last - 1);
        let settled = match rows.last() {
            Some(newest) if newest.position > through => Arc::new(rows[..rows.len() - 1].to_vec()),
            _ => rows.clone(),
        };
        *kept = Some(Kept { rewrites: now, through, rows: settled });
        Ok(Some(rows))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use crate::session_store::{MessageOrder, SessionStore};

    const ID: &str = "ses_told";

    fn yours(n: usize) -> Value {
        json!({ "type": "user", "id": format!("msg_{n:03}"), "time": { "created": n }, "text": format!("Part {n}") })
    }

    fn step(n: usize) -> Value {
        json!({ "type": "assistant", "id": format!("msg_{n:03}"), "time": { "created": n }, "content": [{ "type": "text", "text": "a \"user\" said so" }] })
    }

    fn summary(n: usize, status: &str) -> Value {
        json!({ "type": "compaction", "id": format!("msg_{n:03}"), "time": { "created": n }, "status": status })
    }

    async fn editable(store: &SessionStore, all: usize) -> Vec<String> {
        let mut rows = store.message_page(ID, None, all as u32, MessageOrder::OldestFirst).await.unwrap().unwrap().messages;
        store.mark_editable(ID, &mut rows, MessageOrder::OldestFirst).await;
        let marked: Vec<String> = rows.iter().filter(|row| row["canEdit"] == true).map(|row| row["id"].as_str().unwrap().to_owned()).collect();
        // The same as each is told on its own, from its rows.
        for row in rows.iter().filter(|row| row["type"] == "user") {
            let id = row["id"].as_str().unwrap();
            assert_eq!(store.edit_available(ID, id, true).await.unwrap(), marked.iter().any(|marked| marked == id), "{id}");
        }
        marked
    }

    // What a page says can be edited, from what's kept of the rows before it, stays what the edit
    // itself goes by: as rows are added, as the newest is written again, and as an earlier one is.
    #[tokio::test]
    async fn a_page_says_what_can_be_edited_as_the_edit_does() {
        let temp = tempfile::tempdir().unwrap();
        let store = SessionStore::new(temp.path().to_owned());
        let header = json!({ "id": ID, "time": { "created": 1 }, "location": { "directory": temp.path() } });
        store.create(header.as_object().unwrap().clone()).await.unwrap();
        let mut letter = yours(3);
        letter["metadata"] = json!({ "kuvo": { "wake": { "summary": "Check" } } });
        store.write_messages(ID, vec![yours(1), step(2), letter, step(4), yours(5)]).await.unwrap();
        assert_eq!(editable(&store, 9).await, ["msg_001", "msg_005"]);
        store.write_messages(ID, vec![step(6), summary(7, "running")]).await.unwrap();
        assert!(editable(&store, 9).await.is_empty());
        // (The newest row, written again.)
        store.write_messages(ID, vec![summary(7, "failed")]).await.unwrap();
        assert_eq!(editable(&store, 9).await, ["msg_001", "msg_005"]);
        store.write_messages(ID, vec![summary(8, "completed"), yours(9)]).await.unwrap();
        assert_eq!(editable(&store, 9).await, ["msg_009"]);
        store.remove_messages(ID, vec!["msg_008".into()]).await.unwrap();
        assert_eq!(editable(&store, 9).await, ["msg_001", "msg_005", "msg_009"]);
    }

    // A page round a message asks twice at once, for the rows before it and those after.
    #[tokio::test]
    async fn asked_twice_at_once_its_rows_are_looked_through_once() {
        let temp = tempfile::tempdir().unwrap();
        let store = SessionStore::new(temp.path().to_owned());
        let header = json!({ "id": ID, "time": { "created": 1 }, "location": { "directory": temp.path() } });
        store.create(header.as_object().unwrap().clone()).await.unwrap();
        store.write_messages(ID, (1..=900).map(yours).collect()).await.unwrap();
        for _ in 0..5 {
            let (one, other) = tokio::join!(store.told(ID), store.told(ID));
            assert_eq!((one.unwrap().unwrap().len(), other.unwrap().unwrap().len()), (900, 900));
        }
        let looked = store.told_rows.looked.load(std::sync::atomic::Ordering::SeqCst);
        assert!(looked < 1000, "all of them once, then only the newest: {looked}");
    }
}
