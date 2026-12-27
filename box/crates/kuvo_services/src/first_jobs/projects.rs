//! The projects the cards are about: where this computer's agents worked lately (Kuvo's own
//! conversations, Claude Code's and Codex's own history) and the git repositories where people keep
//! them, each once, the latest first. A folder the system asks you about first is never looked
//! into, not even to see what's there: a link that leads into one is found out part by part.

use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
    ffi::{OsStr, OsString},
    fs::{self, DirEntry},
    io::{BufRead, BufReader, Read},
    path::{Component, Path, PathBuf},
    time::{Instant, UNIX_EPOCH},
};

use kuvo_agents::accounts::AgentKind;
use kuvo_os::{
    files::open_plain,
    platform::{Environment, Platform, env_value},
};
use serde_json::Value;

use crate::files::{real, resolved};

/// The folders in the home folder people keep repositories in, each looked in one level deep.
const KEPT_IN: [&str; 12] =
    ["Projects", "projects", "Developer", "Code", "code", "src", "dev", "repos", "git", "GitHub", "workspace", "Sites"];
/// How many entries of each are read at most, and of an agent's history's folders.
const MOST_READ: usize = 500;
const MOST_LISTED: usize = 10_000;
/// How many of the folders Kuvo worked in, of Claude Code's projects and of Codex's sessions are
/// read, the latest first.
const KUVO_FOLDERS: usize = 200;
const CLAUDE_PROJECTS: usize = 40;
const CODEX_SESSIONS: usize = 80;
/// How many of a project's own sessions are looked at.
pub(super) const ITS_SESSIONS: usize = 5;
/// The most of a session that's read, from its start, and of a file git keeps a name in.
const MOST_OF_A_SESSION: u64 = 256 * 1024;
const MOST_OF_A_NAME: u64 = 4096;
/// How many links one path is followed through.
const MOST_LINKS: usize = 40;

/// This computer, as far as the projects on it go.
#[derive(Clone)]
pub(super) struct Computer {
    pub home: PathBuf,
    /// This box's own folder: nothing in it is a project of yours.
    pub box_home: PathBuf,
    pub platform: Platform,
    /// The folders for temporary files.
    pub temporary: Vec<PathBuf>,
    /// Where Claude Code (`projects`) and Codex (`sessions`) keep what you did with them yourself.
    pub claude: Vec<PathBuf>,
    pub codex: Vec<PathBuf>,
}

impl Computer {
    /// The one this box runs on.
    pub fn here(home: &Path, box_home: &Path, env: &Environment) -> Self {
        let platform = Platform::current();
        // (Several, with commas between them, as the usage history reads them.)
        let set = |name: &str| -> Vec<PathBuf> {
            let folders = env_value(platform, env, name).and_then(OsStr::to_str).unwrap_or_default();
            let named = folders.split(',').map(str::trim).filter(|folder| !folder.is_empty());
            named.map(|folder| folder.strip_prefix("~/").map_or_else(|| folder.into(), |inside| home.join(inside))).collect()
        };
        let mut claude = set("CLAUDE_CONFIG_DIR");
        if claude.is_empty() {
            let config = set("XDG_CONFIG_HOME").into_iter().next().unwrap_or_else(|| home.join(".config"));
            claude = vec![config.join("claude"), home.join(".claude")];
        }
        let mut codex = set("CODEX_HOME");
        if codex.is_empty() {
            codex.push(home.join(".codex"));
        }
        let mut temporary = vec![std::env::temp_dir()];
        if cfg!(unix) {
            temporary.extend(["/tmp", "/var/tmp", "/var/folders"].map(PathBuf::from));
        }
        Self {
            home: home.to_owned(),
            box_home: box_home.to_owned(),
            platform,
            temporary,
            claude: claude.into_iter().map(|folder| if folder.ends_with("projects") { folder } else { folder.join("projects") }).collect(),
            codex: codex.iter().map(|folder| folder.join("sessions")).collect(),
        }
    }
}

/// A folder one of Kuvo's own conversations worked in: when it last changed (ms), and the agent.
pub(super) struct Worked {
    pub folder: PathBuf,
    pub when: u64,
    pub agent: Option<AgentKind>,
}

/// One of an agent's own sessions: its file, and when it last changed (ms).
#[derive(Clone)]
pub(super) struct Session {
    pub agent: AgentKind,
    pub file: PathBuf,
    pub at: u64,
}

/// A project on this computer.
#[derive(Clone)]
pub(super) struct Project {
    pub folder: PathBuf,
    /// Its repository's own folder. None where the system asks about the project's folder first:
    /// nothing in it is looked at, and only its agents' histories tell of it.
    pub git: Option<PathBuf>,
    /// When something was last done there (ms), and by which agent, where one did it.
    pub when: u64,
    pub agent: Option<AgentKind>,
    /// Its agents' own sessions, where only those do.
    pub sessions: Vec<Session>,
}

/// Where a path leads.
enum Place {
    Open(PathBuf),
    /// Into a folder the system asks you about first, the rest of it as written.
    Guarded(PathBuf),
}

/// Where the projects are looked for.
pub(super) struct Sources {
    computer: Computer,
    /// When looking for them ends, with those found by then.
    until: Instant,
    /// The home folder as given, and as the system names it.
    homes: [PathBuf; 2],
    /// The folders the system asks you about first, in small letters: a Mac's disk doesn't tell
    /// `~/documents` from `~/Documents`.
    guarded: Vec<PathBuf>,
    /// This box's own folder and the temporary ones, both ways too.
    own: [PathBuf; 2],
    temporary: Vec<PathBuf>,
}

impl Sources {
    pub fn of(computer: Computer, until: Instant) -> Self {
        let both = |folder: &Path| [folder.to_owned(), real(folder).unwrap_or_else(|| resolved(folder))];
        let homes = both(&computer.home);
        let mut guarded = Vec::new();
        for name in computer.platform.prompted_folders() {
            guarded.extend(homes.iter().map(|home| small_letters(&home.join(name))));
        }
        if computer.platform == Platform::Mac {
            guarded.push("/volumes".into());
        }
        // (A home folder made in a temporary one, as tests have, is a home folder.)
        let temporary = computer.temporary.iter().flat_map(|folder| both(folder)).filter(|folder| !homes.iter().any(|home| home.starts_with(folder)));
        Self { own: both(&computer.box_home), temporary: temporary.collect(), homes, guarded, until, computer }
    }

    fn in_time(&self) -> bool {
        Instant::now() < self.until
    }

    /// A folder as you'd write it, `~/…` in your home folder on every system.
    pub fn shown(&self, folder: &Path) -> String {
        match self.homes.iter().find_map(|home| folder.strip_prefix(home).ok()) {
            Some(inside) => inside.iter().fold("~".to_owned(), |shown, part| format!("{shown}/{}", part.to_string_lossy())),
            None => folder.display().to_string(),
        }
    }

    /// Where Kuvo's own conversations worked.
    pub fn kuvo(&self, worked: Vec<Worked>) -> Vec<Project> {
        let mut latest: HashMap<PathBuf, (bool, u64, Option<AgentKind>)> = HashMap::new();
        for Worked { folder, when, agent } in worked {
            let known = latest.entry(folder).or_insert((false, 0, None));
            if (agent.is_some(), when) > (known.0, known.1) {
                *known = (agent.is_some(), when, agent);
            }
        }
        let mut latest: Vec<_> = latest.into_iter().map(|(folder, (_, when, agent))| (folder, when, agent)).collect();
        latest.sort_by_key(|(_, when, _)| Reverse(*when));
        let latest = latest.into_iter().take(KUVO_FOLDERS).take_while(|_| self.in_time());
        latest.filter_map(|(folder, when, agent)| self.project(&folder, when, agent, Vec::new())).collect()
    }

    /// Where you ran Claude Code yourself: a folder of sessions for each folder it ran in.
    pub fn claude(&self) -> Vec<Project> {
        let roots = self.histories(&self.computer.claude);
        let mut folders: Vec<_> = roots.flat_map(|root| latest(&root, |entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))).collect();
        folders.sort_by_key(|(_, changed)| Reverse(*changed));
        let folders = folders.into_iter().take(CLAUDE_PROJECTS).take_while(|_| self.in_time());
        folders.filter_map(|(folder, _)| self.claude_ran(&folder)).collect()
    }

    /// The project one of its folders is about, as the lines of the sessions in it say.
    fn claude_ran(&self, folder: &Path) -> Option<Project> {
        // (A subagent's own file beside them isn't a session you had.)
        let mut sessions = latest(folder, |entry| {
            let name = entry.file_name();
            is_session(Path::new(&name)) && !name.to_string_lossy().starts_with("agent-")
        });
        sessions.truncate(ITS_SESSIONS);
        let when = sessions.first()?.1;
        let place = |line: Value| line["cwd"].as_str().filter(|place| !place.is_empty()).map(PathBuf::from);
        let ran_in = sessions.iter().find_map(|(file, _)| lines(file).find_map(place))?;
        let sessions = sessions.into_iter().map(|(file, at)| Session { agent: AgentKind::Claude, file, at }).collect();
        self.project(&ran_in, when, Some(AgentKind::Claude), sessions)
    }

    /// Where you ran Codex yourself: its sessions by day, the first line of each saying where.
    pub fn codex(&self) -> Vec<Project> {
        let sessions = self.histories(&self.computer.codex).flat_map(|root| {
            let days = last_named(&root).flat_map(|year| last_named(&year)).flat_map(|month| last_named(&month));
            days.flat_map(|day| last_named(&day)).filter(|file| is_session(file)).take(CODEX_SESSIONS)
        });
        let ran = |file: PathBuf| {
            let at = changed(&file)?;
            let first = lines(&file).next().filter(|line| line["type"] == "session_meta")?;
            let ran_in = PathBuf::from(first["payload"]["cwd"].as_str()?);
            self.project(&ran_in, at, Some(AgentKind::Codex), vec![Session { agent: AgentKind::Codex, file, at }])
        };
        sessions.take_while(|_| self.in_time()).filter_map(ran).collect()
    }

    /// The repositories where people keep them, whoever worked there.
    pub fn repositories(&self) -> Vec<Project> {
        let home = &self.computer.home;
        let mut places: Vec<PathBuf> = KEPT_IN.iter().map(|name| home.join(name)).collect();
        if self.computer.platform == Platform::Windows {
            places.push(home.join("source").join("repos"));
        }
        // (`Projects` and `projects` are one folder on a disk that tells no case apart.)
        let mut read = HashSet::new();
        let places = places.iter().filter_map(|place| self.open(place)).filter(|place| read.insert(place.clone()));
        let entries = places.flat_map(|place| fs::read_dir(place).into_iter().flatten().take(MOST_READ).flatten());
        let entries = entries.take_while(|_| self.in_time());
        let folders = entries.filter(|entry| !entry.file_name().to_string_lossy().starts_with('.') && !entry.file_type().is_ok_and(|kind| kind.is_file()));
        folders.filter_map(|entry| self.kept(&entry.path())).collect()
    }

    /// The repository a folder is, with when HEAD last moved in it.
    fn kept(&self, folder: &Path) -> Option<Project> {
        let folder = self.open(folder)?;
        fs::symlink_metadata(folder.join(".git")).ok()?;
        let found = self.project(&folder, 0, None, Vec::new())?;
        let git = found.git.as_deref()?;
        let when = changed(&git.join("logs").join("HEAD")).or_else(|| changed(&git.join("HEAD")))?;
        Some(Project { when, ..found })
    }

    /// The agents' histories that are there to read: yours, none of the ones Kuvo keeps for them.
    fn histories<'a>(&'a self, roots: &'a [PathBuf]) -> impl Iterator<Item = PathBuf> + 'a {
        let mut read = HashSet::new();
        let roots = roots.iter().filter_map(|root| self.open(root));
        roots.filter(move |root| !self.own.iter().any(|own| root.starts_with(own)) && read.insert(root.clone()))
    }

    /// The project a folder is in, where it's one of yours: its repository (the main one, for a
    /// worktree), or the folder as it is where nothing in it is looked at.
    fn project(&self, folder: &Path, when: u64, agent: Option<AgentKind>, sessions: Vec<Session>) -> Option<Project> {
        if !folder.is_absolute() {
            return None;
        }
        let (folder, git) = match self.followed(folder)? {
            Place::Open(at) => self.repository(&at).map(|(top, git)| (top, Some(git)))?,
            Place::Guarded(at) => (at, None),
        };
        let sessions = if git.is_none() { sessions } else { Vec::new() };
        self.is_yours(&folder, git.is_none()).then_some(Project { folder, git, when, agent, sessions })
    }

    /// Where a path leads, its links followed one at a time, so one that leads into a folder the
    /// system asks about first is known before anything in there is touched. None where they lead
    /// round.
    fn followed(&self, path: &Path) -> Option<Place> {
        if self.guarded.is_empty() {
            return Some(Place::Open(resolved(path)));
        }
        let parts = |path: &Path| -> Vec<OsString> { path.components().rev().map(|part| part.as_os_str().to_owned()).collect() };
        // (What's left to follow, its next part last. A link to a full path starts over at its root.)
        let (mut left, mut at, mut links) = (parts(path), PathBuf::new(), 0);
        while let Some(part) = left.pop() {
            match part.to_str() {
                Some(".") => continue,
                Some("..") => {
                    at.pop();
                    continue;
                }
                _ => at.push(part),
            }
            let small = small_letters(&at);
            if self.guarded.iter().any(|folder| small.starts_with(folder)) {
                at.extend(left.iter().rev());
                return Some(Place::Guarded(resolved(&at)));
            }
            if let Ok(to) = fs::read_link(&at) {
                links += 1;
                if links > MOST_LINKS {
                    return None;
                }
                at.pop();
                left.extend(parts(&to));
            }
        }
        Some(Place::Open(at))
    }

    /// Where something is, as the system names it: none where it isn't there, or may not be looked at.
    fn open(&self, path: &Path) -> Option<PathBuf> {
        match self.followed(path)? {
            Place::Open(at) => real(&at),
            Place::Guarded(_) => None,
        }
    }

    /// The repository a folder is in, from it upwards: the folder it's worked on in, and its own.
    fn repository(&self, folder: &Path) -> Option<(PathBuf, PathBuf)> {
        for at in folder.ancestors() {
            let git = at.join(".git");
            let Ok(kind) = fs::symlink_metadata(&git) else { continue };
            let (top, git) = if kind.is_dir() {
                // (Git goes on past a folder that only has its name.)
                if !is_repository(&git) {
                    continue;
                }
                (at.to_owned(), git)
            } else {
                // A worktree or a submodule names the folder git keeps for it.
                let own = self.open(&at.join(small_file(&git)?.strip_prefix("gitdir:")?.trim()))?;
                match small_file(&own.join("commondir")) {
                    Some(common) => {
                        let common = self.open(&own.join(common.trim()))?;
                        // (One whose repository has no folder of its own to work in stands for itself.)
                        match common.parent() {
                            Some(main) if common.ends_with(".git") => (main.to_owned(), common.clone()),
                            _ => (at.to_owned(), own),
                        }
                    }
                    None => (at.to_owned(), own),
                }
            };
            return if self.borrows_guarded(&git) { None } else { real(&top).zip(real(&git)) };
        }
        None
    }

    /// Whether git would read another repository's objects in a folder the system asks about first
    /// (one cloned with `--shared` or `--reference`).
    fn borrows_guarded(&self, git: &Path) -> bool {
        let objects = git.join("objects");
        let borrowed = objects.join("info").join("alternates");
        !self.guarded.is_empty()
            && fs::symlink_metadata(&borrowed).is_ok()
            && small_file(&borrowed).is_none_or(|others| others.lines().any(|other| matches!(self.followed(&objects.join(other)), Some(Place::Guarded(_)))))
    }

    /// Whether a folder can be a project of yours: not your home or a folder it's in, a disk's root,
    /// a temporary one or this box's own, and nothing under a hidden folder or `node_modules`.
    fn is_yours(&self, folder: &Path, guarded: bool) -> bool {
        if folder.parent().is_none()
            || self.homes.iter().any(|home| home.starts_with(folder))
            || self.own.iter().chain(&self.temporary).any(|other| folder.starts_with(other))
        {
            return false;
        }
        let inside = self.homes.iter().find_map(|home| folder.strip_prefix(home).ok()).unwrap_or(folder);
        let names = inside.components().filter_map(|part| match part {
            Component::Normal(name) => Some(name.to_str()),
            _ => None,
        });
        // (A name that isn't text, or holds more than one line, can't be said as it is.)
        let Some(names) = names.collect::<Option<Vec<&str>>>() else { return false };
        if names.iter().any(|name| name.starts_with('.') || *name == "node_modules" || name.contains(char::is_control)) {
            return false;
        }
        let small: Vec<String> = names.iter().map(|name| name.to_lowercase()).collect();
        !guarded
            || match &small.iter().map(String::as_str).collect::<Vec<_>>()[..] {
                // `~/Library` is the apps' own, but for iCloud Drive and the other clouds' folders.
                ["library", "mobile documents" | "cloudstorage", _, _, ..] | ["volumes", _, _, ..] => true,
                ["library" | "volumes", ..] => false,
                // (Not the Documents folder itself.)
                [_, _, ..] => true,
                _ => false,
            }
    }
}

/// Each project once, the latest first: with when an agent last worked there, where one did.
pub(super) fn each_once(found: impl IntoIterator<Item = Project>) -> Vec<Project> {
    let mut projects: HashMap<PathBuf, Project> = HashMap::new();
    for each in found {
        // (One that's looked at has its name as the disk has it.)
        let key = if each.git.is_some() { each.folder.clone() } else { small_letters(&each.folder) };
        match projects.get_mut(&key) {
            Some(known) => {
                known.sessions.extend(each.sessions);
                if (each.agent.is_some(), each.when) > (known.agent.is_some(), known.when) {
                    (known.agent, known.when) = (each.agent, each.when);
                }
            }
            None => {
                projects.insert(key, each);
            }
        }
    }
    let mut projects: Vec<Project> = projects.into_values().collect();
    projects.sort_by(|one, other| other.when.cmp(&one.when).then_with(|| one.folder.cmp(&other.folder)));
    projects
}

/// A session's lines, as far as it's read.
pub(super) fn lines(session: &Path) -> impl Iterator<Item = Value> {
    let opened = open_plain(session).ok().filter(|file| file.metadata().is_ok_and(|is| is.is_file()));
    let read = opened.into_iter().flat_map(|file| BufReader::new(file.take(MOST_OF_A_SESSION)).split(b'\n'));
    read.map_while(Result::ok).filter_map(|line| serde_json::from_slice(&line).ok())
}

fn is_session(file: &Path) -> bool {
    file.extension().is_some_and(|kind| kind == "jsonl")
}

/// When something last changed (ms), a link itself where it's one.
fn changed(at: &Path) -> Option<u64> {
    let modified = fs::symlink_metadata(at).ok()?.modified().ok()?;
    modified.duration_since(UNIX_EPOCH).ok()?.as_millis().try_into().ok()
}

/// What `keep` takes of a folder, each with when it last changed, the latest first.
fn latest(folder: &Path, keep: impl Fn(&DirEntry) -> bool) -> Vec<(PathBuf, u64)> {
    let entries = fs::read_dir(folder).into_iter().flatten().take(MOST_LISTED).flatten().filter(keep);
    let mut found: Vec<_> = entries.filter_map(|entry| changed(&entry.path()).map(|at| (entry.path(), at))).collect();
    found.sort_by(|one, other| other.1.cmp(&one.1).then_with(|| other.0.cmp(&one.0)));
    found
}

/// What's in a folder, the last by name first: Codex names its days and sessions by their time.
fn last_named(folder: &Path) -> std::vec::IntoIter<PathBuf> {
    let mut found: Vec<PathBuf> = fs::read_dir(folder).into_iter().flatten().take(MOST_LISTED).flatten().map(|entry| entry.path()).collect();
    found.sort_by(|one, other| other.cmp(one));
    found.into_iter()
}

/// Whether `git` is a repository's own folder, as git tells one.
fn is_repository(git: &Path) -> bool {
    fs::symlink_metadata(git.join("HEAD")).is_ok_and(|is| !is.is_dir()) && git.join("objects").is_dir() && git.join("refs").is_dir()
}

/// The text of a small regular file, never a link's or a pipe's.
fn small_file(file: &Path) -> Option<String> {
    let opened = open_plain(file).ok()?;
    if !opened.metadata().is_ok_and(|is| is.is_file() && is.len() <= MOST_OF_A_NAME) {
        return None;
    }
    let mut text = String::new();
    opened.take(MOST_OF_A_NAME).read_to_string(&mut text).ok()?;
    Some(text)
}

fn small_letters(path: &Path) -> PathBuf {
    path.to_string_lossy().to_lowercase().into()
}
