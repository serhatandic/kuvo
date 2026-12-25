//! Pending edits, saved baselines and terminal receipts survive process exit.

use super::types::*;
use crate::queue::store::{Error, Store};
use kuvo_store::{format::Fields, work_queue::change::EDIT};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::io;

#[derive(Clone)]
pub(super) struct Outbox {
    store: Store,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Entry {
    pub setup: String,
    pub owner: String,
    pub digest: String,
    #[serde(rename = "ref")]
    pub reference: Target,
    pub receipt: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queued_edit: Option<Envelope>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub submitter: Option<Submitter>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    recovery: Option<Fields>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    attachments: Option<Vec<Attachment>>,
}

pub(super) enum Staged {
    Saved(Box<Entry>),
    Conflict,
    Full,
}

impl Outbox {
    pub fn new(store: &Store) -> Self {
        Self { store: store.clone() }
    }

    pub fn stage(
        &self,
        setup: &str,
        here: &str,
        owner: String,
        mut edit: Edit,
        submitter: Submitter,
    ) -> Result<Staged, Error> {
        let nonce = edit.operation.clone();
        let preferred = op(setup, &nonce);
        // COMPAT(2027-03-11): Recognize pending queue edits with their earlier operation ID. Goes when supported upgrades, restores and rollbacks no longer need the old records.
        let legacy = legacy_op(setup, here, &nonce);
        let previous = self.read(&preferred)?.or(self.read(&legacy)?);
        let operation = previous
            .as_ref()
            .and_then(|before| before.receipt["operation"].as_str())
            .unwrap_or(&preferred)
            .to_owned();
        edit.operation = operation.clone();
        let digest = key(json!({"setup":setup,"nonce":nonce,"edit":edit}));
        if let Some(previous) = previous {
            return Ok(if previous.digest == digest {
                Staged::Saved(Box::new(previous))
            } else {
                Staged::Conflict
            });
        }
        let count = self.all()?.iter().filter(|entry| entry.queued_edit.is_some()).count();
        if count >= MAX_PENDING {
            return Ok(Staged::Full);
        }
        let entry = Entry {
            setup: setup.into(),
            owner,
            digest,
            reference: edit.target.clone(),
            receipt: pending(&operation),
            queued_edit: Some(Envelope {
                setup: setup.into(),
                nonce,
                edit,
                submitter: Some(submitter.clone()),
                replay_only: None,
            }),
            submitter: Some(submitter),
            recovery: None,
            attachments: None,
        };
        self.write(&operation, &entry)?;
        Ok(Staged::Saved(Box::new(entry)))
    }

    pub fn read(&self, operation: &str) -> Result<Option<Entry>, Error> {
        let kept = self.store.kept_change(EDIT, operation)?;
        Ok(kept.map(serde_json::from_value).transpose().map_err(io::Error::other)?)
    }

    fn all(&self) -> Result<Vec<Entry>, Error> {
        self.store.kept_changes(EDIT)?.into_iter().map(|(_, kept)| Ok(serde_json::from_value(kept).map_err(io::Error::other)?)).collect()
    }

    pub fn entries(&self, setup: &str) -> Result<Vec<Entry>, Error> {
        let mut entries = self.all()?;
        entries.retain(|entry| entry.setup == setup);
        Ok(entries)
    }

    pub fn finish(&self, setup: &str, owner: &str, receipt: Value) -> Result<(), Error> {
        let Some(operation) = receipt["operation"].as_str().map(str::to_owned) else {
            return Ok(());
        };
        let Some(mut kept) = self
            .read(&operation)?
            .filter(|entry| entry.setup == setup && entry.owner == owner)
        else {
            return Ok(());
        };
        let Some(queued) = kept.queued_edit.take() else {
            return Ok(());
        };
        let mut recovery = Fields::new();
        if matches!(
            receipt["status"].as_str(),
            Some("refresh" | "deleted" | "interrupted" | "capacity")
        ) {
            for (field, value) in queued
                .edit
                .fields
                .into_iter()
                .flatten()
                .filter(|(_, value)| value.is_string())
            {
                recovery.insert(field, value);
            }
            for note in queued.edit.notes.into_iter().flatten() {
                recovery.insert(format!("note:{}", note.id), note.text.into());
            }
            kept.attachments = queued.edit.attachments.filter(|files| !files.is_empty());
        }
        kept.receipt = receipt;
        kept.recovery = Some(recovery);
        self.write(&operation, &kept)
    }

    fn write(&self, operation: &str, entry: &Entry) -> Result<(), Error> {
        self.store.put_change(EDIT, operation, entry)
    }
}

impl Entry {
    pub fn listed(&self) -> Option<Value> {
        (self.queued_edit.is_some()
            || self
                .recovery
                .as_ref()
                .is_some_and(|fields| !fields.is_empty())
            || self.attachments.is_some())
        .then(|| json!({"ref":self.reference,"owner":self.owner,"receipt":self.receipt}))
    }

    pub fn recovered(self) -> Value {
        let mut answer =
            json!({"receipt":self.receipt,"recovery":self.recovery.unwrap_or_default()});
        if let Some(attachments) = self.attachments {
            answer["attachments"] = json!(attachments);
        }
        answer
    }
}
