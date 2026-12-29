//! Local publication order shared by remote drafts and agent letters.
//! A crash before publication can leave a gap. It cannot reuse a number.
use std::{io, path::Path, time::Duration};

use crate::{files, locks};

/// Keep the lock through publication so a later letter cannot go first.
/// Neither the number nor the lock travels with a message.
pub struct Publication {
    pub number: u64,
    _lock: locks::FileLock,
}

pub fn begin(run: &Path) -> io::Result<Publication> {
    let folder = run.join("outbox");
    files::create_private_dirs(&folder)?;
    let lock = locks::file_lock_within(&folder.join("order.lock"), Duration::from_secs(5))?;
    let file = folder.join("order");
    let last = files::read_json::<u64>(&file)?.unwrap_or_default();
    let number = last.checked_add(1).ok_or_else(|| io::Error::other("Message sequence exhausted"))?;
    files::write_atomic_through(&file, number.to_string().as_bytes(), run)?;
    Ok(Publication { number, _lock: lock })
}
