//! One resident owns the conversation files. Its sweeps read optimistically so even
//! a slow inventory never holds up a branch. Only detaching a folder is exclusive.
use std::sync::{
    RwLock, RwLockReadGuard,
    atomic::{AtomicU64, Ordering},
};

static CHANGES: RwLock<()> = RwLock::new(());
static REVISION: AtomicU64 = AtomicU64::new(0);

pub fn revision() -> u64 {
    REVISION.load(Ordering::Acquire)
}

#[must_use]
pub struct Change {
    _guard: RwLockReadGuard<'static, ()>,
}

/// Hold inside the blocking file operation, even if the caller goes away.
pub fn begin() -> Change {
    Change {
        _guard: CHANGES.read().expect("attachment changes"),
    }
}

impl Drop for Change {
    fn drop(&mut self) {
        // Publish before unlocking, including writes which started before inventory.
        REVISION.fetch_add(1, Ordering::Release);
    }
}

/// A busy writer or a changed inventory means the caller must scan again.
pub fn if_unchanged<T>(before: u64, detach: impl FnOnce() -> T) -> Option<T> {
    let _guard = CHANGES.try_write().ok()?;
    (revision() == before).then(detach)
}
