//! What a move changed outside both folders, put back as it was where the person starts fresh. Each
//! piece by itself: one that can't be put back never keeps the others, or the fresh start, from going on.
//! The new Kuvo tries that one again at each start.

use super::{ClaudeKeychain, PENDING, Publication, VERSION, keychain, metadata, read_pending, write_json};
use crate::{Disk, Error};
use kuvo_store::{files, home::Home};
use std::{io, path::Path, time::{Duration, SystemTime}};

/// The move's record, kept in the new home until all it changed is back.
pub(in crate::mac) const LEFT: &str = "updates/put-back.json";
/// How long the new Kuvo goes on trying.
const TRIES_FOR: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// `source`: the earlier app's folder. `helper`: Kuvo Helper of the release that starts fresh.
pub(in crate::mac) fn put_back(home: &Home, account: &Path, system: &Path, source: &Path, helper: &Path) {
    let disk = Disk(home.root().to_owned());
    match disk.path(PENDING).map_err(Into::into).and_then(|path| read_pending(&path)) {
        Ok(Some(publication)) if publication.plan.to == home.root() && publication.plan.from == source => {
            let kept = disk.path(LEFT).map_err(Error::from).and_then(|left| {
                if publication.put_back(home, account, system, None) {
                    Ok(files::remove_file_synced(&left)?)
                } else {
                    write_json(&left, &publication, false)
                }
            });
            if let Err(error) = kept {
                eprintln!("Starting fresh: what the move changed isn't tried again: {error}");
            }
        }
        Ok(Some(_)) => eprintln!("Starting fresh: the move's record is about other folders."),
        Ok(None) => {}
        Err(error) => eprintln!("Starting fresh: the move's record can't be read: {error}"),
    }
    let copies = disk.path("updates/rehome/keychain.json").and_then(|path| metadata(&path));
    if matches!(copies, Ok(Some(_))) {
        keychain::for_fresh(helper, "uncopy", home.root(), account);
    }
}

/// Tries again what couldn't be put back as this Kuvo was made, until it's done, the earlier app's folder
/// is gone or it was tried for 30 days.
pub fn put_back_the_rest(home: &Home, account: &Path, system: &Path) -> Result<(), Error> {
    let disk = Disk(home.root().to_owned());
    let left = disk.path(LEFT)?;
    let Some(meta) = metadata(&left)? else {
        return Ok(());
    };
    let since = meta.modified()?;
    if since.elapsed().is_ok_and(|kept| kept > TRIES_FOR) {
        return Ok(files::remove_file_synced(&left)?);
    }
    if let Some(publication) = read_pending(&left)?
        && publication.version == VERSION
        && publication.plan.to == home.root()
        && metadata(&publication.plan.from)?.is_some()
        && !publication.put_back(home, account, system, Some(since))
    {
        return Ok(());
    }
    Ok(files::remove_file_synced(&left)?)
}

impl Publication {
    /// Whether there's nothing left to try again. `in_use`: a new Kuvo has the home since then, and what it
    /// used stays.
    fn put_back(&self, home: &Home, account: &Path, system: &Path, in_use: Option<SystemTime>) -> bool {
        let sign_ins = self.credentials.is_empty()
            || match self.credentials.validate(&self.plan).and_then(|()| Ok(ClaudeKeychain::for_move(home, system)?)) {
                Ok(Some(items)) => self.credentials.put_back(&self.plan, &items, in_use.is_some()),
                Ok(None) => true,
                Err(error) => !tried_again("Claude Code's sign-ins", &error),
            };
        let history = self.history.put_back(account, in_use);
        let repositories = match self.repairs.validate() {
            Ok(()) => self.repairs.put_back(),
            Err(error) => !tried_again("the repositories' worktree records", &error),
        };
        sign_ins && history && repositories
    }
}

/// Whether what stays is tried again: not where it changed since, or its record is damaged.
pub(in crate::mac) fn tried_again(what: impl std::fmt::Display, error: &Error) -> bool {
    let again = !matches!(error, Error::Io(error) if error.kind() == io::ErrorKind::InvalidData);
    eprintln!("Starting fresh: not put back{}: {what}: {error}", if again { " yet" } else { "" });
    again
}
