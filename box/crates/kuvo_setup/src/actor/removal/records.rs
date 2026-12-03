//! Removal records in the membership, and the answers made from them.
use super::*;

pub(super) fn released_link(before: &Link, setup: &Setup, key: &str) -> Link {
    let mut link = Link(kuvo_store::link::Link {
        key: before.key.clone(),
        sign: before.sign.clone(),
        secret: before.secret.clone(),
        relay: before.relay.clone(),
        name: before.name.clone(),
        devices_disabled: before.devices_disabled,
        ..Default::default()
    });
    for field in [
        "startsFromOthers",
        "formerDeviceRevocations",
        "formerPhoneIssuers",
        "installerCancellations",
    ] {
        if let Some(value) = before.extra.get(field) {
            link.extra.insert(field.into(), value.clone());
        }
    }
    link.extra.insert("phones".into(), json!([]));
    link.extra.insert("departedKey".into(), json!(key));

    let issuers = link
        .extra
        .entry("formerPhoneIssuers")
        .or_insert_with(|| json!({}));
    let prior = &mut issuers[&setup.sign];
    if !prior.is_array() {
        *prior = json!([]);
    }
    if let Some(scopes) = prior.as_array_mut()
        && !scopes.iter().any(|item| item == &setup.position.id)
    {
        scopes.push(json!(setup.position.id));
    }
    if let Some(removed) = before
        .extra
        .get("removed")
        .and_then(Value::as_array)
        .filter(|rows| !rows.is_empty())
    {
        let history = link
            .extra
            .entry("formerDeviceRevocations")
            .or_insert_with(|| json!({}));
        let prior = &mut history[&setup.position.id];
        if !prior.is_array() {
            *prior = json!([]);
        }
        if let Some(revoked) = prior.as_array_mut() {
            for row in removed {
                if !revoked
                    .iter()
                    .any(|old| old["key"] == row["key"] && old["pairing"] == row["pairing"])
                {
                    revoked.push(row.clone());
                }
            }
        }
    }
    link
}

pub(crate) fn retire_computer(
    roster: &mut Membership,
    setup: &str,
    peer: &Peer,
    primary: &str,
) -> Result<(), Error> {
    roster.left.push(peer.key.clone());
    let revisions = roster
        .extra
        .entry("removalRevisions")
        .or_insert_with(|| json!({}));
    let revisions = revisions
        .as_object_mut()
        .ok_or(Error::Invalid("removal revisions"))?;
    let revision = revisions
        .get(&peer.key)
        .and_then(Value::as_u64)
        .unwrap_or_default();
    revisions.insert(
        peer.key.clone(),
        json!(revision.checked_add(1).ok_or(Error::Capacity)?),
    );

    let history = roster.extra.entry("computerHistory").or_insert_with(|| {
        json!({
            "setup": setup, "slots": [], "retiredSigns": [],
        })
    });
    let slots = history["slots"]
        .as_array_mut()
        .ok_or(Error::Invalid("computer history"))?;
    for key in roster
        .boxes
        .iter()
        .map(|entry| &entry.key)
        .filter(|key| *key != primary)
        .chain(std::iter::once(&peer.key))
    {
        if !slots.iter().any(|slot| slot["key"] == *key) {
            slots.push(json!({"key": key}));
        }
    }
    if let Some(sign) = &peer.sign {
        let signs = history["retiredSigns"]
            .as_array_mut()
            .ok_or(Error::Invalid("retired signers"))?;
        if !signs.iter().any(|old| old == sign) {
            signs.push(json!(sign));
        }
    }
    history["retiredNames"][&peer.key] = json!(peer.name);
    if let Some(merged) = roster
        .extra
        .get_mut("mergedComputers")
        .and_then(Value::as_object_mut)
    {
        merged.shift_remove(&peer.key);
        if merged.is_empty() {
            roster.extra.shift_remove("mergedComputers");
        }
    }
    Ok(())
}

pub(super) fn read_removal(key: &str, value: &Value) -> Option<Removal> {
    let record: Removal = serde_json::from_value(value.clone()).ok()?;
    (record.peer.key == key && safe_token(&record.operation, 22, 43)).then_some(record)
}

pub(super) fn removal_for(roster: &Membership, key: &str) -> Option<Removal> {
    read_removal(key, roster.extra.get("removals")?.get(key)?)
}

pub(crate) fn retired_member(roster: &Membership, identity: &Identity) -> bool {
    roster.left.contains(&identity.public)
        && removal_for(roster, &identity.public).is_some_and(|record| {
            record.exchanges_mail() && record.peer.sign.as_deref() == Some(&identity.sign)
        })
}

pub(crate) enum WipeProgress {
    Pending,
    Delivered,
    Closed,
    Review(String),
}

pub(crate) fn wipe_progress(link: &Link, key: &str, operation: &str) -> WipeProgress {
    let Ok(roster) = link.member_list() else {
        return WipeProgress::Pending;
    };
    let Some(record) =
        removal_for(&roster, key).filter(|record| record.wipe && record.operation == operation)
    else {
        return WipeProgress::Pending;
    };
    if record.delivered && record.resolution().is_none() {
        WipeProgress::Delivered
    } else if let Some(error) = record.wipe_row().error {
        WipeProgress::Review(error)
    } else if record.resolution().is_some() {
        WipeProgress::Closed
    } else {
        WipeProgress::Pending
    }
}

pub(crate) fn pending_wipes(link: &Link) -> Vec<PendingWipe> {
    let Ok(roster) = link.member_list() else {
        return Vec::new();
    };
    roster
        .extra
        .get("removals")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(key, value)| {
            let record = read_removal(key, value)?;
            let current = roster.boxes.iter().any(|peer| peer.key == *key);
            let local = record.extra.get("local").and_then(Value::as_bool) == Some(true)
                && current
                && roster.boxes.len() == 1;
            let removed = !current && roster.left.contains(key);
            if !record.wipe
                || record.delivered
                || (!local && !removed)
                || record.resolution().is_some()
            {
                return None;
            }
            record.host()?;
            Some(record.wipe_row())
        })
        .collect()
}

pub(super) fn insert_removal(roster: &mut Membership, record: &Removal) -> Result<(), Error> {
    let records = roster.extra.entry("removals").or_insert_with(|| json!({}));
    records
        .as_object_mut()
        .ok_or(Error::Invalid("removals"))?
        .insert(record.peer.key.clone(), json!(record));
    Ok(())
}

pub(super) fn unlinked(operation: &str, save: Option<crate::Receipt>) -> Response {
    let mut value =
        json!({"removal": {"operation": operation, "state": "unlinked", "accessRemoved": true}});
    if let Some(save) = save {
        value = with_receipt(value, save);
    }
    Response::ok(value)
}

pub(super) fn removal_reply(record: &Removal, save: Option<crate::Receipt>) -> Response {
    if !record.wipe {
        return unlinked(&record.operation, save);
    }
    let row = record.wipe_row();
    let plan = record.plan();
    let prepared = record
        .extra
        .get("generation")
        .and_then(Value::as_str)
        .is_some_and(|generation| safe_token(generation, 43, 43));
    let state = match record.resolution() {
        Some(resolution) => resolution,
        _ if record.delivered => "wiped",
        _ if row.error.is_some() => "review",
        _ if !prepared && plan.is_some_and(|plan| plan.get("moveTo").is_some()) => "moving",
        _ if !prepared && plan.is_some_and(|plan| plan["archive"] == true) => "exporting",
        _ => "wipe-pending",
    };
    let mut value = json!({"removal": {
        "operation": record.operation, "state": state, "accessRemoved": true,
    }});
    if let Some(error) = row.error {
        value["message"] = json!(error);
    }
    if state == "review"
        && let Some(action) = row.next_action
    {
        value["removal"]["nextAction"] = json!(action);
    }
    if let Some(unresolved) = row.unresolved {
        value["unresolved"] = json!(unresolved);
    }
    if let Some(point) = record.extra.get("export")
        && point["source"].is_string()
        && point["id"].is_string()
        && point["at"].is_number()
    {
        value["export"] = json!({"source": point["source"], "id": point["id"], "at": point["at"]});
    }
    if let Some(save) = save {
        value = with_receipt(value, save);
    }
    Response::ok(value)
}

pub(super) fn local_wipe_reply(operation: &str, save: crate::Receipt) -> Response {
    let mut value = json!({"removal": {"operation": operation, "state": "wipe-pending", "accessRemoved": true}});
    if std::env::var_os("KUVO_BOX").is_none_or(|kind| kind != "mac") {
        value["offer"] = json!("reinstall-local");
    }
    Response::ok(with_receipt(value, save))
}

pub(super) fn answer(status: u16, message: &str) -> Response {
    Response {
        status,
        value: json!({"message": message}),
    }
}
