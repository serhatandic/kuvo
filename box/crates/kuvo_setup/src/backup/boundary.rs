//! Membership and ownership proofs for released computers finishing an
//! already-started archive recovery. New boxes never initiate this workflow.
use serde_json::{Value, json};
use crate::model::{Link, SharedKind};
use super::{Error, Result, Source};

fn setup_error(error: crate::Error) -> Error {
    Error::Detail(error.to_string())
}

pub(super) fn assignments(link: &Link) -> serde_json::Map<String, Value> {
    let mut ownership = serde_json::Map::new();
    for kind in [
        SharedKind::OwnershipAssignments,
        SharedKind::OwnershipRecovery,
    ] {
        if let Some(records) = link.value(kind).and_then(Value::as_object) {
            ownership.extend(records.clone());
        }
    }
    ownership
}

pub(crate) fn match_replacement(
    link: &Link,
    own: &str,
    source: &Source,
    previous: &str,
    replacement: &str,
) -> Result<Option<Value>> {
    if previous == replacement
        || !super::url_token(previous, 43)
        || !super::url_token(replacement, 43)
    {
        return Err(Error::Message(
            "Choose the old computer and its new membership.",
        ));
    }
    let roster = link.member_list().map_err(setup_error)?;
    let live = |key: &str| roster.boxes.iter().any(|peer| peer.key == key);
    if !roster.left.iter().any(|key| key == previous)
        || live(previous)
        || !live(replacement)
        || own == replacement
    {
        return Err(Error::Message(
            "On the main computer, remove the old membership and add the replacement with fresh keys first.",
        ));
    }
    if !permits_replacement(&roster, previous, replacement) {
        return Err(Error::Message(
            "The selected replacement conflicts with the setup’s computer history.",
        ));
    }
    let key = format!("replacement:{previous}");
    let choice = json!({ "computer": replacement, "source": source });
    if assignments(link).get(&key) == Some(&choice) {
        return Ok(None);
    }
    let mut recovery = link
        .value(SharedKind::OwnershipRecovery)
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    recovery.insert(key, choice);
    Ok(Some(Value::Object(recovery)))
}

fn permits_replacement(
    roster: &crate::model::Membership,
    previous: &str,
    replacement: &str,
) -> bool {
    let Some(slots) = roster
        .extra
        .get("computerHistory")
        .and_then(|history| history.get("slots"))
        .and_then(Value::as_array)
    else {
        return true;
    };
    let includes = |previous_list: &[Value]| {
        previous_list
            .iter()
            .any(|key| key.as_str() == Some(previous))
    };
    slots.iter().all(|slot| {
        let id = slot.get("key").and_then(Value::as_str);
        let list = slot
            .get("previous")
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice);
        if id == Some(replacement) {
            list.is_empty() || includes(list)
        } else {
            !includes(list)
        }
    })
}

#[derive(Clone, serde::Deserialize, serde::Serialize)]
pub(crate) struct Approval {
    pub source: Source,
    pub origin: String,
    pub setup: String,
}

pub(crate) fn proof(link: &Link, sender: &str, request: &Approval) -> Result<String> {
    let refused = || Error::Message("The main computer has no current match for this replacement.");
    let position = link.setup().map_err(|_| refused())?;
    let roster = link.member_list().map_err(|_| refused())?;
    let active = |member: &str| roster.boxes.iter().any(|peer| peer.key == member);
    if position.position.id != request.setup
        || !super::url_token(&request.origin, 43)
        || !active(sender)
        || active(&request.origin)
        || !roster.left.contains(&request.origin)
        || !permits_replacement(&roster, &request.origin, sender)
    {
        return Err(refused());
    }
    let ownership = assignments(link);
    let choice = ownership
        .get(&format!("replacement:{}", request.origin))
        .ok_or_else(refused)?;
    if choice.get("computer").and_then(Value::as_str) != Some(sender)
        || choice.get("source") != Some(&serde_json::to_value(&request.source)?)
    {
        return Err(refused());
    }
    wire_boundary(link)
}

fn wire_boundary(link: &Link) -> Result<String> {
    let setup = link.setup().map_err(setup_error)?;
    let mut roster = link.member_list().map_err(setup_error)?;
    if let Some(history) = roster
        .extra
        .get_mut("computerHistory")
        .and_then(Value::as_object_mut)
    {
        history.shift_remove("retiredNames");
    }
    let ownership = link.value(SharedKind::OwnershipRecovery).map_or_else(
        || {
            link.value(SharedKind::OwnershipAssignments)
                .cloned()
                .unwrap_or(Value::Null)
        },
        |_| Value::Object(assignments(link)),
    );
    Ok(crate::model::fingerprint(&json!({
        "assignments": ownership, "membership": roster, "epoch": setup.position.epoch,
    })))
}
