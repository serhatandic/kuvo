//! A conversation's earlier steps changed since they were saved: a message edited or undone, a row
//! marked, a saved step written again. What's counted from its transcript (its groups of steps) is
//! only good for as long as none of that happened, whoever wrote it and whether anyone's listening.
//! A turn going on isn't a change: it adds rows, and fills in its newest and its steps under way.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard, PoisonError},
};

use serde_json::Value;

/// How many conversations' changes are kept apart. Past it they're all taken as changed once, and
/// told apart again from there.
const MOST: usize = 2_048;

/// Every change in this process has a number of its own, whichever conversation it's to.
struct Rewrites {
    last: u64,
    /// What a conversation not among `folders` is at.
    others: u64,
    folders: BTreeMap<PathBuf, Change>,
}

struct Change {
    /// Its latest change.
    at: u64,
    /// Those being saved now.
    under_way: u32,
}

static REWRITES: Mutex<Rewrites> = Mutex::new(Rewrites { last: 0, others: 0, folders: BTreeMap::new() });

fn rewrites() -> MutexGuard<'static, Rewrites> {
    REWRITES.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Rewrites {
    fn next(&mut self) -> u64 {
        self.last += 1;
        self.last
    }
}

/// A change to the earlier steps of the conversation in a folder: held from before it's saved until
/// after. What was read before or during it is never taken for what's there after.
pub(super) struct Rewriting(PathBuf);

pub(super) fn begin(folder: &Path) -> Rewriting {
    let mut rewrites = rewrites();
    if rewrites.folders.len() >= MOST {
        rewrites.folders.retain(|_, change| change.under_way > 0);
        rewrites.others = rewrites.next();
    }
    let at = rewrites.next();
    let change = rewrites.folders.entry(folder.to_owned()).or_insert(Change { at, under_way: 0 });
    change.at = at;
    change.under_way += 1;
    Rewriting(folder.to_owned())
}

impl Drop for Rewriting {
    fn drop(&mut self) {
        let mut rewrites = rewrites();
        let at = rewrites.next();
        if let Some(change) = rewrites.folders.get_mut(&self.0) {
            change.at = at;
            change.under_way = change.under_way.saturating_sub(1);
        }
    }
}

/// The latest change to it, as a number that's another after each; `None` while one is being saved.
pub(super) fn now(folder: &Path) -> Option<u64> {
    let rewrites = rewrites();
    match rewrites.folders.get(folder) {
        Some(change) => (change.under_way == 0).then_some(change.at),
        None => Some(rewrites.others),
    }
}

/// Whether a row saved again tells another story of its steps than before. (Not where only a step
/// under way went on or ended: nothing is counted past one.)
pub(super) fn steps_changed(before: &Value, now: &Value) -> bool {
    if before["type"] != "assistant" || now["type"] != "assistant" {
        return before != now;
    }
    if before["error"] != now["error"] || before["metadata"]["kuvo"] != now["metadata"]["kuvo"] {
        return true;
    }
    let parts = |row: &Value| row["content"].as_array().cloned().unwrap_or_default();
    let (before, now) = (parts(before), parts(now));
    let under_way = |part: &Value| {
        part["type"] == "tool" && matches!(part["state"]["status"].as_str(), Some("running" | "streaming" | "pending"))
    };
    before.len() != now.len() || before.iter().zip(&now).any(|(before, now)| before != now && !under_way(before))
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use crate::session_store::SessionStore;

    const ID: &str = "ses_rewritten";

    fn row(n: usize, status: &str) -> Value {
        json!({ "type": "assistant", "id": format!("msg_{n}"), "time": { "created": n }, "content": [
            { "type": "tool", "id": "t", "name": "shell", "state": { "status": status, "input": { "command": "make" } } },
        ] })
    }

    // A turn going on (a row added, the newest filled in, a step left running ended) leaves what was
    // counted before it good; a row saved earlier written anew, marked, taken out or deleted
    // doesn't, and neither does what's read while that's being saved.
    #[tokio::test]
    async fn only_a_change_to_earlier_steps_is_one() {
        let temp = tempfile::tempdir().unwrap();
        let store = SessionStore::new(temp.path().to_owned());
        let header = json!({ "id": ID, "time": { "created": 1 }, "location": { "directory": temp.path() } });
        store.create(header.as_object().unwrap().clone()).await.unwrap();
        store.write_messages(ID, vec![row(1, "completed"), row(2, "running"), row(3, "completed")]).await.unwrap();
        let first = store.rewrites(ID).unwrap();
        let batch = kuvo_store::sqlite::WalBatch::default();
        store.write_turn_progress(ID, vec![row(1, "completed"), row(3, "error"), row(4, "running")], &batch, std::time::Duration::from_secs(1), &[]).await.unwrap();
        store.write_turn_progress(ID, vec![row(2, "completed"), row(4, "completed"), row(5, "running")], &batch, std::time::Duration::from_secs(1), &[]).await.unwrap();
        assert_eq!(store.rewrites(ID), Some(first));

        let mut last = first;
        let mut moved = |store: &SessionStore, what: &str| {
            let now = store.rewrites(ID).unwrap();
            assert_ne!(now, last, "{what}");
            last = now;
        };
        let mut words = row(2, "completed");
        words["content"] = json!([{ "type": "text", "text": "Here." }]);
        store.write_messages(ID, vec![words]).await.unwrap();
        moved(&store, "written anew");
        store.mark_row(ID, "msg_3", "posted", json!({ "group": "g", "title": "Team" })).await.unwrap();
        moved(&store, "marked");
        store.remove_messages(ID, vec!["msg_3".into()]).await.unwrap();
        moved(&store, "taken out");
        let saving = super::begin(&temp.path().join(ID));
        assert_eq!(store.rewrites(ID), None);
        drop(saving);
        moved(&store, "saved");
        store.delete(ID).await.unwrap();
        moved(&store, "deleted");
    }
}
