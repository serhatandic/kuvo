//! What became of each change asked for under an ID, so one sent again is answered again and never
//! made twice. It's saved with the change, beside the items: no item carries it.

use super::*;
use crate::queue::{saved::Place, copies::waiting::made_id, saved::TOOL};
use kuvo_store::work_queue::{Made, Receipt};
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
pub(in crate::queue::items) struct Operation {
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
        // It may have been made on the main just before this computer went.
        made(store, &self.id)
    }

    /// Its answer in full, once the call is over. (What failed after its change was saved, with what it
    /// answers, takes nothing of that back.)
    pub fn finish(&self, store: &Store, answer: Value) -> Result<Value, Refusal> {
        let kept = store.receipt(TOOL, &self.id).map_err(storage_refusal)?;
        if let Some(receipt) = &kept {
            self.check(receipt)?;
            if answer["isError"] == true && let Some(made) = receipt.answer.as_ref().filter(|made| made["isError"] == false) {
                return Ok(made.clone());
            }
        }
        if kept.is_none_or(|receipt| receipt.answer.as_ref() != Some(&answer)) {
            self.put(store, &answer).map_err(storage_refusal)?;
        }
        Ok(answer)
    }

    fn put(&self, store: &Store, answer: &Value) -> Result<(), Error> {
        store.put_receipt(TOOL, &self.id, Receipt { digest: self.digest.clone(), answer: Some(answer.clone()), at: Some(kuvo_store::now_ms()) })
    }

    fn check(&self, receipt: &Receipt) -> Result<(), Refusal> {
        if receipt.digest == self.digest {
            return Ok(());
        }
        Err(Refusal::new(StatusCode::CONFLICT, "That operation id is already in use."))
    }
}

/// What a change is made under.
#[derive(Clone)]
pub(in crate::queue::items) enum Once {
    /// An agent's call on this computer. It only comes again here, so no other computer is told.
    Here(Operation),
    /// By this operation, one another computer sends again to whichever is the main by then: they're
    /// all told that it's made.
    Sent(String),
}

impl Once {
    pub fn operation(&self) -> &str {
        match self {
            Self::Here(operation) => &operation.id,
            Self::Sent(operation) => operation,
        }
    }

    /// A forwarded comment may be accepted on two mains if the first goes
    /// away before it can answer. The request, not either clock, names it.
    pub fn name_note(once: Option<&Self>, row: &mut Value) {
        if let Some(Self::Sent(operation)) = once {
            let id = key(json!(["note", row["id"], operation]));
            if let Some(note) = row["notes"].as_array_mut().and_then(|notes| notes.last_mut()) {
                note["id"] = id.into();
            }
        }
    }

    /// The ID of an item it adds, the `nth` of them: the same on every main it's asked of. One that
    /// was gone before it could answer comes back with the very item the next one made.
    pub fn new_item(once: Option<&Self>, nth: u64) -> Result<String, Refusal> {
        let Some(once) = once else {
            let mut random = [0; 15];
            getrandom::fill(&mut random).map_err(internal)?;
            return Ok(format!("wqi_{}", kuvo_wire::keys::encode(&random)));
        };
        Ok(format!("wqi_{}", &key(json!(["made", once.operation(), nth]))[..20]))
    }

    /// What it answered, where it's made already.
    pub fn answered(&self, store: &Store) -> Result<Option<Value>, Refusal> {
        match self {
            Self::Here(operation) => operation.claim(store),
            Self::Sent(operation) => made(store, operation),
        }
    }

    /// The item it was made on, where it's made already.
    pub fn item(&self, store: &Store) -> Result<Option<String>, Refusal> {
        Ok(store.made(&made_id(self.operation())).map_err(storage_refusal)?.map(|made| made.item))
    }

    /// Kept with the change it's of, in the same `Store::change`.
    pub fn record(&self, store: &Store, item: &str, answer: Option<&Value>) -> Result<(), Error> {
        match (self, answer) {
            (Self::Here(operation), Some(answer)) => operation.put(store, answer),
            (Self::Here(_), None) => Ok(()),
            (Self::Sent(operation), answer) => store.put_made(&made_id(operation),
                Made { item: item.into(), answer: answer.cloned(), at: kuvo_store::now_ms() }),
        }
    }
}

/// What a change answered before, if it was made. Its words are only where it was made: another
/// computer that has become the main since says what it knows.
fn made(store: &Store, operation: &str) -> Result<Option<Value>, Refusal> {
    let Some(made) = store.made(&made_id(operation)).map_err(storage_refusal)? else { return Ok(None) };
    if made.answer.is_some() {
        return Ok(made.answer);
    }
    let view = store.view().map_err(storage_refusal)?;
    let item = [Place::Own, Place::Copy].iter().find_map(|place| there(&view.items(place), &made.item));
    Ok(Some(item.unwrap_or_else(|| said("This was done already. Its item is gone since."))))
}

/// What adding an item under this ID says where the item is here: only that very change makes one
/// with its ID (`Once::new_item`), so it's never put in the place of what was done with it since.
pub(in crate::queue::items) fn there(items: &[Arc<Item>], id: &str) -> Option<Value> {
    let item = items.iter().find(|item| item.id == id)?;
    Some(said(format!("This was done already: {} is {}.", read::item_name(&Value::Object((*item.saved).clone())), status_name(&item.status))))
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

    /// What the call says of its change is kept with it: something that fails after that says nothing else.
    #[test]
    fn a_failure_after_the_change_does_not_take_its_answer_back() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        let call = call("first", "Sow");
        Once::Here(call.clone()).record(&store, "wqi_a", Some(&said("Added"))).unwrap();
        assert_eq!(call.finish(&store, refused("The labels couldn't be read.")).ok().unwrap(), said("Added"));
        assert_eq!(call.claim(&store).ok().unwrap(), Some(said("Added")));
        assert_eq!(call.finish(&store, said("Added #1")).ok().unwrap(), said("Added #1"));
    }

    /// A call whose change was saved just before this computer went, and one another computer sent
    /// that the main before this one made: each is known, and only the second goes to the others.
    #[test]
    fn a_change_is_known_by_what_was_saved_with_it() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        let here = Once::Here(call("first", "Sow"));
        let sent = Once::Sent("wqa_1_sent".into());
        assert!(here.answered(&store).ok().unwrap().is_none() && sent.answered(&store).ok().unwrap().is_none());
        here.record(&store, "wqi_a", Some(&said("Added"))).unwrap();
        sent.record(&store, "wqi_a", None).unwrap();
        let store = Store::new(home.path());
        assert_eq!(here.answered(&store).ok().unwrap(), Some(said("Added")));
        assert_eq!(sent.answered(&store).ok().unwrap().unwrap()["isError"], false);
        assert_eq!(sent.item(&store).ok().unwrap().as_deref(), Some("wqi_a"));
        assert_eq!(store.view_and_made().unwrap().1.into_values().flatten().collect::<Vec<_>>(), [made_id("wqa_1_sent")]);
    }
}
