//! Who or what holds a queue: its one state of being paused. Saved with the `paused` that older
//! versions and the agents' lines read.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value, json};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum HeldBy {
    /// The person stopped it, or held what waits.
    Person,
    /// The agent that started the conversation stopped it.
    Lead,
    /// Its last turn failed.
    Failure,
    /// A usage limit, until it's over; or for the person after one (`waits_for_you`).
    Limit,
    /// The selected account must be signed in before the conversation can run.
    SignIn,
    /// What waits is too old to go by itself.
    Age,
    /// Nothing says who: an older version's pause, or an owner a newer one named.
    #[serde(other)]
    Unknown,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
struct Saved {
    paused: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    held_by: Option<HeldBy>,
}

pub(super) fn serialize<S: Serializer>(held_by: &Option<HeldBy>, to: S) -> Result<S::Ok, S::Error> {
    Saved { paused: held_by.is_some(), held_by: *held_by }.serialize(to)
}

pub(super) fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<Option<HeldBy>, D::Error> {
    let saved = Saved::deserialize(from)?;
    Ok(saved.held_by.filter(|_| saved.paused))
}

/// COMPAT(2027-03-11): A saved or carried queue's owner put in its one field, from what an older
/// version wrote: `paused`, `userPaused` and the limit it stopped at. An older version that changed
/// a queue this one saved leaves `heldBy` as it was, so its own fields go first.
/// Goes when all supported peers, clients and rollback releases use the replacement.
pub(super) fn settle(row: &mut Map<String, Value>) {
    let yours = row.remove("userPaused").is_some_and(|yours| yours == true);
    // Beta 105 rewrites an unrecognised owner as "unknown" on any
    // edit. Its preserved wait identifies that pause. A real Stop or
    // Resume still takes precedence.
    if !yours && row.get("paused") == Some(&json!(true)) && row.get("heldBy") == Some(&json!("unknown"))
        && ["signInStop", "modelWait"].iter().any(|key| row.get(*key).is_some_and(|v| !v.is_null()))
    {
        row.insert("heldBy".into(), json!(HeldBy::SignIn));
    }
    // An earlier reader can stop or resume a newer version's queue.
    if yours || row.get("paused") != Some(&json!(true)) || row.get("heldBy") != Some(&json!("signIn")) {
        row.remove("signInStop");
        if row.get("heldBy") != Some(&json!("person")) && row.get("heldBy") != Some(&json!("lead")) {
            row.remove("modelWait");
        }
    }
    if row.get("paused") != Some(&json!(true)) {
        row.remove("heldBy");
        return;
    }
    let said = |field: &str| row.get(field).is_some_and(|value| !value.is_null());
    let owner = if yours {
        json!(HeldBy::Person)
    } else if said("heldBy") {
        row["heldBy"].clone()
    } else if said("limitStop") || said("waitsForYou") {
        json!(HeldBy::Limit)
    } else {
        json!(HeldBy::Unknown)
    };
    if owner == json!(HeldBy::Person) {
        row.remove("limitStop");
    }
    row.insert("heldBy".into(), owner);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::queue::Queue;

    #[test]
    fn a_queues_owner_is_read_from_what_any_version_saved_and_kept_as_one() {
        let limit = json!({ "message": "Usage limit reached.", "resetsAt": 5 });
        for (saved, owner, keeps_limit) in [
            (json!({ "paused": false }), None, false),
            (json!({ "paused": true }), Some(HeldBy::Unknown), false),
            (json!({ "paused": true, "userPaused": true }), Some(HeldBy::Person), false),
            (json!({ "paused": true, "limitStop": limit }), Some(HeldBy::Limit), true),
            (json!({ "paused": true, "userPaused": true, "limitStop": limit }), Some(HeldBy::Person), false),
            (json!({ "paused": true, "waitsForYou": { "reason": "old", "since": 5 } }), Some(HeldBy::Limit), false),
            (json!({ "paused": true, "heldBy": "lead" }), Some(HeldBy::Lead), false),
            (json!({ "paused": true, "heldBy": "a newer one" }), Some(HeldBy::Unknown), false),
            // An older version stopped it, or let it go, after this one had saved its owner.
            (json!({ "paused": true, "heldBy": "lead", "userPaused": true }), Some(HeldBy::Person), false),
            (json!({ "paused": false, "heldBy": "lead" }), None, false),
        ] {
            let mut row = saved.as_object().unwrap().clone();
            settle(&mut row);
            let queue: Queue = serde_json::from_value(row.into()).unwrap();
            assert_eq!(queue.held_by, owner, "{saved}");
            assert_eq!(queue.limit_stop.is_some(), keeps_limit, "{saved}");
            let kept = serde_json::to_value(&queue).unwrap();
            assert_eq!(kept["paused"], owner.is_some(), "{saved}");
            assert_eq!(kept.get("heldBy").is_some(), owner.is_some(), "{saved}");
            assert!(kept.get("userPaused").is_none(), "{saved}");
        }
    }
}
