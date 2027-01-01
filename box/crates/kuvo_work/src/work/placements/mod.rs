//! Projects from another of your computers put on this one (any two of them), and this computer's
//! own projects given to another: cloned from their remote where this computer can, else copied
//! from the computer they're on, with what's unsaved or unpushed there. Kept in
//! `<home>/box/placements.json`; each runs while it's under way, and one left under way runs
//! again when the box starts.

mod live;
#[cfg(test)]
mod local_files_tests;
pub mod model;
pub mod pack;
pub mod project_shown;
pub mod routes;
pub mod source;
pub mod trip;

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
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
use model::{Env, FailCode, Failure, How, Kept, Placed, Placement, State, WaitReason, Waiting};
use live::NotApplied;
use source::Facts;

use super::{WorkSettings, projects::{self, CloneFailure, refused_entry}};

/// The feature of `GET kuvo/projects/startable`.
pub const STARTABLE: &str = "projects.startable";
/// Receipts for a visiting checkout's extra history and staged files.
pub const TRIP_COMMITS: &str = "projects.tripCommits";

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
/// A move or an agent outage can last longer than the initial release attempts.
const RELEASE_AGAIN: Duration = Duration::from_secs(5);
const RELEASE_MAX_INTERVAL: Duration = Duration::from_secs(60);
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

/// Retire the name before returning so a retry can use it immediately.
/// Only the detached tree goes to the blocking pool, never a reusable path.
fn discard_tree(path: impl AsRef<Path>) {
    let path = path.as_ref();
    let Some(parent) = path.parent() else { return };
    if !path.exists() { return; }
    let Ok(retired) = tempfile::Builder::new().prefix(".kuvo-removing-").tempdir_in(parent) else { return };
    if std::fs::rename(path, retired.path().join("tree")).is_ok() {
        // Outside a runtime the ordinary synchronous drop is sufficient.
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn_blocking(move || drop(retired));
        }
    }
}

/// Cleans up a cancelled placement only once its task has ended (including an abort).
struct TaskCleanup {
    placements: Placements,
    id: String,
    cancel: Arc<AtomicBool>,
}

impl Drop for TaskCleanup {
    fn drop(&mut self) {
        // Abort only stops a task at its next yield. Keep ownership of the
        // staging path through that last poll and cleanup, including on abort.
        let Ok(mut running) = self.placements.running.lock() else { return };
        let Some(task) = running.get(&self.id) else { return };
        if !Arc::ptr_eq(&task.cancel, &self.cancel) { return; }
        let again = task.again;
        if self.cancel.load(Ordering::SeqCst)
            && let Some(placement) = self.placements.get(&self.id)
        {
            self.placements.remove_staging(&placement);
        }
        running.remove(&self.id);
        if again {
            self.placements.update(&self.id, checking);
        }
        drop(running);
        self.placements.told.send_modify(|count| *count += 1);
        if again { self.placements.run(&self.id); }
    }
}

struct Running {
    abort: AbortHandle,
    /// Blocking unpack and file copies cannot be aborted. During apply,
    /// use cooperative cancellation and keep the task until they return.
    applying: bool,
    cancel: Arc<AtomicBool>,
    /// Set once a refresh may be writing the project itself: cancel then lets it finish.
    writing: Arc<AtomicBool>,
    /// Asked to run again while a stopped run was still finishing its write: it runs once that
    /// one has ended, never beside it.
    again: bool,
}

/// Why a placement can't be asked for.
#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    /// Not one of the setup's computers, or not a project of its.
    Unknown(String),
    /// This computer itself.
    Here,
    /// What's kept of placements here is from a newer Kuvo, or damaged.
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
    running: Arc<Mutex<HashMap<String, Running>>>,
    /// One release worker per session. A second release wakes its worker immediately.
    releasing: Arc<Mutex<HashMap<String, watch::Sender<()>>>>,
    /// One return worker per visiting directory. A new event schedules a further pass.
    returning: Arc<Mutex<HashMap<String, Option<trip::Finish>>>>,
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

/// An ignored file can change without changing Git status or HEAD.
fn shared_env(facts: &Facts) -> bool {
    facts.copy_env == Some(true) && !facts.env.is_empty()
}

fn checking(p: &mut Placement) {
    // A reserved trip can still have a worker watching for the source's
    // announcement. A second request joins that wait. Only the worker
    // can say when it actually starts checking again.
    if p.state == State::Waiting && !p.legacy && p.reservation() {
        return;
    }
    if !p.state.busy() {
        p.state = State::Checking;
        p.error = None;
        p.waiting = None;
    }
}

fn stopped(p: &mut Placement) {
    p.state = State::Cancelled;
    p.progress = None;
    p.pulling = None;
    p.waiting = None;
    p.error = None;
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
            releasing: Arc::default(),
            returning: Arc::default(),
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
            tokio::join!(placements.resume_visits(), async {
                loop {
                    placements.look_again();
                    tokio::time::sleep(LOOK_AGAIN).await;
                }
            });
        }))
    }

    /// One pass of the look-again loop: never asks a stopped run to go again. Packs made here more
    /// than a day ago go too (a `.env` in one never stays for want of another copy being made).
    fn look_again(&self) {
        pack::forget_old(&self.home);
        self.sweep_trips();
        let again: Vec<String> = self
            .all()
            .into_iter()
            .filter(|p| looks_again(p, || self.reachable(&p.from)))
            .map(|p| p.id).collect();
        for id in again { self.run(&id); }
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
            let _ = kuvo_store::files::write_atomic_changed(&file(&self.home), &bytes);
        }
    }

    /// Publish a worker step under the same lock as Stop. A stopped task
    /// can only finish recording a write to the live project. A queued retry
    /// must keep the sessions on hold across that handoff.
    fn step(&self, id: &str, change: impl FnOnce(&mut Placement)) -> Option<Placement> {
        let running = self.running.lock().ok()?;
        let task = running.get(id);
        let stopping = task.filter(|task| task.cancel.load(Ordering::SeqCst));
        if stopping.is_some_and(|task| !task.writing.load(Ordering::SeqCst)) { return None; }
        self.update(id, |p| {
            change(p);
            // A completed Git write may hand off to an interruptible
            // configuration download without releasing the sessions.
            if (!p.state.busy() || (p.state == State::Copying && p.env_only)) && let Some(task) = task {
                task.writing.store(false, Ordering::SeqCst);
            }
            if stopping.is_some() { stopped(p); }
            if task.is_some_and(|task| task.again) { checking(p); }
        })
    }

    /// Changes `id`'s placement, keeps it and tells it. None if it's gone.
    fn update(&self, id: &str, change: impl FnOnce(&mut Placement)) -> Option<Placement> {
        let (changed, held, before_staging, after_staging) = {
            let mut kept = self.kept.lock().ok()?;
            let placement = kept.placements.iter_mut().find(|p| p.id == id)?;
            let held = placement.holds();
            let before_staging = Self::staging_of(placement);
            change(placement);
            if placement.state == State::Failed {
                placement.pulling = None;
            }
            let changed = placement.clone();
            let after_staging = Self::staging_of(&changed);
            self.save(&kept);
            (changed, held, before_staging, after_staging)
        };
        if changed.state == State::Failed {
            for staging in [before_staging, after_staging].into_iter().flatten() {
                // (A moved-but-unregistered result keeps its marker for finish_moved.)
                Self::discard_staging(&staging);
            }
            discard_tree(self.home.join("box/placements").join(id));
        }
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
        self.resume_returns();
        for placement in self.all().into_iter().filter(|p| !p.holds()) {
            self.release(placement.sessions);
        }
    }

    /// Each session drains independently. Keep trying until its agent accepts the release,
    /// the conversation is gone, or another placement has taken the hold again.
    fn release(&self, sessions: Vec<String>) {
        use kuvo_engine::ProjectPlaces as _;
        let Some(engine) = self.engine.get() else { return };
        for session in sessions {
            let mut wake = {
                let Ok(mut workers) = self.releasing.lock() else { return };
                if let Some(worker) = workers.get(&session) {
                    worker.send_replace(());
                    continue;
                }
                let (send, wake) = watch::channel(());
                workers.insert(session.clone(), send);
                wake
            };
            let (engine, places) = (engine.clone(), self.clone());
            tokio::spawn(async move {
                let mut wait = RELEASE_AGAIN;
                loop {
                    wake.borrow_and_update();
                    if places.holds(&session) || matches!(engine.release(&session).await, Ok(true)) {
                        // A new release during the drain must get a turn before we retire.
                        let Ok(mut workers) = places.releasing.lock() else { return };
                        if wake.has_changed().unwrap_or(false) { continue; }
                        workers.remove(&session);
                        break;
                    }
                    tokio::select! {
                        () = tokio::time::sleep(wait) => wait = (wait * 2).min(RELEASE_MAX_INTERVAL),
                        _ = wake.changed() => wait = RELEASE_AGAIN,
                    }
                }
            });
        }
    }

    /// Reserve a single destination for the placement and its sessions.
    fn reserve(&self, id: &str) -> Option<PathBuf> {
        // A session can arrive while the clone or copy is choosing its destination. Publish
        // one reservation under the same lock for all three callers.
        let mut kept = self.kept.lock().ok()?;
        let placement = kept.placements.iter_mut().find(|p| p.id == id)?;
        if let Some(folder) = placement.directory.as_deref() {
            std::fs::create_dir_all(folder).ok()?;
            return Some(PathBuf::from(folder));
        }
        let folder = self.new_folder(&placement.name).ok()?;
        placement.directory = Some(folder.to_string_lossy().into_owned());
        self.save(&kept);
        drop(kept);
        self.told.send_modify(|count| *count += 1);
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
        let view = link.reader().view();
        let now = link.reader().now();
        let theirs = if view.on_standby(&key, now) {
            let (lists, _) = view.list_origins(now).find(|(_, origin)| origin.computer.id == computer)
                .ok_or((503, "This computer is on standby. Its projects haven’t arrived here yet.".to_owned()))?;
            lists.projects.iter().map(|project| {
                let mut facts = serde_json::to_value(&project.facts).unwrap_or_default();
                facts["directory"] = json!(project.directory);
                facts
            }).collect::<Vec<_>>()
        } else {
            if !link.reachable(&key) {
                return Err((503, "That computer isn't answering now.".to_owned()));
            }
            let answer = link.ask(key, json!({"projects": {}}), FACTS_WITHIN).await
                .map_err(|_| (503, "That computer isn't answering now.".to_owned()))?;
            answer["projects"].as_array().cloned().unwrap_or_default()
        };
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
    pub async fn session_project(&self, session: &str, local: bool) -> Option<Value> {
        if let Some(project)=self.trip_view(session){return Some(project);}
        let placement = self.all().into_iter().find(|p| p.sessions.iter().any(|s| s == session))?;
        if self.visiting(&placement) && placement.state==State::Ready {
            let folder=placement.directory.as_deref()?;
            let Some((_,origin))=kuvo_engine::ProjectTrips::home(self,Path::new(folder)) else {
                return Some(json!({"computer":"here","directory":folder,"shown":{"tone":"quiet","card":false,"words":format!("The project folder is no longer at {folder}.")}}));
            };
            let here=self.link.get()?.reader().view().roster.here?;
            return Some(json!({"computer":encode(&here),"directory":folder,"home":origin}));
        }
        let mut told = self.shown(&placement, local);
        // COMPAT(2027-03-11): a completed placement without a trip keeps its own files.
        if placement.state == State::Ready && told["shown"].is_null() {
            told["shown"] = json!({
                "tone":"quiet", "short":"Older copy", "card":false,
                "words":kuvo_peers::project_link::older_copy(&self.names(&placement).0)
            });
        }
        let here = self.link.get().and_then(|link| link.reader().view().roster.here).map(|key| encode(&key));
        let mut project = serde_json::Map::new();
        for field in ["state", "progress", "waiting", "error", "env", "shown", "directory"] {
            project.insert(field.into(), told.get(field).cloned().unwrap_or(Value::Null));
        }
        project.insert("computer".into(), json!(here.unwrap_or_else(|| "here".into())));
        project.insert("placement".into(), json!(placement.id));
        project.insert("from".into(), json!(placement.from));
        Some(Value::Object(project))
    }

    /// Progress is told, but not kept: it's only for now.
    fn progress(&self, id: &str, done: u64, total: Option<u64>) {
        let Ok(running) = self.running.lock() else { return };
        if running.get(id).is_some_and(|task| task.cancel.load(Ordering::SeqCst)) { return; }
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
        let id = placement_id();
        let directory = self.first_folder(from, &id);
        // A beta copy and a trip have different consent and return records.
        let existing = self.all().into_iter().find(|p| {
            p.from == from && p.source == source && match (self.visiting(p), directory.is_some()) {
                (false, false) => true,
                (true, true) => p.state != State::Cancelled && (p.state != State::Ready || self.live_visit(p)),
                _ => false,
            }
        });
        if let Some(p)=&existing && self.visiting(p) && p.state==State::Ready{return p.clone()}
        let placement = match existing {
            Some(placement) => self.update(&placement.id, |p| {
                if remote.is_some() { p.remote = remote.clone(); }
                checking(p);
            }).unwrap_or(placement),
            None => {
                let name = Path::new(source).file_name().map_or_else(|| "project".into(), |n| n.to_string_lossy().into_owned());
                let placement = Placement {
                    id, from: from.to_owned(), source: source.to_owned(), source_id: None, legacy: false, name, remote,
                    directory, how: None, state: State::Checking, progress: None, waiting: None,
                    from_checked: false, current: None, behind_reason: None, env: Env::default(),
                    error: None, placed: None, env_only: false, pulling: None, sessions: Vec::new(),
                    beta: Default::default(),
                };
                if let Ok(mut kept) = self.kept.lock() {
                    kept.placements.push(placement.clone());
                    self.save(&kept);
                }
                self.told.send_modify(|count| *count += 1);
                placement
            }
        };
        self.rerun(&placement.id);
        placement
    }

    /// Tries `id` again from where it is.
    pub fn retry(&self, id: &str) -> Option<Placement> {
        let placement = self.update(id, checking)?;
        self.rerun(id);
        Some(placement)
    }

    /// Stops `id` where it is.
    pub fn cancel(&self, id: &str) -> Option<Placement> {
        let mut running = self.running.lock().ok()?;
        if let Some(task) = running.get_mut(id) {
            task.again = false;
            task.cancel.store(true, Ordering::SeqCst);
            // A write to the live project must finish with its sessions held.
            if task.writing.load(Ordering::SeqCst) { return self.get(id); }
            if !task.applying { task.abort.abort(); }
        }
        let placement = self.update(id, |p| if p.state != State::Ready { stopped(p); })?;
        if placement.state == State::Cancelled && !running.contains_key(id) {
            self.remove_staging(&placement);
        }
        Some(placement)
    }

    /// The `.env` files, sent now (the person said yes on the computer they're on).
    pub fn env_now(&self, id: &str) -> Option<Placement> {
        let mut running = self.running.lock().ok()?;
        let placement = self.update(id, |p| {
            if p.state == State::Ready { p.env_only = true; }
            p.env.asked = true;
            checking(p);
        })?;
        // A pack already in flight can predate the person's choice.
        if let Some(task) = running.get_mut(id) {
            task.again = true;
        } else {
            drop(running);
            self.rerun(id);
        }
        Some(placement)
    }

    /// Runs `id` unless a run of it is under way.
    fn run(&self, id: &str) {
        self.start(id, false, |placements, id, cancel| async move { placements.work(&id, cancel).await });
    }

    /// Runs `id` as the person asked (Try Again, a session in it, its `.env` files): where a
    /// stopped run is still finishing its write, once that has ended.
    fn rerun(&self, id: &str) {
        self.start(id, true, |placements, id, cancel| async move { placements.work(&id, cancel).await });
    }

    /// Runs `body` for `id`, unless a run of it is under way. `asked`: a stopped run still
    /// finishing its write runs again once it has ended (never for the look-again loop, which
    /// would undo a Stop).
    fn start<F, Fut>(&self, id: &str, asked: bool, body: F)
    where
        F: FnOnce(Placements, String, Arc<AtomicBool>) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = ()> + Send + 'static,
    {
        let Ok(mut running) = self.running.lock() else { return };
        // Stop may have landed after a retry or the automatic scan read
        // the placement. Only a fresh explicit request reopens it.
        let Some(p) = self.get(id).filter(|p| p.state != State::Cancelled) else { return };
        if let Some(task) = running.get_mut(id) {
            if asked && (task.cancel.load(Ordering::SeqCst) || p.state == State::Checking) {
                task.again = true;
            }
            return;
        }
        let (placements, id_owned) = (self.clone(), id.to_owned());
        let cancel = Arc::new(AtomicBool::new(false));
        let writing = Arc::new(AtomicBool::new(false));
        let task_cancel = cancel.clone();
        let cleanup = TaskCleanup { placements: placements.clone(), id: id_owned.clone(), cancel: task_cancel.clone() };
        let task = tokio::spawn(async move {
            let _cleanup = cleanup;
            body(placements, id_owned, task_cancel).await;
        });
        running.insert(id.to_owned(), Running { abort: task.abort_handle(), applying: false, cancel, writing, again: false });
    }

    /// Where a new project called `name` goes here: in the projects folder (your home's Projects
    /// while there's none), under a name that's free.
    fn new_folder(&self, name: &str) -> std::io::Result<PathBuf> {
        let root = self.settings.projects_folder().map_err(|(_, why)| std::io::Error::other(why))?.unwrap_or_else(|| self.settings.account().join("Projects"));
        // (The name is the other computer's: never a path, only a name in the projects folder.)
        let name: String = name.chars()
            .map(|ch| if matches!(ch, '/' | '\\' | ':') || ch.is_control() { '-' } else { ch })
            .take(100).collect();
        let name = name.trim().trim_matches('.').trim();
        let name = if name.is_empty() { "project" } else { name };
        std::fs::create_dir_all(&root)?;
        // Even an empty folder can belong to another placement or the person.
        for n in 1..=u32::MAX {
            let folder = if n == 1 { root.join(name) } else { root.join(format!("{name}-{n}")) };
            match std::fs::create_dir(&folder) {
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                result => return result.map(|()| folder),
            }
        }
        Err(std::io::ErrorKind::AlreadyExists.into())
    }

    async fn ask_facts(&self, placement: &Placement) -> Asked {
        let (Some(link), Some(key)) = (self.link.get(), decode_exact::<32>(&placement.from)) else { return Asked::Unanswered };
        // The relay can accept mail for an away computer. It won't answer until it's
        // back, so use the same reachability rule as the loop that resumes this placement.
        if !link.reachable(&key) { return Asked::Unanswered; }
        match link.ask(key, json!({"facts": {"directory": placement.source}}), FACTS_WITHIN).await {
            Ok(answer) => match serde_json::from_value::<Option<Facts>>(answer.get("facts").cloned().unwrap_or(Value::Null)) {
                Ok(Some(facts)) => Asked::Facts(facts),
                Ok(None) => Asked::NoSuchProject,
                Err(_) => Asked::Unanswered,
            },
            Err(_) => Asked::Unanswered,
        }
    }

    async fn work(&self, id: &str, cancel: Arc<AtomicBool>) {
        let Some(placement) = self.get(id) else { return };
        if !placement.state.busy() && placement.state != State::Waiting { return; }
        if self.step(id, |p| { p.state = State::Checking; p.progress = None; p.waiting = None; }).is_none() { return; }
        if self.visiting(&placement) {
            match self.trip_ready(&placement).await {
                None => return,
                Some(true) => {
                    if let Err(e) = self.start_visit(&placement).await {
                        if !self.reachable(&placement.from) {
                            self.wait_away(id);
                        } else {
                            self.copy_failed(id, e.to_string());
                        }
                    }
                    return;
                }
                Some(false) => {
                    // Only a fresh reservation can become a legacy placement.
                    // Never refresh a completed or interrupted trip that way.
                    let Some(at) = placement.directory.as_deref().and_then(|d| Path::new(d).parent()) else { return };
                    if at.with_extension("json").exists() || at.join("pending.json").exists() {
                        self.wait_away(id);
                        return;
                    }
                    if self.step(id, |p| p.legacy = true).is_none() { return; }
                }
            }
        }
        if self.recovered(&placement, &cancel).await { return; }
        let asked = self.ask_facts(&placement).await;
        self.work_with(id, asked, cancel).await;
    }

    /// Makes a copy whole again whose update stopped partway, and keeps what's in it now. False if
    /// it couldn't be done now: what's needed for it stays in staging.
    async fn mend(&self, id: &str, staging: &Path, folder: &Path, placed: &Placed) -> bool {
        if !live::cut_short(staging) { return true; }
        let Ok(now) = live::recover(staging, folder, placed).await else { return false };
        if let Some(now) = now {
            if live::ended(staging, &now).is_err() { return false; }
            self.step(id, |p| p.placed = Some(now));
        }
        self.settled(id, staging).await
    }

    /// The update of `id` that was begun is recorded, or mended. False while something it moved
    /// aside couldn't be put anywhere: it stays in staging.
    async fn settled(&self, id: &str, staging: &Path) -> bool {
        let (staging, kept) = (staging.to_owned(), self.kept_files(id));
        tokio::task::spawn_blocking(move || live::settle(&staging, &kept)).await.is_ok_and(|settled| settled.is_ok())
    }

    /// Where the person's files go that an update of `id` moved and that can't go back in place.
    fn kept_files(&self, id: &str) -> PathBuf { self.home.join("box/kept-files").join(id) }

    fn unfinished(&self, id: &str) {
        self.copy_failed(id, "The copy couldn't be put back as it was.".into());
    }

    /// Kuvo stopped while it wrote an update into the project: that's mended, and the update goes
    /// in from the pack that's here already. Whether that ended it.
    async fn recovered(&self, placement: &Placement, cancel: &Arc<AtomicBool>) -> bool {
        let id = placement.id.as_str();
        let (Some(folder), Some(staging), Some(placed)) = (placement.directory.as_deref().map(Path::new), Self::staging_of(placement), &placement.placed) else { return false };
        if !live::cut_short(&staging) { return false; }
        // (A write like any other: Stop waits for it.)
        if !self.begin_write(id) { return true; }
        if !self.mend(id, &staging, folder, placed).await {
            self.unfinished(id);
            return true;
        }
        if !self.end_write(id, cancel) { return true; }
        let Some(placement) = self.get(id) else { return true };
        let Some(built) = &placement.pulling else { return false };
        let part = staging.join(format!("{}.part", built.id));
        let (check, name) = (part.clone(), built.id.clone());
        if !tokio::task::spawn_blocking(move || pack::verified(&check, &name)).await.is_ok_and(|fine| fine.unwrap_or(false)) { return false; }
        self.step(id, |p| p.state = State::Copying);
        self.copy_pulled(&placement, false, false, folder, &staging, &part, placement.placed.as_ref(), cancel.clone()).await;
        true
    }

    /// Goes on with `id` from what the computer it's on said of it.
    async fn work_with(&self, id: &str, asked: Asked, cancel: Arc<AtomicBool>) {
        let Some(placement) = self.get(id) else { return };
        let facts = match asked {
            Asked::Facts(facts) => Some(facts),
            Asked::Unanswered => None,
            // (It answered, and it has no such project: nothing to wait for, until it's tried again.)
            Asked::NoSuchProject => {
                if placement.placed.is_none() && self.finish_moved(&placement, false).await {
                    self.step(id, |p| p.current = None);
                    return;
                }
                self.remove_staging(&placement);
                let placed = placement.directory.as_deref().is_some_and(|folder| Path::new(folder).is_dir()) && placement.placed.is_some();
                self.step(id, |p| {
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
            self.step(id, |p| {
                p.from_checked = true;
                p.name.clone_from(&facts.name);
                if facts.id.is_some() { p.source_id.clone_from(&facts.id); }
                if facts.remote.is_some() { p.remote.clone_from(&facts.remote); }
                p.env.found.clone_from(&facts.env);
                if facts.copy_env.is_some() { p.env.asked = true; }
            });
        }
        let placement = self.get(id).unwrap_or(placement);
        let here = placement.directory.as_deref().map(PathBuf::from).filter(|folder| folder.is_dir() && placement.placed.is_some());
        match here {
            Some(folder) => self.sync(&placement, &folder, facts.as_ref(), cancel.clone()).await,
            None => self.first(&placement, facts.as_ref(), checked, cancel.clone()).await,
        }
        // Git supplied the project. Keep the same task and hold through
        // the remaining download, including when recovering a moved clone.
        if let Some(next) = self.get(id).filter(|p| p.state == State::Copying && p.env_only) {
            self.copy_here(&next, cancel).await;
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
    async fn first(&self, placement: &Placement, facts: Option<&Facts>, checked: bool, cancel: Arc<AtomicBool>) {
        let id = &placement.id;
        let env = facts.is_some_and(shared_env);
        if cancel.load(Ordering::SeqCst) || self.finish_moved(placement, env).await {
            return;
        }
        let remote = facts.and_then(|f| f.remote.clone()).or_else(|| placement.remote.clone());
        let clean = facts.is_some_and(|f| f.git && !f.dirty && !f.unpushed);
        if let Some(remote) = remote
            .as_deref()
            .filter(|remote| kuvo_services::git::remote::cloneable(remote))
            .filter(|_| clean || !checked)
        {
            match self.clone_here(placement, remote, env).await {
                Ok(()) => return,
                Err(CloneFailure::Local(why)) => {
                    self.step(id, |p| {
                        p.state = State::Failed; p.progress = None; p.waiting = None; p.how = None;
                        p.error = Some(Failure { code: FailCode::CloneFailed, message: why });
                    });
                    return;
                }
                Err(CloneFailure::Remote(why)) if !checked => {
                    let reason = refused_entry(&why).then_some(WaitReason::NoKey);
                    self.step(id, |p| match reason {
                        Some(reason) => { p.state = State::Waiting; p.waiting = Some(Waiting { computer: p.from.clone(), reason }); }
                        None => { p.state = State::Failed; p.progress = None; p.error = Some(Failure { code: FailCode::CloneFailed, message: why.clone() }); }
                    });
                    return;
                }
                // (The computer it's on answered: copied from there instead.)
                Err(CloneFailure::Remote(_)) => {}
            }
        }
        if !checked {
            self.step(id, |p| { p.state = State::Waiting; p.waiting = Some(Waiting { computer: p.from.clone(), reason: WaitReason::ComputerAway }); });
            return;
        }
        self.copy_here(placement, cancel).await;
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

    /// Stop either precedes the first live write, or lets the write finish.
    fn begin_write(&self, id: &str) -> bool {
        let Ok(running) = self.running.lock() else { return false };
        if let Some(task) = running.get(id) {
            if task.cancel.load(Ordering::SeqCst) { return false; }
            task.writing.store(true, Ordering::SeqCst);
        }
        true
    }

    /// Ends a live write under the Stop lock, with more to do. False if Stop came meanwhile: it's
    /// recorded.
    fn end_write(&self, id: &str, cancel: &AtomicBool) -> bool {
        {
            let Ok(running) = self.running.lock() else { return false };
            if !cancel.load(Ordering::SeqCst) {
                if let Some(run) = running.get(id) { run.writing.store(false, Ordering::SeqCst); }
                return true;
            }
        }
        self.step(id, stopped);
        false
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

    fn staging_of(placement: &Placement) -> Option<PathBuf> {
        placement
            .directory
            .as_deref()
            .and_then(|folder| Self::staging_for(Path::new(folder), &placement.id))
    }

    fn prepare_staging(staging: &Path, folder: &Path) -> Result<(), String> {
        let parent = folder.parent().ok_or_else(|| format!("The folder {} has no parent folder to place the project in.", folder.display()))?;
        let bad = |error: &std::io::Error| format!("The folder {} isn't writable, so the project can't be placed there: {error}", parent.display());
        std::fs::create_dir_all(parent).map_err(|error| bad(&error))?;
        std::fs::create_dir_all(staging).map_err(|error| bad(&error))?;
        Self::hide(staging);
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

    /// The staging folder hidden in a file browser: its `.` name does that on a Mac and Linux,
    /// the hidden attribute on Windows.
    fn hide(staging: &Path) {
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStrExt;
            use windows_sys::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_HIDDEN, GetFileAttributesW, INVALID_FILE_ATTRIBUTES, SetFileAttributesW};
            let wide: Vec<u16> = staging.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
            // SAFETY: `wide` is a NUL-terminated UTF-16 path that outlives both calls.
            let attributes = unsafe { GetFileAttributesW(wide.as_ptr()) };
            if attributes != INVALID_FILE_ATTRIBUTES && attributes & FILE_ATTRIBUTE_HIDDEN == 0 {
                // SAFETY: as above; a failure only leaves the folder visible.
                unsafe { SetFileAttributesW(wide.as_ptr(), attributes | FILE_ATTRIBUTE_HIDDEN) };
            }
        }
        #[cfg(not(windows))]
        let _ = staging;
    }

    /// Staging goes, unless a restart or Try Again still needs it: a project moved into its folder
    /// but not listed yet, or an update cut short with files of the copy's aside.
    fn discard_staging(staging: &Path) {
        if !Self::moved_path(staging).exists() && !live::cut_short(staging) { discard_tree(staging); }
    }

    fn remove_staging(&self, placement: &Placement) {
        if self.visiting(placement) {
            if placement.state == State::Cancelled {
                let _ = self.cancel_visit(placement);
            }
            return;
        }
        if let Some(staging) = Self::staging_of(placement) { Self::discard_staging(&staging); }
        // (Older versions kept staging under Kuvo's home; clean any left behind too.)
        discard_tree(self.home.join("box/placements").join(&placement.id));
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
    async fn finish_moved(&self, placement: &Placement, env: bool) -> bool {
        let Some(folder) = placement.directory.as_deref().map(PathBuf::from) else { return false };
        let Some(staging) = Self::staging_for(&folder, &placement.id) else { return false };
        let Some(bytes) = kuvo_store::files::read(&Self::moved_path(&staging)).ok().flatten() else { return false };
        let Ok(moved) = serde_json::from_slice::<Moved>(&bytes) else {
            discard_tree(&staging);
            return false;
        };
        if moved.folder != folder.to_string_lossy() {
            discard_tree(&staging);
            return false;
        }
        // (Still staged means the rename never happened: only the move having taken the staged
        // folder away lets the marker finish it.)
        let staged = match moved.how {
            How::Clone => staging.join("clone"),
            How::Copy => staging.join("project"),
        };
        if staged.exists() {
            discard_tree(&staging);
            return false;
        }
        let exact = if folder.is_dir() && (moved.how != How::Clone || folder.join(".git").exists()) {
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
            discard_tree(&staging);
            return false;
        }
        if !self.begin_write(&placement.id) { return true; }
        if let Err(why) = self.register_project(&folder, placement).await {
            let code = match moved.how { How::Clone => FailCode::CloneFailed, How::Copy => FailCode::CopyFailed };
            self.step(&placement.id, |p| {
                p.state = State::Failed; p.progress = None; p.pulling = None;
                p.error = Some(Failure { code, message: why });
            });
            return true;
        }
        let placed = moved.placed.clone();
        match moved.how {
            How::Clone => self.git_finished(&placement.id, placed, env, Some(How::Clone)),
            How::Copy => self.step(&placement.id, |p| {
                p.state = State::Ready; p.progress = None; p.error = None; p.waiting = None;
                p.how = Some(How::Copy); p.pulling = None; p.env_only = false;
                p.current = Some(true); p.behind_reason = None;
                p.env.copied |= moved.env_copied; p.placed = Some(placed);
            }),
        };
        discard_tree(&staging);
        true
    }

    fn clone_failed(&self, placement: &Placement, reserved: &Option<PathBuf>, folder: &Path, staging: &Path, failure: CloneFailure) -> CloneFailure {
        discard_tree(staging);
        match reserved {
            Some(_) => { self.step(&placement.id, |p| { p.how = None; p.pulling = None; }); }
            None => { self.step(&placement.id, |p| { p.how = None; p.pulling = None; if !folder.exists() { p.directory = None; } }); }
        }
        failure
    }

    async fn clone_here(&self, placement: &Placement, remote: &str, env: bool) -> Result<(), CloneFailure> {
        let reserved = placement.directory.as_deref().map(PathBuf::from).filter(|folder| folder.is_dir());
        let folder = self.reserve(&placement.id)
            .ok_or_else(|| CloneFailure::Local("Couldn't make the project's folder here.".into()))?;
        // (Anything in the reserved folder now is the person's or an agent's: never empty it.)
        if !Self::empty(&folder) {
            let error = CloneFailure::Local(FOLDER_HAS_WORK.into());
            return Err(match Self::staging_for(&folder, &placement.id) {
                Some(staging) => self.clone_failed(placement, &reserved, &folder, &staging, error),
                None => error,
            });
        }
        let Some(staging) = Self::staging_for(&folder, &placement.id) else {
            return Err(CloneFailure::Local(format!("The folder {} has no parent folder to place the project in.", folder.display())));
        };
        let staged = staging.join("clone");
        discard_tree(&staging);
        if let Err(why) = Self::prepare_staging(&staging, &folder) {
            return Err(self.clone_failed(placement, &reserved, &folder, &staging, CloneFailure::Local(why)));
        }
        self.step(&placement.id, |p| {
            p.state = State::Cloning; p.how = Some(How::Clone);
            p.directory = Some(folder.to_string_lossy().into_owned()); p.pulling = None;
        });
        #[cfg(test)]
        pack::held(&pack::APPLY_HOLD, &staged).await;
        if let Err(failure) = projects::clone_folder(remote, &staged, &self.home).await {
            return Err(self.clone_failed(placement, &reserved, &folder, &staging, failure));
        }
        let head = projects::git(&staged, &["rev-parse", "--verify", "--quiet", "HEAD"], &[]).await;
        let moved = Moved {
            folder: folder.to_string_lossy().into_owned(),
            how: How::Clone,
            placed: Placed { head, ..Placed::default() },
            env_copied: false,
        };
        if !self.begin_write(&placement.id) { return Ok(()); }
        if let Err(why) = Self::write_moved(&staging, &moved) {
            return Err(self.clone_failed(placement, &reserved, &folder, &staging, CloneFailure::Local(why)));
        }
        if let Err(why) = Self::place_staged(&staged, &folder).await {
            return Err(self.clone_failed(placement, &reserved, &folder, &staging, CloneFailure::Local(why)));
        }
        // (Keep the marker until Ready is saved; a restart after the move finishes registering.)
        if let Err(why) = self.register_project(&folder, placement).await {
            self.step(&placement.id, |p| {
                p.state = State::Failed; p.progress = None; p.pulling = None;
                p.error = Some(Failure { code: FailCode::CloneFailed, message: why });
            });
            return Ok(());
        }
        self.git_finished(&placement.id, moved.placed, env, Some(How::Clone));
        discard_tree(&staging);
        Ok(())
    }

    fn git_finished(&self, id: &str, placed: Placed, env: bool, how: Option<How>) -> Option<Placement> {
        self.step(id, |p| {
            p.state = if env { State::Copying } else { State::Ready };
            p.env_only = env;
            p.progress = None;
            p.error = None;
            p.waiting = None;
            p.how = how;
            p.pulling = None;
            p.current = (p.from_checked && !env).then_some(true);
            p.behind_reason = None;
            p.placed = Some(placed);
        })
    }

    fn wait_away(&self, id: &str) {
        self.step(id, |p| {
            p.state = State::Waiting;
            p.progress = None;
            p.waiting = Some(Waiting { computer: p.from.clone(), reason: WaitReason::ComputerAway });
        });
    }

    fn copy_failed(&self, id: &str, why: String) {
        if let Some(placement) = self.get(id) {
            self.remove_staging(&placement);
            if placement.state == State::Cancelled { return; }
        }
        self.step(id, |p| {
            p.state = State::Failed;
            p.progress = None;
            p.pulling = None;
            p.error = Some(Failure { code: FailCode::CopyFailed, message: why });
        });
    }

    /// A copy that failed with a staging folder we know: remove it before the placement forgets
    /// the folder it was made beside, then fail.
    fn copy_failed_at(&self, placement: &Placement, staging: &Path, first: bool, made_here: bool, folder: &Path, why: String) {
        Self::discard_staging(staging);
        if self.get(&placement.id).is_some_and(|p| p.state == State::Cancelled) { return; }
        if first {
            self.step(&placement.id, |p| {
                p.how = None;
                if made_here && !folder.exists() { p.directory = None; }
            });
        }
        self.copy_failed(&placement.id, why);
    }

    async fn ask_pack(&self, link: &Link, key: ComputerKey, placement: &Placement, ask: &pack::Ask) -> Result<pack::Built, Pull> {
        let asked = json!({"pack": {"directory": placement.source, "have": ask.have, "files": ask.files, "envOnly": ask.env_only}});
        let answer = link.ask(key, asked, PACK_WITHIN).await.map_err(Pull::from)?;
        pack::Built::offered(&answer["pack"]).map_err(|error| Pull::Failed(error.to_string()))
    }

    /// Pulls pack `built` from `key` into this placement's staging folder, on from what's there
    /// of it already: [`WINDOW`] chunks on their way at once, each written in order as it comes.
    async fn pull(&self, link: &Link, key: ComputerKey, id: &str, staging: &Path, built: &pack::Built) -> Result<PathBuf, Pull> {
        self.pull_into(link, key, staging, built, |done, total| self.progress(id, done, total)).await
    }

    /// Pulls pack `built` from `key` into `staging`, on from what's there of it already.
    async fn pull_into(&self, link: &Link, key: ComputerKey, staging: &Path, built: &pack::Built, progress: impl Fn(u64, Option<u64>)) -> Result<PathBuf, Pull> {
        use std::io::Write as _;
        built.check().map_err(|error| Pull::Failed(error.to_string()))?;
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

    /// Whether other computers can be asked yet.
    pub(crate) fn linked(&self) -> bool { self.link.get().is_some() }

    /// Pulls a file `from` shares (`Engine::share_attachment`) into `folder`, as a pack is: on from
    /// what's there of it already, and only whole.
    pub(crate) async fn bring_file(&self, from: &str, file: &pack::Built, folder: &Path) -> Result<PathBuf, NotBrought> {
        let (Some(link), Some(key)) = (self.link.get(), decode_exact::<32>(from)) else { return Err(NotBrought::Away) };
        // Attachment transfer also runs on background retries. Wait for presence.
        let mut pulled = self.pull_into(link, key, folder, file, |_, _| {}).await;
        if matches!(pulled, Err(Pull::Gone)) {
            // (It may have come damaged.)
            pulled = self.pull_into(link, key, folder, file, |_, _| {}).await;
        }
        pulled.map_err(|why| match why {
            Pull::Away => NotBrought::Away,
            Pull::Gone => NotBrought::Gone,
            Pull::Failed(_) => NotBrought::Failed,
        })
    }

    /// Copied from the computer it's on, with what's unsaved or unpushed there: all of it the
    /// first time, then only what's changed since it was last placed here.
    async fn copy_here(&self, placement: &Placement, cancel: Arc<AtomicBool>) {
        let id = placement.id.as_str();
        let here = placement.directory.as_deref().map(PathBuf::from).filter(|folder| folder.is_dir());
        let first = here.is_none() || placement.placed.is_none();
        if cancel.load(Ordering::SeqCst) { return; }
        let Some(folder) = self.reserve(id) else {
            return self.copy_failed(id, "Couldn't make the project's folder here.".into());
        };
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
        self.step(id, |p| {
            p.state = State::Copying;
            p.error = None;
            p.waiting = None;
            if first { p.how = Some(How::Copy); p.directory = Some(shown.clone()); }
        });
        if let Err(why) = Self::prepare_staging(&staging, &folder) {
            return self.copy_failed_at(placement, &staging, first, made_here, &folder, why);
        }
        let placed = placement.placed.clone().filter(|_| !first);
        let ask = pack::Ask::after(placed.as_ref(), placement.env_only);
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
            self.step(id, |p| p.pulling = Some(kept));
            pulled = self.pull(&link, key, id, &staging, &built).await;
            if !matches!(pulled, Err(Pull::Gone)) { break; }
            self.step(id, |p| p.pulling = None);
        }
        let part = match pulled {
            Ok(part) => part,
            Err(Pull::Away) => {
                if self.get(id).and_then(|p| p.pulling).is_none() {
                    discard_tree(&staging);
                }
                return self.wait_away(id);
            }
            Err(Pull::Gone) => return self.copy_failed(id, "The copy came damaged twice.".into()),
            Err(Pull::Failed(why)) => return self.copy_failed(id, why),
        };
        self.copy_pulled(placement, first, made_here, &folder, &staging, &part, placed.as_ref(), cancel).await;
    }

    /// Applies a pack already pulled into staging: a first copy into staging and moved in, or a
    /// refresh straight into the project.
    #[allow(clippy::too_many_arguments)]
    async fn copy_pulled(&self, placement: &Placement, first: bool, made_here: bool, folder: &Path, staging: &Path, part: &Path, placed: Option<&Placed>, cancel: Arc<AtomicBool>) {
        let id = placement.id.as_str();
        let shown = folder.to_string_lossy().into_owned();
        // (The pull took time: never apply into a folder that gained work meanwhile.)
        if first && !Self::empty(folder) {
            return self.copy_failed(id, FOLDER_HAS_WORK.into());
        }
        // (A first copy is unpacked in staging beside the reserved folder and moved into it only
        // while it is still empty; a refresh applies to the project already here.)
        let staged = staging.join("project");
        let apply_target = if first {
            discard_tree(&staged);
            staged.clone()
        } else {
            folder.to_owned()
        };
        let writing = {
            let Ok(mut running) = self.running.lock() else { return };
            if cancel.load(Ordering::SeqCst) { return; }
            running.get_mut(id).map(|run| {
                run.applying = true;
                run.writing.clone()
            })
        };
        let applied = pack::apply(part, staging, &apply_target, placed, Some(placement), cancel.clone(), writing).await;
        // (Not all of it went in: the copy is whole again before anything's said of it.)
        if !matches!(applied, Ok(Some(_))) && let Some(placed) = placed && !self.mend(id, staging, folder, placed).await { return self.unfinished(id); }
        let applied = match applied {
            Ok(Some(applied)) => applied,
            // (Changed here while the pack came: its own work stays, and it says so.)
            Ok(None) => {
                Self::discard_staging(staging);
                if cancel.load(Ordering::SeqCst) {
                    self.step(id, |p| { p.state = State::Cancelled; p.progress = None; p.pulling = None; });
                    return;
                }
                self.step(id, |p| { p.state = State::Ready; p.progress = None; p.pulling = None; p.current = Some(false); p.behind_reason = Some("has_own_changes".into()); });
                return;
            }
            Err(not) => {
                if cancel.load(Ordering::SeqCst) {
                    Self::discard_staging(staging);
                    self.step(id, |p| { p.state = State::Cancelled; p.progress = None; p.pulling = None; });
                    return;
                }
                return match not {
                    NotApplied::Failed(why) => self.copy_failed_at(placement, staging, first, made_here, folder, why),
                    NotApplied::InTheWay(paths) => self.not_updated(id, "local_files", paths),
                    NotApplied::Staged(paths) => self.not_updated(id, "staged_files", paths),
                    NotApplied::Open(paths) => self.not_updated(id, "open_files", paths),
                };
            }
        };
        if first {
            let moved = Moved {
                folder: shown,
                how: How::Copy,
                placed: applied.placed,
                env_copied: applied.env_copied,
            };
            if !self.begin_write(id) { return; }
            if let Err(why) = Self::write_moved(staging, &moved) {
                return self.copy_failed_at(placement, staging, true, made_here, folder, why);
            }
            if let Err(why) = Self::place_staged(&apply_target, folder).await {
                return self.copy_failed_at(placement, staging, true, made_here, folder, why);
            }
            // (The pack bytes are no longer needed; keep only the marker until Ready is saved.)
            let _ = std::fs::remove_file(part);
            if let Err(why) = self.register_project(folder, placement).await {
                self.step(id, |p| {
                    p.state = State::Failed; p.progress = None; p.pulling = None;
                    p.error = Some(Failure { code: FailCode::CopyFailed, message: why });
                });
                return;
            }
            let placed = moved.placed.clone();
            self.step(id, |p| {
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
            discard_tree(staging);
            return;
        }
        // (Recorded before staging goes: a restart in between has nothing to recover.)
        if live::ended(staging, &applied.placed).is_err() { return self.unfinished(id); }
        self.step(id, |p| {
            p.state = State::Ready;
            p.progress = None;
            p.pulling = None;
            p.env_only = false;
            let current = applied.placed.kept.is_empty();
            p.current = Some(current);
            p.behind_reason = (!current).then(|| "local_env".into());
            p.env.copied |= applied.env_copied;
            p.placed = Some(applied.placed);
        });
        self.settled(id, staging).await;
        Self::discard_staging(staging);
    }

    /// An update couldn't go in for `paths` here (`local_files`: they're the person's;
    /// `staged_files`: what's staged of them is; `open_files`: another program holds them), so nothing was changed.
    fn not_updated(&self, id: &str, why: &str, paths: Vec<String>) {
        if let Some(staging) = self.get(id).as_ref().and_then(Self::staging_of) { Self::discard_staging(&staging); }
        self.step(id, |p| {
            p.state = State::Ready;
            p.progress = None;
            p.pulling = None;
            p.env_only = false;
            p.current = Some(false);
            p.behind_reason = Some(why.into());
            if let Some(placed) = &mut p.placed { placed.kept = paths; }
        });
    }

    /// It's here already: brought up to date where nothing of its own here would be lost.
    async fn sync(&self, placement: &Placement, folder: &Path, facts: Option<&Facts>, cancel: Arc<AtomicBool>) {
        let id = &placement.id;
        let Some(facts) = facts else {
            // (Its computer is away: it stays as it is.)
            self.step(id, |p| { p.state = State::Ready; p.current = None; });
            return;
        };
        let placed = placement.placed.clone().unwrap_or_default();
        let is_git = folder.join(".git").exists();
        let head = if is_git { projects::git(folder, &["rev-parse", "--verify", "--quiet", "HEAD"], &[]).await } else { None };
        if pack::own_changes(folder, &placed).await {
            self.step(id, |p| { p.state = State::Ready; p.current = Some(false); p.behind_reason = Some("has_own_changes".into()); });
            return;
        }
        let clean = placed.files.is_empty() && !facts.dirty && is_git && head.is_some()
            && (placement.pulling.is_none() || placement.env_only);
        if clean && head == facts.head {
            if placement.env_only && placement.pulling.is_some() && shared_env(facts) {
                self.copy_here(placement, cancel).await;
            } else {
                self.git_finished(id, placed, shared_env(facts), placement.how);
            }
            return;
        }
        let quick = clean && facts.remote.is_some() && !facts.unpushed;
        if quick && let Some(target) = &facts.head {
            self.step(id, |p| p.state = State::Updating);
            let fetched = projects::reach_remote(&["fetch", "--quiet", "--no-recurse-submodules", "origin"], Some(folder), folder, &self.home).await;
            let open = if fetched.is_none() { live::open_files(folder, Some(target), std::iter::empty()).await } else { Vec::new() };
            if !open.is_empty() { return self.not_updated(id, "open_files", open); }
            if fetched.is_none() {
                match live::submodules_in_the_way(folder, target).await {
                    Ok(full) if full.is_empty() => {}
                    Ok(full) => return self.not_updated(id, "local_files", full),
                    Err(why) => return self.copy_failed(id, why),
                }
                // Stop can interrupt the fetch, but a fast-forward writes the live index and
                // working tree. Keep the sessions held until Git exits and we record its result.
                if !self.begin_write(id) { return; }
                let staging = Self::staging_of(placement);
                if let Some(staging) = &staging && let Err(why) = live::begin(staging, folder, &placed, Some(target), Default::default()).await {
                    return self.copy_failed(id, why);
                }
                #[cfg(test)]
                pack::held(&pack::APPLY_HOLD, folder).await;
                let merged = live::git_writing(folder, &["merge", "--ff-only", "--no-overwrite-ignore", "--quiet", "--", target]).await;
                if merged.is_ok() {
                    let updated = Placed { head: Some(target.clone()), ..placed };
                    if let Some(staging) = &staging && live::ended(staging, &updated).is_err() { return self.unfinished(id); }
                    self.git_finished(id, updated, shared_env(facts), placement.how);
                    if let Some(staging) = &staging { self.settled(id, staging).await; Self::discard_staging(staging); }
                    return;
                }
                if let Some(staging) = &staging && !self.mend(id, staging, folder, &placed).await { return self.unfinished(id); }
                // (A copy would meet the same files. It moves only those Kuvo put here.)
                if let (Err(NotApplied::InTheWay(paths)), Some(staging)) = (merged, &staging) {
                    let persons = match live::sorted_out(folder, staging, target, Some(&placed), &paths).await {
                        Ok((persons, _)) => persons,
                        Err(why) => return self.copy_failed(id, why),
                    };
                    if !persons.is_empty() { return self.not_updated(id, "local_files", persons); }
                }
                // (If Stop arrived during a failed merge, it ends here, not in a copy.)
                if !self.end_write(id, &cancel) { return; }
            }
        }
        // A previous configuration download cannot satisfy a full refresh.
        if placement.env_only {
            if let Some(full) = self.step(id, |p| { p.env_only = false; p.pulling = None; }) {
                self.copy_here(&full, cancel).await;
            }
        } else {
            self.copy_here(placement, cancel).await;
        }
    }

    /// Notes in this computer's projects where `folder` came from.
    fn placed_from(&self, folder: &Path, placement: &Placement) {
        let directory = folder.to_string_lossy().into_owned();
        let _ = kuvo_services::git::change_projects(&self.home, |projects| {
            if let Some(project) = projects.iter_mut().find(|each| each.get("directory").and_then(Value::as_str) == Some(directory.as_str())) {
                let mut from = json!({"computer": placement.from, "directory": placement.source});
                if let Some(id) = &placement.source_id { from["id"] = json!(id); }
                project.insert("placedFrom".into(), from);
            }
        });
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
    fn shown(&self, placement: &Placement, local: bool) -> Value {
        let (here, from) = self.names(placement);
        // (While an update runs, its files are aside for a moment.)
        let runs = placement.state.busy() || self.running.lock().is_ok_and(|running| running.contains_key(&placement.id));
        let staging = Self::staging_of(placement).filter(|_| !runs);
        let out = live::out_of_place(staging.as_deref(), &self.kept_files(&placement.id));
        let out: Vec<_> = out.into_iter().map(|(folder, files)| (projects::shown_path(&folder.to_string_lossy(), self.settings.account()), files)).collect();
        placement.told(local, &out, project_shown::Names { here: &here, from: &from })
    }

    /// Every placement here as a client reads it.
    pub fn told(&self, local: bool) -> Vec<Value> {
        self.all().iter().map(|p| self.shown(p, local)).collect()
    }

    /// The placement named by the caller, with its current progress.
    pub fn told_one(&self, id: &str, local: bool) -> Option<Value> {
        self.get(id).map(|p| self.shown(&p, local))
    }

    /// What another computer asks of this one's projects, or of a placement here.
    async fn answer(&self, from: ComputerKey, ask: Value) -> Result<Value, String> {
        if ask.get("tripDisk").is_some()
            || ask.get("tripPack").is_some()
            || ask.get("tripCommits").is_some()
            || ask.get("tripAccepted").is_some()
            || ask.get("tripAbort").is_some() || ask.get("tripClosed").is_some() || ask.get("tripStart").is_some() || ask.get("tripStarted").is_some()
        {
            return self
                .trip_answer(from, &ask)
                .await
                .map_err(|e| e.to_string());
        }
        let from = encode(&from);
        if let Some(asked) = ask.get("facts") {
            let directory = asked["directory"].as_str().ok_or("Name the folder.")?;
            let facts = source::facts(&self.home, directory).await;
            return Ok(json!({"facts": facts}));
        }
        if let Some(asked) = ask.get("pack") {
            let directory = asked["directory"].as_str().ok_or("Name the folder.")?;
            let have: pack::Ask = serde_json::from_value(asked.clone()).map_err(|_| "That isn't what a pack is asked with.")?;
            let _permit = kuvo_os::rental::enter().map_err(|_| "The rented computer cannot take work right now.")?;
            let built = pack::build(&self.home, directory, &from, &have).await?;
            return Ok(json!({"pack": built}));
        }
        // COMPAT(2027-03-11): 105 can ask about a copy from either end.
        // Refuse before it starts pulling a pack, and acknowledge a late result.
        if ask.get("whose").is_some() || ask.get("bringBack").is_some() || ask.get("bringBackFor").is_some() {
            let view = self.link.get().ok_or("This computer is still starting.")?.reader().view();
            let name = match ask.get("bringBackFor") {
                Some(request) => request["computer"].as_str().and_then(decode_exact::<32>)
                    .and_then(|key| view.roster.member(&key).map(|peer| peer.name.as_str())),
                None => Some(view.roster.name.as_str()),
            };
            return Err(kuvo_peers::project_link::older_copy(name.filter(|s| !s.is_empty()).unwrap_or("the other computer")));
        }
        if ask.get("brought").is_some() {
            return Ok(json!({}));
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
                Some("look") => Some(placement),
                Some("env") => self.env_now(&placement.id),
                _ => return Err("There's no such action.".into()),
            };
            return Ok(json!({"placement": done.map(|p| self.shown(&p, false))}));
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
            // Only the source can ask the destination for this placement. The same path
            // on a different computer could be an entirely unrelated project.
            if here.as_deref() == Some(computer) {
                return Err((409, "Choose whether to copy these files on the computer the project came from.".into()));
            }
            let source = self.remote_source(computer, id).await?;
            if !self.set_copy_env(&source, copy, false) {
                return Err((409, "Couldn’t save this project’s file sharing setting. Try again.".into()));
            }
            if !copy { return Ok(json!({"placement": Value::Null})); }
            return self.forward(computer, here.as_deref(), id, "env").await;
        }
        if !matches!(action, "retry" | "cancel") { return Err((400, "There's no such action.".into())); }
        self.forward(computer, here.as_deref(), id, action).await
    }

    async fn remote_source(&self, computer: &str, id: &str) -> Result<String, (u16, String)> {
        // (One that didn't answer says so: never that it has no such project.)
        let answer = self.forward(computer, None, id, "look").await?;
        answer["placement"]["source"].as_str().map(str::to_owned).ok_or((404, "There's no such project there.".into()))
    }

    async fn forward(&self, computer: &str, here: Option<&str>, id: &str, action: &str) -> Result<Value, (u16, String)> {
        if here == Some(computer) {
            let done = match action { "retry" => self.retry(id), "cancel" => self.cancel(id), "env" => self.env_now(id), _ => self.get(id) };
            return done.map(|p| json!({"placement": self.shown(&p, true)})).ok_or((404, "There's no such project here.".into()));
        }
        let link = self.link.get().ok_or((503, "This computer isn't connected to your others yet.".to_owned()))?;
        let key = decode_exact::<32>(computer).ok_or((404, "There's no such computer in this setup.".to_owned()))?;
        link.before_work(&key).await.map_err(|error| (503, error.to_string()))?;
        let asked = json!({"action": {"placement": id, "action": if action == "look" { "look" } else { action }}});
        match link.ask(key, asked, FACTS_WITHIN).await {
            Ok(answer) => Ok(answer),
            Err(Unanswered::Refused(why)) => Err((409, why)),
            Err(Unanswered::Older) => Err((409, "That computer needs a newer version of Kuvo.".into())),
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

/// Why a file another of your computers shares isn't here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NotBrought {
    Away,
    Gone,
    TooBig,
    Failed,
}

/// Sessions started here in another computer's project (`POST kuvo/sessions` with `project`
/// `{from, source, remote?}`).
impl kuvo_engine::ProjectPlaces for Placements {
    fn trips(&self) -> &dyn kuvo_engine::ProjectTrips {
        self
    }
    fn transfer_ready(&self) -> bool {
        self.linked()
    }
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
            Refused::Unreadable => refusal(StatusCode::SERVICE_UNAVAILABLE, "A newer version of Kuvo saved the projects on this computer."),
            Refused::NotYet => refusal(StatusCode::SERVICE_UNAVAILABLE, "This computer is still starting: try again in a moment."),
        })?;
        let folder = self.reserve(&placement.id)
            .ok_or_else(|| refusal(StatusCode::INTERNAL_SERVER_ERROR, "Couldn't make the project's folder here."))?;
        Ok(kuvo_engine::Placed { id: placement.id, folder })
    }

    fn ready_for_worktree<'a>(&'a self, placed: &'a kuvo_engine::Placed) -> futures_util::future::BoxFuture<'a, Result<Option<kuvo_engine::VisitingProject>, kuvo_server::Refusal>> {
        Box::pin(async move {
            let mut changed = self.changed();
            let ready = async {
                while let Some(p) = self.get(&placed.id) {
                    if !p.state.busy() {
                        return (p.state == State::Ready && p.placed.is_some()
                            && p.directory.as_deref().map(Path::new) == Some(placed.folder.as_path())).then_some(p);
                    }
                    if changed.changed().await.is_err() { break; }
                }
                None
            };
            // Keep a long copy running independently. Never create a session after answering
            // that its worktree couldn't be started.
            if let Ok(Some(p)) = tokio::time::timeout(FACTS_WITHIN, ready).await {
                if !self.visiting(&p) {
                    return Ok(None);
                }
                if p.reservation()
                    && let Some(at) = placed.folder.parent()
                    && let Ok(checkout) = kuvo_store::locks::try_shared_file_lock(&at.join(".transfer"))
                    && self.live_visit(&p)
                {
                    return Ok(Some(kuvo_engine::VisitingProject { name: p.name, checkout }));
                }
            }
            let why = match self.get(&placed.id) {
                Some(p) if p.state == State::Waiting && p.waiting.as_ref().is_some_and(|w| w.reason == WaitReason::ComputerAway) => {
                    let (_, from) = self.names(&p);
                    format!("Kuvo is waiting for {from} to answer. Try starting the session again when the project finishes copying.")
                }
                Some(p) if p.state.busy() => {
                    let (here, _) = self.names(&p);
                    format!("Kuvo is still getting {} ready on {here}. The copy will continue. Try starting the session again when it finishes.", p.name)
                }
                _ => "The project isn’t ready here. Start the session again once the project is ready.".into(),
            };
            Err(kuvo_server::Refusal::new(http::StatusCode::CONFLICT, why))
        })
    }

    fn hold(&self, id: &str, session: &str) {
        self.update(id, |p| if !p.sessions.iter().any(|s| s == session) { p.sessions.push(session.to_owned()); });
    }

    fn session_project<'a>(&'a self, session: &'a str, local: bool) -> futures_util::future::BoxFuture<'a, Option<Value>> {
        Box::pin(Placements::session_project(self, session, local))
    }

    fn holds(&self, session: &str) -> bool {
        self.landing_held(session) || self.kept.lock().is_ok_and(|kept| kept.placements.iter().any(|p| p.holds() && p.sessions.iter().any(|s| s == session)))
    }

    fn placed(&self, session: &str) -> bool {
        self.kept.lock().is_ok_and(|kept| kept.placements.iter().any(|p| p.sessions.iter().any(|s| s == session)))
    }
}

impl From<Unanswered> for Pull {
    fn from(unanswered: Unanswered) -> Self {
        match unanswered {
            Unanswered::Away | Unanswered::Unknown => Self::Away,
            Unanswered::Older => Self::Failed("The other computer needs a newer version of Kuvo.".into()),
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

impl kuvo_engine::BringsFiles for Placements {
    fn bring<'a>(&'a self, from: &'a str, id: &'a str, size: u64, folder: &'a Path) -> std::pin::Pin<Box<dyn std::future::Future<Output = std::io::Result<PathBuf>> + Send + 'a>> {
        Box::pin(async move {
            self.bring_file(from, &pack::Built { id: id.to_owned(), size }, folder).await
                .map_err(|why| std::io::Error::other(format!("{why:?}")))
        })
    }
}

impl kuvo_peers::project_link::Source for Given {
    fn answer(&self, from: ComputerKey, ask: Value) -> Answering<'_, Result<Value, String>> {
        Box::pin(async move {
            if ask.get("action").and_then(|a| a["action"].as_str()) == Some("look") {
                let id = ask["action"]["placement"].as_str().unwrap_or_default();
                let mine = self.0.get(id).filter(|p| p.from == encode(&from));
                return Ok(json!({"placement": mine.map(|p| self.0.shown(&p, false))}));
            }
            self.0.answer(from, ask).await
        })
    }

    fn chunk(&self, from: ComputerKey, pack: String, offset: u64, len: u32) -> Answering<'_, std::io::Result<Vec<u8>>> {
        let (home, from) = (self.0.home.clone(), encode(&from));
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                // Each chunk is part of a transfer, even across gaps in peer mail.
                let _permit = kuvo_os::rental::enter().map_err(|_| std::io::ErrorKind::WouldBlock)?;
                match pack::chunk(&home, &from, &pack, offset, len) {
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => match kuvo_engine::shared_attachment(&home, &pack) {
                        Some(file) => pack::part_of(&file, offset, len),
                        None => Err(error),
                    },
                    chunk => chunk,
                }
            }).await.map_err(std::io::Error::other)?
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn placements(home: &Path) -> Placements {
        Placements::new(home, WorkSettings::new(home, &home.join("account"), false))
    }

    // A real queue recovered after restart. Only the agent and the clock are stand-ins.
    #[tokio::test(start_paused = true)]
    async fn a_waiting_message_goes_when_the_agent_returns_after_ten_minutes() {
        use kuvo_engine::{AgentCall, AgentLinePrompt, AgentSessionRead, AgentSessionSource};
        struct Agent {
            back: tokio::time::Instant,
            sent: watch::Sender<Vec<String>>,
        }
        impl AgentSessionSource for Agent {
            fn inventory(&self) -> AgentSessionRead<'_> { Box::pin(async { Ok(vec![]) }) }
            fn session<'a>(&'a self, id: &'a str) -> AgentCall<'a, Option<Map<String, Value>>> {
                Box::pin(async move {
                    if tokio::time::Instant::now() < self.back {
                        return Err(std::io::ErrorKind::NotConnected.into());
                    }
                    Ok(Some(json!({"id":id, "model":{"providerID":"test","id":"one"}}).as_object().unwrap().clone()))
                })
            }
            fn line<'a>(&'a self, _: &'a str) -> AgentCall<'a, Option<Vec<Value>>> {
                Box::pin(async { Ok(Some(vec![])) })
            }
            fn has_message<'a>(&'a self, _: &'a str, id: &'a str) -> AgentCall<'a, bool> {
                Box::pin(async move { Ok(self.sent.borrow().iter().any(|seen| seen == id)) })
            }
            fn put_in_line<'a>(&'a self, _: &'a str, prompt: AgentLinePrompt) -> AgentCall<'a, ()> {
                Box::pin(async move {
                    self.sent.send_modify(|sent| sent.push(prompt.id));
                    Ok(())
                })
            }
        }
        let home = tempfile::tempdir().unwrap();
        let path = home.path();
        std::fs::create_dir_all(path.join("box")).unwrap();
        let placement = json!({"id":"plc_ready", "from":encode(&[7;32]), "name":"app",
            "source":"/app", "directory":path, "state":"ready", "sessions":["ses_held"]});
        std::fs::write(file(path), json!({"formatVersion":1, "placements":[placement]}).to_string()).unwrap();
        kuvo_store::test_queue::save(path, "ses_held", json!({"waiting":[{"id":"msg_projectFirst1", "text":"first"}]}));
        let (sent, mut received) = watch::channel(Vec::new());
        let back = tokio::time::Instant::now() + Duration::from_secs(660);
        let engine = kuvo_engine::Engine::new(path.to_owned(), Default::default()).unwrap()
            .with_agent_sessions(Arc::new(Agent { back, sent }));
        let here = placements(path);
        engine.attach_project_places(Arc::new(here.clone()));
        here.attach_engine(engine);
        // (Moved on by hand: by itself it would run on while the queue is read from the disk.)
        for _ in 0..780 {
            if received.has_changed().unwrap() {
                break;
            }
            tokio::time::advance(Duration::from_secs(1)).await;
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(*received.borrow_and_update(), ["msg_projectFirst1"]);
    }

    /// A pack made here (a `.env` may be in it) is gone a day later, though no other copy is made
    /// that day: the look-again loop takes it.
    #[test]
    fn a_pack_older_than_a_day_goes_without_another_being_made() {
        let home = tempfile::tempdir().unwrap();
        let packs = home.path().join("box/packs");
        std::fs::create_dir_all(&packs).unwrap();
        let (old, fresh) = (packs.join("pk_old.tgz"), packs.join("pk_fresh.tgz"));
        for pack in [&old, &fresh] { std::fs::write(pack, "TOKEN=secret\n").unwrap(); }
        std::fs::File::options().write(true).open(&old).unwrap()
            .set_modified(std::time::SystemTime::now() - Duration::from_secs(2 * 24 * 60 * 60)).unwrap();
        placements(home.path()).look_again();
        assert!(!old.exists(), "a pack from two days ago is still here");
        assert!(fresh.exists());
    }

    fn not_cancelled() -> Arc<AtomicBool> {
        Arc::new(AtomicBool::new(false))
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
    async fn another_request_for_a_reserved_project_keeps_the_wait_for_its_computer() {
        use kuvo_peers::{directory::Roster, relay::{Config, Relay}, session::{BoxHello, ComputerKind}, setup_lists::{ResidentPeers, system_clock}};

        // No announcement from the source yet. Keep the real placement worker
        // subscribed to the directory while another session asks for its folder.
        let home = tempfile::tempdir().unwrap();
        let here = placements(home.path());
        let roster = Roster { here: Some([1; 32]), name: "Here".into(), main: None, members: vec![] };
        let relay = Relay::start_resident(Config {
            url: "ws://127.0.0.1:1".into(), key: [1; 32], secret: [2; 32],
            hello: BoxHello { v: 1, kind: ComputerKind::Machine, name: "Here".into(), app: "1".into(), engine: None },
            grants: HashMap::new(), peers: vec![], legacy_enrollers: vec![],
        }, None);
        let peers = ResidentPeers::start(home.path(), roster, Some(relay), None, Arc::new(system_clock)).await.unwrap();
        let (link, serving) = Link::start(peers.reader(), peers.relay_handle().unwrap(), Arc::new(Given(here.clone()))).unwrap();
        let scanning = here.attach(link).unwrap();
        let from = encode(&[7; 32]);
        let first = here.place_member(&from, "/projects/app", None);
        let waiting = settled(&here, &first.id).await;
        assert_eq!(waiting.state, State::Waiting);
        let again = here.place_member(&from, "/projects/app", None);
        let retried = here.retry(&first.id).unwrap();
        here.cancel(&first.id).unwrap();
        scanning.abort();
        serving.abort();
        assert_eq!(again.id, waiting.id);
        assert_eq!(again.state, State::Waiting);
        assert_eq!(again.waiting, waiting.waiting);
        assert_eq!(retried.state, State::Waiting);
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

    // A task can finish its current poll even after abort. Stop between the facts
    // arriving and the worker saving the resulting wait, without yielding in between.
    #[tokio::test]
    async fn stop_wins_over_a_late_wait_and_progress() {
        let home = tempfile::tempdir().unwrap();
        let here = placements(home.path());
        let p = here.place_member(&encode(&[1; 32]), "/app", None);
        let _ = settled(&here, &p.id).await;
        here.update(&p.id, |p| { p.state = State::Copying; p.sessions.push("ses_late".into()); });
        let (done, finished) = tokio::sync::oneshot::channel();
        here.start(&p.id, false, move |places, id, _| async move {
            assert_eq!(places.cancel(&id).unwrap().state, State::Cancelled);
            places.progress(&id, 10, Some(20));
            places.wait_away(&id);
            done.send(()).unwrap();
        });
        finished.await.unwrap();
        let stopped = here.get(&p.id).unwrap();
        assert_eq!(stopped.state, State::Cancelled);
        assert!(stopped.progress.is_none() && stopped.waiting.is_none());
        assert!(held_sessions(home.path()).is_empty());
        assert_eq!(placements(home.path()).get(&p.id).unwrap().state, State::Cancelled);
    }

    #[tokio::test]
    async fn a_failed_first_trip_keeps_its_queued_turn_and_cancel_preserves_the_reservation() {
        let home = tempfile::tempdir().unwrap();
        let here = placements(home.path());
        let p = here.place_member(&encode(&[1; 32]), "/app", None);
        settled(&here, &p.id).await;
        let id = p.id.replacen("plc_", "mov_", 1);
        let at = home.path().join("run/trips").join(id);
        let work = at.join("work");
        std::fs::create_dir_all(at.join("pull")).unwrap();
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(work.join("mine"), "user edit").unwrap();
        std::fs::write(at.join("pull/partial"), "partial").unwrap();
        let known = here
            .update(&p.id, |p| {
                p.directory = Some(work.to_string_lossy().into_owned());
                p.state = State::Failed;
                p.sessions.push("ses_first".to_owned());
            })
            .unwrap();
        assert!(known.holds());
        assert!(held_sessions(home.path()).contains(&"ses_first".to_owned()));
        here.cancel(&p.id).unwrap();
        assert_eq!(std::fs::read(work.join("mine")).unwrap(), b"user edit");
        assert!(!at.join("pull/partial").exists());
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
        here.work_with(&placement.id, Asked::NoSuchProject, not_cancelled()).await;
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
                source_id: None, legacy: false, name: "app".into(), remote: None, directory: None, how: None, state, progress: None,
                waiting: None, from_checked: false, current: None, behind_reason: None,
                env: Env::default(), error: None, placed: None, env_only: false, pulling: None,
                sessions: vec!["ses_held".into()], beta: Default::default(),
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
        let staging = home.path().join(".kuvo-placing-plc_retry");
        std::fs::create_dir_all(staging.join("clone")).unwrap();
        std::fs::write(staging.join("clone/partial"), "clone bytes\n").unwrap();
        let placement = json!({
            "id": "plc_retry", "from": encode(&[7u8; 32]), "source": "/Users/someone/app", "name": "app",
            "remote": "https://example.invalid/app.git", "directory": folder, "state": "failed",
            "error": {"code": "clone_failed", "message": "Couldn't clone."}, "sessions": ["ses_held"],
            "pulling": {"id": "a".repeat(64), "size": 10},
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
        assert!(ended.pulling.is_none(), "a failed placement keeps no pack");
        assert!(!staging.exists(), "nor its staging folder");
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
        here.copy_here(&failed, not_cancelled()).await;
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
        here.clone_here(&placement, &remote, false).await.unwrap();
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
    async fn git_denied_a_local_clone_folder_never_waits_for_a_key() {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        let here = placements(home.path());
        let p = here.place_member(&encode(&[1; 32]), "/app", None);
        let _ = settled(&here, &p.id).await;
        let folder = here.reserve(&p.id).unwrap();
        let staging = Placements::staging_for(&folder, &p.id).unwrap();
        let source = home.path().join("source");
        local_repo(&source);
        // Change permissions after the write probe, so Git itself sees EACCES.
        let (mut reached, release) = pack::hold_apply_at(&staging.join("clone"));
        let clone = here.clone_here(&p, source.to_str().unwrap(), false);
        let deny = async {
            reached.recv().await.unwrap();
            std::fs::set_permissions(&staging, std::fs::Permissions::from_mode(0o555)).unwrap();
            release.send(()).unwrap();
        };
        let (result, ()) = tokio::join!(clone, deny);
        assert!(matches!(result, Err(CloneFailure::Local(_))), "{result:?}");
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
        let why = here.clone_here(&placement, &remote, false).await.unwrap_err();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(matches!(why, CloneFailure::Local(ref said) if said.contains("isn't writable")), "{why:?}");
        assert_eq!(std::fs::read_dir(&locked).unwrap().count(), 1, "only the reserved folder is there");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_local_staging_error_fails_instead_of_waiting_for_a_key() {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join("box")).unwrap();
        let locked = home.path().join("locked");
        let reserved = locked.join("reserved");
        std::fs::create_dir_all(&reserved).unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o555)).unwrap();
        let placement = json!({
            "id": "plc_local", "from": encode(&[7u8; 32]), "source": "/Users/someone/app", "name": "app",
            "remote": "https://example.invalid/app.git", "directory": reserved, "state": "checking",
            "sessions": ["ses_held"],
        });
        let kept = json!({"formatVersion": 1, "placements": [placement]});
        std::fs::write(file(home.path()), serde_json::to_vec(&kept).unwrap()).unwrap();
        let here = placements(home.path());
        let placement = here.get("plc_local").unwrap();
        here.first(&placement, None, false, not_cancelled()).await;
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
        let ended = here.get("plc_local").unwrap();
        assert_eq!(ended.state, State::Failed, "a local error never waits for a key");
        assert_eq!(ended.waiting, None);
        let error = ended.error.as_ref().expect("a clear reason");
        assert_eq!(error.code, FailCode::CloneFailed);
        assert!(error.message.contains("isn't writable"), "{}", error.message);
        assert_eq!(std::fs::read_dir(&locked).unwrap().count(), 1, "only the reserved folder is there");
    }

    #[test]
    fn a_failed_first_copy_removes_staging_before_forgetting_its_folder() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join("box")).unwrap();
        let folder = home.path().join("projects/app");
        let staging = home.path().join("projects/.kuvo-placing-plc_copy_leak");
        std::fs::create_dir_all(staging.join("project")).unwrap();
        std::fs::write(staging.join("project/README.md"), "staged\n").unwrap();
        let placement = json!({
            "id": "plc_copy_leak", "from": encode(&[7u8; 32]), "source": "/Users/someone/app", "name": "app",
            "directory": folder, "state": "copying", "how": "copy",
        });
        let kept = json!({"formatVersion": 1, "placements": [placement]});
        std::fs::write(file(home.path()), serde_json::to_vec(&kept).unwrap()).unwrap();
        let here = placements(home.path());
        let placement = here.get("plc_copy_leak").unwrap();
        here.copy_failed_at(&placement, &staging, true, true, &folder, "the copy failed".into());
        let failed = here.get("plc_copy_leak").unwrap();
        assert_eq!(failed.state, State::Failed);
        assert!(failed.directory.is_none());
        let error = failed.error.as_ref().expect("a reason");
        assert_eq!(error.code, FailCode::CopyFailed);
        assert_eq!(error.message, "the copy failed");
        assert!(!staging.exists(), "staging is removed even after the folder is forgotten");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cancel_removes_staging_only_after_the_task_ends() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join("box")).unwrap();
        let reserved = home.path().join("reserved");
        std::fs::create_dir_all(&reserved).unwrap();
        let staging = home.path().join(".kuvo-placing-plc_race");
        std::fs::create_dir_all(&staging).unwrap();
        std::fs::write(staging.join("part"), "bytes").unwrap();
        let pulling = json!({"id": "a".repeat(64), "size": 10});
        let placement = json!({
            "id": "plc_race", "from": encode(&[7u8; 32]), "source": "/Users/someone/app", "name": "app",
            "directory": reserved, "state": "copying", "pulling": pulling,
        });
        let kept = json!({"formatVersion": 1, "placements": [placement]});
        std::fs::write(file(home.path()), serde_json::to_vec(&kept).unwrap()).unwrap();
        let here = placements(home.path());
        let cancel = Arc::new(AtomicBool::new(false));
        let (started, started_rx) = tokio::sync::oneshot::channel();
        let (gate, gate_rx) = std::sync::mpsc::channel::<()>();
        let task = {
            let (here, cancel) = (here.clone(), cancel.clone());
            tokio::spawn(async move {
                let _cleanup = TaskCleanup { placements: here, id: "plc_race".into(), cancel };
                let _ = started.send(());
                let _ = gate_rx.recv();
                tokio::task::yield_now().await;
            })
        };
        started_rx.await.unwrap();
        here.running.lock().unwrap().insert("plc_race".into(), Running {
            abort: task.abort_handle(), applying: false, cancel: cancel.clone(), writing: Arc::new(AtomicBool::new(false)), again: false,
        });
        let cancelled = here.cancel("plc_race").unwrap();
        assert_eq!(cancelled.state, State::Cancelled);
        assert!(cancelled.pulling.is_none());
        assert!(cancel.load(Ordering::SeqCst), "the task is told to stop its loops");
        assert!(staging.exists(), "staging stays while the aborted task is still running");
        gate.send(()).unwrap();
        let _ = task.await;
        assert!(!staging.exists(), "staging goes once the task has ended");
    }

    #[tokio::test]
    async fn a_replaced_run_keeps_the_new_runs_staging() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join("box")).unwrap();
        let reserved = home.path().join("reserved");
        std::fs::create_dir_all(&reserved).unwrap();
        let staging = home.path().join(".kuvo-placing-plc_replaced");
        std::fs::create_dir_all(&staging).unwrap();
        std::fs::write(staging.join("fresh"), "new run").unwrap();
        let placement = json!({
            "id": "plc_replaced", "from": encode(&[7u8; 32]), "source": "/Users/someone/app", "name": "app",
            "directory": reserved, "state": "cancelled",
        });
        let kept = json!({"formatVersion": 1, "placements": [placement]});
        std::fs::write(file(home.path()), serde_json::to_vec(&kept).unwrap()).unwrap();
        let here = placements(home.path());
        let task = tokio::spawn(std::future::pending::<()>());
        let new_cancel = Arc::new(AtomicBool::new(false));
        here.running.lock().unwrap().insert("plc_replaced".into(), Running {
            abort: task.abort_handle(), applying: false, cancel: new_cancel, writing: Arc::new(AtomicBool::new(false)), again: false,
        });
        drop(TaskCleanup { placements: here.clone(), id: "plc_replaced".into(), cancel: Arc::new(AtomicBool::new(true)) });
        assert!(staging.exists(), "the old run's cleanup leaves the replaced run's staging alone");
        task.abort();
    }

    #[cfg(unix)]
    #[test]
    fn cancellation_frees_the_staging_name_without_waiting_for_recursive_deletion() {
        use std::os::unix::fs::MetadataExt as _;
        let home = tempfile::tempdir().unwrap();
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().max_blocking_threads(1).build().unwrap();
        rt.block_on(async {
            let here = placements(home.path());
            let p = here.place_member(&encode(&[1; 32]), "/app", None);
            let _ = settled(&here, &p.id).await;
            let folder = here.reserve(&p.id).unwrap();
            let staging = Placements::staging_for(&folder, &p.id).unwrap();
            std::fs::create_dir_all(&staging).unwrap();
            let file = std::fs::File::create(staging.join("old")).unwrap();
            let (go, wait) = tokio::sync::oneshot::channel();
            let (ready, started) = tokio::sync::oneshot::channel();
            let busy = tokio::task::spawn_blocking(move || {
                ready.send(()).unwrap();
                let _ = wait.blocking_recv();
            });
            started.await.unwrap();
            here.cancel(&p.id).unwrap();
            assert!(!staging.exists());
            assert_eq!(file.metadata().unwrap().nlink(), 1);
            std::fs::create_dir(&staging).unwrap();
            std::fs::write(staging.join("new"), "retry").unwrap();
            go.send(()).unwrap();
            busy.await.unwrap();
            tokio::task::spawn_blocking(|| ()).await.unwrap();
            assert_eq!(file.metadata().unwrap().nlink(), 0);
            assert_eq!(std::fs::read(staging.join("new")).unwrap(), b"retry");
        });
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
        here.work_with("plc_gone", Asked::NoSuchProject, not_cancelled()).await;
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
            placed: Placed { head: head.clone(), ..Placed::default() },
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
        here.work("plc_resume", not_cancelled()).await;
        let ended = here.get("plc_resume").unwrap();
        assert_eq!(ended.state, State::Ready);
        assert_eq!(ended.placed.as_ref().and_then(|placed| placed.head.as_deref()), head.as_deref());
        assert!(!staging.exists());
        let listed = kuvo_services::git::read_projects(home.path()).unwrap();
        let reserved_shown = reserved.to_string_lossy();
        assert!(listed.iter().any(|project| project["directory"].as_str() == Some(reserved_shown.as_ref())));
    }

    #[tokio::test]
    async fn cancelling_before_registration_keeps_the_moved_marker_for_retry() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join("box")).unwrap();
        let reserved = home.path().join("reserved");
        local_repo(&reserved);
        let head = projects::git(&reserved, &["rev-parse", "--verify", "--quiet", "HEAD"], &[]).await;
        let staging = home.path().join(".kuvo-placing-plc_moved");
        std::fs::create_dir_all(&staging).unwrap();
        let moved = Moved {
            folder: reserved.to_string_lossy().into_owned(),
            how: How::Clone,
            placed: Placed { head: head.clone(), ..Placed::default() },
            env_copied: false,
        };
        assert!(Placements::write_moved(&staging, &moved).is_ok());
        let placement = json!({
            "id": "plc_moved", "from": encode(&[7u8; 32]), "source": "/Users/someone/app", "name": "app",
            "directory": reserved, "state": "cloning", "how": "clone", "sessions": ["ses_held"],
        });
        let kept = json!({"formatVersion": 1, "placements": [placement]});
        std::fs::write(file(home.path()), serde_json::to_vec(&kept).unwrap()).unwrap();
        let here = placements(home.path());
        let cancelled = here.cancel("plc_moved").unwrap();
        assert_eq!(cancelled.state, State::Cancelled);
        assert!(staging.join("moved.json").exists(), "the move marker stays so a retry can finish registering");
        here.retry("plc_moved").unwrap();
        let ended = settled(&here, "plc_moved").await;
        assert_eq!(ended.state, State::Ready);
        assert_eq!(ended.placed.as_ref().and_then(|placed| placed.head.as_deref()), head.as_deref());
        assert!(!staging.exists(), "staging is cleaned once Ready is saved");
        let listed = kuvo_services::git::read_projects(home.path()).unwrap();
        let reserved_shown = reserved.to_string_lossy();
        assert!(listed.iter().any(|project| project["directory"].as_str() == Some(reserved_shown.as_ref())));
    }

    #[tokio::test]
    async fn a_moved_copy_is_registered_even_when_the_source_is_gone() {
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
            placed: Placed { files, ..Placed::default() },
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
        here.work_with("plc_copy_resume", Asked::NoSuchProject, not_cancelled()).await;
        let ended = here.get("plc_copy_resume").unwrap();
        assert_eq!(ended.state, State::Ready);
        assert!(ended.placed.is_some());
        assert_eq!(ended.current, None);
        assert!(!staging.exists());
    }

    #[tokio::test]
    async fn finish_moved_only_adopts_after_the_move_completed() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join("box")).unwrap();
        let reserved = home.path().join("reserved");
        local_repo(&reserved);
        let head = projects::git(&reserved, &["rev-parse", "--verify", "--quiet", "HEAD"], &[]).await;
        let staging = home.path().join(".kuvo-placing-plc_still_staged");
        std::fs::create_dir_all(staging.join("clone")).unwrap();
        std::fs::write(staging.join("clone/partial.txt"), "still staged\n").unwrap();
        let moved = Moved {
            folder: reserved.to_string_lossy().into_owned(),
            how: How::Clone,
            placed: Placed { head: head.clone(), ..Placed::default() },
            env_copied: false,
        };
        assert!(Placements::write_moved(&staging, &moved).is_ok());
        let placement = json!({
            "id": "plc_still_staged", "from": encode(&[7u8; 32]), "source": "/Users/someone/app", "name": "app",
            "directory": reserved, "state": "cloning", "how": "clone",
        });
        let kept = json!({"formatVersion": 1, "placements": [placement]});
        std::fs::write(file(home.path()), serde_json::to_vec(&kept).unwrap()).unwrap();
        let here = placements(home.path());
        let placement = here.get("plc_still_staged").unwrap();
        assert!(!here.finish_moved(&placement, false).await, "not adopted while the staged clone is still there");
        assert_eq!(here.get("plc_still_staged").unwrap().state, State::Cloning);
        assert!(!staging.exists(), "the stale marker and staging are removed");

        let outer_home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(outer_home.path().join("box")).unwrap();
        let outer = outer_home.path().join("outer");
        local_repo(&outer);
        let outer_head = projects::git(&outer, &["rev-parse", "--verify", "--quiet", "HEAD"], &[]).await;
        let nested = outer.join("reserved");
        std::fs::create_dir_all(&nested).unwrap();
        let staging = outer_home.path().join(".kuvo-placing-plc_no_git");
        std::fs::create_dir_all(&staging).unwrap();
        let moved = Moved {
            folder: nested.to_string_lossy().into_owned(),
            how: How::Clone,
            placed: Placed { head: outer_head, ..Placed::default() },
            env_copied: false,
        };
        assert!(Placements::write_moved(&staging, &moved).is_ok());
        let placement = json!({
            "id": "plc_no_git", "from": encode(&[7u8; 32]), "source": "/Users/someone/app", "name": "app",
            "directory": nested, "state": "cloning", "how": "clone",
        });
        let kept = json!({"formatVersion": 1, "placements": [placement]});
        std::fs::write(file(outer_home.path()), serde_json::to_vec(&kept).unwrap()).unwrap();
        let here = placements(outer_home.path());
        let placement = here.get("plc_no_git").unwrap();
        assert!(!here.finish_moved(&placement, false).await, "a clone needs its own .git to be adopted");
        assert_eq!(here.get("plc_no_git").unwrap().state, State::Cloning);
        assert!(!nested.join(".git").exists());

        let copy_home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(copy_home.path().join("box")).unwrap();
        let copied = copy_home.path().join("reserved");
        std::fs::create_dir_all(&copied).unwrap();
        std::fs::write(copied.join("README.md"), "hello\n").unwrap();
        let (files, _) = pack::working(&copied, false).await.unwrap();
        let staging = copy_home.path().join(".kuvo-placing-plc_copy_staged");
        std::fs::create_dir_all(staging.join("project")).unwrap();
        std::fs::write(staging.join("project/README.md"), "hello\n").unwrap();
        let moved = Moved {
            folder: copied.to_string_lossy().into_owned(),
            how: How::Copy,
            placed: Placed { files, ..Placed::default() },
            env_copied: false,
        };
        assert!(Placements::write_moved(&staging, &moved).is_ok());
        let placement = json!({
            "id": "plc_copy_staged", "from": encode(&[7u8; 32]), "source": "/Users/someone/app", "name": "app",
            "directory": copied, "state": "copying", "how": "copy",
        });
        let kept = json!({"formatVersion": 1, "placements": [placement]});
        std::fs::write(file(copy_home.path()), serde_json::to_vec(&kept).unwrap()).unwrap();
        let here = placements(copy_home.path());
        let placement = here.get("plc_copy_staged").unwrap();
        assert!(!here.finish_moved(&placement, false).await, "not adopted while the staged copy is still there");
        assert_eq!(here.get("plc_copy_staged").unwrap().state, State::Copying);
    }

    #[tokio::test]
    async fn a_copy_is_linked_to_the_id_its_project_has_there() {
        let home = tempfile::tempdir().unwrap();
        let (source, copy) = (home.path().join("source"), home.path().join("copy"));
        std::fs::create_dir_all(home.path().join("box")).unwrap();
        std::fs::create_dir_all(&source).unwrap();
        let list = json!({"version": 1, "projects": [
            {"id": "project_there", "directory": source, "folders": []}, {"id": "project_here", "directory": copy, "folders": []},
        ]});
        std::fs::write(home.path().join("box/projects.json"), list.to_string()).unwrap();
        let told = serde_json::to_value(source::facts(home.path(), &source.to_string_lossy()).await.unwrap()).unwrap();
        assert_eq!(told["id"], "project_there");
        // (A computer from before says none, and its answer is read as before.)
        let mut before = told.clone();
        before.as_object_mut().unwrap().remove("id");
        assert_eq!(serde_json::from_value::<Facts>(before).unwrap().id, None);

        let placement = |id: Option<&str>| {
            let mut placement = json!({"id": "plc_a", "from": "key", "source": source, "name": "app", "state": "ready"});
            if let Some(id) = id { placement["sourceId"] = json!(id); }
            serde_json::from_value::<Placement>(placement).unwrap()
        };
        let here = placements(home.path());
        for id in [None, Some("project_there")] {
            here.placed_from(&copy, &placement(id));
            let mut from = json!({"computer": "key", "directory": source});
            if let Some(id) = id { from["id"] = json!(id); }
            let projects = kuvo_services::git::read_projects(home.path()).unwrap();
            assert_eq!((&projects[1]["placedFrom"], &projects[1]["id"]), (&from, &json!("project_here")));
        }
    }

    /// A project placed once at `<home>/placed` (as placement `id`), and a refresh of it pulled
    /// into staging, ready to apply: the source then has a new commit and two unsaved changes.
    struct Refresh {
        folder: PathBuf,
        staging: PathBuf,
        part: PathBuf,
        placed: Placed,
        new_head: Option<String>,
    }

    async fn refresh_pulled(home: &Path, id: &str) -> Refresh {
        std::fs::create_dir_all(home.join("box")).unwrap();
        let source = home.join("source");
        local_repo(&source);
        let directory = source.to_string_lossy().into_owned();
        let projects = json!({"version": 1, "projects": [{"directory": &directory, "name": "app"}]});
        std::fs::write(home.join("box/projects.json"), serde_json::to_vec(&projects).unwrap()).unwrap();
        let first = pack::build(home, &directory, "x", &pack::Ask::default()).await.unwrap();
        let staging = home.join(format!(".kuvo-placing-{id}"));
        let folder = home.join("placed");
        let first_applied = pack::apply(
            &pack::pack_path(home, &first.id), &staging, &folder, None, None,
            Arc::new(AtomicBool::new(false)), None,
        ).await.unwrap().unwrap();
        let placed = first_applied.placed;

        let settings = home.join("git-settings");
        std::fs::write(&settings, "").unwrap();
        let git = |args: &[&str]| {
            let ok = std::process::Command::new("git")
                .args(args)
                .current_dir(&source)
                .env("GIT_CONFIG_GLOBAL", &settings)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .is_ok_and(|status| status.success());
            assert!(ok, "git {args:?}");
        };
        std::fs::write(source.join("README.md"), "second\n").unwrap();
        git(&["add", "-A"]);
        git(&["commit", "-q", "-m", "second"]);
        let new_head = projects::git(&source, &["rev-parse", "--verify", "--quiet", "HEAD"], &[]).await;
        std::fs::write(source.join("README.md"), "third\n").unwrap();
        std::fs::write(source.join("extra.txt"), "extra\n").unwrap();
        let ask = pack::Ask { have: placed.head.clone(), files: placed.files.clone(), ..Default::default() };
        let refresh = pack::build(home, &directory, "x", &ask).await.unwrap();
        let part = staging.join(format!("{}.part", refresh.id));
        std::fs::create_dir_all(&staging).unwrap();
        std::fs::copy(pack::pack_path(home, &refresh.id), &part).unwrap();

        let placement = json!({
            "id": id, "from": encode(&[7u8; 32]), "source": "/Users/someone/app", "name": "app",
            "directory": folder, "state": "copying", "how": "copy", "sessions": ["ses_held"],
            "placed": serde_json::to_value(&placed).unwrap(),
        });
        let kept = json!({"formatVersion": 1, "placements": [placement]});
        std::fs::write(file(home), serde_json::to_vec(&kept).unwrap()).unwrap();
        Refresh { folder, staging, part, placed, new_head }
    }

    #[tokio::test]
    async fn retry_waits_for_the_cancelled_unpack_before_reusing_staging() {
        let home = tempfile::tempdir().unwrap();
        let id = "plc_unpack";
        let Refresh { folder, staging, part, placed, .. } = refresh_pulled(home.path(), id).await;
        let here = placements(home.path());
        let placement = here.get(id).unwrap();
        let (mut reached, release) = pack::hold_at(&pack::UNPACK_HOLD, &part);
        let path = staging.clone();
        here.start(id, false, move |places, _, cancel| async move {
            places.copy_pulled(&placement, false, false, &folder, &path, &part, Some(&placed), cancel).await;
        });
        reached.recv().await.unwrap();
        here.cancel(id).unwrap();
        here.retry(id).unwrap();
        // The retry must not be able to finish or clean the staging directory
        // while the unpacker can still write to it.
        let queued = here.running.lock().unwrap().get(id).is_some_and(|run| run.again);
        release.send(()).unwrap();
        assert!(queued);
        assert_eq!(settled(&here, id).await.state, State::Ready);
        assert!(!staging.exists());
    }

    #[tokio::test]
    async fn stopping_a_fast_forward_keeps_the_hold_until_the_new_commit_is_recorded() {
        let home = tempfile::tempdir().unwrap();
        let Refresh { folder, new_head, .. } = refresh_pulled(home.path(), "plc_fast").await;
        let source = home.path().join("source");
        projects::git(&folder, &["remote", "add", "origin", source.to_str().unwrap()], &[]).await.unwrap();
        let facts = Facts { git: true, remote: Some("origin".into()), head: new_head.clone(), ..Facts::default() };
        let here = placements(home.path());
        let (mut reached, release) = pack::hold_apply_at(&folder);
        here.start("plc_fast", false, move |places, id, cancel| async move {
            places.work_with(&id, Asked::Facts(facts), cancel).await;
        });
        tokio::time::timeout(Duration::from_secs(15), reached.recv()).await.unwrap().unwrap();
        assert_eq!(here.cancel("plc_fast").unwrap().state, State::Updating);
        assert_eq!(held_sessions(home.path()), ["ses_held"]);
        release.send(()).unwrap();
        let ended = settled(&here, "plc_fast").await;
        assert_eq!(ended.state, State::Cancelled);
        assert_eq!(ended.placed.unwrap().head, new_head);
        assert_eq!(std::fs::read_to_string(folder.join("README.md")).unwrap(), "second\n");
        assert!(!folder.join(".git/index.lock").exists());
        assert!(held_sessions(home.path()).is_empty());
    }

    #[tokio::test]
    async fn two_reservations_for_the_same_name_have_separate_folders() {
        let home = tempfile::tempdir().unwrap();
        let here = placements(home.path());
        let first = here.place_member(&encode(&[1; 32]), "/first/app", None);
        let second = here.place_member(&encode(&[2; 32]), "/other/app", None);
        let a = here.reserve(&first.id).unwrap();
        let b = here.reserve(&second.id).unwrap();
        assert_ne!(a, b);
        assert_eq!(a, here.reserve(&first.id).unwrap());
        assert!(a.is_dir() && b.is_dir());
    }

    #[tokio::test]
    async fn cancelling_a_refresh_during_apply_finishes_it_and_saves_cancelled() {
        let home = tempfile::tempdir().unwrap();
        let Refresh { folder, staging, part, placed, new_head } = refresh_pulled(home.path(), "plc_refresh").await;
        let here = placements(home.path());
        let placement = here.get("plc_refresh").unwrap();
        let (mut reached, release) = pack::hold_apply_at(&folder);
        let cancel = Arc::new(AtomicBool::new(false));
        let writing = Arc::new(AtomicBool::new(false));
        let (ready, ready_rx) = tokio::sync::oneshot::channel();
        let (go, go_rx) = tokio::sync::oneshot::channel();
        let task = {
            let (here, cancel, folder, staging, part, placement, placed) = (
                here.clone(), cancel.clone(), folder.clone(), staging.clone(), part.clone(), placement, placed.clone(),
            );
            tokio::spawn(async move {
                let _cleanup = TaskCleanup { placements: here.clone(), id: "plc_refresh".into(), cancel: cancel.clone() };
                let _ = ready.send(());
                let _ = go_rx.await;
                here.copy_pulled(&placement, false, false, &folder, &staging, &part, Some(&placed), cancel).await;
            })
        };
        ready_rx.await.unwrap();
        here.running.lock().unwrap().insert("plc_refresh".into(), Running {
            abort: task.abort_handle(), applying: false, cancel: cancel.clone(), writing: writing.clone(), again: false,
        });
        go.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(10), reached.recv()).await.unwrap().unwrap();
        assert!(writing.load(Ordering::SeqCst), "apply marked the refresh as writing the project");
        let stopping = here.cancel("plc_refresh").unwrap();
        assert_eq!(stopping.state, State::Copying, "still under way while it finishes writing");
        use kuvo_engine::ProjectPlaces as _;
        assert!(here.holds("ses_held"), "and its sessions' messages still wait, so no agent works in it meanwhile");
        assert!(!task.is_finished(), "cancelling a refresh past the keep loop lets it finish");
        release.send(()).unwrap();
        task.await.unwrap();

        let ended = here.get("plc_refresh").unwrap();
        assert_eq!(ended.state, State::Cancelled);
        let new_placed = ended.placed.as_ref().expect("the refresh result is kept");
        assert_eq!(new_placed.head, new_head);
        assert_eq!(std::fs::read_to_string(folder.join("README.md")).unwrap(), "third\n");
        assert_eq!(std::fs::read_to_string(folder.join("extra.txt")).unwrap(), "extra\n");
        assert!(!folder.join(".git/index.lock").exists());
        assert!(!pack::own_changes(&folder, new_placed).await, "the folder matches what's recorded, so retry isn't stuck");
        assert!(!staging.exists());
        here.retry("plc_refresh").unwrap();
        assert_eq!(settled(&here, "plc_refresh").await.state, State::Ready);
    }

    /// Stop while a refresh writes the project, then Try Again before it's done: the retry waits
    /// for that write to end and then runs once, never a second run beside it.
    #[tokio::test]
    async fn try_again_while_a_stopped_refresh_still_writes_waits_for_it() {
        let home = tempfile::tempdir().unwrap();
        let Refresh { folder, staging, part, placed, new_head } = refresh_pulled(home.path(), "plc_again").await;
        let here = placements(home.path());
        let placement = here.get("plc_again").unwrap();
        let (mut reached, release) = pack::hold_apply_at(&folder);
        let runs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = runs.clone();
        here.start("plc_again", false, move |placements, id, cancel| async move {
            counted.fetch_add(1, Ordering::SeqCst);
            placements.copy_pulled(&placement, false, false, &folder, &staging, &part, Some(&placed), cancel).await;
            let _ = id;
        });
        tokio::time::timeout(Duration::from_secs(10), reached.recv()).await.unwrap().unwrap();
        let first_run = here.running.lock().unwrap().get("plc_again").map(|task| task.cancel.clone()).unwrap();

        assert_eq!(here.cancel("plc_again").unwrap().state, State::Copying, "still under way while it writes");
        assert_eq!(here.retry("plc_again").unwrap().state, State::Copying);
        use kuvo_engine::ProjectPlaces as _;
        assert!(here.holds("ses_held"), "its sessions' messages wait for the write");
        {
            let running = here.running.lock().unwrap();
            let task = running.get("plc_again").expect("the stopped run is still listed while it writes");
            assert!(Arc::ptr_eq(&task.cancel, &first_run), "no second run started beside it");
            assert!(task.again, "the retry waits for it");
        }
        assert_eq!(runs.load(Ordering::SeqCst), 1);

        let mut changed = here.changed();
        release.send(()).unwrap();
        let ended = tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let now = here.get("plc_again").unwrap();
                let idle = here.running.lock().unwrap().get("plc_again").is_none_or(|task| task.abort.is_finished());
                if now.state == State::Ready && idle { return now; }
                changed.changed().await.unwrap();
            }
        }).await.unwrap();
        assert_eq!(runs.load(Ordering::SeqCst), 1, "the retry ran as an ordinary run, after the stopped one");
        let ended_placed = ended.placed.as_ref().expect("the refresh result is kept");
        assert_eq!(ended_placed.head, new_head);
        let folder = home.path().join("placed");
        assert_eq!(std::fs::read_to_string(folder.join("README.md")).unwrap(), "third\n");
        assert_eq!(std::fs::read_to_string(folder.join("extra.txt")).unwrap(), "extra\n");
        assert!(!pack::own_changes(&folder, ended_placed).await, "the folder is whole and matches what's recorded");
        assert_ne!(ended.behind_reason.as_deref(), Some("has_own_changes"));
    }

    /// Stop while a refresh writes the project: the look-again loop passing meanwhile never
    /// starts it again, so it ends Stopped once the write is done.
    #[tokio::test]
    async fn the_look_again_loop_never_undoes_a_stop_while_a_refresh_writes() {
        let home = tempfile::tempdir().unwrap();
        let Refresh { folder, staging, part, placed, new_head } = refresh_pulled(home.path(), "plc_stays").await;
        let here = placements(home.path());
        let placement = here.get("plc_stays").unwrap();
        let (mut reached, release) = pack::hold_apply_at(&folder);
        let (folder_, staging_) = (folder.clone(), staging.clone());
        here.start("plc_stays", false, move |placements, _id, cancel| async move {
            placements.copy_pulled(&placement, false, false, &folder_, &staging_, &part, Some(&placed), cancel).await;
        });
        tokio::time::timeout(Duration::from_secs(10), reached.recv()).await.unwrap().unwrap();
        assert_eq!(here.cancel("plc_stays").unwrap().state, State::Copying, "still under way while it writes");
        here.look_again();
        assert!(!here.running.lock().unwrap().get("plc_stays").expect("still running").again, "the loop doesn't ask it again");

        let mut changed = here.changed();
        release.send(()).unwrap();
        let ended = tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let now = here.get("plc_stays").unwrap();
                let idle = here.running.lock().unwrap().get("plc_stays").is_none_or(|task| task.abort.is_finished());
                if !now.state.busy() && idle { return now; }
                changed.changed().await.unwrap();
            }
        }).await.unwrap();
        assert_eq!(ended.state, State::Cancelled, "a Stop stays a Stop");
        assert_eq!(ended.placed.as_ref().and_then(|p| p.head.clone()), new_head, "the write it finished is recorded");
        here.look_again();
        assert_eq!(here.get("plc_stays").unwrap().state, State::Cancelled, "and the loop leaves it stopped");
        assert!(here.running.lock().unwrap().get("plc_stays").is_none());
        assert_eq!(std::fs::read_to_string(folder.join("README.md")).unwrap(), "third\n");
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
            tokio::spawn(async move { here.clone_here(&placement, &remote, false).await })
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
        here.clone_here(&placement, &remote, false).await.unwrap();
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
            let folder = here.new_folder(name).unwrap();
            assert!(folder.starts_with(&root), "{name}: {}", folder.display());
            assert_eq!(folder.parent(), Some(root.as_path()), "{name}: {}", folder.display());
        }
    }

    #[tokio::test]
    async fn only_the_source_computer_can_look_up_a_copy_for_env_sharing() {
        let home = tempfile::tempdir().unwrap();
        let here = placements(home.path());
        let first = here.place_member(&encode(&[1; 32]), "/first/app", None);
        here.update(&first.id, |p| {
            p.env.found.push(".env".into());
            p.sessions.push("ses_env".into());
        });
        let local = here.session_project("ses_env", true).await.unwrap();
        assert!(local["env"]["shown"].is_null());
        let remote = here.session_project("ses_env", false).await.unwrap();
        assert_eq!(remote["env"]["shown"]["action"]["id"], "copy_env");
        let look = json!({"action":{"action":"look", "placement":first.id}});
        assert!(here.answer([2; 32], look.clone()).await.is_err());
        let own = here.answer([1; 32], look).await.unwrap();
        assert_eq!(own["placement"]["source"], "/first/app");
        assert_eq!(own["placement"]["env"]["shown"]["action"]["id"], "copy_env");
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
        for said in ["fatal: unable to access: Could not resolve host: github.com", "git took too long", projects::KEYS_LATE] {
            assert!(!refused_entry(said), "{said}");
        }
    }
}
