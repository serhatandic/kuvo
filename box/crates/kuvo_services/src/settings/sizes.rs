//! Disk measurements are shared by the page's readers and cached in the TS format.
use super::*;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Folder {
    pub title: String,
    pub bytes: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Part {
    pub id: String,
    pub title: String,
    pub bytes: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folders: Vec<Folder>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Outside {
    pub path: PathBuf,
    pub bytes: u64,
    pub trees: usize,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Sizes {
    pub at: i64,
    pub total: u64,
    pub home: u64,
    pub parts: Vec<Part>,
    pub outside: Vec<Outside>,
    /// Each session's own worktree, by its folder's real path. (A measurement kept by an older box
    /// has none: they're measured again.)
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub trees: BTreeMap<PathBuf, u64>,
    /// Each session's own folder (`agents/sessions/<id>`), by its id.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub sessions: BTreeMap<String, u64>,
}

impl Sizes {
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
        {
            state.busy = true;
            let measure = self.clone();
            let home = home.to_owned();
            tokio::spawn(async move {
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
fn part(id: &str, title: &str, bytes: u64, folders: Vec<Folder>) -> Part {
    Part {
        id: id.into(),
        title: title.into(),
        bytes,
        folders,
    }
}
/// Where the engine writes its logs, under Kuvo's home.
const ENGINE_LOGS: &str = "data/opencode/log";
/// Where the coding agents keep each session's own folder, under Kuvo's home.
const SESSIONS: &str = "agents/sessions";
/// Where the Library keeps its own copies of images, under Kuvo's home.
const LIBRARY_IMAGES: &str = "library/images";

/// Kuvo's logs and the engine's, with their sizes: what Delete Logs empties. (Never what's been
/// sent as anonymous usage: that's the record of it.)
pub fn log_files(root: &Path) -> Vec<(PathBuf, u64)> {
    let in_folder = |folder: PathBuf, logs: fn(&str) -> bool| {
        std::fs::read_dir(folder)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
            .filter(|entry| entry.file_name().to_str().is_some_and(logs))
            .map(|entry| (entry.path(), entry.metadata().map_or(0, |meta| meta.len())))
            .collect::<Vec<_>>()
    };
    let mut files = in_folder(root.join("run"), |name| name.ends_with(".log") || name.ends_with(".log.previous"));
    files.extend(in_folder(root.join(ENGINE_LOGS), |name| name.ends_with(".log")));
    files
}

/// Empties each of Kuvo's logs: one being written starts again from nothing, an older one goes.
pub fn delete_logs(root: &Path) -> io::Result<u64> {
    let mut freed = 0;
    for (path, bytes) in log_files(root) {
        let previous = path.to_str().is_some_and(|path| path.ends_with(".previous"));
        if previous {
            std::fs::remove_file(&path)?;
        } else {
            std::fs::OpenOptions::new().write(true).open(&path)?.set_len(0)?;
        }
        freed += bytes;
    }
    Ok(freed)
}

/// Every worktree recorded, by its folder's real path, where it's there.
fn recorded_roots(root: &Path) -> BTreeSet<PathBuf> {
    let records: Value = std::fs::read(root.join("box/worktrees.json"))
        .ok()
        .and_then(|v| serde_json::from_slice(&v).ok())
        .unwrap_or_default();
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

/// The worktrees recorded outside the engine's own worktree folder (`fallback`), measured as one.
fn worktree_roots(root: &Path, fallback: &Path) -> BTreeSet<PathBuf> {
    recorded_roots(root).into_iter().filter(|p| !p.starts_with(fallback)).collect()
}

/// The folders already named in the worktree index. Their rows need not wait
/// for disk measurement, and carry no guessed sizes.
pub(super) fn outside_folders(home: &Path) -> Vec<(PathBuf, usize)> {
    let root = real(home);
    let fallback = real(&root.join("data/opencode/worktree"));
    let mut folders = BTreeMap::<PathBuf, usize>::new();
    for path in worktree_roots(&root, &fallback).iter().filter(|p| !p.starts_with(&root)) {
        if let Some(folder) = path.parent() {
            *folders.entry(folder.to_owned()).or_default() += 1;
        }
    }
    folders.into_iter().collect()
}

async fn measure_sizes(home: &Path) -> io::Result<Sizes> {
    let root = real(home);
    let sizes = kuvo_os::disk_usage::measure(vec![root.clone()], 3).await?;
    let of = |path: &Path| sizes.get(path).copied().unwrap_or_default();
    let home_bytes = of(&root);
    let fallback = real(&root.join("data/opencode/worktree"));
    let roots = worktree_roots(&root, &fallback);
    // (Each worktree on its own too, those in the engine's folder with them, for Clean Up.)
    let recorded = recorded_roots(&root);
    let root_sizes = kuvo_os::disk_usage::measure(recorded.iter().cloned().collect(), 0).await?;
    let sized = |p: &Path| {
        sizes
            .get(p)
            .or_else(|| root_sizes.get(p))
            .copied()
            .unwrap_or_default()
    };
    let mut inside = roots
        .iter()
        .filter(|p| p.starts_with(&root))
        .cloned()
        .collect::<Vec<_>>();
    if fallback.exists() && fallback.starts_with(&root) {
        inside.push(fallback);
    }
    let mut by_folder = BTreeMap::<PathBuf, Outside>::new();
    for path in roots.iter().filter(|p| !p.starts_with(&root)) {
        if let Some(folder) = path.parent() {
            let each = by_folder.entry(folder.to_owned()).or_insert(Outside {
                path: folder.to_owned(),
                bytes: 0,
                trees: 0,
            });
            each.bytes += sized(path);
            each.trees += 1;
        }
    }
    let outside = by_folder.into_values().collect::<Vec<_>>();
    let outside_bytes = outside.iter().map(|p| p.bytes).sum::<u64>();
    // Logs: Kuvo's own as it runs, and the engine's.
    let logs = log_files(&root);
    let logs_bytes = logs.iter().map(|(_, bytes)| bytes).sum::<u64>();
    let engine_logs = real(&root.join(ENGINE_LOGS));
    let sessions = [
        root.join("data/opencode"),
        root.join("agents/sessions"),
        root.join("chats"),
        root.join("attachments"),
    ]
    .into_iter()
    .map(|p| real(&p))
    .filter(|p| p.starts_with(&root))
    .collect::<Vec<_>>();
    let sessions_bytes = sessions.iter().map(|p| of(p)).sum::<u64>().saturating_sub(
        inside
            .iter()
            .filter(|p| sessions.iter().any(|s| p.starts_with(s)))
            .map(|p| sized(p))
            .sum::<u64>()
            + of(&engine_logs),
    );
    let trees = inside.iter().map(|p| sized(p)).sum::<u64>();
    let made = of(&root.join("artifacts"));
    let browser = of(&root.join("browser"));
    // The Library's own copies of images (its index beside them stays in Other).
    let library_images = root.join(LIBRARY_IMAGES);
    let library = of(&library_images);
    let other = home_bytes.saturating_sub(sessions_bytes + trees + made + browser + library + logs_bytes);
    let counted = sessions
        .into_iter()
        .chain(inside)
        .chain([root.join("artifacts"), root.join("browser"), library_images])
        .collect::<Vec<_>>();
    // (Kuvo's own logs are in its running state's folder: that folder's size here is without them.)
    let run_logs = logs.iter().filter(|(path, _)| path.starts_with(root.join("run"))).map(|(_, bytes)| bytes).sum::<u64>();
    let mut folders = std::fs::read_dir(&root)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let path = entry.path();
            if name.starts_with('.') || counted.iter().any(|p| path.starts_with(p)) {
                return None;
            }
            // (A folder holding one of the parts counted above is here without it.)
            let within = counted.iter().filter(|p| p.starts_with(&path)).map(|p| sized(p)).sum::<u64>();
            let bytes = of(&path).saturating_sub(within + if name == "run" { run_logs } else { 0 });
            if bytes == 0 {
                return None;
            }
            let title = match name.as_str() {
                "agents" => "Coding agents",
                "engine" => "The engine",
                "tools" => "Tools",
                "cache" => "Caches",
                "trash" => "Deleted, kept a while",
                "bin" => "Programs",
                "box" => "Settings and keys",
                "run" => "Running state",
                "updates" => "Updates",
                "search" => "Search index",
                "integrations" => "Integrations",
                "bots" => "Bots",
                "groups" => "Group chats",
                "wakes" => "Wake-ups",
                "workspace" => "Workspace",
                "state" => "State",
                "config" => "Engine settings",
                "t" | "tmp" => "Temporary files",
                "keys" => "Keys",
                "attachments" => "Attachments",
                "chats" => "Chats",
                "data" => "Sessions",
                "library" => "Library’s list",
                _ => &name,
            };
            Some(Folder {
                title: title.into(),
                bytes,
            })
        })
        .collect::<Vec<_>>();
    folders.sort_by_key(|folder| std::cmp::Reverse(folder.bytes));
    let remainder = other.saturating_sub(folders.iter().map(|f| f.bytes).sum::<u64>());
    if remainder > 0 {
        folders.push(Folder {
            title: "Other files".into(),
            bytes: remainder,
        });
    }
    let trees_by_path = recorded.iter().map(|p| (p.clone(), sized(p))).collect();
    let session_folders = real(&root.join(SESSIONS));
    let sessions_by_id = sizes
        .iter()
        .filter(|(path, _)| path.parent() == Some(session_folders.as_path()))
        .filter_map(|(path, bytes)| Some((path.file_name()?.to_str()?.to_owned(), *bytes)))
        .collect();
    let parts = vec![
        part("sessions", "Sessions", sessions_bytes, vec![]),
        part("worktrees", "Worktrees", trees + outside_bytes, vec![]),
        part("made", "Outputs", made, vec![]),
        part("browser", "Browser", browser, vec![]),
        part("library", "Library", library, vec![]),
        part("logs", "Logs", logs_bytes, vec![]),
        part("other", "Other", other, folders),
    ];
    Ok(Sizes {
        at: now(),
        total: home_bytes + outside_bytes,
        home: home_bytes,
        parts,
        outside,
        trees: trees_by_path,
        sessions: sessions_by_id,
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
    async fn the_librarys_copies_are_their_own_part_and_counted_once() {
        let home = tempfile::tempdir().unwrap();
        write(&home.path().join("library/images/aa.png"), 300_000);
        write(&home.path().join("library/images/bb.png"), 200_000);
        write(&home.path().join("library/log.jsonl"), 40_000);
        write(&home.path().join("tools/tool"), 100_000);
        let sizes = measure_sizes(home.path()).await.unwrap();
        let part = |id: &str| sizes.parts.iter().find(|part| part.id == id).unwrap();
        let library = part("library");
        assert_eq!(library.title, "Library");
        assert!(library.bytes >= 500_000, "{library:?}");
        assert_eq!(sizes.parts.iter().map(|part| part.bytes).sum::<u64>(), sizes.total);
        let other = part("other");
        assert!(other.bytes >= 140_000 && other.bytes < 500_000, "{other:?}");
        let index = other.folders.iter().find(|folder| folder.title == "Library’s list").unwrap();
        assert!(index.bytes < library.bytes, "{index:?}");
        assert_eq!(other.folders.iter().map(|folder| folder.bytes).sum::<u64>(), other.bytes);
    }
}
