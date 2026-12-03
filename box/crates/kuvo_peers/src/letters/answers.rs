//! A promised answer remains a disk obligation until its stable letter is in the outbox.

use std::{io, path::{Path, PathBuf}};
use kuvo_store::files;
use kuvo_wire::keys::encode;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use super::{Id, Letter, Delivered, ComputerKey, delivered};

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Duty {
    pub id: Id,
    pub session: String,
    pub prompt: String,
    pub addressed: String,
    pub peer: String,
    pub at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply: Option<String>,
}

impl Duty {
    pub fn new(id: &Id, session: &str, prompt: String, addressed: &str, peer: ComputerKey, at: u64) -> Self {
        Self { id: id.clone(), session: session.into(), prompt, addressed: addressed.into(), peer: encode(&peer), at, reply: None }
    }
    pub fn valid(&self, id: &Id) -> bool {
        &self.id == id && crate::ownership::session_id(&self.session)
            && crate::ownership::session_id(&self.addressed)
            && self.prompt.strip_prefix("msg_").is_some_and(|suffix| !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_alphanumeric()))
            && kuvo_wire::keys::decode_exact::<32>(&self.peer).is_some()
    }
    pub fn letter(&self) -> io::Result<(Id, Letter)> {
        let id = Id::try_from(format!("ltr_{}", encode(&Sha256::digest(format!("{}:{} answer", self.id.as_str(), self.peer))))).map_err(io::Error::other)?;
        let text = self.reply.clone().ok_or(io::ErrorKind::InvalidData)?;
        Ok((id, Letter {
            from: Some(self.session.clone()), to: self.addressed.clone(), text,
            answers: Some(self.id.clone()), peer: Some(self.peer.clone()), at: None,
            sent_to: None, note: None, read: None, wait: false, refused: false, other: Default::default(),
        }))
    }
}

#[derive(Clone, Deserialize, Serialize)]
struct Decision {
    peer: String,
    at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    why: Option<String>,
}

fn folder(run: &Path, settled: bool) -> PathBuf {
    run.join(if settled { "outbox/answers-settled" } else { "outbox/answers-owed" })
}
fn path(run: &Path, id: &Id, settled: bool) -> PathBuf {
    folder(run, settled).join(format!("{}.json", id.as_str()))
}
fn read<T: serde::de::DeserializeOwned>(file: &Path) -> io::Result<Option<T>> {
    files::read(file)?.map(|bytes| serde_json::from_slice(&bytes).map_err(io::Error::from)).transpose()
}
fn write(run: &Path, file: &Path, value: &impl Serialize) -> io::Result<()> {
    files::write_atomic_through(file, &serde_json::to_vec(value)?, run)
}

pub(super) fn owe(run: &Path, duty: &Duty) -> io::Result<()> {
    if !duty.valid(&duty.id) { return Err(io::ErrorKind::InvalidData.into()) }
    write(run, &path(run,&duty.id,false), duty)
}

pub(super) fn duty(run: &Path, id: &Id) -> io::Result<Option<Duty>> {
    let file = path(run,id,false);
    let saved: Option<Duty> = read(&file)?;
    if let Some(saved) = &saved {
        if !saved.valid(id) { return Err(io::ErrorKind::InvalidData.into()) }
        files::sync_file_through(&file, run)?;
    }
    Ok(saved)
}

pub(super) fn settled(run: &Path, id: &Id, peer: &str, at: u64, why: Option<String>) -> io::Result<()> {
    write(run, &path(run,id,true), &Decision { peer: peer.into(), at, why })?;
    files::remove_file_synced(&path(run,id,false))
}

/// A lost positive receipt is repeated from the same durable answer decision.
pub(super) fn receipt(run: &Path, id: &Id, peer: &ComputerKey) -> io::Result<Option<Delivered>> {
    let peer = encode(peer);
    let decided = path(run,id,true);
    if let Some(decision) = read::<Decision>(&decided)? {
        if decision.peer != peer { return Err(io::ErrorKind::PermissionDenied.into()) }
        files::sync_file_through(&decided, run)?;
        let mut receipt = delivered(id.clone());
        if let Some(why) = decision.why {
            receipt.answer = Some(false);
            receipt.why = Some(why);
        }
        return Ok(Some(receipt));
    }
    if let Some(duty) = duty(run,id)? {
        if duty.peer != peer { return Err(io::ErrorKind::PermissionDenied.into()) }
        return Ok(Some(delivered(id.clone())));
    }
    Ok(None)
}

pub(super) fn owed(run: &Path) -> io::Result<Vec<Duty>> {
    let mut duties = Vec::new();
    for name in files::list_checked(&folder(run,false))? {
        let Some(stem) = name.to_str().and_then(|name| name.strip_suffix(".json")) else { continue };
        let Ok(id) = Id::try_from(stem.to_owned()) else { continue };
        let decided = path(run,&id,true);
        let read = || -> io::Result<Option<Duty>> {
            if read::<Decision>(&decided)?.is_some() {
                files::sync_file_through(&decided, run)?;
                files::remove_file_synced(&path(run,&id,false))?;
                Ok(None)
            } else {
                duty(run,&id)
            }
        };
        match read() {
            Ok(Some(duty)) => duties.push(duty),
            Ok(None) => {},
            Err(error) => eprintln!("Kuvo could not read answer duty {}: {error}", id.as_str()),
        }
    }
    Ok(duties)
}
