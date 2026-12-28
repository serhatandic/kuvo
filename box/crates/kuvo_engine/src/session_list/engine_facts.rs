//! List information stored in OpenCode's databases and Git worktree records.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime},
};

use futures_util::{StreamExt, stream};
use rusqlite::{Connection, ErrorCode, OpenFlags};

use crate::sessions::Session;

const BUSY: Duration = Duration::from_secs(2);
// COMPAT(2027-03-11): Read the older OpenCode message-table schema. Goes when supported upgrades, restores and rollbacks no longer need the old records.
const LEGACY: &str = "SELECT id, coalesce((SELECT time_created FROM message WHERE session_id = session.id ORDER BY time_created DESC LIMIT 1), time_created) FROM session";
const CURRENT: &str = "SELECT id, coalesce((SELECT time_created FROM session_message WHERE session_id = session_v2.id ORDER BY seq DESC LIMIT 1), time_created) FROM session_v2";
const WORKTREES: &str = "SELECT worktree.directory, project.worktree FROM worktree JOIN project ON project.id = worktree.project_id WHERE project.vcs = 'git'";

#[derive(Default)]
pub(super) struct EngineFacts {
    pub(super) places:Option<Arc<dyn crate::ProjectPlaces>>,
    pub(super) databases: Arc<Databases>,
    linked: BTreeMap<PathBuf, PathBuf>,
}

/// Each linked worktree's repository as Git last said it, and when they were looked at: within
/// `LOOK_AGAIN` they aren't looked at again for each change (#5263). After it, Git is asked again
/// only of those whose own files say something else: three commands for each of a hundred
/// worktrees kept a change off the list for seconds. Whether a folder is in a linked worktree is
/// looked at each time, as before.
#[derive(Clone, Default)]
pub(super) struct Linked {
    origins: Arc<BTreeMap<PathBuf, Origin>>,
    at: Option<std::time::Instant>,
}

#[derive(Clone)]
struct Origin {
    /// What its files said when Git was asked (`links`). None: they couldn't be read.
    links: Option<(String, String)>,
    /// None: Git couldn't say, so it's asked again.
    folder: Option<PathBuf>,
}

const LOOK_AGAIN: Duration = Duration::from_secs(30);
/// How many worktrees Git is asked about side by side.
const ASKED_AT_ONCE: usize = 8;

#[derive(Default)]
pub(super) struct Databases {
    files: Vec<Stamp>,
    activity: BTreeMap<String, u64>,
    roots: BTreeMap<PathBuf, PathBuf>,
}

#[derive(PartialEq, Eq)]
struct Stamp {
    path: PathBuf,
    db: Option<(u64, SystemTime)>,
    wal: Option<(u64, SystemTime)>,
}

impl EngineFacts {
    pub(super) fn activity(&self, session: &str) -> Option<u64> {
        self.databases.activity.get(session).copied()
    }

    pub(super) fn worktree(&self, folder: &str) -> Option<&Path> {
        let folder = Path::new(folder);
        self.linked.get(folder).map(PathBuf::as_path).or_else(|| {
            folder
                .ancestors()
                .find_map(|root| self.databases.roots.get(root).map(PathBuf::as_path))
        })
    }

    /// What the whole list's rows are filed by: when it changes, every row is made again.
    pub(super) fn filing(&self) -> (BTreeMap<PathBuf, PathBuf>, BTreeMap<PathBuf, PathBuf>) {
        (self.linked.clone(), self.databases.roots.clone())
    }

    /// The linked worktrees the rows' folders are in, their repositories as `previous` has them
    /// where those still hold. What was read, for the next time.
    pub(super) async fn add_linked<'a>(
        &mut self,
        rows: impl Iterator<Item = &'a Session>,
        previous: Linked,
    ) -> Linked {
        let fresh = previous.at.is_some_and(|at| at.elapsed() < LOOK_AGAIN);
        let folders = rows
            .map(|session| Path::new(session.directory()))
            .filter(|folder| folder.is_absolute())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .map(Path::to_owned)
            .collect();
        let known = Arc::clone(&previous.origins);
        // (One turn on a thread for all of it, not one for each look: thousands of them waited
        // behind whatever else this computer's disk was asked.)
        let Ok((inside, looked)) = tokio::task::spawn_blocking(move || {
            let inside = in_worktrees(folders, |folder| fs::symlink_metadata(folder.join(".git")).map(|marker| marker.is_file()));
            let worktrees: BTreeSet<_> = inside.iter().map(|(_, worktree)| worktree.clone()).collect();
            let looked: Vec<_> = worktrees
                .into_iter()
                .map(|worktree| {
                    let known = known.get(&worktree).filter(|known| known.folder.is_some());
                    if let Some(known) = known.filter(|_| fresh) {
                        return (worktree, known.links.clone(), Some(known.clone()));
                    }
                    let links = links(&worktree);
                    let known = known.filter(|known| links.is_some() && known.links == links).cloned();
                    (worktree, links, known)
                })
                .collect();
            (inside, looked)
        })
        .await
        else {
            return previous;
        };
        let origins: BTreeMap<_, _> = stream::iter(looked)
            .map(|(worktree, links, known)| async move {
                let origin = match known {
                    Some(known) => known,
                    None => Origin {
                        links,
                        folder: crate::start_session::linked_location(&worktree).await.map(|origin| {
                            kuvo_os::platform::windows_conventional_path(&origin).unwrap_or(origin)
                        }),
                    },
                };
                (worktree, origin)
            })
            .buffer_unordered(ASKED_AT_ONCE)
            .collect()
            .await;
        for (folder, worktree) in inside {
            if let Some(origin) = origins.get(&worktree).and_then(|origin| origin.folder.clone()) {
                self.linked.insert(folder, origin);
            }
        }
        Linked {
            origins: Arc::new(origins),
            at: if fresh { previous.at } else { Some(std::time::Instant::now()) },
        }
    }
}

/// Each of `folders` that's in a linked worktree, with that worktree: the nearest folder above it
/// (or itself) that has a `.git`, where that's a file (`marker`). Each folder is looked at once,
/// however many are under it.
fn in_worktrees(folders: Vec<PathBuf>, mut marker: impl FnMut(&Path) -> io::Result<bool>) -> Vec<(PathBuf, PathBuf)> {
    // (What each folder looked at is in: its worktree, or none.)
    let mut known = BTreeMap::<PathBuf, Option<PathBuf>>::new();
    let mut inside = Vec::new();
    for folder in folders {
        let mut passed = Vec::new();
        let mut worktree = None;
        for ancestor in folder.ancestors() {
            if let Some(known) = known.get(ancestor) {
                worktree.clone_from(known);
                break;
            }
            passed.push(ancestor.to_owned());
            match marker(ancestor) {
                Ok(linked) => {
                    worktree = linked.then(|| ancestor.to_owned());
                    break;
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(_) => break,
            }
        }
        known.extend(passed.into_iter().map(|folder| (folder, worktree.clone())));
        if let Some(worktree) = worktree {
            inside.push((folder, worktree));
        }
    }
    inside
}

/// What ties a linked worktree to its repository: where its `.git` file leads, and where that
/// leads back. Unchanged, Git says the same of it. None where either isn't there (its repository
/// was moved, say).
fn links(worktree: &Path) -> Option<(String, String)> {
    let there = fs::read_to_string(worktree.join(".git")).ok()?;
    let private = worktree.join(there.strip_prefix("gitdir:")?.trim());
    let back = fs::read_to_string(private.join("gitdir")).ok()?;
    Some((there, back))
}

pub(super) async fn read(home: &Path, previous: Option<Arc<Databases>>) -> EngineFacts {
    let directory = std::env::var_os("KUVO_ENGINE_DATA")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join("data/opencode"));
    let native = match kuvo_store::home::read_native_opencode(home) {
        Ok(native) => native.map(|state| state.database),
        Err(_) => return EngineFacts::default(),
    };
    let databases = tokio::task::spawn_blocking(move || {
        if let Some(database) = native {
            read_sources(database.parent().unwrap_or(&directory), Some(&database), previous)
        } else {
            read_directory(&directory, previous)
        }
    })
        .await
        .unwrap_or_default();
    EngineFacts {
        databases,
        ..Default::default()
    }
}

fn read_directory(directory: &Path, previous: Option<Arc<Databases>>) -> Arc<Databases> {
    read_sources(directory, None, previous)
}
fn read_sources(directory: &Path, exact: Option<&Path>, previous: Option<Arc<Databases>>) -> Arc<Databases> {
    let mut facts = Databases::default();
    let Ok(root) = fs::canonicalize(directory) else {
        return previous.unwrap_or_default();
    };
    let Ok(entries) = fs::read_dir(&root) else {
        return previous.unwrap_or_default();
    };
    let sources = if let Some(database) = exact {
        fs::canonicalize(database).ok().filter(|path| path.starts_with(&root) && path.is_file()).into_iter().collect::<BTreeSet<_>>()
    } else { entries
        .flatten()
        .filter(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with("opencode") && name.ends_with(".db"))
        })
        .filter_map(|entry| fs::canonicalize(entry.path()).ok())
        .filter(|path| path != &root && path.starts_with(&root) && path.is_file())
        .collect::<BTreeSet<_>>() };
    let stamp = |file: &Path| {
        let metadata = fs::metadata(file).ok()?;
        Some((metadata.len(), metadata.modified().ok()?))
    };
    facts.files = sources
        .into_iter()
        .map(|path| Stamp {
            db: stamp(&path),
            wal: stamp(&side_file(&path, "-wal")),
            path,
        })
        .collect();
    if let Some(previous) = &previous
        && previous.files == facts.files
    {
        return Arc::clone(previous);
    }
    let mut complete = true;
    for Stamp { path: source, .. } in &facts.files {
        let inside = |suffix| match fs::canonicalize(side_file(source, suffix)) {
            Ok(side) => side != root && side.starts_with(&root) && side.is_file(),
            Err(error) => error.kind() == io::ErrorKind::NotFound,
        };
        if !["-wal", "-shm", "-journal"].into_iter().all(inside) {
            continue;
        }
        if let Ok(channel) = read_channel(source) {
            for (session, at) in channel.activity {
                let newest = facts.activity.entry(session).or_default();
                *newest = (*newest).max(at);
            }
            facts.roots.extend(channel.roots);
        } else {
            complete = false;
        }
    }
    // Try a channel again on the next inventory if it was busy or unavailable.
    if !complete {
        facts.files.clear();
    }
    Arc::new(facts)
}

fn side_file(path: &Path, suffix: &str) -> PathBuf {
    let mut side = path.as_os_str().to_owned();
    side.push(suffix);
    side.into()
}

fn open(database: &Path) -> rusqlite::Result<Connection> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let connection = |path: &Path, flags| {
        let db = Connection::open_with_flags(path, flags)?;
        db.busy_timeout(BUSY)?;
        db.pragma_update(None, "cache_size", -1024)?;
        db.pragma_update(None, "trusted_schema", false)?;
        Ok::<_, rusqlite::Error>(db)
    };
    let normal = connection(database, flags).and_then(|db| {
        db.query_row("SELECT count(*) FROM sqlite_master", [], |row| {
            row.get::<_, u64>(0)
        })?;
        Ok(db)
    });
    let Err(error) = normal else {
        return normal;
    };
    if !matches!(
        error.sqlite_error_code(),
        Some(ErrorCode::CannotOpen | ErrorCode::ReadOnly)
    ) || fs::metadata(side_file(database, "-wal")).is_ok_and(|wal| wal.len() != 0)
    {
        return Err(error);
    }
    let native = kuvo_os::platform::windows_conventional_path(database);
    let Ok(mut file) = url::Url::from_file_path(native.as_deref().unwrap_or(database)) else {
        return Err(error);
    };
    file.query_pairs_mut().append_pair("immutable", "1");
    connection(Path::new(file.as_str()), flags | OpenFlags::SQLITE_OPEN_URI)
}

fn read_channel(source: &Path) -> rusqlite::Result<Databases> {
    let db = open(source)?;
    let mut tables = db.prepare("SELECT name FROM sqlite_master WHERE type='table' AND name IN ('message','session_message')")?;
    let tables = tables
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<Result<BTreeSet<_>, _>>()?;
    let mut facts = Databases::default();
    for (table, query) in [("message", LEGACY), ("session_message", CURRENT)] {
        if !tables.contains(table) {
            continue;
        }
        let mut read = db.prepare(query)?;
        let activity = read.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        facts.activity.extend(activity.filter_map(Result::ok));
    }
    if tables.contains("session_message") {
        let mut read = db.prepare(WORKTREES)?;
        let roots = read.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        facts.roots.extend(
            roots
                .filter_map(Result::ok)
                .filter(|(folder, project)| folder != project)
                .map(|(folder, project)| (PathBuf::from(folder), PathBuf::from(project))),
        );
    }
    Ok(facts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::start_session::LOCATED;

    fn git(folder: &Path, args: &[&str]) {
        let done = std::process::Command::new(kuvo_os::git::program())
            .args(["-c", "user.name=T", "-c", "user.email=t@localhost"])
            .args(args)
            .current_dir(folder)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .output()
            .unwrap();
        assert!(done.status.success(), "{args:?}: {}", String::from_utf8_lossy(&done.stderr));
    }

    async fn filed(folder: &Path, previous: Linked) -> (Option<PathBuf>, Linked, usize) {
        let session: Session =
            serde_json::from_value(serde_json::json!({ "id": "ses_one", "location": { "directory": folder } })).unwrap();
        let before = LOCATED.get();
        let mut facts = EngineFacts::default();
        let linked = facts.add_linked([&session].into_iter(), previous).await;
        (facts.linked.get(folder).cloned(), linked, LOCATED.get() - before)
    }

    /// Git asked again of every worktree, each half minute, kept the next change off the list for
    /// seconds on a computer with a hundred of them.
    #[tokio::test]
    async fn git_is_asked_of_a_worktree_again_only_once_its_files_say_something_else() {
        let home = tempfile::tempdir().unwrap();
        let home = fs::canonicalize(home.path()).unwrap();
        let (shop, tree) = (home.join("shop"), home.join("tree"));
        fs::create_dir(&shop).unwrap();
        git(&shop, &["init", "-q", "-b", "main"]);
        git(&shop, &["commit", "-qm", "First", "--allow-empty"]);
        git(&shop, &["worktree", "add", "-qb", "work", tree.to_str().unwrap()]);
        let old = |mut linked: Linked| {
            linked.at = std::time::Instant::now().checked_sub(LOOK_AGAIN);
            linked
        };

        let (project, linked, asked) = filed(&tree, Linked::default()).await;
        assert_eq!((project, asked), (Some(shop.clone()), 1));
        let (project, linked, asked) = filed(&tree, linked).await;
        assert_eq!((project, asked), (Some(shop.clone()), 0), "just read");
        let (project, linked, asked) = filed(&tree, old(linked)).await;
        assert_eq!((project, asked), (Some(shop.clone()), 0), "read a while ago, its files the same");

        // The project moved: until Git ties them together again, the worktree is in none.
        let moved = home.join("moved");
        fs::rename(&shop, &moved).unwrap();
        let (project, linked, asked) = filed(&tree, old(linked)).await;
        assert_eq!((project, asked), (None, 1), "its repository isn't there");
        git(&moved, &["worktree", "repair", tree.to_str().unwrap()]);
        let (project, _, asked) = filed(&tree, linked).await;
        assert_eq!((project, asked), (Some(moved), 1), "tied to its repository again");
    }

    #[test]
    fn a_folder_many_conversations_are_under_is_looked_at_once() {
        let folders: Vec<_> = (0..50).flat_map(|n| [format!("/code/trees/t{n}"), format!("/code/trees/t{n}/app")]).map(PathBuf::from).collect();
        let mut looked = BTreeMap::<PathBuf, usize>::new();
        let inside = in_worktrees(folders, |folder| {
            *looked.entry(folder.to_owned()).or_default() += 1;
            if folder == Path::new("/code/trees/t7") { Ok(true) } else { Err(io::ErrorKind::NotFound.into()) }
        });
        let tree = PathBuf::from("/code/trees/t7");
        assert_eq!(inside, [(tree.clone(), tree.clone()), (tree.join("app"), tree)]);
        assert!(looked.values().all(|times| *times == 1), "{looked:?}");
    }
}
