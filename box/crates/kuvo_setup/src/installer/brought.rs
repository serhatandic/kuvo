//! COMPAT(2027-03-11): A released Mac's own machine, brought into that Mac's new setup by the signed released-machine
//! update. The Mac reached it over SSH at the address it saved and proved the identity it saved
//! there; the machine checks whom it already trusts: no Mac (a 0.7.2 machine never kept a Mac's key)
//! or, from beta.1, its Mac's key, which the moved Mac's setup is led by. A machine already in a
//! setup, or trusting another Mac, is never brought along.
//! Goes once no supported upgrade, repair or rollback can reach this older installation.

use std::path::Path;

use kuvo_wire::{
    documents::{self, Envelope, Kind},
    keys::{address_of, encode},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    Error,
    actor::{LINK, write_link},
    model::{ComputerKind, Identity, Link, Position},
    random,
    storage::Files,
};

/// What a machine tells its Mac to be brought along: its own keys (made now where it had none,
/// kept where it had them), its name if it has one, and the Macs it trusts.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct BroughtComputer {
    pub key: String,
    pub sign: String,
    pub address: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default)]
    pub trusts: Vec<String>,
}

/// The Mac's answer: the signed roster and relay the machine adopts, or that it stays as it is
/// (it trusts another Mac, or this Mac doesn't know it by that key).
#[derive(Debug, Deserialize, Serialize)]
#[serde(untagged)]
pub enum Brought {
    Member { doc: Envelope, relay: String },
    Stays,
}

/// The machine's half before its new box starts. None for a machine that is in a setup already:
/// it stays as it is.
pub fn hold(home: &Path) -> Result<Option<BroughtComputer>, Error> {
    let files = Files::new(home.to_owned());
    let _lock = files.lock_link()?;
    let mut link = files.read::<Link>(LINK)?.unwrap_or_default();
    if link.setup.is_some() {
        return Ok(None);
    }
    let trusts = trusted_macs(&link);
    if link.key.is_none() {
        link.key = Some(encode(&random::<32>()?));
    }
    if link.sign.is_none() {
        link.sign = Some(encode(&random::<32>()?));
    }
    if link.secret.is_none() {
        link.secret = Some(encode(&random::<32>()?));
    }
    let own = Identity::read(&link)?;
    write_link(&files, &link, ComputerKind::Machine)?;
    Ok(Some(BroughtComputer {
        key: own.public.clone(),
        sign: own.sign.clone(),
        address: encode(&address_of(&own.secret)),
        name: link.name.clone().filter(|name| !name.is_empty()),
        trusts,
    }))
}

/// The machine takes the membership its Mac sent back over the same SSH session.
pub fn adopt(home: &Path, envelope: Envelope, relay: &str) -> Result<(), Error> {
    let refused = || Error::Installer("This computer can't join that setup.".into());
    let files = Files::new(home.to_owned());
    let _lock = files.lock_link()?;
    let mut link = files.read::<Link>(LINK)?.ok_or_else(refused)?;
    if link.setup.is_some() {
        return Err(refused());
    }
    let identity = Identity::read(&link)?;
    let doc = documents::verify(envelope).map_err(|_| refused())?;
    if doc.kind != Kind::Peers {
        return Err(refused());
    }
    let position: Position = doc
        .body
        .get("setup")
        .cloned()
        .and_then(|value| serde_json::from_value(value).ok())
        .ok_or_else(refused)?;
    let trusts = trusted_macs(&link);
    if !trusts.is_empty() && !trusts.contains(&position.primary) {
        return Err(refused());
    }
    super::join::adopt_membership(
        &mut link,
        &identity,
        &position.id,
        &position.primary,
        relay,
        doc,
    )?;
    write_link(&files, &link, ComputerKind::Machine)
}

/// COMPAT(2027-03-11): The Macs a released machine's link trusts: beta.1's `mac` and `macs`.
/// Goes once no supported upgrade, repair or rollback can reach this older installation.
fn trusted_macs(link: &Link) -> Vec<String> {
    let mut trusts: Vec<String> = link
        .extra
        .get("macs")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|mac| mac.as_str().or_else(|| mac["key"].as_str()))
        .map(str::to_owned)
        .collect();
    if let Some(mac) = link.extra.get("mac").and_then(Value::as_str).filter(|mac| !mac.is_empty())
        && !trusts.iter().any(|known| known == mac)
    {
        trusts.push(mac.to_owned());
    }
    trusts
}
