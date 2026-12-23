//! Durable operation claims shared with the TypeScript tool adapter.

use super::*;
use kuvo_store::locks::{OnBusy, StaleLock};
use std::sync::Mutex;

/// A durable receipt may be unfinished while its first request is asking
/// the user. One resident must not ask or settle it twice at the same time.
#[derive(Clone, Default)]
pub(in crate::queue::items) struct InFlight(Arc<Mutex<HashSet<String>>>);

impl InFlight {
    pub fn enter(&self, id: &str) -> Result<Flight, Refusal> {
        let mut active = self.0.lock().unwrap_or_else(|error| error.into_inner());
        if !active.insert(id.to_owned()) {
            return Err(Refusal::json(
                StatusCode::SERVICE_UNAVAILABLE,
                json!({"retryToolCall":true,"message":"Waiting for this Work Queue call to finish."}),
            ));
        }
        Ok(Flight { active: self.0.clone(), id: id.to_owned() })
    }
}

pub(in crate::queue::items) struct Flight {
    active: Arc<Mutex<HashSet<String>>>,
    id: String,
}

impl Drop for Flight {
    fn drop(&mut self) {
        self.active.lock().unwrap_or_else(|error| error.into_inner()).remove(&self.id);
    }
}

#[derive(Clone)]
pub(super) struct Operation {
    pub id: String,
    digest: String,
}

impl Operation {
    pub(crate) fn for_call(headers: &HeaderMap, given: &Value) -> Result<Option<Self>, Refusal> {
        if given.get("operation").is_none() && !headers.contains_key("x-kuvo-operation") {
            return Ok(None);
        }
        let nonce = nonce(headers, given).map_err(|_| bad("Invalid tool operation id."))?;
        let scope = json!(["tool", "kuvo/work-queue/tools", given["session"]]).to_string();
        Ok(Some(Self {
            id: key(json!([scope, nonce])),
            digest: key(given.clone()),
        }))
    }

    fn path(&self, store: &Store) -> PathBuf {
        data(store)
            .join("mutations")
            .join(format!("{}.json", self.id))
    }

    pub fn claim(&self, store: &Store) -> Result<Option<Value>, Refusal> {
        let _lock = lock(store).map_err(storage_refusal)?;
        let path = self.path(store);
        if let Some(mut previous) = RECEIPT.read(&path).map_err(Error::from).map_err(storage_refusal)?.map(|record| record.fields) {
            if previous.get("digest").and_then(Value::as_str) != Some(&self.digest) {
                return Err(Refusal::new(
                    StatusCode::CONFLICT,
                    "That operation id is already in use.",
                ));
            }
            files::seal_file(&path).map_err(Error::from).map_err(storage_refusal)?;
            if let Some(answer) = previous.get("answer") {
                if answer["status"] != 200 {
                    let status = answer["status"]
                        .as_u64()
                        .and_then(|status| u16::try_from(status).ok())
                        .and_then(|status| StatusCode::from_u16(status).ok())
                        .unwrap_or(StatusCode::CONFLICT);
                    return Err(Refusal::json(status, answer["value"].clone()));
                }
                return Ok(Some(answer["value"].clone()));
            }
            let mut kept = kept_answer(store, &store.shared_items().map_err(storage_refusal)?, &self.id)?;
            if kept.is_none() {
                // The main may have completed a member's call just before it
                // lost its connection. Its receipt comes back in the read copy.
                kept = kept_answer(store, &store.copy_items().map_err(storage_refusal)?, &self.id)?;
            }
            if let Some(answer) = &kept {
                previous.insert("answer".into(), json!({"status":200,"value":answer}));
                previous.insert("at".into(), kuvo_store::now_ms().into());
                store::write(&path, RECEIPT, previous).map_err(|error| storage_refusal(error.into()))?;
            }
            return Ok(kept);
        }
        let fields = Fields::from_iter([("digest".into(), self.digest.clone().into())]);
        store::write(&path, RECEIPT, fields).map_err(|error| storage_refusal(error.into()))?;
        Ok(None)
    }

    pub fn finish(&self, store: &Store, answer: Value) -> Result<Value, Refusal> {
        let _lock = lock(store).map_err(storage_refusal)?;
        let path = self.path(store);
        let mut fields = RECEIPT.read(&path)
            .map_err(Error::from).map_err(storage_refusal)?
            .map(|record| record.fields).unwrap_or_default();
        if fields.get("digest").and_then(Value::as_str) != Some(&self.digest) {
            return Err(Refusal::new(
                StatusCode::CONFLICT,
                "That operation id is already in use.",
            ));
        }
        if let Some(previous) = fields.get("answer") {
            files::seal_file(&path).map_err(Error::from).map_err(storage_refusal)?;
            return Ok(previous["value"].clone());
        }
        let now = kuvo_store::now_ms();
        fields.insert("answer".into(), json!({"status":200,"value":answer}));
        fields.insert("at".into(), now.into());
        store::write(&path, RECEIPT, fields).map_err(|error| storage_refusal(error.into()))?;
        Ok(answer)
    }
}

pub(in crate::queue::items) fn kept_answer(store: &Store, items: &[Arc<Item>], operation: &str) -> Result<Option<Value>, Refusal> {
    Ok(kept(store, items, operation)?.map(|(answer, _)| answer))
}

/// What a call already made said, and the item it was made on.
pub(in crate::queue::items) fn kept(store: &Store, items: &[Arc<Item>], operation: &str) -> Result<Option<(Value, String)>, Refusal> {
    for item in items {
        if let Some(answer) = item.saved.get("toolReplies").and_then(|replies| replies.get(operation)) {
            let folder = if item.on_main {
                crate::queue::copies::files::copy_queues(store)
            } else {
                store.root.join("queues")
            };
            crate::queue::storage::seal_item(&folder, &item.owner, &item.id).map_err(storage_refusal)?;
            return Ok(Some((answer.clone(), item.id.clone())));
        }
    }
    crate::queue::items::fenced_reply(store, operation)
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::super::{RECEIPT, fences::Fence};

    #[test]
    fn a_tool_reply_kept_in_a_deleted_fence_answers_a_late_retry() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        let id = "wqi_AAAAAAAAAAAAAAAAAAAA";
        let reply = json!({"isError": false, "text": "Added #11 \"Old item\" as Todo."});
        let run = store.root.parent().unwrap();
        let record = Fields::from_iter([
            ("id".into(), id.into()),
            ("queue".into(), "usr_you".into()),
            ("at".into(), json!(1)),
            ("toolReplies".into(), json!({"expired-add-retry": reply.clone()})),
        ]);
        let path = Fence::Deleted.path(&store, id);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, serde_json::to_vec(&RECEIPT.encode(record.clone())).unwrap()).unwrap();
        assert!(super::super::super::fences::write_tool_replies(&store, id, &record["toolReplies"]).is_ok());
        assert_eq!(kept(&store, &[], "expired-add-retry").ok().flatten(), Some((reply.clone(), id.to_owned())));
        // A damaged fence file in a fence folder does not refuse the retry.
        std::fs::write(run.join("owned-data/edit-deletions/!damaged.json"), b"broken").unwrap();
        std::fs::write(run.join("owned-data/edit-departures/!damaged.json"), b"broken").ok();
        assert_eq!(kept(&store, &[], "expired-add-retry").ok().flatten(), Some((reply, id.to_owned())));
    }
}

fn data(store: &Store) -> PathBuf {
    store
        .root
        .parent()
        .expect("queue under run")
        .join("owned-data")
}

fn lock(store: &Store) -> Result<Option<StaleLock>, Error> {
    StaleLock::acquire(
        &data(store).join(".mutations.lock"),
        Duration::from_secs(10),
        Duration::from_secs(3),
        OnBusy::Refuse,
    )
    .map_err(Into::into)
}
