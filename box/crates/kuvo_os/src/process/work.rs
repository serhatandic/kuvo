//! How far a group of processes has got, as it's asked now and then.

use std::time::Duration;

/// What a group has done so far, by what each of its members said when asked. Both only grow.
#[derive(Debug, Default)]
pub struct GroupWork {
    /// Bytes its processes handed to files. Except on a Mac also those to pipes, like what it prints.
    pub written: u64,
    /// The processor time they had.
    pub busy: Duration,
    #[cfg(unix)]
    members: std::collections::HashMap<(u32, String), (u64, Duration)>,
}

impl GroupWork {
    /// Whether `written` counts what the group prints.
    pub const COUNTS_PIPES: bool = !cfg!(target_os = "macos");

    /// What the members alive now have done, each since its own start.
    #[cfg(unix)]
    pub(super) fn add(&mut self, now: Vec<((u32, String), (u64, Duration))>) {
        for (member, (written, busy)) in &now {
            let (before, had) = self.members.get(member).copied().unwrap_or_default();
            self.written = self.written.saturating_add(written.saturating_sub(before));
            self.busy = self.busy.saturating_add(busy.saturating_sub(had));
        }
        self.members = now.into_iter().collect();
    }

    /// The whole group's totals, as Windows keeps them for a job.
    #[cfg(windows)]
    pub(super) fn set(&mut self, written: u64, busy: Duration) {
        self.written = self.written.max(written);
        self.busy = self.busy.max(busy);
    }
}
