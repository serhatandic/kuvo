//! Who works in which folder on this computer. Whatever is about to work in a folder (a turn, a
//! terminal, a command) enters it first and keeps what it got for as long as it's there. A
//! worktree is put away only while it's closed, which it can't be with anyone inside: one who
//! comes at that moment waits, and then has it brought back.

use std::{
    collections::BTreeMap,
    future::Future,
    io,
    path::{Path, PathBuf},
    pin::Pin,
    sync::{Arc, Mutex, OnceLock, Weak},
};

/// Brings back what was put away.
pub trait Keeper: Send + Sync {
    /// The worktree `folder` is in is there again, where it was put away. Nothing for any other.
    fn bring_back<'a>(&'a self, folder: &'a Path) -> Pin<Box<dyn Future<Output = io::Result<()>> + Send + 'a>>;

    /// Whether `folder` is in a worktree that `bring_back` would try, where it isn't there now.
    fn could_bring_back(&self, _folder: &Path) -> bool {
        false
    }
}

#[derive(Clone, Default)]
pub struct Folders(Arc<Inner>);

struct Inner {
    state: Mutex<State>,
    changed: tokio::sync::watch::Sender<()>,
    keeper: OnceLock<Weak<dyn Keeper>>,
}

impl Default for Inner {
    fn default() -> Self {
        Self { state: Mutex::default(), changed: tokio::sync::watch::channel(()).0, keeper: OnceLock::new() }
    }
}

#[derive(Default)]
struct State {
    next: u64,
    inside: BTreeMap<u64, Place>,
    closed: BTreeMap<u64, Place>,
    waiting: BTreeMap<u64, Place>,
}

/// Someone works in a folder, until this is dropped.
#[must_use = "the folder can be put away once this is dropped"]
pub struct Inside {
    folders: Arc<Inner>,
    id: u64,
}

/// Nobody can start working in a folder, until this is dropped.
#[must_use = "the folder is open again once this is dropped"]
pub struct Closed {
    folders: Arc<Inner>,
    id: u64,
}

/// Someone waits for a folder to open again, until this is dropped (also when they give up).
struct Waiting {
    folders: Arc<Inner>,
    id: u64,
}

impl Drop for Waiting {
    fn drop(&mut self) {
        self.folders.state().waiting.remove(&self.id);
    }
}

impl Closed {
    /// Whether someone waits to work in it.
    pub fn wanted(&self) -> bool {
        let state = self.folders.state();
        let root = state.closed.get(&self.id);
        root.is_some_and(|root| state.waiting.values().any(|folder| root.holds(folder)))
    }
}

impl Inner {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|error| error.into_inner())
    }
}

impl Drop for Inside {
    fn drop(&mut self) {
        self.folders.state().inside.remove(&self.id);
        self.folders.changed.send_replace(());
    }
}

impl Drop for Closed {
    fn drop(&mut self) {
        self.folders.state().closed.remove(&self.id);
        self.folders.changed.send_replace(());
    }
}

impl Folders {
    /// Who brings back a worktree that was put away. (Held weakly: it keeps these folders itself.)
    pub fn kept_by(&self, keeper: &Arc<dyn Keeper>) {
        let _ = self.0.keeper.set(Arc::downgrade(keeper));
    }

    /// About to work in `folder`: waits while it's being put away, and brings it back where it was.
    pub async fn enter(&self, folder: &Path) -> io::Result<Inside> {
        let inside = self.wait_inside(folder).await;
        if let Some(keeper) = self.0.keeper.get().and_then(Weak::upgrade) {
            keeper.bring_back(folder).await?;
        }
        Ok(inside)
    }

    /// Whether `folder`, which isn't there now, may be once someone enters it.
    pub fn could_come_back(&self, folder: &Path) -> bool {
        self.0.keeper.get().and_then(Weak::upgrade).is_some_and(|keeper| keeper.could_bring_back(folder))
    }

    async fn wait_inside(&self, folder: &Path) -> Inside {
        let folder = Place::of(folder);
        let mut changed = self.0.changed.subscribe();
        let mut waiting = None;
        loop {
            changed.borrow_and_update();
            {
                let mut state = self.0.state();
                if !state.closed.values().any(|root| root.holds(&folder)) {
                    state.next += 1;
                    let id = state.next;
                    state.inside.insert(id, folder);
                    drop(state);
                    drop(waiting);
                    return Inside { folders: self.0.clone(), id };
                }
                if waiting.is_none() {
                    state.next += 1;
                    let id = state.next;
                    state.waiting.insert(id, folder.clone());
                    waiting = Some(Waiting { folders: self.0.clone(), id });
                }
            }
            // (The sender is ours: it can't be gone.)
            let _ = changed.changed().await;
        }
    }

    /// Nobody starts working in `root` from here on. `None` while someone does.
    pub fn close(&self, root: &Path) -> Option<Closed> {
        let root = Place::of(root);
        let mut state = self.0.state();
        let taken = state.inside.values().any(|folder| root.holds(folder))
            || state.closed.values().any(|closed| root.holds(closed) || closed.holds(&root));
        if taken {
            return None;
        }
        state.next += 1;
        let id = state.next;
        state.closed.insert(id, root);
        Some(Closed { folders: self.0.clone(), id })
    }
}

/// A folder as it's compared with others: what it really is, whatever link or capitals it was
/// written with.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Place(PathBuf);

impl Place {
    pub fn of(path: &Path) -> Self {
        let real = real(path);
        Self(if kuvo_os::files::capitals_matter(&real) { real } else { PathBuf::from(real.to_string_lossy().to_lowercase()) })
    }

    /// `other` is this folder, or in it.
    pub fn holds(&self, other: &Self) -> bool {
        other.0.starts_with(&self.0)
    }
}

/// `path` with its links resolved, also where its last parts aren't there (put away, or not yet
/// made), and where a link leads to one that isn't.
pub fn real(path: &Path) -> PathBuf {
    let mut missing = Vec::new();
    let mut at = path.to_owned();
    // (Links that lead to each other never end.)
    let mut links = 0;
    loop {
        if let Ok(found) = std::fs::canonicalize(&at) {
            return missing.iter().rev().fold(found, |path, name| path.join(name));
        }
        let (Some(parent), Some(name)) = (at.parent(), at.file_name()) else {
            return path.to_owned();
        };
        if links < 40 && let Ok(to) = std::fs::read_link(&at) {
            links += 1;
            at = parent.join(to);
            continue;
        }
        missing.push(name.to_owned());
        at = parent.to_owned();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Default)]
    struct Asked(AtomicUsize);
    impl Keeper for Asked {
        fn bring_back<'a>(&'a self, _: &'a Path) -> Pin<Box<dyn Future<Output = io::Result<()>> + Send + 'a>> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(()) })
        }
    }

    #[tokio::test]
    async fn a_folder_someone_works_in_cannot_be_closed_and_one_who_comes_meanwhile_waits() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("tree");
        std::fs::create_dir_all(root.join("web")).unwrap();
        let folders = Folders::default();
        let asked = Arc::new(Asked::default());
        folders.kept_by(&(asked.clone() as Arc<dyn Keeper>));

        let inside = folders.enter(&root.join("web")).await.unwrap();
        assert!(folders.close(&root).is_none(), "someone works in a folder of it");
        drop(inside);
        let closed = folders.close(&root).expect("nobody is in it");
        assert!(folders.close(&root).is_none(), "it's put away once at a time");
        assert!(!closed.wanted());

        let (late, web) = (folders.clone(), root.join("web"));
        let mut coming = tokio::spawn(async move { late.enter(&web).await.map(drop) });
        // (Another folder isn't held up.)
        let _other = folders.enter(&home.path().join("tree-2")).await.unwrap();
        assert!(futures_poll(&mut coming).await.is_none(), "it waits until the folder is open");
        assert!(closed.wanted(), "whoever puts it away can stop for them");
        assert_eq!(asked.0.load(Ordering::SeqCst), 2, "brought back only once it's its turn");
        drop(closed);
        coming.await.unwrap().unwrap();
        assert_eq!(asked.0.load(Ordering::SeqCst), 3);
    }

    /// Whether `task` ends without anything else happening.
    async fn futures_poll<T>(task: &mut tokio::task::JoinHandle<T>) -> Option<T> {
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
        if task.is_finished() { task.await.ok() } else { None }
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_that_is_gone_is_the_same_by_its_other_name() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir(home.path().join("trees")).unwrap();
        std::os::unix::fs::symlink(home.path().join("trees"), home.path().join("link")).unwrap();
        assert_eq!(real(&home.path().join("link/away/web")), real(&home.path().join("trees/away/web")));
        // Also by a link straight to it, which leads nowhere now.
        std::os::unix::fs::symlink("trees/away", home.path().join("straight")).unwrap();
        assert_eq!(real(&home.path().join("straight/web")), real(&home.path().join("trees/away/web")));
        std::os::unix::fs::symlink("round", home.path().join("round")).unwrap();
        real(&home.path().join("round/web"));
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_is_the_same_place_through_a_link_and_in_the_capitals_its_disk_has_alike() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("Trees/one");
        std::fs::create_dir_all(&root).unwrap();
        std::os::unix::fs::symlink(home.path().join("Trees"), home.path().join("link")).unwrap();
        let link = home.path().join("link/one/web");
        let other = home.path().join("trees/ONE/web");
        for gone in [false, true] {
            if gone {
                std::fs::remove_dir(&root).unwrap();
            }
            let place = Place::of(&root);
            assert!(place.holds(&Place::of(&link)), "gone: {gone}");
            assert_eq!(place.holds(&Place::of(&other)), !kuvo_os::files::capitals_matter(home.path()), "gone: {gone}");
            assert!(!place.holds(&Place::of(&home.path().join("Trees/one-2"))));
        }
    }
}
