//! Child sessions are part of a native thread. The thread holds a small reference
//! and each child has its own row. Publish new references only after the rows
//! commit. A fresh thread never changes rows the old one may still need.
use super::{TRANSCRIPT, VendorState, open_transcript};
use kuvo_store::sqlite;
use rusqlite::{Connection, TransactionBehavior, params};
use serde_json::{Map, Value};
use std::{collections::HashMap, io, path::Path, time::Duration};

pub(super) const ROWS: &str = "subagentRows";
const KEYS: [&str; 2] = ["claudeSubagents", "codexSubagents"];

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "Couldn’t read the saved subagents.")
}

pub(super) fn has_children(state: &VendorState) -> bool {
    KEYS.iter()
        .any(|key| state.get(*key).and_then(Value::as_object).is_some_and(|map| !map.is_empty()))
}

pub(super) fn save(
    db: Option<&mut Connection>,
    slot: &mut Map<String, Value>,
    state: &mut VendorState,
    continued: bool,
) -> io::Result<bool> {
    let old = slot.get(ROWS).cloned().unwrap_or_default();
    let Some(db) = db else {
        // COMPAT(2027-03-11): Keep the inline maps during an upgrade trial or while the
        // transcript is still a JSON array. Goes when all rollback versions read rows.
        return Ok(slot.shift_remove(ROWS).is_some());
    };
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(io::Error::other)?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS subagent(
        owner TEXT NOT NULL, child TEXT NOT NULL, body TEXT NOT NULL, position INTEGER NOT NULL,
        PRIMARY KEY(owner, child)) WITHOUT ROWID",
    )
    .map_err(io::Error::other)?;
    let mut rows = Map::new();
    for key in KEYS {
        let Some(children) = state.get(key).and_then(Value::as_object).filter(|map| !map.is_empty()) else {
            continue;
        };
        let owner = match old[key].as_str().filter(|_| continued) {
            Some(owner) => owner.to_owned(),
            None => tx
                .query_row("SELECT hex(randomblob(16))", [], |row| row.get::<_, String>(0))
                .map_err(io::Error::other)?,
        };
        let mut kept: HashMap<String, (String, i64)> = tx
            .prepare("SELECT child,body,position FROM subagent WHERE owner=?1")
            .and_then(|mut query| query.query_map([&owner], |row| Ok((row.get(0)?, (row.get(1)?, row.get(2)?))))?.collect())
            .map_err(io::Error::other)?;
        let mut write = tx
            .prepare("INSERT OR REPLACE INTO subagent(owner,child,body,position) VALUES(?1,?2,?3,?4)")
            .map_err(io::Error::other)?;
        // Keep positions when the oldest drops out. Only new or reordered
        // children need a position beyond the previous end.
        let mut end = kept.values().map(|(_, pos)| *pos).max().unwrap_or(0);
        let mut last = 0;
        for (child, value) in children {
            let body = serde_json::to_string(value)?;
            let previous = kept.remove(child);
            if let Some((old, pos)) = previous.filter(|(_, pos)| *pos > last) {
                last = pos;
                if old == body {
                    continue;
                }
            } else {
                end = end.checked_add(1).ok_or_else(invalid)?;
                last = end;
            }
            write.execute(params![owner, child, body, last]).map_err(io::Error::other)?;
        }
        for child in kept.keys() {
            tx.execute("DELETE FROM subagent WHERE owner=?1 AND child=?2", params![owner, child])
                .map_err(io::Error::other)?;
        }
        state.shift_remove(key);
        rows.insert(key.into(), Value::String(owner));
    }
    tx.commit().map_err(io::Error::other)?;
    let rows = Value::Object(rows);
    if rows == old {
        return Ok(false);
    }
    slot.insert(ROWS.into(), rows);
    Ok(true)
}

fn has_table(db: &Connection) -> io::Result<bool> {
    db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='subagent')", [], |row| row.get(0))
        .map_err(io::Error::other)
}

pub(super) fn restore(folder: &Path, rows: &Value, state: &mut VendorState) -> io::Result<()> {
    let path = folder.join(TRANSCRIPT);
    if !path.try_exists()? {
        eprintln!("Saved subagents have no transcript. Continuing with the inline entries.");
        return Ok(());
    }
    let db = sqlite::open_agent_index(&path, Duration::from_secs(1)).map_err(io::Error::other)?;
    if !has_table(&db)? {
        eprintln!("Saved subagents have no table. Continuing with the inline entries.");
        return Ok(());
    }
    for (key, owner) in rows.as_object().ok_or_else(invalid)? {
        if !KEYS.contains(&key.as_str()) {
            return Err(invalid());
        }
        let mut children = Map::new();
        let mut query = db
            .prepare("SELECT child,body FROM subagent WHERE owner=?1 ORDER BY position")
            .map_err(io::Error::other)?;
        let mut found = query.query([owner.as_str().ok_or_else(invalid)?]).map_err(io::Error::other)?;
        while let Some(row) = found.next().map_err(io::Error::other)? {
            let child = row.get::<_, String>(0).map_err(io::Error::other)?;
            let body = row.get::<_, String>(1).map_err(io::Error::other)?;
            children.insert(child, serde_json::from_str(&body)?);
        }
        if children.is_empty() {
            eprintln!("Saved subagents have no rows for {key}. Continuing with the inline entries.");
            continue;
        }
        // COMPAT(2027-03-11): beta 105/106 can have continued the thread
        // inline since the last save here. Its children are the newest.
        if let Some(Value::Object(inline)) = state.shift_remove(key) {
            for (id, child) in inline {
                children.shift_remove(&id);
                children.insert(id, child);
            }
            while children.len() > 100 {
                let Some(first) = children.keys().next().cloned() else { break };
                children.shift_remove(&first);
            }
        }
        state.insert(key.clone(), Value::Object(children));
    }
    Ok(())
}

/// The sending computer always packs the inline shape that every peer reads.
pub(super) fn portable(folder: &Path, agent: &mut Map<String, Value>) -> io::Result<()> {
    if let Some(threads) = agent.get_mut("threads").and_then(Value::as_object_mut) {
        for slot in threads.values_mut().filter_map(Value::as_object_mut) {
            if let Some(rows) = slot.shift_remove(ROWS) {
                restore(
                    folder,
                    &rows,
                    slot.get_mut("state").and_then(Value::as_object_mut).ok_or_else(invalid)?,
                )?;
            }
        }
    }
    Ok(())
}

pub(super) fn retire(folder: &Path, agent: &Map<String, Value>) -> io::Result<()> {
    let owners: Vec<_> = agent
        .get("threads")
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(Map::values)
        .flat_map(|slot| slot[ROWS].as_object())
        .flat_map(Map::values)
        .collect();
    let path = folder.join(TRANSCRIPT);
    if !path.try_exists()? { return Ok(()) }
    let db = open_transcript(&path)?;
    if !has_table(&db)? { return Ok(()) }
    db.execute(
        "DELETE FROM subagent WHERE owner NOT IN (SELECT value FROM json_each(?1))",
        [serde_json::to_string(&owners)?],
    )
    .map(drop)
    .map_err(io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn child_sessions_keep_age_and_merge_inline_entries_from_a_rollback() {
        for key in KEYS {
            let root = tempfile::tempdir().unwrap();
            let mut db = open_transcript(&root.path().join(TRANSCRIPT)).unwrap();
            let mut slot = Map::new();
            let mut state = Map::new();
            let mut ids: Vec<_> = (0..100).rev().map(|n| format!("id{n}")).collect();
            state.insert(key.into(), Value::Object(ids.iter().map(|id| (id.clone(), json!(id))).collect()));
            save(Some(&mut db), &mut slot, &mut state, false).unwrap();
            let rows = slot[ROWS].clone();
            restore(root.path(), &rows, &mut state).unwrap();
            let children = state.get_mut(key).unwrap().as_object_mut().unwrap();
            assert!(children.keys().eq(ids.iter()));
            children.shift_remove(&ids.remove(0));
            ids.push("appended".into());
            children.insert("appended".into(), json!("added"));
            let changes = db.total_changes();
            save(Some(&mut db), &mut slot, &mut state, true).unwrap();
            assert_eq!(db.total_changes() - changes, 2, "only one removed and one added");
            restore(root.path(), &rows, &mut state).unwrap();
            assert!(state[key].as_object().unwrap().keys().eq(ids.iter()));

            state.insert(key.into(), json!({"id1":"updated","later":"new"}));
            restore(root.path(), &rows, &mut state).unwrap();
            let merged = state[key].as_object().unwrap();
            assert_eq!(merged.len(), 100);
            assert_eq!(merged["id1"], "updated");
            assert_eq!(merged["later"], "new");
            assert_eq!(merged.keys().next().unwrap(), "id97");
            assert_eq!(merged.keys().last().unwrap(), "later");
        }
    }

    #[test]
    fn child_sessions_missing_rows_leave_the_native_thread_and_inline_children_available() {
        let root = tempfile::tempdir().unwrap();
        let mut db = open_transcript(&root.path().join(TRANSCRIPT)).unwrap();
        let mut slot = Map::new();
        let mut state = json!({"nativeID":"thread","codexSubagents":{"kid":1},"claudeSubagents":{"other":2}}).as_object().unwrap().clone();
        save(Some(&mut db), &mut slot, &mut state, false).unwrap();
        db.execute("DELETE FROM subagent WHERE child='kid'", []).unwrap();
        state.insert("codexSubagents".into(), json!({"new":3}));
        restore(root.path(), &slot[ROWS], &mut state).unwrap();
        assert_eq!(state["nativeID"], "thread");
        assert_eq!(state["codexSubagents"]["new"], 3);
        assert_eq!(state["claudeSubagents"]["other"], 2);
        db.execute("DROP TABLE subagent", []).unwrap();
        restore(root.path(), &slot[ROWS], &mut state).unwrap();
        assert_eq!(state["codexSubagents"]["new"], 3);
        retire(root.path(), &Map::new()).unwrap();
    }
}
