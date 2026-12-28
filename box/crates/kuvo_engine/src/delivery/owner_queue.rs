//! The queue of a conversation on another computer, as that computer says it, for a client here
//! following what it sent there (`kuvo/sessions/:id/delivery/events?computer=…`): followed through
//! this box's own peer route only while the client follows, so a message waiting there for the
//! run shows with those still waiting here, until the agent has it.

use std::time::Duration;

use futures_util::StreamExt;
use http::Method;
use http_body_util::BodyExt;
use kuvo_os::timer_fires::{self, Timer};
use kuvo_server::{Caller, DispatchRequest, Dispatcher};
use serde_json::{Value, json};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

/// How long before a follow that ended or wasn't had is asked again, at first and at most.
const AGAIN: Duration = Duration::from_secs(2);
const AGAIN_MOST: Duration = Duration::from_secs(30);

/// `owner`'s queue for `session` as it last said it (none until it has), kept current until `stop`.
/// A follow that ends is opened again; what it said last stands meanwhile, so nothing waiting
/// there drops out of sight while it's away.
pub(super) fn follow(dispatcher: Dispatcher, caller: Caller, owner: &str, session: &str, stops: bool, stop: CancellationToken) -> watch::Receiver<Option<Value>> {
    let (tell, told) = watch::channel(None);
    let options = if stops { "?stops=1" } else { "" };
    let path = format!("kuvo/peer-session/{owner}/{session}/queue/events{options}");
    tokio::spawn(async move {
        let mut again = AGAIN;
        loop {
            let request = DispatchRequest { method: Method::GET, path: path.clone(), headers: Default::default(), body: Default::default(), caller: caller.clone() };
            let reply = tokio::select! {
                () = stop.cancelled() => return,
                reply = dispatcher.dispatch(request, stop.clone()) => reply,
            };
            if reply.status.is_success() {
                let mut body = reply.body.into_data_stream();
                let mut pending = Vec::new();
                loop {
                    let piece = tokio::select! {
                        () = stop.cancelled() => return,
                        piece = body.next() => piece,
                    };
                    let Some(Ok(bytes)) = piece else { break };
                    pending.extend_from_slice(&bytes);
                    while let Some(end) = pending.iter().position(|byte| *byte == b'\n') {
                        let line: Vec<u8> = pending.drain(..=end).collect();
                        if let Ok(mut queue) = serde_json::from_slice::<Value>(&line)
                            && queue.is_object()
                        {
                            again = AGAIN;
                            tell.send_modify(|told: &mut Option<Value>| {
                                // (`items: null`: its agents couldn't be read just then. What it
                                // listed last stands, so nothing waiting there blinks out.)
                                if queue["items"].is_null() {
                                    queue["unavailable"] = json!(true);
                                    if let Some(last) = told.as_mut() {
                                        queue["items"] = last["items"].take();
                                    }
                                }
                                *told = Some(queue);
                            });
                        }
                    }
                }
            }
            // A reader resuming its view must be able to finish even if this
            // subscription can't be opened. Keep retrying as before.
            tell.send_if_modified(|last| {
                let queue = last.get_or_insert_with(|| json!({}));
                if queue["unavailable"] == true { return false; }
                queue["unavailable"] = json!(true);
                true
            });
            tokio::select! {
                () = stop.cancelled() => return,
                () = timer_fires::sleep(Timer::DeliveryFollow, again) => {}
            }
            again = (again * 2).min(AGAIN_MOST);
        }
    });
    told
}

/// What a client here is shown of the conversation's queue: the owner's, then what still waits
/// here for it (one the owner lists isn't listed twice).
pub(super) fn merged(mut here: Value, owner: Option<&Value>) -> Value {
    let Some(owner) = owner else { return partial(here) };
    if owner["items"].is_null() && owner.get("paused").is_none() {
        here["unavailable"] = json!(true);
        return partial(here);
    }
    let waiting = here["items"].as_array_mut().map(std::mem::take).unwrap_or_default();
    let mut shown = owner.clone();
    let listed = shown["items"].as_array().cloned().unwrap_or_default();
    let waiting = waiting.into_iter()
        .filter(|item| !listed.iter().any(|there| there["id"] == item["id"]))
        .collect::<Vec<_>>();
    // If the owner already lists the draft, it is no longer "not sent", even
    // if its durable receipt has yet to reach this computer.
    let line = here.get("deliveryLine")
        .filter(|line| waiting.iter().any(|item| item.get("deliveryLine") == Some(*line)))
        .or_else(|| waiting.iter().find_map(|item| item.get("deliveryLine")));
    if let Some(line) = line {
        shown["deliveryLine"] = line.clone();
    }
    let mut items = listed;
    items.extend(waiting);
    shown["items"] = json!(items);
    for (key, default) in [("paused", json!(false)), ("held", json!([]))] {
        if shown.get(key).is_none() {
            shown[key] = default;
        }
    }
    if owner["items"].is_array() && owner["unavailable"] != true {
        shown["complete"] = json!(true);
        shown
    } else {
        partial(shown)
    }
}

/// The outbox alone still tells us about drafts saved here. An empty
/// outbox says nothing about the owner's rows, even to an older client.
pub(super) fn partial(mut shown: Value) -> Value {
    shown["complete"] = json!(false);
    if shown["items"].as_array().is_some_and(Vec::is_empty) {
        shown["items"] = Value::Null;
    }
    shown
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_owner_copy_no_longer_says_the_message_is_not_sent() {
        let unsent = "Not sent yet · waiting to reach Owner";
        let unconfirmed = "Waiting for Owner to confirm delivery";
        let here = json!({"items": [
            {"id": "msg_sent", "deliveryLine": unsent},
            {"id": "msg_waiting", "deliveryLine": unconfirmed}
        ], "deliveryLine": unsent});
        let owner = json!({"items": [{"id": "msg_sent"}]});
        let shown = merged(here, Some(&owner));
        assert_eq!(shown["deliveryLine"], unconfirmed);
        assert_eq!(shown["items"], json!([
            {"id": "msg_sent"}, {"id": "msg_waiting", "deliveryLine": unconfirmed}
        ]));
        let here = json!({"items": [{"id": "msg_sent", "deliveryLine": unsent}],
            "deliveryLine": unsent});
        assert!(merged(here, Some(&owner)).get("deliveryLine").is_none());
    }

    #[test]
    fn the_owners_queue_comes_first_and_what_waits_here_after_it_once() {
        let here = json!({ "paused": false, "held": [], "items": [{ "id": "msg_b" }, { "id": "msg_c" }] });
        let owner = json!({ "paused": true, "held": ["msg_a"], "items": [{ "id": "msg_a", "delivery": "queue" }, { "id": "msg_b", "delivery": "queue" }] });
        assert_eq!(merged(here.clone(), Some(&owner)), json!({ "paused": true, "held": ["msg_a"], "complete": true,
            "items": [{ "id": "msg_a", "delivery": "queue" }, { "id": "msg_b", "delivery": "queue" }, { "id": "msg_c" }] }));
        assert_eq!(merged(here.clone(), None), partial(here));
    }
}
