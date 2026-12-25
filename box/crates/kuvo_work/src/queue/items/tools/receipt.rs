//! What became of each tool call, so one sent again is answered again and never made twice.

use super::*;
use crate::queue::saved::TOOL;
use kuvo_store::work_queue::Receipt;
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

    /// What the call answered before. None: it's to be made.
    pub fn claim(&self, store: &Store) -> Result<Option<Value>, Refusal> {
        if let Some(receipt) = store.receipt(TOOL, &self.id).map_err(storage_refusal)? {
            self.check(&receipt)?;
            return receipt.answer.map(Some).ok_or_else(|| Refusal::new(
                StatusCode::CONFLICT,
                "This was done too long ago to say how it went. Check the item before trying again.",
            ));
        }
        // It may have been made just before the connection or this computer went: the item says so,
        // the main's in the read copy included.
        let mut kept = kept_answer(store, &store.shared_items().map_err(storage_refusal)?, &self.id)?;
        if kept.is_none() {
            kept = kept_answer(store, &store.copy_items().map_err(storage_refusal)?, &self.id)?;
        }
        kept.map(|answer| self.finish(store, answer)).transpose()
    }

    pub fn finish(&self, store: &Store, answer: Value) -> Result<Value, Refusal> {
        if let Some(receipt) = store.receipt(TOOL, &self.id).map_err(storage_refusal)? {
            self.check(&receipt)?;
            return Ok(receipt.answer.unwrap_or(answer));
        }
        let receipt = Receipt { digest: self.digest.clone(), answer: Some(answer.clone()), at: Some(kuvo_store::now_ms()) };
        store.put_receipt(TOOL, &self.id, receipt).map_err(storage_refusal)?;
        Ok(answer)
    }

    fn check(&self, receipt: &Receipt) -> Result<(), Refusal> {
        if receipt.digest == self.digest {
            return Ok(());
        }
        Err(Refusal::new(StatusCode::CONFLICT, "That operation id is already in use."))
    }
}

pub(in crate::queue::items) fn kept_answer(store: &Store, items: &[Arc<Item>], operation: &str) -> Result<Option<Value>, Refusal> {
    Ok(kept(store, items, operation)?.map(|(answer, _)| answer))
}

/// What a call already made said, and the item it was made on.
pub(in crate::queue::items) fn kept(store: &Store, items: &[Arc<Item>], operation: &str) -> Result<Option<(Value, String)>, Refusal> {
    for item in items {
        if let Some(answer) = item.saved.get("toolReplies").and_then(|replies| replies.get(operation)) {
            return Ok(Some((answer.clone(), item.id.clone())));
        }
    }
    crate::queue::items::fenced_reply(store, operation)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(nonce: &str, title: &str) -> Operation {
        let given = json!({"operation":nonce,"session":"ses_agent","name":"queue_add","args":{"title":title}});
        Operation::for_call(&HeaderMap::new(), &given).ok().flatten().unwrap()
    }

    /// A computer can send a call again months later: one whose answer is gone is refused, never
    /// made a second time.
    #[test]
    fn a_retry_after_the_answer_was_let_go_is_refused() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        let made = call("first", "Sow");
        assert!(made.claim(&store).ok().unwrap().is_none());
        made.finish(&store, said("Added")).ok().unwrap();
        assert_eq!(made.claim(&store).ok().unwrap(), Some(said("Added")));
        assert_eq!(call("first", "Reap").claim(&store).err().unwrap().status(), StatusCode::CONFLICT);
        store.forget_answers_before(kuvo_store::now_ms() + 1).unwrap();
        assert_eq!(made.claim(&store).err().unwrap().status(), StatusCode::CONFLICT);
        assert!(call("second", "Sow").claim(&store).ok().unwrap().is_none());
    }
}
