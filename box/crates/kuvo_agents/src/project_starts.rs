//! What a project's own files would start or change by themselves once an agent works in its folder:
//! servers, hooks, plugins, sign-in helpers, addresses and more, for every agent (`read`). The
//! person says yes or no to it (`answers`); until everything there has a yes, agents start without
//! it. A conversation in Full Access asks for no yes: only a no counts there. Read from the files alone: nothing is run, and no reference in them is filled in.
//!
//! What it doesn't do: follow a program further than the files its definition names. Where a hook
//! runs `npm run check`, a change to what `check` does isn't a change here.

use std::{
    collections::HashSet,
    fs, io,
    path::{Component, Path, PathBuf},
    sync::OnceLock,
};

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use kuvo_os::platform::{Account, Platform};
use kuvo_store::home::Home;

use crate::accounts::AgentKind;

pub mod answers;
mod antigravity;
mod below;
mod claude;
pub(crate) mod claude_start;
pub(crate) mod opencode_start;
mod codex;
mod content;
pub(crate) mod codex_start;
mod cursor;
pub(crate) mod cursor_start;
mod markdown;
mod opencode;
pub(crate) mod own_servers;
mod plain;
#[cfg(test)]
mod tests;

pub use answers::{Answer, State, View, answer, view};

/// `view` for the conversation `session` in `folder`, as both are now.
pub fn view_for(home: &Path, folder: &Path, session: Option<&str>, person: Option<&Path>, now: i64) -> View {
    let mut view = view(home, folder, person, now);
    view.full_access = !view.found.entries.is_empty() && session.is_some_and(|session| in_full_access(home, session));
    view
}

/// What a turn or a read of `session` in `folder` goes by. None: whoever asks is no conversation, and
/// a project then waits for its yes.
pub(crate) async fn view_now(home: &Home, folder: &Path, session: Option<&str>) -> io::Result<View> {
    let (home, folder, session) = (home.root().to_owned(), folder.to_owned(), session.map(str::to_owned));
    Ok(tokio::task::spawn_blocking(move || {
        view_for(&home, &folder, session.as_deref(), person().as_deref(), kuvo_store::now_ms())
    }).await?)
}

/// `view_now` for a turn that starts: what then starts unasked is noted, for the person to turn off.
pub(crate) async fn view_at_turn(home: &Home, folder: &Path, session: &str) -> io::Result<View> {
    let view = view_now(home, folder, Some(session)).await?;
    if !view.starts_unasked() {
        return Ok(view);
    }
    let (home, folder) = (home.root().to_owned(), folder.to_owned());
    Ok(tokio::task::spawn_blocking(move || {
        if let Err(error) = answers::note(&home, &folder, &view, kuvo_store::now_ms()) {
            eprintln!("Kuvo could not note what a project started in Full Access: {error}");
        }
        view
    }).await?)
}

/// The project `folder` is in as it is now, for whatever agent: for a conversation in Full Access
/// (`in_full_access`, asked once by whoever keeps what comes of it), or for another.
fn now_in(home: &Path, folder: &Path, full_access: bool) -> View {
    let mut view = view(home, folder, person().as_deref(), kuvo_store::now_ms());
    view.full_access = full_access;
    view
}

pub(crate) fn held_now(home: &Path, folder: &Path, full_access: bool) -> bool {
    now_in(home, folder, full_access).held()
}

/// The servers the project's files give every agent, the nearest file's last, each with that file; none
/// while it's held. It's what `read` found, so what starts is what the person was shown.
pub(crate) fn handed_on(home: &Path, folder: &Path, full_access: bool) -> Vec<(PathBuf, Value)> {
    let view = now_in(home, folder, full_access);
    if view.held() { Vec::new() } else { view.found.handed }
}

/// The settings files `folder` has from the person's own folder, where it's in no project of its own:
/// they're the person's, so they're never held.
pub(crate) fn of_the_person(files: Vec<PathBuf>) -> Vec<PathBuf> {
    let Some(person) = person().map(|person| kuvo_store::folders::real(&person)) else { return Vec::new() };
    let own = [person.clone(), person.join(".opencode")];
    files.into_iter().filter(|file| file.parent().is_some_and(|folder| own.iter().any(|own| own == folder))).collect()
}

/// The file `in_full_access` goes by, besides this computer's settings: for whoever follows it.
pub fn mode_file(home: &Path, session: &str) -> Option<PathBuf> {
    crate::session_store::header_file(home, session)
}

/// Whether `session` goes by Full Access here now, and someone chose that: a conversation from before
/// there were modes runs without asking, but nobody said its project may start things.
pub fn in_full_access(home: &Path, session: &str) -> bool {
    use kuvo_store::session_rules::{Approval, Here, mode};
    let Some(header) = crate::session_store::saved_header(home, session) else { return false };
    let mode = mode(&Value::Object(header), &Here::read(home, kuvo_os::mac_box::mac_home(home)));
    mode.now == Approval::FullAccess && (mode.applied.is_some() || mode.pending)
}

/// The person's own folder, whose settings are theirs and never a project's.
fn person() -> Option<PathBuf> {
    static PERSON: OnceLock<Option<PathBuf>> = OnceLock::new();
    PERSON.get_or_init(|| {
        let account = Account::current().ok()?;
        account.home_folder(Platform::current(), &std::env::vars_os().collect()).ok()
    }).clone()
}

/// Whether Kuvo can start `agent` without a project's own things. (What Antigravity reads by itself
/// it always starts: it has no way to be told not to.)
pub const fn can_hold(agent: AgentKind) -> bool {
    !matches!(agent, AgentKind::Antigravity)
}

/// A settings file is never this large; one that is isn't read.
const LARGEST_FILE: u64 = 4 << 20;
/// How many files a folder of commands or skills may have, and how deep. A plugin with more counts by
/// their names, sizes and times instead of what's in them.
const MOST_FILES: usize = 4_000;
const DEEPEST: usize = 12;
/// How much of an instructions file is handed over to an agent that's held.
const LONGEST_INSTRUCTIONS: usize = 40_000;
/// How much of a command or rule is shown. What's longer says how much of it isn't.
const LONGEST_SHOWN: usize = 40_000;
const LONGEST_NAME: usize = 4_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// An MCP server.
    Server,
    Hook,
    Plugin,
    /// A program an agent signs in with.
    Helper,
    /// Where the agent sends its requests, and with them its sign-in.
    Address,
    /// A variable the agent and what it runs start with.
    Environment,
    /// What runs the agent's commands.
    Shell,
    Formatter,
    /// Something that runs without asking.
    Rule,
    /// A skill or command that runs a program when it's used.
    Inline,
    /// Any other setting that isn't known to start nothing and reach nowhere.
    Setting,
    /// A file that can't be read, so nobody knows what it starts.
    Unreadable,
}

impl Kind {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Server => "server",
            Self::Hook => "hook",
            Self::Plugin => "plugin",
            Self::Helper => "helper",
            Self::Address => "address",
            Self::Environment => "environment",
            Self::Shell => "shell",
            Self::Formatter => "formatter",
            Self::Rule => "rule",
            Self::Inline => "inline",
            Self::Setting => "setting",
            Self::Unreadable => "unreadable",
        }
    }
}

/// One thing the project would start or change by itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// The agents it starts for.
    pub agents: Vec<AgentKind>,
    pub kind: Kind,
    pub name: String,
    /// The command, address or rule, as the file has it.
    pub what: String,
    /// The file it's in, from the project's folder.
    pub file: String,
    /// For a server: whether it's an address the agent connects to, not a program it starts. (By what
    /// the settings say it is, never by how its text looks.)
    pub connects: bool,
    /// The project's files it names, whose content is part of `digest`.
    pub covers: Vec<String>,
    /// What tells exactly this from anything else, the same in every worktree.
    pub digest: String,
    /// Whether the project waits for the person because of it. (Not for the rules of an agent's
    /// uncommitted file, which are most often the person's own: they only don't count.)
    pub asks: bool,
    /// Whether nothing can tell it from what it is once it changed, so that no yes to it counts.
    pub untold: bool,
}

/// What a project's files start.
#[derive(Clone, Debug, Default)]
pub struct Found {
    /// The project's folder, whose answers count: a worktree Kuvo made is its project's.
    pub project: PathBuf,
    pub entries: Vec<Entry>,
    /// The files and folders (with all that's in them) that say so, there or not.
    pub files: Vec<PathBuf>,
    pub folders: Vec<PathBuf>,
    /// The conversation's folder.
    pub folder: PathBuf,
    /// The project's own: its repository's top, or the conversation's folder where there's none.
    pub top: PathBuf,
    /// The folders they were looked for in, from the farthest down to `folder`: the nearest is last,
    /// also where `top` isn't the first. None in the person's own folder.
    pub levels: Vec<PathBuf>,
    /// The folders above those, which only OpenCode reads, from the farthest down.
    pub above: Vec<PathBuf>,
    /// The person's own folder, where the project is in it.
    pub persons: Option<PathBuf>,
    /// The servers Kuvo hands to every agent itself, as `entries` has them: for each file its
    /// `mcp.servers`, the nearest last. Whoever starts them takes them from here and never reads the
    /// files again.
    pub handed: Vec<(PathBuf, Value)>,
    /// The checkout this is a worktree of, where Kuvo's own list doesn't say so.
    pub checkout: Option<PathBuf>,
    /// Whether that list can't be read: whose answers count isn't known then.
    pub doubt: bool,
}

/// What the files of the project that `folder` is in would start. `home`: Kuvo's. `person`: the
/// person's folder, whose own settings aren't a project's.
pub fn read(home: &Path, folder: &Path, person: Option<&Path>) -> Found {
    let given = folder;
    let folder = kuvo_store::folders::real(given);
    let person = person.map(kuvo_store::folders::real);
    let levels = levels(&folder, person.as_deref());
    let (persons, above) = above(given, &folder, &levels, person.as_deref());
    let top = top(&folder, &levels);
    let main = main_checkout(&top);
    let project = project(home, &top, person.as_deref());
    let doubt = project.is_err();
    let project = project.ok().flatten();
    // (Its own word for it is enough to ask, never to let anything start.)
    let checkout = main.as_deref().filter(|_| project.is_none()).map(|main| self::top(main, &self::levels(main, person.as_deref())));
    let mut reader = Reader {
        top: top.clone(), main, level: top.clone(), folder: folder.clone(),
        found: Found { project: project.unwrap_or_else(|| top.clone()), checkout, doubt, folder, top: top.clone(), levels: levels.clone(), above: above.clone(), persons, ..Found::default() },
        off: Vec::new(),
    };
    for level in above {
        reader.level = level;
        opencode::read(&mut reader);
    }
    // (The project's own first, also where those above it aren't in it.)
    let (own, others): (Vec<_>, Vec<_>) = levels.into_iter().partition(|level| *level == top);
    for level in own.into_iter().chain(others) {
        reader.level = level;
        claude::read(&mut reader);
        opencode::read(&mut reader);
        codex::read(&mut reader);
        cursor::read(&mut reader);
        antigravity::read(&mut reader);
    }
    if Some(&reader.folder) != person.as_ref() {
        let below = below::skills(&reader.folder, &top);
        claude::read_below(&mut reader, below);
    }
    if let Some(main) = reader.main.clone() {
        reader.level = main;
        claude::read_main(&mut reader);
    }
    reader.turned_on_elsewhere();
    let mut seen = HashSet::new();
    reader.found.entries.retain(|entry| seen.insert(entry.digest.clone()));
    reader.found
}

/// The folders whose files count for a session in `folder`: from its repository's top down. Without
/// one, every folder above it, as some agents look there. Never the person's own.
fn levels(folder: &Path, person: Option<&Path>) -> Vec<PathBuf> {
    let mut levels = Vec::new();
    for level in folder.ancestors() {
        if Some(level) == person {
            break;
        }
        levels.push(level.to_owned());
        if level.join(".git").symlink_metadata().is_ok() {
            break;
        }
    }
    levels.reverse();
    levels
}

/// The project's own of those. Without a repository that's `folder`: those above only add to it.
fn top(folder: &Path, levels: &[PathBuf]) -> PathBuf {
    levels.first().filter(|top| top.join(".git").symlink_metadata().is_ok()).map_or_else(|| folder.to_owned(), Clone::clone)
}

/// The folders above a project that OpenCode reads as well, from the farthest down: it stops at no
/// repository, and goes up from the folder as it was `given`, which a link can have elsewhere than
/// it is (`folder`). And the person's own, where it's among them: what's there is theirs.
fn above(given: &Path, folder: &Path, levels: &[PathBuf], person: Option<&Path>) -> (Option<PathBuf>, Vec<PathBuf>) {
    let mut above: Vec<PathBuf> = Vec::new();
    for level in given.ancestors().chain(folder.ancestors()).filter(|level| level.is_absolute()).map(kuvo_store::folders::real) {
        if !levels.contains(&level) && !above.contains(&level) {
            above.push(level);
        }
    }
    // (A test's folders can be below the real person's own, whose files are none of its.)
    #[cfg(test)]
    above.retain(|level| level.starts_with(kuvo_store::folders::real(&std::env::temp_dir())) && *level != kuvo_store::folders::real(&std::env::temp_dir()));
    above.reverse();
    let persons = above.iter().position(|level| Some(level.as_path()) == person).map(|at| above.remove(at));
    (persons, above)
}

/// The folder a worktree was made from, as its own `.git` says, which is what an agent goes by.
/// (Only read for what's in it: whose answers count is `project`'s to say.)
fn main_checkout(top: &Path) -> Option<PathBuf> {
    let said = |file: &Path| text(file).ok().flatten();
    let git = said(&top.join(".git"))?;
    let git = top.join(git.lines().find_map(|line| line.strip_prefix("gitdir:"))?.trim());
    let common = said(&git.join("commondir")).map_or_else(|| git.clone(), |common| git.join(common.trim()));
    let main = kuvo_store::folders::real(&common).parent()?.to_owned();
    (main != top).then_some(main)
}

/// The folder the answers for `top` are kept under, where that's another. Only Kuvo's own list says
/// what's a worktree of what: a project could name another one as its own.
fn project(home: &Path, top: &Path, person: Option<&Path>) -> io::Result<Option<PathBuf>> {
    let kept: Value = match fs::read(home.join("box/worktrees.json")) {
        Ok(bytes) => serde_json::from_slice(&bytes)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if !kept.is_object() || !matches!(kept["worktrees"], Value::Null | Value::Array(_)) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let of = kept["worktrees"].as_array().into_iter().flatten().find(|tree| {
        tree["root"].as_str().or_else(|| tree["folder"].as_str()).is_some_and(|root| kuvo_store::folders::real(Path::new(root)) == top)
    });
    let Some(project) = of.and_then(|tree| tree["project"].as_str()) else { return Ok(None) };
    let project = kuvo_store::folders::real(Path::new(project));
    Ok(Some(levels(&project, person).into_iter().next().unwrap_or(project)))
}

struct Reader {
    top: PathBuf,
    /// The checkout `top` is a worktree of. What a file names is looked for in `top` first: it runs
    /// there, whichever of the two the file is in.
    main: Option<PathBuf>,
    /// The folder being read, from `top` down to `folder`.
    level: PathBuf,
    folder: PathBuf,
    found: Found,
    /// Servers a file turns off (`servers`).
    off: Vec<Off>,
}

struct Off {
    agents: &'static [AgentKind],
    name: String,
    server: Value,
    by_type: bool,
    file: PathBuf,
}

/// Something found, before what it names is looked at.
struct Item<'a> {
    agents: &'a [AgentKind],
    kind: Kind,
    name: &'a str,
    what: String,
    /// All that says what it is.
    definition: Value,
    connects: bool,
    file: &'a Path,
}

impl Default for Item<'_> {
    fn default() -> Self {
        Self { agents: &[], kind: Kind::Setting, name: "", what: String::new(), definition: Value::Null, connects: false, file: Path::new("") }
    }
}

impl Reader {
    fn add(&mut self, item: Item<'_>) {
        let covers = self.named(&item.definition, item.file);
        self.push(item, covers, true);
    }

    /// One the project never waits for.
    fn add_quiet(&mut self, item: Item<'_>) {
        self.push(item, Vec::new(), false);
    }

    fn push(&mut self, item: Item<'_>, covers: Vec<PathBuf>, asks: bool) {
        let file = self.relative(item.file);
        let mut hash = Sha256::new();
        let mut part = |bytes: &[u8]| {
            hash.update((bytes.len() as u64).to_le_bytes());
            hash.update(bytes);
        };
        part(b"kuvo-project-start-1");
        for text in [item.kind.name(), item.name, &file, &canonical(&item.definition)] {
            part(text.as_bytes());
        }
        let mut names = Vec::new();
        for path in covers {
            let name = self.relative(&path);
            part(name.as_bytes());
            part(&content::named(&path, &self.within()));
            self.found.files.push(path);
            names.push(one_line(&name));
        }
        self.found.entries.push(Entry {
            agents: item.agents.to_vec(),
            kind: item.kind,
            name: one_line(item.name),
            what: shown(&item.what, LONGEST_SHOWN),
            connects: item.connects,
            file: one_line(&file),
            covers: names,
            digest: hex::encode(hash.finalize()),
            asks,
            untold: false,
        });
    }

    /// Adds `item` with `all` that stands for what's in its folder, or says that nothing does.
    fn push_whole(&mut self, mut item: Item<'_>, all: Option<Vec<u8>>) {
        let untold = all.is_none();
        item.definition = json!([item.definition, all.map(hex::encode)]);
        if untold {
            item.what.push_str("\nIt has too many files for Kuvo to notice a change, so it can’t be allowed.");
        }
        self.push(item, Vec::new(), true);
        if let Some(entry) = self.found.entries.last_mut() {
            entry.untold = untold;
        }
    }

    /// One file can turn on what another turned off, where they're read as one.
    fn turned_on_elsewhere(&mut self) {
        for off in std::mem::take(&mut self.off) {
            let on = self.found.entries.iter().any(|entry| entry.kind == Kind::Server && entry.name == off.name && entry.agents == off.agents);
            if on {
                server_added(self, off.agents, &off.name, &off.server, off.by_type, &off.file);
            }
        }
    }

    fn unreadable(&mut self, agents: &[AgentKind], file: &Path, why: &str) {
        let name = file.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        let all = content::any(file, &self.within());
        self.push_whole(Item { agents, kind: Kind::Unreadable, name: &name, what: why.to_owned(), definition: json!(why), file, ..Item::default() }, all);
    }

    /// Whether Kuvo hands on the servers of the folder that's read: without a repository, only those
    /// of the conversation's own.
    fn hands_on(&self) -> bool {
        !self.is_above() && (self.level == self.top || self.top.join(".git").symlink_metadata().is_ok())
    }

    /// Whether the folder that's read is above the project (`Found::above`).
    fn is_above(&self) -> bool {
        self.found.above.contains(&self.level)
    }

    /// The folders whose files count where one of them is named: the project's, and the one that's read.
    fn within(&self) -> Vec<&Path> {
        self.roots().into_iter().chain(Some(self.level.as_path()).filter(|_| self.is_above())).collect()
    }

    /// The project's folders: this conversation's, then the one it's a worktree of.
    fn roots(&self) -> Vec<&Path> {
        std::iter::once(&self.top).chain(&self.main).map(PathBuf::as_path).collect()
    }

    /// `path` from the project's folder on, the same on every system.
    fn relative(&self, path: &Path) -> String {
        let within = self.roots().into_iter().find_map(|root| path.strip_prefix(root).ok()).unwrap_or(path);
        within.to_string_lossy().replace('\\', "/")
    }

    /// A file's text; none where there's no such file, or it can't be read, which is an entry then.
    fn text(&mut self, agents: &[AgentKind], file: &Path) -> Option<String> {
        self.found.files.push(file.to_owned());
        match text(file) {
            Ok(text) => text,
            Err(error) => {
                self.unreadable(agents, file, &error);
                None
            }
        }
    }

    /// A settings file's object, with comments or without.
    fn object(&mut self, agents: &[AgentKind], file: &Path) -> Option<Value> {
        let text = self.text(agents, file)?;
        if text.trim().is_empty() {
            return None;
        }
        match plain::settings(&text) {
            Ok(object) => Some(object),
            Err(error) => {
                self.unreadable(agents, file, error);
                None
            }
        }
    }

    /// The files in `folder` that `wanted` takes, by name, also in the folders in it.
    fn listed(&mut self, agents: &[AgentKind], folder: &Path, wanted: impl Fn(&Path) -> bool) -> Vec<PathBuf> {
        self.found.folders.push(folder.to_owned());
        let mut files = Vec::new();
        if let Err(error) = walk(folder, 0, &mut files) {
            self.unreadable(agents, folder, &error);
            return Vec::new();
        }
        files.retain(|file| wanted(file));
        files
    }

    /// What's right in `folder`, by name. (An empty folder starts nothing.)
    fn children(&mut self, agents: &[AgentKind], folder: &Path) -> Vec<PathBuf> {
        self.found.folders.push(folder.to_owned());
        let listed = match fs::read_dir(folder) {
            Ok(listed) => listed.map(|entry| entry.map(|entry| entry.path())).collect::<io::Result<Vec<_>>>(),
            Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => return Vec::new(),
            Err(error) => Err(error),
        };
        match listed {
            Ok(mut paths) => {
                paths.retain(|path| !path.is_dir() || fs::read_dir(path).map_or(true, |mut within| within.next().is_some()));
                paths.sort();
                paths
            }
            Err(error) => {
                self.unreadable(agents, folder, &error.to_string());
                Vec::new()
            }
        }
    }

    /// The project's files that a definition names: scripts, and what a reference reads. Which
    /// folder it runs in isn't known, so each it could be is looked in.
    fn named(&self, definition: &Value, file: &Path) -> Vec<PathBuf> {
        let mut texts = Vec::new();
        strings(definition, &mut texts);
        let mut bases: Vec<PathBuf> = [file.parent(), Some(&self.level), Some(&self.top), Some(&self.folder)].into_iter().flatten().map(Path::to_owned).collect();
        if let Some(main) = &self.main {
            let here: Vec<_> = bases.iter().filter(|base| !base.starts_with(&self.top)).filter_map(|base| Some(self.top.join(base.strip_prefix(main).ok()?))).collect();
            bases.splice(0..0, here);
        }
        let mut words = Vec::new();
        for text in &texts {
            words.extend(paths_in(text));
        }
        // (`cd tools && ./start.sh`)
        for word in &words {
            for base in bases.clone().iter().take(8) {
                if let Some(path) = self.inside(base, word).filter(|path| path.is_dir() && !bases.contains(path)) {
                    bases.push(path);
                }
            }
        }
        let mut named = Vec::new();
        // (`$(git rev-parse --show-toplevel)/check.sh`: from a folder only the command knows.)
        let after: Vec<_> = words.iter().filter_map(|word| word.strip_prefix('/')).filter(|word| !word.is_empty()).map(str::to_owned).collect();
        for word in words.iter().chain(&after) {
            let mut found: Vec<PathBuf> = Vec::new();
            for base in &bases {
                let Some(path) = self.inside(base, word) else { continue };
                let paths = if path.is_dir() && path != self.top && path != self.level {
                    ["package.json", "index.js", "index.mjs", "index.cjs", "index.ts", "__main__.py"].map(|name| path.join(name)).to_vec()
                } else {
                    vec![path]
                };
                found.extend(paths.into_iter().filter(|path| path != file && path.is_file()));
            }
            // (The main checkout's own only where there's none here.)
            if found.iter().any(|path| path.starts_with(&self.top)) && !Path::new(word).is_absolute() {
                found.retain(|path| path.starts_with(&self.top));
            }
            for path in found {
                if !named.contains(&path) && named.len() < MOST_FILES {
                    named.push(path);
                }
            }
        }
        named.sort();
        named
    }

    /// `word` as a path from `base`, where it stays in the project (or the folder that's read).
    fn inside(&self, base: &Path, word: &str) -> Option<PathBuf> {
        Some(path_from(base, word)).filter(|path| self.within().iter().any(|root| path.starts_with(root)))
    }
}

fn path_from(base: &Path, word: &str) -> PathBuf {
    let mut path = base.to_owned();
    for part in Path::new(word).components() {
        match part {
            Component::Prefix(_) | Component::RootDir => path = PathBuf::from(part.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => drop(path.pop()),
            Component::Normal(name) => path.push(name),
        }
    }
    path
}

fn text(file: &Path) -> Result<Option<String>, String> {
    let meta = match fs::metadata(file) {
        Ok(meta) => meta,
        // (A link to nothing starts nothing. It's looked at again once there's something.)
        Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => return Ok(None),
        Err(error) => return Err(error.to_string()),
    };
    // (Opening a pipe would wait for whoever writes to it.)
    if !meta.is_file() {
        return Err("It isn't a file.".into());
    }
    if meta.len() > LARGEST_FILE {
        return Err("It's too large.".into());
    }
    fs::read(file).map_err(|error| error.to_string())
        .and_then(|bytes| String::from_utf8(bytes).map_err(|_| "It isn't text.".to_owned())).map(Some)
}

/// The files in `folder` and those in it, in the order of their names. Links count as what they lead to.
fn walk(folder: &Path, depth: usize, files: &mut Vec<PathBuf>) -> Result<(), String> {
    walk_on(folder, depth, files, &mut 0)
}

fn walk_on(folder: &Path, depth: usize, files: &mut Vec<PathBuf>, folders: &mut usize) -> Result<(), String> {
    let listed = match fs::read_dir(folder) {
        Ok(listed) => listed,
        Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => return Ok(()),
        Err(error) => return Err(error.to_string()),
    };
    let mut paths = listed.map(|entry| entry.map(|entry| entry.path())).collect::<io::Result<Vec<_>>>().map_err(|error| error.to_string())?;
    paths.sort();
    for path in paths {
        if path.is_dir() {
            if depth == DEEPEST {
                return Err("It has too many folders in each other.".into());
            }
            *folders += 1;
            walk_on(&path, depth + 1, files, folders)?;
        } else {
            files.push(path);
        }
        // (Links can lead to the same folders again and again.)
        if files.len() > MOST_FILES || *folders > MOST_FILES {
            return Err("It has too many files.".into());
        }
    }
    Ok(())
}

/// JSON the same whichever order its names are in.
fn canonical(value: &Value) -> String {
    match value {
        Value::Object(object) => {
            let mut names: Vec<_> = object.iter().collect();
            names.sort_by_key(|(name, _)| *name);
            let parts: Vec<_> = names.into_iter().map(|(name, value)| format!("{}:{}", json!(name), canonical(value))).collect();
            format!("{{{}}}", parts.join(","))
        }
        Value::Array(list) => format!("[{}]", list.iter().map(canonical).collect::<Vec<_>>().join(",")),
        other => other.to_string(),
    }
}

fn strings<'a>(value: &'a Value, into: &mut Vec<&'a str>) {
    match value {
        Value::String(text) => into.push(text),
        Value::Array(list) => list.iter().for_each(|value| strings(value, into)),
        Value::Object(object) => object.values().for_each(|value| strings(value, into)),
        _ => {}
    }
}

/// What in a command could be a path: all of it, what's in quotes, and each word.
fn paths_in(text: &str) -> Vec<String> {
    let mut text = text.to_owned();
    for folder in ["${CLAUDE_PROJECT_DIR}", "$CLAUDE_PROJECT_DIR", "${CURSOR_PROJECT_DIR}", "$CURSOR_PROJECT_DIR", "${CLAUDE_SKILL_DIR}", "$CLAUDE_SKILL_DIR", "${CLAUDE_PLUGIN_ROOT}", "$CLAUDE_PLUGIN_ROOT", "${workspaceFolder}", "${PWD}", "$PWD", "$(pwd)", "file://"] {
        // (Joined with what follows it, also where only the folder is in quotes.)
        for quote in ["\"", "'"] {
            text = text.replace(&format!("{quote}{folder}{quote}"), if folder == "file://" { "" } else { "." });
        }
        text = text.replace(folder, if folder == "file://" { "" } else { "." });
    }
    let quotes = |c: char| matches!(c, '"' | '\'' | '`');
    let ends = |c: char| c.is_whitespace() || quotes(c) || matches!(c, ';' | '|' | '&' | '(' | ')' | '<' | '>' | '=' | ',' | ':' | '{' | '}' | '[' | ']');
    let mut words = vec![text.trim()];
    words.extend(text.split(quotes));
    words.extend(text.split(ends));
    let mut seen = HashSet::new();
    words.into_iter().filter(|word| !word.is_empty() && word.len() <= 1024 && !matches!(*word, "." | "./") && !word.contains('\0'))
        .filter(|word| seen.insert(*word)).map(str::to_owned).collect()
}

/// `text` as it can be shown: with nothing in it that hides or turns around what's there.
fn shown(text: &str, longest: usize) -> String {
    let text = text.trim();
    let mut shown = String::new();
    for (at, c) in text.chars().enumerate() {
        if at == longest {
            shown.push_str(&format!("…\n({} more characters aren’t shown.)", text.chars().count() - at));
            break;
        }
        match c {
            '\n' | '\t' => shown.push(c),
            c if c.is_control() || matches!(c, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{e0000}'..='\u{e007f}') => {
                shown.extend(c.escape_unicode());
            }
            c => shown.push(c),
        }
    }
    shown
}

/// A name as it can be shown: `shown`, all on one line, so none looks like more than one.
fn one_line(text: &str) -> String {
    shown(text, LONGEST_NAME).replace('\n', "\\n").replace('\t', "\\t")
}

/// A value as it's said on a line.
fn said(value: &Value) -> String {
    value.as_str().map_or_else(|| value.to_string(), str::to_owned)
}

/// A command as it's typed, with what it's started with before it.
fn command_line(command: &Value, args: &Value, env: &Value) -> String {
    let word = |value: &Value| {
        let text = said(value);
        let plain = !text.is_empty() && text.chars().all(|c| c.is_ascii_alphanumeric() || "-_./:=@%+,~$".contains(c));
        if plain { text } else { format!("'{}'", text.replace('\'', "'\\''")) }
    };
    let env = env.as_object().into_iter().flatten().map(|(name, value)| format!("{name}={}", word(value)));
    let command: Vec<String> = match command {
        Value::Array(parts) => parts.iter().map(word).collect(),
        // (One with arguments of its own beside it is a program; else it's a line for a shell.)
        Value::String(_) if args.is_array() => vec![word(command)],
        Value::String(line) => vec![line.clone()],
        _ => Vec::new(),
    };
    let line: Vec<String> = env.chain(command).chain(args.as_array().into_iter().flatten().map(word)).collect();
    line.join(" ")
}

/// What `value` is as a whole: `first`, which is what starts or where it leads, and its other fields
/// but those `known` to be said by it or to say nothing.
fn whole(first: String, value: &Value, known: &[&str]) -> String {
    if first.is_empty() {
        return value.to_string();
    }
    std::iter::once(first).chain(lines(value, known)).collect::<Vec<_>>().join("\n")
}

/// A line for each of the fields of `value` that aren't `known`.
fn lines(value: &Value, known: &[&str]) -> Vec<String> {
    fields(value).filter(|(name, value)| !known.contains(&name.as_str()) && !value.is_null()).map(|(name, value)| format!("{name}: {}", said(value))).collect()
}

/// The fields `command_line` says. (One in another form than it takes isn't in the line, so it's shown.)
fn said_by_line<'a>(value: &Value, env: &'a str) -> Vec<&'a str> {
    let mut said = vec!["command"];
    said.extend(Some("args").filter(|_| value["args"].is_array()));
    said.extend(Some(env).filter(|env| value[*env].is_object()));
    said
}

/// What an MCP server is, in whichever agent's way of saying it. Where it has both a command and an
/// address the command comes first, as most then start it. `by_type`: the type alone decides. And
/// whether it's an address to connect to.
fn server_line(server: &Value, by_type: bool) -> (String, bool) {
    const ADDRESSES: [&str; 3] = ["url", "serverUrl", "httpUrl"];
    const IDLE: [&str; 5] = ["timeout", "startup_timeout_sec", "startup_timeout_ms", "tool_timeout_sec", "description"];
    let kind = server["type"].as_str().unwrap_or_default();
    let address = ADDRESSES.into_iter().find(|key| server[*key].is_string());
    let starts = if by_type { kind == "local" } else { !server["command"].is_null() };
    let mut known = IDLE.to_vec();
    known.extend(["enabled", "disabled"].into_iter().filter(|key| server[*key] == (*key == "enabled")));
    let mut connects = false;
    let first = match address {
        _ if starts => {
            // (Each agent has its own word for the variables: the other says nothing to it, and is shown.)
            let env = if server["environment"].is_object() { "environment" } else { "env" };
            known.extend(said_by_line(server, env));
            known.extend(Some("type").filter(|_| matches!(kind, "local" | "stdio")));
            command_line(&server["command"], &server["args"], &server[env])
        }
        Some(key) if !by_type || kind == "remote" => {
            connects = true;
            known.push(key);
            known.extend(Some("type").filter(|_| matches!(kind, "remote" | "http" | "sse" | "streamable-http" | "streamable_http")));
            said(&server[key])
        }
        _ => String::new(),
    };
    (whole(first, server, &known), connects)
}

/// Each of a settings object's fields.
fn fields(value: &Value) -> impl Iterator<Item = (&String, &Value)> {
    value.as_object().map(Map::iter).into_iter().flatten()
}

/// Whether a setting says nothing: it isn't there, is off or empty.
fn idle(value: &Value) -> bool {
    match value {
        Value::Null | Value::Bool(false) => true,
        Value::String(text) => text.trim().is_empty(),
        Value::Array(list) => list.is_empty(),
        Value::Object(object) => object.is_empty(),
        Value::Bool(true) | Value::Number(_) => false,
    }
}

/// What of a settings file nobody here knows to start nothing. `known`: the fields that do, or that
/// are read for what they start.
fn settings_besides(reader: &mut Reader, agents: &[AgentKind], settings: &Value, known: &[&str], file: &Path) {
    for (name, value) in fields(settings).filter(|(name, value)| !known.contains(&name.as_str()) && !idle(value)) {
        setting(reader, agents, name, value, file);
    }
}

fn setting(reader: &mut Reader, agents: &[AgentKind], name: &str, value: &Value, file: &Path) {
    reader.add(Item { agents, kind: Kind::Setting, name, what: said(value), definition: value.clone(), file, ..Item::default() });
}

/// The fields of what should be an object by name; any other thing there is a setting nobody knows.
fn named<'a>(reader: &mut Reader, agents: &[AgentKind], name: &str, value: &'a Value, file: &Path) -> Vec<(&'a String, &'a Value)> {
    if !value.is_object() && !idle(value) {
        setting(reader, agents, name, value, file);
    }
    fields(value).collect()
}

/// How an agent reads an MCP server.
struct Servers {
    agents: &'static [AgentKind],
    /// What the servers are under, for one that isn't there as it should be.
    key: &'static str,
    /// What turns one off there: only that field, as only that one is looked at. Any other leaves it on.
    off: Option<(&'static str, bool)>,
    /// Whether its type alone says what of it counts.
    by_type: bool,
}

/// The MCP servers `servers` has by name.
fn servers(reader: &mut Reader, how: &Servers, servers: &Value, file: &Path) {
    for (name, server) in named(reader, how.agents, how.key, servers, file) {
        if how.off.is_some_and(|(field, no)| off(server, field, no)) {
            reader.off.push(Off { agents: how.agents, name: name.clone(), server: server.clone(), by_type: how.by_type, file: file.to_owned() });
            continue;
        }
        server_added(reader, how.agents, name, server, how.by_type, file);
    }
}

/// Whether `field` turns `value` off. (Some take the word in any case, and the last of two.)
fn off(value: &Value, field: &str, no: bool) -> bool {
    value[field] == no && fields(value).filter(|(name, _)| plain::folded(name) == field).count() == 1
}

fn server_added(reader: &mut Reader, agents: &[AgentKind], name: &str, server: &Value, by_type: bool, file: &Path) {
    let (what, connects) = server_line(server, by_type);
    reader.add(Item { agents, kind: Kind::Server, name, what, connects, definition: server.clone(), file });
}

/// Hooks by what they wait for, each with the programs it runs (`hooks`), or a program itself.
fn hooks(reader: &mut Reader, agents: &[AgentKind], hooks: &Value, file: &Path) {
    for (event, groups) in named(reader, agents, "hooks", hooks, file) {
        let alone = std::slice::from_ref(groups);
        for group in groups.as_array().map_or(alone, Vec::as_slice) {
            let inner = group["hooks"].as_array();
            // (One that has programs and is one too is both.)
            let itself = Some(group).filter(|group| inner.is_none() || ["command", "url", "prompt"].iter().any(|key| group.get(key).is_some()));
            for hook in inner.into_iter().flatten().chain(itself) {
                let within = inner.is_some() && hook != group;
                let mut around = if within { group.clone() } else { Value::Null };
                if let Some(around) = around.as_object_mut() {
                    around.retain(|name, _| !matches!(name.as_str(), "hooks" | "matcher"));
                }
                let matcher = group["matcher"].as_str().filter(|matcher| !matcher.is_empty() && *matcher != "*");
                let name = matcher.map_or_else(|| event.clone(), |matcher| format!("{event} {matcher}"));
                let (first, mut known) = match ["url", "prompt", "server"].into_iter().find(|key| hook[*key].is_string()) {
                    // (With what it is before it: an address is never taken for a command.)
                    Some(key) if hook["command"].is_null() => (format!("{key}: {}", said(&hook[key])), vec![key]),
                    _ => (command_line(&hook["command"], &hook["args"], &hook["env"]), said_by_line(hook, "env")),
                };
                known.extend(["timeout", "statusMessage"]);
                known.extend(["matcher", "hooks"].into_iter().filter(|_| !within));
                let plain = match hook["type"].as_str() {
                    Some("command") => known[0] == "command",
                    Some("http") => known[0] == "url",
                    Some("prompt" | "agent") => known[0] == "prompt",
                    _ => false,
                };
                known.extend(Some("type").filter(|_| plain));
                let what = std::iter::once(whole(first, hook, &known)).chain(lines(&around, &[])).collect::<Vec<_>>().join("\n");
                reader.add(Item { agents, kind: Kind::Hook, name: &name, what, definition: json!([event, group["matcher"], around, hook]), file, ..Item::default() });
            }
        }
    }
}

/// A plugin, which counts with all that's in its folder. (That can be the whole project.)
fn plugin(reader: &mut Reader, agents: &[AgentKind], name: &str, what: String, definition: Value, root: &Path, file: &Path) {
    let mut covers = Vec::new();
    if root.is_dir() {
        if reader.within().contains(&root) || walk(root, 0, &mut covers).is_err() {
            let all = content::below(root, &reader.within());
            // (All of a project isn't followed while its card is open: it's read again as it's answered.)
            if !reader.within().contains(&root) {
                reader.found.folders.push(root.to_owned());
            }
            return reader.push_whole(Item { agents, kind: Kind::Plugin, name, what, definition, file, ..Item::default() }, all);
        }
    } else {
        covers.push(root.to_owned());
    }
    // (What it's installed with is beside it.)
    covers.extend([root.parent(), root.parent().and_then(Path::parent)].into_iter().flatten()
        .filter(|folder| reader.within().iter().any(|root| folder.starts_with(root) && folder != root)).map(|folder| folder.join("package.json")).filter(|file| file.is_file()));
    covers.sort();
    covers.dedup();
    reader.push(Item { agents, kind: Kind::Plugin, name, what, definition, file, ..Item::default() }, covers, true);
}

/// What an agent that's held is told of these instructions, which it doesn't find itself then.
fn instructions(files: &[PathBuf]) -> String {
    marked(&contents(files))
}

fn contents(files: &[PathBuf]) -> String {
    let said = files.iter().filter_map(|file| {
        let mut said = text(file).ok()??;
        if said.len() > LONGEST_INSTRUCTIONS {
            said.truncate(said.floor_char_boundary(LONGEST_INSTRUCTIONS));
            said.push('…');
        }
        (!said.trim().is_empty()).then(|| format!("Contents of {} (the user's instructions for this folder):\n\n{}", file.display(), said.trim()))
    });
    said.collect::<Vec<_>>().join("\n\n")
}

/// Marked as the project's, so a yes doesn't have the conversation told that they no longer hold
/// (`told::still`).
fn marked(said: &str) -> String {
    let [from, to] = crate::told::PROJECT;
    if said.is_empty() { String::new() } else { format!("{from}\n{said}\n{to}") }
}

/// The `wanted` files in a folder; none where it can't be read whole.
fn listed(folder: &Path, wanted: impl Fn(&Path) -> bool) -> Vec<PathBuf> {
    let mut files = Vec::new();
    if walk(folder, 0, &mut files).is_err() {
        return Vec::new();
    }
    files.retain(|file| wanted(file));
    files
}

/// A skill's or command's text with its commands as plain text: the agent can still run them, as any
/// other.
fn command_text(text: &str) -> String {
    let mut text = text.to_owned();
    // (Until none is left: what's taken away can leave another.)
    while text.contains("```!") || text.contains("!`") {
        text = text.replace("```!", "```").replace("!`", "`");
    }
    text
}
