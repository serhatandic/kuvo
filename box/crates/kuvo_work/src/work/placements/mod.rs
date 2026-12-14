//! Projects from another of your computers put on this one (a sandbox, say), and this computer's
//! own projects given to another: cloned from their remote where this computer can, else copied
//! from the computer they're on, with what's unsaved or unpushed there. Kept in
//! `<home>/box/placements.json`; each runs while it's under way, and one left under way runs
//! again when the box starts.

pub mod model;
pub mod pack;
pub mod project_shown;
pub mod routes;
pub mod source;

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};

use kuvo_peers::{
    directory::ComputerKey,
    project_link::{Answering, Link, Unanswered},
};
use kuvo_wire::keys::{decode_exact, encode};
use serde_json::{Map, Value, json};
use tokio::{sync::watch, task::AbortHandle};

use model::{Changes, Env, FailCode, Failure, How, Kept, Placed, Placement, State, WaitReason, Waiting};
use source::Facts;

use super::{WorkSettings, projects};

/// How long the computer a project's on has to answer what it has of it.
const FACTS_WITHIN: Duration = Duration::from_secs(20);
/// How often waiting placements look again for the computer they wait for.
const LOOK_AGAIN: Duration = Duration::from_secs(30);

/// Why a placement can't be asked for.
#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    /// Not one of the setup's computers, or not a project of its.
    Unknown(String),
    /// This computer itself.
    Here,
    /// What's kept of placements here is from a newer Kuvo Code, or damaged.
    Unreadable,
}

/// The placements on this computer, and this computer's projects as others ask for them.
#[derive(Clone)]
pub struct Placements {
    home: PathBuf,
    settings: WorkSettings,
    link: Arc<OnceLock<Link>>,
    kept: Arc<Mutex<Kept>>,
    /// The kept file is newer or damaged: it's left as it is, and nothing is placed.
    unreadable: bool,
    told: watch::Sender<u64>,
    running: Arc<Mutex<HashMap<String, AbortHandle>>>,
}

fn file(home: &Path) -> PathBuf { home.join("box/placements.json") }

fn placement_id() -> String {
    let mut random = [0u8; 8];
    let _ = getrandom::fill(&mut random);
    format!("plc_{}", hex::encode(random))
}

/// A clone git refused for want of a way in (a key, a sign-in), not for anything else.
fn refused_entry(why: &str) -> bool {
    let why = why.to_lowercase();
    ["permission denied", "publickey", "authentication failed", "could not read username", "terminal prompts disabled", "repository not found", "access denied", "host key verification failed"]
        .iter().any(|said| why.contains(said))
}

impl Placements {
    pub fn new(home: &Path, settings: WorkSettings) -> Self {
        let (kept, unreadable) = match std::fs::read(file(home)) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (Kept::default(), false),
            Err(_) => (Kept::default(), true),
            Ok(bytes) => match serde_json::from_slice::<Kept>(&bytes) {
                Ok(kept) if kept.format_version == 1 => (kept, false),
                _ => (Kept::default(), true),
            },
        };
        Self {
            home: home.to_owned(),
            settings,
            link: Arc::default(),
            kept: Arc::new(Mutex::new(kept)),
            unreadable,
            told: watch::channel(0).0,
            running: Arc::default(),
        }
    }

    /// The peers run: placements under way or waiting go on, and waiting ones look again for the
    /// computer they wait for from time to time.
    pub fn attach(&self, link: Link) -> Option<tokio::task::JoinHandle<()>> {
        if self.link.set(link).is_err() {
            return None;
        }
        let placements = self.clone();
        Some(tokio::spawn(async move {
            loop {
                let again: Vec<String> = placements.all().into_iter()
                    .filter(|p| p.state.busy() || (p.state == State::Waiting && placements.reachable(&p.from)))
                    .map(|p| p.id).collect();
                for id in again { placements.run(&id); }
                tokio::time::sleep(LOOK_AGAIN).await;
            }
        }))
    }

    /// The Vault's keys or grants changed: those waiting for a key try again.
    pub fn keys_changed(&self) {
        for placement in self.all() {
            if placement.state == State::Waiting && placement.waiting.as_ref().is_some_and(|w| w.reason == WaitReason::NoKey) {
                self.run(&placement.id);
            }
        }
    }

    fn reachable(&self, from: &str) -> bool {
        let (Some(link), Some(key)) = (self.link.get(), decode_exact::<32>(from)) else { return false };
        link.reachable(&key)
    }

    pub fn all(&self) -> Vec<Placement> {
        self.kept.lock().map(|kept| kept.placements.clone()).unwrap_or_default()
    }

    pub fn get(&self, id: &str) -> Option<Placement> {
        self.all().into_iter().find(|p| p.id == id)
    }

    /// Changes are told through this (a counter).
    pub fn changed(&self) -> watch::Receiver<u64> { self.told.subscribe() }

    fn save(&self, kept: &Kept) {
        if self.unreadable { return; }
        if let Ok(bytes) = serde_json::to_vec_pretty(kept) {
            let _ = std::fs::create_dir_all(self.home.join("box"));
            let _ = kuvo_store::files::write_atomic(&file(&self.home), &bytes);
        }
    }

    /// Changes `id`'s placement, keeps it and tells it. None if it's gone.
    fn update(&self, id: &str, change: impl FnOnce(&mut Placement)) -> Option<Placement> {
        let changed = {
            let mut kept = self.kept.lock().ok()?;
            let placement = kept.placements.iter_mut().find(|p| p.id == id)?;
            change(placement);
            let changed = placement.clone();
            self.save(&kept);
            changed
        };
        self.told.send_modify(|count| *count += 1);
        Some(changed)
    }

    /// `from`'s project at `source` put here: the one already asked for (synced again if it's
    /// ready), else a new one. `remote`: where it's cloned from, as listed there.
    pub fn place(&self, from: &str, source: &str, remote: Option<String>) -> Result<Placement, Refused> {
        if self.unreadable { return Err(Refused::Unreadable); }
        let link = self.link.get();
        let key = decode_exact::<32>(from).ok_or_else(|| Refused::Unknown("There's no such computer in this setup.".into()))?;
        if let Some(link) = link {
            let view = link.reader().view();
            if view.roster.here == Some(key) { return Err(Refused::Here); }
            if view.roster.member(&key).is_none() { return Err(Refused::Unknown("There's no such computer in this setup.".into())); }
        }
        let remote = remote.filter(|remote| kuvo_services::git::remote::cloneable(remote));
        let existing = self.all().into_iter().find(|p| p.from == from && p.source == source);
        let placement = match existing {
            Some(placement) => self.update(&placement.id, |p| {
                if remote.is_some() { p.remote = remote.clone(); }
                if !p.state.busy() { p.state = State::Checking; p.error = None; p.waiting = None; }
            }).unwrap_or(placement),
            None => {
                let name = Path::new(source).file_name().map_or_else(|| "project".into(), |n| n.to_string_lossy().into_owned());
                let placement = Placement {
                    id: placement_id(), from: from.to_owned(), source: source.to_owned(), name, remote,
                    directory: None, how: None, state: State::Checking, progress: None, waiting: None,
                    from_checked: false, current: None, behind_reason: None, env: Env::default(),
                    error: None, placed: None, env_only: false,
                };
                if let Ok(mut kept) = self.kept.lock() {
                    kept.placements.push(placement.clone());
                    self.save(&kept);
                }
                self.told.send_modify(|count| *count += 1);
                placement
            }
        };
        self.run(&placement.id);
        Ok(placement)
    }

    /// Tries `id` again from where it is.
    pub fn retry(&self, id: &str) -> Option<Placement> {
        let placement = self.update(id, |p| if !p.state.busy() { p.state = State::Checking; p.error = None; p.waiting = None; })?;
        self.run(id);
        Some(placement)
    }

    /// Stops `id` where it is.
    pub fn cancel(&self, id: &str) -> Option<Placement> {
        if let Some(running) = self.running.lock().ok().and_then(|mut running| running.remove(id)) { running.abort(); }
        self.update(id, |p| if p.state != State::Ready { p.state = State::Cancelled; p.progress = None; })
    }

    /// The `.env` files, sent now (the person said yes on the computer they're on).
    pub fn env_now(&self, id: &str) -> Option<Placement> {
        let placement = self.update(id, |p| { p.env_only = p.state == State::Ready; p.env.asked = true; if !p.state.busy() { p.state = State::Checking; } })?;
        self.run(id);
        Some(placement)
    }

    fn run(&self, id: &str) {
        let Ok(mut running) = self.running.lock() else { return };
        if running.get(id).is_some_and(|task| !task.is_finished()) { return; }
        let (placements, id_owned) = (self.clone(), id.to_owned());
        let task = tokio::spawn(async move {
            placements.work(&id_owned).await;
            if let Ok(mut running) = placements.running.lock() { running.remove(&id_owned); }
        });
        running.insert(id.to_owned(), task.abort_handle());
    }

    /// Where a new project called `name` goes here: in the projects folder (your home's Projects
    /// while there's none), under a name that's free.
    fn new_folder(&self, name: &str) -> PathBuf {
        let root = self.settings.projects_folder().unwrap_or_else(|| self.settings.account().join("Projects"));
        let free = |folder: &Path| !folder.exists() || std::fs::read_dir(folder).is_ok_and(|mut entries| entries.next().is_none());
        let first = root.join(name);
        if free(&first) { return first; }
        (2..).map(|n| root.join(format!("{name}-{n}"))).find(|folder| free(folder)).unwrap_or(first)
    }

    async fn ask_facts(&self, placement: &Placement) -> Option<Facts> {
        let link = self.link.get()?;
        let key = decode_exact::<32>(&placement.from)?;
        match link.ask(key, json!({"facts": {"directory": placement.source}}), FACTS_WITHIN).await {
            Ok(answer) => serde_json::from_value::<Option<Facts>>(answer.get("facts").cloned().unwrap_or(Value::Null)).ok().flatten(),
            Err(_) => None,
        }
    }

    async fn work(&self, id: &str) {
        let Some(placement) = self.get(id) else { return };
        if !placement.state.busy() && placement.state != State::Waiting { return; }
        self.update(id, |p| { p.state = State::Checking; p.progress = None; });
        let facts = self.ask_facts(&placement).await;
        let checked = facts.is_some();
        if let Some(facts) = &facts {
            self.update(id, |p| {
                p.from_checked = true;
                p.name.clone_from(&facts.name);
                if facts.remote.is_some() { p.remote.clone_from(&facts.remote); }
                p.env.found.clone_from(&facts.env);
                if facts.copy_env.is_some() { p.env.asked = true; }
            });
        }
        let placement = self.get(id).unwrap_or(placement);
        let here = placement.directory.as_deref().map(PathBuf::from).filter(|folder| folder.is_dir());
        match here {
            Some(folder) => self.sync(&placement, &folder, facts.as_ref()).await,
            None => self.first(&placement, facts.as_ref(), checked).await,
        }
        if let (Some(facts), Some(placement)) = (&facts, self.get(id))
            && placement.state == State::Ready && !facts.env.is_empty() && facts.copy_env.is_none()
            && let (Some(link), Some(key)) = (self.link.get(), decode_exact::<32>(&placement.from))
        {
            // (Unasked when it ended: not asked again for the next one, unless the person says.)
            let _ = link.ask(key, json!({"envDecided": {"directory": placement.source, "copy": false}}), FACTS_WITHIN).await;
        }
    }

    /// Its first time here: cloned where it can be, else copied.
    async fn first(&self, placement: &Placement, facts: Option<&Facts>, checked: bool) {
        let id = &placement.id;
        let remote = facts.and_then(|f| f.remote.clone()).or_else(|| placement.remote.clone());
        let clean = facts.is_some_and(|f| f.git && !f.dirty && !f.unpushed);
        if let Some(remote) = remote.as_deref().filter(|_| clean || !checked) {
            match self.clone_here(placement, remote).await {
                Ok(()) => return,
                Err(why) if !checked => {
                    let reason = refused_entry(&why).then_some(WaitReason::NoKey);
                    self.update(id, |p| match reason {
                        Some(reason) => { p.state = State::Waiting; p.waiting = Some(Waiting { computer: p.from.clone(), reason }); }
                        None => { p.state = State::Failed; p.error = Some(Failure { code: FailCode::CloneFailed, message: why.clone() }); }
                    });
                    return;
                }
                // (The computer it's on answered: copied from there instead.)
                Err(_) => {}
            }
        }
        if !checked {
            self.update(id, |p| { p.state = State::Waiting; p.waiting = Some(Waiting { computer: p.from.clone(), reason: WaitReason::NoRemoteAndMacAway }); });
            return;
        }
        self.copy_here(placement, facts).await;
    }

    async fn clone_here(&self, placement: &Placement, remote: &str) -> Result<(), String> {
        let folder = self.new_folder(&placement.name);
        self.update(&placement.id, |p| { p.state = State::Cloning; p.how = Some(How::Clone); p.directory = Some(folder.to_string_lossy().into_owned()); });
        let mut given = Map::new();
        given.insert("name".into(), json!(placement.name));
        given.insert("folder".into(), json!(folder.to_string_lossy()));
        given.insert("clone".into(), json!(remote));
        match projects::make_project(&given, None, &self.settings, &self.home).await {
            Ok(_) => {
                self.placed_from(&folder, placement);
                let head = projects::git(&folder, &["rev-parse", "--verify", "--quiet", "HEAD"], &[]).await;
                self.update(&placement.id, |p| {
                    p.state = State::Ready; p.progress = None; p.error = None; p.waiting = None;
                    p.current = p.from_checked.then_some(true);
                    p.behind_reason = None;
                    p.placed = Some(Placed { head, files: Default::default() });
                });
                Ok(())
            }
            Err((_, why)) => {
                self.update(&placement.id, |p| { p.directory = None; p.how = None; });
                Err(why)
            }
        }
    }

    /// Copied from the computer it's on (with what's unsaved or unpushed there).
    async fn copy_here(&self, placement: &Placement, _facts: Option<&Facts>) {
        self.update(&placement.id, |p| {
            p.state = State::Failed;
            p.error = Some(Failure { code: FailCode::CopyFailed, message: "Copying from another computer isn't here yet.".into() });
        });
    }

    /// It's here already: brought up to date where nothing of its own here would be lost.
    async fn sync(&self, placement: &Placement, folder: &Path, facts: Option<&Facts>) {
        let id = &placement.id;
        let Some(facts) = facts else {
            // (Its computer is away: it stays as it is.)
            self.update(id, |p| { p.state = State::Ready; p.current = None; });
            return;
        };
        let head = projects::git(folder, &["rev-parse", "--verify", "--quiet", "HEAD"], &[]).await;
        let dirty = projects::git(folder, &["status", "--porcelain", "--untracked-files=normal"], &[]).await.is_none_or(|s| !s.is_empty());
        if head.is_some() && head == facts.head && !facts.dirty {
            self.update(id, |p| { p.state = State::Ready; p.current = Some(true); p.behind_reason = None; });
            return;
        }
        let placed = placement.placed.as_ref().and_then(|placed| placed.head.clone());
        let moved_here = head.is_some() && head != placed;
        if dirty || moved_here {
            self.update(id, |p| { p.state = State::Ready; p.current = Some(false); p.behind_reason = Some("has_own_changes".into()); });
            return;
        }
        if facts.remote.is_some() && !facts.unpushed && !facts.dirty && let Some(target) = &facts.head {
            self.update(id, |p| p.state = State::Updating);
            let fetched = projects::reach_remote(&["fetch", "--quiet", "origin"], Some(folder), folder, &self.home).await;
            let merged = fetched.is_none() && projects::git(folder, &["merge", "--ff-only", "--quiet", target], &[]).await.is_some();
            if merged {
                self.update(id, |p| { p.state = State::Ready; p.current = Some(true); p.behind_reason = None; p.placed = Some(Placed { head: Some(target.clone()), files: Default::default() }); });
                return;
            }
        }
        self.copy_here(placement, Some(facts)).await;
    }

    /// Notes in this computer's projects where `folder` came from.
    fn placed_from(&self, folder: &Path, placement: &Placement) {
        let directory = folder.to_string_lossy().into_owned();
        let _ = kuvo_services::git::change_projects(&self.home, |projects| {
            if let Some(project) = projects.iter_mut().find(|each| each.get("directory").and_then(Value::as_str) == Some(directory.as_str())) {
                project.insert("placedFrom".into(), json!({"computer": placement.from, "directory": placement.source}));
            }
        });
    }

    /// What changed here since `placement` was placed.
    pub async fn changes(&self, placement: &Placement) -> Option<Changes> {
        if placement.state != State::Ready { return None; }
        let folder = PathBuf::from(placement.directory.as_deref()?);
        let since = placement.placed.as_ref()?.head.clone()?;
        let commits = projects::git(&folder, &["rev-list", "--count", &format!("{since}..HEAD")], &[]).await?.parse().ok()?;
        let mut files: std::collections::BTreeSet<String> = projects::git(&folder, &["diff", "--name-only", &since, "HEAD"], &[]).await.unwrap_or_default().lines().map(str::to_owned).collect();
        let status = projects::git(&folder, &["status", "--porcelain", "--untracked-files=normal"], &[]).await.unwrap_or_default();
        files.extend(status.lines().filter_map(|line| line.get(3..)).map(str::to_owned));
        Some(Changes { commits, files: files.len() as u64 })
    }

    /// The names a placement's words use, as this computer reads them.
    fn names(&self, placement: &Placement) -> (String, String) {
        let titled = if self.settings.is_mac() { "This Mac" } else if cfg!(windows) { "This PC" } else { "This computer" };
        let Some(link) = self.link.get() else { return (titled.into(), "the other computer".into()) };
        let view = link.reader().view();
        let here = Some(view.roster.name.clone()).filter(|name| !name.is_empty()).unwrap_or_else(|| titled.into());
        let from = decode_exact::<32>(&placement.from).and_then(|key| {
            if view.roster.here == Some(key) { return Some(titled.to_owned()); }
            view.roster.member(&key).map(|member| member.name.clone())
        });
        (here, from.unwrap_or_else(|| "the other computer".into()))
    }

    /// `placement` as a client reads it.
    pub fn shown(&self, placement: &Placement, changes: Option<Changes>, brought_current: bool) -> Value {
        let (here, from) = self.names(placement);
        placement.told(changes, brought_current, project_shown::Names { here: &here, from: &from })
    }

    /// Every placement here as a client reads it.
    pub async fn told(&self) -> Vec<Value> {
        let mut told = Vec::new();
        for placement in self.all() {
            let changes = self.changes(&placement).await;
            told.push(self.shown(&placement, changes, false));
        }
        told
    }

    /// `id`'s placement as a client reads it.
    pub async fn told_one(&self, id: &str) -> Option<Value> {
        let placement = self.get(id)?;
        let changes = self.changes(&placement).await;
        Some(self.shown(&placement, changes, false))
    }

    /// What another computer asks of this one's projects, or of a placement here.
    async fn answer(&self, from: ComputerKey, ask: Value) -> Result<Value, String> {
        let from = encode(&from);
        if let Some(asked) = ask.get("facts") {
            let directory = asked["directory"].as_str().ok_or("Name the folder.")?;
            let facts = source::facts(&self.home, directory).await;
            return Ok(json!({"facts": facts}));
        }
        if let Some(decided) = ask.get("envDecided") {
            let directory = decided["directory"].as_str().ok_or("Name the folder.")?;
            let copy = decided["copy"].as_bool().ok_or("Say whether.")?;
            // (Only an unasked one: the person's own word stays.)
            self.set_copy_env(directory, copy, true);
            return Ok(json!({}));
        }
        if let Some(action) = ask.get("action") {
            let id = action["placement"].as_str().ok_or("Name the placement.")?;
            let placement = self.get(id).filter(|p| p.from == from).ok_or("There's no such project here.")?;
            let done = match action["action"].as_str() {
                Some("retry") => self.retry(&placement.id),
                Some("cancel") => self.cancel(&placement.id),
                Some("env") => self.env_now(&placement.id),
                _ => return Err("There's no such action.".into()),
            };
            return Ok(json!({"placement": done.map(|p| self.shown(&p, None, false))}));
        }
        Err("This computer doesn't know that question.".into())
    }

    /// Records whether `directory`'s `.env`-style files may be copied. `only_unasked`: not over
    /// what the person said.
    pub fn set_copy_env(&self, directory: &str, copy: bool, only_unasked: bool) -> bool {
        kuvo_services::git::change_projects(&self.home, |projects| {
            let Some(project) = projects.iter_mut().find(|each| each.get("directory").and_then(Value::as_str) == Some(directory) && each.get("removed").is_none()) else { return false };
            if only_unasked && project.contains_key("copyEnv") { return false; }
            project.insert("copyEnv".into(), json!(copy));
            true
        }).unwrap_or(false)
    }

    /// The person's action on a placement on `computer` (this one, or another of theirs).
    pub async fn act(&self, computer: &str, id: &str, action: &str, copy: Option<bool>) -> Result<Value, (u16, String)> {
        let link = self.link.get();
        let here = link.and_then(|link| link.reader().view().roster.here).map(|key| encode(&key));
        if action == "copy_env" {
            let copy = copy.ok_or((400, "Say whether (copy).".to_owned()))?;
            // (Said on the computer the project's on: its own word, kept there.)
            let placement = if here.as_deref() == Some(computer) { self.get(id) } else { None };
            let source = match &placement { Some(p) => p.source.clone(), None => self.remote_source(computer, id).await? };
            self.set_copy_env(&source, copy, false);
            if !copy { return Ok(json!({"placement": Value::Null})); }
            return self.forward(computer, here.as_deref(), id, "env").await;
        }
        if !matches!(action, "retry" | "cancel") { return Err((400, "There's no such action.".into())); }
        self.forward(computer, here.as_deref(), id, action).await
    }

    async fn remote_source(&self, computer: &str, id: &str) -> Result<String, (u16, String)> {
        let answer = self.forward(computer, None, id, "look").await.ok();
        answer.and_then(|a| a["placement"]["source"].as_str().map(str::to_owned)).ok_or((404, "There's no such project there.".into()))
    }

    async fn forward(&self, computer: &str, here: Option<&str>, id: &str, action: &str) -> Result<Value, (u16, String)> {
        if here == Some(computer) {
            let done = match action { "retry" => self.retry(id), "cancel" => self.cancel(id), "env" => self.env_now(id), _ => self.get(id) };
            return done.map(|p| json!({"placement": self.shown(&p, None, false)})).ok_or((404, "There's no such project here.".into()));
        }
        let link = self.link.get().ok_or((503, "This computer isn't connected to your others yet.".to_owned()))?;
        let key = decode_exact::<32>(computer).ok_or((404, "There's no such computer in this setup.".to_owned()))?;
        let asked = json!({"action": {"placement": id, "action": if action == "look" { "look" } else { action }}});
        match link.ask(key, asked, FACTS_WITHIN).await {
            Ok(answer) => Ok(answer),
            Err(Unanswered::Refused(why)) => Err((409, why)),
            Err(Unanswered::Older) => Err((409, "That computer needs a newer Kuvo Code.".into())),
            Err(_) => Err((503, "That computer isn't answering.".into())),
        }
    }
}

/// This computer's projects as others ask for them.
pub struct Given(pub Placements);

impl kuvo_peers::project_link::Source for Given {
    fn answer(&self, from: ComputerKey, ask: Value) -> Answering<'_, Result<Value, String>> {
        Box::pin(async move {
            if ask.get("action").and_then(|a| a["action"].as_str()) == Some("look") {
                let id = ask["action"]["placement"].as_str().unwrap_or_default();
                let mine = self.0.get(id).filter(|p| p.from == encode(&from));
                return Ok(json!({"placement": mine.map(|p| self.0.shown(&p, None, false))}));
            }
            self.0.answer(from, ask).await
        })
    }

    fn chunk(&self, _from: ComputerKey, _pack: String, _offset: u64, _len: u32) -> Answering<'_, std::io::Result<Vec<u8>>> {
        Box::pin(async { Err(std::io::Error::other("There's no such pack here.")) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn placements(home: &Path) -> Placements {
        Placements::new(home, WorkSettings::new(home, &home.join("account"), false))
    }

    async fn settled(placements: &Placements, id: &str) -> Placement {
        let mut changed = placements.changed();
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let placement = placements.get(id).unwrap();
                if !placement.state.busy() { return placement; }
                changed.changed().await.unwrap();
            }
        }).await.unwrap()
    }

    #[tokio::test]
    async fn a_project_with_nothing_to_clone_from_waits_while_its_computer_is_away_and_is_kept() {
        let home = tempfile::tempdir().unwrap();
        let from = encode(&[7u8; 32]);
        let here = placements(home.path());
        let placement = here.place(&from, "/Users/someone/app", None).unwrap();
        assert_eq!(placement.state, State::Checking);
        let waiting = settled(&here, &placement.id).await;
        assert_eq!(waiting.state, State::Waiting);
        assert_eq!(waiting.waiting, Some(Waiting { computer: from.clone(), reason: WaitReason::NoRemoteAndMacAway }));
        assert!(!waiting.from_checked);
        // Asked again: the same placement, not a second one.
        let again = here.place(&from, "/Users/someone/app", None).unwrap();
        assert_eq!(again.id, placement.id);
        settled(&here, &placement.id).await;
        let kept = placements(home.path()).all();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].state, State::Waiting);
    }

    #[tokio::test]
    async fn a_kept_file_from_a_newer_kuvo_is_left_as_it_is() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join("box")).unwrap();
        let newer = br#"{"formatVersion":2,"placements":[]}"#;
        std::fs::write(file(home.path()), newer).unwrap();
        let here = placements(home.path());
        assert_eq!(here.place(&encode(&[7u8; 32]), "/Users/someone/app", None).unwrap_err(), Refused::Unreadable);
        assert_eq!(std::fs::read(file(home.path())).unwrap(), newer);
    }

    #[tokio::test]
    async fn cancelled_stays_cancelled_and_retry_runs_it_again() {
        let home = tempfile::tempdir().unwrap();
        let here = placements(home.path());
        let placement = here.place(&encode(&[7u8; 32]), "/Users/someone/app", None).unwrap();
        settled(&here, &placement.id).await;
        assert_eq!(here.cancel(&placement.id).unwrap().state, State::Cancelled);
        assert_eq!(placements(home.path()).get(&placement.id).unwrap().state, State::Cancelled);
        here.retry(&placement.id).unwrap();
        assert_eq!(settled(&here, &placement.id).await.state, State::Waiting);
    }

    #[test]
    fn only_a_refused_way_in_waits_for_a_key() {
        for said in ["git@github.com: Permission denied (publickey).", "remote: Repository not found.",
            "fatal: could not read Username for 'https://github.com': terminal prompts disabled"] {
            assert!(refused_entry(said), "{said}");
        }
        for said in ["fatal: unable to access: Could not resolve host: github.com", "git took too long"] {
            assert!(!refused_entry(said), "{said}");
        }
    }
}
