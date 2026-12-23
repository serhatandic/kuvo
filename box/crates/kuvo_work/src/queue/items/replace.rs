//! Prepare existing item changes from one committed snapshot. A different
//! snapshot at commit means a writer went first, so plan from its result.

use super::*;
use crate::queue::copies::files::Replacements;
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Changes(BTreeMap<String, Value>);

impl Changes {
    pub(super) fn row(&mut self, item: &Item) -> &mut Value {
        self.0
            .entry(item.id.clone())
            .or_insert_with(|| Value::Object((*item.saved).clone()))
    }

    pub(super) fn replace(&mut self, item: &Item, row: Value) {
        self.0.insert(item.id.clone(), row);
    }
}

impl Writer {
    /// Only edits with no effects outside the item files can be planned this
    /// way. Attachments, handoffs and changes to other resources keep their
    /// existing locked path.
    #[track_caller]
    pub(super) fn edit_existing<T>(
        &self,
        prepare: bool,
        mut edit: impl FnMut(&[Arc<Item>], Option<&mut Changes>) -> Result<T, Refusal>,
    ) -> Result<T, Refusal> {
        let role = self.copies.role();
        self.expire_deleted(kuvo_store::now_ms())?;
        let by = std::panic::Location::caller();
        let lock =
            || lock_queue_by(&self.store, Duration::from_secs(3), by).map_err(storage_refusal);
        if !prepare {
            let _guard = lock()?;
            if self.copies.role() != role {
                return Err(storage_refusal(Error::Busy));
            }
            return edit(&self.strict_items(kuvo_store::now_ms())?, None);
        }
        loop {
            if self.copies.role() != role {
                return Err(storage_refusal(Error::Busy));
            }
            let all = self.before_write()?;
            let mut changes = Changes::default();
            let answer = edit(&all, Some(&mut changes))?;
            let batch =
                Replacements::prepare(&self.store, &all, changes.0).map_err(storage_refusal)?;
            // Another writer, or an edit made outside, since the snapshot: plan from what's there now.
            let _guard = lock()?;
            let current = self.strict_items(kuvo_store::now_ms())?;
            if !Arc::ptr_eq(&all, &current)
                || self.store.own_ids_unique() != Some(true)
            {
                continue;
            }
            if self.copies.role() != role {
                return Err(storage_refusal(Error::Busy));
            }
            if let Some(owner) = batch.patches.keys().next() {
                self.admit(owner)?;
            }
            match batch.commit(&self.store) {
                Ok(()) => return Ok(answer),
                Err(Error::Busy) => {}
                Err(error) => return Err(storage_refusal(error)),
            }
        }
    }
}
