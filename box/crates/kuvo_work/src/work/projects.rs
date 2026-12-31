//! A new project made on this box (PROTOCOL.md, "Work": `POST kuvo/projects/new`, and the
//! make_project tool): a folder in the projects folder you picked (or the one you named for it), a
//! new git repository there (or one cloned into it), added to the box's projects, marked with the
//! bot that made it. The box makes projects only there, and never deletes one.

use std::{
    path::{Path, PathBuf},
    process::{Output, Stdio},
    time::Duration,
};

use kuvo_os::files::same_folder;
use kuvo_services::git::{first_commit, safe};
use serde_json::{Map, Value, json};
use tokio::{process::Command, task::spawn_blocking};

use super::{WorkSettings, asks::project_place, settings::normalized};

/// Why one wasn't made: a status and its words. No projects folder picked yet (403, which needs
/// `projectsFolder`), a name or address that won't do (400), a folder that's there with files in it
/// already where one wasn't named, or one to clone into (409), git failing (502), or this computer
/// failing (500).
pub type Refused = (u16, String);

fn no<T>(status: u16, message: impl Into<String>) -> Result<T, Refused> {
    Err((status, message.into()))
}

fn failed(error: impl ToString) -> Refused {
    (500, error.to_string())
}

/// What a made project is: a new git repository, one cloned, a plain folder (as asked, or as
/// git isn't there), or a folder that was there with files in it, added as it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Git,
    Cloned,
    Plain,
    NoGit,
    Existing,
}

/// A project made: what's kept of it, and what it is.
pub struct Made {
    pub project: Map<String, Value>,
    pub kind: Kind,
}

fn text<'a>(given: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    let text = given.get(key)?.as_str()?.trim();
    (!text.is_empty()).then_some(text)
}

fn base(folder: &Path) -> String {
    let base = folder.file_name().unwrap_or_default();
    base.to_string_lossy().into_owned()
}

pub use kuvo_services::git::remote::cloneable;

/// A path as you'd write it: under your home folder with `~`.
pub fn shown_path(folder: &str, home: &Path) -> String {
    match folder.strip_prefix(home.to_string_lossy().as_ref()) {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => format!("~{rest}"),
        _ => folder.to_owned(),
    }
}

pub(super) fn is_empty_folder(folder: &Path) -> bool {
    let finders = |entry: std::io::Result<std::fs::DirEntry>| {
        entry.is_ok_and(|entry| entry.file_name() == ".DS_Store")
    };
    std::fs::read_dir(folder).is_ok_and(|mut entries| entries.all(finders))
}

/// The folder you named for a project (written with `~` or in full), as a full path, or why it
/// can't be one.
pub(super) fn named_place(given: Option<&str>, home: &Path) -> Result<PathBuf, Refused> {
    let given = given.map(str::trim).unwrap_or_default();
    let written = match given.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => {
            format!("{}{rest}", home.display())
        }
        _ => given.to_owned(),
    };
    if given.is_empty() {
        return no(400, "Give the folder as a full path.");
    }
    if !Path::new(&written).is_absolute() {
        let bare = given.strip_prefix("./");
        let bare = bare.or(given.strip_prefix('/')).unwrap_or(given);
        return no(
            400,
            format!("Give the folder as a full path, like ~/{bare}."),
        );
    }
    let folder = normalized(Path::new(&written));
    if folder.parent().is_none() || folder == home {
        let shown = shown_path(&folder.to_string_lossy(), home);
        return no(
            400,
            format!("{shown} can't be a project's folder: name one inside it."),
        );
    }
    Ok(folder)
}

/// Why a project can't be at `folder`, a full one: one not named for it (the name's own in the
/// projects folder: pick another), or one named to clone into; or that it isn't a folder. None
/// where it can be, an existing folder named for it included.
pub(super) fn taken(folder: &Path, named: bool, clones: bool, shown: &str) -> Option<String> {
    if folder.exists() && !folder.is_dir() {
        return Some(format!("{shown} is a file, not a folder."));
    }
    if !folder.exists() || is_empty_folder(folder) || (named && !clones) {
        return None;
    }
    let next = if named {
        "Leave out clone to add it as it is."
    } else {
        "Pick another name. To add it as it is, name the folder (folder)."
    };
    Some(format!(
        "There's a folder at {shown} already, with files in it. {next}"
    ))
}

/// A command run to its end, never asking anything, stopped after `limit`.
async fn run(mut command: Command, limit: u64) -> Result<Output, String> {
    command.stdin(Stdio::null()).kill_on_drop(true);
    let limit = Duration::from_secs(limit);
    let output = tokio::time::timeout(limit, command.output()).await;
    let output = output.map_err(|_| "git took too long".to_owned())?;
    output.map_err(|error| error.to_string())
}

/// Git in `folder` by the box itself (`gitLater`): its output without the last line's end, or none
/// where it failed. (Nothing else is trimmed: a path may begin or end with a space.)
pub(crate) async fn git(folder: &Path, args: &[&str], env: &[(&str, &str)]) -> Option<String> {
    let output = safe::run(folder, args, safe::Intent::Own, env, Duration::from_secs(60)).await.ok()?;
    let said = String::from_utf8_lossy(&output.stdout);
    output.status.success().then(|| said.trim_end_matches(['\r', '\n']).to_owned())
}

/// The Vault's SSH agent for one clone the person asked for, where this computer has no agent of
/// its own (a sandbox, say): a private socket that signs only with a key every bot may use as its
/// own (`Registration::Clone`), gone when the clone ends.
struct CloneAgent {
    home: PathBuf,
    name: String,
    socket: PathBuf,
    /// Whether it came in time.
    listens: bool,
}

impl CloneAgent {
    async fn start(home: &Path) -> Option<Self> {
        let process = kuvo_os::process::ProcessIdentity::read(std::process::id()).ok()??;
        let mut id = [0u8; 6];
        getrandom::fill(&mut id).ok()?;
        let registration = kuvo_store::vault_ssh::Registration::Clone { id: hex::encode(id), process };
        let name = registration.name().ok()?;
        let socket = kuvo_store::vault_ssh::register(home, &registration).ok()?;
        let listens = kuvo_store::vault_ssh::ready_within(home, &socket, Duration::from_secs(10)).await;
        Some(Self { home: home.to_owned(), name, socket, listens })
    }
}

impl Drop for CloneAgent {
    fn drop(&mut self) {
        kuvo_store::vault_ssh::retire(&self.home, &self.name);
    }
}

/// How git runs ssh for a clone, never asking anything: a host it hasn't met is added to Kuvo's own
/// list of known hosts (and the person's own list is read too), as Kuvo's other ssh does.
fn clone_ssh(home: &Path, _vault: bool) -> String {
    let ssh = "ssh";
    #[cfg(windows)]
    let ssh = if _vault && let Some(native) = kuvo_store::vault_ssh::native_ssh() {
        // Git passes sshCommand through its shell. Quote the system path there.
        let path = native.to_string_lossy().replace('\\', "/").replace('\'', "'\\''");
        format!("'{path}'")
    } else {
        ssh.to_owned()
    };
    let known = home.join("ssh/known_hosts");
    let plain = |text: &str| !text.contains(|ch: char| ch.is_whitespace() || "'\"\\$`".contains(ch));
    let known_text = known.to_string_lossy();
    if !plain(&known_text) || std::fs::create_dir_all(home.join("ssh")).is_err() {
        return format!("{ssh} -o BatchMode=yes");
    }
    format!(
        "{ssh} -o BatchMode=yes -o StrictHostKeyChecking=accept-new -o 'UserKnownHostsFile={known_text} ~/.ssh/known_hosts'"
    )
}

/// Why a clone didn't happen: a remote git failure (which may need a key) or a local filesystem
/// problem (which never waits for a key).
#[derive(Debug)]
pub(super) enum CloneFailure {
    Remote(String),
    Local(String),
}

/// A clone git refused for want of a way in (a key, a sign-in), not for anything else.
pub(super) fn refused_entry(why: &str) -> bool {
    let why = why.to_lowercase();
    ["permission denied", "publickey", "authentication failed", "could not read username", "terminal prompts disabled", "repository not found", "access denied", "host key verification failed"]
        .iter().any(|said| why.contains(said))
}

/// Git can continue with checkout advice after the actual write error.
/// Inspect its diagnostics before reducing them to a single public reason.
/// SSH access failures have no local filesystem operation or destination.
fn clone_error(stderr: &str, folder: &Path) -> CloneFailure {
    let destination = folder.to_string_lossy();
    for line in stderr.lines() {
        let lower = line.to_ascii_lowercase();
        if lower.starts_with("remote:") { continue; }
        let denied = ["permission denied", "access is denied", "access denied", "operation not permitted", "read-only file system"]
            .iter().any(|why| lower.contains(why));
        if denied && (line.contains(destination.as_ref())
            || ["create ", "write ", "mkdir ", "chmod ", "unlink ", "open ", "lock file ", "checkout "]
                .iter().any(|op| lower.contains(op)))
        {
            return CloneFailure::Local(format!("Git couldn’t write the project files here. Check the folder permissions. {line}"));
        }
    }
    // A remote refusal can precede both a generic fatal line and advice.
    let lines = stderr.trim().lines();
    let reason = lines.clone().find(|line| refused_entry(line))
        .or_else(|| lines.clone().find(|line| line.starts_with("fatal:")))
        .or_else(|| lines.last())
        .unwrap_or("git failed");
    CloneFailure::Remote(reason.to_owned())
}

/// Said instead of a refusal that came only because the Vault's keys weren't there to sign with:
/// the person has no key to add.
pub(super) const KEYS_LATE: &str = "Kuvo couldn’t use the SSH keys in the Vault just now. Try again in a moment.";

fn refused_without_keys(stderr: &str) -> bool {
    stderr.to_ascii_lowercase().contains("permission denied (publickey")
}

/// git clone, for as long as a big repository takes (ten minutes at most), never asking anything:
/// ssh too, unless you set how git runs it, signing with the Vault's keys where this computer has
/// no SSH agent of its own. Why not, if it failed.
async fn clone_into(address: &str, folder: &Path, home: &Path) -> Option<CloneFailure> {
    let into = folder.to_string_lossy();
    reach_remote(&["clone", "--quiet", "--", address, &into], None, folder, home).await
}

/// Clones `address` into `folder` (in the placement's staging area) and makes its first commit
/// only if it has none. The caller moves it into the project's place when it's ready.
pub(super) async fn clone_folder(address: &str, folder: &Path, home: &Path) -> Result<(), CloneFailure> {
    if let Some(parent) = folder.parent() {
        std::fs::create_dir_all(parent).map_err(|error| CloneFailure::Local(error.to_string()))?;
    }
    if let Some(why) = clone_into(address, folder, home).await {
        return Err(match why {
            CloneFailure::Remote(why) => CloneFailure::Remote(format!("Couldn't clone {address}: {why}")),
            local => local,
        });
    }
    first_commit(folder).await;
    Ok(())
}

/// git reaching a project's remote as the person asked (a clone, or a fetch in `cwd`), the same
/// way as [`clone_into`]: never asking anything, ssh signing with the Vault where there's no agent
/// here. `near` is the folder it's about. Why not, if it failed.
pub(super) async fn reach_remote(args: &[&str], cwd: Option<&Path>, near: &Path, home: &Path) -> Option<CloneFailure> {
    let set = |name| std::env::var_os(name).is_some_and(|value| !value.is_empty());
    // (Read where a folder is already: one that git makes for a project in a new folder has
    // no parent yet, and git can't run there.)
    let parent = near.ancestors().skip(usize::from(cwd.is_none())).find(|place| place.is_dir()).unwrap_or(near);
    let config = git(parent, &["config", "--get", "core.sshCommand"], &[]).await;
    let own_ssh = set("GIT_SSH_COMMAND") || set("GIT_SSH") || config.is_some();
    let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
    let at = cwd.map(Path::to_owned);
    let asked = spawn_blocking(move || safe::asked_args(&args, at.as_deref())).await;
    let Ok(Ok(args)) = asked else {
        return Some(CloneFailure::Local("Kuvo won’t run git there.".into()));
    };
    let mut command = kuvo_os::git::async_command();
    command.args(args).env("GIT_TERMINAL_PROMPT", "0").env("LC_ALL", "C");
    if let Some(cwd) = cwd {
        command.current_dir(cwd);
    }
    let agent = if set("SSH_AUTH_SOCK") { None } else { CloneAgent::start(home).await };
    if !own_ssh {
        command.env("GIT_SSH_COMMAND", clone_ssh(home, agent.is_some()));
    }
    if let Some(agent) = &agent {
        command.env("SSH_AUTH_SOCK", &agent.socket);
    }
    let output = match run(command, 600).await {
        Ok(output) if output.status.success() => return None,
        Ok(output) => output,
        Err(error) if error.contains("Permission denied") || error.contains("Access is denied") => {
            return Some(CloneFailure::Local(error));
        }
        Err(error) => return Some(CloneFailure::Remote(error)),
    };
    let said = String::from_utf8_lossy(&output.stderr);
    if agent.is_some_and(|agent| !agent.listens) && refused_without_keys(&said) {
        return Some(CloneFailure::Remote(KEYS_LATE.into()));
    }
    Some(clone_error(&said, near))
}

/// A new project called `given.name`, in the projects folder (or the folder named for it): what's
/// kept of it, or why not.
pub async fn make_project(
    given: &Map<String, Value>,
    made_by: Option<Value>,
    settings: &WorkSettings,
    box_home: &Path,
) -> Result<Made, Refused> {
    let home = settings.account();
    let Some(name) = text(given, "name") else {
        return no(400, "Say what it's called (name).");
    };
    let named = match given.get("folder") {
        None | Some(Value::Null) => None,
        Some(folder) => Some(named_place(folder.as_str(), home)?),
    };
    let root = settings.projects_folder()?;
    if named.is_none() && root.is_none() {
        return no(
            403,
            "There's no projects folder here yet: the user picks one.",
        );
    }
    let place = named
        .clone()
        .or_else(|| project_place(name, root.as_deref()));
    let Some(folder) = place else {
        return no(
            400,
            format!("{name} can't be a folder's name: use letters or numbers."),
        );
    };
    let clone = text(given, "clone");
    if let Some(clone) = clone.filter(|clone| !cloneable(clone)) {
        let why = "isn't a repository address git can clone: give an https or ssh one.";
        return no(400, format!("{clone} {why}"));
    }
    let directory = folder.to_string_lossy().into_owned();
    let shown = shown_path(&directory, home);
    let kept = kuvo_services::git::read_projects_for_edit(box_home).map_err(failed)?;
    let here = |each: &&Map<String, Value>| {
        each.get("directory").and_then(Value::as_str).is_some_and(|each| same_folder(Path::new(each), &folder))
            && each.get("removed").is_none()
    };
    if let Some(listed) = kept.iter().find(here) {
        let listed = listed.get("name").and_then(Value::as_str);
        let listed = listed.map_or_else(|| base(&folder), str::to_owned);
        return no(
            409,
            format!("There's a project at {shown} already: {listed}."),
        );
    }
    let there = folder.exists();
    if let Some(why) = taken(&folder, named.is_some(), clone.is_some(), &shown) {
        return no(409, why);
    }
    let kind = if there && !is_empty_folder(&folder) {
        // (A folder named for it, with files in it: added as it is, nothing made in it.)
        Kind::Existing
    } else if let Some(clone) = clone {
        // git makes the folder, and takes away what it made of one that failed. (An empty one there
        // goes first: git clones only into a folder it makes, and a Finder note isn't anything.)
        if there {
            let _ = std::fs::remove_file(folder.join(".DS_Store"));
            std::fs::remove_dir(&folder).map_err(failed)?;
        }
        if let Some(why) = clone_into(clone, &folder, box_home).await {
            if !there && is_empty_folder(&folder) {
                let _ = std::fs::remove_dir(&folder);
            }
            return match why {
                CloneFailure::Local(why) => no(500, why),
                CloneFailure::Remote(why) => no(502, format!("Couldn't clone {clone}: {why}")),
            };
        }
        Kind::Cloned
    } else {
        std::fs::create_dir_all(&folder).map_err(failed)?;
        let init = async |args: &[&str]| git(&folder, args, &[]).await.is_some();
        match given.get("git") {
            Some(Value::Bool(false)) => Kind::Plain,
            _ if init(&["init", "--quiet", "--initial-branch=main"]).await => Kind::Git,
            _ if init(&["init", "--quiet"]).await => Kind::Git,
            _ => Kind::NoGit,
        }
    };
    if matches!(kind, Kind::Git | Kind::Cloned) {
        first_commit(&folder).await;
    }
    let renamed = base(&folder) != name;
    let project = kuvo_services::git::change_projects(box_home, |projects| {
        let at = projects.iter().position(|each| {
            each.get("directory").and_then(Value::as_str).is_some_and(|each| same_folder(Path::new(each), &folder))
        });
        let before = at.map(|at| projects.remove(at));
        // (A new one's folders are a client's to set: until one does, those a Mac from before gives
        // its sessions stay theirs, `addedByBox`.)
        let mut project = before.clone().unwrap_or_default();
        // (One removed before keeps the spelling its sessions know.)
        project.entry("directory").or_insert_with(|| json!(directory));
        let folders = before
            .as_ref()
            .and_then(|before| before.get("folders").cloned());
        project.insert("folders".into(), folders.unwrap_or(json!([])));
        let new = before.is_none().then_some(("addedByBox", json!(true)));
        let named = renamed.then(|| ("name", json!(name)));
        let more = [new, named, made_by.map(|by| ("madeBy", by))];
        for (key, value) in more.into_iter().flatten() {
            project.insert(key.into(), value);
        }
        project.shift_remove("removed");
        projects.insert(0, project.clone());
        project
    });
    Ok(Made {
        project: project.map_err(failed)?,
        kind,
    })
}

/// What came of making a project, for the person, on the card they answered.
pub fn made_line(made: &Made, home: &Path, here: &str) -> String {
    let shown = shown_path(made.project["directory"].as_str().unwrap_or_default(), home);
    match made.kind {
        Kind::Existing => format!("Added from {shown} on {here}."),
        Kind::Cloned => format!("Cloned into {shown} on {here}."),
        Kind::NoGit => format!("Made at {shown} on {here}, without git: it isn't installed there."),
        Kind::Git | Kind::Plain => format!("Made at {shown} on {here}."),
    }
}

/// What a made project is, in the words its maker reads.
pub fn made_words(made: &Made, home: &Path, here: &str) -> String {
    let directory = made.project["directory"].as_str().unwrap_or_default();
    let name = made.project.get("name").and_then(Value::as_str);
    let name = kuvo_store::projects::project_name(name, directory).unwrap_or(directory);
    let shown = shown_path(directory, home);
    let next = format!("start sessions in it with start_session (project: \"{name}\")");
    let what = match made.kind {
        Kind::Git => "a new git repository".to_owned(),
        Kind::Cloned => "cloned into it".to_owned(),
        Kind::Plain => "a plain folder".to_owned(),
        Kind::NoGit => format!("a plain folder (git isn't on {here})"),
        Kind::Existing => {
            return format!(
                "Added {name}, the folder at {shown} as it is, on {here}. It's in the sidebar; {next}."
            );
        }
    };
    format!("Made {name} at {shown}, {what}, on {here}. It's in the sidebar; {next}.")
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::shown_path;

    #[tokio::test]
    async fn a_new_repository_starts_with_an_empty_commit_and_nothing_left_over() {
        let folder = tempfile::tempdir().unwrap();
        let folder = folder.path();
        assert!(
            super::git(folder, &["init", "--quiet"], &[])
                .await
                .is_some()
        );
        assert!(super::first_commit(folder).await);
        let log = super::git(folder, &["log", "--format=%s"], &[]).await;
        assert_eq!(log.as_deref(), Some("Initial commit"));
        let status = super::git(folder, &["status", "--porcelain"], &[]).await;
        assert_eq!(status.as_deref(), Some(""));
        assert!(
            super::first_commit(folder).await,
            "one with a commit has one"
        );
    }

    #[test]
    fn a_refused_clone_waits_for_a_key_even_with_gits_trailing_advice() {
        use super::{CloneFailure, clone_error, refused_entry};
        let said = "git@github.com: Permission denied (publickey).\nfatal: Could not read from remote repository.\n\nPlease make sure you have the correct access rights\nand the repository exists.\n";
        let folder = Path::new("projects/website");
        let CloneFailure::Remote(why) = clone_error(said, folder) else { panic!() };
        assert!(refused_entry(&why), "{why}");
        assert!(matches!(clone_error("fatal: cannot clone\nmore advice", folder),
            CloneFailure::Remote(why) if why == "fatal: cannot clone"));
        let local = format!("{said}error: unable to create file page: Permission denied");
        assert!(matches!(clone_error(&local, folder), CloneFailure::Local(_)));
    }

    #[test]
    fn a_way_in_refused_without_the_vaults_keys_is_told_from_other_failures() {
        let refused = "git@github.com: Permission denied (publickey).\nfatal: Could not read from remote repository.";
        assert!(super::refused_without_keys(refused));
        for said in ["ssh: Could not resolve hostname github.com", "error: unable to create file a: Permission denied"] {
            assert!(!super::refused_without_keys(said), "{said}");
        }
    }

    #[test]
    fn a_path_under_your_home_is_shown_with_a_tilde() {
        let home = Path::new("/home/ada");
        assert_eq!(shown_path("/home/ada/Projects/x", home), "~/Projects/x");
        assert_eq!(shown_path("/home/ada", home), "~");
        assert_eq!(shown_path("/home/adam/x", home), "/home/adam/x");
    }
}
