//! What the box's made pictures share (Library thumbnails, the composer's tile previews): the one
//! platform seam, the tools that make them, one making per picture however many ask at a time,
//! and the folder they're kept in.

use std::collections::HashMap;
use std::fs::{self, Metadata};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};
use tokio::sync::{Semaphore, watch};

/// How long a tool may take to make a picture.
pub(crate) const MAKING_TIMEOUT: Duration = Duration::from_secs(20);
/// What a picture being made is made in, inside the folder it's kept in.
const SCRATCH: &str = ".making-";

/// Where pictures are made: a Mac's `sips` and Quick Look, or nothing to make them with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThumbnailPlatform {
    MacOs,
    Other,
}

impl ThumbnailPlatform {
    pub fn current() -> Self {
        Self::of(kuvo_os::platform::Platform::current())
    }

    pub fn of(platform: kuvo_os::platform::Platform) -> Self {
        match platform {
            kuvo_os::platform::Platform::Mac => Self::MacOs,
            _ => Self::Other,
        }
    }
}

/// A tool's output where it finished well in time.
pub(crate) async fn run_tool(program: &str, args: &[&str]) -> Option<Vec<u8>> {
    let mut command = tokio::process::Command::new(program);
    command
        .args(args)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    let output = tokio::time::timeout(MAKING_TIMEOUT, command.output())
        .await
        .ok()?
        .ok()?;
    output.status.success().then_some(output.stdout)
}

/// File work off the async workers.
pub(crate) async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    tokio::task::spawn_blocking(work).await.ok()
}

/// A folder to make a picture in, inside the folder it's kept in (made if it isn't there).
pub(crate) async fn scratch(folder: &Path) -> Option<Scratch> {
    let folder = folder.to_owned();
    blocking(move || {
        fs::create_dir_all(&folder).ok()?;
        tempfile::Builder::new()
            .prefix(SCRATCH)
            .tempdir_in(&folder)
            .ok()
    })
    .await
    .flatten()
    .map(|made| Scratch(Some(made)))
}

/// A folder a picture is made in, removed off the async workers once done with.
pub(crate) struct Scratch(Option<tempfile::TempDir>);

impl Scratch {
    pub(crate) fn path(&self) -> &Path {
        self.0.as_ref().expect("a scratch folder until dropped").path()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let Some(folder) = self.0.take() else { return };
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => drop(runtime.spawn_blocking(move || drop(folder))),
            Err(_) => drop(folder),
        }
    }
}

/// What tells one version of a file from another: its size, when it changed, its inode.
pub(crate) fn version_of(metadata: &Metadata) -> String {
    let modified = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |since| since.as_millis());
    let inode = kuvo_os::files::inode(metadata);
    format!("{}:{modified}:{inode}", metadata.len())
}

/// A short digest of `text`, for a kept file's name.
pub(crate) fn digest(text: &str) -> String {
    hex::encode(&Sha256::digest(text.as_bytes())[..8])
}

/// Keeps the newest `keep` kept files (`<key>.<extension>`) in a folder, and removes the
/// folders of makings older than the time a making may take (left by a box that stopped).
pub(crate) fn prune(folder: &Path, keep: usize, now: SystemTime) {
    let mut kept: Vec<(SystemTime, PathBuf)> = Vec::new();
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let Ok(metadata) = entry.metadata() else { continue };
        let modified = metadata.modified().unwrap_or(UNIX_EPOCH);
        if entry.file_name().to_string_lossy().starts_with(SCRATCH) {
            let stale = now
                .duration_since(modified)
                .is_ok_and(|age| age > 2 * MAKING_TIMEOUT);
            if metadata.is_dir() && stale {
                let _ = fs::remove_dir_all(entry.path());
            }
        } else if metadata.is_file() {
            kept.push((modified, entry.path()));
        }
    }
    if kept.len() <= keep {
        return;
    }
    kept.sort_by(|one, other| other.0.cmp(&one.0));
    for (_, old) in kept.into_iter().skip(keep) {
        let _ = fs::remove_file(old);
    }
}

type Flight<T> = (u64, watch::Receiver<Option<T>>);

/// One making per key at a time, however many ask: the others wait for it. A making given up on
/// halfway (its request gone) passes to the next one waiting.
pub(crate) struct Flights<T> {
    flights: Arc<Mutex<(u64, HashMap<String, Flight<T>>)>>,
    slots: Arc<Semaphore>,
}

impl<T> Clone for Flights<T> {
    fn clone(&self) -> Self {
        Self {
            flights: self.flights.clone(),
            slots: self.slots.clone(),
        }
    }
}

enum Role<T> {
    Wait(watch::Receiver<Option<T>>),
    Make(Unmark<T>),
}

/// A making under way, its key free again however it ends.
struct Unmark<T> {
    flights: Arc<Mutex<(u64, HashMap<String, Flight<T>>)>>,
    key: String,
    id: u64,
    made: watch::Sender<Option<T>>,
}

impl<T> Drop for Unmark<T> {
    fn drop(&mut self) {
        let mut flights = self.flights.lock().unwrap();
        if flights.1.get(&self.key).is_some_and(|(id, _)| *id == self.id) {
            flights.1.remove(&self.key);
        }
    }
}

impl<T: Clone + Send + Sync + 'static> Flights<T> {
    /// At most `slots` makings at once.
    pub(crate) fn new(slots: usize) -> Self {
        Self {
            flights: Arc::new(Mutex::new((0, HashMap::new()))),
            slots: Arc::new(Semaphore::new(slots)),
        }
    }

    /// What's kept for `key` where `look` finds it; else what this or another asker's making
    /// makes of it.
    pub(crate) async fn get<Look, Looked, Make, Made>(&self, key: &str, look: Look, make: Make) -> T
    where
        Look: Fn() -> Looked,
        Looked: Future<Output = Option<T>>,
        Make: FnOnce() -> Made,
        Made: Future<Output = T>,
    {
        let mut make = Some(make);
        loop {
            if let Some(kept) = look().await {
                return kept;
            }
            let role = {
                let mut flights = self.flights.lock().unwrap();
                match flights.1.get(key) {
                    Some((_, making)) => Role::Wait(making.clone()),
                    None => {
                        flights.0 += 1;
                        let id = flights.0;
                        let (made, making) = watch::channel(None);
                        flights.1.insert(key.to_owned(), (id, making));
                        Role::Make(Unmark {
                            flights: self.flights.clone(),
                            key: key.to_owned(),
                            id,
                            made,
                        })
                    }
                }
            };
            match role {
                Role::Wait(mut making) => {
                    let made = making.wait_for(Option::is_some).await.ok().map(|made| made.clone());
                    // Given up on halfway: look again, and make it if nobody else has started.
                    if let Some(Some(made)) = made {
                        return made;
                    }
                }
                Role::Make(unmark) => {
                    let make = make.take().expect("one making per ask");
                    let _slot = self.slots.acquire().await;
                    let made = make().await;
                    let _ = unmark.made.send(Some(made.clone()));
                    return made;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::FutureExt;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn nothing_kept() -> impl Fn() -> std::future::Ready<Option<&'static str>> {
        || std::future::ready(None)
    }

    #[tokio::test]
    async fn a_making_given_up_on_passes_to_the_one_waiting() {
        let flights = Flights::new(2);
        let (_never_sent, never) = tokio::sync::oneshot::channel::<&'static str>();
        let mut first = Box::pin(flights.get("a", nothing_kept(), || async move {
            never.await.unwrap_or("given up")
        }));
        assert!((&mut first).now_or_never().is_none(), "the first is making it");
        let mut second = Box::pin(flights.get("a", nothing_kept(), || async { "made by the second" }));
        assert!((&mut second).now_or_never().is_none(), "the second waits for the first");
        drop(first);
        assert_eq!(second.await, "made by the second");
        assert!(flights.flights.lock().unwrap().1.is_empty());
    }

    #[tokio::test]
    async fn askers_at_once_share_one_making() {
        let flights = Flights::new(2);
        let makings = Arc::new(AtomicUsize::new(0));
        let (finish, finished) = tokio::sync::oneshot::channel::<()>();
        let counted = makings.clone();
        let mut first = Box::pin(flights.get("a", nothing_kept(), || async move {
            counted.fetch_add(1, Ordering::SeqCst);
            let _ = finished.await;
            "made once"
        }));
        assert!((&mut first).now_or_never().is_none());
        let counted = makings.clone();
        let mut second = Box::pin(flights.get("a", nothing_kept(), || async move {
            counted.fetch_add(1, Ordering::SeqCst);
            "made twice"
        }));
        assert!((&mut second).now_or_never().is_none());
        finish.send(()).unwrap();
        assert_eq!(tokio::join!(first, second), ("made once", "made once"));
        assert_eq!(makings.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn the_newest_are_kept_and_stale_makings_removed() {
        let folder = tempfile::tempdir().unwrap();
        let start = UNIX_EPOCH + Duration::from_secs(1_000_000);
        for n in 0..5u64 {
            let file = folder.path().join(format!("{n}.png"));
            fs::write(&file, b"x").unwrap();
            fs::File::options()
                .write(true)
                .open(&file)
                .unwrap()
                .set_modified(start + Duration::from_secs(n))
                .unwrap();
        }
        let making = folder.path().join(".making-abc");
        fs::create_dir(&making).unwrap();
        let modified = fs::metadata(&making).unwrap().modified().unwrap();

        prune(folder.path(), 3, modified + MAKING_TIMEOUT);
        let mut left: Vec<String> = fs::read_dir(folder.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(left, [".making-abc", "2.png", "3.png", "4.png"]);

        prune(folder.path(), 3, modified + 3 * MAKING_TIMEOUT);
        assert!(!making.exists(), "a making left by a stopped box goes");
    }
}
