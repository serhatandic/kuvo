//! Folders (PROTOCOL.md, `kuvo/folders`): this computer's folders, for a client to choose one, a
//! new one made, and every file under one (`kuvo/folders/tree`), for a project's file filter, "@"
//! and finding files.

use std::fs::{self, DirEntry};
use std::io;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use http::StatusCode;
use kuvo_os::{files, platform::Platform};
use kuvo_server::Refusal;
use serde::Serialize;
use tokio_util::sync::CancellationToken;

use super::address::{Query, resolved};
use super::git;
use super::opened::{Opened, Unopened, open_regular};
use super::order::FinderOrder;

/// How many files a tree lists at most.
pub(crate) const TREE_LIMIT: usize = 20_000;
/// Folders a walk outside git skips: what builds and installs fill.
const HEAVY: &[&str] = &[
    ".git",
    "node_modules",
    "build",
    "DerivedData",
    ".build",
    "Pods",
    "dist",
    ".next",
];
/// What a Files panel's folder leaves out (`files=1`): version control's own folders.
const VERSION_CONTROL: &[&str] = &[".git", ".hg", ".svn"];
const NOT_A_FOLDER_PATH: &str = "Send a folder's full path, or one that starts with ~/.";
const STOPPED: &str = "Stopped: no one asks any longer.";

/// This computer's home folder and the folders in it the system asks you about first.
#[derive(Clone)]
pub struct Places {
    pub home: PathBuf,
    /// This box's own folder (`~/.kuvo-code`).
    pub box_home: PathBuf,
    pub platform: Platform,
    /// Its worktrees, some of them put away. (None: only what's there is read.)
    pub worktrees: Option<crate::git::Worktrees>,
}

impl Places {
    /// A file to look at: where it is, or as it was kept where its worktree is put away.
    pub(crate) fn look_at(&self, file: &Path) -> Result<Opened, Unopened> {
        let found = open_regular(file);
        let (Err(Unopened::Missing), Some(worktrees)) = (&found, &self.worktrees) else { return found };
        match tokio::runtime::Handle::current().block_on(worktrees.kept_file(file, super::FILE_LIMIT)) {
            Ok(Some(kept)) => open_regular(&kept.path).map(|opened| Opened { copy: kept.copy, ..opened }),
            Ok(None) => found,
            Err(error) if error.kind() == io::ErrorKind::FileTooLarge => Err(Unopened::TooLarge),
            Err(_) => Err(Unopened::Refused),
        }
    }

    /// Someone needs what's in `folder`: its worktree comes back where it was put away, and isn't
    /// put away before this is dropped.
    pub(crate) async fn enter(&self, folder: &Path) -> Result<Option<kuvo_store::folders::Inside>, Refusal> {
        match &self.worktrees {
            Some(worktrees) => worktrees.enter(folder).await.map(Some),
            None => Ok(None),
        }
    }

    /// [`Self::enter`] for a file that isn't there.
    pub(crate) async fn needs(&self, file: &Path) -> Result<Option<kuvo_store::folders::Inside>, Refusal> {
        if file.exists() {
            return Ok(None);
        }
        self.enter(file.parent().unwrap_or(file)).await
    }

    fn asks_about(&self, folder: &Path) -> &'static [&'static str] {
        if folder == self.home {
            self.platform.prompted_folders()
        } else {
            &[]
        }
    }

    /// The folder a request's `path` names (none or `~`: the home folder; `~/` starts there), or
    /// none for one that isn't a full path.
    fn asked_folder(&self, given: Option<&str>) -> Option<PathBuf> {
        let given = given.unwrap_or("").trim();
        let folder = match given {
            "" | "~" => self.home.clone(),
            _ => match given.strip_prefix("~/") {
                Some(inside) => self.home.join(inside),
                None => PathBuf::from(given),
            },
        };
        folder.is_absolute().then(|| resolved(&folder))
    }
}

/// Why a folder couldn't be read, by why: 404 for one that isn't there (or isn't a folder), 403
/// for one this box isn't let into, 500 for anything else, each with the system's reason.
pub(crate) fn refusal(at: &Path, error: &io::Error) -> Refusal {
    let error = &files::node_loop_error(at).unwrap_or_else(|| copy(error));
    let at = at.display();
    let (status, message, reason) = match files::node_error_kind(error) {
        io::ErrorKind::NotFound => (
            StatusCode::NOT_FOUND,
            format!("There's no folder {at} here."),
            "No such folder".to_owned(),
        ),
        io::ErrorKind::NotADirectory => (
            StatusCode::NOT_FOUND,
            format!("{at} isn't a folder."),
            "Not a folder".to_owned(),
        ),
        io::ErrorKind::PermissionDenied => (
            StatusCode::FORBIDDEN,
            format!("{at} can't be read here."),
            "Permission denied".to_owned(),
        ),
        _ => (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("{at} can't be read here."),
            said(error),
        ),
    };
    Refusal::json(
        status,
        serde_json::json!({ "message": message, "reason": reason }),
    )
}

/// An error of the same kind and number.
fn copy(error: &io::Error) -> io::Error {
    error.raw_os_error().map_or_else(
        || io::Error::new(error.kind(), error.to_string()),
        io::Error::from_raw_os_error,
    )
}

/// The system's reason for an error, as Node says it (libuv's words, capitalized), so a client
/// shows the same words from either box.
fn said(error: &io::Error) -> String {
    let words = files::libuv_words(error).map_or_else(
        || {
            error
                .to_string()
                .split(" (os error")
                .next()
                .unwrap_or("")
                .to_owned()
        },
        str::to_owned,
    );
    let words = words.split(',').next().unwrap_or("").trim();
    let mut letters = words.chars();
    match letters.next() {
        Some(first) => first.to_uppercase().chain(letters).collect(),
        None => "It couldn't be read".to_owned(),
    }
}

fn is_folder(at: &Path, entry: &DirEntry) -> bool {
    match entry.file_type() {
        Ok(kind) if kind.is_dir() => true,
        Ok(kind) if kind.is_symlink() => {
            fs::metadata(at.join(entry.file_name())).is_ok_and(|m| m.is_dir())
        }
        _ => false,
    }
}

#[derive(Serialize)]
struct Listed {
    name: String,
    path: PathBuf,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    repository: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FolderList {
    path: PathBuf,
    home: PathBuf,
    parent: Option<PathBuf>,
    folders: Vec<Listed>,
    #[serde(skip_serializing_if = "Option::is_none")]
    files: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    file_entries: Option<Vec<Listed>>,
}

/// `kuvo/folders?path=`: the folders in one, as a client shows them to choose one, ordered as Finder
/// orders names, hidden ones only with `hidden=1`; with `files=1`, its files too, as a Files panel
/// lists a folder, without version control's own folders and `.DS_Store`.
pub(crate) fn list(places: &Places, query: &Query) -> Result<FolderList, Refusal> {
    let at = places
        .asked_folder(query.get("path"))
        .ok_or_else(|| Refusal::new(StatusCode::BAD_REQUEST, NOT_A_FOLDER_PATH))?;
    let entries: Vec<DirEntry> = fs::read_dir(&at)
        .and_then(Iterator::collect)
        .map_err(|error| refusal(&at, &error))?;
    let hidden = query.get("hidden") == Some("1");
    let panel = query.get("files") == Some("1");
    let asks = places.asks_about(&at);
    let mut folders = Vec::new();
    let mut files = Vec::new();
    for entry in &entries {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !hidden && name.starts_with('.') {
            continue;
        }
        let version_control = VERSION_CONTROL.contains(&name.as_str());
        if is_folder(&at, entry) {
            if panel && version_control {
                continue;
            }
            let path = at.join(&name);
            let repository = !asks.contains(&name.as_str()) && path.join(".git").exists();
            folders.push(Listed {
                name,
                path,
                repository,
            });
        } else if panel && name != ".DS_Store" && !version_control {
            files.push(name);
        }
    }
    let order = FinderOrder::new();
    folders.sort_by(|a, b| order.compare(&a.name, &b.name));
    files.sort_by(|a, b| order.compare(a, b));
    let (files, file_entries) = if panel {
        let entries = files
            .iter()
            .map(|name| Listed {
                name: name.clone(),
                path: at.join(name),
                repository: false,
            })
            .collect();
        (Some(files), Some(entries))
    } else {
        (None, None)
    };
    Ok(FolderList {
        parent: at.parent().map(Path::to_owned),
        path: at,
        home: places.home.clone(),
        folders,
        files,
        file_entries,
    })
}

/// `POST kuvo/folders`: a new folder, in one that's there. `{"in", "name"}` (`folders.new`): one
/// called `name` in the folder `in`, as a folder chooser's New Folder makes it in the folder it
/// shows; a name with a separator in it, `.` or `..`, is refused. `{"path"}`: its full path, as a
/// folder panel's New Folder makes one. `~/` starts at the home folder.
pub(crate) fn make(places: &Places, body: &[u8]) -> Result<PathBuf, Refusal> {
    let body: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
    let text = |key: &str| body.get(key).and_then(|value| value.as_str());
    let folder = match text("name") {
        Some(name) => {
            let name = name.trim();
            if let Some(why) = refused_name(name) {
                return Err(Refusal::new(StatusCode::BAD_REQUEST, why));
            }
            let inside = text("in")
                .filter(|given| !given.trim().is_empty())
                .and_then(|given| places.asked_folder(Some(given)))
                .ok_or_else(|| Refusal::new(StatusCode::BAD_REQUEST, NOT_A_FOLDER_PATH))?;
            inside.join(name)
        }
        None => {
            let given = text("path").unwrap_or("").trim();
            let folder = given
                .strip_prefix("~/")
                .map_or_else(|| PathBuf::from(given), |inside| places.home.join(inside));
            if !folder.is_absolute() {
                return Err(Refusal::new(
                    StatusCode::BAD_REQUEST,
                    "Send the new folder's full path, or one that starts with ~/.",
                ));
            }
            folder
        }
    };
    let at = resolved(&folder);
    let parent = at.parent().unwrap_or(&at).display().to_string();
    // Platform: a Mac's disk usually ignores case, so "Trees" is taken by "trees" there.
    if at.exists() {
        let name = at
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        return Err(Refusal::new(
            StatusCode::CONFLICT,
            format!("There's already something called {name} there."),
        ));
    }
    match fs::create_dir(&at) {
        Ok(()) => Ok(at),
        // (Something there that `exists` doesn't see, as a link to nothing.)
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Err(Refusal::new(
            StatusCode::CONFLICT,
            format!(
                "There's already something called {} there.",
                at.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default()
            ),
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Err(Refusal::new(
            StatusCode::NOT_FOUND,
            format!("There's no folder {parent} here."),
        )),
        Err(_) => Err(Refusal::new(
            StatusCode::FORBIDDEN,
            format!("A folder can't be made in {parent} here."),
        )),
    }
}

/// Why a new folder can't be called `name` (trimmed), if it can't: it names one folder in the one
/// asked, never another place.
fn refused_name(name: &str) -> Option<String> {
    if name.is_empty() {
        return Some("Name the new folder.".to_owned());
    }
    if let Some(separator) = name.chars().find(|ch| std::path::is_separator(*ch)) {
        return Some(format!("A folder's name can't have {separator} in it."));
    }
    if name == "." || name == ".." {
        return Some(format!("{name} can't be a folder's name."));
    }
    None
}

/// Every file under a folder, by its path there.
#[derive(Serialize)]
pub(crate) struct FolderTree {
    pub(crate) path: PathBuf,
    pub(crate) files: Vec<String>,
    git: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) modified: Option<Vec<Option<u64>>>,
}

/// `kuvo/folders/tree?path=`: every file under a named folder, at most `limit`: git's list in a
/// repository (`git`), else (and where git lists nothing there) a walk that skips the heavy folders
/// and doesn't follow links; `dated=1`, when each last changed. Refused as `kuvo/folders` refuses.
pub(crate) async fn tree(
    places: &Places,
    query: &Query,
    limit: usize,
    cancel: &CancellationToken,
) -> Result<FolderTree, Refusal> {
    // (Named, never the home folder by default: a walk of all of it is never what's meant.)
    let named = query
        .get("path")
        .is_some_and(|path| !path.trim().is_empty());
    let at = named
        .then(|| places.asked_folder(query.get("path")))
        .flatten()
        .ok_or_else(|| Refusal::new(StatusCode::BAD_REQUEST, NOT_A_FOLDER_PATH))?;
    let _inside = places.enter(&at).await?;
    if let Err(error) = fs::read_dir(&at) {
        return Err(refusal(&at, &error));
    }
    let listed = tokio::select! {
        listed = git::names(&at, limit) => listed,
        () = cancel.cancelled() => return Err(Refusal::new(StatusCode::SERVICE_UNAVAILABLE, STOPPED)),
    };
    let dated = query.get("dated") == Some("1");
    let (files, git) = match listed {
        Some(listed) if !listed.names.is_empty() || !listed.complete => (listed.names, true),
        _ => {
            let asks = places.asks_about(&at);
            let at = at.clone();
            let cancel = cancel.clone();
            let walked = tokio::task::spawn_blocking(move || walk(&at, asks, limit, &cancel))
                .await
                .map_err(|error| {
                    Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, error.to_string())
                })?;
            (walked, false)
        }
    };
    if cancel.is_cancelled() {
        return Err(Refusal::new(StatusCode::SERVICE_UNAVAILABLE, STOPPED));
    }
    let modified = dated.then(|| {
        files
            .iter()
            .map(|name| changed_at(&at.join(name)))
            .collect()
    });
    Ok(FolderTree {
        path: at,
        files,
        git,
        modified,
    })
}

/// When a file last changed, in whole milliseconds since 1970.
fn changed_at(file: &Path) -> Option<u64> {
    let since = fs::metadata(file)
        .ok()?
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()?;
    Some((since.as_nanos() as f64 / 1e6).round() as u64)
}

fn walk(top: &Path, asks: &[&str], limit: usize, cancel: &CancellationToken) -> Vec<String> {
    fn inside(
        top: &Path,
        folder: &str,
        asks: &[&str],
        limit: usize,
        cancel: &CancellationToken,
        files: &mut Vec<String>,
    ) -> bool {
        let Ok(entries) = fs::read_dir(if folder.is_empty() {
            top.to_owned()
        } else {
            top.join(folder)
        }) else {
            return true;
        };
        for entry in entries.flatten() {
            if files.len() >= limit || cancel.is_cancelled() {
                return false;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if HEAVY.contains(&name.as_str())
                || (folder.is_empty() && asks.contains(&name.as_str()))
            {
                continue;
            }
            let path = if folder.is_empty() {
                name
            } else {
                format!("{folder}/{name}")
            };
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                if !inside(top, &path, asks, limit, cancel, files) {
                    return false;
                }
            } else {
                files.push(path);
            }
        }
        true
    }
    let mut files = Vec::new();
    inside(top, "", asks, limit, cancel, &mut files);
    files
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    /// What a refusal says: its status and its words.
    async fn said(refusal: Refusal) -> (u16, Value) {
        let status = refusal.status().as_u16();
        let body = refusal.reply().checked_body("POST", "kuvo/folders").await;
        (status, serde_json::from_slice(&body).unwrap())
    }

    fn names(places: &Places, path: &str) -> Vec<String> {
        let listed = list(places, &Query::of(&format!("kuvo/folders?path={path}"))).ok().unwrap();
        listed.folders.into_iter().map(|folder| folder.name).collect()
    }

    /// A folder chooser's New Folder (`{"in", "name"}`): the folder is made in the one shown, and
    /// is listed there next; a name that's taken, or one that would reach past the folder shown,
    /// is refused with why, and nothing is made.
    #[tokio::test]
    async fn a_named_folder_is_made_in_the_folder_shown_and_a_bad_or_taken_name_is_refused() {
        let home = tempfile::tempdir().unwrap();
        let home_path = home.path().canonicalize().unwrap();
        let places = Places {
            box_home: home_path.join(".kuvo-code"),
            home: home_path,
            platform: Platform::Linux,
            worktrees: None,
        };
        let shown = places.home.join("Projects");
        fs::create_dir(&shown).unwrap();
        let ask = |body: Value| make(&places, body.to_string().as_bytes());

        let made = ask(json!({ "in": shown, "name": " Trees " })).ok().unwrap();
        assert_eq!(made, shown.join("Trees"));
        assert!(made.is_dir());
        let notes = ask(json!({ "in": "~/Projects", "name": "Notes" })).ok().unwrap();
        assert_eq!(notes, shown.join("Notes"));
        assert_eq!(names(&places, "~/Projects"), ["Notes", "Trees"]);

        for (name, words) in [
            ("Trees", "There's already something called Trees there."),
            ("a/b", "A folder's name can't have / in it."),
            ("../Escaped", "A folder's name can't have / in it."),
            ("..", ".. can't be a folder's name."),
            (".", ". can't be a folder's name."),
            ("   ", "Name the new folder."),
        ] {
            let refusal = ask(json!({ "in": shown, "name": name })).err().unwrap();
            let status = if name == "Trees" { 409 } else { 400 };
            assert_eq!(said(refusal).await, (status, json!({ "message": words })), "{name:?}");
        }
        let refusal = ask(json!({ "name": "Loose" })).err().unwrap();
        assert_eq!(said(refusal).await.0, 400, "a name without the folder it goes in");
        assert_eq!(names(&places, "~/Projects"), ["Notes", "Trees"], "nothing else made");
        assert_eq!(names(&places, "~"), ["Projects"]);
    }
}
