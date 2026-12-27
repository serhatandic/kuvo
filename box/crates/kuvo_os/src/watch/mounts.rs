//! Linux watches refer to the old filesystem after a mount is covered or moved.
//! A rented machine can start on FUSE and switch to local storage moments later.
use super::{Command, Worker, requires_polling};
use notify::Watcher;
use std::{
    collections::BTreeSet,
    ffi::OsString,
    fs::File,
    os::unix::ffi::OsStringExt,
    path::{Path, PathBuf},
};
use tokio::{
    io::{Interest, unix::AsyncFd},
    sync::mpsc,
    task::JoinHandle,
};

const TABLE: &str = "/proc/self/mountinfo";

pub(super) struct Monitor(JoinHandle<()>);
impl Drop for Monitor {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Listen independently of watch setup. In particular, a private IPC socket
/// must be reachable on the new mount even while folders are being scanned.
pub(crate) struct MountChanges(Option<AsyncFd<File>>);

impl MountChanges {
    pub(crate) fn new() -> Self {
        let events = Interest::PRIORITY | Interest::ERROR;
        let fd = File::open(TABLE).ok().and_then(|table| {
            // SAFETY: the file is owned by this registration, never closed separately.
            unsafe { AsyncFd::register_with_interest(table, events) }.ok()
        });
        Self(fd)
    }

    pub(crate) async fn changed(&mut self) {
        if let Some(fd) = &self.0
            && let Ok(mut event) = fd.ready(Interest::PRIORITY | Interest::ERROR).await
        {
            event.clear_ready();
            return;
        }
        std::future::pending().await
    }
}

pub(super) async fn listen(commands: mpsc::WeakUnboundedSender<Command>) -> Option<Monitor> {
    let mut changes = MountChanges::new();
    changes.0.as_ref()?;
    // Arm before taking the baseline, and take it before opening any subscriptions.
    let mut before = mounts(&tokio::fs::read(TABLE).await.ok()?);
    Some(Monitor(tokio::spawn(async move {
        loop {
            changes.changed().await;
            let Ok(bytes) = tokio::fs::read(TABLE).await else {
                return;
            };
            let now = mounts(&bytes);
            let changed: BTreeSet<_> = before
                .symmetric_difference(&now)
                .map(|(path, _)| path.clone())
                .collect();
            before = now;
            if !changed.is_empty() {
                let Some(commands) = commands.upgrade() else {
                    return;
                };
                if commands.send(Command::Mounts(changed)).is_err() {
                    return;
                }
            }
        }
    })))
}

// Keep stacked mounts at the same path distinct, including bind mounts of the
// same device. Linux escapes spaces, tabs, newlines and backslashes in paths.
fn mounts(bytes: &[u8]) -> BTreeSet<(PathBuf, u64)> {
    bytes
        .split(|&b| b == b'\n')
        .filter_map(|line| {
            let mut fields = line.split(|&b| b == b' ');
            let id = std::str::from_utf8(fields.next()?).ok()?.parse().ok()?;
            let mut path = fields.nth(3)?;
            let mut decoded = Vec::with_capacity(path.len());
            while let Some((&byte, rest)) = path.split_first() {
                path = rest;
                if byte == b'\\' {
                    decoded.push(
                        u8::from_str_radix(std::str::from_utf8(path.get(..3)?).ok()?, 8).ok()?,
                    );
                    path = &path[3..];
                } else {
                    decoded.push(byte);
                }
            }
            Some((PathBuf::from(OsString::from_vec(decoded)), id))
        })
        .collect()
}

impl Worker {
    pub(super) fn remount(&mut self, changes: BTreeSet<PathBuf>) {
        let affected = |folder: &Path, recursive: bool| {
            changes.iter().any(|at| {
                folder.starts_with(at)
                    || (recursive && at.starts_with(folder))
                    || at.parent() == Some(folder)
            })
        };
        let mut rebind = false;
        for (folder, entry) in &mut self.entries {
            if affected(folder, entry.recursive) {
                entry.prefer_native = !self.force_poll && !requires_polling(folder);
                entry.polling = None;
                rebind = true;
            }
        }
        if !rebind {
            return;
        }
        // Even native -> native must take a new watch. Removing its old root
        // here also makes configure send one rescan to the covered subscribers.
        self.native_roots.retain(|path, recursive| {
            if !affected(path, *recursive) {
                return true;
            }
            if let Some(native) = &mut self.native {
                let _ = native.unwatch(path);
            }
            false
        });
        self.configure();
    }
}

#[test]
fn moving_a_stacked_mount_changes_both_places() {
    let base = b"1 0 8:1 / / rw - ext4 /dev/sda1 rw\n2 1 8:1 /home /home rw - ext4 /dev/sda1 rw\n";
    let mut before = mounts(base);
    before.extend(mounts(b"3 2 0:3 / /home rw - fuse lazy rw\n"));
    let mut after = mounts(base);
    after.extend(mounts(br"3 1 0:3 / /retired\040home rw - fuse lazy rw"));
    assert_eq!(
        before
            .symmetric_difference(&after)
            .cloned()
            .collect::<Vec<_>>(),
        [
            (PathBuf::from("/home"), 3),
            (PathBuf::from("/retired home"), 3)
        ]
    );
}
