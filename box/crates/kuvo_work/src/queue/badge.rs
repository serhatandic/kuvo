//! The rail's Work Queue count (#5622): the Needs you items here that changed since the Work Queue
//! was last opened on this computer. When it was opened is kept here, as the newest of those items'
//! own stamps then (the queue's clock, not a client's), so every client of this computer draws the
//! same count.

use super::store::{self, Error, Item, Store};
use kuvo_store::format::{Fields, ObjectFormat};
use serde_json::{Value, json};
use std::sync::Arc;

const OPENED: ObjectFormat = ObjectFormat::additive("Work Queue opened");

fn path(store: &Store) -> std::path::PathBuf {
    store.root.join("opened.json")
}

/// When the Work Queue was last opened here, by the newest Needs you stamp it showed then.
pub(super) fn opened(store: &Store) -> Result<f64, Error> {
    Ok(store::read(&path(store), OPENED)?.and_then(|fields| fields.get("at").and_then(Value::as_f64)).unwrap_or(0.0))
}

/// When each Needs you item here last changed: what the count is of.
pub(super) fn needs_you(items: &[Arc<Item>]) -> Vec<i64> {
    items.iter().filter(|item| item.removed.is_none() && item.status == "needs-you").map(|item| item.updated.at as i64).collect()
}

/// How many of these Needs you stamps are newer than when it was last opened.
pub(super) fn count(needs_you_at: &[i64], opened: f64) -> usize {
    needs_you_at.iter().filter(|at| **at as f64 > opened).count()
}

/// The Work Queue opened now, showing these Needs you stamps: none counts until one changes again.
pub(super) fn open(store: &Store, needs_you_at: &[i64]) -> Result<(), Error> {
    let before = opened(store)?;
    let newest = needs_you_at.iter().map(|at| *at as f64).fold(before, f64::max);
    // (Opened again with nothing new: nothing to keep, and nothing to read again.)
    if newest == before && path(store).exists() {
        return Ok(());
    }
    let mut fields = Fields::new();
    fields.insert("at".into(), json!(newest));
    store::write(&path(store), OPENED, fields)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opening_counts_none_until_an_item_changes_again_and_a_restart_keeps_it() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        std::fs::create_dir_all(&store.root).unwrap();
        assert_eq!(count(&[10, 20], opened(&store).unwrap()), 2);
        open(&store, &[10, 20]).unwrap();
        let again = Store::new(home.path());
        assert_eq!(count(&[10, 20], opened(&again).unwrap()), 0);
        assert_eq!(count(&[10, 21], opened(&again).unwrap()), 1);
        // (Opened with none waiting: what was seen stays seen.)
        open(&again, &[]).unwrap();
        assert_eq!(count(&[20], opened(&again).unwrap()), 0);
    }
}
