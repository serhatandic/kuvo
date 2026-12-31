//! Putting a worktree away and bringing it back: its folder goes, what someone made in it stays.
//!
//! What Git can hold (committed, staged or not, untracked) is kept in Kuvo’s private
//! object store for the project. What Git doesn't hold as it was (what it ignores,
//! empty folders, a file it stores otherwise than it's written) goes to `box/put-away/<id>` in
//! Kuvo's own folder. Only installed packages, what shows itself to be a build's output and a few files
//! that make themselves again (`.DS_Store`) are left out, where Git ignores them.
//! What was kept is checked out once and compared with the worktree before anything goes.

mod back;
mod keep;
mod objects;
pub(super) use objects::{Store, check_fetch};
mod resume;
pub(super) use resume::{Resume, checkout_parent, publish_resume, resume};
mod survey;

pub(super) use back::{Back, Came, Index, finish_move, free, interrupted, keep_aside, lacks, make, place, remove, same_index, unregister};
pub(super) use keep::{FILES, folder, forget, keep, unnamed};
pub(crate) use survey::{State, Survey};
pub(super) use survey::{Gitdirs, allocated, as_is, aside_dir, beside, contents, still_same, gitdir_of, kept_beside, registered, seen_as_is, state, survey, unchanged, underway};

use super::safe::{self, Intent};
use std::{path::Path, time::Duration};

/// Why a worktree isn't put away.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Stays {
    /// Only for now: it's in use, or it changed meanwhile. Otherwise something about it has to
    /// change first, and the person is told.
    pub(crate) for_now: bool,
    pub(crate) why: String,
}

impl Stays {
    pub(crate) fn for_now(why: impl Into<String>) -> Self {
        Self { for_now: true, why: why.into() }
    }
    pub(crate) fn until_changed(why: impl Into<String>) -> Self {
        Self { for_now: false, why: why.into() }
    }
    /// A file or folder of it that couldn't be read or copied.
    pub(super) fn failed(what: &Path, error: &std::io::Error) -> Self {
        match error.kind() {
            std::io::ErrorKind::StorageFull | std::io::ErrorKind::QuotaExceeded => Self::no_room(),
            std::io::ErrorKind::NotFound => Self::for_now("It changed while it was being put away."),
            _ => Self::until_changed(format!("“{}” can’t be read.", what.display())),
        }
    }
    pub(super) fn no_room() -> Self {
        Self::until_changed("There isn’t enough free space to keep its changes first.")
    }
}

/// Git for putting away and bringing back. Long limits: a large repository is no reason to give up.
#[derive(Clone, Copy)]
pub(super) struct Git {
    /// Yields to everything else on this computer: nobody waits for it.
    pub(super) low: bool,
}

const LIMIT: Duration = Duration::from_secs(600);
/// What's kept is on the disk before its worktree goes.
const DURABLE: [&str; 4] = ["-c", "core.fsync=objects,reference", "-c", "core.fsyncMethod=batch"];
pub(super) const BY_KUVO: [(&str, &str); 4] = [
    ("GIT_AUTHOR_NAME", "Kuvo"),
    ("GIT_AUTHOR_EMAIL", "kuvo-code@localhost"),
    ("GIT_COMMITTER_NAME", "Kuvo"),
    ("GIT_COMMITTER_EMAIL", "kuvo-code@localhost"),
];

impl Git {
    async fn run(self, folder: &Path, args: &[&str], intent: Intent, env: &[(&str, &str)]) -> Result<Vec<u8>, String> {
        // Always read and check out the exact object we recorded, even if
        // the project has since acquired a replacement for its old commit.
        let env = [env, &[("GIT_NO_REPLACE_OBJECTS", "1")]].concat();
        let ran = safe::run_at(folder, args, intent, &env, LIMIT, self.low);
        let out = tokio::time::timeout(LIMIT, ran).await.map_err(|_| "git took too long".to_owned())??;
        if out.status.success() {
            Ok(out.stdout)
        } else {
            Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
        }
    }

    pub(crate) async fn saved(self, project: &Path, args: &[&str], objects: &str) -> Result<Vec<u8>, String> {
        self.run(project, args, Intent::Own, &[("GIT_ALTERNATE_OBJECT_DIRECTORIES", objects), ("GIT_NO_LAZY_FETCH", "1")]).await
    }

    /// Without the repository's own filters and hooks.
    pub(super) async fn own(self, folder: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
        self.run(folder, args, Intent::Own, &[]).await
    }

    pub(super) async fn text(self, folder: &Path, args: &[&str]) -> Result<String, String> {
        self.own(folder, args).await.map(|out| String::from_utf8_lossy(&out).trim().to_owned())
    }

    /// Files written to or read from the repository as its filters have them, and no hooks.
    pub(super) async fn files(self, folder: &Path, args: &[&str], env: &[(&str, &str)]) -> Result<Vec<u8>, String> {
        let args = [&DURABLE[..], &["-c", "core.hooksPath=/dev/null"], args].concat();
        self.run(folder, &args, Intent::Asked, env).await
    }

    /// Writes to the repository, on the disk when it's done.
    pub(super) async fn write(self, folder: &Path, args: &[&str], env: &[(&str, &str)]) -> Result<String, String> {
        let args = [&DURABLE[..], args].concat();
        self.run(folder, &args, Intent::Own, env).await.map(|out| String::from_utf8_lossy(&out).trim().to_owned())
    }
}

/// Blocking work on a thread of its own, yielding where nobody waits for it.
pub(super) async fn on_own_thread<T: Send + 'static>(
    low: bool,
    work: impl FnOnce() -> T + Send + 'static,
) -> std::io::Result<T> {
    kuvo_os::threads::own_thread("kuvo-put-away", move || {
        if low {
            kuvo_os::process::lower_this_thread();
        }
        work()
    })
    .await
}
