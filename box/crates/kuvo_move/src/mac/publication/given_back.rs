//! What a move changed outside both folders, put back as it was where the person starts fresh. Each
//! piece by itself: one that can't be put back never keeps the others, or the fresh start, from going on.

use super::{ClaudeKeychain, PENDING, Publication, keychain, metadata, read_pending};
use crate::Disk;
use kuvo_store::home::Home;
use std::path::Path;

/// `source`: the earlier app's folder. `helper`: Kuvo Helper of the release that starts fresh.
pub(in crate::mac) fn put_back(home: &Home, account: &Path, system: &Path, source: &Path, helper: &Path) {
    let disk = Disk(home.root().to_owned());
    match disk.path(PENDING).map_err(Into::into).and_then(|path| read_pending(&path)) {
        Ok(Some(publication)) if publication.plan.to == home.root() && publication.plan.from == source => {
            publication.put_back(home, account, system);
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

impl Publication {
    fn put_back(&self, home: &Home, account: &Path, system: &Path) {
        if !self.credentials.is_empty() {
            match self.credentials.validate(&self.plan).and_then(|()| Ok(ClaudeKeychain::for_move(home, system)?)) {
                Ok(Some(items)) => self.credentials.put_back(&self.plan, &items),
                Ok(None) => {}
                Err(error) => eprintln!("Starting fresh: Claude Code's sign-ins stay where they are: {error}"),
            }
        }
        self.history.put_back(account);
        match self.repairs.validate() {
            Ok(()) => self.repairs.put_back(),
            Err(error) => eprintln!("Starting fresh: the repositories' worktree records stay as they are: {error}"),
        }
    }
}
