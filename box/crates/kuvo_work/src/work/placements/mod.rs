//! Projects from another of your computers put on this one (any two of them), and this computer's
//! own projects given to another: cloned from their remote where this computer can, else copied
//! from the computer they're on, with what's unsaved or unpushed there. Kept in
//! `<home>/box/placements.json`; each runs while it's under way, and one left under way runs
//! again when the box starts.

pub mod bring_back;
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
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::{sync::watch, task::AbortHandle};

use futures_util::{StreamExt, stream::FuturesOrdered};
use model::{Changes, Env, FailCode, Failure, How, Kept, Placed, Placement, State, WaitReason, Waiting};
use source::Facts;

use super::{WorkSettings, projects};

/// The feature of `GET kuvo/projects/startable`.
pub const STARTABLE: &str = "projects.startable";

/// How long the computer a project's on has to answer what it has of it.
const FACTS_WITHIN: Duration = Duration::from_secs(20);
/// How often waiting placements look again for the computer they wait for.
const LOOK_AGAIN: Duration = Duration::from_secs(30);
/// How long the computer a project's on has to pack it (a big repository takes a while).
const PACK_WITHIN: Duration = Duration::from_secs(15 * 60);
/// How long one chunk of a pack may take.
const CHUNK_WITHIN: Duration = Duration::from_secs(30);
/// Chunks asked for at once: at most this many are on their way, well under what the relay holds
/// for a computer before it holds back the one sending (a big copy never crowds out the rest).
const WINDOW: usize = 8;
/// Times a chunk is asked for again before the computer it's on is taken to be away.
const CHUNK_TRIES: u32 = 4;
/// What waited for a placement is let go this many times, this far apart, while its session's
/// coding agent isn't there yet.
const RELEASE_TRIES: u32 = 120;
const RELEASE_AGAIN: Duration = Duration::from_secs(5);
/// A first clone or copy may only touch the folder it reserved while it is still empty.
const FOLDER_HAS_WORK: &str = "the folder has work in it now, so nothing was changed there";

/// Written into the staging folder just before the staged result is renamed into its reserved
/// folder: a restart after the move can finish registering the exact result instead of failing.
#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Moved {
    folder: String,
    how: How,
    placed: Placed,
    #[serde(default)]
    env_copied: bool,
}

/// Why a placement can't be asked for.
#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    /// Not one of the setup's computers, or not a project of its.
    Unknown(String),
    /// This computer itself.
    Here,
    /// What's kept of placements here is from a newer Kuvo Code, or damaged.
    Unreadable,
    /// This computer doesn't know its setup's computers yet (it's starting).
    NotYet,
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
    /// The engine, for the sessions whose messages waited for a placement.
    engine: Arc<OnceLock<kuvo_engine::Engine>>,
}

fn file(home: &Path) -> PathBuf { home.join("box/placements.json") }

/// The sessions whose messages wait for a placement, as kept: read as the box starts, before
/// the placements run ([`kuvo_engine::Engine::hold_until_placed`]).
pub fn held_sessions(home: &Path) -> Vec<String> {
    let Ok(bytes) = std::fs::read(file(home)) else { return Vec::new() };
    let Ok(kept) = serde_json::from_slice::<Kept>(&bytes) else { return Vec::new() };
    kept.placements.into_iter().filter(Placement::holds).flat_map(|p| p.sessions).collect()
}

/// What the computer a project's on said of it.
enum Asked {
    Facts(Facts),
    /// It answered: it has no such project.
    NoSuchProject,
    /// No answer (it's away, or too slow).
    Unanswered,
}

/// Whether the look-again loop runs `placement` now: under way (the box started again), or
/// waiting for the computer it's on, which is back. One waiting for a key waits for the Vault.
fn looks_again(placement: &Placement, reachable: impl FnOnce() -> bool) -> bool {
    placement.state.busy()
        || placement.state == State::Waiting
            && placement.waiting.as_ref().is_none_or(|w| w.reason == WaitReason::ComputerAway)
            && reachable()
}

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
            engine: Arc::default(),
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
                    .filter(|p| looks_again(p, || placements.reachable(&p.from)))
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
        let (changed, held) = {
            let mut kept = self.kept.lock().ok()?;
            let placement = kept.placements.iter_mut().find(|p| p.id == id)?;
            let held = placement.holds();
            change(placement);
            let changed = placement.clone();
            self.save(&kept);
            (changed, held)
        };
        self.told.send_modify(|count| *count += 1);
        if held && !changed.holds() {
            self.release(changed.sessions.clone());
        }
        Some(changed)
    }

    /// The engine its sessions' messages wait in: those that waited for a placement that's here
    /// now go (as the box starts, too).
    pub fn attach_engine(&self, engine: kuvo_engine::Engine) {
        if self.engine.set(engine).is_err() { return; }
        for placement in self.all().into_iter().filter(|p| !p.holds()) {
            self.release(placement.sessions);
        }
    }

    /// What waited for their project goes, for each of `sessions`: tried again for a while where
    /// its coding agent isn't there yet (the box is starting).
    fn release(&self, sessions: Vec<String>) {
        let Some(engine) = self.engine.get().cloned() else { return };
        if sessions.is_empty() { return; }
        // (Each on its own: one whose agent isn't there yet never keeps the others waiting.)
        for session in sessions {
            let (engine, places) = (engine.clone(), self.clone());
            tokio::spawn(async move {
                for _ in 0..RELEASE_TRIES {
                    use kuvo_engine::ProjectPlaces as _;
                    // A retry took the placement again: it holds the messages until it ends,
                    // and that later end releases them.
                    if places.holds(&session) { break; }
                    if matches!(engine.project_ready(&session).await, Ok(true)) { break; }
                    tokio::time::sleep(RELEASE_AGAIN).await;
                }
            });
        }
    }

    /// The folder `id` goes in here, decided (and made, empty) once: its sessions start in it
    /// before it's there.
    fn reserve(&self, id: &str) -> Option<PathBuf> {
        let placement = self.get(id)?;
        let folder = match placement.directory.as_deref() {
            Some(folder) => PathBuf::from(folder),
            None => self.new_folder(&placement.name),
        };
        std::fs::create_dir_all(&folder).ok()?;
        let shown = folder.to_string_lossy().into_owned();
        self.update(id, |p| p.directory = Some(shown));
        Some(folder)
    }

    /// Whether `folder` is empty or not there yet (a Finder `.DS_Store` alone doesn't count).
    fn empty(folder: &Path) -> bool {
        match std::fs::read_dir(folder) {
            Ok(mut entries) => entries.all(|entry| {
                entry.is_ok_and(|entry| entry.file_name() == ".DS_Store")
            }),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
            Err(_) => false,
        }
    }

    /// This computer's projects as another sees them for a start there: `{name, directory,
    /// placedFrom}`, by name.
    fn own_projects(&self) -> Vec<Value> {
        let mut listed: Vec<Value> = kuvo_services::git::read_projects(&self.home).unwrap_or_default().into_iter()
            .filter(|each| each.get("removed").is_none())
            .filter_map(|each| {
                let directory = each.get("directory")?.as_str()?.to_owned();
                let name = each.get("name").and_then(Value::as_str).map(str::to_owned)
                    .or_else(|| Path::new(&directory).file_name().map(|n| n.to_string_lossy().into_owned()))
                    .unwrap_or_else(|| "project".into());
                Some(json!({"name": name, "directory": directory, "placedFrom": each.get("placedFrom").cloned().unwrap_or(Value::Null)}))
            })
            .collect();
        listed.sort_by(|a, b| a["name"].as_str().unwrap_or_default().to_lowercase().cmp(&b["name"].as_str().unwrap_or_default().to_lowercase()));
        listed
    }

    /// The projects a session can be started in on `computer` (`GET kuvo/projects/startable`):
    /// its own, then this computer's it has none of yet. An error: (status, why).
    pub async fn startable(&self, computer: &str) -> Result<Vec<Value>, (u16, String)> {
        let link = self.link.get().ok_or((503, "This computer is still starting: try again in a moment.".to_owned()))?;
        let here = link.reader().view().roster.here.ok_or((503, "This computer is still starting: try again in a moment.".to_owned()))?;
        let here_key = encode(&here);
        let own = self.own_projects();
        let row = |project: &Value, on: &str| json!({
            "name": project["name"], "computer": on, "directory": project["directory"],
            "start": project["directory"], "placed": project["placedFrom"].is_object(),
        });
        if computer == here_key || computer == "here" {
            return Ok(own.iter().map(|project| row(project, &here_key)).collect());
        }
        let key = decode_exact::<32>(computer).filter(|key| link.reader().view().roster.member(key).is_some())
            .ok_or((404, "There's no such computer in this setup.".to_owned()))?;
        if !link.reachable(&key) {
            return Err((503, "That computer isn't answering now.".to_owned()));
        }
        let theirs = link.ask(key, json!({"projects": {}}), FACTS_WITHIN).await
            .map_err(|_| (503, "That computer isn't answering now.".to_owned()))?;
        let theirs = theirs["projects"].as_array().cloned().unwrap_or_default();
        let mut rows: Vec<Value> = theirs.iter().map(|project| row(project, computer)).collect();
        for project in &own {
            let directory = project["directory"].as_str().unwrap_or_default();
            // (One put there already is its row there: never twice.)
            let there = theirs.iter().any(|t| t["placedFrom"]["computer"] == here_key.as_str() && t["placedFrom"]["directory"] == directory);
            if there { continue; }
            let mut start = json!({"from": here_key, "source": directory});
            if let Some(remote) = kuvo_services::git::remote::of(Path::new(directory)) { start["remote"] = json!(remote); }
            rows.push(json!({"name": project["name"], "computer": here_key, "directory": directory, "start": start, "placed": false}));
        }
        Ok(rows)
    }

    /// Tells `tell` (a session, and its folder) of every change to the placement a session here
    /// works in, at most twice a second, for as long as it runs.
    pub async fn tell_sessions(self, tell: impl Fn(&str, Option<String>) + Send + 'static) {
        let mut changed = self.changed();
        let mut last: HashMap<String, Value> = HashMap::new();
        loop {
            for placement in self.all() {
                let now = serde_json::to_value(&placement).unwrap_or_default();
                if last.get(&placement.id) == Some(&now) { continue; }
                last.insert(placement.id.clone(), now);
                for session in &placement.sessions {
                    tell(session, placement.directory.clone());
                }
            }
            tokio::time::sleep(routes::TOLD_EVERY).await;
            if changed.changed().await.is_err() { return; }
        }
    }

    /// The project a session here works in, as its page tells it; none for one that isn't in a
    /// placement.
    pub async fn session_project(&self, session: &str) -> Option<Value> {
        let placement = self.all().into_iter().find(|p| p.sessions.iter().any(|s| s == session))?;
        let told = self.told_one(&placement.id).await?;
        let here = self.link.get().and_then(|link| link.reader().view().roster.here).map(|key| encode(&key));
        let mut project = serde_json::Map::new();
        for field in ["state", "progress", "waiting", "error", "env", "changes", "shown", "directory"] {
            project.insert(field.into(), told.get(field).cloned().unwrap_or(Value::Null));
        }
        project.insert("computer".into(), json!(here.unwrap_or_else(|| "here".into())));
        project.insert("placement".into(), json!(placement.id));
        project.insert("from".into(), json!(placement.from));
        project.insert("bringBack".into(), self.placement_bring_told(&placement));
        Some(Value::Object(project))
    }

    /// Progress is told, but not kept: it's only for now.
    fn progress(&self, id: &str, done: u64, total: Option<u64>) {
        if let Ok(mut kept) = self.kept.lock()
            && let Some(placement) = kept.placements.iter_mut().find(|p| p.id == id)
        {
            placement.progress = Some(model::Progress { done_bytes: done, total_bytes: total });
        }
        self.told.send_modify(|count| *count += 1);
    }

    /// `from`'s project at `source` put here: the one already asked for (synced again if it's
    /// ready), else a new one. `remote`: where it's cloned from, as listed there.
    pub fn place(&self, from: &str, source: &str, remote: Option<String>) -> Result<Placement, Refused> {
        if self.unreadable { return Err(Refused::Unreadable); }
        let key = decode_exact::<32>(from).ok_or_else(|| Refused::Unknown("There's no such computer in this setup.".into()))?;
        // (Only once this computer knows its setup's computers: never on a word it can't check.)
        let link = self.link.get().ok_or(Refused::NotYet)?;
        let view = link.reader().view();
        let Some(here) = view.roster.here else { return Err(Refused::NotYet) };
        if here == key { return Err(Refused::Here); }
        if view.roster.member(&key).is_none() { return Err(Refused::Unknown("There's no such computer in this setup.".into())); }
        Ok(self.place_member(from, source, remote))
    }

    /// [`Placements::place`], for a computer known to be one of the setup's.
    fn place_member(&self, from: &str, source: &str, remote: Option<String>) -> Placement {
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
                    error: None, placed: None, env_only: false, pulling: None, sessions: Vec::new(),
                    bringing: None, brought: None, bring_back: None,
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
        placement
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
        let placement = self.update(id, |p| if p.state != State::Ready { p.state = State::Cancelled; p.progress = None; p.pulling = None; })?;
        if placement.state == State::Cancelled {
            self.remove_staging(&placement);
        }
        Some(placement)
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
        // (The name is the other computer's: never a path, only a name in the projects folder.)
        let name: String = name.chars()
            .map(|ch| if matches!(ch, '/' | '\\' | ':') || ch.is_control() { '-' } else { ch })
            .take(100).collect();
        let name = name.trim().trim_matches('.').trim();
        let name = if name.is_empty() { "project" } else { name };
        let free = |folder: &Path| !folder.exists() || std::fs::read_dir(folder).is_ok_and(|mut entries| entries.next().is_none());
        let first = root.join(name);
        if free(&first) { return first; }
        (2..).map(|n| root.join(format!("{name}-{n}"))).find(|folder| free(folder)).unwrap_or(first)
    }

    async fn ask_facts(&self, placement: &Placement) -> Asked {
        let (Some(link), Some(key)) = (self.link.get(), decode_exact::<32>(&placement.from)) else { return Asked::Unanswered };
        match link.ask(key, json!({"facts": {"directory": placement.source}}), FACTS_WITHIN).await {
            Ok(answer) => match serde_json::from_value::<Option<Facts>>(answer.get("facts").cloned().unwrap_or(Value::Null)) {
                Ok(Some(facts)) => Asked::Facts(facts),
                Ok(None) => Asked::NoSuchProject,
                Err(_) => Asked::Unanswered,
            },
            Err(_) => Asked::Unanswered,
        }
    }

    async fn work(&self, id: &str) {
        let Some(placement) = self.get(id) else { return };
        if !placement.state.busy() && placement.state != State::Waiting { return; }
        self.update(id, |p| { p.state = State::Checking; p.progress = None; });
        let asked = self.ask_facts(&placement).await;
        self.work_with(id, asked).await;
    }

    /// Goes on with `id` from what the computer it's on said of it.
    async fn work_with(&self, id: &str, asked: Asked) {
        let Some(placement) = self.get(id) else { return };
        let facts = match asked {
            Asked::Facts(facts) => Some(facts),
            Asked::Unanswered => None,
            // (It answered, and it has no such project: nothing to wait for, until it's tried again.)
            Asked::NoSuchProject => {
                self.remove_staging(&placement);
                let placed = placement.directory.as_deref().is_some_and(|folder| Path::new(folder).is_dir()) && placement.placed.is_some();
                self.update(id, |p| {
                    p.pulling = None;
                    if placed {
                        p.state = State::Ready; p.current = None; p.progress = None;
                    } else {
                        p.state = State::Failed; p.progress = None; p.waiting = None;
                        p.error = Some(Failure { code: FailCode::ProjectGone, message: String::new() });
                    }
                });
                return;
            }
        };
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
        let here = placement.directory.as_deref().map(PathBuf::from).filter(|folder| folder.is_dir() && placement.placed.is_some());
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
        if self.finish_moved(placement).await {
            return;
        }
        let remote = facts.and_then(|f| f.remote.clone()).or_else(|| placement.remote.clone());
        let clean = facts.is_some_and(|f| f.git && !f.dirty && !f.unpushed);
        if let Some(remote) = remote
            .as_deref()
            .filter(|remote| kuvo_services::git::remote::cloneable(remote))
            .filter(|_| clean || !checked)
        {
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
            self.update(id, |p| { p.state = State::Waiting; p.waiting = Some(Waiting { computer: p.from.clone(), reason: WaitReason::ComputerAway }); });
            return;
        }
        self.copy_here(placement).await;
    }

    fn not_empty(error: &std::io::Error) -> bool {
        matches!(error.kind(), std::io::ErrorKind::DirectoryNotEmpty | std::io::ErrorKind::AlreadyExists)
    }

    async fn retry_sharing<T>(mut action: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
        let mut tries = 0;
        loop {
            match action() {
                Err(error) if cfg!(windows)
                    && error.kind() == std::io::ErrorKind::PermissionDenied
                    && tries < 40 =>
                {
                    tries += 1;
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                done => return done,
            }
        }
    }

    /// Moves a staged project into its reserved folder only while that folder is still empty
    /// (a Finder `.DS_Store` alone doesn't count). Leaves the folder untouched otherwise.
    async fn place_staged(staged: &Path, folder: &Path) -> Result<(), String> {
        if !Self::empty(folder) {
            return Err(FOLDER_HAS_WORK.into());
        }
        match std::fs::remove_file(folder.join(".DS_Store")) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("Couldn't prepare {} to receive the project: {error}", folder.display())),
        }
        if !Self::empty(folder) {
            return Err(FOLDER_HAS_WORK.into());
        }
        if cfg!(windows) {
            let existed = folder.exists();
            if existed {
                match Self::retry_sharing(|| std::fs::remove_dir(folder)).await {
                    Ok(()) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) if Self::not_empty(&error) => return Err(FOLDER_HAS_WORK.into()),
                    Err(error) => return Err(format!("Couldn't use {} for the project: {error}", folder.display())),
                }
            }
            match Self::retry_sharing(|| kuvo_store::files::replace_synced(staged, folder)).await {
                Ok(()) => Ok(()),
                Err(error) => {
                    if existed && !folder.exists() {
                        let _ = std::fs::create_dir(folder);
                    }
                    if Self::not_empty(&error) {
                        Err(FOLDER_HAS_WORK.into())
                    } else {
                        Err(format!("Couldn't move the project into {}: {error}", folder.display()))
                    }
                }
            }
        } else {
            // (Unix renames the staged directory over the empty reserved folder atomically.)
            match Self::retry_sharing(|| kuvo_store::files::replace_synced(staged, folder)).await {
                Ok(()) => Ok(()),
                Err(error) if Self::not_empty(&error) => Err(FOLDER_HAS_WORK.into()),
                Err(error) => Err(format!("Couldn't move the project into {}: {error}", folder.display())),
            }
        }
    }

    /// A hidden staging folder beside `folder`, on the same volume so the final rename works and
    /// cross-volume copies are never needed.
    fn staging_for(folder: &Path, id: &str) -> Option<PathBuf> {
        folder.parent().map(|parent| parent.join(format!(".kuvo-placing-{id}")))
    }

    fn prepare_staging(staging: &Path, folder: &Path) -> Result<(), String> {
        let parent = folder.parent().ok_or_else(|| format!("The folder {} has no parent folder to place the project in.", folder.display()))?;
        let bad = |error: &std::io::Error| format!("The folder {} isn't writable, so the project can't be placed there: {error}", parent.display());
        std::fs::create_dir_all(parent).map_err(|error| bad(&error))?;
        std::fs::create_dir_all(staging).map_err(|error| bad(&error))?;
        let probe = staging.join(".kuvo-write-check");
        match std::fs::OpenOptions::new().write(true).create(true).truncate(true).open(&probe) {
            Ok(file) => {
                drop(file);
                let _ = std::fs::remove_file(&probe);
                Ok(())
            }
            Err(error) => Err(bad(&error)),
        }
    }

    fn remove_staging(&self, placement: &Placement) {
        if let Some(folder) = placement.directory.as_deref()
            && let Some(staging) = Self::staging_for(Path::new(folder), &placement.id)
        {
            let _ = std::fs::remove_dir_all(staging);
        }
        // (Older versions kept staging under Kuvo's home; clean any left behind too.)
        let _ = std::fs::remove_dir_all(self.home.join("box/placements").join(&placement.id));
    }

    fn moved_path(staging: &Path) -> PathBuf {
        staging.join("moved.json")
    }

    fn write_moved(staging: &Path, moved: &Moved) -> Result<(), String> {
        let bytes = serde_json::to_vec(moved).map_err(|error| error.to_string())?;
        kuvo_store::files::write_atomic(&Self::moved_path(staging), &bytes)
            .map_err(|error| format!("Couldn't record the placement for recovery: {error}"))
    }

    async fn register_project(&self, folder: &Path, placement: &Placement) -> Result<(), String> {
        let shown = folder.to_string_lossy();
        let listed = kuvo_services::git::read_projects(&self.home).unwrap_or_default().iter().any(|project| {
            project.get("removed").is_none()
                && project.get("directory").and_then(Value::as_str) == Some(shown.as_ref())
        });
        if !listed {
            let mut given = Map::new();
            given.insert("name".into(), json!(placement.name));
            given.insert("folder".into(), json!(folder.to_string_lossy()));
            projects::make_project(&given, None, &self.settings, &self.home).await.map_err(|(_, why)| why)?;
        }
        self.placed_from(folder, placement);
        Ok(())
    }

    /// Finishes a placement whose staged result was moved into its folder before the box stopped
    /// (a marker in the staging folder says so), when the folder still holds exactly that result.
    async fn finish_moved(&self, placement: &Placement) -> bool {
        let Some(folder) = placement.directory.as_deref().map(PathBuf::from) else { return false };
        let Some(staging) = Self::staging_for(&folder, &placement.id) else { return false };
        let Some(bytes) = kuvo_store::files::read(&Self::moved_path(&staging)).ok().flatten() else { return false };
        let Ok(moved) = serde_json::from_slice::<Moved>(&bytes) else {
            let _ = std::fs::remove_dir_all(&staging);
            return false;
        };
        if moved.folder != folder.to_string_lossy() {
            let _ = std::fs::remove_dir_all(&staging);
            return false;
        }
        let exact = if folder.is_dir() {
            match moved.how {
                How::Copy => !pack::own_changes(&folder, &moved.placed).await,
                How::Clone => {
                    let head = projects::git(&folder, &["rev-parse", "--verify", "--quiet", "HEAD"], &[]).await;
                    let clean = projects::git(&folder, &["status", "--porcelain", "--untracked-files=normal"], &[]).await;
                    head == moved.placed.head && clean.as_deref() == Some("")
                }
            }
        } else {
            false
        };
        if !exact {
            let _ = std::fs::remove_dir_all(&staging);
            return false;
        }
        if let Err(why) = self.register_project(&folder, placement).await {
            let code = match moved.how { How::Clone => FailCode::CloneFailed, How::Copy => FailCode::CopyFailed };
            self.update(&placement.id, |p| {
                p.state = State::Failed; p.progress = None; p.pulling = None;
                p.error = Some(Failure { code, message: why });
            });
            return true;
        }
        let placed = moved.placed.clone();
        match moved.how {
            How::Clone => self.update(&placement.id, |p| {
                p.state = State::Ready; p.progress = None; p.error = None; p.waiting = None;
                p.how = Some(How::Clone); p.current = p.from_checked.then_some(true);
                p.behind_reason = None; p.pulling = None; p.placed = Some(placed);
            }),
            How::Copy => self.update(&placement.id, |p| {
                p.state = State::Ready; p.progress = None; p.error = None; p.waiting = None;
                p.how = Some(How::Copy); p.pulling = None; p.env_only = false;
                p.current = Some(true); p.behind_reason = None;
                p.env.copied |= moved.env_copied; p.placed = Some(placed);
            }),
        };
        let _ = std::fs::remove_dir_all(&staging);
        true
    }

    fn clone_failed(&self, placement: &Placement, reserved: &Option<PathBuf>, folder: &Path, staging: &Path, why: String) -> String {
        let _ = std::fs::remove_dir_all(staging);
        match reserved {
            Some(_) => { self.update(&placement.id, |p| { p.how = None; p.pulling = None; }); }
            None => { self.update(&placement.id, |p| { p.how = None; p.pulling = None; if !folder.exists() { p.directory = None; } }); }
        }
        why
    }

    async fn clone_here(&self, placement: &Placement, remote: &str) -> Result<(), String> {
        let reserved = placement.directory.as_deref().map(PathBuf::from).filter(|folder| folder.is_dir());
        let folder = reserved.clone().unwrap_or_else(|| self.new_folder(&placement.name));
        // (Anything in the reserved folder now is the person's or an agent's: never empty it.)
        if !Self::empty(&folder) {
            return Err(FOLDER_HAS_WORK.into());
        }
        let Some(staging) = Self::staging_for(&folder, &placement.id) else {
            return Err(format!("The folder {} has no parent folder to place the project in.", folder.display()));
        };
        let staged = staging.join("clone");
        let _ = std::fs::remove_dir_all(&staging);
        if let Err(why) = Self::prepare_staging(&staging, &folder) {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(why);
        }
        self.update(&placement.id, |p| {
            p.state = State::Cloning; p.how = Some(How::Clone);
            p.directory = Some(folder.to_string_lossy().into_owned()); p.pulling = None;
        });
        if let Err(why) = projects::clone_folder(remote, &staged, &self.home).await {
            return Err(self.clone_failed(placement, &reserved, &folder, &staging, why));
        }
        let head = projects::git(&staged, &["rev-parse", "--verify", "--quiet", "HEAD"], &[]).await;
        let moved = Moved {
            folder: folder.to_string_lossy().into_owned(),
            how: How::Clone,
            placed: Placed { head, files: Default::default() },
            env_copied: false,
        };
        if let Err(why) = Self::write_moved(&staging, &moved) {
            return Err(self.clone_failed(placement, &reserved, &folder, &staging, why));
        }
        if let Err(why) = Self::place_staged(&staged, &folder).await {
            return Err(self.clone_failed(placement, &reserved, &folder, &staging, why));
        }
        // (Keep the marker until Ready is saved; a restart after the move finishes registering.)
        if let Err(why) = self.register_project(&folder, placement).await {
            self.update(&placement.id, |p| {
                p.state = State::Failed; p.progress = None; p.pulling = None;
                p.error = Some(Failure { code: FailCode::CloneFailed, message: why });
            });
            return Ok(());
        }
        let placed = moved.placed.clone();
        self.update(&placement.id, |p| {
            p.state = State::Ready; p.progress = None; p.error = None; p.waiting = None;
            p.how = Some(How::Clone); p.pulling = None;
            p.current = p.from_checked.then_some(true);
            p.behind_reason = None;
            p.placed = Some(placed);
        });
        let _ = std::fs::remove_dir_all(&staging);
        Ok(())
    }

    fn wait_away(&self, id: &str) {
        self.update(id, |p| {
            p.state = State::Waiting;
            p.progress = None;
            p.waiting = Some(Waiting { computer: p.from.clone(), reason: WaitReason::ComputerAway });
        });
    }

    fn copy_failed(&self, id: &str, why: String) {
        if let Some(placement) = self.get(id) {
            self.remove_staging(&placement);
        }
        self.update(id, |p| {
            p.state = State::Failed;
            p.progress = None;
            p.pulling = None;
            p.error = Some(Failure { code: FailCode::CopyFailed, message: why });
        });
    }

    async fn ask_pack(&self, link: &Link, key: ComputerKey, placement: &Placement, ask: &pack::Ask) -> Result<pack::Built, Pull> {
        let asked = json!({"pack": {"directory": placement.source, "have": ask.have, "files": ask.files}});
        let answer = link.ask(key, asked, PACK_WITHIN).await.map_err(Pull::from)?;
        serde_json::from_value::<pack::Built>(answer["pack"].clone())
            .ok().filter(|built| pack::valid_id(&built.id))
            .ok_or_else(|| Pull::Failed("The other computer's answer wasn't a pack.".into()))
    }

    /// Pulls pack `built` from `key` into this placement's staging folder, on from what's there
    /// of it already: [`WINDOW`] chunks on their way at once, each written in order as it comes.
    async fn pull(&self, link: &Link, key: ComputerKey, id: &str, staging: &Path, built: &pack::Built) -> Result<PathBuf, Pull> {
        self.pull_into(link, key, staging, built, |done, total| self.progress(id, done, total)).await
    }

    /// Pulls pack `built` from `key` into `staging`, on from what's there of it already.
    async fn pull_into(&self, link: &Link, key: ComputerKey, staging: &Path, built: &pack::Built, progress: impl Fn(u64, Option<u64>)) -> Result<PathBuf, Pull> {
        use std::io::Write as _;
        let staging = staging.to_owned();
        std::fs::create_dir_all(&staging).map_err(|error| Pull::Failed(error.to_string()))?;
        let part = staging.join(format!("{}.part", built.id));
        // (Parts of other packs, from before: never pulled on.)
        if let Ok(entries) = std::fs::read_dir(&staging) {
            for entry in entries.flatten().filter(|entry| entry.path() != part && entry.path().extension().is_some_and(|ext| ext == "part")) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
        let mut file = std::fs::OpenOptions::new().create(true).append(true).open(&part).map_err(|error| Pull::Failed(error.to_string()))?;
        let mut done = file.metadata().map_err(|error| Pull::Failed(error.to_string()))?.len();
        if done > built.size {
            file.set_len(0).map_err(|error| Pull::Failed(error.to_string()))?;
            done = 0;
        }
        progress(done, Some(built.size));
        let mut asking = FuturesOrdered::new();
        let mut next = done;
        loop {
            while asking.len() < WINDOW && next < built.size {
                let len = (built.size - next).min(u64::from(kuvo_peers::project_link::CHUNK)) as u32;
                let (link, pack, at) = (link.clone(), built.id.clone(), next);
                asking.push_back(async move { (len, chunk_tried(&link, key, &pack, at, len).await) });
                next += u64::from(len);
            }
            let Some((len, got)) = asking.next().await else { break };
            let bytes = got?;
            if bytes.len() != len as usize {
                return Err(Pull::Failed("A chunk of the copy came short.".into()));
            }
            file.write_all(&bytes).map_err(|error| Pull::Failed(error.to_string()))?;
            done += u64::from(len);
            progress(done, Some(built.size));
        }
        file.sync_all().map_err(|error| Pull::Failed(error.to_string()))?;
        drop(file);
        let (check, pack) = (part.clone(), built.id.clone());
        let fine = tokio::task::spawn_blocking(move || pack::verified(&check, &pack)).await.ok().and_then(Result::ok).unwrap_or(false);
        if !fine {
            let _ = std::fs::remove_file(&part);
            return Err(Pull::Gone);
        }
        Ok(part)
    }

    /// Copied from the computer it's on, with what's unsaved or unpushed there: all of it the
    /// first time, then only what's changed since it was last placed here.
    async fn copy_here(&self, placement: &Placement) {
        let id = placement.id.as_str();
        let here = placement.directory.as_deref().map(PathBuf::from).filter(|folder| folder.is_dir());
        let first = here.is_none() || placement.placed.is_none();
        let folder = here.unwrap_or_else(|| self.new_folder(&placement.name));
        // (Anything in the reserved folder now is the person's or an agent's: never overwrite it.)
        if first && !Self::empty(&folder) {
            return self.copy_failed(id, FOLDER_HAS_WORK.into());
        }
        let (Some(link), Some(key)) = (self.link.get().cloned(), decode_exact::<32>(&placement.from)) else {
            self.wait_away(id);
            return;
        };
        let Some(staging) = Self::staging_for(&folder, id) else {
            return self.copy_failed(id, format!("The folder {} has no parent folder to place the project in.", folder.display()));
        };
        let made_here = !folder.exists();
        let shown = folder.to_string_lossy().into_owned();
        self.update(id, |p| {
            p.state = State::Copying;
            p.error = None;
            p.waiting = None;
            if first { p.how = Some(How::Copy); p.directory = Some(shown.clone()); }
        });
        if let Err(why) = Self::prepare_staging(&staging, &folder) {
            self.update(id, |p| {
                if first { p.how = None; if made_here && !folder.exists() { p.directory = None; } }
            });
            return self.copy_failed(id, why);
        }
        let placed = placement.placed.clone().filter(|_| !first);
        let ask = pack::Ask { have: placed.as_ref().and_then(|p| p.head.clone()), files: placed.as_ref().map(|p| p.files.clone()).unwrap_or_default() };
        let mut pulling = placement.pulling.clone();
        let mut pulled = Err(Pull::Gone);
        // (A pack gone from there, a day old say, is made again: once.)
        for _ in 0..2 {
            let built = match pulling.take() {
                Some(built) => built,
                None => match self.ask_pack(&link, key, placement, &ask).await {
                    Ok(built) => built,
                    Err(fail) => { pulled = Err(fail); break; }
                },
            };
            let kept = built.clone();
            self.update(id, |p| p.pulling = Some(kept));
            pulled = self.pull(&link, key, id, &staging, &built).await;
            if !matches!(pulled, Err(Pull::Gone)) { break; }
            self.update(id, |p| p.pulling = None);
        }
        let part = match pulled {
            Ok(part) => part,
            Err(Pull::Away) => {
                if self.get(id).and_then(|p| p.pulling).is_none() {
                    let _ = std::fs::remove_dir_all(&staging);
                }
                return self.wait_away(id);
            }
            Err(Pull::Gone) => return self.copy_failed(id, "The copy came damaged twice.".into()),
            Err(Pull::Failed(why)) => return self.copy_failed(id, why),
        };
        // (The pull took time: never apply into a folder that gained work meanwhile.)
        if first && !Self::empty(&folder) {
            return self.copy_failed(id, FOLDER_HAS_WORK.into());
        }
        // (A first copy is unpacked in staging beside the reserved folder and moved into it only
        // while it is still empty; a refresh applies to the project already here.)
        let staged = staging.join("project");
        let apply_target = if first {
            let _ = std::fs::remove_dir_all(&staged);
            staged.clone()
        } else {
            folder.clone()
        };
        let applied = pack::apply(&part, &staging, &apply_target, placed.as_ref(), placement.remote.as_deref()).await;
        let applied = match applied {
            Ok(Some(applied)) => applied,
            // (Changed here while the pack came: its own work stays, and it says so.)
            Ok(None) => {
                let _ = std::fs::remove_dir_all(&staging);
                self.update(id, |p| { p.state = State::Ready; p.progress = None; p.pulling = None; p.current = Some(false); p.behind_reason = Some("has_own_changes".into()); });
                return;
            }
            Err(why) => {
                self.update(id, |p| {
                    p.pulling = None;
                    if first { p.how = None; if made_here && !folder.exists() { p.directory = None; } }
                });
                return self.copy_failed(id, why);
            }
        };
        if first {
            let moved = Moved {
                folder: shown.clone(),
                how: How::Copy,
                placed: Placed { head: applied.head.clone(), files: applied.files.clone() },
                env_copied: applied.env_copied,
            };
            if let Err(why) = Self::write_moved(&staging, &moved) {
                self.update(id, |p| { p.how = None; if made_here && !folder.exists() { p.directory = None; } });
                return self.copy_failed(id, why);
            }
            if let Err(why) = Self::place_staged(&apply_target, &folder).await {
                self.update(id, |p| { p.how = None; if made_here && !folder.exists() { p.directory = None; } });
                return self.copy_failed(id, why);
            }
            // (The pack bytes are no longer needed; keep only the marker until Ready is saved.)
            let _ = std::fs::remove_file(&part);
            if let Err(why) = self.register_project(&folder, placement).await {
                self.update(id, |p| {
                    p.state = State::Failed; p.progress = None; p.pulling = None;
                    p.error = Some(Failure { code: FailCode::CopyFailed, message: why });
                });
                return;
            }
            let placed = moved.placed.clone();
            self.update(id, |p| {
                p.state = State::Ready;
                p.progress = None;
                p.pulling = None;
                p.env_only = false;
                p.how = Some(How::Copy);
                p.current = Some(true);
                p.behind_reason = None;
                p.env.copied |= moved.env_copied;
                p.placed = Some(placed);
            });
            let _ = std::fs::remove_dir_all(&staging);
            return;
        }
        let _ = std::fs::remove_dir_all(&staging);
        self.update(id, |p| {
            p.state = State::Ready;
            p.progress = None;
            p.pulling = None;
            p.env_only = false;
            p.current = Some(true);
            p.behind_reason = None;
            p.env.copied |= applied.env_copied;
            p.placed = Some(Placed { head: applied.head.clone(), files: applied.files.clone() });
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
        let placed = placement.placed.clone().unwrap_or_default();
        let is_git = folder.join(".git").exists();
        let head = if is_git { projects::git(folder, &["rev-parse", "--verify", "--quiet", "HEAD"], &[]).await } else { None };
        if pack::own_changes(folder, &placed).await {
            self.update(id, |p| { p.state = State::Ready; p.current = Some(false); p.behind_reason = Some("has_own_changes".into()); });
            return;
        }
        if !placement.env_only && placement.pulling.is_none() && head.is_some() && head == facts.head && !facts.dirty && placed.files.is_empty() {
            self.update(id, |p| { p.state = State::Ready; p.current = Some(true); p.behind_reason = None; });
            return;
        }
        let quick = !placement.env_only && placement.pulling.is_none() && placed.files.is_empty() && facts.remote.is_some() && !facts.unpushed && !facts.dirty;
        if quick && let Some(target) = &facts.head {
            self.update(id, |p| p.state = State::Updating);
            let fetched = projects::reach_remote(&["fetch", "--quiet", "origin"], Some(folder), folder, &self.home).await;
            let merged = fetched.is_none() && projects::git(folder, &["merge", "--ff-only", "--quiet", target], &[]).await.is_some();
            if merged {
                self.update(id, |p| { p.state = State::Ready; p.current = Some(true); p.behind_reason = None; p.placed = Some(Placed { head: Some(target.clone()), files: Default::default() }); });
                return;
            }
        }
        self.copy_here(placement).await;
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

    /// What changed here since `placement` was placed: its commits since, and the files that
    /// differ from what was placed (committed or not).
    pub async fn changes(&self, placement: &Placement) -> Option<Changes> {
        if placement.state != State::Ready { return None; }
        let folder = PathBuf::from(placement.directory.as_deref()?);
        let placed = placement.placed.as_ref()?;
        let is_git = folder.join(".git").exists();
        let (now, _) = pack::working(&folder, is_git).await.ok()?;
        let mut files: std::collections::BTreeSet<String> = now.iter().filter(|(path, digest)| placed.files.get(*path) != Some(*digest)).map(|(path, _)| path.clone()).collect();
        files.extend(placed.files.keys().filter(|path| !now.contains_key(*path)).cloned());
        let mut commits = 0;
        if let Some(since) = placed.head.as_deref().filter(|_| is_git) {
            commits = projects::git(&folder, &["rev-list", "--count", &format!("{since}..HEAD")], &[]).await?.parse().ok()?;
            let committed = projects::git(&folder, &["diff", "--name-only", "-z", "--no-renames", since, "HEAD"], &[]).await.unwrap_or_default();
            files.extend(committed.split('\0').filter(|path| !path.is_empty()).map(str::to_owned));
        }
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
            let brought = self.brought_current(&placement).await;
            told.push(self.shown(&placement, changes, brought));
        }
        told
    }

    /// `id`'s placement as a client reads it.
    pub async fn told_one(&self, id: &str) -> Option<Value> {
        let placement = self.get(id)?;
        let changes = self.changes(&placement).await;
        let brought = self.brought_current(&placement).await;
        Some(self.shown(&placement, changes, brought))
    }

    /// What another computer asks of this one's projects, or of a placement here.
    async fn answer(&self, from: ComputerKey, ask: Value) -> Result<Value, String> {
        let from = encode(&from);
        if let Some(asked) = ask.get("facts") {
            let directory = asked["directory"].as_str().ok_or("Name the folder.")?;
            let facts = source::facts(&self.home, directory).await;
            return Ok(json!({"facts": facts}));
        }
        if let Some(asked) = ask.get("pack") {
            let directory = asked["directory"].as_str().ok_or("Name the folder.")?;
            let have: pack::Ask = serde_json::from_value(asked.clone()).map_err(|_| "That isn't what a pack is asked with.")?;
            let built = pack::build(&self.home, directory, &from, &have).await?;
            return Ok(json!({"pack": built}));
        }
        if let Some(asked) = ask.get("bringBack") {
            return self.bring_asked(&from, asked).await;
        }
        if let Some(told) = ask.get("brought") {
            return self.brought(&from, told);
        }
        if let Some(asked) = ask.get("whose") {
            let directory = asked["directory"].as_str().ok_or("Name the folder.")?;
            return Ok(json!({"from": self.whose(directory)}));
        }
        if let Some(asked) = ask.get("bringBackFor") {
            let (Some(computer), Some(directory)) = (asked["computer"].as_str(), asked["directory"].as_str()) else { return Err("Name the computer and the folder.".into()) };
            let record = self.bring_back(computer, directory).map_err(|(_, why)| why)?;
            return Ok(json!({"bringBack": self.bring_told(&record)}));
        }
        if ask.get("projects").is_some() {
            return Ok(json!({"projects": self.own_projects()}));
        }
        if let Some(decided) = ask.get("envDecided") {
            let directory = decided["directory"].as_str().ok_or("Name the folder.")?;
            let copy = decided["copy"].as_bool().ok_or("Say whether.")?;
            // (Only that they stay, and only for an unasked one: that they go is the person's own
            // word, said on this computer.)
            if !copy { self.set_copy_env(directory, false, true); }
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

/// Why a pack wasn't pulled.
enum Pull {
    /// The computer it's on is away (what's pulled of it is kept, to go on from).
    Away,
    /// It's gone from there, or came damaged: made again.
    Gone,
    Failed(String),
}

/// Sessions started here in another computer's project (`POST kuvo/sessions` with `project`
/// `{from, source, remote?}`).
impl kuvo_engine::ProjectPlaces for Placements {
    fn place(&self, project: &Value) -> Result<kuvo_engine::Placed, kuvo_server::Refusal> {
        use http::StatusCode;
        let refusal = |status: StatusCode, why: &str| kuvo_server::Refusal::new(status, why.to_owned());
        let (Some(from), Some(source)) = (project["from"].as_str(), project["source"].as_str()) else {
            return Err(refusal(StatusCode::BAD_REQUEST, "Say which computer the project is on and its folder there (project: {from, source})."));
        };
        let remote = project["remote"].as_str().map(str::to_owned);
        let placement = Placements::place(self, from, source, remote).map_err(|refused| match refused {
            Refused::Unknown(why) => refusal(StatusCode::NOT_FOUND, &why),
            // (This computer's own project: it's started here as any other is.)
            Refused::Here => refusal(StatusCode::CONFLICT, "That project is on this computer: start it by its folder."),
            Refused::Unreadable => refusal(StatusCode::SERVICE_UNAVAILABLE, "What's kept of projects put here is from a newer Kuvo Code."),
            Refused::NotYet => refusal(StatusCode::SERVICE_UNAVAILABLE, "This computer is still starting: try again in a moment."),
        })?;
        let folder = self.reserve(&placement.id)
            .ok_or_else(|| refusal(StatusCode::INTERNAL_SERVER_ERROR, "Couldn't make the project's folder here."))?;
        let ready = self.get(&placement.id).is_some_and(|p| !p.holds());
        Ok(kuvo_engine::Placed { id: placement.id, folder, ready })
    }

    fn hold(&self, id: &str, session: &str) {
        self.update(id, |p| if !p.sessions.iter().any(|s| s == session) { p.sessions.push(session.to_owned()); });
    }

    fn session_project<'a>(&'a self, session: &'a str) -> futures_util::future::BoxFuture<'a, Option<Value>> {
        Box::pin(Placements::session_project(self, session))
    }

    fn holds(&self, session: &str) -> bool {
        self.kept.lock().is_ok_and(|kept| kept.placements.iter().any(|p| p.holds() && p.sessions.iter().any(|s| s == session)))
    }

    fn placed(&self, session: &str) -> bool {
        self.kept.lock().is_ok_and(|kept| kept.placements.iter().any(|p| p.sessions.iter().any(|s| s == session)))
    }
}

impl From<Unanswered> for Pull {
    fn from(unanswered: Unanswered) -> Self {
        match unanswered {
            Unanswered::Away | Unanswered::Unknown => Self::Away,
            Unanswered::Older => Self::Failed("The other computer needs a newer Kuvo Code.".into()),
            Unanswered::Refused(why) => Self::Failed(why),
        }
    }
}

/// One chunk, asked for again (a while later each time) while no answer comes.
async fn chunk_tried(link: &Link, key: ComputerKey, pack: &str, at: u64, len: u32) -> Result<Vec<u8>, Pull> {
    let mut wait = Duration::from_secs(1);
    for tried in 1..=CHUNK_TRIES {
        match link.chunk(key, pack, at, len, CHUNK_WITHIN).await {
            Ok(bytes) => return Ok(bytes),
            Err(Unanswered::Refused(why)) if why.contains("no such pack") => return Err(Pull::Gone),
            Err(Unanswered::Away) if tried < CHUNK_TRIES => {
                tokio::time::sleep(wait).await;
                wait *= 2;
            }
            Err(other) => return Err(other.into()),
        }
    }
    Err(Pull::Away)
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

    fn chunk(&self, from: ComputerKey, pack: String, offset: u64, len: u32) -> Answering<'_, std::io::Result<Vec<u8>>> {
        let (home, from) = (self.0.home.clone(), encode(&from));
        Box::pin(async move {
            tokio::task::spawn_blocking(move || pack::chunk(&home, &from, &pack, offset, len)).await.map_err(std::io::Error::other)?
        })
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
        let placement = here.place_member(&from, "/Users/someone/app", None);
        assert_eq!(placement.state, State::Checking);
        let waiting = settled(&here, &placement.id).await;
        assert_eq!(waiting.state, State::Waiting);
        assert_eq!(waiting.waiting, Some(Waiting { computer: from.clone(), reason: WaitReason::ComputerAway }));
        assert!(!waiting.from_checked);
        // Asked again: the same placement, not a second one.
        let again = here.place_member(&from, "/Users/someone/app", None);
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
        let placement = here.place_member(&encode(&[7u8; 32]), "/Users/someone/app", None);
        settled(&here, &placement.id).await;
        assert_eq!(here.cancel(&placement.id).unwrap().state, State::Cancelled);
        assert_eq!(placements(home.path()).get(&placement.id).unwrap().state, State::Cancelled);
        here.retry(&placement.id).unwrap();
        assert_eq!(settled(&here, &placement.id).await.state, State::Waiting);
    }

    #[tokio::test]
    async fn a_project_its_computer_no_longer_has_ends_there_and_isnt_asked_for_again() {
        let home = tempfile::tempdir().unwrap();
        let here = placements(home.path());
        let placement = here.place_member(&encode(&[7u8; 32]), "/Users/someone/app", Some("https://example.invalid/app.git".into()));
        settled(&here, &placement.id).await;
        here.update(&placement.id, |p| p.state = State::Checking);
        here.work_with(&placement.id, Asked::NoSuchProject).await;
        let ended = here.get(&placement.id).unwrap();
        assert_eq!(ended.state, State::Failed);
        assert_eq!(ended.error.map(|e| e.code), Some(FailCode::ProjectGone));
        assert!(!looks_again(&here.get(&placement.id).unwrap(), || true), "never run again by itself");
        // (Only one waiting for its computer is, once that's back; one waiting for a key isn't.)
        let mut waiting = here.get(&placement.id).unwrap();
        waiting.state = State::Waiting;
        waiting.waiting = Some(Waiting { computer: waiting.from.clone(), reason: WaitReason::ComputerAway });
        assert!(looks_again(&waiting, || true) && !looks_again(&waiting, || false));
        waiting.waiting = Some(Waiting { computer: waiting.from.clone(), reason: WaitReason::NoKey });
        assert!(!looks_again(&waiting, || true));
    }

    #[tokio::test]
    async fn a_failed_or_cancelled_placement_no_longer_holds_its_sessions() {
        for state in [State::Failed, State::Cancelled] {
            let home = tempfile::tempdir().unwrap();
            std::fs::create_dir_all(home.path().join("box")).unwrap();
            let from = encode(&[7u8; 32]);
            let placement = json!({
                "id": "plc_holds", "from": from, "source": "/Users/someone/app", "name": "app",
                "state": state, "sessions": ["ses_held"],
            });
            let kept = json!({"formatVersion": 1, "placements": [placement]});
            std::fs::write(file(home.path()), serde_json::to_vec(&kept).unwrap()).unwrap();
            assert!(held_sessions(home.path()).is_empty(), "{state:?}");
            let here = placements(home.path());
            use kuvo_engine::ProjectPlaces as _;
            assert!(!here.holds("ses_held"), "{state:?}");
            assert!(here.placed("ses_held"));
        }
        // Still being got ready (or waiting) holds them.
        for state in [State::Checking, State::Cloning, State::Waiting] {
            let mut placement = Placement {
                id: "plc_holds".into(), from: encode(&[7u8; 32]), source: "/Users/someone/app".into(),
                name: "app".into(), remote: None, directory: None, how: None, state, progress: None,
                waiting: None, from_checked: false, current: None, behind_reason: None,
                env: Env::default(), error: None, placed: None, env_only: false, pulling: None,
                sessions: vec!["ses_held".into()], bringing: None, brought: None, bring_back: None,
            };
            assert!(placement.holds(), "{state:?}");
            placement.state = State::Ready;
            assert!(!placement.holds(), "ready");
        }
    }

    #[tokio::test]
    async fn a_retry_keeps_a_folder_with_work_and_holds_its_messages_again() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join("box")).unwrap();
        let folder = home.path().join("reserved");
        std::fs::create_dir_all(&folder).unwrap();
        let note = folder.join("notes.txt");
        std::fs::write(&note, "agent work\n").unwrap();
        let placement = json!({
            "id": "plc_retry", "from": encode(&[7u8; 32]), "source": "/Users/someone/app", "name": "app",
            "remote": "https://example.invalid/app.git", "directory": folder, "state": "failed",
            "error": {"code": "clone_failed", "message": "Couldn't clone."}, "sessions": ["ses_held"],
        });
        let kept = json!({"formatVersion": 1, "placements": [placement]});
        std::fs::write(file(home.path()), serde_json::to_vec(&kept).unwrap()).unwrap();
        let here = placements(home.path());
        use kuvo_engine::ProjectPlaces as _;
        assert!(!here.holds("ses_held"));
        let retried = here.retry("plc_retry").unwrap();
        assert_eq!(retried.state, State::Checking);
        assert!(here.holds("ses_held"), "a retry holds messages again while it runs");
        let ended = settled(&here, "plc_retry").await;
        assert_eq!(ended.state, State::Failed);
        let error = ended.error.as_ref().expect("a reason");
        assert_eq!(error.code, FailCode::CloneFailed);
        assert!(error.message.contains("the folder has work in it now"), "{}", error.message);
        assert_eq!(std::fs::read_to_string(&note).unwrap(), "agent work\n");
    }

    #[tokio::test]
    async fn a_first_copy_never_overwrites_a_folder_with_work() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join("box")).unwrap();
        let folder = home.path().join("reserved");
        std::fs::create_dir_all(&folder).unwrap();
        let note = folder.join("notes.txt");
        std::fs::write(&note, "agent work\n").unwrap();
        let placement = json!({
            "id": "plc_copy", "from": encode(&[7u8; 32]), "source": "/Users/someone/app", "name": "app",
            "directory": folder, "state": "failed", "sessions": ["ses_held"],
        });
        let kept = json!({"formatVersion": 1, "placements": [placement]});
        std::fs::write(file(home.path()), serde_json::to_vec(&kept).unwrap()).unwrap();
        let here = placements(home.path());
        let failed = here.get("plc_copy").unwrap();
        here.copy_here(&failed).await;
        let ended = here.get("plc_copy").unwrap();
        assert_eq!(ended.state, State::Failed);
        let error = ended.error.as_ref().expect("a reason");
        assert_eq!(error.code, FailCode::CopyFailed);
        assert!(error.message.contains("the folder has work in it now"), "{}", error.message);
        assert_eq!(std::fs::read_to_string(&note).unwrap(), "agent work\n");
    }

    fn local_repo(folder: &Path) {
        std::fs::create_dir_all(folder).unwrap();
        let settings = folder.with_extension("no-settings");
        std::fs::write(&settings, "").unwrap();
        let git = |args: &[&str]| {
            let ok = std::process::Command::new("git")
                .args(args)
                .current_dir(folder)
                .env("GIT_CONFIG_GLOBAL", &settings)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .is_ok_and(|status| status.success());
            assert!(ok, "git {args:?}");
        };
        git(&["init", "-q", "-b", "main"]);
        git(&["config", "user.email", "t@t"]);
        git(&["config", "user.name", "T"]);
        std::fs::write(folder.join("README.md"), "hello\n").unwrap();
        git(&["add", "-A"]);
        git(&["commit", "-q", "-m", "first"]);
    }

    #[tokio::test]
    async fn an_interrupted_clone_in_staging_is_cleared_and_retried() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join("box")).unwrap();
        let source = home.path().join("source");
        local_repo(&source);
        let reserved = home.path().join("reserved");
        std::fs::create_dir_all(&reserved).unwrap();
        let hidden = home.path().join(".kuvo-placing-plc_interrupted");
        assert_eq!(Placements::staging_for(&reserved, "plc_interrupted"), Some(hidden.clone()));
        // A killed clone's partial .git stays in staging beside the reserved folder, not in it.
        let staging = hidden.join("clone");
        std::fs::create_dir_all(staging.join(".git")).unwrap();
        std::fs::write(staging.join(".git/HEAD"), "partial").unwrap();
        let placement = json!({
            "id": "plc_interrupted", "from": encode(&[7u8; 32]), "source": "/Users/someone/app", "name": "app",
            "remote": "https://example.invalid/app.git", "directory": reserved, "state": "failed",
            "error": {"code": "clone_failed", "message": "Interrupted."}, "sessions": ["ses_held"],
        });
        let kept = json!({"formatVersion": 1, "placements": [placement]});
        std::fs::write(file(home.path()), serde_json::to_vec(&kept).unwrap()).unwrap();
        let here = placements(home.path());
        let placement = here.get("plc_interrupted").unwrap();
        let remote = source.to_string_lossy().into_owned();
        here.clone_here(&placement, &remote).await.unwrap();
        let ended = here.get("plc_interrupted").unwrap();
        assert_eq!(ended.state, State::Ready);
        assert!(ended.placed.is_some());
        assert_eq!(std::fs::read_to_string(reserved.join("README.md")).unwrap(), "hello\n");
        assert!(reserved.join(".git").exists());
        assert!(!hidden.exists(), "staging is cleaned");
        assert!(!home.path().join("box/placements/plc_interrupted").exists(), "no home staging");
        let listed = kuvo_services::git::read_projects(home.path()).unwrap();
        let reserved_shown = reserved.to_string_lossy();
        assert!(listed.iter().any(|project| project["directory"].as_str() == Some(reserved_shown.as_ref())));
    }

    #[tokio::test]
    async fn a_failed_rename_leaves_the_reserved_folder_in_place_and_empty() {
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().join("reserved");
        std::fs::create_dir_all(&folder).unwrap();
        let missing = home.path().join(".kuvo-placing-test/clone");
        let error = Placements::place_staged(&missing, &folder).await.unwrap_err();
        assert_ne!(error, FOLDER_HAS_WORK, "{error}");
        assert!(folder.is_dir(), "the reserved folder stays");
        assert!(Placements::empty(&folder), "and stays empty");
        // Only a folder with work in it is reported as FOLDER_HAS_WORK.
        std::fs::write(folder.join("agent.txt"), "agent work\n").unwrap();
        let staged = home.path().join("staged");
        std::fs::create_dir_all(&staged).unwrap();
        assert_eq!(Placements::place_staged(&staged, &folder).await.unwrap_err(), FOLDER_HAS_WORK);
        assert_eq!(std::fs::read_to_string(folder.join("agent.txt")).unwrap(), "agent work\n");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_unwritable_parent_fails_with_a_clear_reason() {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join("box")).unwrap();
        let source = home.path().join("source");
        local_repo(&source);
        let locked = home.path().join("locked");
        let reserved = locked.join("reserved");
        std::fs::create_dir_all(&reserved).unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o555)).unwrap();
        let placement = json!({
            "id": "plc_locked", "from": encode(&[7u8; 32]), "source": "/Users/someone/app", "name": "app",
            "directory": reserved, "state": "failed",
        });
        let kept = json!({"formatVersion": 1, "placements": [placement]});
        std::fs::write(file(home.path()), serde_json::to_vec(&kept).unwrap()).unwrap();
        let here = placements(home.path());
        let placement = here.get("plc_locked").unwrap();
        let remote = source.to_string_lossy().into_owned();
        let why = here.clone_here(&placement, &remote).await.unwrap_err();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(why.contains("isn't writable"), "{why}");
        assert_eq!(std::fs::read_dir(&locked).unwrap().count(), 1, "only the reserved folder is there");
    }

    #[test]
    fn cancel_removes_staging_and_clears_pulling() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join("box")).unwrap();
        let reserved = home.path().join("reserved");
        std::fs::create_dir_all(&reserved).unwrap();
        let staging = home.path().join(".kuvo-placing-plc_cancel");
        std::fs::create_dir_all(&staging).unwrap();
        std::fs::write(staging.join("part"), "bytes").unwrap();
        let pulling = json!({"id": "a".repeat(64), "size": 10});
        let placement = json!({
            "id": "plc_cancel", "from": encode(&[7u8; 32]), "source": "/Users/someone/app", "name": "app",
            "directory": reserved, "state": "copying", "pulling": pulling,
        });
        let kept = json!({"formatVersion": 1, "placements": [placement]});
        std::fs::write(file(home.path()), serde_json::to_vec(&kept).unwrap()).unwrap();
        let here = placements(home.path());
        let cancelled = here.cancel("plc_cancel").unwrap();
        assert_eq!(cancelled.state, State::Cancelled);
        assert!(cancelled.pulling.is_none());
        assert!(!staging.exists());
    }

    #[tokio::test]
    async fn a_gone_project_and_terminal_copy_failures_remove_staging_and_pulling() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join("box")).unwrap();
        let reserved = home.path().join("reserved");
        std::fs::create_dir_all(&reserved).unwrap();
        let pulling = json!({"id": "a".repeat(64), "size": 10});
        let seed = |id: &str| {
            let staging = home.path().join(format!(".kuvo-placing-{id}"));
            std::fs::create_dir_all(&staging).unwrap();
            std::fs::write(staging.join("part"), "bytes").unwrap();
            let placement = json!({
                "id": id, "from": encode(&[7u8; 32]), "source": "/Users/someone/app", "name": "app",
                "directory": reserved, "state": "copying", "pulling": pulling.clone(),
            });
            let kept = json!({"formatVersion": 1, "placements": [placement]});
            std::fs::write(file(home.path()), serde_json::to_vec(&kept).unwrap()).unwrap();
            staging
        };
        let staging = seed("plc_gone");
        let here = placements(home.path());
        here.work_with("plc_gone", Asked::NoSuchProject).await;
        let gone = here.get("plc_gone").unwrap();
        assert_eq!(gone.state, State::Failed);
        assert!(gone.pulling.is_none());
        assert!(!staging.exists());

        let staging = seed("plc_copy_fail");
        let here = placements(home.path());
        here.copy_failed("plc_copy_fail", "the copy failed".into());
        let failed = here.get("plc_copy_fail").unwrap();
        assert_eq!(failed.state, State::Failed);
        assert!(failed.pulling.is_none());
        assert!(!staging.exists());
    }

    #[tokio::test]
    async fn a_restart_after_moving_a_clone_finishes_ready() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join("box")).unwrap();
        let reserved = home.path().join("reserved");
        local_repo(&reserved);
        let head = projects::git(&reserved, &["rev-parse", "--verify", "--quiet", "HEAD"], &[]).await;
        let staging = home.path().join(".kuvo-placing-plc_resume");
        std::fs::create_dir_all(&staging).unwrap();
        let moved = Moved {
            folder: reserved.to_string_lossy().into_owned(),
            how: How::Clone,
            placed: Placed { head: head.clone(), files: Default::default() },
            env_copied: false,
        };
        assert!(Placements::write_moved(&staging, &moved).is_ok());
        let placement = json!({
            "id": "plc_resume", "from": encode(&[7u8; 32]), "source": "/Users/someone/app", "name": "app",
            "directory": reserved, "state": "cloning", "how": "clone", "sessions": ["ses_held"],
        });
        let kept = json!({"formatVersion": 1, "placements": [placement]});
        std::fs::write(file(home.path()), serde_json::to_vec(&kept).unwrap()).unwrap();
        let here = placements(home.path());
        here.work("plc_resume").await;
        let ended = here.get("plc_resume").unwrap();
        assert_eq!(ended.state, State::Ready);
        assert_eq!(ended.placed.as_ref().and_then(|placed| placed.head.as_deref()), head.as_deref());
        assert!(!staging.exists());
        let listed = kuvo_services::git::read_projects(home.path()).unwrap();
        let reserved_shown = reserved.to_string_lossy();
        assert!(listed.iter().any(|project| project["directory"].as_str() == Some(reserved_shown.as_ref())));
    }

    #[tokio::test]
    async fn a_restart_after_moving_a_copy_finishes_ready() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join("box")).unwrap();
        let reserved = home.path().join("reserved");
        std::fs::create_dir_all(&reserved).unwrap();
        std::fs::write(reserved.join("README.md"), "hello\n").unwrap();
        let (files, _) = pack::working(&reserved, false).await.unwrap();
        let staging = home.path().join(".kuvo-placing-plc_copy_resume");
        std::fs::create_dir_all(&staging).unwrap();
        let moved = Moved {
            folder: reserved.to_string_lossy().into_owned(),
            how: How::Copy,
            placed: Placed { head: None, files },
            env_copied: false,
        };
        assert!(Placements::write_moved(&staging, &moved).is_ok());
        let placement = json!({
            "id": "plc_copy_resume", "from": encode(&[7u8; 32]), "source": "/Users/someone/app", "name": "app",
            "directory": reserved, "state": "copying", "how": "copy", "sessions": ["ses_held"],
        });
        let kept = json!({"formatVersion": 1, "placements": [placement]});
        std::fs::write(file(home.path()), serde_json::to_vec(&kept).unwrap()).unwrap();
        let here = placements(home.path());
        here.work("plc_copy_resume").await;
        let ended = here.get("plc_copy_resume").unwrap();
        assert_eq!(ended.state, State::Ready);
        assert!(ended.placed.is_some());
        assert!(!staging.exists());
    }

    #[tokio::test]
    async fn an_agent_file_in_the_reserved_folder_survives_a_failed_clone() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join("box")).unwrap();
        let reserved = home.path().join("reserved");
        std::fs::create_dir_all(&reserved).unwrap();
        let placement = json!({
            "id": "plc_failed_clone", "from": encode(&[7u8; 32]), "source": "/Users/someone/app", "name": "app",
            "remote": "https://example.invalid/app.git", "directory": reserved, "state": "failed",
            "error": {"code": "clone_failed", "message": "Interrupted."}, "sessions": ["ses_held"],
        });
        let kept = json!({"formatVersion": 1, "placements": [placement]});
        std::fs::write(file(home.path()), serde_json::to_vec(&kept).unwrap()).unwrap();
        let here = placements(home.path());
        let placement = here.get("plc_failed_clone").unwrap();
        let mut changed = here.changed();
        let remote = home.path().join("not-a-repository").to_string_lossy().into_owned();
        let task = {
            let (here, placement) = (here.clone(), placement.clone());
            tokio::spawn(async move { here.clone_here(&placement, &remote).await })
        };
        tokio::time::timeout(Duration::from_secs(10), changed.changed()).await.unwrap().unwrap();
        let note = reserved.join("agent.txt");
        std::fs::write(&note, "agent work\n").unwrap();
        assert!(task.await.unwrap().is_err(), "the clone fails");
        assert_eq!(std::fs::read_to_string(&note).unwrap(), "agent work\n");
        assert!(!reserved.join(".git").exists());
        assert!(!home.path().join(".kuvo-placing-plc_failed_clone").exists(), "staging is cleaned");
    }

    #[tokio::test]
    async fn a_dot_ds_store_alone_counts_as_empty() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join("box")).unwrap();
        let source = home.path().join("source");
        local_repo(&source);
        let reserved = home.path().join("reserved");
        std::fs::create_dir_all(&reserved).unwrap();
        std::fs::write(reserved.join(".DS_Store"), "finder note").unwrap();
        assert!(Placements::empty(&reserved));
        let placement = json!({
            "id": "plc_ds_store", "from": encode(&[7u8; 32]), "source": "/Users/someone/app", "name": "app",
            "directory": reserved, "state": "failed", "sessions": ["ses_held"],
        });
        let kept = json!({"formatVersion": 1, "placements": [placement]});
        std::fs::write(file(home.path()), serde_json::to_vec(&kept).unwrap()).unwrap();
        let here = placements(home.path());
        let placement = here.get("plc_ds_store").unwrap();
        let remote = source.to_string_lossy().into_owned();
        here.clone_here(&placement, &remote).await.unwrap();
        assert_eq!(here.get("plc_ds_store").unwrap().state, State::Ready);
        assert_eq!(std::fs::read_to_string(reserved.join("README.md")).unwrap(), "hello\n");
        assert!(!reserved.join(".DS_Store").exists());
    }

    #[tokio::test]
    async fn nothing_is_placed_before_this_computer_knows_its_setup() {
        let home = tempfile::tempdir().unwrap();
        let here = placements(home.path());
        assert_eq!(here.place(&encode(&[7u8; 32]), "/Users/someone/app", None).unwrap_err(), Refused::NotYet);
        assert!(here.all().is_empty());
    }

    #[test]
    fn a_placement_goes_in_the_projects_folder_whatever_its_project_is_called_there() {
        // (The name comes from the computer the project is on: any name a person gave it.)
        let home = tempfile::tempdir().unwrap();
        let here = placements(home.path());
        let root = home.path().join("account").join("Projects");
        let outside = home.path().join("elsewhere");
        for name in ["../../elsewhere", outside.to_str().unwrap(), ".."] {
            let folder = here.new_folder(name);
            assert!(folder.starts_with(&root), "{name}: {}", folder.display());
            assert_eq!(folder.parent(), Some(root.as_path()), "{name}: {}", folder.display());
        }
    }

    /// Another computer may say a project's `.env`-style files stay here (a placement there that
    /// ended unasked), never that they go: that's the person's word, on this computer.
    #[tokio::test]
    async fn another_computer_can_say_env_files_stay_but_never_that_they_go() {
        let home = tempfile::tempdir().unwrap();
        let project = home.path().join("app");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::create_dir_all(home.path().join("box")).unwrap();
        let directory = project.to_string_lossy().into_owned();
        let projects = json!({"version": 1, "projects": [{"directory": &directory, "name": "app"}]});
        std::fs::write(home.path().join("box/projects.json"), serde_json::to_vec(&projects).unwrap()).unwrap();
        let copy_env = || kuvo_services::git::read_projects(home.path()).unwrap_or_default().into_iter()
            .find(|each| each.get("directory").and_then(Value::as_str) == Some(directory.as_str()))
            .and_then(|each| each.get("copyEnv").and_then(Value::as_bool));
        let here = placements(home.path());
        let _ = here.answer([7u8; 32], json!({"envDecided": {"directory": &directory, "copy": true}})).await;
        assert_ne!(copy_env(), Some(true));
        let _ = here.answer([7u8; 32], json!({"envDecided": {"directory": &directory, "copy": false}})).await;
        assert_eq!(copy_env(), Some(false));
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
