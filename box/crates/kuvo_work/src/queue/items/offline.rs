//! Edit a queue item from a saved revision, on the computer that keeps the queue: the main, or
//! one alone (#5340). Each edit is kept by its operation until it's decided, so a retry is answered
//! the same. (Drafts were once delivered to another computer that kept the item: that's gone.)

mod apply;
mod history;
mod outbox;
mod types;

use super::*;
use crate::queue::acts::records::Reply;
pub(super) use history::Revisions;
use kuvo_peers::ownership::PairingState;
use kuvo_server::Caller;
use kuvo_setup::{RecordEditAnswer, RecordEditCall, RecordEditFuture, RecordEdits};
use outbox::{Outbox as OwnedOutbox, Staged as StageResult};
use std::collections::{HashMap, HashSet};
use types::{Edit, Envelope as Draft, Submitter, Target};

/// Apply the same observation as an ordinary edit. Only the version chain is
/// needed here. Decisions and proposals have their own changes in the step.
pub(in crate::queue) fn next_versions(before: &Value, now: &Value) -> Option<Value> {
    static REVISIONS: std::sync::LazyLock<Revisions> = std::sync::LazyLock::new(Revisions::new);
    let id = now["id"].as_str()?;
    let mut row = now.clone();
    let versions = match before.get("offlineEdits") {
        None => &[][..],
        Some(edits) => edits["versions"].as_array()?.as_slice(),
    };
    row["offlineEdits"] = json!({
        "versions":versions,
        "choices":[], "receipts":[], "additions":{}
    });
    Some(json!(REVISIONS.observe_item(&mut row, id, None))["versions"].take())
}

pub(super) struct Routes(pub(super) Writer);

impl RecordEdits for Routes {
    fn perform(&self, caller: Caller, call: RecordEditCall) -> RecordEditFuture {
        let writer = self.0.clone();
        Box::pin(async move {
            use RecordEditCall::*;
            let outbox = OwnedOutbox::new(&writer.store);
            let answer = match call {
                Read(query) if query["kind"] == "queueItems" => {
                    writer.store.opened().await.map_err(storage_refusal)?;
                    let target = serde_json::from_value::<Target>(query)
                        .ok()
                        .filter(Target::valid)
                        .ok_or_else(|| bad("Name the record to edit."))?;
                    writer.read_edit(target).await?
                }
                Submit(body) if body["ref"]["kind"] == "queueItems" => {
                    writer.store.opened().await.map_err(storage_refusal)?;
                    let edit = Edit::parse(body).ok_or_else(|| bad("Send a supported edit with its operation id, record address and base revision (inline attachments only)."))?;
                    writer
                        .submit_edit(edit, Submitter::of(&caller), outbox)
                        .await?
                }
                Outbox => {
                    let setup = writer
                        .setup
                        .queue_setup()
                        .map_or_else(String::new, |setup| setup.id);
                    let entries = blocking(move || outbox.entries(&setup))
                        .await?
                        .iter()
                        .filter_map(|entry| entry.listed())
                        .collect::<Vec<_>>();
                    RecordEditAnswer {
                        status: 200,
                        value: json!({"entries":entries}),
                    }
                }
                Receipt(operation) => {
                    let setup = writer
                        .setup
                        .queue_setup()
                        .map_or_else(String::new, |setup| setup.id);
                    let result = blocking(move || outbox.read(&operation)).await?;
                    let Some(entry) = result.filter(|entry| entry.setup == setup) else {
                        return Ok(None);
                    };
                    RecordEditAnswer {
                        status: 200,
                        value: entry.recovered(),
                    }
                }
                ReleasedRename {
                    mac,
                    computer,
                    named,
                    key,
                    name,
                } => RecordEditAnswer {
                    status: 200,
                    value: writer
                        .forward
                        .released_rename(
                            mac,
                            computer,
                            (named, key, name),
                            matches!(caller, Caller::Paired { .. }),
                        )
                        .await?,
                },
                _ => return Ok(None),
            };
            Ok(Some(answer))
        })
    }
}

#[derive(Clone)]
struct Identity {
    setup: String,
    here: String,
}


impl Writer {
    pub(super) async fn ordinary_edit(
        &self,
        caller: &Caller,
        headers: &HeaderMap,
        id: &str,
        mut body: Value,
        create: bool,
        delete: bool,
    ) -> Result<RecordEditAnswer, Refusal> {
        let operation = nonce(headers, &body)?.to_owned();
        let target = json!({"kind":"queueItems","id":id,"queue":body["owner"]});
        let computer = body.get("computer").cloned();
        body["ref"] = target;
        if let Some(computer) = computer {
            body["ref"]["computer"] = computer;
        }
        body["operation"] = operation.into();
        if create {
            body["create"] = true.into();
        }
        if delete {
            body["delete"] = true.into();
        }
        let edit = Edit::parse(body).ok_or_else(|| bad("Send a supported edit with its operation id, record address and base revision (inline attachments only)."))?;
        self.submit_edit(edit, Submitter::of(caller), OwnedOutbox::new(&self.store))
            .await
    }

    fn identity(&self) -> Option<Identity> {
        Some(Identity {
            setup: self.setup.queue_setup()?.id,
            here: kuvo_wire::keys::encode(&self.peers.view().roster.here?),
        })
    }

    fn owns_editor(&self, target: &Target, here: &str, item: Option<&Item>) -> bool {
        let queue = item.map_or(target.queue.as_str(), |item| item.owner.as_str());
        (queue != "usr_you"
            || item.is_some()
            || target.computer.as_deref().is_none_or(|key| key == here))
            && item.is_none_or(|item| !item.saved.contains_key("handing"))
            && self.admit(queue).is_ok()
    }

    /// Where the queue is kept: here (the main, or a computer alone), else the refusal to give.
    fn kept_here(&self) -> Result<(), Refusal> {
        match self.copies.main_for_writes() {
            None => Ok(()),
            Some((_, computer)) => Err(Refusal::json(
                StatusCode::CONFLICT,
                json!({"message":format!("{} keeps the Work Queue: this edit is made there.", computer["name"].as_str().unwrap_or("The main computer")),"computer":computer}),
            )),
        }
    }

    async fn read_edit(&self, target: Target) -> Result<RecordEditAnswer, Refusal> {
        let id = self.identity().ok_or_else(|| {
            Refusal::new(StatusCode::CONFLICT, "This computer could not identify the owner.")
        })?;
        self.kept_here()?;
        let mut answer = self.edit_view(target, id.clone()).await?;
        if answer.status == 200 {
            answer.value["owner"] = id.here.into();
            answer.value["stale"] = false.into();
        }
        Ok(RecordEditAnswer { status: answer.status, value: answer.value })
    }

    async fn edit_view(&self, target: Target, id: Identity) -> Result<Reply, Refusal> {
        self.in_turn(move |writer| {
            let (all, compaction) = writer.changes()?;
            let item = all.iter().find(|item| item.id == target.id);
            let deletion = if item.is_none() {
                writer.store.fence(Fence::Deleted, &target.id).map_err(storage_refusal)?
            } else {
                None
            };
            let target = fence_target(&target, deletion.as_ref());
            if !writer.owns_editor(&target, &id.here, item.map(Arc::as_ref)) {
                compaction.finish(&writer)?;
                return Ok(Reply {
                    status: 409,
                    value: json!({"message":"This computer could not confirm the current record."}),
                });
            }
            let value = if let Some(item) = item {
                let mut row = Value::Object((*item.saved).clone());
                let history = writer.revisions.observe_item(&mut row, &item.id, None);
                row["offlineEdits"] = json!(history);
                if row.as_object() != Some(&item.saved) {
                    writer.save_row(&item.owner, row)?;
                }
                history.view()
            } else {
                writer
                    .revisions
                    .absent(&target.id, deletion.is_some())
                    .view()
            };
            compaction.finish(&writer)?;
            Ok(Reply { status: 200, value })
        })
        .await
    }

    async fn submit_edit(
        &self,
        edit: Edit,
        submitter: Submitter,
        outbox: OwnedOutbox,
    ) -> Result<RecordEditAnswer, Refusal> {
        let id = self.identity().ok_or_else(|| {
            Refusal::new(
                StatusCode::CONFLICT,
                "Join a setup before saving an offline edit.",
            )
        })?;
        self.kept_here()?;
        if self
            .identity()
            .is_none_or(|current| current.setup != id.setup || current.here != id.here)
        {
            return Err(Refusal::new(
                StatusCode::CONFLICT,
                "The setup changed before this edit could be saved.",
            ));
        }
        let saved = outbox.clone();
        let setup = id.setup.clone();
        let here = id.here.clone();
        let owner = id.here.clone();
        let stage = blocking(move || saved.stage(&setup, &here, owner, edit, submitter)).await?;
        let StageResult::Saved(entry) = stage else {
            return Err(match stage {
                StageResult::Conflict => {
                    Refusal::new(StatusCode::CONFLICT, "That operation id is already in use.")
                }
                _ => Refusal::new(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "The owner could not be identified or too many edits are waiting.",
                ),
            });
        };
        let mut receipt = entry.receipt;
        if entry.owner == id.here
            && let Some(draft) = entry.queued_edit
            && let Some(applied) = self.apply_draft(draft, id.here.clone()).await?
        {
            let kept = applied.clone();
            blocking(move || outbox.finish(&id.setup, &id.here, kept)).await?;
            receipt = applied;
        }
        Ok(RecordEditAnswer {
            status: types::status(&receipt),
            value: receipt,
        })
    }

    /// Whether an edit made by `sender` is decided here: one made on this computer, in its setup.
    fn accepts_editor(&self, setup: &str, sender: &str) -> bool {
        self.identity().is_some_and(|id| id.setup == setup && sender == id.here)
    }

    fn authority(&self, draft: &Draft) -> PairingState {
        if draft.replay_only == Some(true) {
            return PairingState::Revoked;
        }
        match &draft.submitter {
            Some(Submitter::Computer) => PairingState::Allowed,
            Some(Submitter::Paired { key, pairing }) => kuvo_wire::keys::decode_exact(key)
                .map_or(PairingState::Revoked, |key| {
                    self.forward.pairing_state(&key, pairing)
                }),
            None => PairingState::Revoked,
        }
    }

    /// Edits kept but not yet decided (this computer stopped meanwhile): decided now.
    pub(super) async fn retry_offline(&self, now: i64, retry: &mut HashMap<String, i64>) -> Result<Option<i64>, Error> {
        let Some(id) = self.identity() else {
            return Ok(None);
        };
        if self.kept_here().is_err() {
            return Ok(None);
        }
        let outbox = OwnedOutbox::new(&self.store);
        let saved = outbox.clone();
        let setup = id.setup.clone();
        let entries = tokio::task::spawn_blocking(move || saved.entries(&setup))
            .await
            .map_err(io::Error::other)??;
        let mut remaining = HashSet::new();
        let mut next = None;
        for mut entry in entries {
            let Some(draft) = entry.queued_edit.take() else {
                continue;
            };
            let operation = draft.edit.operation.clone();
            remaining.insert(operation.clone());
            if let Some(last) = retry.get(&operation).filter(|last| now - **last < 5_000) {
                earlier(&mut next, last.saturating_add(5_000));
                continue;
            }
            if matches!(self.authority(&draft), PairingState::Checking) {
                continue;
            }
            retry.insert(operation, now);
            if let Ok(Some(receipt)) = self.apply_draft(draft, id.here.clone()).await {
                let (setup, own, saved) = (id.setup.clone(), id.here.clone(), outbox.clone());
                tokio::task::spawn_blocking(move || saved.finish(&setup, &own, receipt))
                    .await
                    .map_err(io::Error::other)??;
            } else {
                earlier(&mut next, now.saturating_add(5_000));
            }
        }
        retry.retain(|operation, _| remaining.contains(operation));
        Ok(next)
    }
}

fn fence_target(target: &Target, deletion: Option<&Value>) -> Target {
    let mut target = target.clone();
    if let Some(queue) = deletion
        .and_then(|record| record.get("queue"))
        .and_then(Value::as_str)
        .filter(|queue| owner_id(queue))
    {
        target.queue = queue.to_owned();
    }
    target
}

pub(super) fn reply<R>(answer: RecordEditAnswer) -> Result<kuvo_server::RouteReply<R>, Refusal>
where
    R: kuvo_protocol::JsonStatus<200> + kuvo_protocol::JsonStatus<202>,
    <R as kuvo_protocol::JsonStatus<200>>::Body: serde::de::DeserializeOwned,
    <R as kuvo_protocol::JsonStatus<202>>::Body: serde::de::DeserializeOwned,
{
    match answer.status {
        200 => typed(answer.value),
        202 => {
            let body = serde_json::from_value(answer.value).map_err(internal)?;
            Ok(kuvo_server::RouteReply::json::<202>(body))
        }
        status => Err(Refusal::json(
            StatusCode::from_u16(status).unwrap_or(StatusCode::SERVICE_UNAVAILABLE),
            answer.value,
        )),
    }
}


