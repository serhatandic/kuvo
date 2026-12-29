//! The box's projects (`areas/projects.ts`), as every client reads them: each project as
//! `box/projects.json` keeps it, and the project each worktree's folder and each project's other
//! folders are filed under.

// Whether a folder is named by a full path, as Node's `path.isAbsolute` reads it here.
pub(super) use kuvo_os::platform::node_absolute as absolute;
use std::collections::BTreeMap;
use std::path::Path;

use kuvo_store::format::{self, ObjectFormat};
use serde_json::{Map, Value};

use super::trees::LinkedTrees;

const PROJECT_LIST: &str = "Project list";
/// The project list's format: one step, the first.
const PROJECT_LIST_VERSION: u32 = 1;
pub(super) const WORKTREE_RECORDS: ObjectFormat = ObjectFormat::additive("Worktree records");

/// A record this box cannot read or was written by a newer box.
pub type Unsupported = format::Error;

/// COMPAT(2027-03-11): The projects as shown to clients, with the legacy normalization of individual records.
/// An unreadable list is never treated as an empty one.
/// Goes when supported upgrades, restores and rollbacks no longer need the old records.
pub fn read_projects(box_home: &Path) -> Result<Vec<Map<String, Value>>, Unsupported> {
    read_list(box_home, false)
}

/// Before editing, refuse records that the display normalization would silently discard.
pub fn read_projects_for_edit(box_home: &Path) -> Result<Vec<Map<String, Value>>, Unsupported> {
    read_list(box_home, true)
}

fn read_list(box_home: &Path, editing: bool) -> Result<Vec<Map<String, Value>>, Unsupported> {
    let file = box_home.join("box/projects.json");
    let unreadable = |source| format::Error::Unreadable {
        path: file.clone(),
        source,
    };
    let invalid = |shape| {
        unreadable(Box::new(format::Error::Shape {
            family: PROJECT_LIST.into(),
            shape,
        }))
    };
    let Some(kuvo_store::projects::ProjectList { fields, projects: list }) =
        kuvo_store::projects::ProjectList::<Value>::read(&file).map_err(|error| unreadable(Box::new(error)))?
    else {
        return Ok(Vec::new());
    };
    format::check_version(PROJECT_LIST, fields.get("version"), 0, PROJECT_LIST_VERSION)?;
    if editing
        && list.iter().any(|each| {
            !each
                .get("directory")
                .and_then(Value::as_str)
                .is_some_and(absolute)
                || each.get("folders").is_some_and(|folders| {
                    !folders
                        .as_array()
                        .is_some_and(|folders| folders.iter().all(Value::is_string))
                })
        })
    {
        return Err(invalid(
            "list of projects with absolute directories and text folders",
        ));
    }
    Ok(list
        .iter()
        .filter_map(Value::as_object)
        .filter(|each| {
            each.get("directory")
                .and_then(Value::as_str)
                .is_some_and(absolute)
        })
        .map(|each| {
            let mut project = each.clone();
            project.remove("terminal");
            // Removed or not, as the route says it: one marked any other way by hand reads as it's filed.
            if removed(&project) {
                project.insert("removed".into(), Value::Bool(true));
            } else {
                project.remove("removed");
            }
            let folders = match each.get("folders") {
                Some(Value::Array(folders)) => folders
                    .iter()
                    .filter(|folder| folder.is_string())
                    .cloned()
                    .collect(),
                _ => Vec::new(),
            };
            project.insert("folders".into(), Value::Array(folders));
            project
        })
        .collect())
}

/// Why the projects weren't changed.
#[derive(Debug, thiserror::Error)]
pub enum ChangeFailed {
    #[error(transparent)]
    Unsupported(#[from] Unsupported),
    #[error("Could not lock the file for writing")]
    Busy,
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// Every writer shares a lock the system lets go of with its holder, including removal that must
/// keep a project's record unchanged until its source has been moved.
pub(super) struct ProjectEdit {
    home: std::path::PathBuf,
    _guard: kuvo_store::locks::FileLock,
}

impl ProjectEdit {
    pub(super) fn acquire(box_home: &Path) -> Result<Self, ChangeFailed> {
        let run = box_home.join("run");
        kuvo_store::files::create_private_dirs(&run)?;
        let guard =
            kuvo_store::locks::try_file_lock(&run.join(".projects-edit.lock")).map_err(|err| {
                if err.kind() == std::io::ErrorKind::WouldBlock {
                    ChangeFailed::Busy
                } else {
                    err.into()
                }
            })?;
        Ok(Self {
            home: box_home.to_owned(),
            _guard: guard,
        })
    }

    pub(super) fn change<T>(
        &self,
        change: impl FnOnce(&mut Vec<Map<String, Value>>) -> T,
    ) -> Result<T, ChangeFailed> {
        let file = self.home.join("box/projects.json");
        let mut projects = read_projects_for_edit(&self.home)?;
        // (Before too: `change` sees each as it's kept, and a new one gets its own after.)
        fill_ids(&mut projects)?;
        let made = change(&mut projects);
        fill_ids(&mut projects)?;
        let kept = serde_json::json!({ "version": PROJECT_LIST_VERSION, "projects": projects });
        let text = serde_json::to_string_pretty(&kept).map_err(std::io::Error::other)?;
        kuvo_store::files::write_secret(&file, text.as_bytes())?;
        Ok(made)
    }
}

/// The most earlier folders a project keeps.
const EARLIER_KEPT: usize = 20;

/// A project's own ID: random, so it says nothing of its folder and stays when that moves. Each
/// computer's copy of a project has its own.
fn new_id() -> std::io::Result<String> {
    let mut random = [0u8; 8];
    getrandom::fill(&mut random).map_err(std::io::Error::other)?;
    Ok(format!("project_{}", hex::encode(random)))
}

/// Whether each project has an ID that no project before it has.
fn have_ids(projects: &[Map<String, Value>]) -> bool {
    let mut seen = std::collections::HashSet::new();
    projects.iter().all(|project| id_of(project).is_some_and(|id| seen.insert(id)))
}

/// Gives an ID to each project without one of its own, removed ones too.
fn fill_ids(projects: &mut [Map<String, Value>]) -> std::io::Result<()> {
    let mut seen = std::collections::HashSet::new();
    for project in projects {
        let mut id = id_of(project).map(str::to_owned);
        if id.as_ref().is_none_or(|id| seen.contains(id)) {
            let new = new_id()?;
            project.insert("id".into(), Value::String(new.clone()));
            id = Some(new);
        }
        seen.extend(id);
    }
    Ok(())
}

/// A project's ID. None in a list from before projects had one, until this box first starts.
pub fn id_of(project: &Map<String, Value>) -> Option<&str> {
    project.get("id").and_then(Value::as_str).filter(|id| !id.is_empty())
}

/// As a box starts, before anything lists projects: those without an ID get one. A list that has
/// them all, or that can't be read, isn't written.
pub fn give_ids(box_home: &Path) -> Result<(), ChangeFailed> {
    if have_ids(&read_projects_for_edit(box_home)?) {
        return Ok(());
    }
    change_projects(box_home, |_| ())
}

/// Puts a project in the folder it was moved to and keeps the one it was in, with when it left it
/// (ms): what was noted under that folder until then is still this project's. Each folder is kept
/// once, the last [`EARLIER_KEPT`] of them.
pub fn move_to(project: &mut Map<String, Value>, folder: &str, now: u64) {
    let before = directory(project).to_owned();
    if before == folder {
        return;
    }
    let mut earlier = match project.remove("earlier") {
        Some(Value::Array(earlier)) => earlier,
        _ => Vec::new(),
    };
    earlier.retain(|each| each["folder"] != before && each["folder"] != folder);
    earlier.push(serde_json::json!({ "folder": before, "until": now }));
    earlier.drain(..earlier.len().saturating_sub(EARLIER_KEPT));
    project.insert("directory".into(), folder.into());
    project.insert("earlier".into(), Value::Array(earlier));
}

/// The list as `change` makes it, read again just before, under its writer locks.
pub fn change_projects<T>(
    box_home: &Path,
    change: impl FnOnce(&mut Vec<Map<String, Value>>) -> T,
) -> Result<T, ChangeFailed> {
    ProjectEdit::acquire(box_home)?.change(change)
}

/// Add or edit a project by its named folder without resolving links or requiring it to exist.
pub(super) fn put(
    box_home: &Path,
    folder: &str,
    given: &Map<String, Value>,
) -> Result<Map<String, Value>, ChangeFailed> {
    change_projects(box_home, |projects| {
        let at = projects
            .iter()
            .position(|project| kuvo_os::files::same_folder(Path::new(directory(project)), Path::new(folder)));
        let folder = at.map_or(folder, |at| directory(&projects[at])).to_owned();
        let folder = folder.as_str();
        let mut project = at.map(|at| projects[at].clone()).unwrap_or_else(|| {
            serde_json::json!({"directory": folder, "folders": []})
                .as_object()
                .unwrap()
                .clone()
        });
        if given.get("removed") == Some(&Value::Bool(true)) {
            project.insert("removed".into(), Value::Bool(true));
        } else {
            project.remove("removed");
        }
        for key in ["name", "run"] {
            if let Some(value) = given.get(key) {
                let text = value
                    .as_str()
                    .map(str::trim)
                    .filter(|text| !text.is_empty());
                let text = text.filter(|text| {
                    key != "name"
                        || Path::new(folder).file_name().and_then(|name| name.to_str())
                            != Some(text)
                });
                if let Some(text) = text {
                    project.insert(key.into(), Value::String(text.to_owned()));
                } else {
                    project.remove(key);
                }
            }
        }
        // Whether the `.env`-style files git ignores go with it to another computer: only when the
        // person says yes (null: not asked yet).
        match given.get("copyEnv") {
            Some(Value::Bool(copy)) => {
                project.insert("copyEnv".into(), Value::Bool(*copy));
            }
            Some(Value::Null) => {
                project.remove("copyEnv");
            }
            _ => {}
        }
        if let Some(value) = given.get("folders") {
            project.remove("addedByBox");
            let mut seen = std::collections::HashSet::new();
            let folders = value
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .filter(|name| absolute(name) && *name != folder && seen.insert(*name))
                .map(|name| Value::String(name.to_owned()))
                .collect();
            project.insert("folders".into(), Value::Array(folders));
        }
        if let Some(at) = at {
            projects[at] = project.clone();
        } else {
            projects.insert(0, project.clone());
        }
        project
    })
}

fn directory(project: &Map<String, Value>) -> &str {
    project
        .get("directory")
        .and_then(Value::as_str)
        .unwrap_or_default()
}

/// Whether a project was removed, as JavaScript reads `project.removed` (truthy).
fn removed(project: &Map<String, Value>) -> bool {
    match project.get("removed") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(removed)) => *removed,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Some(Value::String(text)) => !text.is_empty(),
        Some(_) => true,
    }
}

/// What the one-time tidy of the project list did: the folders of the projects it took off, and
/// of the other projects starting sessions had added, kept.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Tidied {
    pub removed: Vec<String>,
    pub kept: Vec<String>,
}

/// Marks the project list tidied, so it's done once.
const TIDIED: &str = "box/projects-tidied";

/// Once on a computer: takes off the projects a session's start added on its own (before projects
/// were made only on purpose) whose folder is gone. Never one the user made, named or gave other
/// folders, nor one whose folder is there (or may be, on a drive not plugged in): those are kept.
/// Their sessions stay as they are, listed as chats. None where it ran before.
pub fn tidy_once(box_home: &Path) -> Result<Option<Tidied>, ChangeFailed> {
    let mark = box_home.join(TIDIED);
    if mark.exists() {
        return Ok(None);
    }
    let temp = box_home.join("tmp");
    let left = |project: &Map<String, Value>| added_by_a_session(project, &temp);
    // (The list written only where there's one to take off.)
    let tidied = if read_projects_for_edit(box_home)?.iter().any(left) {
        change_projects(box_home, |projects| {
            let mut tidied = Tidied::default();
            projects.retain(|project| {
                if !left(project) {
                    return true;
                }
                let folder = directory(project).to_owned();
                let gone = is_gone(Path::new(&folder));
                let into = if gone {
                    &mut tidied.removed
                } else {
                    &mut tidied.kept
                };
                into.push(folder);
                !gone
            });
            tidied
        })?
    } else {
        Tidied::default()
    };
    kuvo_store::files::write_atomic(&mark, b"")?;
    Ok(Some(tidied))
}

/// One a session's start added (marked so, or in Kuvo's own temp area) and nobody changed since:
/// no name, maker, run command or other folders, and not removed.
fn added_by_a_session(project: &Map<String, Value>, temp: &Path) -> bool {
    let untouched = ["name", "madeBy", "run"]
        .iter()
        .all(|key| project.get(*key).is_none_or(Value::is_null))
        && project
            .get("folders")
            .and_then(Value::as_array)
            .is_none_or(Vec::is_empty);
    let marked = project.get("addedByBox") == Some(&Value::Bool(true));
    untouched && !removed(project) && (marked || Path::new(directory(project)).starts_with(temp))
}

/// Whether a folder is gone for good: not there, on a drive that is (a folder on one not plugged
/// in, or on a drive letter that isn't there, may be back).
pub(super) fn is_gone(folder: &Path) -> bool {
    let missing = std::fs::symlink_metadata(folder)
        .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound);
    let mounts = [("/Volumes", 1), ("/mnt", 1), ("/media", 2), ("/run/media", 2)];
    let drive = mounts.into_iter().find_map(|(mounts, depth)| {
        let parts = folder.strip_prefix(mounts).ok()?.components().take(depth);
        Some(parts.fold(Path::new(mounts).to_owned(), |at, part| at.join(part)))
    });
    let root = folder.ancestors().last().is_some_and(Path::exists);
    missing && root && drive.is_none_or(|drive| drive.is_dir())
}

/// The projects' folders whose worktrees are looked for: those not removed.
pub(crate) fn kept_directories(box_home: &Path) -> Vec<String> {
    read_projects(box_home)
        .unwrap_or_default()
        .iter()
        .filter(|project| !removed(project))
        .map(|project| directory(project).to_owned())
        .collect()
}

/// The worktree records' fields, none where there are none yet.
pub(super) fn kept_worktrees(home: &Path) -> Result<Option<format::Object>, format::Error> {
    let run = home.join("run");
    let kept = kuvo_store::work::WORKTREES.read(&run)
        .map_err(|error| format::Error::Unreadable { path: run.join(kuvo_store::work::FILE), source: error.into() })?;
    kept.map(|kept| WORKTREE_RECORDS.decode(kept)).transpose()
}

/// The project each worktree's folder belongs to (`worktreeProjects`): the projects' linked
/// worktrees, then this box's own records (handed over, removed, restorable and kept).
fn worktree_projects(
    box_home: &Path,
    linked: &LinkedTrees,
) -> Result<BTreeMap<String, String>, Unsupported> {
    let kept = match kept_worktrees(box_home) {
        Ok(record) => record.map(|record| record.fields).unwrap_or_default(),
        Err(error @ format::Error::Unsupported { .. }) => return Err(error),
        Err(_) => Map::new(),
    };
    let mut projects = linked.as_last_found(|| kept_directories(box_home));
    for named in ["handedOver", "removed"] {
        if let Some(Value::Object(folders)) = kept.get(named) {
            for (folder, project) in folders {
                if let Some(project) = project.as_str() {
                    projects.insert(folder.clone(), project.to_owned());
                }
            }
        }
    }
    let records = |named: &str| -> Vec<(String, Option<String>, String)> {
        let Some(Value::Array(list)) = kept.get(named) else {
            return Vec::new();
        };
        list.iter()
            .filter_map(|tree| {
                let root = tree.get("root")?.as_str()?.to_owned();
                let project = tree.get("project")?.as_str()?.to_owned();
                Some((
                    root,
                    tree.get("folder")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    project,
                ))
            })
            .collect()
    };
    for (root, folder, project) in records("restorable") {
        projects.insert(folder.unwrap_or(root), project);
    }
    for (root, folder, project) in records("worktrees") {
        projects.insert(root.clone(), project.clone());
        projects.insert(folder.unwrap_or(root), project);
    }
    Ok(projects)
}

/// The project each folder sessions run in is filed under (`filedProjects`): a worktree's, and each
/// project's other folders (not one that's a project of its own).
fn filed_projects(
    projects: &[Map<String, Value>],
    trees: BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    let kept: Vec<&Map<String, Value>> = projects
        .iter()
        .filter(|project| !removed(project))
        .collect();
    let own: std::collections::HashSet<&str> =
        kept.iter().map(|project| directory(project)).collect();
    let mut filed = BTreeMap::new();
    for project in &kept {
        let Some(Value::Array(folders)) = project.get("folders") else {
            continue;
        };
        for folder in folders.iter().filter_map(Value::as_str) {
            if !own.contains(folder) && !filed.contains_key(folder) {
                filed.insert(folder.to_owned(), directory(project).to_owned());
            }
        }
    }
    // (A worktree of a project's other folder's repository is that project's too.)
    let trees: Vec<(String, String)> = trees
        .into_iter()
        .map(|(folder, project)| {
            let filed_as = filed.get(&project).cloned().unwrap_or(project);
            (folder, filed_as)
        })
        .collect();
    filed.extend(trees);
    filed
}

/// Projects' names as every client shows them (`projectNameOf`), worktrees as last found.
#[derive(Clone, Default)]
pub struct ProjectNames(LinkedTrees);

impl ProjectNames {
    /// The name of the project `folder` is in: its own, or its folder's; a worktree's or another
    /// folder's is its project's, and so is that of a session filed under it from there (`filed`,
    /// the session's `kuvo.filed`, while it's in that folder).
    pub fn name_of(&self, box_home: &Path, folder: &str, filed: &Value) -> Option<String> {
        if folder.is_empty() {
            return None;
        }
        let projects = read_projects(box_home).unwrap_or_default();
        let trees = worktree_projects(box_home, &self.0).unwrap_or_default();
        let under = filed_projects(&projects, trees).remove(folder);
        let project = match (under, filed["project"].as_str()) {
            (None, Some(project)) if filed["folder"] == folder => project.to_owned(),
            (under, _) => under.unwrap_or_else(|| folder.to_owned()),
        };
        let named = projects.iter().find(|each| directory(each) == project);
        let name = named
            .and_then(|each| each.get("name"))
            .and_then(Value::as_str);
        kuvo_store::projects::project_name(name, &project).map(str::to_owned)
    }
}

/// `GET kuvo/projects`: `{projects, worktrees}`, each project with the name to show for it
/// (`displayName`) beside the one it's kept with, if it has one.
pub(crate) fn listed(box_home: &Path, linked: &LinkedTrees) -> Result<Value, Unsupported> {
    let mut projects = read_projects(box_home)?;
    let worktrees = filed_projects(&projects, worktree_projects(box_home, linked)?);
    for project in &mut projects {
        let folder = directory(project).to_owned();
        let name = project.get("name").and_then(Value::as_str);
        let shown = kuvo_store::projects::project_name(name, &folder).unwrap_or(&folder).to_owned();
        project.insert("displayName".into(), Value::String(shown));
        // (For this box alone: nothing that lists projects needs where they were.)
        project.remove("earlier");
        // (Where another computer clones it from.)
        if let Some(remote) = super::remote::of(Path::new(&folder)) {
            project.insert("remote".into(), Value::String(remote));
        }
    }
    Ok(serde_json::json!({ "projects": projects, "worktrees": worktrees }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn project(value: Value) -> Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    #[test]
    fn the_lock_a_killed_box_left_refuses_no_change() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join("box/projects.json.lock")).unwrap();
        change_projects(home.path(), |projects| projects.push(project(json!({ "directory": "/a" })))).unwrap();
        assert_eq!(read_projects_for_edit(home.path()).unwrap().len(), 1);
    }

    #[test]
    fn other_folders_are_filed_under_their_project_and_worktrees_follow_them() {
        let projects = [
            project(json!({ "directory": "/a", "folders": ["/a-web", "/b", "/shared"] })),
            project(json!({ "directory": "/b", "folders": ["/shared"] })),
            project(json!({ "directory": "/gone", "folders": ["/gone-web"], "removed": true })),
        ];
        let trees = BTreeMap::from([
            ("/t/a-web".to_owned(), "/a-web".to_owned()),
            ("/t/b".to_owned(), "/b".to_owned()),
        ]);
        let filed = filed_projects(&projects, trees);
        assert_eq!(
            filed,
            BTreeMap::from([
                ("/a-web".to_owned(), "/a".to_owned()),
                ("/shared".to_owned(), "/a".to_owned()),
                ("/t/a-web".to_owned(), "/a".to_owned()),
                ("/t/b".to_owned(), "/b".to_owned()),
            ])
        );
    }

    /// The list as 0.7.2's settings are brought over (`kuvo_move`), and one a person edited since.
    const FROM_0_7_2: &str = r#"{ "version": 1, "projects": [
        { "directory": "/Users/ann/chats/c1", "name": "Chat project", "folders": [], "run": "cargo test" },
        { "directory": "/Users/ann/web", "folders": ["/Users/ann/api"] },
        { "directory": "/Users/ann/old", "folders": [], "removed": true, "later": {"kept": 1} }
    ] }"#;

    fn home_with(list: &str) -> tempfile::TempDir {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join("box")).unwrap();
        std::fs::write(home.path().join("box/projects.json"), list).unwrap();
        home
    }

    #[test]
    fn each_project_gets_an_id_once_and_keeps_it() {
        let home = home_with(FROM_0_7_2);
        let file = home.path().join("box/projects.json");
        let ids = || -> Vec<String> {
            let projects = read_projects(home.path()).unwrap();
            projects.iter().map(|each| id_of(each).unwrap().to_owned()).collect()
        };
        let before = read_projects(home.path()).unwrap();
        give_ids(home.path()).unwrap();
        let first = ids();
        assert_eq!(first.iter().collect::<std::collections::HashSet<_>>().len(), 3);
        assert!(first.iter().all(|id| id.len() == 24 && id.starts_with("project_")), "{first:?}");
        // Nothing else of a project changed, a field this box doesn't know included.
        let mut after = read_projects(home.path()).unwrap();
        for project in &mut after {
            project.remove("id");
        }
        assert_eq!(after, before);
        // The next start writes nothing, and it's never made of the folder.
        let kept = std::fs::read(&file).unwrap();
        give_ids(home.path()).unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), kept);
        let again = home_with(FROM_0_7_2);
        give_ids(again.path()).unwrap();
        assert_ne!(id_of(&read_projects(again.path()).unwrap()[0]), Some(first[0].as_str()));

        // Edited, removed and added again, it's the same one. A new one gets its own at once.
        let edit = |given: Value| put(home.path(), "/Users/ann/web", given.as_object().unwrap()).unwrap();
        edit(json!({ "name": "Site", "folders": [] }));
        edit(json!({ "removed": true }));
        edit(json!({ "id": "project_given" }));
        assert_eq!(ids(), first);
        put(home.path(), "/Users/ann/new", &Map::new()).unwrap();
        assert_eq!(ids()[1..], first);
        assert!(!first.contains(&ids()[0]));

        // A record copied by hand is a project of its own.
        change_projects(home.path(), |projects| {
            let mut copy = projects[1].clone();
            copy.insert("directory".into(), "/Users/ann/copy".into());
            projects.push(copy);
        }).unwrap();
        assert_eq!(ids().iter().collect::<std::collections::HashSet<_>>().len(), 5);
        assert_eq!(ids()[1..4], first);
    }

    #[test]
    fn a_list_that_cant_be_read_is_left_as_it_is() {
        for list in [
            "{\"version\": 1, \"proj",
            r#"{"version":2,"projects":[{"directory":"/a","folders":[]}]}"#,
            r#"{"version":1,"projects":[{"directory":"a","folders":[]}]}"#,
            r#"{"version":1,"projects":[{"directory":"/a","folders":"b"}]}"#,
        ] {
            let home = home_with(list);
            assert!(give_ids(home.path()).is_err(), "{list}");
            assert_eq!(std::fs::read_to_string(home.path().join("box/projects.json")).unwrap(), list);
        }
        // Nor is one made where there's none.
        let home = tempfile::tempdir().unwrap();
        give_ids(home.path()).unwrap();
        assert!(!home.path().join("box/projects.json").exists());
    }

    #[tokio::test]
    async fn a_moved_project_keeps_the_folders_it_was_in() {
        let mut moved = project(json!({ "id": "project_a", "directory": "/a", "name": "Mine", "folders": [] }));
        let earlier = |project: &Map<String, Value>| project.get("earlier").cloned();
        move_to(&mut moved, "/a", 1);
        assert_eq!(earlier(&moved), None);
        move_to(&mut moved, "/b", 2);
        move_to(&mut moved, "/c", 3);
        assert_eq!(earlier(&moved), Some(json!([{ "folder": "/a", "until": 2 }, { "folder": "/b", "until": 3 }])));
        // Back in one it was in: that's no earlier one, and the others are there once.
        move_to(&mut moved, "/b", 4);
        move_to(&mut moved, "/c", 5);
        assert_eq!(earlier(&moved), Some(json!([{ "folder": "/a", "until": 2 }, { "folder": "/b", "until": 5 }])));
        for n in 0..30 {
            move_to(&mut moved, &format!("/n{n}"), 6 + n);
        }
        let kept = earlier(&moved).unwrap();
        assert_eq!(kept.as_array().unwrap().len(), EARLIER_KEPT);
        assert_eq!(kept[EARLIER_KEPT - 1], json!({ "folder": "/n28", "until": 35 }));
        assert_eq!((id_of(&moved), directory(&moved)), (Some("project_a"), "/n29"));

        // An edit and a removal keep them; who lists projects isn't told.
        let home = home_with(&json!({ "version": 1, "projects": [moved] }).to_string());
        put(home.path(), "/n29", json!({ "removed": true }).as_object().unwrap()).unwrap();
        assert_eq!(earlier(&read_projects(home.path()).unwrap()[0]), Some(kept));
        let listed = listed(home.path(), &LinkedTrees::default()).unwrap();
        assert_eq!(listed["projects"][0]["id"], "project_a");
        assert_eq!(listed["projects"][0].get("earlier"), None);
    }

    #[test]
    fn projects_starts_added_for_folders_now_gone_are_taken_off_once() {
        let scratch = tempfile::tempdir().unwrap();
        let (home, beside) = (scratch.path().join("home"), scratch.path());
        let at = |name: &str| beside.join(name).to_string_lossy().into_owned();
        let temp = |name: &str| home.join("tmp/sol").join(name).to_string_lossy().into_owned();
        std::fs::create_dir_all(temp("webcopy")).unwrap();
        std::fs::create_dir_all(at("here")).unwrap();
        let list = |projects: Value| {
            std::fs::create_dir_all(home.join("box")).unwrap();
            let file = json!({ "version": 1, "projects": projects });
            std::fs::write(home.join("box/projects.json"), file.to_string()).unwrap();
        };
        let kept = || -> Vec<String> {
            let projects = read_projects(&home).unwrap();
            projects.iter().map(|each| directory(each).to_owned()).collect()
        };
        list(json!([
            { "directory": at("gone"), "folders": [], "addedByBox": true },
            { "directory": temp("rs41"), "folders": [] },
            { "directory": temp("webcopy"), "folders": [], "addedByBox": true },
            { "directory": at("here"), "folders": [], "addedByBox": true },
            { "directory": at("named"), "name": "Mine", "folders": [], "addedByBox": true },
            { "directory": at("made"), "folders": [], "addedByBox": true, "madeBy": { "bot": "b" } },
            { "directory": at("more"), "folders": [at("web")], "addedByBox": true },
            { "directory": at("yours"), "folders": [] },
            { "directory": at("removed"), "folders": [], "addedByBox": true, "removed": true },
        ]));
        let tidied = tidy_once(&home).unwrap().unwrap();
        assert_eq!(tidied.removed, [at("gone"), temp("rs41")]);
        assert_eq!(tidied.kept, [temp("webcopy"), at("here")]);
        let left = [
            temp("webcopy"),
            at("here"),
            at("named"),
            at("made"),
            at("more"),
            at("yours"),
            at("removed"),
        ];
        assert_eq!(kept(), left);
        // Once: one added later stays.
        list(json!([{ "directory": at("later"), "folders": [], "addedByBox": true }]));
        assert_eq!(tidy_once(&home).unwrap(), None);
        assert_eq!(kept(), [at("later")]);
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_on_a_drive_not_plugged_in_isnt_gone() {
        assert!(!is_gone(Path::new("/Volumes/Unplugged/work")));
        assert!(!is_gone(Path::new("/media/ada/Unplugged/work")));
        assert!(!is_gone(Path::new("/run/media/ada/Unplugged/work")));
        assert!(!is_gone(Path::new("/mnt/unplugged/work")));
        let scratch = tempfile::tempdir().unwrap();
        assert!(is_gone(&scratch.path().join("gone/deeper")));
        assert!(!is_gone(scratch.path()));
    }

    #[test]
    fn nothing_to_take_off_leaves_the_list_unwritten() {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(tidy_once(home.path()).unwrap(), Some(Tidied::default()));
        assert!(!home.path().join("box/projects.json").exists());
        assert!(home.path().join(TIDIED).exists());
    }

    #[test]
    fn the_list_as_kept_and_a_newer_one_refused() {
        let home = tempfile::tempdir().unwrap();
        let write = |value: Value| {
            std::fs::create_dir_all(home.path().join("box")).unwrap();
            std::fs::write(home.path().join("box/projects.json"), value.to_string()).unwrap();
        };
        assert!(read_projects(home.path()).unwrap().is_empty());
        write(json!({ "version": 1, "projects": [
            { "directory": "/a", "terminal": "x", "folders": ["/b", 3], "run": "make" },
            { "directory": "relative" },
            { "directory": "/c" },
        ] }));
        assert_eq!(
            read_projects(home.path()).unwrap(),
            [
                project(json!({ "directory": "/a", "folders": ["/b"], "run": "make" })),
                project(json!({ "directory": "/c", "folders": [] }))
            ]
        );
        write(json!({ "version": 2, "projects": [] }));
        assert_eq!(
            read_projects(home.path()).unwrap_err().to_string(),
            "Project list format version 2 is unsupported (this build writes 1)."
        );
    }
}
