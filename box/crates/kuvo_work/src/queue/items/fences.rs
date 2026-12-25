//! Preserve the address and creation receipt of items whose deleted rows expire.

use super::*;
use std::collections::HashSet;

pub(super) const RETAIN_DELETED: i64 = 30 * 86_400_000;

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

/// A tool call's saved result on an item whose deleted row has been compacted.
pub(crate) fn fenced_reply(store: &Store, operation: &str) -> Result<Option<(Value, String)>, Refusal> {
    let Some(mut record) = store.fence(Fence::Reply, operation).map_err(storage_refusal)? else { return Ok(None) };
    Ok(record["id"].as_str().map(str::to_owned).map(|id| (record["reply"].take(), id)))
}

/// Keeps what a deleted item still has to answer: its address, the receipt of its creation, and
/// what each tool call on it said, under the call's own ID.
fn retire(store: &Store, item: &Item) -> Result<(), Error> {
    let mut record = json!({"id":item.id,"queue":item.owner,"at":item.saved["removed"]["at"]});
    for name in ["creationReceipt", "toolReplies"] {
        if let Some(kept) = item.saved.get(name) {
            record[name] = kept.clone();
        }
    }
    for (operation, reply) in item.saved.get("toolReplies").and_then(Value::as_object).into_iter().flatten() {
        store.put_fence(Fence::Reply, operation, json!({"id":item.id,"reply":reply}))?;
    }
    store.put_fence(Fence::Deleted, &item.id, record)
}

impl Writer {
    pub(super) fn changes(&self) -> Result<(Items, Compaction), Refusal> {
        Ok((self.own_items()?, Compaction::default()))
    }

    /// Expiration has its own write. Ordinary edits never wait with the queue's turn taken for
    /// attachment trees to go.
    pub(super) fn expire_deleted(&self, now: i64) -> Result<(), Refusal> {
        let due = |item: &Item| item.removed.as_ref()
            .is_some_and(|stamp| now as f64 - stamp.at > RETAIN_DELETED as f64);
        if !self.own_items().is_ok_and(|items| items.iter().any(|item| due(item))) {
            return Ok(());
        }
        let guard = lock_queue(&self.store).map_err(storage_refusal)?;
        // (What's due is looked up now: one brought back meanwhile is kept.)
        let items = self.own_items()?;
        let gone: HashSet<String> = items.iter().filter(|item| due(item)).map(|item| item.id.clone()).collect();
        self.store.change(|| {
            let mut changes = replace::Changes::default();
            for item in items.iter() {
                if gone.contains(&item.id) {
                    retire(&self.store, item)?;
                    changes.remove(&item.id);
                } else if pruned(&item.saved, &gone) {
                    prune(changes.row(item).as_object_mut().expect("queue item"), &gone);
                }
            }
            changes.save(&self.store)
        }).map_err(storage_refusal)?;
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

    /// Only the rows whose unbound index changed need writing. This is
    /// part of the write that gave the number.
    pub(super) fn sync_mentions(&self, before: &std::collections::HashMap<String, u32>) -> Result<(), Refusal> {
        let all = self.own_items()?;
        let mut changes = replace::Changes::default();
        for (at, index) in crate::queue::mentions::sync_indexes(&all, before) {
            let item = &all[at];
            if self.admit(&item.owner).is_err() {
                continue;
            }
            let row = changes.row(item).as_object_mut().expect("queue item");
            row.insert("mentionIndex".into(), json!(index));
            row.remove("mentionLinks");
        }
        changes.save(&self.store).map_err(storage_refusal)
    }
}

impl Compaction {
    pub(super) fn finish(self, writer: &Writer) -> Result<(), Refusal> {
        if let Some(before) = self.sync_mentions {
            writer.sync_mentions(&before)?;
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
        let row = json!({"id":id,"title":"Old item","removed":{"at":1,"by":{"user":true}},"toolReplies":{"expired-add":reply}});
        store.change(|| retire(&store, &Item::read("usr_you", &row).unwrap())).unwrap();
        assert_eq!(fenced_reply(&store, "expired-add").ok().flatten(), Some((reply, id.to_owned())));
        assert_eq!(fenced_reply(&store, "another-operation").ok().flatten(), None);
        assert!(has_deleted_receipt(&store, id).unwrap());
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
