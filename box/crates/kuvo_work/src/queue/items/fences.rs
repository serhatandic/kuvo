//! Preserve the address and creation receipt of items whose deleted rows expire.

use super::*;
use std::collections::HashSet;

pub(super) const RETAIN_DELETED: i64 = 30 * 86_400_000;

#[derive(Clone, Copy)]
pub(super) enum Fence {
    Deleted,
    Departed,
}

impl Fence {
    pub(super) fn path(self, store: &Store, id: &str) -> PathBuf {
        let family = match self {
            Self::Deleted => "edit-deletions",
            Self::Departed => "edit-departures",
        };
        store
            .root
            .parent()
            .expect("Work Queue under run")
            .join("owned-data")
            .join(family)
            .join(format!("{}.json", key(json!([id]))))
    }
}

pub(super) struct Compaction {
    expired: HashSet<String>,
    owners: Vec<String>,
    sync_mentions: Option<std::collections::HashMap<String, u32>>,
}

impl Compaction {
    fn new(expired: HashSet<String>, owners: Vec<String>) -> Self {
        // No mention sync: an ordinary write gives out no number, so nothing unbound can bind.
        // (A write that does says so, with `numbered`.)
        Self {
            expired,
            owners,
            sync_mentions: None,
        }
    }

    /// The write gives out a number, or brings back an item that has one: after it, mentions of
    /// that number bind to its item. `before` is the queue as it was, so only a number that is new
    /// to it binds. The sync reads the whole queue, so it starts only here, and only while some
    /// mention is still unbound (#5611).
    pub(super) fn numbered(&mut self, before: &[Item]) {
        self.sync_mentions = crate::queue::mentions::before_numbering(before);
    }

    /// Whether `finish` will bind mentions after the write.
    #[cfg(test)]
    fn syncs_mentions(&self) -> bool {
        self.sync_mentions.is_some()
    }
}

/// Where the small reply record for `operation` lives: one file by operation ID, so a replay
/// reads one record rather than scanning every deleted item's fence.
pub(super) fn reply_path(store: &Store, operation: &str) -> PathBuf {
    store
        .root
        .parent()
        .expect("Work Queue under run")
        .join("owned-data")
        .join("edit-deletions")
        .join(format!("{}.json", key(json!(["toolReply", operation]))))
}

/// Keep each tool reply under its operation ID as well as in the item's fence, so a retry after
/// compaction is one file read.
pub(crate) fn write_tool_replies(
    store: &Store,
    id: &str,
    replies: &Value,
) -> Result<(), Refusal> {
    let Some(replies) = replies.as_object() else { return Ok(()) };
    let run = store.root.parent().expect("Work Queue under run");
    for (operation, reply) in replies {
        let record = Fields::from_iter([
            ("id".into(), id.to_owned().into()),
            ("operation".into(), operation.clone().into()),
            ("reply".into(), reply.clone()),
        ]);
        let bytes = serde_json::to_vec(&RECEIPT.encode(record)).map_err(internal)?;
        files::write_atomic_through(&reply_path(store, operation), &bytes, run)
            .map_err(Error::from)
            .map_err(storage_refusal)?;
    }
    Ok(())
}

fn unreadable_once(path: &Path, why: &dyn std::fmt::Display) {
    static LOGGED: std::sync::OnceLock<std::sync::Mutex<HashSet<PathBuf>>> =
        std::sync::OnceLock::new();
    let told = LOGGED.get_or_init(|| std::sync::Mutex::new(HashSet::new()));
    let mut told = told.lock().unwrap_or_else(|poison| poison.into_inner());
    if told.insert(path.to_owned()) {
        eprintln!(
            "Kuvo Work Queue skipped an unreadable fence file {}: {why}",
            path.display()
        );
    }
}

/// A tool call's saved result on an item whose deleted row has been compacted.
pub(crate) fn fenced_reply(
    store: &Store,
    operation: &str,
) -> Result<Option<(Value, String)>, Refusal> {
    let path = reply_path(store, operation);
    let record = match RECEIPT.read(&path) {
        Ok(Some(record)) => record.fields,
        Ok(None) => return Ok(None),
        Err(error) => {
            unreadable_once(&path, &error);
            return Ok(None);
        }
    };
    if record.get("operation").and_then(Value::as_str) != Some(operation) {
        return Ok(None);
    }
    let Some(id) = record.get("id").and_then(Value::as_str) else {
        return Ok(None);
    };
    let Some(reply) = record.get("reply") else {
        return Ok(None);
    };
    if let Err(error) = files::seal_file(&path) {
        unreadable_once(&path, &error);
        return Ok(None);
    }
    Ok(Some((reply.clone(), id.to_owned())))
}

impl Writer {
    pub(super) fn fence(&self, family: Fence, id: &str) -> Result<Option<Fields>, Refusal> {
        RECEIPT
            .read(&family.path(&self.store, id))
            .map(|record| record.map(|record| record.fields))
            .map_err(Error::from)
            .map_err(storage_refusal)
    }

    pub(super) fn changes(&self, now: i64) -> Result<(Arc<Vec<Item>>, Compaction), Refusal> {
        let (owners, mut items) = self.strict_items(now)?;
        let mut expired = HashSet::new();
        for item in items.iter() {
            if !item
                .removed
                .as_ref()
                .is_some_and(|stamp| now as f64 - stamp.at > RETAIN_DELETED as f64)
            {
                continue;
            }
            let path = Fence::Deleted.path(&self.store, &item.id);
            let mut record = Fields::from_iter([
                ("id".into(), item.id.clone().into()),
                ("queue".into(), item.owner.clone().into()),
                ("at".into(), item.saved["removed"]["at"].clone()),
            ]);
            if let Some(receipt) = item.saved.get("creationReceipt") {
                record.insert("creationReceipt".into(), receipt.clone());
            }
            // A tool result stays replayable after the deleted item's row is compacted away.
            if let Some(replies) = item.saved.get("toolReplies") {
                record.insert("toolReplies".into(), replies.clone());
            }
            // Validate any existing fence before replacing it. Retain the fence even if the mutation is refused.
            self.fence(Fence::Deleted, &item.id)?;
            let bytes = serde_json::to_vec(&RECEIPT.encode(record)).map_err(internal)?;
            let run = self.store.root.parent().expect("Work Queue under run");
            files::write_atomic_through(&path, &bytes, run)
                .map_err(Error::from)
                .map_err(storage_refusal)?;
            if let Some(replies) = item.saved.get("toolReplies") {
                write_tool_replies(&self.store, &item.id, replies)?;
            }
            expired.insert(item.id.clone());
        }
        if !expired.is_empty() {
            Arc::make_mut(&mut items).retain_mut(|item| {
                if expired.contains(&item.id) {
                    return false;
                }
                // (Only one that links to them is copied to be changed.)
                if pruned(&item.saved, &expired) {
                    prune(Arc::make_mut(&mut item.saved), &expired);
                    item.digest = Default::default();
                }
                true
            });
        }
        Ok((items, Compaction::new(expired, owners)))
    }
    /// Only the rows whose unbound index changed need writing. This
    /// runs on the disk worker, under the caller's existing queue lock.
    pub(super) fn sync_mentions(
        &self,
        now: i64,
        before: &std::collections::HashMap<String, u32>,
    ) -> Result<(), Refusal> {
        let all = self.store.kept().map_err(storage_refusal)?;
        let updates = crate::queue::mentions::sync_indexes(&all, before);
        let mut documents = std::collections::BTreeMap::new();
        let mut refused = HashSet::new();
        for (at, index) in updates {
            let item = &all[at];
            if refused.contains(&item.owner) {
                continue;
            }
            if !documents.contains_key(&item.owner) && self.admit(&item.owner).is_err() {
                refused.insert(item.owner.clone());
                continue;
            }
            let document = self.document(&mut documents, &item.owner, now)?;
            if let Some(row) = document
                .items
                .find_mut(|row| row["id"] == item.id)
                .and_then(Value::as_object_mut)
            {
                row.insert("mentionIndex".into(), json!(index));
                row.remove("mentionLinks");
            }
        }
        for document in documents.into_values() {
            document.save(&self.store).map_err(storage_refusal)?;
        }
        Ok(())
    }
}

impl Compaction {
    pub(super) fn finish(self, writer: &Writer, now: i64) -> Result<(), Refusal> {
        if self.expired.is_empty() {
            return if let Some(before) = self.sync_mentions {
                writer.sync_mentions(now, &before)
            } else {
                Ok(())
            };
        }
        for owner in &self.owners {
            let mut document = writer.read_owner(owner, now)?;
            let before = document.items.len();
            document
                .items
                .retain(|row| !expired(&self.expired, &row["id"]));
            let mut changed = document.items.len() != before;
            for row in document.items.iter_mut().filter_map(Value::as_object_mut) {
                changed |= prune(row, &self.expired);
            }
            if changed {
                document.save(&writer.store).map_err(storage_refusal)?;
            }
        }
        let parent = writer.store.root.join("files");
        if let Ok(resolved) = parent.canonicalize()
            && resolved.parent() == writer.store.root.canonicalize().ok().as_deref()
            && resolved.file_name() == parent.file_name()
        {
            for id in self.expired {
                let path = parent.join(id);
                let result = match fs::symlink_metadata(&path) {
                    Ok(meta) if !meta.is_dir() => files::remove_file_synced(&path),
                    _ => files::remove_tree_synced(&path),
                };
                result.map_err(Error::from).map_err(storage_refusal)?;
            }
        }
        if let Some(before) = self.sync_mentions {
            writer.sync_mentions(now, &before)?;
        }
        Ok(())
    }
}

fn expired(ids: &HashSet<String>, id: &Value) -> bool {
    id.as_str().is_some_and(|id| ids.contains(id))
}

/// Whether `prune` would change `row`.
fn pruned(row: &Fields, ids: &HashSet<String>) -> bool {
    row.get("relations").and_then(Value::as_array)
        .is_some_and(|links| links.is_empty() || links.iter().any(|link| expired(ids, &link["item"])))
}

fn prune(row: &mut Fields, ids: &HashSet<String>) -> bool {
    let Some(links) = row.get_mut("relations").and_then(Value::as_array_mut) else {
        return false;
    };
    let before = links.len();
    links.retain(|link| !expired(ids, &link["item"]));
    if links.is_empty() {
        row.remove("relations");
        true
    } else {
        links.len() != before
    }
}

#[cfg(test)]
mod scenarios {
    use super::*;
    use crate::queue::mentions::{before_numbering, sync_indexes};

    fn item(id: &str, number: u32, body: &str, mention: Option<Value>) -> Item {
        let mut row = json!({
            "id": id, "owner": "usr_you", "number": number, "title": id, "body": body,
            "status": "todo", "order": number,
            "created": {"at": 1, "by": {"user": true}}, "updated": {"at": 1, "by": {"user": true}},
        });
        if let Some(mention) = mention {
            let targets: Vec<_> = mention["item"].as_str().into_iter().collect();
            row["mentionIndex"] = json!({"body": [mention], "notes": [], "targets": targets});
        }
        Item::read("usr_you", &row).expect("a queue item")
    }

    fn queue(bound: bool) -> Vec<Item> {
        let mention = if bound {
            json!({"start": 4, "end": 9, "number": 9000, "item": "wqi_BBBBBBBBBBBBBBBBBBBB"})
        } else {
            json!({"start": 4, "end": 9, "number": 9000})
        };
        let mut items = vec![item("wqi_AAAAAAAAAAAAAAAAAAAA", 1, "See #9000", Some(mention))];
        if bound {
            items.push(item("wqi_BBBBBBBBBBBBBBBBBBBB", 9000, "The target", None));
        }
        items
    }

    #[test]
    fn a_compacted_deleted_items_tool_reply_is_found_by_its_operation() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        let id = "wqi_AAAAAAAAAAAAAAAAAAAA";
        let reply = json!({"isError": false, "text": "Added #11 \"Old item\" as Todo."});
        assert!(write_tool_replies(&store, id, &json!({"expired-add": reply.clone()})).is_ok());
        assert_eq!(fenced_reply(&store, "expired-add").ok().flatten(), Some((reply, id.to_owned())));
        assert_eq!(fenced_reply(&store, "another-operation").ok().flatten(), None);
    }

    #[test]
    fn a_damaged_fence_file_is_skipped_and_a_damaged_reply_is_no_match() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        let id = "wqi_AAAAAAAAAAAAAAAAAAAA";
        let reply = json!({"isError": false, "text": "Added #11 \"Old item\" as Todo."});
        assert!(write_tool_replies(&store, id, &json!({"good-operation": reply.clone()})).is_ok());
        let root = store.root.parent().unwrap().join("owned-data");
        for family in ["edit-deletions", "edit-departures"] {
            let folder = root.join(family);
            fs::create_dir_all(&folder).unwrap();
            fs::write(folder.join("!damaged.json"), b"not a fence").unwrap();
            fs::write(folder.join("zzz-future.json"), br#"{"formatVersion":999}"#).unwrap();
        }
        // Other damaged files are never read: the one reply record answers.
        assert_eq!(fenced_reply(&store, "good-operation").ok().flatten(), Some((reply, id.to_owned())));
        // A damaged reply record itself is a miss, never an error that blocks the write.
        let broken = reply_path(&store, "bad-operation");
        fs::create_dir_all(broken.parent().unwrap()).unwrap();
        fs::write(&broken, b"not a record").unwrap();
        assert_eq!(fenced_reply(&store, "bad-operation").ok().flatten(), None);
        assert_eq!(fenced_reply(&store, "bad-operation").ok().flatten(), None, "called again without failing");
    }

    #[test]
    fn an_ordinary_write_does_not_read_the_whole_queue_again_for_an_unbound_mention() {
        let items = queue(false);
        assert!(
            before_numbering(&items).is_some(),
            "a saved mention of #9000 is unbound: this is what started the sync on every write"
        );
        let ordinary = Compaction::new(HashSet::new(), Vec::new());
        assert!(!ordinary.syncs_mentions());
    }

    #[test]
    fn a_write_that_gives_a_number_binds_a_mention_of_it() {
        let items = queue(false);
        let mut creating = Compaction::new(HashSet::new(), Vec::new());
        creating.numbered(&items);
        assert!(creating.syncs_mentions());
        // The new item takes #9000: only a number new since `before` binds.
        let mut after = items.clone();
        after.push(item("wqi_BBBBBBBBBBBBBBBBBBBB", 9000, "The target", None));
        let before = before_numbering(&items).expect("an unbound mention");
        let bound = sync_indexes(&after, &before);
        assert_eq!(bound.len(), 1);
        assert_eq!(bound[0].0, 0, "the mentioning item's index is rewritten");
    }

    #[test]
    fn a_number_given_with_nothing_unbound_syncs_nothing() {
        let mut creating = Compaction::new(HashSet::new(), Vec::new());
        creating.numbered(&queue(true));
        assert!(!creating.syncs_mentions());
    }
}
