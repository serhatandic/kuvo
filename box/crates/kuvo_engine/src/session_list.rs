//! A local session list that can be followed by the line and read by the peers crate.

mod activity;
mod derive;
#[cfg(test)]
mod derive_tests;
mod engine_facts;
pub mod rows;
mod work;

use rows::Rows;

use engine_facts::EngineFacts;

use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::Path,
    sync::Arc,
};

use futures_util::StreamExt;
use http::StatusCode;
use kuvo_os::watch::{Notice, Options, Subscription, WatchHub};
use kuvo_protocol::routes::{
    get_kuvo_sessions_id_sides as sides, get_kuvo_sessions_id_sides_events as sides_events,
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
    conversation::{Blocked, Moments, Stopped},
    sessions::{Session, typed},
};
use kuvo_store::background::AtWork;

pub use activity::{Activity, ActivityState};

#[derive(Clone)]
pub struct LocalSessions {
    ownership: Option<Arc<dyn crate::SessionOwnership>>,
    snapshot: watch::Receiver<Option<Arc<Snapshot>>>,
    /// Counts each publish that changed more than moments (thinking, waking, retrying): for
    /// readers that don't show those (`changed_beyond_moments`).
    listed: watch::Receiver<u64>,
    refresh: mpsc::Sender<()>,
    pulls: watch::Sender<PullUpdate>,
    /// Asks the list to keep what it has now (`flush`).
    flush: mpsc::Sender<tokio::sync::oneshot::Sender<()>>,
    ask_changes: Option<watch::Receiver<Arc<Vec<crate::AgentWaiting>>>>,
    _tasks: Arc<ListTasks>,
}

/// Owner-observed PR facts only; directory guards against late results after a move.
#[derive(Clone, Default, PartialEq)]
pub struct PullUpdate {
    pub rows: BTreeMap<String, (String, String, Option<Value>)>,
    pub reason: Option<String>,
}

#[derive(Clone, Default)]
pub struct SessionCatalog(Option<Arc<Snapshot>>);

impl SessionCatalog {
    pub(crate) fn of(snapshot: Option<Arc<Snapshot>>) -> Self {
        Self(snapshot)
    }

    fn facts(&self, id: &str) -> Option<&Facts> {
        Some(&self.0.as_ref()?.sessions.get(id)?.facts)
    }

    pub fn pull_reason(&self) -> Option<&str> {
        self.0.as_ref()?.pull_reason.as_deref()
    }

    /// The model a bot's own conversation runs on from its next turn. None until it's read here.
    pub fn bot_model(&self, id: &str) -> Option<&Value> {
        self.facts(id)?.model.as_ref()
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

    /// Anything of it goes on, what it left running too (`running`).
    pub fn running(&self, id: &str) -> bool {
        self.facts(id).is_some_and(|facts| facts.flag("running"))
    }

    /// It's at work, by the box's one rule (`atWork`, #5751): never only a command left running.
    pub fn at_work(&self, id: &str) -> bool {
        self.facts(id).is_some_and(Facts::at_work)
    }

    /// Whether the list has been read yet.
    pub fn is_listed(&self) -> bool {
        self.0.is_some()
    }

    /// A conversation's row, typed.
    pub fn row(&self, id: &str) -> Option<ListedRow<'_>> {
        Some(ListedRow(self.0.as_ref()?.sessions.get(id)?))
    }

    /// The rows that ask, or under which something asks (`asked` or `ownAsk`), by id: not every
    /// row looked at for them (#5346).
    pub fn asking(&self) -> impl Iterator<Item = (&str, ListedRow<'_>)> {
        self.0.iter().flat_map(|snapshot| {
            snapshot.sessions.asking.keys().filter_map(|id| Some((id.as_str(), ListedRow(snapshot.sessions.get(id)?))))
        })
    }

    /// The side chats kept beside `main` (`kuvo.sideOf`), the latest first.
    pub fn sides(&self, main: &str) -> Vec<(&str, ListedRow<'_>)> {
        let mut sides = self
            .rows()
            .filter(|(_, row)| {
                row.fact(crate::sessions::SIDE_OF).and_then(Value::as_str) == Some(main)
                    && row.fact("away") != Some(&Value::Bool(true))
            })
            .collect::<Vec<_>>();
        sides.sort_by(|(a, one), (b, other)| other.updated().cmp(&one.updated()).then_with(|| a.cmp(b)));
        sides
    }

    /// Every row, by id.
    pub fn rows(&self) -> impl Iterator<Item = (&str, ListedRow<'_>)> {
        self.0
            .iter()
            .flat_map(|snapshot| snapshot.sessions.iter())
            .map(|(id, row)| (id.as_str(), ListedRow(row)))
    }

    /// Where the list is: its epoch and revision, and the oldest revision it can still tell the
    /// changes since (`rows_since`, `gone_since`).
    pub fn revision(&self) -> Option<Revision<'_>> {
        let snapshot = self.0.as_deref()?;
        Some(Revision { epoch: &snapshot.epoch, seq: snapshot.seq, floor: snapshot.floor })
    }

    /// The rows changed since revision `since` (all of them for `None`). A revision is only
    /// good in its list's epoch, from its floor on (`revision`): from an older one, read them all.
    pub fn rows_since(&self, since: Option<u64>) -> impl Iterator<Item = (&str, ListedRow<'_>)> {
        let snapshot = self.0.as_deref();
        // (Only those changed, by the revision they changed at: not every row looked at, #5346.)
        let all = since.is_none().then(|| snapshot.into_iter().flat_map(|list| list.sessions.iter()));
        let changed = since.map(|since| snapshot.into_iter().flat_map(move |list| list.sessions.since(since)));
        all.into_iter()
            .flatten()
            .chain(changed.into_iter().flatten())
            .map(|(id, row)| (id.as_str(), ListedRow(row)))
    }

    /// The rows gone since revision `since`: each with the revision it went at, and when (ms).
    /// As `rows_since`, only from the list's floor on: those gone before it are forgotten.
    pub fn gone_since(&self, since: Option<u64>) -> impl Iterator<Item = (&str, u64, u64)> {
        self.0
            .iter()
            .flat_map(|snapshot| snapshot.gone.iter())
            .filter(move |(_, gone)| since.is_none_or(|since| gone.seq > since))
            .map(|(id, gone)| (id.as_str(), gone.seq, gone.at))
    }

    /// Each project's row, by its folder, as the list has it.
    pub fn projects(&self) -> impl Iterator<Item = (&str, &Value)> {
        self.0.iter().flat_map(|snapshot| snapshot.projects.iter()).map(|(id, row)| (id.as_str(), row))
    }

    /// A project's name, as the list has it.
    pub fn project_name(&self, directory: &str) -> Option<&str> {
        self.0.as_ref()?.projects.get(directory)?["name"].as_str()
    }

    /// The conversations waiting on you, newest ask first (`{session, asks}`).
    pub fn needs_you(&self) -> Option<&[Value]> {
        self.0.as_ref()?.needs_you.as_deref()
    }

    /// What's still to be read.
    pub fn pending(&self) -> &[String] {
        self.0.as_ref().map_or(&[][..], |snapshot| snapshot.pending.as_slice())
    }

    /// The conversations of a bot's work here, unarchived, by id.
    pub fn work_by_bot(&self, bot: &str) -> &[String] {
        self.0
            .as_ref()
            .and_then(|snapshot| snapshot.work_by_bot.get(bot))
            .map_or(&[][..], Vec::as_slice)
    }
}

/// The folders of this computer's conversations that PR facts are read for, by conversation
/// (`LocalSessions::pull_folders`), and where the list was when they were read.
#[derive(Clone, Default, PartialEq)]
pub struct PullFolders {
    pub folders: BTreeMap<String, String>,
    at: Option<(String, u64)>,
    excluded: BTreeSet<String>,
}

/// A conversation's folder, where PR facts are read for it: a project's or chat's here, not
/// archived, away or moving (`excluded`).
fn pull_folder<'a>(id: &str, row: &ListedRow<'a>, excluded: &BTreeSet<String>) -> Option<&'a str> {
    (matches!(row.kind(), "project" | "chat")
        && !row.flag("away")
        && !row.flag("archived")
        && !excluded.contains(id)
        && Path::new(row.directory()).is_absolute())
    .then(|| row.directory())
}

/// Where a list is (`SessionCatalog::revision`).
#[derive(Clone, Copy, Debug)]
pub struct Revision<'a> {
    pub epoch: &'a str,
    pub seq: u64,
    pub floor: u64,
}

/// A conversation's row in this computer's list, typed: what its readers read rather than the
/// list as JSON (#5263).
#[derive(Clone, Copy)]
pub struct ListedRow<'a>(&'a Listed);

impl<'a> ListedRow<'a> {
    /// `project`, `chat`, `subagent`, `bot`, `seat` or `hidden`.
    pub fn kind(&self) -> &'static str {
        match self.0.facts.kind {
            Kind::Project => "project",
            Kind::Chat => "chat",
            Kind::Subagent => "subagent",
            Kind::Bot => "bot",
            Kind::Seat => "seat",
            Kind::Hidden => "hidden",
        }
    }

    pub fn directory(&self) -> &'a str {
        &self.0.facts.directory
    }

    pub fn created(&self) -> u64 {
        self.0.facts.created
    }

    pub fn updated(&self) -> u64 {
        self.0.facts.updated
    }

    /// One of its other facts as the list says it (`title`, `bot`, `asked`, `unread`, `running`,
    /// `archived`, `away`, `project`, `line`, `parent`, `thinking`, `blocked`, ...).
    pub fn fact(&self, name: &str) -> Option<&'a Value> {
        self.0.facts.extra.get(name)
    }

    /// Whether its last turn failed: it finished nothing, whatever still blocks it.
    pub fn failed(&self) -> bool {
        self.0.facts.stopped.is_some()
    }

    /// This ask is for the bot that started the session.
    pub fn ask_for_bot(&self) -> bool {
        self.0.ask_for_bot
    }

    /// Whether a fact is `true`.
    pub fn flag(&self, name: &str) -> bool {
        self.0.facts.flag(name)
    }

    pub fn text(&self, name: &str) -> Option<&'a str> {
        self.fact(name)?.as_str()
    }

    /// Its title, unless it has none.
    pub fn title(&self) -> Option<&'a str> {
        self.text("title").filter(|title| !title.is_empty())
    }

    /// The list's revision when it last changed.
    pub fn seq(&self) -> u64 {
        self.0.seq
    }

    /// A bot's work's or a subagent's work fields, beside its facts.
    pub fn work(&self) -> Option<&'a Value> {
        self.0.work.as_ref()
    }

    /// Its own turn runs; none in a list an earlier Kuvo kept.
    pub fn turn(&self) -> Option<bool> {
        self.0.turn
    }

    /// When it was first seen at work (ms).
    pub fn work_since(&self) -> Option<u64> {
        self.0.work_since
    }

    /// The provider or coding agent its model is from, where it has one.
    pub fn provider(&self) -> Option<&'a str> {
        self.0.provider.as_deref()
    }

    /// The provider its model was picked from, as the conversation names it (`claude-code@work`).
    pub fn model_provider(&self) -> Option<&'a str> {
        self.0.work_provider.as_deref()
    }

    /// The row as the list keeps it on disk (`{facts, seq, place, work, turn, askingMessage}`).
    pub fn record(&self) -> Value {
        serde_json::to_value(self.0).unwrap_or_default()
    }

}

struct ListTasks {
    list: tokio::task::JoinHandle<()>,
    limits: tokio::task::JoinHandle<()>,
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
                        let kept = snapshot.projects.get(folder).and_then(|project| project["name"].as_str());
                        kuvo_store::projects::project_name(kept, folder)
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
            groups: snapshot.archived.as_ref().clone(),
            rows,
            pending: snapshot.pending.clone(),
            epoch: snapshot.epoch.clone(),
        })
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

    /// Until the list changes in any way, a moment (thinking, waking, retrying) among them.
    pub async fn changed(&mut self) -> bool {
        self.snapshot.changed().await.is_ok()
    }

    /// Until the list changes in more than moments (thinking, waking, retrying): for readers that
    /// don't show them, which a conversation's every thought woke (#5263).
    pub async fn changed_beyond_moments(&mut self) -> bool {
        self.listed.changed().await.is_ok()
    }

    /// Keep the list as it is now (it's kept every few seconds): before the computer stops.
    pub async fn flush(&self) {
        let (done, flushed) = tokio::sync::oneshot::channel();
        if self.flush.send(done).await.is_ok() {
            let _ = flushed.await;
        }
    }

    /// Until the list has `id`, a conversation just made here (it's read again for it), or `most`
    /// passes: what's started is on the list when the start answers.
    pub(crate) async fn until_listed(&self, id: &str, most: std::time::Duration) {
        let mut changes = self.snapshot.clone();
        let listed = async {
            if changes.wait_for(|now| now.as_ref().is_some_and(|list| list.has_local(id))).await.is_err() {
                return;
            }
            // The local list is handed to the ownership reader asynchronously. A peer can
            // open the session as soon as start answers, so include that handoff in the wait.
            let Some(ownership) = &self.ownership else { return };
            let Some(mut updates) = ownership.changes() else { return };
            while let Ok(scope) = ownership.scope(id, None) {
                if scope.owner.is_some_and(|owner| owner.local) || updates.next().await.is_none() {
                    break;
                }
            }
        };
        let _ = tokio::time::timeout(most, listed).await;
    }

    /// The same conversation has appeared under its new folder in the list.
    pub(crate) async fn until_in_folder(&self, id: &str, directory: &str, most: std::time::Duration) {
        let mut changes = self.snapshot.clone();
        let listed = changes.wait_for(|now| now.as_ref().and_then(|list| list.sessions.get(id))
            .is_some_and(|row| row.facts.directory == directory));
        let _ = tokio::time::timeout(most, listed).await;
    }

    /// Only folders on this computer; a departed or moving session isn't a polling target.
    pub fn pull_folders(&self) -> PullFolders {
        let excluded = self.read_excluded();
        let catalog = self.catalog();
        let folders = catalog
            .rows()
            .filter_map(|(id, row)| Some((id.to_owned(), pull_folder(id, &row, &excluded)?.to_owned())))
            .collect();
        PullFolders {
            folders,
            at: catalog.revision().map(|at| (at.epoch.to_owned(), at.seq)),
            excluded,
        }
    }

    /// Whether `pull_folders` says other than `before` now: only the rows changed since it was
    /// read are looked at, not every one (#5346).
    pub fn pull_folders_changed(&self, before: &PullFolders) -> bool {
        let excluded = self.read_excluded();
        let catalog = self.catalog();
        let (Some(at), Some((epoch, seq))) = (catalog.revision(), before.at.as_ref()) else {
            // (Not listed then or now: read again, unless neither.)
            return catalog.is_listed() || before.at.is_some();
        };
        if at.epoch != epoch || !(at.floor..=at.seq).contains(seq) {
            return true;
        }
        let differs = |id: &str, row: Option<ListedRow<'_>>| {
            row.and_then(|row| pull_folder(id, &row, &excluded)) != before.folders.get(id).map(String::as_str)
        };
        // (Those changed since, and those moving away or back since: no other's folder changed.)
        catalog.rows_since(Some(*seq)).any(|(id, row)| differs(id, Some(row)))
            || catalog.gone_since(Some(*seq)).any(|(id, _, _)| before.folders.contains_key(id))
            || excluded.symmetric_difference(&before.excluded).any(|id| differs(id, catalog.row(id)))
    }

    pub fn pull_ownership_changes(&self) -> Option<crate::ownership::OwnershipChanges> {
        self.ownership.as_ref().and_then(|authority| authority.changes())
    }

    /// The owner’s PR refresh, independent of the list's presentation cadence.
    pub fn pull_updates(&self) -> watch::Receiver<PullUpdate> {
        self.pulls.subscribe()
    }

    pub fn set_pull_facts(&self, update: PullUpdate) {
        self.pulls.send_if_modified(|old| {
            if *old == update { return false; }
            *old = update;
            true
        });
    }

    pub(crate) fn start(engine: Engine) -> Self {
        let (refresh, mut requests) = mpsc::channel(1);
        let (updates, snapshot) = watch::channel(None);
        let (pulls, mut pull_updates) = watch::channel(PullUpdate::default());
        let stop = CancellationToken::new();
        let (agent_revision, revisions) = watch::channel(0);
        let (moments, mut thought) = watch::channel(Arc::new(Moments::default()));
        let (listed, listed_changes) = watch::channel(0u64);
        let (flush, mut flushes) = mpsc::channel::<tokio::sync::oneshot::Sender<()>>(1);
        let events = engine.agent_sessions.get().and_then(|source| source.events());
        let following = stop.clone();
        let limits = crate::queue::watch_limits(engine.clone(), stop.clone());
        let mut external = engine.external_asks.as_ref().map(|source| source.waiting());
        let mut agent_asks = engine.agent_sessions.get().and_then(|source| source.waiting());
        let known_asks = agent_asks.clone();
        let mut agent_runs = engine
            .agent_sessions
            .get()
            .and_then(|source| source.running_changes());
        let ownership = engine.ownership.clone();
        let list = tokio::spawn(async move {
            let files = WatchHub::default();
            let bots = engine.home.join("bots");
            let mut bot_edits = kuvo_os::watch::FileSet::new(files.clone());
            bot_edits.set_child_files(bots.clone(), ["bot.json", "session"]);
            let (kept, bot_sessions) = tokio::join!(load(&engine.home), saved_bot_sessions(&bots));
            let mut bot_sessions = Arc::new(bot_sessions);
            let existed = kept.is_some();
            let mut last = kept.unwrap_or_else(Snapshot::new);
            // PR facts need the current owner's gh account; the old restart seed is not a new observation.
            last.apply_pulls(&PullUpdate::default());
            if last.owner.is_some() {
                last.seq += 1_000_000;
                last.floor = last.seq;
            }
            // (Error stops are seeded as kept; the queue decides which limit stops still apply.)
            let seed = last.sessions.iter().filter_map(|(id, row)| Some((id.clone(), row.facts.kept_stop()?))).collect();
            crate::conversation::moments(events, engine.queues.clone(), seed, moments, following);
            last.owner = Some(std::process::id());
            last.started = Some(format!("{:x}-{:x}", crate::disk::now(), std::process::id()));
            // Older checkpoints could put bots in Chats or put their asks in
            // the user's rows. Keep their stop facts but wait for the live list.
            let misplaced = bot_sessions.keys().any(|id| {
                last.sessions.get(id).is_some_and(|row| matches!(row.facts.kind, Kind::Chat | Kind::Project))
            });
            if existed && !misplaced && !last.sessions.asking.keys().any(|id| last.sessions.get(id).is_some_and(|row| row.ask_for_bot)) {
                let mut cached = last.clone();
                // (The coding agents' rows come with the first read.)
                cached.pending = vec!["bridge".to_owned()];
                publish(&updates, &cached, Some(&listed));
            }
            let mut first = true;
            let mut state = engine.states();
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
            let mut typed = derive::Typed::default();
            let mut agents = typed.read(&engine).await;
            let mut derive = derive::Derive::default();
            let mut linked = engine_facts::Linked::default();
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
                    let checked = linked.clone();
                    reads.spawn(async move {
                        let (rows, mut facts) = tokio::join!(
                            Inventory::read(&reader, bridge_rows),
                            engine_facts::read(&reader.home, previous)
                        );
                        let rows = rows?;
                        let checked = facts.add_linked(rows.rows().map(|row| row.session.as_ref()), checked).await;
                        Some((at, rows, facts, checked))
                    });
                }
                let has_agent_asks = agent_asks.as_ref().is_some_and(|asks| !asks.borrow().is_empty());
                tokio::select! {
                    biased;
                    // (A finished read first: notices that change nothing mustn't keep it from landing.)
                    finished = reads.join_next(), if !reads.is_empty() => {
                        let Some(Ok(Some((at, rows, facts, checked)))) = finished else { continue; };
                        linked = checked;
                        if at != *revisions.borrow() { continue; }
                        inventory = Some((at, rows, facts));
                    },
                    changed = pull_updates.changed() => {
                        if changed.is_err() { break; }
                        let facts = pull_updates.borrow_and_update().clone();
                        if last.apply_pulls(&facts) {
                            checkpoint.offer(&engine.home, publish(&updates, &last, Some(&listed))).await;
                        }
                        continue;
                    },
                    _ = checkpoint.due() => {
                        checkpoint.flush(&engine.home).await;
                        continue;
                    },
                    flush = flushes.recv() => {
                        // (Stopping: what's kept is the list as it is now.)
                        checkpoint.flush_stopping(&engine.home).await;
                        match flush {
                            Some(done) => { let _ = done.send(()); continue; }
                            None => break,
                        }
                    },
                    next = requests.recv() => {
                        if next.is_none() { break; }
                        refresh_agents(&engine, &mut typed, &mut agents, &agent_revision).await;
                        read_again = true;
                        continue;
                    },
                    changed = thought.changed() => {
                        if changed.is_err() { break; }
                        if !first && last.apply_moments(&thought.borrow_and_update()) {
                            checkpoint.offer(&engine.home, publish(&updates, &last, None)).await;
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
                        refresh_agents(&engine, &mut typed, &mut agents, &agent_revision).await;
                        read_again = true;
                        continue;
                    },
                    _ = bot_edits.changed() => {
                        let current = saved_bot_sessions(&bots).await;
                        if *bot_sessions == current { continue; }
                        bot_sessions = Arc::new(current);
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
                                read_again |= refresh_agents(&engine, &mut typed, &mut agents, &agent_revision).await;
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
                            read_again |= refresh_agents(&engine, &mut typed, &mut agents, &agent_revision).await;
                        } else {
                            agent_runs = None;
                        }
                        continue;
                    },
                }
                let Some((began, inventory, facts)) = &inventory else {
                    continue;
                };
                let mut book = crate::asks::Book::default();
                if let Some(external) = &external {
                    crate::asks::include_external(&mut book, &external.borrow());
                }
                if let Some(asks) = &agent_asks {
                    crate::asks::include_agents(&mut book, &asks.borrow());
                }
                let (projects, worktrees) = tokio::join!(
                    read_projects(&engine.home),
                    crate::worktree_notes::read(&engine.home)
                );
                let Ok(worktrees) = worktrees else {
                    continue;
                };
                let revision = *revisions.borrow();
                if revision != *began {
                    // The feed queued another read. A stale page cannot revive a deleted row.
                    continue;
                }
                let mut measured = derive.measure(
                    &inventory.shared(),
                    &engine.home,
                    &projects,
                    &worktrees.filed,
                    &bot_sessions,
                    facts,
                    &book,
                    engine.bot_starter.as_ref(),
                );
                let moments = thought.borrow_and_update().clone();
                for (id, facts) in &mut measured.rows {
                    if let Some(facts) = facts {
                        facts.moments(id, &moments);
                    }
                }
                let write_first = std::mem::take(&mut first);
                let changed = last.commit(measured, &derive, &projects, inventory.pending());
                let moved = last.apply_moments(&moments);
                let published = (changed || moved || write_first)
                    .then(|| publish(&updates, &last, Some(&listed)));
                if let Some(saved) = published {
                    checkpoint.offer(&engine.home, saved).await;
                }
            }
        });
        Self {
            ownership,
            snapshot,
            listed: listed_changes,
            refresh,
            pulls,
            flush,
            ask_changes: known_asks,
            _tasks: Arc::new(ListTasks {
                list,
                limits,
                stop,
            }),
        }
    }

    pub(crate) fn ask_changes(&self) -> Option<watch::Receiver<Arc<Vec<crate::AgentWaiting>>>> {
        let mut changes = self.ask_changes.clone()?;
        changes.mark_unchanged();
        Some(changes)
    }

    /// The owner says whether this local row can still be opened. Moving and departed rows
    /// are excluded from both reads and the displayed unread targets.
    fn read_excluded(&self) -> BTreeSet<String> {
        self.ownership.as_ref().map_or_else(BTreeSet::new, |authority| authority.read_excluded())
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
        let excluded = self.read_excluded();
        Some(
            listed
                .sessions
                .iter()
                .filter_map(|(id, row)| {
                    let facts = &row.facts;
                    let (idle, _, _) = kuvo_protocol::session_unread::read_target(
                        id, facts.unread_row(),
                        |id| listed.sessions.get(id).map(|row| row.facts.unread_row()),
                        |id| !excluded.contains(id),
                    )?;
                    in_project(id).then(|| (id.clone(), idle))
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
            "The coding agents on this computer aren’t ready yet.",
        ))
    }
}

/// Hand the list to its readers. `listed`: more than moments changed, which every reader hears
/// of; a moment wakes only those who follow every change (`LocalSessions::changed`).
fn publish(
    updates: &watch::Sender<Option<Arc<Snapshot>>>,
    snapshot: &Snapshot,
    listed: Option<&watch::Sender<u64>>,
) -> Arc<Snapshot> {
    let published = Arc::new(snapshot.clone());
    updates.send_replace(Some(published.clone()));
    if let Some(listed) = listed {
        listed.send_modify(|count| *count += 1);
    }
    published
}

const CHECKPOINT_INTERVAL: std::time::Duration = std::time::Duration::from_secs(5);

/// Keep the live list and its restart seed on different cadences. Stop facts
/// can't be recovered from an inventory scan: checkpoint those immediately.
struct Checkpoint {
    pending: Option<Arc<Snapshot>>,
    attempted: Option<time::Instant>,
    stopped: BTreeMap<String, Blocked>,
    writer: Option<kuvo_store::session_seed::Writer>,
    kept: Option<Arc<Snapshot>>,
    baseline_complete: bool,
}

impl Checkpoint {
    fn new(seed: &Snapshot) -> Self {
        Self {
            pending: None, attempted: None, stopped: seed.kept_stops(),
            writer: None, kept: None, baseline_complete: false,
        }
    }

    async fn offer(&mut self, home: &Path, snapshot: Arc<Snapshot>) {
        let urgent = self.attempted.is_none() || self.stopped != snapshot.kept_stops();
        self.pending = Some(snapshot);
        if urgent {
            self.flush(home).await;
        }
    }

    fn due(&self) -> impl std::future::Future<Output = ()> + use<> {
        let at = self.attempted.filter(|_| self.pending.is_some());
        async move {
            if let Some(at) = at {
                time::sleep_until(at + CHECKPOINT_INTERVAL).await;
            } else {
                std::future::pending::<()>().await;
            }
        }
    }

    async fn flush(&mut self, home: &Path) {
        self.keep(home, false).await;
    }

    async fn flush_stopping(&mut self, home: &Path) {
        self.keep(home, true).await;
    }

    async fn keep(&mut self, home: &Path, stopping: bool) {
        let unchanged = self.pending.is_none();
        let snapshot = self.pending.take().or_else(|| {
            if stopping { self.kept.clone() } else { None }
        });
        let Some(snapshot) = snapshot else { return };
        let (home, run) = (home.to_owned(), home.join("run"));
        let writing = snapshot.clone();
        let old = self.kept.clone();
        let writer = self.writer.take();
        let first_complete = !self.baseline_complete && writing.pending.is_empty();
        let stops_changed = self.stopped != writing.kept_stops();
        let result = tokio::task::spawn_blocking(move || {
            let mut writer = writer;
            // COMPAT(2027-03-11): The version an update on trial may go back to reads only the whole
            // list: it gets the first complete one, and the last as Kuvo stops.
            // Goes when no supported update comes from a version before 0.8.0-beta.103.
            let for_older = kuvo_store::kuvo_updates::on_trial(&home);
            if unchanged && writer.as_ref().is_some_and(|w| if for_older { w.legacy_is_current(&run) } else { w.has_base(&run) }) {
                return (writer, true);
            }
            let result = (|| -> Result<(), kuvo_store::session_seed::Error> {
                // The metadata is small; only the changed session rows are serialized.
                let mut metadata = writing.as_ref().clone();
                metadata.sessions.clear();
                let facts = serde_json::to_value(metadata)?;
                let resumed = match writer {
                    Some(_) => None,
                    None => writer.insert(kuvo_store::session_seed::Writer::open(&run)?).resume(&run)?,
                };
                let writer = writer.as_mut().expect("opened the writer");
                if !writer.has_base(&run) || for_older && (stopping || first_complete) {
                    return writer.reset(&run, writing.as_ref(), &facts);
                }
                let mut rows = Vec::new();
                if let Some(mut before) = resumed {
                    for (id, row) in writing.sessions.iter() {
                        let row = serde_json::to_value(row)?;
                        if before.remove(id).as_ref() != Some(&row) {
                            rows.push((id.clone(), Some(row.to_string())));
                        }
                    }
                    rows.extend(before.into_keys().map(|id| (id, None)));
                } else if let Some(old) = old {
                    let (changed, gone) = writing.sessions.rows.changed_since(&old.sessions.rows, Arc::ptr_eq);
                    for (id, row) in changed {
                        let text = serde_json::to_string(row)?;
                        // (One changed only in what isn't saved stays as it is.)
                        if match old.sessions.get(id) {
                            Some(old) => serde_json::to_string(old)? != text,
                            None => true,
                        } {
                            rows.push((id.clone(), Some(text)));
                        }
                    }
                    rows.extend(gone.into_iter().map(|id| (id.clone(), None)));
                }
                writer.update(&facts, rows, stops_changed)?;
                Ok(())
            })();
            match result {
                Ok(()) => (writer, true),
                Err(error) => {
                    // COMPAT(2027-03-11): If the disposable overlay cannot be opened or committed,
                    // retain the complete legacy seed and retry next time.
                    // Never lose an error stop because the cache failed.
                    // Goes when supported upgrades, restores and rollbacks no longer need the old records.
                    if let Some(writer) = writer {
                        writer.abandon(&error);
                    }
                    (None, crate::disk::write(&run.join("lists/sessions.json"), writing.as_ref()).is_ok())
                }
            }
        }).await;
        if let Ok((writer, true)) = result {
            self.writer = writer;
            self.stopped = snapshot.kept_stops();
            self.baseline_complete |= snapshot.pending.is_empty();
            self.kept = Some(snapshot);
        } else {
            self.pending = Some(snapshot);
        }
        self.attempted = Some(time::Instant::now());
    }
}

#[cfg(test)]
mod checkpoint_tests {
    use super::*;

    fn chat(title: &str) -> Arc<Listed> {
        Arc::new(serde_json::from_value(json!({
            "seq":1,"place":"bridge","facts":{"kind":"chat","directory":"/scratch","created":1,"updated":2,"title":title}
        })).unwrap())
    }

    /// Kuvo starts, finds one conversation renamed, one new and one gone, and stops: the next start
    /// has all of it, and the list was never saved whole again.
    #[tokio::test(start_paused = true)]
    async fn a_start_and_a_stop_save_the_rows_that_changed_and_not_the_list() {
        let home = tempfile::tempdir().unwrap();
        let file = home.path().join("run/lists/sessions.json");
        let mut list = Snapshot::new();
        list.sessions = (0..300).map(|n| (format!("ses_{n:04}"), chat(&format!("Conversation {n}")))).collect();
        Checkpoint::new(&list).offer(home.path(), Arc::new(list.clone())).await;
        let first = kuvo_store::files::file_stamp(&file).unwrap();
        for round in 0..3 {
            let mut list = load(home.path()).await.unwrap();
            list.started = Some(format!("run {round}"));
            let mut checkpoint = Checkpoint::new(&list);
            // (What's there is looked up again: the first list isn't complete yet.)
            list.pending = vec!["engine".into()];
            checkpoint.offer(home.path(), Arc::new(list.clone())).await;
            list.pending.clear();
            list.seq += 1;
            list.sessions.insert("ses_0007".into(), chat(&format!("Renamed {round}")));
            list.sessions.insert(format!("ses_new{round}"), chat("New"));
            list.sessions.remove(&format!("ses_010{round}"));
            checkpoint.offer(home.path(), Arc::new(list.clone())).await;
            checkpoint.flush(home.path()).await;
            checkpoint.flush_stopping(home.path()).await;
            drop(checkpoint);
            assert_eq!(kuvo_store::files::file_stamp(&file).unwrap(), first, "start {round} saved the whole list");
            assert_eq!(serde_json::to_value(load(home.path()).await.unwrap()).unwrap(), serde_json::to_value(&list).unwrap());
            let rows: u32 = rusqlite::Connection::open(home.path().join("run/lists/sessions-v1.sqlite")).unwrap()
                .query_row("SELECT count(*) FROM rows", [], |row| row.get(0)).unwrap();
            assert_eq!(rows, 1 + 2 * (round + 1), "only what differs from the list");
        }
        // While an update is on trial, the version it may go back to finds the list as it is.
        std::fs::create_dir_all(home.path().join("run/previous")).unwrap();
        let mut list = load(home.path()).await.unwrap();
        let mut checkpoint = Checkpoint::new(&list);
        checkpoint.offer(home.path(), Arc::new(list.clone())).await;
        let whole = || serde_json::from_slice::<Snapshot>(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(whole().sessions["ses_0007"].facts.extra["title"], "Renamed 2");
        list.sessions.insert("ses_0007".into(), chat("On trial"));
        list.seq += 1;
        checkpoint.offer(home.path(), Arc::new(list.clone())).await;
        checkpoint.flush_stopping(home.path()).await;
        assert_eq!(whole().sessions["ses_0007"].facts.extra["title"], "On trial");
    }

    #[tokio::test]
    async fn stopping_only_replaces_the_legacy_list_if_it_is_behind_or_missing() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join("run/previous")).unwrap();
        let file = home.path().join("run/lists/sessions.json");
        let mut list = Snapshot::new();
        let mut checkpoint = Checkpoint::new(&list);
        checkpoint.offer(home.path(), Arc::new(list.clone())).await;
        let stamp = || kuvo_store::files::file_stamp(&file).unwrap().unwrap();
        let first = stamp();
        checkpoint.flush_stopping(home.path()).await;
        assert_eq!(stamp(), first);

        list.seq += 1;
        checkpoint.offer(home.path(), Arc::new(list.clone())).await;
        checkpoint.flush(home.path()).await;
        assert_eq!(stamp(), first);
        checkpoint.flush_stopping(home.path()).await;
        let latest = stamp();
        assert_ne!(latest, first);
        checkpoint.flush_stopping(home.path()).await;
        assert_eq!(stamp(), latest);

        std::fs::write(&file, b"{}").unwrap();
        checkpoint.flush_stopping(home.path()).await;
        let repaired: Snapshot = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(repaired.seq, list.seq);

        std::fs::remove_file(&file).unwrap();
        checkpoint.flush_stopping(home.path()).await;
        let restored: Snapshot = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
        assert_eq!(restored.seq, list.seq);
    }

    /// A row's provider is its mark's, never the account a coding agent's id names (#5380): rows
    /// from another computer carry it to this one.
    #[test]
    fn a_rows_provider_leaves_out_its_account() {
        let of = |id: Value| provider_of(&json!({ "providerID": id, "id": "opus" }));
        assert_eq!(of(json!("claude-code@work")).as_deref(), Some("claude"));
        assert_eq!(of(json!("openai")).as_deref(), Some("codex"));
        assert_eq!(provider_of(&json!({"providerID":"auto","id":"gemini-3-pro"})).as_deref(), Some("google"));
        assert_eq!(of(json!(" ")), None);
        assert_eq!(provider_of(&json!({ "id": "opus" })), None);
    }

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
        let record = serde_json::to_value(&list).unwrap();
        let catalog = SessionCatalog(Some(Arc::new(list)));
        let ids = ["ses_0002","ses_0123","ses_1999"];
        let before = std::time::Instant::now();
        let mut legacy_results = Vec::new();
        for _ in 0..50 {
            let legacy = Legacy::deserialize(&record).unwrap();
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
        let changed = list.answer(Some(&old.cursor()), |_| true);
        assert_eq!(changed["sessions"].as_object().unwrap().keys().collect::<Vec<_>>(), ["ses_one"]);
        assert_eq!(changed["sessions"]["ses_one"]["thinking"], true);
        assert!(Arc::ptr_eq(&old.sessions["ses_two"], &list.sessions["ses_two"]));
        // Its thought over, the row says so again: only the rows that carry a moment are looked at.
        let thought = list.clone();
        assert!(list.apply_moments(&Moments::default()));
        assert!(!list.sessions["ses_one"].facts.flag("thinking"));
        let changed = list.answer(Some(&thought.cursor()), |_| true);
        assert_eq!(changed["sessions"].as_object().unwrap().keys().collect::<Vec<_>>(), ["ses_one"]);
        assert!(!list.apply_moments(&Moments::default()));
    }

    // 320 conversations with realistically large previews, eight changing rows and
    // 12 regular checkpoints plus three immediate stop transitions per minute.
    #[tokio::test(start_paused = true)]
    async fn a_minute_of_turns_does_not_replace_the_large_restart_seed() {
        let home = tempfile::tempdir().unwrap();
        let mut list = Snapshot::new();
        for i in 0..320 {
            let row: Listed = serde_json::from_value(json!({
                "seq":1,"place":"bridge","facts":{"kind":"chat","directory":"/scratch",
                "created":1,"updated":2,"title":format!("Conversation {i}"),
                "preview": "x".repeat(7100)}
            })).unwrap();
            list.sessions.insert(format!("ses_{i:04}"), Arc::new(row));
        }
        let mut checkpoint = Checkpoint::new(&list);
        checkpoint.offer(home.path(), Arc::new(list.clone())).await;
        let file = home.path().join("run/lists/sessions.json");
        let initial = std::fs::read(&file).unwrap();
        let mut bytes = 0;
        let mut previous = std::fs::metadata(&file).unwrap().modified().unwrap();
        let started = std::time::Instant::now();
        let cpu_start = kuvo_os::process::own_usage().map(|(_, time)| time);
        let mut count = || {
            let kept = std::fs::metadata(&file).unwrap();
            let modified = kept.modified().unwrap();
            if previous != modified {
                bytes += kept.len();
                previous = modified;
            }
        };
        for tick in 1..=60 {
            list.seq += 1;
            // A temporarily pending inventory during a running box must not
            // be mistaken for its first complete inventory again.
            if tick == 10 {
                list.pending = vec!["bridge".into()];
            } else if tick == 11 {
                list.pending.clear();
            }
            let id = format!("ses_{:04}", tick % 8);
            let seq = list.seq;
            assert!(list.sessions.update(&id, |row| {
                row.seq = seq;
                row.facts.extra.insert("title".into(), json!(format!("At work {tick}")));
                if tick % 20 == 1 {
                    row.facts.extra.insert("blocked".into(), json!("error"));
                }
            }));
            time::advance(time::Duration::from_secs(1)).await;
            checkpoint.offer(home.path(), Arc::new(list.clone())).await;
            count();
            if tick % 5 == 0 {
                checkpoint.flush(home.path()).await;
                count();
            }
        }
        let cpu = cpu_start.zip(kuvo_os::process::own_usage()).map(|(before, (_, after))| after - before);
        let wal = std::fs::metadata(home.path().join("run/lists/sessions-v1.sqlite-wal")).map_or(0, |m| m.len());
        eprintln!("one simulated minute: legacy checkpoint {bytes} bytes, WAL {wal} bytes; writer elapsed {:?}, CPU {:?}", started.elapsed(), cpu);
        assert_eq!(load(home.path()).await.unwrap().seq, list.seq);
        assert!(std::fs::read(&file).unwrap() == initial, "active turns rewrote the entire legacy list");
        assert!(wal < 2_000_000, "active turns wrote {wal} WAL bytes");
    }

    #[tokio::test(start_paused = true)]
    async fn the_restart_seed_keeps_removals_and_an_older_writer_can_take_over() {
        let home = tempfile::tempdir().unwrap();
        let run = home.path().join("run");
        let mut list = Snapshot::new();
        list.started = Some("first-run".into());
        list.seq = 1;
        let row: Listed = serde_json::from_value(json!({
            "seq":1,"place":"bridge","facts":{"kind":"chat","directory":"/scratch",
            "created":1,"updated":2,"title":"A conversation"}
        })).unwrap();
        list.sessions.insert("ses_kept".into(), Arc::new(row.clone()));
        list.sessions.insert("ses_gone".into(), Arc::new(row.clone()));
        let mut checkpoint = Checkpoint::new(&list);
        checkpoint.offer(home.path(), Arc::new(list.clone())).await;

        list.sessions.remove("ses_gone");
        list.seq += 1;
        checkpoint.offer(home.path(), Arc::new(list.clone())).await;
        checkpoint.flush(home.path()).await;
        assert_eq!(load(home.path()).await.unwrap().sessions.keys().collect::<Vec<_>>(), ["ses_kept"]);
        assert!(kuvo_store::session_seed::read(&run, Some).unwrap()["sessions"]["ses_gone"].is_null());

        // Reopening the same conversation before a restart cancels the tombstone.
        list.sessions.insert("ses_gone".into(), Arc::new(row));
        list.seq += 1;
        checkpoint.offer(home.path(), Arc::new(list.clone())).await;
        checkpoint.flush(home.path()).await;
        drop(checkpoint);
        let kept = load(home.path()).await.unwrap();
        assert_eq!(kept.seq, 3);
        assert_eq!(kept.sessions.iter().count(), 2);

        // Even an overlay row whose JSON is valid but doesn't describe a
        // session falls back to the intact old-shaped record.
        let db = rusqlite::Connection::open(run.join("lists/sessions-v1.sqlite")).unwrap();
        db.execute("UPDATE rows SET facts='{}' WHERE id='ses_gone'", []).unwrap();
        drop(db);
        assert_eq!(load(home.path()).await.unwrap().seq, 1);

        // A transient open failure cannot authorize resetting valid deltas.
        let index = run.join("lists/sessions-v1.sqlite");
        let saved_index = run.join("lists/sessions-v1-saved.sqlite");
        std::fs::rename(&index, &saved_index).unwrap();
        std::fs::create_dir(&index).unwrap();
        assert!(kuvo_store::session_seed::read_authoritative(&run, Some).is_err());
        assert_eq!(kuvo_store::session_seed::read(&run, Some).unwrap()["seq"], 1);
        std::fs::remove_dir(&index).unwrap();
        std::fs::rename(&saved_index, &index).unwrap();

        // After a rollback, the old code writes its ordinary whole file. A
        // subsequent upgrade reads that one, not stale changes from the old run.
        list.started = Some("older-writer".into());
        list.seq = 1;
        list.sessions.clear();
        crate::disk::write(&run.join("lists/sessions.json"), &list).unwrap();
        assert!(load(home.path()).await.unwrap().sessions.iter().next().is_none());

        // On trial, a planned shutdown also keeps the old-format reader current.
        std::fs::create_dir_all(run.join("previous")).unwrap();
        let mut checkpoint = Checkpoint::new(&list);
        checkpoint.offer(home.path(), Arc::new(list.clone())).await;
        list.seq += 1;
        checkpoint.offer(home.path(), Arc::new(list.clone())).await;
        checkpoint.flush_stopping(home.path()).await;
        let rollback: Snapshot = serde_json::from_slice(&std::fs::read(run.join("lists/sessions.json")).unwrap()).unwrap();
        assert_eq!(rollback.seq, list.seq);
    }

    #[tokio::test(start_paused = true)]
    async fn a_broken_overlay_is_rebuilt_instead_of_rewriting_the_list_forever() {
        let home = tempfile::tempdir().unwrap();
        let run = home.path().join("run/lists");
        std::fs::create_dir_all(&run).unwrap();
        std::fs::write(run.join("sessions-v1.sqlite"), b"not a database").unwrap();
        let mut list = Snapshot::new();
        list.seq = 1;
        let mut checkpoint = Checkpoint::new(&list);
        checkpoint.offer(home.path(), Arc::new(list.clone())).await;
        let first = std::fs::read(run.join("sessions.json")).unwrap();
        list.seq += 1;
        checkpoint.offer(home.path(), Arc::new(list)).await;
        checkpoint.flush(home.path()).await;
        assert_eq!(load(home.path()).await.unwrap().seq, 2);
        assert_eq!(std::fs::read(run.join("sessions.json")).unwrap(), first);
        assert!(std::fs::read_dir(&run).unwrap().filter_map(Result::ok).any(|file| file.file_name().to_string_lossy().starts_with("sessions-corrupt-")));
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
            list.sessions.update("ses_0001", |row| { row.facts.extra.insert("title".into(), json!(format!("At work {revision}"))); });
            baseline += serde_json::to_vec(&list).unwrap().len();
            checkpoint.offer(home.path(), Arc::new(list.clone())).await;
        }
        let first = std::fs::read(&file).unwrap();
        assert_eq!(serde_json::from_slice::<Snapshot>(&first).unwrap().seq, 1);
        time::advance(CHECKPOINT_INTERVAL).await;
        checkpoint.due().await;
        checkpoint.flush(home.path()).await;
        let latest = load(home.path()).await.unwrap();
        assert_eq!(latest.seq, 20);
        assert_eq!(latest.sessions["ses_0001"].facts.extra["title"], "At work 20");
        let wal = std::fs::metadata(home.path().join("run/lists/sessions-v1.sqlite-wal")).unwrap().len() as usize;
        eprintln!("20 header changes in 2,000 conversations: full-write bytes {baseline}, checkpoint bytes {}", first.len()+wal);
        assert!(first.len()+wal < baseline / 5);
        assert_eq!(std::fs::read(&file).unwrap(), first);
        list.sessions.update("ses_0001", |row| { row.facts.extra.insert("blocked".into(), json!("error")); });
        list.seq = 21;
        checkpoint.offer(home.path(), Arc::new(list.clone())).await;
        let kept = load(home.path()).await.unwrap();
        assert_eq!(kept.seq, 21);
        assert_eq!(kept.kept_stops().get("ses_0001"), Some(&Blocked::Error));
        list.sessions.update("ses_0001", |row| { row.facts.extra.remove("blocked"); });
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

type Projects = BTreeMap<String, Value>;

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Snapshot {
    epoch: String,
    seq: u64,
    floor: u64,
    /// (Shared with the revisions before it but for the rows changed since, #5346.)
    sessions: Sessions,
    /// (Shared: copied only as a row goes or comes back, not each time the list is published.)
    gone: Arc<BTreeMap<String, Gone>>,
    projects: Projects,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pending: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pull_reason: Option<String>,
    // Older homes need neither of these derived fields in order to open the list.
    #[serde(default, skip_serializing)]
    archived: Arc<Vec<Value>>,
    #[serde(default, rename = "needsYou")]
    needs_you: Option<Vec<Value>>,
    #[serde(default, rename = "workByBot")]
    work_by_bot: Arc<BTreeMap<String, Vec<String>>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    owner: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    started: Option<String>,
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
    /// The provider its model is from (`Facts::provider`), beside its facts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    provider: Option<String>,
    /// Whether its own turn runs (`Facts::turn`), beside its facts: none in a list an earlier
    /// Kuvo kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    turn: Option<bool>,
    /// How its last turn stopped, where it failed (`Facts::stopped`), beside its facts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    stopped: Option<Stopped>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not", rename = "hasRun")]
    has_run: bool,
    /// The provider and time first observed at work, beside public list facts.
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "workProvider")]
    work_provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "workSince")]
    work_since: Option<u64>,
    /// A pending ask for its starter only, kept out of the public waiting facts.
    #[serde(default, skip_serializing_if = "std::ops::Not::not", rename = "askForBot")]
    ask_for_bot: bool,
    /// The news message for the pending direct ask, beside the public list facts.
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "askingMessage")]
    asking_message: Option<String>,
    /// A direct ask that the work watcher is to tell its starter, before the news has an id.
    #[serde(default, skip_serializing_if = "std::ops::Not::not", rename = "waitingForAskNews")]
    waiting_for_ask_news: bool,
}

/// The list's rows by id, and by the revision each last changed at: what changed since a revision
/// is read without looking at every row (#5346).
#[derive(Clone, Default)]
struct Sessions {
    rows: Rows<String, Arc<Listed>>,
    by_seq: Rows<(u64, String), ()>,
    /// The rows whose facts carry a moment (`Facts::carries_moments`): with those the moments
    /// name, all a change of moments can change (#5263).
    /// (Each of these kept in shared runs too: a revision doesn't copy them.)
    marked: Rows<String, ()>,
    /// The rows with an unread turn: all that can be a read target (`answer`'s `unreadSessions`).
    unread: Rows<String, ()>,
    /// The rows that ask, or under which something asks (`asked` or `ownAsk`).
    asking: Rows<String, ()>,
    /// The rows Chats lists, and those Pinned lists (`CutList`).
    chats: Rows<String, ()>,
    pinned: Rows<String, ()>,
}

impl Sessions {
    fn get(&self, id: &str) -> Option<&Arc<Listed>> {
        self.rows.get(id)
    }

    fn iter(&self) -> impl DoubleEndedIterator<Item = (&String, &Arc<Listed>)> + Clone {
        self.rows.iter()
    }

    fn keys(&self) -> impl DoubleEndedIterator<Item = &String> + Clone {
        self.rows.keys()
    }

    fn values(&self) -> impl DoubleEndedIterator<Item = &Arc<Listed>> + Clone {
        self.rows.values()
    }

    /// Note whether a row carries a moment, and whether it's unread, as it's changed.
    fn mark(&mut self, id: &str, facts: &Facts) {
        for (set, on) in [
            (&mut self.marked, facts.carries_moments()),
            (&mut self.unread, facts.extra.contains_key("unread")),
            (&mut self.asking, facts.extra.contains_key("asked") || facts.flag("ownAsk")),
            (&mut self.chats, CutList::Chats.holds(facts)),
            (&mut self.pinned, CutList::Pinned.holds(facts)),
        ] {
            if !on {
                set.remove(id);
            } else if !set.contains_key(id) {
                set.insert(id.to_owned(), ());
            }
        }
    }

    fn insert(&mut self, id: String, row: Arc<Listed>) -> Option<Arc<Listed>> {
        let seq = row.seq;
        self.mark(&id, &row.facts);
        let before = self.rows.insert(id.clone(), row);
        if let Some(before) = &before {
            self.by_seq.remove(&(before.seq, id.clone()));
        }
        self.by_seq.insert((seq, id), ());
        before
    }

    fn remove(&mut self, id: &str) -> Option<Arc<Listed>> {
        let row = self.rows.remove(id)?;
        self.by_seq.remove(&(row.seq, id.to_owned()));
        self.marked.remove(id);
        self.unread.remove(id);
        self.asking.remove(id);
        self.chats.remove(id);
        self.pinned.remove(id);
        Some(row)
    }

    /// Change a row in place (only its run is copied). Whether it's there.
    fn update(&mut self, id: &str, change: impl FnOnce(&mut Listed)) -> bool {
        let Some(row) = self.rows.get_mut(id) else { return false };
        let was = row.seq;
        let row = Arc::make_mut(row);
        change(row);
        let now = row.seq;
        let row = Arc::clone(self.rows.get(id).expect("just changed"));
        self.mark(id, &row.facts);
        if was != now {
            self.by_seq.remove(&(was, id.to_owned()));
            self.by_seq.insert((now, id.to_owned()), ());
        }
        true
    }

    fn clear(&mut self) {
        self.rows.clear();
        self.by_seq.clear();
        self.marked.clear();
        self.unread.clear();
        self.asking.clear();
        self.chats.clear();
        self.pinned.clear();
    }

    /// The rows `list` has, as they're looked up by its own ids (never every row).
    fn cut(&self, list: CutList) -> impl Iterator<Item = (&str, &Facts)> {
        let ids = match list {
            CutList::Chats => &self.chats,
            CutList::Pinned => &self.pinned,
        };
        ids.keys().filter_map(|id| Some((id.as_str(), &self.get(id)?.facts)))
    }

    /// The rows changed after revision `since`, oldest change first.
    fn since(&self, since: u64) -> impl Iterator<Item = (&String, &Arc<Listed>)> {
        self.by_seq
            .range_from((since.saturating_add(1), String::new()))
            .filter_map(|((_, id), ())| Some((id, self.rows.get(id.as_str())?)))
    }
}

impl FromIterator<(String, Arc<Listed>)> for Sessions {
    fn from_iter<I: IntoIterator<Item = (String, Arc<Listed>)>>(rows: I) -> Self {
        let rows: Rows<String, Arc<Listed>> = rows.into_iter().collect();
        let by_seq = rows.iter().map(|(id, row)| ((row.seq, id.clone()), ())).collect();
        let mut sessions = Self { rows, by_seq, ..Self::default() };
        let rows = sessions.rows.clone();
        for (id, row) in rows.iter() {
            sessions.mark(id, &row.facts);
        }
        sessions
    }
}

impl std::ops::Index<&str> for Sessions {
    type Output = Arc<Listed>;

    fn index(&self, id: &str) -> &Arc<Listed> {
        &self.rows[id]
    }
}

impl Serialize for Sessions {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.rows.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Sessions {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(BTreeMap::<String, Arc<Listed>>::deserialize(deserializer)?.into_iter().collect())
    }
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
    /// A group chat's seat from an earlier release (`crate::old_seat`): kept out of every list.
    Seat,
    Hidden,
}

/// Says of a session that it was made to take part in a group chat. It's opened from there, and that
/// chat shows what it needs: no list of your sessions has it, though the search does.
const GROUP_CHAT: &str = "groupChat";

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
    /// The provider or coding agent its model is from (`claude`, `codex`…), kept beside the
    /// facts too (`Listed::provider`): Activity's rows show its mark from the list itself.
    #[serde(skip)]
    provider: Option<String>,
    /// Its own turn runs: `running` says it's at work, which it also is while only what it
    /// left running goes (Background work). Kept beside the facts too (`Listed::turn`). (Compared
    /// with the rest: a turn ending while that goes on lists the row again, its words the same,
    /// so the kept list has it.)
    #[serde(skip)]
    turn: bool,
    /// How its last turn stopped, where it failed (`Listed::stopped`): from the header that says
    /// it ended, so the row never says one without the other.
    #[serde(skip)]
    stopped: Option<Stopped>,
    #[serde(skip)]
    has_run: bool,
    #[serde(skip)]
    work_provider: Option<String>,
    /// A bot's own conversation's model, for what keeps it with the bot. It isn't saved, so it's
    /// none after a start until it's read again.
    #[serde(skip)]
    model: Option<Value>,
    #[serde(skip)]
    ask_for_bot: bool,
    #[serde(skip)]
    asking_message: Option<String>,
    #[serde(skip)]
    waiting_for_ask_news: bool,
}

impl Facts {
    fn unread_row(&self) -> kuvo_protocol::session_unread::Row<'_> {
        use kuvo_protocol::session_unread::{Kind as Mark, Row};
        Row {
            kind: match self.kind {
                Kind::Project => Mark::Project,
                Kind::Chat => Mark::Chat,
                Kind::Subagent => Mark::Subagent,
                Kind::Bot => Mark::Bot,
                _ => Mark::Other,
            },
            parent: self.extra.get("parent").and_then(Value::as_str),
            project: (self.kind == Kind::Project).then(|| self.project().unwrap_or(&self.directory)),
            computer: None,
            unread: self.extra.get("unread").filter(|_| !self.flag(GROUP_CHAT)).and_then(Value::as_u64),
            archived: self.flag("archived"),
            away: self.flag("away"),
        }
    }

    fn flag(&self, field: &str) -> bool {
        self.extra.get(field) == Some(&Value::Bool(true))
    }

    /// Whether it's at work by the box's one rule (`atWork`, #5751): its own turn, or a subagent
    /// of it at work; never only a command it left running (that's `running`). A row kept by a box
    /// before `atWork` goes by `running`.
    fn at_work(&self) -> bool {
        match self.extra.get("atWork") {
            Some(at_work) => at_work == &Value::Bool(true),
            None => self.flag("running"),
        }
    }

    /// What its events say of it now (`Moments`): whether it's thinking, a bot's turn a wake-up
    /// began (`wakeTurn`), and what blocks it (`blocked`): a retry while it goes on a while
    /// (`retrying`), or a failed turn that is still unread and, for a limit, still waiting to reset.
    /// Whether any of them changed.
    fn moment_fields(&self, id: &str, moments: &Moments) -> MomentFields {
        // (A command it left running isn't a turn: a turn that stopped is stopped beside it.)
        let running = self.at_work();
        let retry = moments.retrying.get(id).filter(|_| running);
        let stop = match self.stopped {
            Some(stopped) => stopped.blocks(id, moments),
            None => moments.stopped.get(id).copied(),
        }.filter(|_| !running && self.extra.contains_key("unread"));
        MomentFields {
            flags: [
                ("thinking", running && moments.thinking.contains(id)),
                ("wakeTurn", running && self.kind == Kind::Bot && moments.waking.contains(id)),
                ("retrying", retry.is_some()),
            ],
            blocked: retry.copied().or(stop).map(|by| by.word()),
        }
    }

    fn moments(&mut self, id: &str, moments: &Moments) {
        self.moment_fields(id, moments).apply(self);
    }

    /// Whether it says any moment of its own: thinking, a wake-up's turn, retrying, blocked.
    fn carries_moments(&self) -> bool {
        ["thinking", "wakeTurn", "retrying", "blocked"].iter().any(|field| self.extra.contains_key(*field))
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
    /// Stopped-on-error/limit facts are the one non-inventory restart seed.
    /// Persist a transition immediately, including clearing a kept stop.
    fn kept_stops(&self) -> BTreeMap<String, Blocked> {
        // (A stop is a moment: only the rows carrying one are looked at.)
        self.sessions
            .marked
            .keys()
            .filter_map(|id| Some((id.clone(), self.sessions.get(id)?.facts.kept_stop()?)))
            .collect()
    }

    fn apply_moments(&mut self, moments: &Moments) -> bool {
        let next = self.seq + 1;
        let mut changed = false;
        // (Only rows that carry a moment, or that one names: no other can change.)
        let named = self
            .sessions
            .marked
            .keys()
            .chain(&moments.thinking)
            .chain(&moments.waking)
            .chain(moments.retrying.keys())
            .chain(moments.stopped.keys())
            .cloned()
            .collect::<BTreeSet<_>>();
        for session in named {
            let Some(row) = self.sessions.get(&session) else { continue };
            let fields = row.facts.moment_fields(&session, moments);
            if fields.differs(&row.facts) {
                self.sessions.update(&session, |row| {
                    fields.apply(&mut row.facts);
                    row.seq = next;
                });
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
        // (Only those asking can be waiting, #5346.)
        self.sessions
            .asking
            .keys()
            .filter_map(|id| self.sessions.get(id))
            .filter(|row| !row.ask_for_bot && row.facts.waiting())
            .count()
    }

    pub(crate) fn asking(&self, id: &str) -> bool {
        self.sessions.get(id).is_some_and(|row| {
            !row.ask_for_bot && row.facts.extra.contains_key("asked")
                && !row.facts.flag("archived")
                && !row.facts.flag("away")
        })
    }

    pub(crate) fn bot_waits(&self, root: &str, bot: &str) -> bool {
        // (Only those asking can wait, #5346.)
        let asking = self.sessions.asking.keys().filter_map(|id| Some((id, self.sessions.get(id)?)));
        asking.into_iter().any(|(id, row)| {
            let facts = &row.facts;
            if row.ask_for_bot || facts.flag("archived")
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
            sessions: Sessions::default(),
            gone: Arc::default(),
            projects: BTreeMap::new(),
            pending: Vec::new(),
            pull_reason: None,
            archived: Arc::default(),
            needs_you: Some(Vec::new()),
            work_by_bot: Arc::default(),
            owner: None,
            started: None,
        }
    }

    /// Change the rows measured, and list again the projects, archived groups and bots' work
    /// they were or are in. Whether anything changed.
    fn commit(
        &mut self,
        measured: derive::Measured,
        derive: &derive::Derive,
        projects: &[Project],
        pending: Vec<String>,
    ) -> bool {
        let derive::Measured { rows, all, needs_you } = measured;
        let mut changed = self.seq == 0
            || self.needs_you.as_ref() != Some(&needs_you)
            || self.pending != pending;
        let next = self.seq + 1;
        self.pending = pending;
        self.needs_you = Some(needs_you);
        let mut touched = BTreeSet::new();
        let (mut archived_touched, mut bots_touched) = (all, all);
        let mut note = |facts: &Facts| {
            if let Some(project) = facts.project() {
                touched.insert(project.to_owned());
            }
            archived_touched |= facts.flag("archived");
            bots_touched |= facts.extra.contains_key("bot") || facts.extra.contains_key("line");
        };
        let mut removed = Vec::new();
        if all {
            // (Rows kept from before that no conversation here has now.)
            removed.extend(self.sessions.keys().filter(|id| !derive.has(id)).cloned());
        }
        let mut fresh = Vec::with_capacity(rows.len());
        for (id, facts) in rows {
            match facts {
                Some(facts) => fresh.push((id, facts)),
                None => removed.push(id),
            }
        }
        for id in removed {
            let Some(row) = self.sessions.remove(&id) else { continue };
            note(&row.facts);
            Arc::make_mut(&mut self.gone).insert(
                id,
                Gone {
                    seq: next,
                    at: crate::disk::now(),
                },
            );
            changed = true;
        }
        for (id, mut facts) in fresh {
            if let Some(row) = self.sessions.get(&id).filter(|row| row.facts.directory == facts.directory) {
                for field in ["pull", "branch"] {
                    if let Some(value) = row.facts.extra.get(field) {
                        facts.extra.insert(field.into(), value.clone());
                    }
                }
            }
            let place = "bridge";
            // (A bot's model is no part of its row, neither shown nor saved: whoever follows it hears
            // of another, and the row keeps its number.)
            if self.sessions.get(&id).is_some_and(|row| row.facts.model != facts.model) {
                self.sessions.update(&id, |row| row.facts.model.clone_from(&facts.model));
                changed = true;
            }
            if let Some(row) = self.sessions.get(&id) {
                if row.facts == facts && row.place.as_deref() == Some(place) {
                    continue;
                }
                note(&row.facts);
            }
            note(&facts);
            if self.gone.contains_key(&id) {
                Arc::make_mut(&mut self.gone).remove(&id);
            }
            let work_since = facts.flag("running").then(|| {
                self.sessions.get(&id).and_then(|row| row.work_since).unwrap_or_else(crate::disk::now)
            });
            self.sessions.insert(
                id,
                Arc::new(Listed {
                    work: facts.work.clone(),
                    provider: facts.provider.clone(),
                    turn: Some(facts.turn),
                    stopped: facts.stopped,
                    has_run: facts.has_run,
                    work_provider: facts.work_provider.clone(),
                    work_since,
                    ask_for_bot: facts.ask_for_bot,
                    asking_message: facts.asking_message.clone(),
                    waiting_for_ask_news: facts.waiting_for_ask_news,
                    facts,
                    seq: next,
                    place: Some(place.into()),
                }),
            );
            changed = true;
        }
        let listed = derive.projects(&self.sessions, &self.projects, (!all).then_some(touched), projects);
        changed |= listed != self.projects;
        // (From the rows archived and those with a bot, not every row, #5346.)
        let archived = archived_touched.then(|| {
            archived_groups(
                derive.archived.iter().filter_map(|id| Some((id.as_str(), &self.sessions.get(id)?.facts))),
                &listed,
                projects,
            )
        });
        changed |= archived.as_ref().is_some_and(|archived| *archived != *self.archived);
        if changed {
            self.seq = next;
            self.projects = listed;
            if let Some(archived) = archived {
                self.archived = Arc::new(archived);
            }
            if bots_touched {
                self.work_by_bot = Arc::new(work_by_bot(
                    derive.with_bot.iter().filter_map(|id| Some((id, self.sessions.get(id)?))),
                ));
            }
            let now = crate::disk::now();
            let old = |gone: &Gone| now.saturating_sub(gone.at) >= 24 * 3_600_000;
            if self.gone.len() <= 2000 && !self.gone.values().any(old) {
                return changed;
            }
            let mut disappeared = self.gone.iter().collect::<Vec<_>>();
            disappeared.sort_by_key(|(_, gone)| std::cmp::Reverse(gone.seq));
            let expired = disappeared
                .into_iter()
                .enumerate()
                .filter(|(index, (_, gone))| *index >= 2000 || old(gone))
                .map(|(_, (id, gone))| (id.clone(), gone.seq))
                .collect::<Vec<_>>();
            for (id, seq) in expired {
                self.floor = self.floor.max(seq);
                Arc::make_mut(&mut self.gone).remove(&id);
            }
        }
        changed
    }

    fn apply_pulls(&mut self, update: &PullUpdate) -> bool {
        let mut changed = self.pull_reason != update.reason;
        self.pull_reason.clone_from(&update.reason);
        let next = self.seq + 1;
        let mut changes = Vec::new();
        for (id, row) in self.sessions.iter() {
            let wanted = update.rows.get(id).filter(|(directory, _, _)| *directory == row.facts.directory);
            let branch = wanted.map(|(_, branch, _)| json!(branch));
            let pull = wanted.and_then(|(_, _, pull)| pull.clone());
            if row.facts.extra.get("branch") == branch.as_ref() && row.facts.extra.get("pull") == pull.as_ref() {
                continue;
            }
            changes.push((id.clone(), branch, pull));
        }
        for (id, branch, pull) in changes {
            self.sessions.update(&id, |row| {
                for (field, value) in [("branch", branch), ("pull", pull)] {
                    if let Some(value) = value {
                        row.facts.extra.insert(field.into(), value);
                    } else {
                        row.facts.extra.remove(field);
                    }
                }
                row.seq = next;
            });
            changed = true;
        }
        if changed { self.seq = next; }
        changed
    }

    fn cursor(&self) -> String {
        format!("{}.{}", self.epoch, self.seq)
    }

    fn answer(&self, since: Option<&str>, reachable: impl Fn(&str) -> bool) -> Value {
        let since = since
            .and_then(|since| since.rsplit_once('.'))
            .filter(|(epoch, _)| *epoch == self.epoch)
            .and_then(|(_, seq)| seq.parse::<u64>().ok())
            .filter(|seq| (self.floor..=self.seq).contains(seq));
        let sessions = match since {
            Some(since) => self.sessions.since(since).map(|(id, row)| (id, ShownRow::of(&row.facts))).collect::<BTreeMap<_, _>>(),
            None => self.sessions.iter().map(|(id, row)| (id, ShownRow::of(&row.facts))).collect(),
        };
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
        // (Only the rows with an unread turn can be one, #5346.)
        let unread = kuvo_protocol::session_unread::targets(
            self.sessions.unread.keys().filter_map(|id| Some((id.as_str(), self.sessions.get(id)?.facts.unread_row()))),
            |id| self.sessions.get(id).map(|row| row.facts.unread_row()),
            reachable,
        );
        // (Each project with the name to show for it, beside the one it was given.)
        let named = self.projects.iter().map(|(directory, row)| {
            let mut shown = row.clone();
            shown["displayName"] = json!(project_name(directory, row));
            (directory, shown)
        }).collect::<BTreeMap<_, _>>();
        let cut = |list| cut_list(self.sessions.cut(list), FIRST_SHOWN);
        let mut answer = json!({ "unreadSessions": unread, "at": self.cursor(), "sessions": sessions, "projects": named,
            "chats": cut(CutList::Chats), "pinned": cut(CutList::Pinned),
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
        if let Some(reason) = &self.pull_reason {
            answer["pullReasons"] = json!({"here": reason});
        }
        if !self.pending.is_empty() {
            answer["pending"] = json!(self.pending);
        }
        answer
    }
}

/// A session's row as a list answers it: its facts, and the words to show for it, whether or not
/// it has a title of its own.
#[derive(Serialize)]
struct ShownRow<'a> {
    #[serde(flatten)]
    facts: &'a Facts,
    #[serde(rename = "displayTitle")]
    title: &'a str,
}

impl<'a> ShownRow<'a> {
    fn of(facts: &'a Facts) -> Self {
        let title = facts.extra.get("title").and_then(Value::as_str);
        Self { facts, title: kuvo_protocol::display_words::session_title(title) }
    }
}

fn project_name<'a>(directory: &'a str, row: &'a Value) -> &'a str {
    kuvo_store::projects::project_name(row["name"].as_str(), directory).unwrap_or(directory)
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

fn work_by_bot<'a>(sessions: impl Iterator<Item = (&'a String, &'a Arc<Listed>)>) -> BTreeMap<String, Vec<String>> {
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
    let run = home.join("run");
    let mut reported = false;
    let mut saved: Snapshot = loop {
        let run = run.clone();
        match tokio::task::spawn_blocking(move || {
            kuvo_store::session_seed::read_authoritative(&run, |value| serde_json::from_value(value).ok())
        }).await.ok()? {
            Ok(saved) => break saved?,
            Err(error) => {
                if !reported {
                    eprintln!("Couldn't read the session list's restart seed: {error}");
                    reported = true;
                }
                // Retry startup rather than resetting an index whose valid
                // error stops could not yet be read.
                time::sleep(time::Duration::from_secs(1)).await;
            }
        }
    };
    saved.sessions = saved
        .sessions
        .iter()
        .map(|(id, row)| {
            let mut row = Listed::clone(row);
            row.facts.work.clone_from(&row.work);
            row.facts.provider.clone_from(&row.provider);
            row.facts.turn = row.turn.unwrap_or_else(|| row.facts.flag("running"));
            row.facts.stopped = row.stopped;
            row.facts.has_run = row.has_run;
            row.facts.work_provider.clone_from(&row.work_provider);
            row.facts.ask_for_bot = row.ask_for_bot;
            row.facts.asking_message.clone_from(&row.asking_message);
            row.facts.waiting_for_ask_news = row.waiting_for_ask_news;
            // (A to-do count an older release kept with a row at work is no longer said.)
            for gone in ["plan", "planLine"] {
                row.facts.extra.remove(gone);
            }
            (id.clone(), Arc::new(row))
        })
        .collect();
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
        let projects = read_projects(home).await;
        saved.archived = Arc::new(archived_groups(
            saved.sessions.iter().map(|(id, row)| (id.as_str(), &row.facts)),
            &saved.projects,
            &projects,
        ));
    }
    Some(saved)
}

#[derive(Clone, Deserialize, PartialEq)]
struct Project {
    #[serde(default)]
    id: Option<String>,
    directory: String,
    name: Option<String>,
    #[serde(default)]
    folders: Vec<String>,
    #[serde(default)]
    removed: bool,
}

/// Whether `session` is the own conversation of a bot in `bots`, however long the lists are: one that
/// only works in a bot's folder isn't.
pub async fn bots_own(bots: &Path, session: &str) -> bool {
    saved_bot_sessions(bots).await.contains_key(session)
}

/// The old Mac app wrote kuvo.bot best-effort, and its coding-agent
/// headers can still name the former workspace. The session link moves
/// with the bot. Read it before showing a restart seed and whenever
/// those records change.
pub(crate) async fn saved_bot_sessions(folder: &Path) -> BTreeMap<String, String> {
    let mut sessions = BTreeMap::new();
    let Ok(mut folders) = tokio::fs::read_dir(folder).await else {
        return sessions;
    };
    while let Ok(Some(bot)) = folders.next_entry().await {
        let name = bot.file_name();
        let Some(id) = name.to_str() else {
            continue;
        };
        if !id.strip_prefix("bot_").is_some_and(|suffix| {
            !suffix.is_empty() && suffix.bytes().all(|ch| ch.is_ascii_alphanumeric())
        }) {
            continue;
        }
        let stored = tokio::fs::read(bot.path().join("bot.json"))
            .await
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
        if let Some(stored) = stored
            && stored["kuvo"] == 1
            && stored["id"] == id
            && stored["name"].is_string()
            && let Ok(session) = tokio::fs::read_to_string(bot.path().join("session")).await
            && !session.trim().is_empty()
        {
            sessions.insert(session.trim().to_owned(), id.to_owned());
        }
    }
    sessions
}

async fn read_projects(home: &Path) -> Vec<Project> {
    crate::disk::read::<kuvo_store::projects::ProjectList<Project>>(&home.join("box/projects.json"))
        .await
        .inspect_err(|error| eprintln!("{error}"))
        .ok().flatten()
        .map_or_else(Vec::new, |file| file.projects)
}

#[derive(PartialEq)]
pub(crate) struct Observed {
    pub(crate) session: Session,
    pub(crate) running: bool,
}

/// The conversations listed here: the coding agents' (OpenCode's older ones among them).
struct Inventory {
    bridge_rows: Option<Arc<Vec<derive::Row>>>,
}

impl Inventory {
    /// None while their rows can't be read yet.
    async fn read(engine: &Engine, bridge_rows: Option<Arc<Vec<derive::Row>>>) -> Option<Self> {
        if engine.agent_sessions.get().is_some() && bridge_rows.is_none() {
            return None;
        }
        Some(Self { bridge_rows })
    }

    fn rows(&self) -> impl Iterator<Item = &derive::Row> {
        self.bridge_rows.iter().flat_map(|rows| rows.iter())
    }

    /// Its rows, shared.
    fn shared(&self) -> Arc<Vec<derive::Row>> {
        self.bridge_rows.clone().unwrap_or_default()
    }

    /// What's still to be read: nothing, once there's an inventory.
    fn pending(&self) -> Vec<String> {
        Vec::new()
    }
}

/// Invalidate an in-flight page only for a different agent projection, independently of
/// whether the engine has finished its first inventory.
async fn refresh_agents(
    engine: &Engine,
    typed: &mut derive::Typed,
    kept: &mut Option<Arc<Vec<derive::Row>>>,
    revision: &watch::Sender<u64>,
) -> bool {
    let current = typed.read(engine).await;
    if match (kept.as_ref(), current.as_ref()) {
        (Some(old), Some(new)) => Arc::ptr_eq(old, new) || old == new,
        (None, None) => true,
        _ => false,
    } {
        return false;
    }
    *kept = current;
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
                    .any(|path| path == Path::new("background.json") || path == Path::new("stalls.json") || (has_agent_asks && (path == Path::new("told.json") || path == Path::new("stopped.json")))) =>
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
    bot_sessions: &'a BTreeMap<String, String>,
    saved: &'a BTreeMap<String, String>,
    engine: &'a EngineFacts,
    other_folders: BTreeMap<&'a str, &'a str>,
    /// Every listed project's folder, removed ones too (their archived sessions keep its name).
    listed: BTreeSet<&'a str>,
    /// The projects' folders by their letters alone, for one spelled in another case.
    any_case: BTreeMap<String, Vec<&'a str>>,
}

impl<'a> Filing<'a> {
    fn new(
        projects: &'a [Project],
        saved: &'a BTreeMap<String, String>,
        bot_sessions: &'a BTreeMap<String, String>,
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
        let mut any_case = BTreeMap::<String, Vec<&str>>::new();
        for project in projects {
            for folder in std::iter::once(&project.directory).chain(&project.folders) {
                any_case.entry(folder.to_lowercase()).or_default().push(folder);
            }
        }
        Self {
            any_case,
            saved,
            bot_sessions,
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
            let folder = self.spelled(folder);
            let tree = || {
                let repository = self.engine.worktree(folder).and_then(Path::to_str)?;
                let listed = self.listed.contains(repository) || self.other_folders.contains_key(repository);
                listed.then_some(repository)
            };
            let project = (self.saved.get(folder).map(String::as_str))
                .or_else(|| self.other_folders.get(folder).copied())
                .or_else(tree)
                .or_else(|| self.listed.contains(folder).then_some(folder))?;
            let project = self.spelled(project);
            Some(self.other_folders.get(project).copied().unwrap_or(project))
        };
        if let Some(project) = held(folder) {
            return Some(project);
        }
        let named = filed["project"].as_str().filter(|named| *named != folder)?;
        held((filed["folder"] == folder).then_some(named)?)
    }

    /// A folder as the projects spell it, where one names the same folder in another case.
    fn spelled<'s>(&'s self, folder: &'s str) -> &'s str {
        if self.listed.contains(folder) || self.other_folders.contains_key(folder) {
            return folder;
        }
        let same = |listed: &&&str| kuvo_os::files::same_folder(Path::new(listed), Path::new(folder));
        self.any_case.get(&folder.to_lowercase()).and_then(|listed| listed.iter().find(same)).copied().unwrap_or(folder)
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

/// The provider or coding agent a session's `model` is from, without the account a coding agent's
/// id names after `@` (`claude-code@work` is `claude-code`): what its mark is, never its account.
fn provider_of(model: &Value) -> Option<String> {
    crate::session_provider::model_provider(model)
}

/// Whether a conversation is another agent's: one it started. It belongs to that agent: opening
/// or reading it changes nothing, and it draws you only where it needs you (`derive`: its asks)
/// or a turn of it answered you (`news_at`).
fn another_agents(session: &Session, kind: Kind) -> bool {
    matches!(kind, Kind::Project | Kind::Chat)
        && session.notes().and_then(|notes| notes.get("startedBy"))
            .and_then(Value::as_str).is_some_and(|starter| !starter.is_empty())
}

/// Where the last turn of a conversation that's news to you ended: unread until you've read it.
fn news_at(session: &Session, kind: Kind) -> Option<u64> {
    if another_agents(session, kind) { session.time.replied } else { session.time.news.or(session.time.idle) }
}

/// How its last turn stopped, where it failed. (None where an earlier Kuvo ended it without saying.)
fn stopped(session: &Session) -> Option<Stopped> {
    let said = |key: &str| session.extra.get(key).and_then(Value::as_str);
    let on = match said("stoppedOn").filter(|_| said("outcome") == Some("failed"))? {
        "limit" => Blocked::Limit,
        _ => Blocked::Error,
    };
    Some(Stopped { on, at: session.time.idle? })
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
    let own_bot = session.own_bot(filing.bot_sessions);
    let mut held = None;
    let kind = if session.parent.as_ref().is_some_and(|id| !id.is_empty()) {
        Kind::Subagent
    } else if crate::old_seat::marked(Some(note(crate::old_seat::NOTE))).is_some() {
        Kind::Seat
    } else if !note("engineFor").is_null() || !note("reviewPart").is_null() || !note("skillDraft").is_null()
        || session.side_of().is_some()
    {
        // (A side chat is listed only with its conversation: `sideOf`, `SessionCatalog::sides`.)
        Kind::Hidden
    } else if own_bot.is_some() || Path::new(directory).starts_with(home.join("bots")) {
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

    let work = work::listed_work(session);
    let provider = if session.extra.get("model").is_some_and(|model| model["providerID"] == "auto") {
        session.extra.get("activityProvider").and_then(Value::as_str).map(str::to_owned)
            .or_else(|| work.as_ref().and_then(crate::session_provider::work_provider))
            .or_else(|| session.extra.get("model").and_then(provider_of))
    } else {
        work.as_ref().and_then(crate::session_provider::work_provider)
            .or_else(|| session.extra.get("model").and_then(provider_of))
            .or_else(|| session.extra.get("activityProvider").and_then(Value::as_str).map(str::to_owned))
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
        work,
        provider,
        turn,
        stopped: stopped(session),
        has_run: matches!(kind, Kind::Chat | Kind::Project) && (turn || session.time.idle.is_some_and(|at| at > 0)),
        work_provider: session.extra.get("model").and_then(|model| model["providerID"].as_str()).map(str::to_owned),
        model: session.extra.get("model").filter(|_| kind == Kind::Bot).cloned(),
        ask_for_bot: false,
        asking_message: None,
        waiting_for_ask_news: false,
    };
    let mut set = |key: &str, value: Value| {
        facts.extra.insert(key.to_owned(), value);
    };
    if let Some(project) = held {
        set("project", json!(project));
    }
    // (One made to take part in a group chat; one invited later was a session of its own before.)
    if matches!(kind, Kind::Project | Kind::Chat) && note("groupChatAdmission").is_string() && note("groupChatGone") != true {
        set(GROUP_CHAT, json!(true));
    }
    if !session.title.is_empty() {
        set("title", json!(session.title));
    }
    if kind == Kind::Subagent {
        set("parent", json!(session.parent));
    }
    if let Some(main) = session.side_of() {
        set(crate::sessions::SIDE_OF, json!(main));
    }
    let messages = note("messages");
    if kind == Kind::Subagent || messages["via"] == "none" {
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
    let bot = own_bot.or_else(|| {
        if kind == Kind::Subagent {
            return None;
        }
        note("by")["bot"].as_str().filter(|id| !id.is_empty())
    });
    if let Some(bot) = bot {
        set("bot", json!(bot));
    }
    // (`running`: anything of it goes on, what it left running too, for what waits for all of it
    // to end; `atWork`: it's at work, by the one rule, its turn or a subagent's, #5751. A subagent
    // of it at work makes it at work too: `derive::decorate`.)
    if turn || left_running.is_some() {
        set("running", json!(true));
    }
    set("atWork", json!(turn || left_running.is_some_and(|work| work.subagents)));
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
    // Decide before publishing the row, including on restart. A pending request for
    // the user is added with the other ask facts in derive.
    if let Some(at) = news_at(session, kind).filter(|at| *at > session.time.viewed.unwrap_or_default()) {
        set("unread", json!(at));
    }
    facts
}

/// A project's unarchived rows, in the order it shows them (`first`: only its first few, in order),
/// with how many there are, how many ask, how many work and when the newest was active.
struct ProjectRows<'a> {
    rows: Vec<(&'a str, &'a Facts)>,
    total: usize,
    asking: usize,
    working: usize,
    updated: Option<u64>,
}

fn project_rows<'a>(
    sessions: impl Iterator<Item = (&'a str, &'a Facts)>,
    project: &str,
    first: Option<usize>,
) -> ProjectRows<'a> {
    let mut rows = sessions
        .filter(|(_, facts)| facts.project() == Some(project) && !facts.flag("archived") && !facts.flag(GROUP_CHAT))
        .collect::<Vec<_>>();
    let total = rows.len();
    let asking = rows.iter().filter(|(_, facts)| facts.waiting()).count();
    let working = rows
        .iter()
        .filter(|(_, facts)| !facts.flag("away") && !facts.waiting() && facts.at_work())
        .count();
    let updated = rows.iter().map(|(_, facts)| facts.updated).max();
    let rank = |facts: &Facts| {
        if facts.flag("pinned") {
            0
        } else if !facts.flag("away")
            && (facts.at_work() || facts.extra.contains_key("asked"))
        {
            1
        } else {
            2
        }
    };
    let order = |(a, one): &(&str, &Facts), (b, other): &(&str, &Facts)| {
        rank(one)
            .cmp(&rank(other))
            .then_with(|| other.updated.cmp(&one.updated))
            .then_with(|| a.cmp(b))
    };
    // (Only the first few in order, when that's all that's shown: a project of thousands isn't
    // sorted for its first six.)
    if let Some(first) = first.filter(|first| *first > 0 && *first < rows.len()) {
        rows.select_nth_unstable_by(first - 1, order);
        rows.truncate(first);
    }
    rows.sort_by(order);
    ProjectRows { rows, total, asking, working, updated }
}

/// Which sessions a project's list and Chats have beside each other, as a client asks for them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Beside {
    /// Every one.
    #[default]
    All,
    /// One another started only under that one (`started=under`).
    Under,
    /// That, and those bots started left out and counted (`bots=apart`).
    BotsApart,
    /// Only those bots started (`bots=only`, a page's alone).
    ByBots,
}

impl Beside {
    /// What the merged list's `path` asks for.
    pub fn asked(path: &str) -> Self {
        let is = |name, value| crate::query(path, name).as_deref() == Some(value);
        match (is("started", "under"), is("bots", "apart")) {
            (true, true) => Self::BotsApart,
            (true, false) => Self::Under,
            _ => Self::All,
        }
    }

    /// What its cursors begin with, so "Show more" goes on with the same list.
    fn letter(self) -> Option<char> {
        match self {
            Self::All => None,
            Self::Under => Some('u'),
            Self::BotsApart => Some('b'),
            Self::ByBots => Some('o'),
        }
    }

    /// The list a cursor goes on with.
    fn of_cursor(cursor: &str) -> Self {
        [Self::Under, Self::BotsApart, Self::ByBots]
            .into_iter()
            .find(|listed| listed.letter().is_some_and(|letter| cursor.starts_with(letter)))
            .unwrap_or_default()
    }

    /// `cursor` of every session's list, as this one's.
    pub fn cursor(self, cursor: &str) -> String {
        match self.letter() {
            Some(letter) => format!("{letter}{}", cursor.trim_start_matches(['s', 'm'])),
            None => cursor.to_owned(),
        }
    }
}

/// How many of the sessions bots started a page has at first, and the step "Show more" goes on
/// from.
const FIRST_BY_BOTS: (usize, u32) = (50, 3);
/// How many sessions a list shows before "Show more".
const FIRST_SHOWN: usize = 6;
/// The most a list shows however often it's opened.
const MOST_SHOWN: usize = 5000;

/// A list that isn't a project's: the conversations of no project, and the pinned ones of both.
#[derive(Clone, Copy)]
enum CutList {
    Chats,
    Pinned,
}

impl CutList {
    /// The list `kuvo/sessions/page` names by `key` (a project's key is a whole path).
    fn named(key: &str) -> Option<Self> {
        match key {
            "chats" => Some(Self::Chats),
            "pinned" => Some(Self::Pinned),
            _ => None,
        }
    }

    fn holds(self, facts: &Facts) -> bool {
        !facts.flag("archived")
            && match self {
                Self::Chats => facts.kind == Kind::Chat && !facts.flag(GROUP_CHAT),
                Self::Pinned => matches!(facts.kind, Kind::Project | Kind::Chat) && facts.flag("pinned"),
            }
    }
}

/// A list's rows as it shows them, pinned first, then the newest, cut at `shown`, with how many it
/// has and when the newest changed. "Show more" adds all the rest at once.
fn cut_list<'a>(rows: impl Iterator<Item = (&'a str, &'a Facts)>, shown: usize) -> Value {
    let mut rows = rows.collect::<Vec<_>>();
    let total = rows.len();
    let updated = rows.iter().map(|(_, facts)| facts.updated).max();
    let order = |(a, one): &(&str, &Facts), (b, other): &(&str, &Facts)| {
        other
            .flag("pinned")
            .cmp(&one.flag("pinned"))
            .then_with(|| other.updated.cmp(&one.updated))
            .then_with(|| a.cmp(b))
    };
    if shown < total {
        rows.select_nth_unstable_by(shown, order);
        rows.truncate(shown);
    }
    rows.sort_by(order);
    let ids = rows.into_iter().map(|(id, _)| id).collect::<Vec<_>>();
    let mut list = json!({ "shown": ids, "total": total });
    if let Some(updated) = updated {
        list["updated"] = json!(updated);
    }
    let count = total.min(MOST_SHOWN).saturating_sub(shown);
    if count > 0 {
        list["more"] = json!({ "cursor": format!("s{MOST_SHOWN}.0"), "count": count });
    }
    list
}

fn project_page<'a>(
    rows: &[(&'a str, &Facts)],
    shown: usize,
    step: u32,
    total: usize,
) -> (Vec<&'a str>, Option<Value>) {
    let count = total
        .saturating_sub(shown)
        .min(10 << step)
        .min(5000 - shown);
    let more = (count > 0)
        .then(|| json!({"cursor": format!("s{}.{}", shown + count, step + 1), "count": count}));
    (rows.iter().take(shown).map(|(id, _)| *id).collect(), more)
}

fn archived_groups<'a>(
    sessions: impl Iterator<Item = (&'a str, &'a Facts)>,
    projects: &Projects,
    saved: &[Project],
) -> Vec<Value> {
    let mut rows = sessions
        .filter(|(_, facts)| {
            facts.flag("archived")
                && !facts.flag("away")
                && matches!(facts.kind, Kind::Project | Kind::Chat | Kind::Bot)
        })
        .collect::<Vec<_>>();
    rows.sort_by(|(a, one), (b, other)| other.updated.cmp(&one.updated).then_with(|| a.cmp(b)));
    let mut groups: Vec<(&str, Kind, Vec<&str>)> = Vec::new();
    for (id, facts) in rows {
        // (Chats have no folder in common, often one each: they're one group.)
        let directory = match facts.kind {
            Kind::Chat => "",
            _ => facts.project().unwrap_or(&facts.directory),
        };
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
                // (The list's name for it, else the one saved.)
                let listed = projects.get(directory).and_then(|project| project["name"].as_str());
                let saved = saved
                    .iter()
                    .find(|project| project.directory == directory)
                    .and_then(|project| project.name.as_deref());
                let kept = listed.filter(|name| !name.is_empty()).or(saved);
                kuvo_store::projects::project_name(kept, directory).unwrap_or(directory)
            };
            json!({ "directory": directory, "kind": kind, "sessions": sessions, "title": title })
        })
        .collect()
}

/// A conversation's side chats as clients show them (`kuvo/sessions/:id/sides`): each by its
/// address, its title ("Side chat" until it has one), when it was started, whether it's at work,
/// and whether it was put away (archived: its tab closed).
fn sides_answer(snapshot: &Arc<Snapshot>, main: &str) -> Value {
    let catalog = SessionCatalog::of(Some(Arc::clone(snapshot)));
    let sides = catalog.sides(main).into_iter().map(|(id, row)| {
        let title = row.fact("title").and_then(Value::as_str)
            .filter(|title| !title.is_empty() && *title != "New session")
            .unwrap_or("Side chat");
        let flag = |name| row.fact(name) == Some(&Value::Bool(true));
        json!({ "session": id, "title": title, "created": row.created(), "running": flag("running"), "archived": flag("archived") })
    });
    json!({ "sides": sides.collect::<Vec<_>>() })
}

pub(crate) fn register(
    list: LocalSessions,
    routes: &mut Registry,
    merged_page: impl Fn(&str, usize, u32, Beside) -> Option<page::Status200> + Send + Sync + 'static,
) {
    let local = list.clone();
    routes.register::<sides::Spec, _, _>(Access::Any, move |call| {
        let mut local = local.clone();
        async move {
            let main = crate::sessions::id(&call)?;
            let snapshot = local.current(&call.cancel).await?;
            Ok(RouteReply::json::<200>(typed(sides_answer(&snapshot, &main))?))
        }
    });
    let local = list.clone();
    routes.register::<sides_events::Spec, _, _>(Access::Any, move |call| {
        let mut local = local.clone();
        async move {
            let main = crate::sessions::id(&call)?;
            let mut snapshot = local.current(&call.cancel).await?;
            Ok(RouteReply::ndjson::<200>(async_stream::try_stream! {
                let mut last = Value::Null;
                loop {
                    let next = sides_answer(&snapshot, &main);
                    if next != last {
                        let answer: sides_events::Status200 = serde_json::from_value(next.clone()).map_err(io::Error::other)?;
                        yield JsonLine::new(answer)?;
                        last = next;
                    }
                    tokio::select! {
                        changed = local.snapshot.changed() => if changed.is_err() { break; },
                        () = call.cancel.cancelled() => break,
                    }
                    if let Some(current) = local.snapshot.borrow_and_update().clone() { snapshot = current; }
                }
            }))
        }
    });
    let local = list.clone();
    routes.register::<read::Spec, _, _>(Access::Any, move |call| {
        let mut local = local.clone();
        async move {
            let since = crate::query(&call.request.path, "since");
            let snapshot = local.current(&call.cancel).await?;
            let excluded = local.read_excluded();
            Ok(RouteReply::json::<200>(typed(
                snapshot.answer(since.as_deref(), |id| !excluded.contains(id)),
            )?))
        }
    });
    let local = list.clone();
    routes.register::<events::Spec, _, _>(Access::Any, move |call| {
        let mut local = local.clone();
        async move {
            let mut since = crate::query(&call.request.path, "since");
            let mut snapshot = local.current(&call.cancel).await?;
            let mut ownership_changes = local.ownership.as_ref().and_then(|authority| authority.changes());
            Ok(RouteReply::ndjson::<200>(async_stream::try_stream! {
                loop {
                    let excluded = local.read_excluded();
                    let answer: events::Status200 = serde_json::from_value(snapshot.answer(since.as_deref(), |id| !excluded.contains(id))).map_err(io::Error::other)?;
                    yield JsonLine::new(answer)?;
                    since = Some(snapshot.cursor());
                    tokio::select! {
                        changed = local.snapshot.changed() => if changed.is_err() { break; },
                        changed = async {
                            match &mut ownership_changes {
                                Some(changes) => changes.next().await,
                                None => std::future::pending().await,
                            }
                        } => if changed.is_none() { ownership_changes = None; },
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
            let cut = CutList::named(&project);
            let cursor = crate::query(&call.request.path, "cursor").filter(|value| !value.is_empty());
            // (Chats and Pinned are in the setup's list too, by the same key: its cursor says so. So
            // does one of a list without some of them, or of only those bots started: `Beside`.)
            let listed = match crate::query(&call.request.path, "bots").as_deref() {
                Some("only") => Beside::ByBots,
                _ => cursor.as_deref().map_or(Beside::All, Beside::of_cursor),
            };
            let first = if listed == Beside::ByBots { FIRST_BY_BOTS } else { (FIRST_SHOWN, 0) };
            let setup = listed != Beside::All || (cut.is_some() && cursor.as_deref().is_some_and(|cursor| cursor.starts_with('m')));
            let (shown, step) = cursor
                .map_or(Some(first), |cursor| parse_cursor(&cursor, listed.letter().unwrap_or(if setup { 'm' } else { 's' })))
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
            if peer_project.is_some() || setup {
                return merged_page(&project, shown, step, listed)
                    .map(RouteReply::json::<200>)
                    .ok_or_else(|| {
                        Refusal::new(StatusCode::SERVICE_UNAVAILABLE, "The session list isn’t ready.")
                    });
            }
            let snapshot = local.current(&call.cancel).await?;
            if let Some(cut) = cut {
                let list = cut_list(snapshot.sessions.cut(cut), shown);
                return Ok(RouteReply::json::<200>(typed(json!({
                    "project": project, "sessions": list["shown"], "total": list["total"], "more": list["more"],
                }))?));
            }
            let rows = project_rows(
                snapshot.sessions.iter().map(|(id, row)| (id.as_str(), &row.facts)),
                &project,
                None,
            );
            let (sessions, more) = project_page(&rows.rows, shown, step, rows.total);
            Ok(RouteReply::json::<200>(typed(json!({ "project": project, "sessions": sessions, "total": rows.total, "more": more }))?))
        }
    });
}

fn parse_cursor(cursor: &str, list: char) -> Option<(usize, u32)> {
    let (shown, step) = cursor.strip_prefix(list)?.split_once('.')?;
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

#[cfg(test)]
mod filing_tests {
    use super::*;

    #[test]
    fn a_folder_in_another_case_is_its_projects_only_where_the_disk_says_so() {
        let root = tempfile::tempdir().unwrap();
        let at = |name: &str| root.path().join(name).to_string_lossy().into_owned();
        std::fs::create_dir(at("App")).unwrap();
        let one = Path::new(&at("app")).exists();
        if !one {
            std::fs::create_dir(at("app")).unwrap();
        }
        let projects: Vec<Project> = serde_json::from_value(json!([
            { "directory": at("App"), "folders": [] }, { "directory": at("Gone"), "folders": [] },
        ])).unwrap();
        let (saved, bots, engine) = (BTreeMap::new(), BTreeMap::new(), EngineFacts::default());
        let filing = Filing::new(&projects, &saved, &bots, &engine);
        let (app, other, gone, not_gone) = (at("App"), at("app"), at("Gone"), at("gone"));
        assert_eq!(filing.holder(&app, &Value::Null), Some(app.as_str()));
        assert_eq!(filing.holder(&other, &Value::Null), one.then_some(app.as_str()));
        assert_eq!(filing.holder(&gone, &Value::Null), Some(gone.as_str()));
        assert_eq!(filing.holder(&not_gone, &Value::Null), None);
    }
}
