//! A computer isn't taken out while files of Work Queue items are only on it: they come here first.
//! What can't come (it's off, or doesn't send them) is said, how many and of which items, and the
//! person decides: asked again, it's removed without them. Only what was answered to a request counts
//! as said, so nobody goes on without files they never heard of.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock, PoisonError},
    time::Duration,
};

use kuvo_peers::manage::ItemFiles;
use tokio::time::Instant;

use super::*;
use crate::actor::{Command, handover::{UNLINK_AFTER, UnlinkAfterHandover}};

/// How long it's kept what a computer wasn't removed for.
const LEFT: Duration = Duration::from_secs(1_800);
/// `files` of a request that was decided before, whatever only that computer has.
const DECIDED: u32 = u32::MAX;
/// `files` of one that no person makes and that holds anyway: what can come does, first.
const WHATEVER: u32 = u32::MAX - 1;

/// How it stands with the files that only a computer being removed may have.
#[derive(Clone, Debug, PartialEq)]
pub enum Leaving {
    /// None is only there.
    Here,
    /// They're on their way: `SetupHandle::files_settled` says when that's over.
    Coming,
    /// These may be, and can't come.
    Left(ItemFiles),
}

/// The Work Queue's side of it. Neither waits.
pub trait FilesOfItems: Send + Sync {
    /// Has what only `computer` has sent here, and says how that stands.
    fn from_leaving(&self, computer: &str) -> Leaving;
    /// The files that aren't on this computer, as it last looked. None where it isn't the main one.
    fn elsewhere(&self) -> ItemFiles;
}

#[derive(Default)]
pub(crate) struct FilesFirst {
    source: OnceLock<Arc<dyn FilesOfItems>>,
    left: Mutex<HashMap<String, Left>>,
    /// When this computer last sent the main a part of a file.
    sent: Mutex<Option<Instant>>,
}

/// What a computer wasn't removed for, and whether a person who asked for that heard it.
struct Left {
    files: ItemFiles,
    said: bool,
    at: Instant,
}

impl FilesFirst {
    fn left(&self) -> std::sync::MutexGuard<'_, HashMap<String, Left>> {
        let mut left = self.left.lock().unwrap_or_else(PoisonError::into_inner);
        left.retain(|_, left| left.at.elapsed() < LEFT);
        left
    }

    pub(crate) fn listing(&self) -> kuvo_peers::manage::FilesFacts {
        kuvo_peers::manage::FilesFacts {
            elsewhere: self.source.get().map(|source| source.elsewhere()).unwrap_or_default(),
            kept: self.left().iter().map(|(key, left)| (key.clone(), left.files.clone())).collect(),
        }
    }
}

impl crate::SetupHandle {
    pub fn attach_files_of_items(&self, source: Arc<dyn FilesOfItems>) {
        let _ = self.files_first.source.set(source);
    }

    pub fn file_sent(&self) {
        *self.files_first.sent.lock().unwrap_or_else(PoisonError::into_inner) = Some(Instant::now());
    }

    /// When this computer last sent the main a part of a file, as one that's leaving may still do.
    pub fn last_file_sent(&self) -> Option<Instant> {
        *self.files_first.sent.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What `FilesOfItems::from_leaving` had sent here is here, or won't come.
    pub async fn files_settled(&self) {
        let _ = self.request(Command::FilesSettled).await;
    }
}

impl Unlink {
    fn files(&self) -> Option<u64> {
        self.extra.get("files").and_then(Value::as_u64)
    }

    fn with_files(mut self, files: Option<u64>) -> Self {
        if let Some(files) = files {
            self.extra.insert("files".into(), files.into());
        }
        self
    }

    pub(in crate::actor) fn decided_before(self) -> Self {
        self.with_files(Some(DECIDED.into()))
    }

    pub(in crate::actor) fn whatever_it_has(self) -> Self {
        self.with_files(Some(WHATEVER.into()))
    }

    /// The setup it was asked in, where that was said: one that let go meanwhile isn't asked again.
    pub(super) fn of_another(&self, setup: &str) -> bool {
        self.extra.get("setup").and_then(Value::as_str).is_some_and(|asked| asked != setup)
    }
}

impl UnlinkAfterHandover {
    pub(in crate::actor) fn request(self) -> Unlink {
        let mut request = Unlink::wiping(self.wipe).with_files(self.files);
        request.operation = self.operation;
        request.waited = true;
        request
    }
}

/// (`files`: a refusal that asks, as nothing else about a removal has it.)
fn lost(files: &ItemFiles, name: &str) -> Response {
    Response { status: 409, value: json!({"message": files.asks(name), "files": files.files}) }
}

impl Owner {
    /// What to answer instead of taking `key` out now, if anything.
    pub(super) async fn files_first(&mut self, key: &str, request: &Unlink) -> Result<Option<Response>, Error> {
        let first = self.handle.files_first.clone();
        let Some(source) = first.source.get() else { return Ok(None) };
        // (`files`: how many the person was told would be lost.)
        let mut known = request.files();
        if known == Some(DECIDED.into()) {
            return Ok(None);
        }
        let name = self.called(key)?;
        if known.is_none() && !request.waited && let Some(left) = first.left().get_mut(key) {
            if !std::mem::replace(&mut left.said, true) {
                return Ok(Some(lost(&left.files, &name)));
            }
            known = Some(left.files.files as u64);
        }
        match source.from_leaving(key) {
            Leaving::Left(files) if known.is_none_or(|known| (files.files as u64) > known) => {
                let answer = lost(&files, &name);
                first.left().insert(key.to_owned(), Left { files, said: !request.waited, at: Instant::now() });
                self.drop_unlink_after(key).await?;
                Ok(Some(answer))
            }
            Leaving::Here | Leaving::Left(_) => {
                first.left().remove(key);
                Ok(None)
            }
            Leaving::Coming => {
                let position = self.link.setup()?.position.clone();
                let waiting = self.unlink_after();
                if waiting.as_ref().is_some_and(|waiting| waiting.key != key && waiting.setup == position.id) {
                    let other = self.called(&waiting.map(|waiting| waiting.key).unwrap_or_default())?;
                    return Ok(Some(answer(409, &format!("{other} is being removed. Try again once that’s done."))));
                }
                // (As a main that handed over is: once this computer leads after that term, as it does.)
                let intent = UnlinkAfterHandover {
                    setup: position.id,
                    epoch: position.epoch.saturating_sub(1),
                    key: key.to_owned(),
                    wipe: request.wipe(),
                    operation: request.operation().map(str::to_owned),
                    files: known,
                };
                let intent = json!(intent);
                if self.link.extra.get(UNLINK_AFTER) != Some(&intent) {
                    let mut next = self.link.clone();
                    next.extra.insert(UNLINK_AFTER.into(), intent);
                    self.commit(next).await?;
                }
                let done = if request.wipe() { "removed and wiped" } else { "removed" };
                Ok(Some(Response::ok(json!({
                    "primary": position.primary, "epoch": position.epoch, "unlinking": true,
                    "removal": {"state": "handing-over", "accessRemoved": false},
                    "message": format!("Files of Work Queue items that only {} has are copied to {} first. Then it’s {done}.",
                        name, self.called(&position.primary)?),
                }))))
            }
        }
    }

    /// Whether `key` is still to be taken out: not once it was, whoever asked for that.
    pub(in crate::actor) fn still_here(&self, key: &str) -> Result<bool, Error> {
        let roster = self.roster()?;
        Ok(roster.boxes.iter().any(|peer| peer.key == key) && removal_for(&roster, key).is_none())
    }

    fn called(&self, key: &str) -> Result<String, Error> {
        let named = self.link.value(SharedKind::SetupNames).and_then(|names| names[key].as_str());
        Ok(match named.filter(|name| !name.is_empty()) {
            Some(name) => name.to_owned(),
            None => self.roster()?.boxes.into_iter().find(|peer| peer.key == key).map_or_else(|| "that computer".into(), |peer| peer.name),
        })
    }

    pub(in crate::actor) fn unlink_after(&self) -> Option<UnlinkAfterHandover> {
        serde_json::from_value(self.link.extra.get(UNLINK_AFTER)?.clone()).ok()
    }

    /// (`key` stays: it's removed once the person asks again.)
    async fn drop_unlink_after(&mut self, key: &str) -> Result<(), Error> {
        if self.unlink_after().is_some_and(|waiting| waiting.key == key) {
            let mut next = self.link.clone();
            next.extra.shift_remove(UNLINK_AFTER);
            self.commit(next).await?;
        }
        Ok(())
    }
}
