//! COMPAT(2027-03-11): The computers a released 0.7.2 Mac kept over SSH. This computer reaches them
//! over that same SSH once more, to give them their signed update and bring them into its setup
//! (`kuvo-box`'s `updates/released_machines.rs`); from then on they're reached as every other. Goes
//! when updates from 0.7.2 do, with everything in this folder.

mod account_hold;
mod address;
mod saved_machine;
mod transport;

pub use account_hold::account_held;
pub use saved_machine::{SavedMachine, SavedOutput, with_saved_machine};

use serde_json::{Value, json};

use self::address::Address;
use crate::storage::Files;

const PHONE_LINK: &str = "phone-link.json";

/// The computers this one set up over SSH, by key, at the addresses it set them up at. None while
/// its list of machines can't be read.
pub(crate) fn saved_connections(
    files: &Files,
) -> Option<std::collections::BTreeMap<String, kuvo_peers::manage::SavedSsh>> {
    let link = files.read::<crate::model::Link>("run/link.json").ok().flatten()?;
    let saved = saved_machines(files).ok()?;
    let roster = link.member_list().ok()?;
    Some(
        roster
            .boxes
            .iter()
            .filter_map(|peer| {
                let destination = saved_ssh_destination(files, &saved, &link, peer)
                    .ok()
                    .flatten()
                    .filter(|destination| Address::read(destination).is_ok())?;
                let distro = saved.iter().find(|row| row["destination"] == destination)
                    .and_then(|row| row["wslDistro"].as_str())
                    .filter(|name| kuvo_os::ssh_address::distro_name(name))
                    .map(str::to_owned);
                Some((peer.key.clone(), kuvo_peers::manage::SavedSsh { destination, distro }))
            })
            .collect(),
    )
}

pub(crate) fn saved_machines(files: &Files) -> Result<Vec<Value>, crate::Error> {
    let unreadable = || crate::Error::Invalid("saved list of machines");
    if let Some(records) = files.read::<Vec<Value>>("machines.json")? {
        if records.iter().all(|row| row["destination"].is_string()) {
            return Ok(records);
        }
        return Err(unreadable());
    }
    if let Some(links) =
        kept_hosts_files(files).read::<serde_json::Map<String, Value>>(PHONE_LINK)?
        && let Some(machines) = links.get("machines").filter(|value| !value.is_null())
        && !machines.as_object().is_some_and(|items| items.is_empty())
    {
        return Err(unreadable());
    }
    Ok(Vec::new())
}

fn kept_hosts_files(files: &Files) -> Files {
    if kuvo_os::platform::ON_MAC
        && kuvo_os::mac_box::started_by_mac_app()
        && let Some(parent) = files.root().parent()
    {
        Files::new(parent.to_owned())
    } else {
        files.clone()
    }
}

/// The key the phone link knew a saved machine by (`phone-link.json` `machines`), if it did.
pub(crate) fn saved_host_key(files: &Files, destination: &str) -> Result<Option<String>, crate::Error> {
    Ok(kept_hosts_files(files)
        .read::<serde_json::Map<String, Value>>(PHONE_LINK)?
        .and_then(|whole| whole.get("machines")?.get(destination)?.get("key")?.as_str().map(str::to_owned)))
}

pub(crate) fn keep_ssh_host(
    files: &Files,
    destination: &str,
    peer: &crate::model::Peer,
) -> Result<(), crate::Error> {
    let files = kept_hosts_files(files);
    let path = files.path("phone-link.json.lock");
    let _lock = kuvo_store::locks::OwnedLock::acquire(&path, std::time::Duration::from_secs(2))
        .map_err(|source| crate::Error::File {
            action: "locking the saved SSH hosts at",
            path,
            source,
        })?;
    let mut whole = files
        .read::<serde_json::Map<String, Value>>(PHONE_LINK)?
        .unwrap_or_default();
    let mut machines = whole
        .remove("machines")
        .and_then(|value| match value {
            Value::Object(machines) => Some(machines),
            _ => None,
        })
        .unwrap_or_default();
    machines.insert(
        destination.into(),
        json!({
            "name": peer.name, "address": peer.address, "key": peer.key,
            "sign": peer.sign, "anotherMac": false, "peers": true,
        }),
    );
    whole.insert("machines".into(), Value::Object(machines));
    files.write(PHONE_LINK, &whole)
}

pub(crate) fn saved_ssh_destination(
    files: &Files,
    saved: &[Value],
    link: &crate::model::Link,
    peer: &crate::model::Peer,
) -> Result<Option<String>, crate::Error> {
    let kept = kept_hosts_files(files)
        .read::<Value>(PHONE_LINK)?
        .unwrap_or_default();
    Ok(saved.iter().find_map(|row| {
        let destination = row["destination"].as_str()?;
        if let Some(bound) = kept["machines"][destination]["key"].as_str() {
            return (bound == peer.key).then(|| destination.to_owned());
        }
        // Earlier Rust enrollments kept their address on the roster. The local
        // issuer's retained claim ties that record to the same peer.
        (peer.extra.get("id").and_then(Value::as_str) == Some(destination)
            && link.installer_invites.values().any(|invite| {
                invite
                    .claim
                    .as_ref()
                    .is_some_and(|claim| claim.matches(peer))
            }))
        .then(|| destination.to_owned())
    }))
}

pub(crate) fn forget_ssh_destination(
    files: &Files,
    link: &crate::model::Link,
    destination: &str,
) -> Result<(), crate::Error> {
    let mut saved = saved_machines(files)?;
    if let Some(kept) = kept_hosts_files(files).read::<Value>(PHONE_LINK)?
        && let Some(key) = kept["machines"][destination]["key"].as_str()
        && link.member_list()?.boxes.iter().any(|peer| peer.key == key)
    {
        return Ok(());
    }
    let before = saved.len();
    saved.retain(|row| row["destination"] != destination);
    if saved.len() != before {
        files.write("machines.json", &saved)?;
    }
    Ok(())
}
