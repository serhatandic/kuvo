//! A pause and the prerequisite it covers. Older versions and agents' lines
//! read the resulting `paused` and `heldBy` without knowing that distinction.

use super::{
    LimitStop,
    sign_in::{Plan, Stop},
};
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

/// A single reason to wait. A person's Stop can cover it, never replace it.
/// Only the owner is projected to older readers as paused/heldBy.
#[derive(Clone, Default, PartialEq)]
pub(super) struct Hold {
    pub pause: Option<HeldBy>,
    pub wait: Wait,
}

#[derive(Clone, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum Wait {
    #[default]
    None,
    First,
    Checking,
    Plan(Plan),
    SignIn(Stop),
    Limit(LimitStop),
}

impl Hold {
    pub fn owner(&self) -> Option<HeldBy> {
        self.pause.or(match &self.wait {
            Wait::None => None,
            Wait::Limit(stop) => (!stop.releasing).then_some(HeldBy::Limit),
            _ => Some(HeldBy::SignIn),
        })
    }

    pub fn limit(&self) -> Option<&LimitStop> {
        match &self.wait {
            Wait::Limit(stop) if self.pause.is_none() => Some(stop),
            _ => None,
        }
    }

    pub fn limit_mut(&mut self) -> Option<&mut LimitStop> {
        match &mut self.wait {
            Wait::Limit(stop) if self.pause.is_none() => Some(stop),
            _ => None,
        }
    }

    pub fn account(&self) -> bool {
        matches!(
            self.wait,
            Wait::First | Wait::Checking | Wait::Plan(_) | Wait::SignIn(_)
        )
    }
}

// Keep the saved keys that older releases know. Only one carries a value.
// 105 can release a limitStop by itself, so a covered limit travels under
// modelWait just like the other waits that 105 leaves alone.
#[derive(Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
struct Saved {
    paused: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    held_by: Option<HeldBy>,
    #[serde(skip_serializing_if = "Option::is_none")]
    limit_stop: Option<LimitStop>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sign_in_stop: Option<Stop>,
    #[serde(skip_serializing_if = "Option::is_none")]
    model_wait: Option<Wait>,
}

pub(super) fn serialize<S: Serializer>(hold: &Hold, to: S) -> Result<S::Ok, S::Error> {
    let held_by = hold.owner();
    let mut saved = Saved {
        paused: held_by.is_some(),
        held_by,
        ..Default::default()
    };
    match &hold.wait {
        Wait::None => (),
        Wait::Limit(stop) if hold.pause.is_none() => saved.limit_stop = Some(stop.clone()),
        Wait::SignIn(stop) => saved.sign_in_stop = Some(stop.clone()),
        wait => saved.model_wait = Some(wait.clone()),
    }
    saved.serialize(to)
}

pub(super) fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<Hold, D::Error> {
    let saved = Saved::deserialize(from)?;
    let mut pause = saved.held_by.filter(|_| saved.paused);
    let mut wait = saved
        .model_wait
        .or_else(|| saved.sign_in_stop.map(Wait::SignIn))
        .or_else(|| saved.limit_stop.map(Wait::Limit))
        .unwrap_or_default();
    match pause {
        Some(HeldBy::SignIn) => {
            pause = None;
            if wait == Wait::None {
                wait = Wait::Checking;
            }
        }
        Some(HeldBy::Limit) if wait != Wait::None => pause = None,
        _ => (),
    }
    Ok(Hold { pause, wait })
}

/// COMPAT(2027-03-11): A saved or carried queue's owner put in its one field, from what an older
/// version wrote: `paused`, `userPaused` and the limit it stopped at. An older version that changed
/// a queue this one saved leaves `heldBy` as it was, so its own fields go first.
/// Goes when all supported peers, clients and rollback releases use the replacement.
pub(super) fn settle(row: &mut Map<String, Value>) {
    // Pre-release queues could contain an open page. Never promote it
    // on restart. Keep only the prerequisite it covered, if any.
    if let Some(wait) = row.get_mut("modelWait")
        && wait.pointer("/plan/confirmed").is_some_and(|v| v == false)
    {
        *wait = wait.pointer_mut("/plan/previous").map(Value::take).unwrap_or(json!("checking"));
    }
    let old = row.get("signInStop").or_else(|| row.get("modelWait")?.get("signIn"));
    if let Some(stop) = old.filter(|stop| stop["interrupted"] == true) {
        row.insert("interruptedAt".into(), stop["since"].clone());
    }
    let yours = row.remove("userPaused").is_some_and(|yours| yours == true);
    // Beta 105 rewrites an unrecognised owner as "unknown" on any
    // edit. Its preserved wait identifies that pause.
    if !yours
        && row.get("paused") == Some(&json!(true))
        && row.get("heldBy") == Some(&json!("unknown"))
        && ["signInStop", "modelWait"]
            .iter()
            .any(|key| row.get(*key).is_some_and(|v| !v.is_null()))
    {
        row.insert("heldBy".into(), json!(HeldBy::SignIn));
    }
    // A Stop covers the wait. A Resume on an older reader lifts
    // just that Stop, too. Keep the prerequisite until it is met.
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
    fn an_old_unfinished_choice_cannot_replace_the_original_wait() {
        let mut row = json!({"paused":true,"heldBy":"signIn","modelWait":{"plan":{
            "provider":"new","before":null,"began":10,"confirmed":false,
            "previous":{"signIn":{"account":{"id":"old","name":"Old","shortName":"Old"},
                "side":"agents","first":"signIn","why":"ended","since":8,"interrupted":true}}
        }}});
        settle(row.as_object_mut().unwrap());
        let queue: Queue = serde_json::from_value(row).unwrap();
        assert_eq!(queue.sign_in().unwrap().need.account.id, "old");
        assert_eq!(queue.interrupted_at, Some(8));
    }

    #[test]
    fn resume_uncovers_the_same_wait_across_a_restart() {
        for (reason, value) in [
            (
                "limitStop",
                json!({ "message":"Usage limit reached.", "resetsAt":5 }),
            ),
            (
                "signInStop",
                json!({"account":{"id":"example","name":"Example","shortName":"Example"},
                "side":"agents","first":"signIn","why":"ended","since":1,"failed":"earlier"}),
            ),
            ("modelWait", json!("first")),
            (
                "modelWait",
                json!({"plan":{"provider":"example","before":null,"began":2,"confirmed":true}}),
            ),
        ] {
            let mut queue: Queue = serde_json::from_value(json!({(reason): value})).unwrap();
            let original = queue.hold.clone();
            assert!(queue.is_paused());
            for who in [HeldBy::Lead, HeldBy::Person] {
                queue.hold.pause = Some(who);
                let mut saved = serde_json::to_value(&queue).unwrap();
                assert_eq!(saved["heldBy"], json!(who));
                assert!(saved.get("limitStop").is_none());
                settle(saved.as_object_mut().unwrap());
                queue = serde_json::from_value(saved).unwrap();
                assert!(queue.hold.limit().is_none());
                queue.resume();
                assert!(queue.hold == original, "{reason}");
                assert!(queue.is_paused());
            }
        }
    }

    #[test]
    fn a_queues_owner_is_read_from_what_any_version_saved_and_kept_as_one() {
        let limit = json!({ "message": "Usage limit reached.", "resetsAt": 5 });
        for (saved, owner, keeps_limit) in [
            (json!({ "paused": false }), None, false),
            (json!({ "paused": true }), Some(HeldBy::Unknown), false),
            (
                json!({ "paused": true, "userPaused": true }),
                Some(HeldBy::Person),
                false,
            ),
            (
                json!({ "paused": true, "limitStop": limit }),
                Some(HeldBy::Limit),
                true,
            ),
            (
                json!({ "paused": true, "userPaused": true, "limitStop": limit }),
                Some(HeldBy::Person),
                false,
            ),
            (
                json!({ "paused": true, "waitsForYou": { "reason": "old", "since": 5 } }),
                Some(HeldBy::Limit),
                false,
            ),
            (
                json!({ "paused": true, "heldBy": "lead" }),
                Some(HeldBy::Lead),
                false,
            ),
            (
                json!({ "paused": true, "heldBy": "a newer one" }),
                Some(HeldBy::Unknown),
                false,
            ),
            // An older version stopped it, or let it go, after this one had saved its owner.
            (
                json!({ "paused": true, "heldBy": "lead", "userPaused": true }),
                Some(HeldBy::Person),
                false,
            ),
            (json!({ "paused": false, "heldBy": "lead" }), None, false),
        ] {
            let mut row = saved.as_object().unwrap().clone();
            settle(&mut row);
            let queue: Queue = serde_json::from_value(row.into()).unwrap();
            assert_eq!(queue.hold.owner(), owner, "{saved}");
            assert_eq!(queue.hold.limit().is_some(), keeps_limit, "{saved}");
            let kept = serde_json::to_value(&queue).unwrap();
            assert_eq!(kept["paused"], owner.is_some(), "{saved}");
            assert_eq!(kept.get("heldBy").is_some(), owner.is_some(), "{saved}");
            assert!(kept.get("userPaused").is_none(), "{saved}");
        }
    }
}
