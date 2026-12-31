//! Disk measurements are shared by the page's readers, and kept for the next one.
use super::*;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

/// What Kuvo takes on this computer, as measured at once.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Sizes {
    pub at: i64,
    /// Its folder, and the worktrees elsewhere.
    pub total: u64,
    pub home: u64,
    /// Each session's own worktree, by its folder's real path.
    #[serde(default)]
    pub trees: BTreeMap<PathBuf, u64>,
    /// Each session's own folder (`agents/sessions/<id>`), by its id.
    #[serde(default)]
    pub sessions: BTreeMap<String, u64>,
    /// What each bot keeps in its own folder of files, by the bot's id.
    #[serde(default)]
    pub bots: BTreeMap<String, u64>,
    /// The folders in Kuvo's that Kuvo didn't make, by name.
    #[serde(default)]
    pub unknown: BTreeMap<String, u64>,
}

impl Sizes {
    /// What it takes now: those put away since aren't in it any more.
    pub(super) fn now(&self) -> u64 {
        let gone = self.trees.iter().filter(|(path, _)| !path.exists()).map(|(_, bytes)| bytes).sum::<u64>();
        self.total.saturating_sub(gone)
    }

    /// A worktree's size as measured, by its folder as recorded.
    pub(super) fn tree(&self, path: &Path) -> Option<u64> {
        self.trees.get(&real(path)).copied()
    }

    /// What a session keeps of its own, as measured: none where its folder wasn't yet, nothing
    /// where it has none (one kept in the engine's database, which deleting it doesn't shrink).
    pub(super) fn session(&self, home: &Path, id: &str) -> Option<u64> {
        match self.sessions.get(id) {
            Some(bytes) => Some(*bytes),
            None if home.join(SESSIONS).join(id).exists() => None,
            None => Some(0),
        }
    }
}
pub struct Measurement {
    state: Mutex<Standing>,
    changes: tokio::sync::watch::Sender<u64>,
}
impl Default for Measurement {
    fn default() -> Self {
        Self {
            state: Mutex::default(),
            changes: tokio::sync::watch::channel(0).0,
        }
    }
}
#[derive(Default)]
struct Standing {
    busy: bool,
    failed_at: i64,
    problem: Option<String>,
}
use kuvo_store::now_ms as now;
pub(super) fn kept(home: &Path) -> Option<Sizes> {
    std::fs::read(home.join("run/storage-sizes.json"))
        .ok()
        .and_then(|v| serde_json::from_slice(&v).ok())
}
impl Measurement {
    pub fn changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.changes.subscribe()
    }
    pub fn read(
        self: &Arc<Self>,
        home: &Path,
        refresh: bool,
    ) -> (Option<Sizes>, bool, Option<String>) {
        let sizes = kept(home);
        let mut state = self.state.lock().expect("measurement");
        let fresh = |at| now() - at < 3_600_000;
        if !state.busy
            && (refresh || !(sizes.as_ref().is_some_and(|s| fresh(s.at)) || fresh(state.failed_at)))
            && let Ok(permit) = kuvo_os::rental::inspect()
        {
            state.busy = true;
            let measure = self.clone();
            let home = home.to_owned();
            tokio::spawn(async move {
                // The page can close before du finishes and its result is saved.
                let _permit = permit;
                let result = measure_sizes(&home).await.and_then(|sizes| {
                    kuvo_store::files::write_secret(
                        &home.join("run/storage-sizes.json"),
                        &serde_json::to_vec(&sizes)?,
                    )
                });
                let mut state = measure.state.lock().expect("measurement");
                state.busy = false;
                match result {
                    Ok(()) => {
                        state.problem = None;
                        state.failed_at = 0;
                    }
                    Err(e) => {
                        state.problem = Some(e.to_string());
                        state.failed_at = now();
                    }
                }
                measure.changes.send_modify(|revision| *revision += 1);
            });
        }
        (sizes, state.busy, state.problem.clone())
    }
}
fn real(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned())
}
/// Where the coding agents keep each session's own folder, under Kuvo's home.
const SESSIONS: &str = "agents/sessions";
/// Where the files that came with each session's messages are kept, as long as it is.
const ATTACHMENTS: &str = "attachments";
/// Where a bot keeps its files, in its own folder.
pub(super) const BOT_FILES: &str = "workspace";
/// The folders Kuvo makes in its own, all of them: one that isn't here is somebody else's.
const KUVOS: [&str; 36] = [
    "agents", "app", "artifacts", "attachments", "backups", "bin", "bots", "box", "browser", "cache", "chats", "config", "data", "desktop",
    "engine", "groups", "helper", "integrations", "keys", "library", "rescue", "run", "search", "search-index", "skills", "ssh", "state", "t", "tmp", "tools",
    "tools-pinned", "trash", "updates", "versions", "wakes", "workspace",
];

/// Every worktree recorded, by its folder's real path, where it's there.
fn recorded_roots(root: &Path) -> BTreeSet<PathBuf> {
    let records = kuvo_store::work::WORKTREES.read(&root.join("run")).ok().flatten().unwrap_or_default();
    records["worktrees"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| r["root"].as_str())
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .map(|p| real(&p))
        .filter(|p| p.exists())
        .collect::<BTreeSet<_>>()
}

async fn measure_sizes(home: &Path) -> io::Result<Sizes> {
    let root = real(home);
    let sizes = kuvo_os::disk_usage::measure(vec![root.clone()], 3).await?;
    let of = |path: &Path| sizes.get(path).copied().unwrap_or_default();
    // (Each worktree on its own too, wherever it is.)
    let recorded = recorded_roots(&root);
    let trees = kuvo_os::disk_usage::measure(recorded.iter().cloned().collect(), 0).await?;
    let elsewhere = trees.iter().filter(|(path, _)| recorded.contains(*path) && !path.starts_with(&root)).map(|(_, bytes)| bytes).sum::<u64>();
    let folders = |of: &Path| {
        let entries = std::fs::read_dir(of).into_iter().flatten().flatten();
        let folders = entries.filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()));
        folders.filter_map(|entry| Some((entry.file_name().into_string().ok()?, entry.path()))).collect::<Vec<_>>()
    };
    let mut sessions = BTreeMap::<String, u64>::new();
    for (id, path) in [SESSIONS, ATTACHMENTS].iter().flat_map(|kept| folders(&root.join(kept))) {
        if id.starts_with("ses_") { *sessions.entry(id).or_default() += of(&path); }
    }
    let bots = folders(&root.join("bots")).into_iter().map(|(id, path)| (id, of(&path.join(BOT_FILES)))).collect();
    // (None hidden: those are a program's, like Finder's. Nor the folder someone chose for worktrees.)
    let unknown = folders(&root)
        .into_iter()
        .filter(|(name, path)| !name.starts_with('.') && !KUVOS.contains(&name.as_str()) && !recorded.iter().any(|tree| tree.starts_with(path)))
        .map(|(name, path)| (name, of(&path)))
        .collect();
    Ok(Sizes {
        at: now(),
        total: of(&root) + elsewhere,
        home: of(&root),
        trees: recorded.iter().filter_map(|path| Some((path.clone(), *trees.get(path)?))).collect(),
        sessions,
        bots,
        unknown,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, bytes: usize) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, vec![7u8; bytes]).unwrap();
    }

    #[tokio::test]
    async fn whats_elsewhere_counts_too_and_what_isnt_kuvos_is_named() {
        let folder = tempfile::tempdir().unwrap();
        let home = folder.path().join("kuvo");
        let (inside, elsewhere) = (home.join("data/opencode/worktree/one"), folder.path().join("trees/two"));
        write(&inside.join("a"), 300_000);
        write(&elsewhere.join("a"), 200_000);
        write(&home.join("bots/bot_a/workspace/notes/film"), 400_000);
        write(&home.join("bots/bot_a/memory/one"), 100_000);
        write(&home.join("agents/sessions/ses_a/log"), 50_000);
        write(&home.join("attachments/ses_a/film"), 300_000);
        write(&home.join("build/debug/thing"), 500_000);
        let kept = json!({"worktrees": [{"root": inside}, {"root": elsewhere}, {"root": folder.path().join("gone")}]});
        write(&home.join("box/worktrees.json"), 0);
        std::fs::write(home.join("box/worktrees.json"), kept.to_string()).unwrap();
        let sizes = measure_sizes(&home).await.unwrap();
        assert!(sizes.total >= 1_550_000, "{sizes:?}");
        assert!(sizes.tree(&inside).unwrap() >= 300_000 && sizes.tree(&elsewhere).unwrap() >= 200_000);
        assert_eq!(sizes.trees.len(), 2, "one that’s gone has no size");
        assert!((400_000..500_000).contains(&sizes.bots["bot_a"]), "its files, not what it remembers");
        assert_eq!(sizes.unknown.keys().collect::<Vec<_>>(), ["build"]);
        assert!(sizes.session(&home, "ses_a").unwrap() >= 350_000, "with what was attached to it");
    }
}
