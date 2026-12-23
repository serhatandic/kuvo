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

#[derive(Default)]
pub(super) struct Compaction {
    sync_mentions: Option<std::collections::HashMap<String, u32>>,
}

impl Compaction {
    /// The write gives out a number, or brings back an item that has one: after it, mentions of
    /// that number bind to its item. `before` is the queue as it was, so only a number that is new
    /// to it binds. The sync reads the whole queue, so it starts only here, and only while some
    /// mention is still unbound (#5611).
    pub(super) fn numbered(&mut self, before: &[Arc<Item>]) {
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

    pub(super) fn changes(&self, now: i64) -> Result<(Items, Compaction), Refusal> {
        Ok((self.strict_items(now)?, Compaction::default()))
    }

    /// Expiration has its own write. Ordinary edits never walk unrelated
    /// owners or wait with the queue locked for attachment trees to go.
    pub(super) fn expire_deleted(&self, now: i64) -> Result<(), Refusal> {
        let due = |item: &Item| item.removed.as_ref()
            .is_some_and(|stamp| now as f64 - stamp.at > RETAIN_DELETED as f64);
        if !self.store.shared_items().is_ok_and(|items| items.iter().any(|item| due(item))) {
            return Ok(());
        }
        let guard = lock_queue(&self.store).map_err(storage_refusal)?;
        // (What's due is looked up now: one brought back meanwhile is kept, with no receipt that
        // would shut it out.)
        let folder = self.store.root.join("queues");
        let files: Vec<_> = self.strict_items(now)?.iter().filter(|item| due(item))
            .flat_map(|item| storage::files_of(&folder, &item.owner, [item.id.as_str()])).collect();
        crate::queue::memory::plan_from(files.iter().map(PathBuf::as_path)).map_err(storage_refusal)?;
        let items = self.strict_items(now)?;
        let mut gone = HashSet::new();
        let mut receipts = Vec::new();
        for item in items.iter().filter(|item| due(item)) {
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
            if self.fence(Fence::Deleted, &item.id)?.is_none() {
                receipts.push(path.clone());
            }
            let bytes = serde_json::to_vec(&RECEIPT.encode(record)).map_err(internal)?;
            let run = self.store.root.parent().expect("Work Queue under run");
            files::write_atomic_through(&path, &bytes, run)
                .map_err(Error::from)
                .map_err(storage_refusal)?;
            if let Some(replies) = item.saved.get("toolReplies") {
                write_tool_replies(&self.store, &item.id, replies)?;
            }
            gone.insert(item.id.clone());
        }
        if gone.is_empty() { return Ok(()); }
        storage::kill::reached(&self.store.root, "receipts");
        let owners = items.iter().filter(|item| gone.contains(&item.id) || pruned(&item.saved, &gone))
            .map(|item| item.owner.as_str()).collect::<std::collections::BTreeSet<_>>();
        let mut documents = Vec::new();
        for owner in owners {
            let mut document = self.read_owner(owner, now)?;
            document.items.retain(|row| !expired(&gone, &row["id"]));
            for row in document.items.iter_mut().filter_map(Value::as_object_mut) {
                prune(row, &gone);
            }
            documents.push(document);
        }
        if let Err(error) = Document::save_all(&self.store, documents) {
            // (None went, so none keeps a receipt that would shut it out once it's brought back,
            // unless their going is still to be finished.)
            if !crate::queue::copies::files::transition_pending(&self.store).map_err(storage_refusal)? {
                for path in receipts {
                    files::remove_file_synced(&path).map_err(Error::from).map_err(storage_refusal)?;
                }
            }
            // (Another program changed one of them just now: the next write looks again.)
            return if matches!(error, Error::Busy) { Ok(()) } else { Err(storage_refusal(error)) };
        }
        drop(guard);
        let parent = self.store.root.join("files");
        if let Ok(resolved) = parent.canonicalize()
            && resolved.parent() == self.store.root.canonicalize().ok().as_deref()
            && resolved.file_name() == parent.file_name()
        {
            for id in gone {
                let path = parent.join(id);
                let result = match fs::symlink_metadata(&path) {
                    Ok(meta) if !meta.is_dir() => files::remove_file_synced(&path),
                    _ => files::remove_tree_synced(&path),
                };
                result.map_err(Error::from).map_err(storage_refusal)?;
            }
        }
        Ok(())
    }

    /// Only the rows whose unbound index changed need writing. This
    /// runs on the disk worker, under the caller's existing queue lock.
    pub(super) fn sync_mentions(
        &self,
        now: i64,
        before: &std::collections::HashMap<String, u32>,
    ) -> Result<(), Refusal> {
        let all = self.store.shared_items().map_err(storage_refusal)?;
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
        Document::save_all(&self.store, documents.into_values()).map_err(storage_refusal)
    }
}

impl Compaction {
    pub(super) fn finish(self, writer: &Writer, now: i64) -> Result<(), Refusal> {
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

    fn queue(bound: bool) -> Vec<Arc<Item>> {
        let mention = if bound {
            json!({"start": 4, "end": 9, "number": 9000, "item": "wqi_BBBBBBBBBBBBBBBBBBBB"})
        } else {
            json!({"start": 4, "end": 9, "number": 9000})
        };
        let mut items = vec![item("wqi_AAAAAAAAAAAAAAAAAAAA", 1, "See #9000", Some(mention))];
        if bound {
            items.push(item("wqi_BBBBBBBBBBBBBBBBBBBB", 9000, "The target", None));
        }
        items.into_iter().map(Arc::new).collect()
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
        let ordinary = Compaction::default();
        assert!(!ordinary.syncs_mentions());
    }

    #[test]
    fn a_write_that_gives_a_number_binds_a_mention_of_it() {
        let items = queue(false);
        let mut creating = Compaction::default();
        creating.numbered(&items);
        assert!(creating.syncs_mentions());
        // The new item takes #9000: only a number new since `before` binds.
        let mut after = items.clone();
        after.push(item("wqi_BBBBBBBBBBBBBBBBBBBB", 9000, "The target", None).into());
        let before = before_numbering(&items).expect("an unbound mention");
        let bound = sync_indexes(&after, &before);
        assert_eq!(bound.len(), 1);
        assert_eq!(bound[0].0, 0, "the mentioning item's index is rewritten");
    }

    #[test]
    fn a_number_given_with_nothing_unbound_syncs_nothing() {
        let mut creating = Compaction::default();
        creating.numbered(&queue(true));
        assert!(!creating.syncs_mentions());
    }
}
