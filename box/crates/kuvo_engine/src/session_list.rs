//! A local session list that can be followed by the line and read by the peers crate.

mod activity;
mod engine_facts;
mod work;

use engine_facts::EngineFacts;

use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::Path,
    sync::Arc,
};

use http::StatusCode;
use kuvo_os::watch::{Notice, Options, Subscription, WatchHub};
use kuvo_protocol::routes::{
    get_kuvo_sessions_list as read, get_kuvo_sessions_list_events as events,
    get_kuvo_sessions_page as page,
};
use kuvo_server::{Access, JsonLine, Refusal, Registry, RouteReply};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::{
    sync::{mpsc, watch},
    task::JoinSet,
    time,
};
use tokio_util::sync::CancellationToken;

use crate::{
    Engine, api,
    conversation::{Blocked, Moments},
    sessions::{Session, typed},
};
use kuvo_store::background::AtWork;

pub use activity::{Activity, ActivityState};

#[derive(Clone)]
pub struct LocalSessions {
    snapshot: watch::Receiver<Option<Arc<Snapshot>>>,
    refresh: mpsc::Sender<()>,
    ask_changes: watch::Receiver<Arc<crate::asks::Book>>,
    _tasks: Arc<ListTasks>,
}

#[derive(Clone, Default)]
pub struct SessionCatalog(Option<Arc<Snapshot>>);

impl SessionCatalog {
    fn facts(&self, id: &str) -> Option<&Facts> {
        Some(&self.0.as_ref()?.sessions.get(id)?.facts)
    }

    pub fn title(&self, id: &str) -> Option<&str> {
        self.facts(id)?.extra.get("title")?.as_str().filter(|title| !title.is_empty())
    }

    pub fn line<'a>(&'a self, id: &str) -> impl DoubleEndedIterator<Item = &'a str> + use<'a> {
        self.facts(id)
            .and_then(|facts| facts.extra.get("line"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
    }

    /// Folders used by unarchived project conversations, in inventory order.
    pub fn project_folders(&self) -> Option<impl Iterator<Item = (&str, u64)>> {
        Some(self.0.as_ref()?.sessions.values().filter_map(|row| {
            let facts = &row.facts;
            (facts.kind == Kind::Project && !facts.flag("archived"))
                .then(|| (facts.project().filter(|project| Path::new(project).is_absolute()).unwrap_or(&facts.directory), facts.updated))
        }))
    }

    pub fn running(&self, id: &str) -> bool {
        self.facts(id).is_some_and(|facts| facts.flag("running"))
    }
}

struct ListTasks {
    list: tokio::task::JoinHandle<()>,
    limits: tokio::task::JoinHandle<()>,
    /// What's asked of you on the engine's own conversations: none now.
    _asks: watch::Sender<Arc<crate::asks::Book>>,
    stop: CancellationToken,
}

impl Drop for ListTasks {
    fn drop(&mut self) {
        self.stop.cancel();
        self.list.abort();
        self.limits.abort();
    }
}

impl LocalSessions {
    pub(crate) fn names(&self, here: Option<&str>) -> Vec<crate::naming::Name> {
        use crate::naming::{Kind as AgentKind, Name};
        let current = self.snapshot.borrow();
        let Some(snapshot) = current.as_deref() else {
            return Vec::new();
        };
        let mut rows = snapshot.sessions.iter().collect::<Vec<_>>();
        rows.sort_by(|(a, one), (b, other)| {
            other
                .facts
                .updated
                .cmp(&one.facts.updated)
                .then_with(|| a.cmp(b))
        });
        rows.into_iter()
            .filter_map(|(id, row)| {
                let facts = &row.facts;
                if facts.flag("archived") || facts.flag("away") {
                    return None;
                }
                let title = facts
                    .extra
                    .get("title")?
                    .as_str()
                    .filter(|title| !title.is_empty() && *title != "New session")?;
                let kind = match facts.kind {
                    Kind::Bot => AgentKind::Bot,
                    Kind::Project | Kind::Chat => AgentKind::Session,
                    Kind::Hidden | Kind::Seat | Kind::Subagent => return None,
                };
                let project = facts
                    .project()
                    .and_then(|folder| {
                        snapshot
                            .projects
                            .get(folder)
                            .and_then(|project| project["name"].as_str())
                            .or_else(|| {
                                Path::new(folder).file_name().and_then(|name| name.to_str())
                            })
                    })
                    .map(str::to_owned);
                Some(Name {
                    session: id.clone(),
                    name: title.to_owned(),
                    kind,
                    project,
                    machine: here.map(str::to_owned),
                    about: None,
                })
            })
            .collect()
    }

    /// Only changes to the archived inventory need another owner-menu read.
    pub fn archive_revision(&self) -> Option<ArchiveRevision> {
        let snapshot = self.snapshot.borrow();
        let snapshot = snapshot.as_deref()?;
        let rows = snapshot
            .archived
            .iter()
            .flat_map(|group| group["sessions"].as_array().into_iter().flatten())
            .filter_map(|id| snapshot.sessions.get(id.as_str()?).map(|row| row.seq))
            .collect();
        Some(ArchiveRevision {
            groups: snapshot.archived.clone(),
            rows,
            pending: snapshot.pending.clone(),
            epoch: snapshot.epoch.clone(),
        })
    }

    /// The compatible on-disk representation, passed in memory to the peer publisher.
    /// The list as last published, in its on-disk shape. Every reader of one list shares one
    /// copy: it was made again for each, the whole list each time (#5165).
    pub fn latest_record(&self) -> Option<Arc<Value>> {
        self.snapshot.borrow().clone()?.record()
    }

    /// An immutable typed view of the local session inventory. Readers that
    /// only need a title, ancestry or running state need not encode or decode
    /// the compatible on-disk representation.
    pub fn catalog(&self) -> SessionCatalog {
        SessionCatalog(self.snapshot.borrow().clone())
    }

    pub(crate) fn snapshot_now(&self) -> Option<Arc<Snapshot>> {
        self.snapshot.borrow().clone()
    }

    pub(crate) fn knows_folder(&self, matches: impl Fn(&str) -> bool) -> bool {
        self.snapshot.borrow().as_ref().is_some_and(|snapshot| {
            snapshot
                .sessions
                .values()
                .any(|row| matches(&row.facts.directory))
        })
    }

    pub async fn changed(&mut self) -> bool {
        self.snapshot.changed().await.is_ok()
    }

    /// Until the list has `id`, a conversation just made here (it's read again for it), or `most`
    /// passes: what's started is on the list when the start answers.
    pub(crate) async fn until_listed(&self, id: &str, most: std::time::Duration) {
        let mut changes = self.snapshot.clone();
        let listed = changes.wait_for(|now| now.as_ref().is_some_and(|list| list.has_local(id)));
        let _ = tokio::time::timeout(most, listed).await;
    }

    pub(crate) fn start(engine: Engine) -> Self {
        let (refresh, mut requests) = mpsc::channel(1);
        let (updates, snapshot) = watch::channel(None);
        let stop = CancellationToken::new();
        let (agent_revision, revisions) = watch::channel(0);
        let (ask_updates, mut ask_changes) = watch::channel(Arc::new(crate::asks::Book::default()));
        let (moments, mut thought) = watch::channel(Arc::new(Moments::default()));
        let events = engine.agent_sessions.get().and_then(|source| source.events());
        let following = stop.clone();
        let limits = crate::queue::watch_limits(engine.clone(), stop.clone());
        let known_asks = ask_changes.clone();
        let mut external = engine.external_asks.as_ref().map(|source| source.waiting());
        let mut agent_asks = engine.agent_sessions.get().and_then(|source| source.waiting());
        let mut agent_runs = engine
            .agent_sessions
            .get()
            .and_then(|source| source.running_changes());
        let list = tokio::spawn(async move {
            let kept = load(&engine.home).await;
            let existed = kept.is_some();
            let mut last = kept.unwrap_or_else(Snapshot::new);
            if last.owner.is_some() {
                last.seq += 1_000_000;
                last.floor = last.seq;
            }
            // (Those stopped on an error or a limit as it was kept: stopped still, until they run.)
            let seed = last.sessions.iter().filter_map(|(id, row)| Some((id.clone(), row.facts.kept_stop()?))).collect();
            crate::conversation::moments(events, seed, moments, following);
            last.owner = Some(std::process::id());
            last.started = Some(format!("{:x}-{:x}", crate::disk::now(), std::process::id()));
            if existed {
                let mut cached = last.clone();
                // (The coding agents' rows come with the first read.)
                cached.pending = vec!["bridge".to_owned()];
                updates.send_replace(Some(Arc::new(cached)));
            }
            let mut first = true;
            let mut state = engine.states();
            let files = WatchHub::default();
            let mut edits = files
                .subscribe(
                    engine.home.join("box"),
                    Options {
                        create: true,
                        ..Options::default()
                    },
                )
                .await
                .ok();
            let mut background_edits = files
                .subscribe(
                    engine.home.join("run/work"),
                    Options {
                        create: true,
                        ..Options::default()
                    },
                )
                .await
                .ok();
            let mut agent_edits = if engine.agent_sessions.get().is_some() {
                files
                    .subscribe(
                        engine.home.join("agents/sessions"),
                        Options {
                            create: true,
                            recursive: true,
                        },
                    )
                    .await
                    .ok()
            } else {
                None
            };
            // Each subscription begins with a synthetic Rescan. The initial inventory is
            // taken after the watches are armed, so that notice is already accounted for.
            // Later rescan/failure notices really do mean a possibly missed change.
            for subscription in [&mut edits, &mut background_edits, &mut agent_edits]
                .into_iter()
                .flatten()
            {
                let _ = subscription.recv().await;
            }
            // The agents' saved rows have their own source. Keep their baseline even
            // while the first engine inventory is in flight: a watcher rescan of an
            // unchanged agent directory must not invalidate that engine page.
            let mut agents = agent_rows(&engine).await.map(Arc::new);
            let mut inventory: Option<(u64, Inventory, EngineFacts)> = None;
            let mut reads = JoinSet::new();
            let mut read_again = true;
            // The kept list is a restart seed, not the live delivery channel.
            // Checkpoint the newest published list at most once per five seconds.
            let mut checkpoint = Checkpoint::new(&last);
            loop {
                if read_again && reads.is_empty() {
                    read_again = false;
                    let at = *revisions.borrow();
                    let reader = engine.clone();
                    let previous = inventory
                        .as_ref()
                        .map(|(_, _, facts)| Arc::clone(&facts.databases));
                    let bridge_rows = agents.clone();
                    reads.spawn(async move {
                        let (rows, mut facts) = tokio::join!(
                            Inventory::read(&reader, bridge_rows),
                            engine_facts::read(&reader.home, previous)
                        );
                        let rows = rows?;
                        facts.add_linked(rows.rows()).await;
                        Some((at, rows, facts))
                    });
                }
                let has_agent_asks = agent_asks.as_ref().is_some_and(|asks| !asks.borrow().is_empty());
                tokio::select! {
                    biased;
                    // (A finished read first: notices that change nothing mustn't keep it from landing.)
                    finished = reads.join_next(), if !reads.is_empty() => {
                        let Some(Ok(Some((at, rows, facts)))) = finished else { continue; };
                        if at != *revisions.borrow() { continue; }
                        inventory = Some((at, rows, facts));
                    },
                    _ = checkpoint.due() => {
                        checkpoint.flush(&engine.home).await;
                        continue;
                    },
                    next = requests.recv() => {
                        if next.is_none() { break; }
                        refresh_agents(&engine, &mut agents, &agent_revision).await;
                        read_again = true;
                        continue;
                    },
                    changed = ask_changes.changed() => {
                        if changed.is_err() { break; }
                    },
                    changed = thought.changed() => {
                        if changed.is_err() { break; }
                        if !first && last.apply_moments(&thought.borrow_and_update()) {
                            checkpoint.offer(&engine.home, publish(&updates, &last)).await;
                        }
                        continue;
                    },
                    changed = async {
                        match &mut external {
                            Some(external) => external.changed().await,
                            None => std::future::pending().await,
                        }
                    } => {
                        if changed.is_err() { external = None; }
                    },
                    changed = async {
                        match &mut agent_asks {
                            Some(asks) => asks.changed().await,
                            None => std::future::pending().await,
                        }
                    } => {
                        if changed.is_err() { agent_asks = None; }
                    },
                    changed = state.changed() => {
                        if changed.is_err() { break; }
                        refresh_agents(&engine, &mut agents, &agent_revision).await;
                        read_again = true;
                        continue;
                    },
                    changed = project_changes(&mut edits) => match changed {
                        None => { edits = None; continue; },
                        Some(()) => {},
                    },
                    changed = background_changes(&mut background_edits, has_agent_asks) => match changed {
                        None => { background_edits = None; continue; },
                        Some(()) => {},
                    },
                    changed = agent_changes(&mut agent_edits) => {
                        match changed {
                            Some(()) => {
                                // A watch can report a stream reconfiguration, a
                                // rewritten identical record or another event in
                                // the agent folder. Recheck the agent rows, but
                                // don't invalidate OpenCode's unchanged inventory.
                                read_again |= refresh_agents(&engine, &mut agents, &agent_revision).await;
                            }
                            None => agent_edits = None,
                        }
                        continue;
                    },
                    changed = async {
                        match &mut agent_runs {
                            Some(changes) => changes.changed().await,
                            None => std::future::pending().await,
                        }
                    } => {
                        if changed.is_ok() {
                            read_again |= refresh_agents(&engine, &mut agents, &agent_revision).await;
                        } else {
                            agent_runs = None;
                        }
                        continue;
                    },
                }
                let Some((began, inventory, facts)) = &inventory else {
                    // Mark an ask heard even while there is no complete engine inventory.
                    ask_changes.borrow_and_update();
                    continue;
                };
                let mut book = ask_changes.borrow_and_update().clone();
                if let Some(external) = &external {
                    crate::asks::include_external(Arc::make_mut(&mut book), &external.borrow());
                }
                if let Some(asks) = &agent_asks {
                    crate::asks::include_agents(Arc::make_mut(&mut book), &asks.borrow());
                }
                let (projects, worktrees) = tokio::join!(
                    read_projects(&engine.home),
                    crate::worktree_notes::read(&engine.home)
                );
                let Ok(worktrees) = worktrees else {
                    continue;
                };
                let (mut sessions, projects, archived, needs_you) = measure(
                    inventory.rows(),
                    inventory.retained(&last),
                    &engine.home,
                    &projects,
                    &worktrees.filed,
                    facts,
                    &book,
                );
                let published = {
                    let revision = revisions.borrow();
                    if *revision != *began {
                        // The feed queued another read. A stale page cannot revive a deleted row.
                        continue;
                    }
                    let moments = thought.borrow_and_update();
                    for (id, facts) in &mut sessions {
                        facts.moments(id, &moments);
                    }
                    let write_first = std::mem::take(&mut first);
                    (last.commit(sessions, projects, archived, needs_you, inventory) || write_first)
                        .then(|| publish(&updates, &last))
                };
                if let Some(saved) = published {
                    checkpoint.offer(&engine.home, saved).await;
                }
            }
        });
        Self {
            snapshot,
            refresh,
            ask_changes: known_asks,
            _tasks: Arc::new(ListTasks {
                list,
                limits,
                _asks: ask_updates,
                stop,
            }),
        }
    }

    pub(crate) fn ask_changes(&self) -> watch::Receiver<Arc<crate::asks::Book>> {
        let mut changes = self.ask_changes.clone();
        changes.mark_unchanged();
        changes
    }

    /// The conversations with unread turns in the selected project (or all projects and chats).
    /// A project's bots are named by their descriptors. Subagents inherit their parent's place.
    pub async fn unread_conversations(
        &mut self,
        project: Option<&str>,
        project_bots: &BTreeSet<String>,
        cancel: &CancellationToken,
    ) -> Option<Vec<(String, u64)>> {
        let listed = tokio::select! {
            result = time::timeout(api::WAIT, self.snapshot.wait_for(|snapshot|
                snapshot.as_ref().is_some_and(|snapshot| snapshot.pending.is_empty()))) => {
                result.ok()?.ok()?.clone()?
            }
            () = cancel.cancelled() => return None,
        };
        let in_project = |id: &str| {
            let Some(project) = project else {
                return true;
            };
            let mut current = id.to_owned();
            let mut seen = BTreeSet::new();
            while seen.insert(current.clone()) {
                if project_bots.contains(&current) {
                    return true;
                }
                let Some(row) = listed.sessions.get(&current) else {
                    return false;
                };
                if row.facts.project() == Some(project) {
                    return true;
                }
                let Some(parent) = row.facts.extra.get("parent").and_then(Value::as_str) else {
                    return false;
                };
                current = parent.to_owned();
            }
            false
        };
        Some(
            listed
                .sessions
                .iter()
                .filter_map(|(id, row)| {
                    let facts = &row.facts;
                    let idle = facts.extra.get("unread")?.as_u64()?;
                    (!facts.flag("archived") && !facts.flag("away") && in_project(id))
                        .then(|| (id.clone(), idle))
                })
                .collect(),
        )
    }

    /// A saved read may be followed immediately, without waiting for the file watch.
    pub fn request_read_refresh(&self) {
        self.refresh();
    }

    pub(crate) fn refresh(&self) {
        let _ = self.refresh.try_send(());
    }

    pub(crate) async fn current(
        &mut self,
        cancel: &CancellationToken,
    ) -> Result<Arc<Snapshot>, Refusal> {
        let current = self.snapshot.borrow_and_update().clone();
        if let Some(current) = current {
            return Ok(current);
        }
        self.refresh();
        tokio::select! {
            result = time::timeout(api::WAIT, self.snapshot.wait_for(Option::is_some)) => {
                if let Ok(Ok(snapshot)) = result {
                    return Ok(Arc::clone(snapshot.as_ref().expect("waited for a snapshot")));
                }
            }
            () = cancel.cancelled() => {}
        }
        Err(Refusal::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "The engine isn’t running.",
        ))
    }
}

fn publish(updates: &watch::Sender<Option<Arc<Snapshot>>>, snapshot: &Snapshot) -> Arc<Snapshot> {
    let published = Arc::new(snapshot.clone());
    updates.send_replace(Some(published.clone()));
    published
}

const CHECKPOINT_INTERVAL: std::time::Duration = std::time::Duration::from_secs(5);

/// Keep the live list and its restart seed on different cadences. Stop facts
/// can't be recovered from an inventory scan: checkpoint those immediately.
struct Checkpoint {
    pending: Option<Arc<Snapshot>>,
    attempted: Option<time::Instant>,
    stopped: BTreeMap<String, Blocked>,
}

impl Checkpoint {
    fn new(seed: &Snapshot) -> Self {
        Self { pending: None, attempted: None, stopped: seed.kept_stops() }
    }

    async fn offer(&mut self, home: &Path, snapshot: Arc<Snapshot>) {
        let urgent = self.attempted.is_none() || self.stopped != snapshot.kept_stops();
        self.pending = Some(snapshot);
        if urgent {
            self.flush(home).await;
        }
    }

    async fn due(&self) {
        if self.pending.is_some() && let Some(at) = self.attempted {
            time::sleep_until(at + CHECKPOINT_INTERVAL).await;
        } else {
            std::future::pending::<()>().await;
        }
    }

    async fn flush(&mut self, home: &Path) {
        let Some(snapshot) = self.pending.take() else { return };
        let path = home.join("run/lists/sessions.json");
        let writing = snapshot.clone();
        if tokio::task::spawn_blocking(move || crate::disk::write(&path, writing.as_ref())).await.is_ok_and(|result| result.is_ok()) {
            self.stopped = snapshot.kept_stops();
        } else {
            self.pending = Some(snapshot);
        }
        self.attempted = Some(time::Instant::now());
    }
}

#[cfg(test)]
mod checkpoint_tests {
    use super::*;

    #[test]
    fn catalog_reads_match_the_kept_list_at_two_thousand_conversations() {
        #[derive(Deserialize)]
        struct LegacyFacts { title: Option<String>, #[serde(default)] line: Vec<String>, #[serde(default)] running: bool }
        #[derive(Deserialize)]
        struct LegacyRow { facts: LegacyFacts }
        #[derive(Deserialize)]
        struct Legacy { sessions: BTreeMap<String, LegacyRow> }
        let mut list = Snapshot::new();
        for i in 0..2000 {
            let row: Listed = serde_json::from_value(json!({
                "seq":1,"place":"bridge","facts":{"kind":"chat","directory":"/scratch",
                "created":1,"updated":2,"title":format!("Conversation {i}"),"running":i%3==0,
                "line":["ses_0000","ses_0001"]}
            })).unwrap();
            list.sessions.insert(format!("ses_{i:04}"), Arc::new(row));
        }
        let record = list.record().unwrap();
        let catalog = SessionCatalog(Some(Arc::new(list)));
        let ids = ["ses_0002","ses_0123","ses_1999"];
        let before = std::time::Instant::now();
        let mut legacy_results = Vec::new();
        for _ in 0..50 {
            let legacy = Legacy::deserialize(record.as_ref()).unwrap();
            for id in ids {
                let facts = &legacy.sessions[id].facts;
                legacy_results.push((facts.title.clone(), facts.line.clone(), facts.running));
            }
        }
        let before = before.elapsed();
        let after = std::time::Instant::now();
        let mut results = Vec::new();
        for _ in 0..50 {
            for id in ids {
                results.push((catalog.title(id).map(str::to_owned), catalog.line(id).map(str::to_owned).collect::<Vec<_>>(), catalog.running(id)));
            }
        }
        let after = after.elapsed();
        assert_eq!(results, legacy_results);
        eprintln!("50 queue reads of three conversations from 2,000: whole JSON {before:?}, typed catalog {after:?}");
    }

    #[test]
    fn a_moment_changes_one_revision_without_changing_the_older_view() {
        let mut list = Snapshot::new();
        list.seq = 1;
        for id in ["ses_one","ses_two"] {
            let row: Listed = serde_json::from_value(json!({
                "seq":1,"place":"bridge","facts":{
                    "kind":"chat","directory":"/scratch","created":1,"updated":2,"running":true
                }
            })).unwrap();
            list.sessions.insert(id.to_owned(), Arc::new(row));
        }
        let old = list.clone();
        let mut moments = Moments::default();
        moments.thinking.insert("ses_one".into());
        assert!(list.apply_moments(&moments));
        assert!(!old.sessions["ses_one"].facts.flag("thinking"));
        let changed = list.answer(Some(&old.cursor()));
        assert_eq!(changed["sessions"].as_object().unwrap().keys().collect::<Vec<_>>(), ["ses_one"]);
        assert_eq!(changed["sessions"]["ses_one"]["thinking"], true);
        assert!(Arc::ptr_eq(&old.sessions["ses_two"], &list.sessions["ses_two"]));
    }

    #[tokio::test(start_paused = true)]
    async fn a_burst_keeps_only_the_latest_restart_seed_but_never_loses_a_stop() {
        let home = tempfile::tempdir().unwrap();
        let mut list = Snapshot::new();
        for i in 0..2000 {
            let row: Listed = serde_json::from_value(json!({
                "seq":1,"place":"bridge","facts":{"kind":"chat","directory":"/scratch",
                "created":1,"updated":2,"title":format!("Conversation {i}"),"unread":2}
            })).unwrap();
            list.sessions.insert(format!("ses_{i:04}"), Arc::new(row));
        }
        let mut checkpoint = Checkpoint::new(&list);
        let file = home.path().join("run/lists/sessions.json");
        let mut baseline = 0;
        for revision in 1..=20 {
            list.seq = revision;
            Arc::make_mut(list.sessions.get_mut("ses_0001").unwrap()).facts.extra.insert("title".into(), json!(format!("At work {revision}")));
            baseline += serde_json::to_vec(&list).unwrap().len();
            checkpoint.offer(home.path(), Arc::new(list.clone())).await;
        }
        let first = std::fs::read(&file).unwrap();
        assert_eq!(serde_json::from_slice::<Snapshot>(&first).unwrap().seq, 1);
        time::advance(CHECKPOINT_INTERVAL).await;
        checkpoint.due().await;
        checkpoint.flush(home.path()).await;
        let latest = std::fs::read(&file).unwrap();
        assert_eq!(serde_json::from_slice::<Snapshot>(&latest).unwrap().seq, 20);
        eprintln!("20 header changes in 2,000 conversations: full-write bytes {baseline}, checkpoint bytes {}", first.len()+latest.len());
        assert!(first.len()+latest.len() < baseline / 5);
        Arc::make_mut(list.sessions.get_mut("ses_0001").unwrap()).facts.extra.insert("blocked".into(), json!("error"));
        list.seq = 21;
        checkpoint.offer(home.path(), Arc::new(list.clone())).await;
        let kept = load(home.path()).await.unwrap();
        assert_eq!(kept.seq, 21);
        assert_eq!(kept.kept_stops().get("ses_0001"), Some(&Blocked::Error));
        Arc::make_mut(list.sessions.get_mut("ses_0001").unwrap()).facts.extra.remove("blocked");
        list.seq = 22;
        checkpoint.offer(home.path(), Arc::new(list)).await;
        assert!(load(home.path()).await.unwrap().kept_stops().is_empty());
    }
}

#[derive(PartialEq, Eq)]
pub struct ArchiveRevision {
    groups: Vec<Value>,
    rows: Vec<u64>,
    pending: Vec<String>,
    epoch: String,
}

type Sessions = BTreeMap<String, Facts>;
type Projects = BTreeMap<String, Value>;

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Snapshot {
    epoch: String,
    seq: u64,
    floor: u64,
    sessions: BTreeMap<String, Arc<Listed>>,
    gone: BTreeMap<String, Gone>,
    projects: Projects,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pending: Vec<String>,
    // Older homes need neither of these derived fields in order to open the list.
    #[serde(default, skip_serializing)]
    archived: Vec<Value>,
    #[serde(default, rename = "needsYou")]
    needs_you: Option<Vec<Value>>,
    #[serde(default, rename = "workByBot")]
    work_by_bot: BTreeMap<String, Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    owner: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    started: Option<String>,
    #[serde(skip)]
    record: Record,
}

/// A published list as `latest_record` hands it out: made once, on the first ask, and shared by
/// every reader of that list. A copy of the list starts without one, as it may change. (A
/// stopgap: readers are to read typed rows of a list kept from events instead, #5263.)
#[derive(Default)]
struct Record(std::sync::OnceLock<Option<Arc<Value>>>);

impl Clone for Record {
    fn clone(&self) -> Self { Self::default() }
}

#[derive(Clone, Deserialize, Serialize)]
struct Listed {
    facts: Facts,
    seq: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    place: Option<String>,
    /// A bot's work's or a subagent's work fields (`work::listed_work`), beside its facts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    work: Option<Value>,
    /// Whether its own turn runs (`Facts::turn`), beside its facts: none in a list an earlier
    /// Kuvo kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    turn: Option<bool>,
    /// The news message for the pending direct ask, beside the public list facts.
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "askingMessage")]
    asking_message: Option<String>,
    /// A direct ask that the work watcher is to tell its starter, before the news has an id.
    #[serde(default, skip_serializing_if = "std::ops::Not::not", rename = "waitingForAskNews")]
    waiting_for_ask_news: bool,
}

#[derive(Clone, Deserialize, Serialize)]
struct Gone {
    seq: u64,
    at: u64,
}

#[derive(Clone, Copy, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Project,
    Chat,
    Subagent,
    Bot,
    Seat,
    Hidden,
}

#[derive(Clone, PartialEq, Deserialize, Serialize)]
struct Facts {
    kind: Kind,
    directory: String,
    created: u64,
    updated: u64,
    #[serde(flatten)]
    extra: BTreeMap<String, Value>,
    /// Kept beside the facts in the list (`Listed::work`), never among them.
    #[serde(skip)]
    work: Option<Value>,
    /// Its own turn runs: `running` says it's at work, which it also is while only what it
    /// left running goes (Background work). Kept beside the facts too (`Listed::turn`). (Compared
    /// with the rest: a turn ending while that goes on lists the row again, its words the same,
    /// so the kept list has it.)
    #[serde(skip)]
    turn: bool,
    #[serde(skip)]
    asking_message: Option<String>,
    #[serde(skip)]
    waiting_for_ask_news: bool,
}

impl Facts {
    fn flag(&self, field: &str) -> bool {
        self.extra.get(field) == Some(&Value::Bool(true))
    }

    /// What its events say of it now (`Moments`): whether it's thinking, a bot's turn a wake-up
    /// began (`wakeTurn`), and what blocks it (`blocked`): a retry while it goes on a while
    /// (`retrying`), or an error or a limit its last turn stopped on, until you've read that turn.
    /// Whether any of them changed.
    fn moment_fields(&self, id: &str, moments: &Moments) -> MomentFields {
        let running = self.flag("running");
        let retry = moments.retrying.get(id).filter(|_| running);
        let stop = moments.stopped.get(id).filter(|_| self.extra.contains_key("unread"));
        MomentFields {
            flags: [
                ("thinking", running && moments.thinking.contains(id)),
                ("wakeTurn", running && self.kind == Kind::Bot && moments.waking.contains(id)),
                ("retrying", retry.is_some()),
            ],
            blocked: retry.or(stop).map(|by| by.word()),
        }
    }

    fn moments(&mut self, id: &str, moments: &Moments) {
        self.moment_fields(id, moments).apply(self);
    }

    /// What it was stopped by as kept: blocked by an error or a limit, not a retry, its turn unread.
    fn kept_stop(&self) -> Option<Blocked> {
        if self.flag("retrying") || !self.extra.contains_key("unread") {
            return None;
        }
        match self.extra.get("blocked")?.as_str()? {
            "error" => Some(Blocked::Error),
            "limit" => Some(Blocked::Limit),
            _ => None,
        }
    }

    /// A chat or project waiting on you (a bot's own conversation's ask is counted under Bots).
    fn waiting(&self) -> bool {
        matches!(self.kind, Kind::Project | Kind::Chat)
            && self.extra.contains_key("asked")
            && !self.flag("archived")
            && !self.flag("away")
    }

    fn project(&self) -> Option<&str> {
        self.extra.get("project").and_then(Value::as_str)
    }
}

struct MomentFields {
    flags: [(&'static str, bool); 3],
    blocked: Option<&'static str>,
}

impl MomentFields {
    fn differs(&self, facts: &Facts) -> bool {
        self.flags.iter().any(|(field, on)| *on != facts.flag(field)) ||
            match self.blocked {
                Some(by) => facts.extra.get("blocked").and_then(Value::as_str) != Some(by),
                None => facts.extra.contains_key("blocked"),
            }
    }

    fn apply(self, facts: &mut Facts) {
        for (field, on) in self.flags {
            if on { facts.extra.insert(field.into(), json!(true)); }
            else { facts.extra.remove(field); }
        }
        if let Some(by) = self.blocked { facts.extra.insert("blocked".into(), json!(by)); }
        else { facts.extra.remove("blocked"); }
    }
}

impl Snapshot {
    /// This list in its on-disk shape, made once (`LocalSessions::latest_record`).
    pub(crate) fn record(&self) -> Option<Arc<Value>> {
        self.record.0.get_or_init(|| serde_json::to_value(self).ok().map(Arc::new)).clone()
    }

    /// Stopped-on-error/limit facts are the one non-inventory restart seed.
    /// Persist a transition immediately, including clearing a kept stop.
    fn kept_stops(&self) -> BTreeMap<String, Blocked> {
        self.sessions.iter().filter_map(|(id, row)| Some((id.clone(), row.facts.kept_stop()?))).collect()
    }

    fn apply_moments(&mut self, moments: &Moments) -> bool {
        let next = self.seq + 1;
        let mut changed = false;
        for (session, row) in &mut self.sessions {
            let fields = row.facts.moment_fields(session, moments);
            if fields.differs(&row.facts) {
                let row = Arc::make_mut(row);
                fields.apply(&mut row.facts);
                row.seq = next;
                changed = true;
            }
        }
        if changed {
            self.seq = next;
        }
        changed
    }

    pub(crate) fn has_local(&self, id: &str) -> bool {
        self.sessions
            .get(id)
            .is_some_and(|row| !row.facts.flag("away"))
    }

    pub(crate) fn waiting_sessions(&self) -> usize {
        self.sessions
            .values()
            .filter(|row| row.facts.waiting())
            .count()
    }

    pub(crate) fn asking(&self, id: &str) -> bool {
        self.sessions.get(id).is_some_and(|row| {
            row.facts.extra.contains_key("asked")
                && !row.facts.flag("archived")
                && !row.facts.flag("away")
        })
    }

    pub(crate) fn bot_waits(&self, root: &str, bot: &str) -> bool {
        self.sessions.iter().any(|(id, row)| {
            let facts = &row.facts;
            if facts.flag("archived")
                || facts.flag("away")
                || facts.kind == Kind::Hidden
                || facts.flag("reviewPart")
                || !(facts.flag("ownAsk")
                    || facts.extra.contains_key("asked") && !facts.flag("childAsk"))
            {
                return false;
            }
            let belongs =
                |facts: &Facts| facts.extra.get("bot").and_then(Value::as_str) == Some(bot);
            if id == root || belongs(facts) {
                return true;
            }
            let parents = |facts: &Facts| {
                facts
                    .extra
                    .get("parent")
                    .and_then(Value::as_str)
                    .into_iter()
                    .chain(
                        facts
                            .extra
                            .get("line")
                            .and_then(Value::as_array)
                            .into_iter()
                            .flatten()
                            .filter_map(Value::as_str),
                    )
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            };
            let mut ancestors = std::collections::VecDeque::from(parents(facts));
            let mut seen = BTreeSet::new();
            while seen.len() < 24 {
                let Some(parent) = ancestors.pop_front() else {
                    break;
                };
                if parent == *id || !seen.insert(parent.clone()) {
                    continue;
                }
                if parent == root {
                    return true;
                }
                if let Some(above) = self.sessions.get(&parent) {
                    if belongs(&above.facts) {
                        return true;
                    }
                    ancestors.extend(parents(&above.facts));
                }
            }
            false
        })
    }

    fn new() -> Self {
        Self {
            epoch: format!("{:x}-{:x}", crate::disk::now(), std::process::id()),
            seq: 0,
            floor: 0,
            sessions: BTreeMap::new(),
            gone: BTreeMap::new(),
            projects: BTreeMap::new(),
            pending: Vec::new(),
            archived: Vec::new(),
            needs_you: Some(Vec::new()),
            work_by_bot: BTreeMap::new(),
            owner: None,
            started: None,
            record: Record::default(),
        }
    }

    fn commit(
        &mut self,
        fresh: Sessions,
        projects: Projects,
        archived: Vec<Value>,
        needs_you: Vec<Value>,
        inventory: &Inventory,
    ) -> bool {
        let pending = inventory.pending();
        let mut changed = self.seq == 0
            || self.needs_you.as_ref() != Some(&needs_you)
            || self.pending != pending
            || self.projects != projects
            || self.archived != archived;
        let next = self.seq + 1;
        self.pending = pending;
        self.needs_you = Some(needs_you);
        let removed = self
            .sessions
            .keys()
            .filter(|id| !fresh.contains_key(*id))
            .cloned()
            .collect::<Vec<_>>();
        for id in removed {
            self.sessions.remove(&id);
            self.gone.insert(
                id,
                Gone {
                    seq: next,
                    at: crate::disk::now(),
                },
            );
            changed = true;
        }
        for (id, facts) in fresh {
            let place = inventory.place(&id, self.sessions.get(&id).map(Arc::as_ref));
            if self
                .sessions
                .get(&id)
                .is_some_and(|row| row.facts == facts && row.place.as_deref() == Some(place))
            {
                continue;
            }
            self.gone.remove(&id);
            self.sessions.insert(
                id,
                Arc::new(Listed {
                    work: facts.work.clone(),
                    turn: Some(facts.turn),
                    asking_message: facts.asking_message.clone(),
                    waiting_for_ask_news: facts.waiting_for_ask_news,
                    facts,
                    seq: next,
                    place: Some(place.into()),
                }),
            );
            changed = true;
        }
        if changed {
            self.seq = next;
            self.projects = projects;
            self.archived = archived;
            self.work_by_bot = work_by_bot(&self.sessions);
            let now = crate::disk::now();
            let mut disappeared = self.gone.iter().collect::<Vec<_>>();
            disappeared.sort_by_key(|(_, gone)| std::cmp::Reverse(gone.seq));
            let expired = disappeared
                .into_iter()
                .enumerate()
                .filter(|(index, (_, gone))| {
                    *index >= 2000 || now.saturating_sub(gone.at) >= 24 * 3_600_000
                })
                .map(|(_, (id, gone))| (id.clone(), gone.seq))
                .collect::<Vec<_>>();
            for (id, seq) in expired {
                self.floor = self.floor.max(seq);
                self.gone.remove(&id);
            }
        }
        changed
    }

    fn cursor(&self) -> String {
        format!("{}.{}", self.epoch, self.seq)
    }

    fn answer(&self, since: Option<&str>) -> Value {
        let since = since
            .and_then(|since| since.rsplit_once('.'))
            .filter(|(epoch, _)| *epoch == self.epoch)
            .and_then(|(_, seq)| seq.parse::<u64>().ok())
            .filter(|seq| (self.floor..=self.seq).contains(seq));
        let sessions = self
            .sessions
            .iter()
            .filter(|(_, row)| since.is_none_or(|since| row.seq > since))
            .map(|(id, row)| (id, &row.facts))
            .collect::<BTreeMap<_, _>>();
        let mut projects = self.projects.iter().collect::<Vec<_>>();
        projects.sort_by(|(left_id, left), (right_id, right)| {
            let updated = |row: &Value| row["updated"].as_u64().unwrap_or_default();
            updated(right)
                .cmp(&updated(left))
                .then_with(|| {
                    by_project_name(project_name(left_id, left), project_name(right_id, right))
                })
                .then_with(|| left_id.cmp(right_id))
        });
        let order = projects.into_iter().map(|(id, _)| id).collect::<Vec<_>>();
        let mut answer = json!({ "at": self.cursor(), "sessions": sessions, "projects": self.projects,
            "projectOrder": order, "startProject": order.first(), "archivedGroups": self.archived,
            "needsYou": self.needs_you.as_deref().unwrap_or_default() });
        if let Some(since) = since {
            let gone = self
                .gone
                .iter()
                .filter(|(_, row)| row.seq > since)
                .map(|(id, _)| id)
                .collect::<Vec<_>>();
            if !gone.is_empty() {
                answer["gone"] = json!(gone);
            }
        } else {
            answer["full"] = json!(true);
        }
        if !self.pending.is_empty() {
            answer["pending"] = json!(self.pending);
        }
        answer
    }
}

fn project_name<'a>(directory: &'a str, row: &'a Value) -> &'a str {
    row["name"].as_str().unwrap_or_else(|| {
        Path::new(directory)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(directory)
    })
}

fn name_parts(mut name: &str) -> impl Iterator<Item = &str> {
    std::iter::from_fn(move || {
        let first = name.chars().next()?;
        let end = if first.is_ascii_digit() {
            name.find(|character: char| !character.is_ascii_digit())
                .unwrap_or(name.len())
        } else {
            first.len_utf8()
        };
        let (part, rest) = name.split_at(end);
        name = rest;
        Some(part)
    })
}

fn by_project_name(left: &str, right: &str) -> std::cmp::Ordering {
    let mut left = name_parts(left);
    let mut right = name_parts(right);
    loop {
        let (a, b) = (left.next(), right.next());
        let (Some(a), Some(b)) = (a, b) else {
            return a.is_some().cmp(&b.is_some());
        };
        let part = if a.as_bytes()[0].is_ascii_digit() && b.as_bytes()[0].is_ascii_digit() {
            let a = a.trim_start_matches('0');
            let b = b.trim_start_matches('0');
            a.len().cmp(&b.len()).then_with(|| a.cmp(b))
        } else {
            a.to_lowercase().cmp(&b.to_lowercase())
        };
        if part != std::cmp::Ordering::Equal {
            return part;
        }
    }
}

fn work_by_bot(sessions: &BTreeMap<String, Arc<Listed>>) -> BTreeMap<String, Vec<String>> {
    let mut work = BTreeMap::<String, Vec<String>>::new();
    for (id, row) in sessions {
        let facts = &row.facts;
        if facts.flag("archived")
            || facts.flag("away")
            || facts.extra.contains_key("parent")
            || !facts
                .extra
                .get("line")
                .and_then(Value::as_array)
                .is_some_and(|line| !line.is_empty())
        {
            continue;
        }
        if let Some(bot) = facts
            .extra
            .get("bot")
            .and_then(Value::as_str)
            .filter(|bot| {
                bot.strip_prefix("bot_").is_some_and(|name| {
                    !name.is_empty() && name.bytes().all(|letter| letter.is_ascii_alphanumeric())
                })
            })
        {
            work.entry(bot.into()).or_default().push(id.clone());
        }
    }
    work
}

async fn load(home: &Path) -> Option<Snapshot> {
    let mut saved: Snapshot = serde_json::from_slice(
        &tokio::fs::read(home.join("run/lists/sessions.json"))
            .await
            .ok()?,
    )
    .ok()?;
    for row in saved.sessions.values_mut() {
        let row = Arc::make_mut(row);
        row.facts.work.clone_from(&row.work);
        row.facts.turn = row.turn.unwrap_or_else(|| row.facts.flag("running"));
        row.facts.asking_message.clone_from(&row.asking_message);
        row.facts.waiting_for_ask_news = row.waiting_for_ask_news;
    }
    for project in saved.projects.values_mut().filter_map(Value::as_object_mut) {
        for field in ["asking", "working"] {
            project.entry(field).or_insert_with(|| json!(0));
        }
    }
    saved.needs_you.get_or_insert_with(|| {
        let mut waiting: Vec<_> = saved
            .sessions
            .iter()
            .filter(|(_, row)| matches!(row.facts.kind, Kind::Project | Kind::Chat) && row.facts.waiting())
            .map(|(session, row)| (session, row.facts.extra.get("asked").and_then(Value::as_u64)))
            .collect();
        waiting.sort_by(|(a, one), (b, other)| other.cmp(one).then_with(|| a.cmp(b)));
        waiting
            .into_iter()
            .map(|(session, _)| json!({"session":session,"asks":{"kind":"other","summary":"waits on you"}}))
            .collect()
    });
    if saved
        .sessions
        .values()
        .any(|session| session.facts.flag("archived"))
    {
        let facts = saved
            .sessions
            .iter()
            .map(|(id, row)| (id.clone(), row.facts.clone()))
            .collect();
        saved.archived = archived_groups(&facts, &saved.projects, &read_projects(home).await);
    }
    Some(saved)
}

#[derive(Deserialize)]
struct ProjectFile {
    projects: Vec<Project>,
}

#[derive(Deserialize)]
struct Project {
    directory: String,
    name: Option<String>,
    #[serde(default)]
    folders: Vec<String>,
    #[serde(default)]
    removed: bool,
}

async fn read_projects(home: &Path) -> Vec<Project> {
    tokio::fs::read(home.join("box/projects.json"))
        .await
        .ok()
        .and_then(|bytes| serde_json::from_slice::<ProjectFile>(&bytes).ok())
        .map_or_else(Vec::new, |file| file.projects)
}

#[derive(PartialEq)]
pub(crate) struct Observed {
    pub(crate) session: Session,
    pub(crate) running: bool,
}

/// The conversations listed here: the coding agents' (OpenCode's older ones among them).
struct Inventory {
    bridge_rows: Option<Arc<Vec<Observed>>>,
    /// Whether their rows were read; none where no coding agents run here.
    bridge_known: Option<bool>,
}

impl Inventory {
    /// None while their rows can't be read yet.
    async fn read(engine: &Engine, bridge_rows: Option<Arc<Vec<Observed>>>) -> Option<Self> {
        let bridge_known = engine.agent_sessions.get().map(|_| bridge_rows.is_some());
        if bridge_known == Some(false) {
            return None;
        }
        Some(Self { bridge_rows, bridge_known })
    }

    fn rows(&self) -> impl Iterator<Item = &Observed> {
        self.bridge_rows.iter().flat_map(|rows| rows.iter())
    }

    fn pending(&self) -> Vec<String> {
        match self.bridge_known {
            Some(false) => vec!["bridge".to_owned()],
            _ => Vec::new(),
        }
    }

    fn retained(&self, previous: &Snapshot) -> Sessions {
        previous
            .sessions
            .iter()
            .filter(|(_, row)| self.bridge_known == Some(false) && row.place.as_deref() == Some("bridge"))
            .map(|(id, row)| (id.clone(), row.facts.clone()))
            .collect()
    }

    fn place(&self, _id: &str, _previous: Option<&Listed>) -> &'static str {
        "bridge"
    }
}

/// Invalidate an in-flight page only for a different agent projection, independently of
/// whether the engine has finished its first inventory.
async fn refresh_agents(
    engine: &Engine,
    kept: &mut Option<Arc<Vec<Observed>>>,
    revision: &watch::Sender<u64>,
) -> bool {
    let current = agent_rows(engine).await;
    if kept.as_deref() == current.as_ref() {
        return false;
    }
    *kept = current.map(Arc::new);
    revision.send_modify(|revision| *revision += 1);
    true
}

/// The coding agents' conversations, or `None` when they can't be read.
pub(crate) async fn agent_rows(engine: &Engine) -> Option<Vec<Observed>> {
    let source = engine.agent_sessions.get()?;
    let rows = source.inventory().await.ok()?;
    let mut rows: Vec<_> = rows
        .into_iter()
        .filter_map(|row| {
            let session = serde_json::from_value(Value::Object(row.header)).ok()?;
            Some(Observed {
                session,
                running: row.running,
            })
        })
        .collect();
    rows.sort_unstable_by(|left, right| left.session.id.cmp(&right.session.id));
    Some(rows)
}


async fn project_changes(edits: &mut Option<Subscription>) -> Option<()> {
    let Some(edits) = edits else {
        return std::future::pending().await;
    };
    while let Some(notice) = edits.recv().await {
        match notice {
            Notice::Rescan | Notice::Failed(_) => return Some(()),
            Notice::Changed { paths }
                if paths.iter().any(|path| {
                    path == Path::new("projects.json")
                        || path == Path::new(crate::worktree_notes::FILE)
                }) =>
            {
                return Some(());
            }
            _ => {}
        }
    }
    None
}

async fn background_changes(edits: &mut Option<Subscription>, has_agent_asks: bool) -> Option<()> {
    let Some(edits) = edits else {
        return std::future::pending().await;
    };
    while let Some(notice) = edits.recv().await {
        match notice {
            Notice::Rescan | Notice::Failed(_) => return Some(()),
            Notice::Changed { paths }
                if paths
                    .iter()
                    .any(|path| path == Path::new("background.json") || (has_agent_asks && (path == Path::new("told.json") || path == Path::new("stopped.json")))) =>
            {
                return Some(());
            }
            _ => {}
        }
    }
    None
}

async fn agent_changes(edits: &mut Option<Subscription>) -> Option<()> {
    let Some(edits) = edits else {
        return std::future::pending().await;
    };
    while let Some(notice) = edits.recv().await {
        match notice {
            Notice::Rescan | Notice::Failed(_) => return Some(()),
            Notice::Changed { paths }
                if paths.iter().any(|path| {
                    path.file_name().is_some_and(|name| name == "session.json")
                        || (path.components().count() == 1 && !hidden(path))
                }) =>
            {
                return Some(());
            }
            _ => {}
        }
    }
    None
}

/// The store's own files beside the conversations (its locks, a write on its way): no
/// conversation came or went.
fn hidden(path: &Path) -> bool {
    path.to_str().is_some_and(|name| name.starts_with('.'))
}

struct Filing<'a> {
    saved: &'a BTreeMap<String, String>,
    engine: &'a EngineFacts,
    other_folders: BTreeMap<&'a str, &'a str>,
    /// Every listed project's folder, removed ones too (their archived sessions keep its name).
    listed: BTreeSet<&'a str>,
}

impl<'a> Filing<'a> {
    fn new(
        projects: &'a [Project],
        saved: &'a BTreeMap<String, String>,
        engine: &'a EngineFacts,
    ) -> Self {
        let own = projects
            .iter()
            .filter(|project| !project.removed)
            .map(|project| project.directory.as_str())
            .collect::<BTreeSet<_>>();
        let mut other_folders = BTreeMap::new();
        for project in projects.iter().filter(|project| !project.removed) {
            for folder in &project.folders {
                if !own.contains(folder.as_str()) {
                    other_folders
                        .entry(folder.as_str())
                        .or_insert(project.directory.as_str());
                }
            }
        }
        Self {
            saved,
            engine,
            other_folders,
            listed: projects
                .iter()
                .map(|project| project.directory.as_str())
                .collect(),
        }
    }

    /// The project that holds a session's folder: the one a worktree record or another folder
    /// files it under, a listed one its repository's worktree belongs to, one listed with that
    /// folder, or the one its start filed it under (`filed`) while it's still there. None for a
    /// folder no project holds.
    fn holder<'s>(&'s self, folder: &'s str, filed: &'s Value) -> Option<&'s str> {
        let held = |folder: &'s str| {
            let tree = || {
                let repository = self.engine.worktree(folder).and_then(Path::to_str)?;
                let listed = self.listed.contains(repository) || self.other_folders.contains_key(repository);
                listed.then_some(repository)
            };
            let project = (self.saved.get(folder).map(String::as_str))
                .or_else(|| self.other_folders.get(folder).copied())
                .or_else(tree)
                .or_else(|| self.listed.contains(folder).then_some(folder))?;
            Some(self.other_folders.get(project).copied().unwrap_or(project))
        };
        if let Some(project) = held(folder) {
            return Some(project);
        }
        let named = filed["project"].as_str().filter(|named| *named != folder)?;
        held((filed["folder"] == folder).then_some(named)?)
    }

    fn known(&self, folder: &str) -> Option<&str> {
        let project = self
            .saved
            .get(folder)
            .map(String::as_str)
            .or_else(|| self.other_folders.get(folder).copied())
            .or_else(|| self.engine.worktree(folder).and_then(Path::to_str))?;
        Some(self.other_folders.get(project).copied().unwrap_or(project))
    }
}

fn measure<'a>(
    rows: impl Iterator<Item = &'a Observed>,
    mut sessions: Sessions,
    home: &Path,
    projects: &[Project],
    worktrees: &BTreeMap<String, String>,
    engine_facts: &EngineFacts,
    asks: &crate::asks::Book,
) -> (Sessions, Projects, Vec<Value>, Vec<Value>) {
    let filing = Filing::new(projects, worktrees, engine_facts);
    let background = kuvo_store::background::at_work(&home.join("run"), crate::disk::now());
    let mut news_sessions = BTreeMap::new();
    sessions.extend(rows.map(|row| {
        let notes = row.session.notes();
        if let Some(starter) = notes
            .and_then(|notes| notes.get("startedBy"))
            .and_then(Value::as_str)
            .filter(|starter| !starter.is_empty())
            .filter(|_| notes
                .and_then(|notes| notes.get("wake"))
                .and_then(Value::as_array)
                .is_some_and(|wake| wake.iter().any(|when| when == "asks")))
        {
            news_sessions.insert(row.session.id.clone(), starter.to_owned());
        }
        (
            row.session.id.clone(),
            facts(
                &row.session,
                home,
                &filing,
                row.running,
                background.get(&row.session.id).copied(),
            ),
        )
    }));

    let mut busy_ancestors = BTreeSet::new();
    for facts in sessions
        .values()
        .filter(|facts| facts.kind == Kind::Subagent && facts.flag("running"))
    {
        let mut current = facts;
        for _ in 0..100 {
            let Some(parent) = current.extra.get("parent").and_then(Value::as_str) else {
                break;
            };
            let Some(next) = sessions.get(parent) else {
                break;
            };
            if !busy_ancestors.insert(parent.to_owned()) {
                break;
            }
            current = next;
        }
    }
    for id in busy_ancestors {
        if let Some(parent) = sessions.get_mut(&id) {
            parent.extra.insert("running".into(), json!(true));
        }
    }

    let children = sessions
        .iter()
        .filter(|(_, facts)| facts.kind == Kind::Subagent)
        .filter_map(|(id, facts)| {
            Some((
                facts.extra.get("parent")?.as_str()?.to_owned(),
                id.clone(),
                facts.flag("running"),
                facts.created,
            ))
        })
        .collect::<Vec<_>>();
    let mut by_parent: BTreeMap<String, Vec<_>> = BTreeMap::new();
    for (parent, id, running, updated) in children {
        by_parent
            .entry(parent)
            .or_default()
            .push((id, running, updated));
    }
    for (parent, mut children) in by_parent {
        if let Some(facts) = sessions.get_mut(&parent) {
            children.sort_by(|a, b| {
                b.1.cmp(&a.1)
                    .then_with(|| b.2.cmp(&a.2))
                    .then_with(|| a.0.cmp(&b.0))
            });
            facts.extra.insert(
                "subagents".into(),
                json!(
                    children
                        .into_iter()
                        .map(|(id, _, _)| id)
                        .collect::<Vec<_>>()
                ),
            );
        }
    }

    let mut asked = BTreeMap::<String, &crate::asks::Pending>::new();
    let mut direct = BTreeMap::<&str, (&str, u64)>::new();
    for (key, ask) in asks {
        let entry = direct.entry(&ask.session).or_insert((key, ask.at));
        if (ask.at, key.as_str()) < (entry.1, entry.0) {
            *entry = (key, ask.at);
        }
        let mut root = ask.session.as_str();
        for _ in 0..10 {
            let Some(parent) = sessions
                .get(root)
                .and_then(|row| row.extra.get("parent"))
                .and_then(Value::as_str)
            else {
                break;
            };
            root = parent;
        }
        let entry = asked.entry(root.to_owned()).or_insert(ask);
        if ask.at < entry.at {
            *entry = ask;
        }
    }
    // The work watcher records the message ID against the ask ID, never against
    // the last news of the session. A new ask has no news ID until it is assigned.
    let told: Value = if direct.is_empty() {
        Value::Null
    } else {
        kuvo_store::files::text_of(&home.join("run/work/told.json"))
            .and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default()
    };
    let stopped: Value = if direct.is_empty() {
        Value::Null
    } else {
        kuvo_store::files::text_of(&home.join("run/work/stopped.json"))
            .and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default()
    };
    let news: BTreeMap<String, (Option<String>, bool)> = direct.iter().filter_map(|(&session, &(key, at))| {
        let ask = key.strip_prefix("agents:")?;
        // The watcher tells a native subagent's news as its root conversation's.
        let mut root = session;
        for _ in 0..5 {
            let Some(parent) = sessions.get(root)
                .and_then(|facts| facts.extra.get("parent")).and_then(Value::as_str)
            else { break; };
            root = parent;
        }
        let record = &told["sessions"][root];
        let message = record["askNews"][ask].as_str().map(str::to_owned);
        let has = |field: &str| record[field].as_array()
            .is_some_and(|asks| asks.iter().any(|each| each == ask));
        // A new ask may precede the watcher. Once told, only hold one that the
        // watcher explicitly kept pending. Old releases recorded asks without
        // their message IDs; those must remain visible and not wait forever.
        let reachable_lead = news_sessions.get(root)
            .and_then(|starter| sessions.get(starter))
            .is_some_and(|lead| !lead.flag("archived") && !lead.flag("away"));
        let can_tell = reachable_lead
            && sessions.get(root).is_some_and(|session| !session.flag("archived"))
            && stopped[root].as_u64().is_none_or(|stop| at > stop);
        let waiting = message.is_none() && can_tell
            && !has("askNewsSuppressed")
            && (!has("asks") || has("askNewsPending"));
        Some((session.to_owned(), (message, waiting)))
    }).collect();
    for (session, facts) in &mut sessions {
        let (message, waiting) = news.get(session).cloned().unwrap_or_default();
        facts.asking_message = message;
        facts.waiting_for_ask_news = waiting;
    }
    let mut needs = Vec::new();
    for (session, facts) in &mut sessions {
        match asked.get(session) {
            Some(ask) => {
                facts.extra.insert("asked".into(), json!(ask.at));
                if !direct.contains_key(session.as_str()) {
                    facts.extra.insert("childAsk".into(), json!(true));
                }
                if facts.waiting() && matches!(facts.kind, Kind::Project | Kind::Chat) {
                    needs.push((session, ask));
                }
            }
            None if direct.contains_key(session.as_str()) => {
                facts.extra.insert("ownAsk".into(), json!(true));
            }
            None => {}
        }
    }
    needs.sort_by(|(a, one), (b, other)| other.at.cmp(&one.at).then(a.cmp(b)));
    let needs_you = needs
        .into_iter()
        .map(|(session, ask)| json!({"session":session,"asks":ask.asks}))
        .collect();

    let mut listed = Projects::new();
    let directories = projects
        .iter()
        .filter(|project| !project.removed && filing.known(&project.directory).is_none())
        .map(|project| project.directory.as_str())
        .chain(
            sessions
                .values()
                .filter(|facts| !facts.flag("archived"))
                .filter_map(Facts::project),
        )
        .collect::<BTreeSet<_>>();
    for directory in directories {
        let rows = project_rows(&sessions, directory);
        let (shown, more) = project_page(&rows, 6, 0);
        let mut project = json!({ "asking": rows.iter().filter(|(_, facts)| facts.waiting()).count(), "working": rows.iter().filter(|(_, facts)| !facts.flag("away") && !facts.waiting() && facts.flag("running")).count(),
            "shown": shown, "total": rows.len() });
        if let Some(updated) = rows.iter().map(|(_, facts)| facts.updated).max() {
            project["updated"] = json!(updated);
        }
        if let Some(name) = projects
            .iter()
            .find(|project| project.directory == directory)
            .and_then(|project| project.name.as_ref())
        {
            project["name"] = json!(name);
        }
        if let Some(more) = more {
            project["more"] = more;
        }
        listed.insert(directory.to_owned(), project);
    }
    let archived = archived_groups(&sessions, &listed, projects);
    (sessions, listed, archived, needs_you)
}


/// `turn`: its own turn runs; `left_running`: what it left running that goes on (it's at work).
fn facts(session: &Session, home: &Path, filing: &Filing<'_>, turn: bool, left_running: Option<AtWork>) -> Facts {
    let directory = session.directory();
    let notes = session.notes();
    let note = |key| {
        notes
            .and_then(|notes| notes.get(key))
            .unwrap_or(&Value::Null)
    };
    let mut held = None;
    let kind = if session.parent.as_ref().is_some_and(|id| !id.is_empty()) {
        Kind::Subagent
    } else if !note("seat").is_null() {
        Kind::Seat
    } else if !note("engineFor").is_null() || !note("reviewPart").is_null() {
        Kind::Hidden
    } else if Path::new(directory).starts_with(home.join("bots")) {
        Kind::Bot
    } else if note("chat").as_str() == Some(directory)
        || Path::new(directory).starts_with(home.join("chats"))
    {
        Kind::Chat
    } else {
        // (A folder no project holds is a chat's: it never makes a project of its own.)
        held = filing.holder(directory, note("filed"));
        if held.is_some() {
            Kind::Project
        } else {
            Kind::Chat
        }
    };

    let mut facts = Facts {
        kind,
        directory: directory.to_owned(),
        created: session.time.created.unwrap_or_default(),
        updated: filing
            .engine
            .activity(&session.id)
            .or(session.time.activity)
            .or(session.time.updated)
            .unwrap_or_default(),
        extra: BTreeMap::new(),
        work: work::listed_work(session),
        turn,
        asking_message: None,
        waiting_for_ask_news: false,
    };
    let mut set = |key: &str, value: Value| {
        facts.extra.insert(key.to_owned(), value);
    };
    if let Some(project) = held {
        set("project", json!(project));
    }
    if !session.title.is_empty() {
        set("title", json!(session.title));
    }
    if kind == Kind::Subagent {
        set("parent", json!(session.parent));
        let messages = note("messages");
        set(
            "messages",
            if messages.is_object() {
                messages.clone()
            } else {
                json!({ "via": "direct" })
            },
        );
    }
    if let Some(line) = note("line").as_array().filter(|line| !line.is_empty()) {
        let mut line = line
            .iter()
            .filter_map(Value::as_str)
            .rev()
            .take(20)
            .collect::<Vec<_>>();
        line.reverse();
        set("line", json!(line));
    } else if let Some(starter) = note("startedBy").as_str().filter(|id| !id.is_empty()) {
        set("line", json!([starter]));
    }
    let bot = note("bot")
        .as_str()
        .filter(|id| !id.is_empty())
        .or_else(|| {
            if kind == Kind::Subagent {
                return None;
            }
            note("by")["bot"].as_str().filter(|id| !id.is_empty())
        });
    if let Some(bot) = bot {
        set("bot", json!(bot));
    }
    if turn || left_running.is_some() {
        set("running", json!(true));
    }
    // (At work only through its subagents: not working itself.)
    if !turn && left_running.is_some_and(|work| work.only_subagents) {
        set("childOnly", json!(true));
    }
    if session.pinned() {
        set("pinned", json!(true));
    }
    if session.archived() {
        set("archived", json!(true));
    }
    if let Some(idle) = session
        .time
        .idle
        .filter(|idle| *idle > session.time.viewed.unwrap_or_default())
    {
        set("unread", json!(idle));
    }
    facts
}

fn project_rows<'a>(sessions: &'a Sessions, project: &str) -> Vec<(&'a str, &'a Facts)> {
    let mut rows = sessions
        .iter()
        .filter(|(_, facts)| facts.project() == Some(project) && !facts.flag("archived"))
        .map(|(id, facts)| (id.as_str(), facts))
        .collect::<Vec<_>>();
    let rank = |facts: &Facts| {
        if facts.flag("pinned") {
            0
        } else if !facts.flag("away")
            && (facts.flag("running") || facts.extra.contains_key("asked"))
        {
            1
        } else {
            2
        }
    };
    rows.sort_by(|(a, one), (b, other)| {
        rank(one)
            .cmp(&rank(other))
            .then_with(|| other.updated.cmp(&one.updated))
            .then_with(|| a.cmp(b))
    });
    rows
}

fn project_page<'a>(
    rows: &[(&'a str, &Facts)],
    shown: usize,
    step: u32,
) -> (Vec<&'a str>, Option<Value>) {
    let count = rows
        .len()
        .saturating_sub(shown)
        .min(10 << step)
        .min(5000 - shown);
    let more = (count > 0)
        .then(|| json!({"cursor": format!("s{}.{}", shown + count, step + 1), "count": count}));
    (rows.iter().take(shown).map(|(id, _)| *id).collect(), more)
}

fn archived_groups(sessions: &Sessions, projects: &Projects, saved: &[Project]) -> Vec<Value> {
    let mut rows = sessions
        .iter()
        .filter(|(_, facts)| {
            facts.flag("archived")
                && !facts.flag("away")
                && matches!(facts.kind, Kind::Project | Kind::Chat | Kind::Bot)
        })
        .collect::<Vec<_>>();
    rows.sort_by(|(a, one), (b, other)| other.updated.cmp(&one.updated).then_with(|| a.cmp(b)));
    let mut groups: Vec<(&str, Kind, Vec<&str>)> = Vec::new();
    for (id, facts) in rows {
        let directory = facts.project().unwrap_or(&facts.directory);
        match groups
            .iter_mut()
            .find(|(folder, kind, _)| *folder == directory && *kind == facts.kind)
        {
            Some((_, _, ids)) => ids.push(id),
            None => groups.push((directory, facts.kind, vec![id])),
        }
    }
    groups
        .into_iter()
        .map(|(directory, kind, sessions)| {
            let title = if kind == Kind::Chat {
                "Chats"
            } else {
                projects
                    .get(directory)
                    .and_then(|project| project["name"].as_str())
                    .or_else(|| {
                        saved
                            .iter()
                            .find(|project| project.directory == directory)
                            .and_then(|project| project.name.as_deref())
                    })
                    .or_else(|| {
                        Path::new(directory)
                            .file_name()
                            .and_then(|name| name.to_str())
                    })
                    .unwrap_or(directory)
            };
            json!({ "directory": directory, "kind": kind, "sessions": sessions, "title": title })
        })
        .collect()
}

pub(crate) fn register(
    list: LocalSessions,
    routes: &mut Registry,
    merged_page: impl Fn(&str, usize, u32) -> Option<page::Status200> + Send + Sync + 'static,
) {
    let local = list.clone();
    routes.register::<read::Spec, _, _>(Access::Any, move |call| {
        let mut local = local.clone();
        async move {
            let since = crate::query(&call.request.path, "since");
            let snapshot = local.current(&call.cancel).await?;
            Ok(RouteReply::json::<200>(typed(
                snapshot.answer(since.as_deref()),
            )?))
        }
    });
    let local = list.clone();
    routes.register::<events::Spec, _, _>(Access::Any, move |call| {
        let mut local = local.clone();
        async move {
            let mut since = crate::query(&call.request.path, "since");
            let mut snapshot = local.current(&call.cancel).await?;
            Ok(RouteReply::ndjson::<200>(async_stream::try_stream! {
                loop {
                    let answer: events::Status200 = serde_json::from_value(snapshot.answer(since.as_deref())).map_err(io::Error::other)?;
                    yield JsonLine::new(answer)?;
                    since = Some(snapshot.cursor());
                    tokio::select! {
                        changed = local.snapshot.changed() => if changed.is_err() { break; },
                        () = call.cancel.cancelled() => break,
                    }
                    if let Some(current) = local.snapshot.borrow_and_update().clone() { snapshot = current; }
                }
            }))
        }
    });
    let merged_page = Arc::new(merged_page);
    routes.register::<page::Spec, _, _>(Access::Any, move |call| {
        let mut local = list.clone();
        let merged_page = Arc::clone(&merged_page);
        async move {
            let project = crate::query(&call.request.path, "project")
                .filter(|project| !project.is_empty())
                .ok_or_else(|| {
                    Refusal::new(StatusCode::BAD_REQUEST, "Name the project: project=<its key>.")
                })?;
            let (shown, step) = crate::query(&call.request.path, "cursor")
                .filter(|value| !value.is_empty())
                .map_or(Some((6, 0)), |cursor| parse_cursor(&cursor))
                .ok_or_else(|| {
                    Refusal::new(StatusCode::BAD_REQUEST, "That cursor isn't one this box gave. Read the list again.")
                })?;
            let peer_project = project.split_once(':').filter(|(key, _)| {
                key.len() == 43
                    && key.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
            });
            let name = peer_project.map_or(project.as_str(), |(_, name)| name);
            if name
                .split(['/', '\\'])
                .any(|part| part.chars().filter(char::is_ascii).eq("..".chars()))
            {
                return Err(Refusal::new(
                    StatusCode::BAD_REQUEST,
                    "Name the project: project=<its key>.",
                ));
            }
            // Page keys only select facts from the local or merged inventory.
            if peer_project.is_some() {
                return merged_page(&project, shown, step)
                    .map(RouteReply::json::<200>)
                    .ok_or_else(|| {
                        Refusal::new(StatusCode::SERVICE_UNAVAILABLE, "The session list isn’t ready.")
                    });
            }
            let snapshot = local.current(&call.cancel).await?;
            let facts = snapshot.sessions.iter().map(|(id, row)| (id.clone(), row.facts.clone())).collect();
            let rows = project_rows(&facts, &project);
            let (sessions, more) = project_page(&rows, shown, step);
            Ok(RouteReply::json::<200>(typed(json!({ "project": project, "sessions": sessions, "total": rows.len(), "more": more }))?))
        }
    });
}

fn parse_cursor(cursor: &str) -> Option<(usize, u32)> {
    let (shown, step) = cursor.strip_prefix('s')?.split_once('.')?;
    if !(1..=5).contains(&shown.len())
        || !(1..=2).contains(&step.len())
        || !shown
            .bytes()
            .chain(step.bytes())
            .all(|c| c.is_ascii_digit())
    {
        return None;
    }
    let (shown, step) = (shown.parse().ok()?, step.parse().ok()?);
    ((6..=5000).contains(&shown) && step <= 20).then_some((shown, step))
}
