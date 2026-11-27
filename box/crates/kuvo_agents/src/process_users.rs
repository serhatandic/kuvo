//! Short-lived users of a shared agent process (opening a thread, listing models, signing in).

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use tokio::sync::watch;

pub(crate) const RELEASE_GRACE: std::time::Duration = std::time::Duration::from_secs(5);

#[derive(Default)]
pub(crate) struct Users(Arc<AtomicUsize>);

impl Users {
    pub fn acquire(&self, changes: &watch::Sender<u64>) -> Use {
        self.0.fetch_add(1, Ordering::SeqCst);
        changes.send_modify(|n| *n = n.wrapping_add(1));
        Use(self.0.clone(), changes.clone())
    }

    pub fn any(&self) -> bool {
        self.0.load(Ordering::SeqCst) != 0
    }
}

pub(crate) struct Use(Arc<AtomicUsize>, watch::Sender<u64>);

impl Drop for Use {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
        self.1.send_modify(|n| *n = n.wrapping_add(1));
    }
}
