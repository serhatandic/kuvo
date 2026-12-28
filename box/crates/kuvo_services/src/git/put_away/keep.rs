//! Keeping what's in a worktree before it goes.

use super::{BY_KUVO, Git, State, Stays, Survey, on_own_thread, survey::{Kind, from_git, mode}};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
    time::SystemTime,
};

/// The most that's kept of what Git doesn't have: also what it's given then, as new files. A worktree with more stays.
const MOST_KEPT: u64 = 100 * 1024 * 1024;

const NOTE: &str = "kept.json";
pub(in crate::git) const FILES: &str = "files";
pub(super) const LOG: &str = "HEAD.log";
/// Where what was kept is checked out once, to compare.
const REHEARSAL: &str = "check";

/// What was kept of a worktree.
#[derive(Clone, Debug)]
pub(crate) struct Kept {
    /// The commit with everything Git holds of it.
    pub(crate) commit: String,
    pub(crate) bytes: u64,
}

/// `kept.json`: how what's beside it goes back.
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Note {
    pub(super) format_version: u32,
    root: PathBuf,
    project: PathBuf,
    /// The permissions that a file or folder made again wouldn't get by itself.
    #[serde(default)]
    pub(super) modes: BTreeMap<String, u32>,
    /// What isn't there when it comes back: installed packages and build output.
    #[serde(default)]
    pub(super) left_out: Vec<String>,
}

impl Note {
    pub(super) fn read(folder: &Path) -> io::Result<Self> {
        let note: Self = serde_json::from_slice(&fs::read(folder.join(NOTE))?).map_err(io::Error::other)?;
        if note.format_version != 1 {
            return Err(io::Error::other("It was put away by a newer Kuvo."));
        }
        Ok(note)
    }
}

/// A place in a worktree as the note names it, whatever its bytes are.
fn name(place: &Path) -> String {
    #[cfg(unix)]
    let bytes = std::os::unix::ffi::OsStrExt::as_bytes(place.as_os_str());
    #[cfg(not(unix))]
    let text = place.to_string_lossy().replace('\\', "/");
    #[cfg(not(unix))]
    let bytes = text.as_bytes();
    const PLAIN: percent_encoding::AsciiSet =
        percent_encoding::CONTROLS.add(b'%').add(b'\\');
    percent_encoding::percent_encode(bytes, &PLAIN).to_string()
}

pub(super) fn place(name: &str) -> PathBuf {
    from_git(&percent_encoding::percent_decode_str(name).collect::<Vec<_>>())
}

/// Where what Git doesn't hold of the worktree put away as `id` is kept.
pub(crate) fn folder(home: &Path, id: &str) -> PathBuf {
    home.join("box/put-away").join(id)
}

/// Keeps all of the worktree of `project` at `root`: its commit is in Kuvo's private store, and
/// the rest is in [`folder`]. Nothing of it stays behind
/// where it can't be kept.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn keep(
    git: Git,
    home: &Path,
    project: &Path,
    root: &Path,
    id: &str,
    state: &State,
    survey: Option<&Survey>,
) -> Result<Kept, Stays> {
    let to = folder(home, id);
    let kept = async {
        kuvo_store::files::create_private_dirs(&to).map_err(|error| Stays::failed(&to, &error))?;
        if let Some(survey) = survey { fits(git, root, &to, survey).await?; }
        let store = super::Store::new(home, project, id);
        let (objects, project_objects) = store.begin(git).await.map_err(|error| not_kept(&error))?;
        let env = [("GIT_OBJECT_DIRECTORY", objects.as_str()), ("GIT_ALTERNATE_OBJECT_DIRECTORIES", project_objects.as_str())];
        let at = if survey.is_some() { root } else { project };
        let mut kept = commit(git, at, &to, state, &env, survey.is_some()).await?;
        rest(git, project, root, &to, state, survey, &env).await?;
        store.pin(git, &kept.commit, None).await.map_err(|error| not_kept(&error))?;
        let allocated = store.allocated(git).await.and_then(|bytes| Ok(bytes.saturating_add(super::allocated(&to)?)));
        kept.bytes = allocated.map_err(|error| Stays::failed(&to, &error))?;
        Ok(kept)
    }
    .await;
    if kept.is_err() {
        let _ = fs::remove_dir_all(&to);
    }
    kept
}

/// Refused where Git doesn't have more of it than is kept, or there's no room to keep and compare it:
/// before anything of it is written, as it can go because the disk is almost full.
async fn fits(git: Git, root: &Path, to: &Path, survey: &Survey) -> Result<(), Stays> {
    let listed = async |args: &[&str]| -> Result<BTreeSet<PathBuf>, Stays> {
        let listed = git.own(root, args).await.map_err(|error| not_kept(&error))?;
        Ok(listed.split(|byte| *byte == 0).filter(|name| !name.is_empty()).map(from_git).collect())
    };
    let (known, modified) = (listed(&["ls-files", "-z"]).await?, listed(&["ls-files", "--modified", "-z"]).await?);
    let untracked = listed(&["ls-files", "--others", "--exclude-standard", "-z"]).await?;
    let mut sizes = BTreeMap::new();
    let mut draft = 0u64;
    for (place, entry) in &survey.entries {
        if !known.contains(place) || modified.contains(place) {
            add(&mut sizes, place, entry.size);
            if untracked.contains(place) || modified.contains(place) {
                draft = draft.saturating_add(entry.size);
            }
        }
    }
    within_most(&sizes)?;
    // The rehearsal is gone before we copy verbatim files. Ignored files
    // never go through Git. The final pack has a separate check which also
    // charges for staged versions and commits absent from the checkout.
    let index = git.text(root, &["rev-parse", "--git-path", "index"]).await.map_err(|e| not_kept(&e))?;
    let index = fs::metadata(root.join(index)).map_err(|e| Stays::failed(Path::new("index"), &e))?.len();
    let needed = draft
        .saturating_add(survey.entries.values().map(|entry| entry.size).sum::<u64>())
        .saturating_add(index.saturating_mul(2));
    match kuvo_os::platform::available_space(to) {
        Ok(free) if free < needed => Err(Stays::no_room()),
        _ => Ok(()),
    }
}

/// Counts `size` for what's at the top of the worktree there.
fn add<'a>(sizes: &mut BTreeMap<&'a Path, u64>, place: &'a Path, size: u64) {
    let top = place.iter().next().map_or(place, Path::new);
    *sizes.entry(top).or_default() += size;
}

fn within_most(sizes: &BTreeMap<&Path, u64>) -> Result<(), Stays> {
    if sizes.values().sum::<u64>() <= MOST_KEPT {
        return Ok(());
    }
    let (top, size) = sizes.iter().max_by_key(|(_, size)| **size).expect("something is too large");
    Err(Stays::until_changed(format!(
        "“{}” holds {} that Git doesn’t keep, and Kuvo keeps at most {}.",
        top.display(),
        megabytes(*size),
        megabytes(MOST_KEPT)
    )))
}

/// Lets go of what was kept in [`folder`].
pub(crate) fn forget(home: &Path, id: &str) -> io::Result<()> {
    if id.is_empty() || !id.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    match fs::remove_dir_all(folder(home, id)) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

fn not_kept(error: &str) -> Stays {
    if error.contains("No space left") || error.contains("not enough space") || error.contains("quota exceeded") {
        Stays::no_room()
    } else {
        Stays::until_changed("Git couldn’t keep its changes.")
    }
}

/// Everything Git holds of it as one commit: its tree is what's in the folder, its first parent
/// the commit the worktree is on, its second what was staged. Then come the commits only the
/// worktree's own history still names (made on no branch, or undone).
async fn commit(git: Git, root: &Path, to: &Path, state: &State, objects: &[(&str, &str)], checkout: bool) -> Result<Kept, Stays> {
    let failed = |error: String| not_kept(&error);
    // (An index of its own, begun as the worktree's: what didn't change isn't read again.)
    let index = to.join("index");
    if checkout || state.index.is_some() {
        fs::copy(state.gitdir.join("index"), &index).map_err(|error| Stays::failed(Path::new("index"), &error))?;
    }
    let index = index.to_str().ok_or_else(|| Stays::until_changed("Kuvo’s folder has a name Git can’t use."))?;
    let env = [objects, &[("GIT_INDEX_FILE", index)]].concat();
    if !checkout && state.index.is_none() {
        git.write(root, &["read-tree", &state.head], &env).await.map_err(failed)?;
    }
    let staged = git.write(root, &["write-tree"], &env).await.map_err(failed)?;
    // With no folder the surviving index is the newest version we have.
    let all = if checkout {
        git.files(root, &["add", "--all"], &env).await.map_err(failed)?;
        git.write(root, &["write-tree"], &env).await.map_err(failed)?
    } else {
        staged.clone()
    };
    let env = &[objects, &BY_KUVO].concat();
    let staged = git
        .write(root, &["commit-tree", &staged, "-p", &state.head, "-m", "What was staged in a worktree Kuvo put away"], env)
        .await
        .map_err(failed)?;
    let mut parents = vec![state.head.clone(), staged];
    let history = unnamed(git, root, state).await?;
    // Keep HEAD and the index as the first two parents. Link longer sets of
    // otherwise unnamed commits in groups that also fit Windows' command line.
    let mut chain = None;
    let history_tree = format!("{}^{{tree}}", state.head);
    for group in history.rchunks(BATCH) {
        let mut args = vec!["commit-tree", &history_tree];
        for parent in group.iter().chain(chain.iter()) {
            args.extend(["-p", parent.as_str()]);
        }
        args.extend(["-m", "Worktree history"]);
        chain = Some(git.write(root, &args, env).await.map_err(failed)?);
    }
    parents.extend(chain);
    let mut args = vec!["commit-tree", &all];
    for parent in &parents {
        args.extend(["-p", parent]);
    }
    args.extend(["-m", "A worktree Kuvo put away"]);
    let commit = git.write(root, &args, env).await.map_err(failed)?;
    Ok(Kept { commit, bytes: 0 })
}

const BATCH: usize = 200;

/// Both ends of every entry count. A non-UTF-8 author or message is immaterial.
pub(crate) async fn unnamed(git: Git, root: &Path, state: &State) -> Result<Vec<String>, Stays> {
    // Older Git echoes an unknown option. Newer Git may keep reflogs in
    // reftable instead of a file we can copy back verbatim.
    match git.text(root, &["rev-parse", "--show-ref-format"]).await.as_deref() {
        Ok("files" | "--show-ref-format") => {}
        _ => return Err(Stays::until_changed("Git can’t keep this worktree’s history as a file.")),
    }
    let log = match fs::read(state.gitdir.join("logs/HEAD")) {
        Ok(log) => log,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(Stays::failed(Path::new("logs/HEAD"), &error)),
    };
    let mut named = BTreeSet::new();
    let ids: Vec<_> = log.split(|byte| *byte == b'\n')
        .flat_map(|line| line.split(|byte| *byte == b' ').take(2))
        .filter_map(|id| std::str::from_utf8(id).ok())
        .filter(|id| id.len() == state.head.len() && id.bytes().all(|byte| byte.is_ascii_hexdigit()) && !id.bytes().all(|byte| byte == b'0'))
        .filter(|id| **id != state.head && named.insert(*id))
        .collect();
    let mut history = Vec::new();
    for group in ids.chunks(BATCH) {
        let mut args = vec!["rev-list", "--no-walk", "--ignore-missing"];
        args.extend_from_slice(group);
        // --all includes other detached checkouts. They can go away too.
        args.extend(["--not", "--branches", "--tags", "--remotes", &state.head]);
        let only = git.text(root, &args).await.map_err(|error| not_kept(&error))?;
        history.extend(only.lines().map(str::to_owned));
    }
    Ok(history)
}

/// Checks out what was committed and compares it with the worktree: whatever isn't there, or isn't
/// the same, is copied as it is.
async fn rest(git: Git, project: &Path, root: &Path, to: &Path, state: &State, survey: Option<&Survey>, objects: &[(&str, &str)]) -> Result<(), Stays> {
    let check = to.join(REHEARSAL);
    fs::create_dir(&check).map_err(|error| Stays::failed(&check, &error))?;
    let (index, prefix) = (to.join("index"), format!("{}/", check.display()));
    let env = [objects, &[("GIT_INDEX_FILE", index.to_str().unwrap_or_default())]].concat();
    if survey.is_some() {
        git.files(root, &["checkout-index", "--all", &format!("--prefix={prefix}")], &env)
            .await
            .map_err(|error| not_kept(&error))?;
    }
    let work = Rest {
        root: root.to_owned(),
        to: to.to_owned(),
        check,
        log: state.gitdir.join("logs/HEAD"),
        note: Note {
            format_version: 1,
            root: root.to_owned(),
            project: project.to_owned(),
            modes: BTreeMap::new(),
            left_out: survey.into_iter().flat_map(|survey| &survey.left_out).map(|place| name(place)).collect(),
        },
    };
    let entries = survey.map(|survey| survey.entries.clone()).unwrap_or_default();
    on_own_thread(git.low, move || work.copy(&entries))
        .await
        .map_err(|_| Stays::for_now("Kuvo couldn’t copy its files just now."))?
}

struct Rest {
    root: PathBuf,
    to: PathBuf,
    check: PathBuf,
    log: PathBuf,
    note: Note,
}

impl Rest {
    fn copy(mut self, entries: &BTreeMap<PathBuf, super::survey::Entry>) -> Result<(), Stays> {
        let changed = || Stays::for_now("It changed while it was being put away.");
        // What came meanwhile is in the commit, and not in what was looked at.
        let mut folders = vec![PathBuf::new()];
        while let Some(at) = folders.pop() {
            for entry in fs::read_dir(self.check.join(&at)).map_err(|error| Stays::failed(&at, &error))? {
                let entry = entry.map_err(|error| Stays::failed(&at, &error))?;
                let place = at.join(entry.file_name());
                if fs::symlink_metadata(self.root.join(&place)).is_err() {
                    return Err(changed());
                }
                if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                    folders.push(place);
                }
            }
        }
        let mut copies = Vec::new();
        let mut sizes = BTreeMap::<&Path, u64>::new();
        for (place, entry) in entries {
            let same = self.same(place, entry).map_err(|error| Stays::failed(place, &error))?;
            if !same && entry.kind != Kind::Other {
                copies.push((place, entry));
                add(&mut sizes, place, entry.size);
            }
        }
        within_most(&sizes)?;
        let failed = |error: io::Error| Stays::failed(Path::new(NOTE), &error);
        fs::remove_dir_all(&self.check).map_err(failed)?;
        fs::remove_file(self.to.join("index")).map_err(failed)?;
        if kuvo_os::platform::available_space(&self.to).is_ok_and(|free| free < sizes.values().sum::<u64>()) {
            return Err(Stays::no_room());
        }
        let files = self.to.join(FILES);
        fs::create_dir(&files).map_err(|error| Stays::failed(&files, &error))?;
        for (place, entry) in copies {
            copy(&self.root.join(place), &files.join(place), entry.kind).map_err(|error| Stays::failed(place, &error))?;
            self.note.modes.insert(name(place), entry.mode);
        }
        match fs::copy(&self.log, self.to.join(LOG)) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(Stays::failed(Path::new("logs/HEAD"), &error)),
            _ => {}
        }
        let note = serde_json::to_vec_pretty(&self.note).map_err(|error| failed(error.into()))?;
        kuvo_store::files::write_secret(&self.to.join(NOTE), &note).map_err(failed)?;
        let through = self.to.ancestors().nth(2).expect("in Kuvo’s folder");
        kuvo_store::files::sync_tree(&self.to, through).map_err(failed)
    }

    /// Whether it was checked out as it is. A difference only in its permissions is noted.
    fn same(&mut self, place: &Path, entry: &super::survey::Entry) -> io::Result<bool> {
        let (here, there) = (self.root.join(place), self.check.join(place));
        let info = match fs::symlink_metadata(&there) {
            Ok(info) => info,
            Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => return Ok(false),
            Err(error) => return Err(error),
        };
        let same = match entry.kind {
            Kind::Folder => info.is_dir(),
            Kind::Link => info.file_type().is_symlink() && fs::read_link(&here)? == fs::read_link(&there)?,
            Kind::File => info.is_file() && info.len() == entry.size && same_bytes(&here, &there)?,
            Kind::Other => true,
        };
        if same && entry.kind != Kind::Link && mode(&info) != entry.mode {
            self.note.modes.insert(name(place), entry.mode);
        }
        Ok(same)
    }
}

fn megabytes(bytes: u64) -> String {
    format!("{} MB", bytes.div_ceil(1024 * 1024))
}

fn same_bytes(one: &Path, other: &Path) -> io::Result<bool> {
    let (mut one, mut other) = (kuvo_os::files::open_plain(one)?, kuvo_os::files::open_plain(other)?);
    let (mut a, mut b) = (vec![0; 64 * 1024], vec![0; 64 * 1024]);
    loop {
        let read = one.read(&mut a)?;
        if read == 0 {
            return Ok(other.read(&mut b)? == 0);
        }
        if let Err(error) = other.read_exact(&mut b[..read]) {
            return if error.kind() == io::ErrorKind::UnexpectedEof { Ok(false) } else { Err(error) };
        }
        if a[..read] != b[..read] {
            return Ok(false);
        }
    }
}

/// Copies one thing with the time it was last changed. A folder is only made: what's in it is
/// copied by itself. (Its permissions are the note's: a copy has to stay one Kuvo can read.)
pub(super) fn copy(from: &Path, to: &Path, kind: Kind) -> io::Result<()> {
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent)?;
    }
    match kind {
        Kind::Folder => fs::create_dir_all(to),
        Kind::Link => {
            let _ = fs::remove_file(to);
            kuvo_os::files::copy_link(from, to, &fs::symlink_metadata(from)?)
        }
        Kind::File => {
            let info = fs::symlink_metadata(from)?;
            let _ = fs::remove_file(to);
            fs::copy(from, to)?;
            writable(to)?;
            File::options().write(true).open(to)?.set_modified(info.modified().unwrap_or(SystemTime::now()))
        }
        Kind::Other => Ok(()),
    }
}

/// The user can read and write it.
pub(super) fn writable(path: &Path) -> io::Result<()> {
    let mut permissions = fs::symlink_metadata(path)?.permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        permissions.set_mode(permissions.mode() | if fs::symlink_metadata(path)?.is_dir() { 0o700 } else { 0o600 });
    }
    #[cfg(not(unix))]
    #[allow(clippy::permissions_set_readonly_false, reason = "only Windows' read-only mark")]
    permissions.set_readonly(false);
    fs::set_permissions(path, permissions)
}
