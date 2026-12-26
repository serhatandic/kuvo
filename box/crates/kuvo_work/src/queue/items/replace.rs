//! Items of this computer's own being changed together: one save, or none.
//!
//! An edit of existing items is planned from the queue as it's saved, before its turn to change it.
//! Where the queue isn't that one any more by its turn, a writer went first, so it's planned again
//! from its result.

use super::{tools::Once, *};
use crate::queue::{copies::files::Row, saved::Place};
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Changes {
    rows: BTreeMap<String, (String, Value)>,
    gone: Vec<String>,
    /// What this change is made under, on which item, and what it answers.
    once: Option<(Once, String, Option<Value>)>,
}

impl Changes {
    /// An item's saved fields, to change.
    pub(super) fn row(&mut self, item: &Item) -> &mut Value {
        &mut self.rows
            .entry(item.id.clone())
            .or_insert_with(|| (item.owner.clone(), Value::Object((*item.saved).clone()))).1
    }

    /// An item as it is now in `owner`'s queue, new there or in place of what it was in any.
    pub(super) fn put(&mut self, owner: &str, row: Value) {
        let id = row["id"].as_str().unwrap_or_default().to_owned();
        self.rows.insert(id, (owner.into(), row));
    }

    pub(super) fn remove(&mut self, id: &str) {
        self.gone.push(id.into());
    }

    /// Kept with the change, so the same one asked for again is known.
    pub(super) fn made(&mut self, once: Option<&Once>, item: &str, answer: Option<&Value>) {
        self.once = once.map(|once| (once.clone(), item.to_owned(), answer.cloned()));
    }

    pub(super) fn save(self, store: &Store) -> Result<(), Error> {
        let rows = self.rows.into_values().map(|(owner, row)| {
            let item = Item::read(&owner, &row).ok_or_else(|| io::Error::from(io::ErrorKind::InvalidData))?.normalized();
            Ok(Row::new(owner, item))
        }).collect::<Result<_, Error>>()?;
        store.change(|| {
            store.save_items(Place::Own, rows, self.gone)?;
            self.once.map_or(Ok(()), |(once, item, answer)| once.record(store, &item, answer.as_ref()))
        })
    }
}

impl Writer {
    /// Only edits with no effects outside the items can be planned before their turn. Attachments,
    /// handoffs and changes to other resources keep it throughout.
    #[track_caller]
    pub(super) fn edit_existing<T>(
        &self,
        prepare: bool,
        mut edit: impl FnMut(&[Arc<Item>], Option<&mut Changes>) -> Result<T, Refusal>,
    ) -> Result<T, Refusal> {
        let role = self.copies.role();
        self.expire_deleted(kuvo_store::now_ms())?;
        let by = std::panic::Location::caller();
        let current = |guard: &dyn Fn() -> Result<QueueLock, Error>| {
            let guard = guard().map_err(storage_refusal)?;
            if self.copies.role() != role {
                return Err(storage_refusal(Error::Busy));
            }
            Ok((guard, self.own_items()?))
        };
        let lock = || lock_queue_by(&self.store, true, by);
        if !prepare {
            let (_guard, all) = current(&lock)?;
            return edit(&all, None);
        }
        loop {
            let all = self.own_items()?;
            let mut changes = Changes::default();
            let answer = edit(&all, Some(&mut changes))?;
            let (_guard, now) = current(&lock)?;
            if Arc::ptr_eq(&all, &now) {
                changes.save(&self.store).map_err(storage_refusal)?;
                return Ok(answer);
            }
        }
    }
}
