//! An owner's rows as a change sees them: each the one kept in memory (`memory`) until the change
//! takes it to change it, so a change copies, compares and writes only the rows it changes.

use super::super::storage::Row;
use serde_json::Value;
use std::sync::Arc;

pub(in crate::queue) struct Rows(Vec<Slot>);

enum Slot {
    Kept(Arc<Row>),
    Changed(Value),
}

impl Slot {
    fn value(&self) -> &Value {
        match self {
            Self::Kept(row) => &row.value,
            Self::Changed(value) => value,
        }
    }

    fn take(&mut self) -> &mut Value {
        if let Self::Kept(row) = self {
            *self = Self::Changed(row.value.clone());
        }
        match self {
            Self::Changed(value) => value,
            Self::Kept(_) => unreachable!(),
        }
    }
}

impl Rows {
    pub(in crate::queue) fn kept(rows: &[Arc<Row>]) -> Self {
        Self(rows.iter().cloned().map(Slot::Kept).collect())
    }

    pub(in crate::queue) fn iter(&self) -> impl Iterator<Item = &Value> {
        self.0.iter().map(Slot::value)
    }

    /// The first row `found` picks, to change.
    pub(in crate::queue) fn find_mut(&mut self, found: impl Fn(&Value) -> bool) -> Option<&mut Value> {
        self.0.iter_mut().find(|slot| found(slot.value())).map(Slot::take)
    }

    /// Every row, to change: each taken (a copy of each).
    pub(in crate::queue) fn iter_mut(&mut self) -> impl Iterator<Item = &mut Value> {
        self.0.iter_mut().map(Slot::take)
    }

    pub(in crate::queue) fn push(&mut self, row: Value) {
        self.0.push(Slot::Changed(row));
    }

    pub(in crate::queue) fn retain(&mut self, mut keep: impl FnMut(&Value) -> bool) {
        self.0.retain(|slot| keep(slot.value()));
    }

    pub(in crate::queue) fn len(&self) -> usize {
        self.0.len()
    }

    /// Each row, and whether the change took it (only those can differ from what was kept).
    pub(in crate::queue) fn rows(&self) -> impl Iterator<Item = (&Value, bool)> {
        self.0.iter().map(|slot| (slot.value(), matches!(slot, Slot::Changed(_))))
    }
}

impl From<Vec<Value>> for Rows {
    fn from(rows: Vec<Value>) -> Self {
        Self(rows.into_iter().map(Slot::Changed).collect())
    }
}
