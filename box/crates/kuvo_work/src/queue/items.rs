//! Client creation and local deletion/restore through the queue's writer lock.

mod book;
mod edit;
mod fences;
mod importing;
mod main_writes;
pub(super) mod notes;
pub(in crate::queue) use main_writes::AREA as MAIN_AREA;
pub(in crate::queue) mod moving;
pub(in crate::queue) use moving::{FEATURE as MOVE_FEATURE, moved_path, moved_contents_unchanged_checked};
mod offline;
#[cfg(test)]
pub(super) mod outside_edits;
mod peer_actions;
mod replace;
mod rows;
mod session_links;
pub use session_links::{Activity, StartLink};
mod started;
mod tools;

use kuvo_os::timer_fires::{self, Timer};
use super::{
    copies::{Copies, Role, waiting::RouteWrite},
    assignees::Assignees,
    attachments::staging::{ClientFiles, Staged},
    acts::{Acts, records::Act},
    labels,
    mentions::Index,
    migration, storage,
    numbers::{Grant, Numbers},
    reads::Reads,
    refs::{Reference, References},
    retries::Retries,
    routes::{blocking, internal, local_work_queue_app, storage_refusal, typed, work_queue_client},
    status::{self, PRIORITIES, STATUSES},
    store::{self, Error, Item, Items, QueueLock, Store, limit, owner_id, plain_name},
    told, view,
};
use fences::Fence;
pub(crate) use fences::fenced_reply;
use http::{HeaderMap, StatusCode};
use kuvo_engine::{Engine, LocalSessions};
use kuvo_peers::{
    directory::RecordScope,
    ownership,
    relay::{RelayEvent, RelayHandle},
    setup_lists::{Reader, View},
};
use kuvo_protocol::routes::{
    delete_kuvo_work_queue_items_item as delete, post_kuvo_work_queue_items as add,
    post_kuvo_work_queue_items_item_restore as restore,
};
use kuvo_server::{Access, Refusal, Registry};
use kuvo_services::marketplace::routes::MarketplaceService;
use kuvo_setup::{QueueLabel, SetupHandle};
use kuvo_store::{
    files,
    format::{Fields, ObjectFormat},
};
use kuvo_wire::mail::Envelope;
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    fs, io,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

const CLIENT: &str = "Only the Kuvo app can do this. Agents change the Work Queue with their tools.";
const RECEIPT: ObjectFormat = ObjectFormat::additive("Owned data");
const CREATION_FIELDS: [&str; 13] = [
    "owner",
    "title",
    "body",
    "status",
    "priority",
    "labels",
    "assignee",
    "due",
    "before",
    "after",
    "top",
    "files",
    "removeInlineImages",
];

struct ChangeContext<'a> {
    all: &'a [Arc<Item>],
    people: &'a Assignees,
    now: i64,
    who: &'a Value,
}

#[derive(Clone)]
struct Writer {
    store: Store,
    setup: SetupHandle,
    peers: Reader,
    refs: Arc<References>,
    numbers: Numbers,
    files: Arc<ClientFiles>,
    sessions: LocalSessions,
    engine: Engine,
    reads: Reads,
    forward: Acts,
    archives: Arc<
        tokio::sync::OnceCell<(
            kuvo_services::settings::ArchiveHandle,
            kuvo_server::WeakDispatcher,
        )>,
    >,
    marketplace: Arc<tokio::sync::OnceCell<Arc<MarketplaceService>>>,
    library: Arc<tokio::sync::OnceCell<kuvo_services::library::LibraryHandle>>,
    owners: ownership::Handle,
    revisions: Arc<offline::Revisions>,
    tool_operations: tools::InFlight,
    /// The Work Queue on the main (#5340): its copies, and the writes waiting for it.
    copies: Copies,
    waiting_changed: Arc<tokio::sync::Notify>,
    /// Last write timestamp, held through the first send or durable staging.
    main_write_order: Arc<tokio::sync::Mutex<i64>>,
    /// Writes from other computers being made here now, by sender and act: a resend waits.
    main_acts: Arc<std::sync::Mutex<HashSet<String>>>,
    /// The computer each conversation that wrote from another computer is on.
    session_computers: Arc<std::sync::Mutex<std::collections::HashMap<String, String>>>,
    sending_waiting: Arc<std::sync::atomic::AtomicBool>,
    /// The one-time move of a computer's own older items to the main.
    moving: Arc<moving::Moving>,
}

pub(super) fn register(
    registry: &mut Registry,
    home: &Path,
    setup: SetupHandle,
    engine: Engine,
    relay: Option<RelayHandle>,
    reads: Reads,
    owners: ownership::Handle,
) -> Runtime {
    let Reads {
        store,
        peers,
        refs,
        sessions,
        ..
    } = &reads;
    let locked_store = store.clone();
    let copies = Copies::new(store.clone(), setup.clone(), peers.clone(), relay.clone(), move |by| lock_queue_by(&locked_store, Duration::from_secs(3), by));
    let writer = Writer {
        copies,
        waiting_changed: Default::default(),
        main_write_order: Default::default(),
        sending_waiting: Default::default(),
        moving: Default::default(),
        main_acts: Default::default(),
        session_computers: Default::default(),
        tool_operations: Default::default(),
        revisions: Arc::new(offline::Revisions::new()),
        numbers: Numbers::new(store, setup.clone(), peers.clone()),
        files: Arc::new(ClientFiles::new()),
        forward: Acts::new(store.clone(), owners.clone(), relay.clone()),
        archives: Default::default(),
        marketplace: Default::default(),
        library: Default::default(),
        owners,
        sessions: sessions.clone(),
        engine: engine.clone(),
        store: store.clone(),
        setup,
        peers: peers.clone(),
        refs: refs.clone(),
        reads,
    };
    let here = writer.clone();
    registry.register::<add::Spec, _, _>(Access::Any, move |call| {
        let here = here.clone();
        async move {
            if !work_queue_client(&call.request.caller) {
                return Err(Refusal::new(StatusCode::FORBIDDEN, CLIENT));
            }
            let body: Value = serde_json::from_slice(&call.request.body).unwrap_or(Value::Null);
            if body.get("baseRevision").is_some() {
                let id = body["id"].as_str().unwrap_or_default().to_owned();
                return offline::reply(
                    here.ordinary_edit(
                        &call.request.caller,
                        &call.request.headers,
                        &id,
                        body,
                        true,
                        false,
                    )
                    .await?,
                );
            }
            if let Some(answer) = here.app_to_main(&call.request, None).await? {
                return typed(answer);
            }
            let created = here
                .create(&call.request.headers, body, local_work_queue_app(&call.request.caller))
                .await?;
            here.copies.confirm().await;
            typed(created)
        }
    });
    let here = writer.clone();
    registry.register::<delete::Spec, _, _>(Access::Any, move |call| {
        let here = here.clone();
        let name = super::routes::decode(call.param("item"));
        async move {
            if !work_queue_client(&call.request.caller) {
                return Err(Refusal::new(StatusCode::FORBIDDEN, CLIENT));
            }
            let body: Value = serde_json::from_slice(&call.request.body).unwrap_or(Value::Null);
            if store::item_id(&name) && body.get("baseRevision").is_some() {
                return offline::reply(
                    here.ordinary_edit(
                        &call.request.caller,
                        &call.request.headers,
                        &name,
                        body,
                        false,
                        true,
                    )
                    .await?,
                );
            }
            if let Some(answer) = here.app_to_main(&call.request, Some(&name)).await? {
                return typed(answer);
            }
            here.summary_refusal(&name).await?;
            let answer = here.change(name, Removal::Delete, call.extension::<RouteWrite>().cloned()).await?;
            here.copies.confirm().await;
            typed(answer)
        }
    });
    let here = writer.clone();
    registry.register::<restore::Spec, _, _>(Access::Any, move |call| {
        let here = here.clone();
        let name = super::routes::decode(call.param("item"));
        async move {
            if !work_queue_client(&call.request.caller) {
                return Err(Refusal::new(StatusCode::FORBIDDEN, CLIENT));
            }
            if let Some(answer) = here.app_to_main(&call.request, Some(&name)).await? {
                return typed(answer);
            }
            here.summary_refusal(&name).await?;
            let answer = here.change(name, Removal::Restore, call.extension::<RouteWrite>().cloned()).await?;
            here.copies.confirm().await;
            typed(answer)
        }
    });
    writer.register_edits(registry);
    writer.register_import(registry);
    writer.register_tools(registry, engine, home);
    writer.start(relay)
}

pub struct Runtime {
    task: tokio::task::JoinHandle<()>,
    pub(super) link: session_links::StartLink,
    pub(super) edits: Arc<dyn kuvo_setup::RecordEdits>,
    pub(super) archives: Arc<
        tokio::sync::OnceCell<(
            kuvo_services::settings::ArchiveHandle,
            kuvo_server::WeakDispatcher,
        )>,
    >,
    pub(super) session_write_forward: Arc<dyn kuvo_engine::SessionWriteForward>,
    pub(super) archive_forward: Arc<dyn kuvo_services::settings::ArchiveForward>,
    pub(super) library_forward: super::acts::LibraryForward,
    pub(super) library: Arc<tokio::sync::OnceCell<kuvo_services::library::LibraryHandle>>,
    pub(super) marketplace_forward: super::acts::MarketplaceForward,
    pub(super) marketplace: Arc<tokio::sync::OnceCell<Arc<MarketplaceService>>>,
}

impl Drop for Runtime {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[derive(Default)]
struct Exchange {
    label_revision: Option<(String, u64)>,
    /// A label removed on this computer (without a setup) couldn't be taken off its items yet:
    /// logged once until it can.
    labels_unsettled: bool,
    returned_computers: std::collections::BTreeMap<String, String>,
    settled_migration: bool,
    offline: std::collections::HashMap<String, i64>,
    waiting_numbers: bool,
    /// What's kept from before the queue lived on the main, settled in this role.
    settled_before: Option<Role>,
    /// Next attempt at an interrupted copy commit when its writer is busy.
    recover_after: Option<i64>,
    /// The rounds that find the queue busy, each logged once per streak (#5580).
    retries: Rounds,
}

struct Rounds {
    exchange: Retries,
    copies: Retries,
    moving: Retries,
}

impl Default for Rounds {
    fn default() -> Self {
        Self {
            exchange: Retries::new("Work Queue exchange"),
            copies: Retries::new("Work Queue copies"),
            moving: Retries::new("Work Queue move to the main"),
        }
    }
}

impl Writer {
    fn start(self, relay: Option<RelayHandle>) -> Runtime {
        let mut incoming = relay.as_ref().and_then(RelayHandle::subscribe);
        let edits = Arc::new(offline::Routes(self.clone()));
        let link = session_links::StartLink::new(self.clone());
        let archives = self.archives.clone();
        let archive_forward = Arc::new(self.forward.clone());
        let session_write_forward = Arc::new(self.forward.clone());
        let marketplace_forward = super::acts::MarketplaceForward(self.forward.clone());
        let marketplace = self.marketplace.clone();
        let library = self.library.clone();
        let library_forward = super::acts::LibraryForward(self.forward.clone());
        let task = tokio::spawn(async move {
            let mut exchange = Exchange::default();
            let mut setup = self.setup.clone();
            let mut peers = self.peers.clone();
            let mut view = peers.view();
            let mut sessions = self.sessions.clone();
            let mut engine = self.engine.states();
            let mut outside = store::outside_changes();
            let mut files = kuvo_os::watch::FileSet::new(kuvo_os::watch::WatchHub::default());
            let root = &self.store.root;
            let run = root.parent().expect("Work Queue under run");
            files.set_targets(
                vec![
                    root.join("numbers.json"), root.join("labels.json"), root.join("model.json"),
                    root.join("seen.json"),
                ],
                vec![
                    (root.join("queues"), false), (root.join("peers"), false),
                    (run.join("owned-data/edit-outbox"), false),
                ],
            );
            let mut lease_files = kuvo_os::watch::FileSet::new(kuvo_os::watch::WatchHub::default());
            let mut bots_files = kuvo_os::watch::FileSet::new(kuvo_os::watch::WatchHub::default());
            let bots_root = run.parent().expect("run under home").join("bots");
            let mut watch_bots = !view.roster.members.is_empty();
            if watch_bots {
                bots_files.set_child_files(bots_root.clone(), ["bot.json", "session"]);
            }
            // This actor also answers forwarded conversation, Library and Marketplace
            // actions. An unreadable Work Queue must not stop those services.
            let _ = self.store.wait_ready().await;
            // Subscribe before recovery; FileSet re-reads once its native watch is armed.
            let mut next = self.exchange_round(relay.as_ref(), &mut exchange).await;
            let mut watch_lease = exchange.waiting_numbers;
            if watch_lease {
                lease_files.set_files(vec![run.join("setup-relay-lease.json")]);
            }
            loop {
                let changed = tokio::select! {
                    _ = wait_exchange(next) => true,
                    _ = files.changed() => true,
                    _ = outside.changed() => true,
                    _ = lease_files.changed(), if watch_lease => true,
                    _ = bots_files.changed(), if watch_bots => true,
                    _ = self.waiting_changed.notified() => true,
                    changed = setup.changed() => {
                        if !changed { return; }
                        true
                    }
                    changed = peers.changed() => {
                        if changed.is_err() { return; }
                        let current = peers.view();
                        let changed = queue_routing_changed(&view, &current, peers.now());
                        view = current;
                        let wanted = !view.roster.members.is_empty();
                        if wanted != watch_bots {
                            watch_bots = wanted;
                            if wanted {
                                bots_files.set_child_files(bots_root.clone(), ["bot.json", "session"]);
                            } else {
                                bots_files.clear();
                            }
                        }
                        changed
                    }
                    changed = sessions.changed_beyond_moments() => {
                        if !changed { return; }
                        true
                    }
                    changed = engine.changed(), if !exchange.settled_migration => {
                        if changed.is_err() { return; }
                        true
                    }
                    message = next_mail(&mut incoming) => {
                        match (relay.as_ref(), message.as_deref()) {
                            (Some(relay), Some(RelayEvent::Mail { key, envelope, .. }))
                                if envelope.0.get("workQueue").is_some() => {
                                let value = Value::Object(envelope.0.clone());
                                if let Err(error) = self.received(relay, key, &value).await {
                                    eprintln!("Work Queue mail: {error}");
                                }
                                true
                            }
                            (_, None) => true,
                            _ => false
                        }
                    }
                };
                if changed {
                    next = self.exchange_round(relay.as_ref(), &mut exchange).await;
                    if watch_lease != exchange.waiting_numbers {
                        watch_lease = exchange.waiting_numbers;
                        if watch_lease {
                            lease_files.set_files(vec![run.join("setup-relay-lease.json")]);
                        } else {
                            lease_files.clear();
                        }
                    }
                }
            }
        });
        Runtime {
            task,
            link,
            edits,
            archives,
            archive_forward,
            session_write_forward,
            library_forward,
            library,
            marketplace_forward,
            marketplace,
        }
    }

    async fn exchange_round(&self, relay: Option<&RelayHandle>, exchange: &mut Exchange) -> Option<i64> {
        if self.store.check_ready().is_err() {
            return None;
        }
        let result = self.upkeep(relay, exchange).await;
        let now = kuvo_store::now_ms();
        match result {
            // (Not while an interrupted copy commit still waits for its writer.)
            Ok(next) if exchange.recover_after.is_some() => next,
            Ok(next) => {
                Retries::log(exchange.retries.exchange.succeeded(now));
                next
            }
            Err(error) => {
                Retries::log(exchange.retries.exchange.failed(&error, now));
                Some(now.saturating_add(2_000))
            }
        }
    }

    async fn upkeep(
        &self,
        relay: Option<&RelayHandle>,
        exchange: &mut Exchange,
    ) -> Result<Option<i64>, Error> {
        let store = self.store.clone();
        if tokio::task::spawn_blocking(move || crate::queue::copies::files::transition_pending(&store))
            .await.map_err(io::Error::other)?? {
            let now = kuvo_store::now_ms();
            if let Some(at) = exchange.recover_after.filter(|at| *at > now) {
                return Ok(Some(at));
            }
            // Upkeep is also what receives forwarded writes. Do not spend a
            // writer's three-second lock wait on every incoming mail while
            // recovering; a reachable main must still answer that it is busy.
            let store = self.store.clone();
            match tokio::task::spawn_blocking(move || lock_queue_wait(&store, Duration::ZERO))
                .await.map_err(io::Error::other)? {
                Ok(_guard) => {}
                Err(Error::Busy) => {
                    let at = now.saturating_add(1_000);
                    exchange.recover_after = Some(at);
                    return Ok(Some(at));
                }
                Err(error) => {
                    exchange.recover_after = Some(now.saturating_add(2_000));
                    return Err(error);
                }
            }
        }
        exchange.recover_after = None;
        if self.setup.queue_setup().is_none() {
            // A label removed here and cut short (by a restart, or a busy queue) is taken off the
            // items it was left on. Nothing else waits on it: a failure is logged once, and tried
            // again in a few seconds.
            let store = self.store.clone();
            let settled = tokio::task::spawn_blocking(move || labels::settle_local(&store))
                .await
                .map_err(io::Error::other)?;
            match settled {
                Ok(()) => exchange.labels_unsettled = false,
                Err(error) if !exchange.labels_unsettled => {
                    exchange.labels_unsettled = true;
                    eprintln!("Work Queue: a removed label couldn't be taken off its items yet ({error}).");
                }
                Err(_) => {}
            }
        }
        if let Some(setup) = self.setup.queue_setup()
            && let Some(accepted) = setup.labels
        {
            let revision = (setup.id, accepted.sequence);
            if exchange.label_revision.as_ref() != Some(&revision) {
                let writer = self.clone();
                tokio::task::spawn_blocking(move || {
                    // (A computer's own items set aside once they're on the main stay as they
                    // were: the main's copy is the one that changes.)
                    if matches!(writer.copies.role(), Role::Member { .. })
                        && (writer.moved() || writer.joining_queue())
                    {
                        return Ok(());
                    }
                    labels::strip(&writer.store, &accepted.library.removed)
                })
                .await
                .map_err(io::Error::other)??;
                exchange.label_revision = Some(revision);
            }
        }
        if let Some(setup) = self.setup.queue_setup().filter(|setup| setup.main_here) {
            let returned: std::collections::BTreeMap<_, _> = setup.joined_work.iter()
                .filter(|(_, work)| setup.removed_computers.contains(&work.previous))
                .map(|(key, work)| (work.previous.clone(), key.clone())).collect();
            if exchange.returned_computers != returned {
                let guard = self.round_lock().await?;
                let store = self.store.clone();
                let mapping = returned.clone();
                tokio::task::spawn_blocking(move || {
                    let _guard = guard;
                    let mut rows = crate::queue::copies::files::own_rows(&store)?;
                    rows.retain_mut(|row| {
                        let mut changed = false;
                        if let Some(links) = row.item.get_mut("sessions").and_then(Value::as_array_mut) {
                            for link in links {
                                if let Some(key) = link["computer"].as_str().and_then(|old| mapping.get(old)) {
                                    link["computer"] = key.clone().into();
                                    changed = true;
                                }
                            }
                        }
                        changed
                    });
                    crate::queue::copies::files::replace_own(&store, rows)
                }).await.map_err(io::Error::other)??;
                exchange.returned_computers = returned;
            }
        } else {
            exchange.returned_computers.clear();
        }
        let now = kuvo_store::now_ms();
        let mut next = None;
        if exchange.labels_unsettled {
            // (Nothing else may wake the queue: the removed label is tried again shortly.)
            earlier(&mut next, now.saturating_add(5_000));
        }
        if !exchange.settled_migration {
            exchange.settled_migration = self.settle_migration(now).await?;
            if !exchange.settled_migration {
                // A real unfinished migration may need another engine response.
                earlier(&mut next, now.saturating_add(2_000));
            }
        }
        let local_max = self.local_max().await?;
        let grants = self.numbers.answer_own(local_max, now).await?;
        let waiting = self.waiting().await?;
        if grants.is_some() || waiting {
            self.number_waiting(grants).await?;
        }
        exchange.waiting_numbers = waiting;
        if let Some(at) = self.retry_offline(now, &mut exchange.offline).await? {
            earlier(&mut next, at);
        }
        let role = self.copies.role();
        if exchange.settled_before.as_ref() != Some(&role)
            && (matches!(role, Role::Member { .. }) || self.copies.refusal().is_none())
        {
            self.settle_before().await?;
            exchange.settled_before = Some(role);
        }
        match self.copies.round().await {
            Ok(at) => {
                Retries::log(exchange.retries.copies.succeeded(kuvo_store::now_ms()));
                if let Some(at) = at {
                    earlier(&mut next, at);
                }
            }
            Err(error) => {
                Retries::log(exchange.retries.copies.failed(&error, kuvo_store::now_ms()));
                earlier(&mut next, now.saturating_add(5_000));
            }
        }
        if let Some(relay) = relay {
            match self.move_round(relay).await {
                Ok(at) => {
                    Retries::log(exchange.retries.moving.succeeded(kuvo_store::now_ms()));
                    if let Some(at) = at {
                        earlier(&mut next, at);
                    }
                }
                Err(error) => {
                    Retries::log(exchange.retries.moving.failed(&error, kuvo_store::now_ms()));
                    earlier(&mut next, now.saturating_add(5_000));
                }
            }
        }
        self.send_waiting_soon();
        if fs::read_dir(self.store.root.join("to-main")).is_ok_and(|mut entries| entries.next().is_some()) {
            earlier(&mut next, now.saturating_add(5_000));
        }
        Ok(next)
    }

    async fn received(
        &self,
        relay: &RelayHandle,
        key: &[u8; 32],
        envelope: &Value,
    ) -> Result<(), Error> {
        let queue = &envelope["workQueue"];
        if !queue.is_object()
            || queue["memory"].as_bool() == Some(true)
            || queue
                .get("formatVersion")
                .is_some_and(|version| !matches!(version.as_f64(), Some(0.0 | 1.0)))
        {
            return Ok(());
        }
        let Some(peer) = self
            .peers
            .view()
            .roster
            .member(key)
            .and_then(|member| member.host())
        else {
            return Ok(());
        };
        let ready = self.store.check_ready().is_ok();
        if ready && (self.move_received(relay, *key, queue).await? || self.copies.received(*key, queue).await?) {
            return Ok(());
        }
        let by = kuvo_wire::keys::encode(key);
        let now = kuvo_store::now_ms();
        // (An older computer handing an item to a conversation here, the way it did before the Work
        // Queue lived on the main: told no, it calls the hand-off off and keeps the item. One this
        // computer took before it updated, whose answer was lost, is told yes again.)
        if ready && let Some(hand) = queue.get("evidenceHand").or_else(|| queue.get("hand"))
            && let Some(id) = hand["id"].as_str().filter(|id| id.starts_with("wqh_"))
        {
            let (store, given) = (self.store.clone(), id.to_owned());
            let took = blocking(move || {
                const SEEN: ObjectFormat = ObjectFormat::additive("Work Queue handoff receipts");
                Ok(store::read(&store.root.join("handed.json"), SEEN).ok().flatten().is_some_and(|seen| seen.contains_key(&given)))
            })
            .await
            .unwrap_or(false);
            let answer = if took {
                json!({"id":id,"ok":true})
            } else {
                let view = self.peers.view();
                let sender = view.roster.member(key).map_or("This computer", |member| member.name.as_str());
                let why = kuvo_peers::needs_newer_kuvo(sender, &format!("hand items to conversations on {}", view.roster.name));
                json!({"id":id,"ok":false,"why":why})
            };
            send(relay, peer.clone(), json!({"handed":answer}), now).await;
            return Ok(());
        }
        if queue.get("scopedAct").is_none()
            && self.forward.admits(*key)
            && let Some(act) = queue.get("act").and_then(Act::parse)
        {
            if act.area.as_deref() == Some(MAIN_AREA) {
                // (Made off the exchange: the main's answer waits for another computer to hold the
                // change, which this loop takes in. A resend while it's being made is left
                // unanswered: the sender waits for the first's answer.)
                let running = format!("{by} {}", act.id);
                if !self.main_acts.lock().unwrap_or_else(|error| error.into_inner()).insert(running.clone()) {
                    return Ok(());
                }
                let (writer, relay, peer, by) = (self.clone(), relay.clone(), peer.clone(), by.clone());
                tokio::spawn(async move {
                    let id = act.id.clone();
                    let answer = writer.respond_to_act(&by, act, now, None).await.unwrap_or_else(|error| {
                        eprintln!("Work Queue write from another computer: {error}");
                        super::acts::records::Reply { status: 503, value: json!({"message":"The main computer couldn't save that. Try again in a moment."}) }
                    });
                    if let Some(mails) = kuvo_peers::work_queue_mails(json!({"acted":{"id":id,"status":answer.status,"value":answer.value}}), now) {
                        for mail in mails {
                            let _ = relay.sender.mail(peer.clone(), mail).await;
                        }
                    }
                    writer.main_acts.lock().unwrap_or_else(|error| error.into_inner()).remove(&running);
                });
                return Ok(());
            }
            let id = act.id.clone();
            let answer = match self.respond_to_act(&by, act, now, None).await {
                Ok(answer) => answer,
                Err(error) => {
                    eprintln!("Work Queue forwarded action: {error}");
                    super::acts::records::Reply {
                        status: 503,
                        value: json!({"message":"This computer couldn’t persist the operation’s outcome. Check the record before retrying."}),
                    }
                }
            };
            if let Some(mails) = kuvo_peers::work_queue_mails(
                json!({"acted":{"id":id,"status":answer.status,"value":answer.value}}),
                now,
            ) {
                for mail in mails {
                    let _ = relay.sender.mail(peer.clone(), mail).await;
                }
            }
        }
        if let Some(given) = queue.get("scopedAct")
            && self.forward.admits(*key)
            && let Some(given) = super::acts::scoped::Given::read(given)
        {
            let id = given.act.id.clone();
            let answer = match self.respond_to_scoped(&by, given, now).await {
                Ok(answer) => answer,
                Err(error) => {
                    eprintln!("Work Queue forwarded action: {error}");
                    Some(super::acts::records::Reply {
                        status: 503,
                        value: json!({"message":"This computer couldn't confirm the forwarded operation. Check its result before retrying."}),
                    })
                }
            };
            // (One that isn't admitted here yet is left unanswered, and the member asks again.)
            if let Some(answer) = answer
                && let Some(mails) = kuvo_peers::work_queue_mails(
                    json!({"acted":{"id":id,"status":answer.status,"value":answer.value}}),
                    now,
                )
            {
                for mail in mails {
                    let _ = relay.sender.mail(peer.clone(), mail).await;
                }
            }
        }
        // COMPAT(2027-03-11): (A computer still on an older version tells its own items: kept to show them until it
        // sends them to the main.)
        // Goes when all supported peers, clients and rollback releases use the replacement.
        if ready && let Some(told) = queue.get("told").filter(|told| told.is_object()) {
            let store = self.store.clone();
            let sender = *key;
            let told = told.clone();
            if let Some(id) =
                tokio::task::spawn_blocking(move || told::keep(&store, &sender, &told, now))
                    .await
                    .map_err(io::Error::other)??
            {
                send(relay, peer.clone(), json!({"had":id}), now).await;
            }
        }
        Ok(())
    }

    /// Sends the writes waiting for the main, off the exchange (each waits for the main's answer).
    fn send_waiting_soon(&self) {
        use std::sync::atomic::Ordering;
        if !self.store.root.join("to-main").exists() || self.sending_waiting.swap(true, Ordering::AcqRel) {
            return;
        }
        let writer = self.clone();
        tokio::spawn(async move {
            if let Err(error) = writer.send_waiting().await {
                eprintln!("Work Queue: what waited for the main couldn't be sent: {error}");
            }
            writer.sending_waiting.store(false, Ordering::Release);
        });
    }

    async fn local_max(&self) -> Result<u64, Error> {
        let store = self.store.clone();
        tokio::task::spawn_blocking(move || store.shared_items().map(|items| highest(&items)))
            .await
            .map_err(io::Error::other)?
    }

    async fn waiting(&self) -> Result<bool, Error> {
        let writer = self.clone();
        tokio::task::spawn_blocking(move || {
            writer.store.shared_items().map(|items| {
                let numberable = writer.numberable(&items);
                items.iter().any(|item| {
                    item.removed.is_none()
                        && numberable.contains(&item.owner)
                        && item.source().is_none()
                        && (item.number.is_none() || book::wanted(item).is_some())
                })
            })
        })
        .await
        .map_err(io::Error::other)?
    }

    // Read durable ownership once per possible owner, on the disk worker while
    // the queue lock is held. A move starting afterwards must wait for that lock.
    fn numberable(&self, items: &[Arc<Item>]) -> HashSet<String> {
        items
            .iter()
            .filter(|item| {
                (item.number.is_none() || book::wanted(item).is_some())
                    && item.source().is_none()
            })
            .map(|item| item.owner.as_str())
            .collect::<HashSet<_>>()
            .into_iter()
            .filter(|owner| self.admit(owner).is_ok())
            .map(str::to_owned)
            .collect()
    }

    fn may_number(item: &Item, owners: &HashSet<String>) -> bool {
        item.source().is_none()
            && owners.contains(&item.owner)
    }

    async fn number_waiting(&self, received: Option<Grant>) -> Result<(), Error> {
        let store = self.store.clone();
        let guard = tokio::task::spawn_blocking(move || lock_queue(&store))
        .await
        .map_err(io::Error::other)??;
        let writer = self.clone();
        let (items, numberable, sync_mentions) = tokio::task::spawn_blocking(move || {
            let items = writer.store.shared_items()?;
            let numberable = writer.numberable(&items);
            let sync_mentions = crate::queue::mentions::before_numbering(&items);
            Ok::<_, Error>((items, numberable, sync_mentions))
        })
        .await
        .map_err(io::Error::other)??;
        let mut book = book::Book::new(&items);
        let now = kuvo_store::now_ms();
        let grant = match received {
            Some(answer) => Some(answer),
            None => {
                let asked = self.numbers.asking_claims().await?;
                let claims = book
                    .items
                    .iter()
                    .filter(|item| item.removed.is_none() && Self::may_number(item, &numberable))
                    .filter_map(|item| {
                        let number = book::wanted(item)?;
                        (!book::flag(item, "backGranted")
                            && !super::numbers::contains(&asked, number))
                        .then_some((number, item.number.is_some()))
                    })
                    .collect::<Vec<_>>();
                let restores = claims
                    .iter()
                    .filter(|(_, returns)| *returns)
                    .map(|(number, _)| *number)
                    .collect();
                self.numbers
                    .claim(
                        claims.into_iter().map(|(number, _)| number).collect(),
                        restores,
                        highest(&book.items),
                        now,
                    )
                    .await?
            }
        };
        let (waiting, used) = book.settle(grant, |item| Self::may_number(item, &numberable), now);
        let assigned = self
            .numbers
            .allocate_with_used(waiting.len(), used, highest(&book.items), now)
            .await?;
        for (index, number) in waiting.into_iter().zip(assigned) {
            book::assign(book.mark(index), number);
        }
        let writer = self.clone();
        tokio::task::spawn_blocking(move || {
            let _guard = guard;
            if let Some(before) = sync_mentions {
                book.sync_mentions(&writer, &before);
            }
            book.save(&writer, now).map_err(|error| {
                io::Error::other(format!(
                    "Cannot persist Work Queue numbers (status {}).",
                    error.reply().status
                ))
            })
        })
        .await
        .map_err(io::Error::other)??;
        Ok(())
    }

    async fn create(
        &self,
        headers: &HeaderMap,
        body: Value,
        local: bool,
    ) -> Result<Value, Refusal> {
        let role = self.copies.role();
        let top = body["top"].as_bool() == Some(true);
        let nonce = nonce(headers, &body)?;
        let setup = self.setup.queue_setup();
        let scope = setup.as_ref().map_or("", |setup| setup.id.as_str());
        let operation = key(json!([scope, nonce]));
        let id = format!("wqi_{}", &operation[..20]);
        let selected: Fields = CREATION_FIELDS
            .into_iter()
            .filter_map(|name| body.get(name).map(|value| (name.into(), value.clone())))
            .collect();
        let digest = key(Value::Object(selected));
        let now = kuvo_store::now_ms();
        let writer = self.clone();
        let prepared = tokio::task::spawn_blocking(move || {
            let all = writer.before_write()?;
            if let Some(answer) = writer.created(&all, &id, &operation, &digest)? {
                return Ok(Prepared::Replay(answer));
            }
            let assignees = Assignees::read(&writer.store);
            let assignee = assignee(&body, &assignees)?;
            let owner = body.get("owner").map(|owner| owner.as_str().filter(|owner| owner_id(owner))
                .ok_or_else(|| bad("That's no queue to add it to (owner): a conversation's address, or a group chat's id.")))
                .transpose()?.map(str::to_owned)
                .or_else(|| assignee.as_ref().and_then(|assignee| {
                    (assignee["kind"] == "bot").then(|| assignee["id"].as_str()).flatten()
                        .and_then(|id| assignees.bot_session(id)).map(str::to_owned)
                })).unwrap_or_else(|| "usr_you".into());
            writer.admit(&owner)?;
            let staged = writer.files.stage(&writer.store, body.get("files"), local)?;
            let item = writer.new_row(&id, &owner, &body, ChangeContext { all: &all, people: &assignees, now, who: &json!({"user":true}) })?;
            if let Some(images) = body.get("removeInlineImages") {
                let parsed = Item::read(&owner, &item).expect("new queue item");
                edit::pictures_to_remove(&parsed, images)?;
            }
            Ok::<_, Refusal>(Prepared::New { item, owner, assignees, all, operation, digest, staged, body_changed: body.get("body").is_some() })
        }).await.map_err(internal)??;
        let Prepared::New { mut item, owner, assignees, all: before, operation, digest, staged, body_changed } = prepared
        else {
            let Prepared::Replay(value) = prepared else { unreachable!() };
            return Ok(value);
        };
        let (guard, number) = self.reserve_for_add(role, &before, now).await?;
        let writer = self.clone();
        let answer = tokio::task::spawn_blocking(move || {
            let _guard = guard;
            // (Before its files are placed.)
            storage::check_untouched(&writer.store.root.join("queues"), &owner, []).map_err(storage_refusal)?;
            let (all, mut compaction) = writer.changes(now)?;
            let id = item["id"].as_str().expect("new item id");
            if let Some(answer) = writer.created(&all, id, &operation, &digest)? {
                return Ok(answer);
            }
            writer.admit(&owner)?;
            if !Arc::ptr_eq(&all, &before) {
                position_new(&all, &owner, &mut item, top)?;
            }
            if let Some(number) = number.filter(|n| !all.iter().any(|row| row.number == Some(*n as f64))) {
                item["number"] = number.into();
                compaction.numbered(&all);
            }
            let published =
                writer
                    .files
                    .publish(&writer.store, &mut item, &staged, body_changed, now)?;
            let parsed = Item::read(&owner, &item).expect("new queue item");
            item["mentionIndex"] =
                json!(Index::rebuild(&writer.refs.mentions, &parsed, &all, None));
            let reader = Item::read(&owner, &item).expect("new queue item");
            let answer = view::mutation(&reader, &assignees);
            item["creationReceipt"] = json!({
                "operation":operation, "digest":digest, "answer":{"status":200,"value":answer}
            });
            published.commit();
            writer.insert_item(&owner, item)?;
            compaction.finish(&writer, now)?;
            Ok::<_, Refusal>(answer)
        })
        .await
        .map_err(internal)??;
        kuvo_telemetry::record(kuvo_telemetry::catalog::FeatureUsed {
            feature: Some(kuvo_telemetry::catalog::Feature::WorkQueueAdded),
        });
        Ok(answer)
    }

    fn created(&self, all: &[Arc<Item>], id: &str, operation: &str, digest: &str) -> Result<Option<Value>, Refusal> {
        if let Some(receipt) = self.receipt(all, id)? {
            if receipt["operation"].as_str() == Some(operation) && receipt["digest"].as_str() == Some(digest) {
                return Ok(Some(receipt["answer"]["value"].clone()));
            }
            return Err(reused());
        }
        if all.iter().any(|item| item.id == id) { return Err(reused()); }
        Ok(None)
    }

    fn before_write(&self) -> Result<Items, Refusal> {
        match self.store.committed_items() {
            Err(Error::Transition) => {
                let _guard = lock_queue(&self.store).map_err(storage_refusal)?;
                self.store.committed_items().map_err(storage_refusal)
            }
            read => read.map_err(storage_refusal),
        }
    }

    /// The ledger has its own lock and can wait for a lease. Take the queue
    /// only afterwards, rechecking the authority, receipt, space and order.
    #[track_caller]
    fn reserve_for_add(&self, role: Role, before: &[Arc<Item>], now: i64) -> impl std::future::Future<Output = Result<(QueueLock, Option<u64>), Refusal>> + Send {
        let lock = self.lock();
        let high = highest(before);
        async move {
            if self.copies.role() != role { return Err(storage_refusal(Error::Busy)); }
            let number = self.numbers.allocate(1, high, now).await.map_err(storage_refusal)?.first().copied();
            let guard = lock.await?;
            if self.copies.role() != role { return Err(storage_refusal(Error::Busy)); }
            Ok((guard, number))
        }
    }

    fn insert_item(&self, owner: &str, row: Value) -> Result<(), Refusal> {
        let row = Item::read(owner, &row).expect("new item").normalized();
        self.save_row(owner, row)
    }

    /// One item, new or changed, in its queue: its other items needn't be read.
    fn save_row(&self, owner: &str, row: Value) -> Result<(), Refusal> {
        let patch = storage::OwnerPatch { put: vec![row], remove: Vec::new() };
        crate::queue::copies::files::save_own(&self.store, [(owner.to_owned(), patch)].into()).map_err(storage_refusal)
    }

    fn new_row(
        &self,
        id: &str,
        owner: &str,
        body: &Value,
        context: ChangeContext<'_>,
    ) -> Result<Value, Refusal> {
        let ChangeContext {
            all,
            people: assignees,
            now,
            who,
        } = context;
        let title = text(
            body.get("title")
                .filter(|title| !title.is_null())
                .unwrap_or(&Value::String(String::new())),
            800,
            "The title",
        )?;
        let title = limit(&plain_name(&title), 200);
        if title.is_empty() {
            return Err(bad("Say what it is (title), in a line."));
        }
        let status = body
            .get("status")
            .map(status_of)
            .transpose()?
            .unwrap_or("todo");

        let label_book = labels::shown(&self.store, self.setup.queue_setup().as_ref())
            .map_err(storage_refusal)?;
        let labels = body
            .get("labels")
            .map(|given| labels_of(given, &label_book))
            .transpose()?
            .unwrap_or_default();
        let stamp = json!({"at":now,"by":who});
        let mut item = json!({
            "id":id, "owner":owner, "title":title, "body":"", "status":status,
            "labels":labels, "notes":[], "files":[], "links":[], "sessions":[],
            "created":stamp, "updated":stamp, "mentionIndex":{"body":[],"notes":[],"targets":[]},
        });
        position_new(all, owner, &mut item, body["top"].as_bool() == Some(true))?;
        if status::closed(status) {
            item["doneAt"] = now.into();
        }
        if let Some(assignee) = assignee(body, assignees)? {
            item["assignee"] = assignee;
        }
        if let Some(value) = body.get("body") {
            item["body"] = text(value, 100_000, "The description (body)")?.into();
        }
        if let Some(priority) = body.get("priority").map(priority_of).transpose()?.flatten() {
            item["priority"] = priority.into();
        }
        if let Some(due) = body.get("due").map(due_of).transpose()?.flatten() {
            item["due"] = due.into();
        }
        Ok(item)
    }

    async fn change(&self, name: String, removal: Removal, write: Option<RouteWrite>) -> Result<Value, Refusal> {
        self.change_as(name, removal, json!({"user":true}), None, write)
            .await
    }

    async fn change_as(
        &self,
        name: String,
        removal: Removal,
        who: Value,
        operation: Option<String>,
        write: Option<RouteWrite>,
    ) -> Result<Value, Refusal> {
        let guard = self.lock().await?;
        let writer = self.clone();
        tokio::task::spawn_blocking(move || {
            let _guard = guard;
            let now = kuvo_store::now_ms();
            let Some(reference) = writer.refs.parse(&name) else {
                return Err(Refusal::new(StatusCode::NOT_FOUND, "There's no such item."));
            };
            let (all, mut compaction) = writer.changes(now)?;
            if let Some(answer) = operation.as_deref().map(|operation| tools::kept_answer(&writer.store, &all, operation)).transpose()?.flatten() {
                compaction.finish(&writer, now)?;
                return Ok(answer);
            }
            let Some(item) = writer.refs.find(&all, &reference) else {
                return Err(Refusal::new(
                    StatusCode::NOT_FOUND,
                    "There's no item like that.",
                ));
            };
            writer.admit(&item.owner)?;
            if RouteWrite::replay(write.as_ref(), &writer.store, item)? {
                compaction.finish(&writer, now)?;
                return Ok(view::mutation(item, &Assignees::read(&writer.store)));
            }
            let mut file = writer.read_owner(&item.owner, now)?;
            let saved = file
                .items
                .find_mut(|saved| saved["id"] == item.id)
                .ok_or_else(|| Refusal::new(StatusCode::NOT_FOUND, "There's no item like that."))?;
            let stamp = json!({"at":now,"by":who});
            let agent = who["user"] != true;
            let display = tools::item_name(saved);
            match removal {
                Removal::Delete => {
                    if item.removed.is_some() {
                        return Err(if agent { bad(format!("{display} is deleted already.")) } else { bad("It's deleted already.") });
                    }
                    saved["removed"] = stamp.clone();
                    saved["sessions"] = json!([]);
                    append_event(saved, json!({"at":now,"by":who,"kind":"deleted"}));
                }
                Removal::Restore => {
                    if item.removed.is_none() {
                        return Err(if agent { bad(format!("{display} isn't deleted.")) } else { bad("It isn't deleted.") });
                    }
                    if agent && item.removed.as_ref().is_some_and(|stamp| stamp.by["user"] == true) {
                        return Err(tools::deleted(item));
                    }
                    let far = told::items_elsewhere(
                        &writer.store, &all, &writer.peers.view(), "all",
                        &super::sessions::Sessions::default(), &[], now,
                    ).map_err(storage_refusal)?;
                    if let Some(source) = item.source() {
                        let twin = all.iter().find(|other| other.id != item.id && other.removed.is_none()
                            && other.source().is_some_and(|other| writer.refs.same_source(source, other)))
                            .map(|other| {
                                let sessions = super::sessions::Sessions::read(&writer.sessions);
                                let title = (!agent).then(|| sessions.known_title(&other.owner)).flatten();
                                let queue = title.map_or_else(|| other.owner.clone(), |title| format!("\"{title}\""));
                                format!("in the queue of {queue}")
                            })
                            .or_else(|| far.items.iter().find(|other| other["id"] != item.id && writer.refs.same_source(source, &other["source"]))
                                .map(|other| format!("on {}", other["computer"]["name"].as_str().unwrap_or_default())));
                        if let Some(where_) = twin {
                            return Err(bad(format!("Another item is {} now, {where_}: one item for each issue, so this one stays deleted.",
                                source["ref"].as_str().unwrap_or_default())));
                        }
                    }
                    append_event(saved, json!({"at":now,"by":who,"kind":"restored"}));
                    saved.as_object_mut().expect("queue item").remove("removed");
                    let status = if status_of(&Value::String(item.status.clone())).is_ok() {
                        item.status.as_str()
                    } else {
                        saved["status"] = "todo".into();
                        append_event(saved, json!({"at":now,"by":{"source":"kuvo","name":"Kuvo Code"},
                            "kind":"moved","from":item.status,"to":"todo"}));
                        "todo"
                    };
                    saved["order"] = json!(place(&all, Some(&item.id), status, false));
                }
            }
            saved["updated"] = stamp;
            if let Some(write) = write {
                write.record(saved)?;
            }
            writer.observe_known(saved, &item.id);
            let response = Item::read(&item.owner, saved).expect("saved queue item");
            let answer = if agent {
                let answer = tools::said(match removal {
                    Removal::Delete => format!("Deleted {display}. Bring it back within 30 days with queue_remove and undo."),
                    Removal::Restore => format!("Brought back {display}."),
                });
                tools::keep_reply(saved, operation, &answer);
                answer
            } else {
                view::mutation(&response, &Assignees::read(&writer.store))
            };
            file.save(&writer.store).map_err(storage_refusal)?;
            if matches!(removal, Removal::Restore) {
                // Its number is live again: mentions of it that were unbound bind.
                compaction.numbered(&all);
            }
            compaction.finish(&writer, now)?;
            Ok(answer)
        })
        .await
        .map_err(internal)?
    }

    async fn admit_async(&self, owner: &str) -> Result<(), Refusal> {
        let writer = self.clone();
        let owner = owner.to_owned();
        tokio::task::spawn_blocking(move || writer.admit(&owner))
            .await
            .map_err(internal)?
    }

    /// Whether a queue can be changed here now. Every queue is on the main, whichever computer its
    /// conversation is on, and a conversation that moves leaves it there (#5340): only a main still
    /// catching up refuses, for a moment.
    fn admit(&self, _owner: &str) -> Result<(), Refusal> {
        if matches!(self.copies.role(), Role::Main { .. })
            && let Some(refusal) = self.copies.refusal()
        {
            return Err(Refusal::new(StatusCode::SERVICE_UNAVAILABLE, refusal));
        }
        Ok(())
    }

    /// A change to an item only an older computer's last summary shows (that computer hasn't sent
    /// its items to the main yet): refused, saying where it is.
    async fn summary_refusal(&self, reference: &str) -> Result<(), Refusal> {
        let (writer, reference) = (self.clone(), reference.to_owned());
        let found = blocking(move || {
            let Some(parsed) = writer.refs.parse(&reference) else {
                return Ok(None);
            };
            let all = writer.store.items()?;
            if writer.refs.find(&all, &parsed).is_some() {
                return Ok(None);
            }
            let view = writer.peers.view();
            let far = told::items_elsewhere(&writer.store, &all, &view, "all", &super::sessions::Sessions::default(), &[], writer.peers.now())?;
            Ok(far.items.into_iter().chain(far.removed).find(|row| writer.refs.names_summary(row, &parsed)))
        })
        .await?;
        let Some(row) = found else {
            return Ok(());
        };
        let computer = row["computer"].clone();
        let there = computer["name"].as_str().unwrap_or("another computer");
        Err(Refusal::json(
            StatusCode::CONFLICT,
            json!({"message":format!("{} is on {there}, which hasn't sent its items to the main computer yet: it can be changed once it has.", tools::item_name(&row)),"computer":computer}),
        ))
    }

    async fn assignees(&self) -> Result<Assignees, Refusal> {
        let store = self.store.clone();
        tokio::task::spawn_blocking(move || Assignees::read(&store)).await.map_err(internal)
    }

    #[track_caller]
    fn lock(&self) -> impl std::future::Future<Output = Result<QueueLock, Refusal>> + Send + 'static {
        let (writer, by) = (self.clone(), std::panic::Location::caller());
        async move {
            tokio::task::spawn_blocking(move || {
                writer.expire_deleted(kuvo_store::now_ms())?;
                lock_queue_by(&writer.store, Duration::from_secs(3), by).map_err(storage_refusal)
            }).await.map_err(internal)?
        }
    }

    /// The queue's writer lock for a round, its failure kept as it was: a busy lock is
    /// `Error::Busy`, which the round logs once per streak (#5580); any other fault stays itself.
    #[track_caller]
    fn round_lock(&self) -> impl std::future::Future<Output = Result<QueueLock, Error>> + Send + 'static {
        lock_for_round(self.store.clone())
    }

    /// Every owner's queue, and every item: as kept in memory (`memory`), each file read only
    /// once it changed.
    fn strict_items(&self, now: i64) -> Result<Items, Refusal> {
        let items = self.store.shared_items().map_err(storage_refusal)?;
        // (Each owner's rows are looked through for an ID in two only where what's kept can't
        // say there's none.)
        if self.store.own_ids_unique() == Some(true) {
            return Ok(items);
        }
        let mut owners = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut repeated = std::collections::HashSet::new();
        for file in storage::owner_files(&self.store.root.join("queues"))
            .map_err(Error::from)
            .map_err(storage_refusal)?
        {
            if let Some(owner) = file
                .file_stem()
                .and_then(|name| name.to_str())
                .filter(|name| owner_id(name))
            {
                let rows = storage::owner_rows(&file, owner).map_err(storage_refusal)?.unwrap_or_default();
                for row in rows.iter().map(|row| &row.value) {
                    if let Some(id) = row["id"].as_str().filter(|id| store::item_id(id))
                        && row["title"].is_string()
                        && !seen.insert(id.to_owned())
                    {
                        repeated.insert(id.to_owned());
                    }
                }
                owners.push(owner.to_owned());
            }
        }
        // A handoff can leave the old row behind if the source write was interrupted.
        // Remove only duplicate rows after all owner files have been validated,
        // keeping the same winner as ordinary reads, before the next mutation.
        if !repeated.is_empty() {
            let winners = items
                .iter()
                .filter(|item| repeated.contains(&item.id))
                .map(|item| (item.id.as_str(), item.owner.as_str()))
                .collect::<std::collections::HashMap<_, _>>();
            let mut repaired = Vec::new();
            for owner in &owners {
                let mut document = self.read_owner(owner, now)?;
                let before = document.items.len();
                let mut kept = std::collections::HashSet::new();
                document.items.retain(|row| {
                    let Some(id) = row["id"].as_str() else {
                        return true;
                    };
                    !row["title"].is_string()
                        || winners.get(id).is_none_or(|winner| {
                            *winner == owner.as_str() && kept.insert(id.to_owned())
                        })
                });
                if document.items.len() != before {
                    repaired.push(document);
                }
            }
            Document::save_all(&self.store, repaired).map_err(storage_refusal)?;
        }
        Ok(items)
    }

    fn read_owner(&self, owner: &str, _now: i64) -> Result<Document, Refusal> {
        let path = self.store.root.join("queues").join(format!("{owner}.json"));
        let before = storage::owner_rows(&path, owner).map_err(storage_refusal)?.unwrap_or_default();
        Ok(Document {
            owner: owner.into(),
            items: rows::Rows::kept(&before),
            before,
        })
    }

    fn receipt(&self, all: &[Arc<Item>], id: &str) -> Result<Option<Value>, Refusal> {
        if let Some(item) = self.refs.find(all, &Reference::Id(id)) {
            storage::seal_item(&self.store.root.join("queues"), &item.owner, &item.id).map_err(storage_refusal)?;
            return Ok(Some(
                item.saved
                    .get("creationReceipt")
                    .cloned()
                    .unwrap_or(Value::Null),
            ));
        }
        for family in [Fence::Deleted, Fence::Departed] {
            if let Some(record) = self.fence(family, id)? {
                files::seal_file(&family.path(&self.store, id)).map_err(Error::from).map_err(storage_refusal)?;
                return Ok(Some(
                    record
                        .get("creationReceipt")
                        .cloned()
                        .unwrap_or(Value::Null),
                ));
            }
        }
        Ok(None)
    }
}

fn earlier(next: &mut Option<i64>, at: i64) {
    *next = Some(next.map_or(at, |before| before.min(at)));
}

async fn wait_exchange(at: Option<i64>) {
    if let Some(at) = at {
        let delay = at.saturating_sub(kuvo_store::now_ms()).max(1) as u64;
        timer_fires::sleep(Timer::WorkQueueExchange, Duration::from_millis(delay)).await;
    } else {
        std::future::pending::<()>().await;
    }
}

/// Only membership, actual standing/capability and move ownership can change
/// which computer should receive the pending queue work.
pub(super) fn queue_routing_changed(before: &View, after: &View, now: i64) -> bool {
    let roster = |view: &View| {
        view.roster.members.iter().map(|member| {
            let caps = [told::FEATURE, super::copies::FEATURE, MOVE_FEATURE].map(|feature| view.advertises(&member.key, feature));
            (member.key, member.address, member.name.clone(), member.kind,
                view.away(&member.key), view.standing(member.key, now),
                view.peer_updates(&member.key, now).0, caps)
        }).collect::<Vec<_>>()
    };
    before.relay_connected != after.relay_connected
        || before.roster.here != after.roster.here
        || before.roster.main != after.roster.main
        || roster(before) != roster(after)
        || !before.same_ownership_routes(after)
}

async fn next_mail(
    incoming: &mut Option<tokio::sync::broadcast::Receiver<Arc<RelayEvent>>>,
) -> Option<Arc<RelayEvent>> {
    while let Some(receiver) = incoming.as_mut() {
        match receiver.recv().await {
            Ok(event) => return Some(event),
            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => return None,
            Err(tokio::sync::broadcast::error::RecvError::Closed) => *incoming = None,
        }
    }
    std::future::pending().await
}

async fn send(relay: &RelayHandle, peer: kuvo_wire::keys::Host, value: Value, now: i64) {
    let mail = Envelope(Fields::from_iter([
        ("workQueue".into(), value),
        ("at".into(), now.into()),
    ]));
    let _ = relay.sender.mail(peer, mail).await;
}

fn highest(items: &[Arc<Item>]) -> u64 {
    items
        .iter()
        .filter_map(|item| item.number)
        .fold(0.0, f64::max) as u64
}

enum Removal {
    Delete,
    Restore,
}

fn position_new(all: &[Arc<Item>], owner: &str, row: &mut Value, top: bool) -> Result<(), Refusal> {
    if all
        .iter()
        .filter(|item| {
            item.owner == owner && item.removed.is_none() && !status::closed(&item.status)
        })
        .count()
        >= 2000
    {
        return Err(bad(
            "Your queue has 2000 open items already: mark some done or remove them first.",
        ));
    }
    let status = row["status"].as_str().expect("new item status");
    row["order"] = json!(place(all, None, status, top));
    Ok(())
}

enum Prepared {
    Replay(Value),
    New {
        item: Value,
        owner: String,
        assignees: Assignees,
        all: Items,
        operation: String,
        digest: String,
        staged: Staged,
        body_changed: bool,
    },
}

struct Document {
    owner: String,
    /// The rows as kept in memory when it was read.
    before: Vec<Arc<storage::Row>>,
    items: rows::Rows,
}

impl Document {
    fn save(self, store: &Store) -> Result<(), Error> {
        Self::save_all(store, [self])
    }

    /// Every one of these queues, or none: an item handed from one to another is never in both.
    fn save_all(store: &Store, documents: impl IntoIterator<Item = Self>) -> Result<(), Error> {
        crate::queue::copies::files::save_own(store, documents.into_iter().map(Self::patch).collect())
    }

    /// What changed in it. (Only a row the change took can differ from the one kept: only those are
    /// compared, checked and written. One that doesn't read as an item is taken out.)
    fn patch(self) -> (String, storage::OwnerPatch) {
        let mut old = std::collections::HashMap::new();
        // (An ID there twice is written again: once, as the first of them, which is the one shown.)
        let mut doubled = HashSet::new();
        for row in &self.before {
            let Some(id) = row.value["id"].as_str() else { continue };
            if old.contains_key(id) {
                doubled.insert(id);
            } else {
                old.insert(id, &row.value);
            }
        }
        let mut ids = HashSet::new();
        let mut put = Vec::new();
        for (row, taken) in self.items.rows() {
            let Some(id) = row["id"].as_str() else { continue };
            if ids.contains(id) {
                continue;
            }
            if doubled.contains(id) || (taken && old.get(id) != Some(&row)) {
                let Some(normalized) = Item::read(&self.owner, row).map(Item::normalized) else { continue };
                if doubled.contains(id) || old.get(id) != Some(&&normalized) {
                    put.push(normalized);
                }
            }
            ids.insert(id);
        }
        let remove = old.keys().filter(|id| !ids.contains(*id)).map(|id| (*id).to_owned()).collect();
        (self.owner, storage::OwnerPatch { put, remove })
    }
}

#[track_caller]
pub(super) fn lock_for_round(store: Store) -> impl std::future::Future<Output = Result<QueueLock, Error>> + Send + 'static {
    let by = std::panic::Location::caller();
    async move {
        tokio::task::spawn_blocking(move || lock_queue_by(&store, Duration::from_secs(3), by)).await.map_err(io::Error::other)?
    }
}

#[track_caller]
fn lock_queue(queue: &Store) -> Result<QueueLock, Error> {
    lock_queue_by(queue, Duration::from_secs(3), std::panic::Location::caller())
}

#[track_caller]
pub(super) fn lock_queue_wait(queue: &Store, wait: Duration) -> Result<QueueLock, Error> {
    lock_queue_by(queue, wait, std::panic::Location::caller())
}

fn lock_queue_by(queue: &Store, wait: Duration, by: &'static std::panic::Location<'static>) -> Result<QueueLock, Error> {
    queue.check_ready()?;
    files::create_private_dirs(&queue.root)?;
    migration::migrate(&queue.root)?;
    // Read what changed outside the lock. Take our turn once, even if
    // another writer won the race: what it changed is read under this hold.
    if !moved_path(queue).try_exists()?
        && !crate::queue::copies::files::transition_pending(queue)?
        && migration::split(&queue.root)?
    {
        let _ = queue.shared_items();
    }
    let lock = QueueLock::take_by(&queue.root, wait, by)
        .map_err(|error| if error.kind() == io::ErrorKind::WouldBlock { Error::Busy } else { error.into() })?;
    // A newer writer may have changed the model while we waited for the lock.
    // Check again before replaying a transition or converting any files.
    migration::current(&queue.root)?;
    crate::queue::copies::files::recover_transition(queue)?;
    migration::upgrade_storage_locked(&queue.root)?;
    // (Not while the queue's exact bytes are the receipt of its move to the main.)
    if !moved_path(queue).try_exists()? && !queue.headers_complete() {
        storage::set_aside_ownerless(&queue.root.join("queues"))?;
    }
    if let Err(error) = migration::clean_status_backup(&queue.root) {
        eprintln!("Work Queue: could not retire its old status backup ({error}); will retry.");
    }
    Ok(lock)
}

fn nonce<'a>(headers: &'a HeaderMap, body: &'a Value) -> Result<&'a str, Refusal> {
    let invalid = || bad("Send a valid operation id.");
    let header = headers
        .get("x-kuvo-operation")
        .map(|value| value.to_str().map_err(|_| invalid()))
        .transpose()?;
    let field = body
        .get("operation")
        .map(|value| value.as_str().ok_or_else(invalid))
        .transpose()?;
    if let (Some(header), Some(field)) = (header, field)
        && header != field
    {
        return Err(invalid());
    }
    header
        .or(field)
        .filter(|id| {
            (1..=80).contains(&id.len())
                && id
                    .bytes()
                    .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, b'_' | b'-'))
        })
        .ok_or_else(invalid)
}

pub(in crate::queue) fn has_deleted_receipt(store: &Store, id: &str) -> Result<bool, Error> {
    Ok(RECEIPT.read(&Fence::Deleted.path(store, id))?.is_some())
}

fn key(value: Value) -> String {
    kuvo_wire::keys::encode(&kuvo_wire::json::digest(&value))
}

fn event(item: &mut Value, now: i64, kind: &str) {
    append_event(item, json!({"at":now,"by":{"user":true},"kind":kind}));
}

/// A note added to an item: its newest 200 are kept.
pub(super) fn append_note(item: &mut Value, note: Value) {
    let mut notes = store::array(item.get("notes")).to_vec();
    notes.push(note);
    let high = notes::identify(
        item["id"].as_str().unwrap_or_default(),
        &mut notes,
        item["noteSequence"].as_u64().unwrap_or(0),
    );
    item["noteSequence"] = high.into();
    notes.drain(..notes.len().saturating_sub(200));
    item["notes"] = notes.into();
}

/// What changed between `before` and `after` among `fields`, as one `edited` event; a property's
/// new value goes with it (`values`), so a history says what it became.
pub(super) fn edited_event(before: &Value, after: &Value, fields: &[&str], now: i64, who: &Value) -> Option<Value> {
    let missing = |row: &Value, field: &str| match row.get(field) {
        None | Some(Value::Null) => Value::Null,
        Some(value) if field == "priority" && value == "normal" => Value::Null,
        Some(Value::Array(list)) if list.is_empty() => Value::Null,
        Some(value) => value.clone(),
    };
    let changed: Vec<_> = fields.iter().copied().filter(|field| missing(before, field) != missing(after, field)).collect();
    if changed.is_empty() {
        return None;
    }
    let mut to = serde_json::Map::new();
    for field in changed.iter().filter(|field| matches!(**field, "priority" | "labels" | "assignee" | "due")) {
        let value = match (*field, missing(after, field)) {
            ("assignee", Value::Null) => Value::Null,
            ("assignee", who) => json!({"kind":who["kind"],"id":who["id"],"name":who["name"]}),
            (_, value) => value,
        };
        to.insert((*field).into(), value);
    }
    let mut event = json!({"at":now,"by":who,"kind":"edited","fields":changed});
    if !to.is_empty() {
        event["values"] = to.into();
    }
    Some(event)
}

pub(super) fn append_event(item: &mut Value, event: Value) {
    // COMPAT(2027-03-11): Older boxes still read this flag during mixed-version operation.
    // Goes when all supported peers, clients and rollback releases use the replacement.
    if event["kind"] == "done" || (event["kind"] == "moved" && event["from"] != event["to"]) {
        if let Some(fields) = item.as_object_mut() {
            fields.remove("reviewedAutomatically");
        }
    }
    let mut events = store::array(item.get("events")).to_vec();
    let last = events.last_mut();
    let reorder = |event: &Value| event["kind"] == "moved" && event["from"] == event["to"];
    if let Some(last) = last
        && let (Some(before), Some(after)) = (last["at"].as_f64(), event["at"].as_f64())
        && after >= before
        && last["by"] == event["by"]
        && ["notes", "handed"].iter().all(|field| {
            !store::array(item.get(*field))
                .iter()
                .any(|entry| entry["at"].as_f64().is_some_and(|at| at >= before))
        })
    {
        if after - before < 10.0 * 60_000.0
            && reorder(last)
            && reorder(&event)
            && last["to"] == event["to"]
        {
            last["at"] = event["at"].clone();
            if event["top"] == true {
                last["top"] = true.into();
            } else if let Some(fields) = last.as_object_mut() {
                fields.remove("top");
            }
        } else if after - before < 2.0 * 60_000.0
            && last["kind"] == "stopped"
            && last.get("session").is_none()
            && event["kind"] == "started"
        {
            events.pop();
        } else {
            events.push(event);
        }
    } else {
        events.push(event);
    }
    events.drain(..events.len().saturating_sub(50));
    item["events"] = events.into();
}

fn place(all: &[Arc<Item>], excluding: Option<&str>, status: &str, top: bool) -> f64 {
    let orders = all
        .iter()
        .filter(|item| {
            item.removed.is_none() && item.status == status && excluding != Some(item.id.as_str())
        })
        .map(|item| item.order);
    if top {
        orders.reduce(f64::min).map_or(0.0, |n| n - 1.0)
    } else {
        orders.reduce(f64::max).map_or(0.0, |n| n + 1.0)
    }
}

fn bad(message: impl Into<String>) -> Refusal {
    Refusal::new(StatusCode::BAD_REQUEST, message)
}

fn reused() -> Refusal {
    Refusal::new(
        StatusCode::CONFLICT,
        "That operation id is in use or its item has moved.",
    )
}

fn text(value: &Value, limit: usize, name: &str) -> Result<String, Refusal> {
    let value = value
        .as_str()
        .ok_or_else(|| bad(format!("{name} should be text.")))?;
    if value.encode_utf16().count() > limit {
        let shown = if limit == 100_000 {
            "100,000".into()
        } else {
            limit.to_string()
        };
        return Err(bad(format!(
            "{name} is over {shown} characters: make it shorter."
        )));
    }
    Ok(value.into())
}

pub(super) fn status_of(value: &Value) -> Result<&'static str, Refusal> {
    let words = value.as_str().unwrap_or_default().trim().to_lowercase();
    let words = words
        .split(|ch: char| ch.is_whitespace() || matches!(ch, '_' | '-'))
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let alias = match words.as_str() {
        "next" | "to do" => "todo",
        "later" => "backlog",
        "cancelled" => "canceled",
        "waiting on you" | "needs user" => "needs-you",
        "review" => "in-review",
        "doing" => "in-progress",
        "blocked" => "waiting",
        _ => "",
    };
    STATUSES
        .iter()
        .find(|status| status.id == alias || status.id.replace('-', " ") == words)
        .map(|status| status.id)
        .ok_or_else(|| {
            let display = value.as_str().unwrap_or_default();
            let list = STATUSES
                .iter()
                .map(|status| status.name)
                .collect::<Vec<_>>()
                .join(", ");
            bad(format!("There's no status {display}: it's one of {list}."))
        })
}

fn priority_of(value: &Value) -> Result<Option<&'static str>, Refusal> {
    if value.is_null() {
        return Ok(None);
    }
    let name = value.as_str().unwrap_or_default().trim().to_lowercase();
    if matches!(name.as_str(), "normal" | "medium" | "none") {
        return Ok(None);
    }
    PRIORITIES
        .iter()
        .find(|priority| priority.id == name)
        .map(|priority| Some(priority.id))
        .ok_or_else(|| {
            bad(format!(
                "There's no priority {}: it's one of Urgent, High, Normal, Low.",
                value.as_str().unwrap_or_default()
            ))
        })
}

fn due_of(value: &Value) -> Result<Option<String>, Refusal> {
    if value.is_null() || value.as_str() == Some("") {
        return Ok(None);
    }
    let valid = value.as_str().map(str::trim).filter(|text| {
        text.len() == 10
            && text
                .parse::<jiff::civil::Date>()
                .is_ok_and(|day| day.to_string() == *text)
    });
    valid
        .map(|text| Some(text.to_owned()))
        .ok_or_else(|| bad("due is a day, like 2026-11-30 (or null for none)."))
}

fn labels_of(value: &Value, labels: &[QueueLabel]) -> Result<Vec<String>, Refusal> {
    if value.is_null() {
        return Ok(Vec::new());
    }
    let mut list = Vec::new();
    for item in value
        .as_array()
        .map_or_else(|| std::slice::from_ref(value), Vec::as_slice)
    {
        let wanted = item.as_str().unwrap_or_default().trim().to_lowercase();
        let label = labels
            .iter()
            .find(|label| label.id == wanted)
            .or_else(|| {
                labels
                    .iter()
                    .find(|label| label.name.to_lowercase() == wanted)
            })
            .ok_or_else(|| {
                bad(format!(
                    "There's no label {}: queue_labels lists them, and makes one.",
                    item.as_str().unwrap_or_default()
                ))
            })?;
        if !list.contains(&label.id) {
            list.push(label.id.clone());
        }
    }
    if list.len() > 10 {
        return Err(bad("An item carries 10 labels at most."));
    }
    Ok(list)
}

fn assignee(body: &Value, assignees: &Assignees) -> Result<Option<Value>, Refusal> {
    let Some(value) = body
        .get("assignee")
        .filter(|assignee| !assignee.is_null() && assignee.as_str() != Some(""))
    else {
        return Ok(None);
    };
    let all = assignees.rows();
    let found = if value.is_object() {
        all.iter()
            .find(|row| row["id"] == value["id"] && row["kind"] == value["kind"])
    } else if let Some(text) = value.as_str() {
        let text = text.trim();
        all.iter().find(|row| row["id"] == text).or_else(|| {
            all.iter().find(|row| {
                row["name"].as_str().is_some_and(|name| {
                    name.to_lowercase() == text.trim_start_matches('@').to_lowercase()
                })
            })
        })
    } else {
        None
    };
    if let Some(row) = found {
        return Ok(Some(json!({"id":row["id"],"kind":row["kind"]})));
    }
    let names = all
        .iter()
        .filter_map(|row| row["name"].as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let requested = value
        .as_str()
        .or_else(|| value["id"].as_str())
        .unwrap_or_default();
    Err(bad(format!(
        "There's no bot or coding agent {requested} here to assign it to. It can be: {names}."
    )))
}

#[cfg(test)]
mod item_storage_scenarios {
    use super::*;

    #[test]
    fn an_edit_keeps_another_writers_replacement_in_the_same_clock_tick() {
        use crate::queue::memory::DIRECTORY_CLOCK;
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        let owner = "usr_you";
        let id = "wqi_00000000000000000000";
        let folder = store.root.join("queues");
        let path = folder.join(format!("{owner}~{}.json", hex::encode(id)));
        let record = |title: &str| serde_json::to_vec(&json!({
            "formatVersion":1,"owner":owner,"items":[{
                "id":id,"number":1,"title":title,"status":"todo","created":{"at":1,"by":{"user":true}}
            }]
        })).unwrap();
        files::write_atomic(&store.root.join("model.json"), br#"{"formatVersion":1,"model":3,"itemFilesReady":true}"#).unwrap();
        files::write_atomic(&folder.join("usr_you.json"), br#"{"formatVersion":2,"owner":"usr_you"}"#).unwrap();
        files::write_atomic(&path, &record("Before")).unwrap();
        // The filesystem reports one directory timestamp for both replacements.
        DIRECTORY_CLOCK.set(Some(999_999_999));
        assert_eq!(store.shared_items().unwrap()[0].title, "Before");
        {
            let _other = store::exclusive(&store.root.join(".lock"), Duration::from_secs(3)).unwrap();
            files::write_atomic(&path, &record("Edited")).unwrap();
        }
        // (Refused if only the save itself finds it, then planned again from what's there.)
        let raise = || {
            let _lock = lock_queue(&store).unwrap();
            let mut row = Value::Object((*store.shared_items().unwrap()[0].saved).clone());
            row["priority"] = "high".into();
            crate::queue::copies::files::save_local_owner(&store, owner, &[], &[row])
        };
        match raise() { Err(Error::Busy) => raise(), saved => saved }.unwrap();
        DIRECTORY_CLOCK.set(None);
        let saved: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!(saved["items"][0]["priority"], "high");
        assert_eq!(saved["items"][0]["title"], "Edited");
    }

    /// Handing an item on puts it in one queue and takes it out of another. An edit of it made
    /// outside by then refuses both: it's never in two queues, and the edit is never lost.
    #[test]
    fn an_item_edited_outside_stays_whole_in_the_queue_it_was_to_leave() {
        // (Its new queue's file is written by the second draft, which takes it out of the old one.)
        for (point, nth) in [("read", 1), ("planned", 1), ("journal", 1), ("drafted", 2)] {
            let home = tempfile::tempdir().unwrap();
            let store = Store::new(home.path());
            files::write_atomic(&store.root.join("model.json"), br#"{"formatVersion":1,"model":3,"itemFilesReady":true}"#).unwrap();
            let (from, to) = ("usr_you", "ses_other");
            let row = |n: usize, title: &str| json!({
                "id":format!("wqi_{n:020}"), "number":n, "title":title, "status":"todo", "created":{"at":1,"by":{"user":true}}
            });
            let _lock = lock_queue(&store).unwrap();
            for (owner, row) in [(from, row(1, "Handed")), (to, row(2, "There already"))] {
                crate::queue::copies::files::save_local_owner(&store, owner, &[], &[row]).unwrap();
            }
            assert_eq!(store.shared_items().unwrap().len(), 2);
            let folder = store.root.join("queues");
            let open = |owner: &str| {
                let before = storage::owner_rows(&folder.join(format!("{owner}.json")), owner).unwrap().unwrap();
                Document { owner: owner.into(), items: rows::Rows::kept(&before), before }
            };
            let (mut source, mut destination) = (open(from), open(to));
            source.items.retain(|row| row["number"] != 1);
            destination.items.push(row(1, "Handed"));
            let file = folder.join(storage::item_name(from, "wqi_00000000000000000001"));
            let edit = move || {
                let text = fs::read_to_string(&file).unwrap();
                fs::write(&file, text.replace("Handed", "Edited outside")).unwrap();
            };
            if point == "read" { edit() } else { storage::kill::once(&store.root, point, nth, edit) }
            let result = Document::save_all(&store, [destination, source]);
            assert!(matches!(result, Err(Error::Busy)), "edited at {point}: {result:?}");
            crate::queue::memory::forget(&store.root);
            let items = store.shared_items().unwrap();
            let mut kept: Vec<_> = items.iter().map(|item| (item.owner.as_str(), item.title.as_str())).collect();
            kept.sort_unstable();
            assert_eq!(kept, [(to, "There already"), (from, "Edited outside")], "edited at {point}");
            assert!(!folder.join(storage::item_name(to, "wqi_00000000000000000001")).exists(), "edited at {point}");
        }
    }

    #[test]
    fn a_warm_queue_does_not_stat_every_item_under_the_next_writer_lock() {
        use crate::queue::memory::STAMPS_HELD;
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        let path = store.root.join("queues/usr_you.json");
        let rows: Vec<_> = (0..100).map(|i| json!({
            "id":format!("wqi_{i:020}"), "number":i+1, "title":format!("Work {i}"),
            "order":i, "status":"todo", "created":{"at":1,"by":{"user":true}}
        })).collect();
        store::write(&path, kuvo_store::format::ObjectFormat::additive("Work Queue owner file"),
            Fields::from_iter([("owner".into(), "usr_you".into()), ("items".into(), rows.into())])).unwrap();
        files::write_atomic(&store.root.join("model.json"), br#"{"formatVersion":1,"model":2}"#).unwrap();
        {
            let _lock = lock_queue(&store).unwrap();
            assert_eq!(store.shared_items().unwrap().len(), 100);
        }
        // Model a warm directory whose last publication is past the clock tick.
        crate::queue::memory::DIRECTORY_CLOCK.set(Some(1));
        let other_home = tempfile::tempdir().unwrap();
        let other = Store::new(other_home.path());
        STAMPS_HELD.set(0);
        for title in ["Edited", "Edited again"] {
            let _lock = lock_queue(&store).unwrap();
            // Retiring an unrelated queue must not invalidate this hold.
            crate::queue::copies::files::remove_copy(&other).unwrap();
            let before = storage::owner_rows(&path, "usr_you").unwrap().unwrap();
            let mut items = rows::Rows::kept(&before);
            items.find_mut(|row| row["id"] == "wqi_00000000000000000000").unwrap()["title"] = title.into();
            Document { owner: "usr_you".into(), items, before }.save(&store).unwrap();
            let all = store.shared_items().unwrap();
            assert_eq!(all.len(), 100);
            assert_eq!(all[0].title, title);
        }
        crate::queue::memory::DIRECTORY_CLOCK.set(None);
        // (The owner's file and the item before each edit and again as it's replaced, and the item after it.)
        assert!(STAMPS_HELD.get() <= 10, "{} file checks for two edits", STAMPS_HELD.get());
    }

    #[test]
    fn a_large_queue_migrates_after_the_keeper_trial_and_only_the_edited_item_is_written() {
        let home = tempfile::tempdir().unwrap();
        let queue = Store::new(home.path());
        let folder = queue.root.join("queues");
        let path = folder.join("usr_you.json");
        let rows: Vec<_> = (0..1200).map(|i| json!({
            "id":format!("wqi_{i:020}"), "number":i+1, "title":format!("Work {i}"),
            "body":"A realistic description. ".repeat(100), "order":i,
            "status":if i % 4 == 0 {"todo"} else if i % 2 == 0 {"canceled"} else {"done"},
            "created":{"at":1,"by":{"user":true}}, "updated":{"at":1,"by":{"user":true}},
            "notes":[{"id":"old-note","body":"History","at":2,"by":{"user":true}}],
            "events":[{"kind":"edited","at":2,"by":{"user":true}}],
            "extension":{"unknown":"preserved"}
        })).collect();
        let legacy = kuvo_store::format::ObjectFormat::additive("Work Queue owner file");
        store::write(&path, legacy, Fields::from_iter([
            ("owner".into(), "usr_you".into()), ("items".into(), rows.clone().into()),
        ])).unwrap();
        files::write_atomic(&queue.root.join("model.json"), br#"{"formatVersion":1,"model":2}"#).unwrap();
        let backup = queue.root.join("before-statuses/queues/usr_you.json");
        files::write_atomic(&backup, b"old status backup").unwrap();
        let trial = home.path().join("run/previous");
        files::write_atomic(&trial, b"keeper trial").unwrap();
        {
            let _lock = lock_queue(&queue).unwrap();
            assert_eq!(legacy.read(&path).unwrap().unwrap().fields["items"], json!(rows));
            assert!(backup.exists());
            // A write made during the trial must still be readable by the predecessor.
            let mut edited = rows.clone();
            edited[0]["title"] = "During trial".into();
            crate::queue::copies::files::save_local_owner(&queue, "usr_you", &rows, &edited).unwrap();
            assert_eq!(legacy.read(&path).unwrap().unwrap().fields["items"], json!(edited));
        }
        let old = legacy.read(&path).unwrap().unwrap().fields["items"].as_array().unwrap().clone();
        files::remove_file_synced(&trial).unwrap();
        let queue = Store::new(home.path());
        let _lock = lock_queue(&queue).unwrap();
        assert!(!queue.root.join("before-statuses").exists());
        assert!(matches!(legacy.read(&path), Err(kuvo_store::format::Error::Unsupported { .. })));
        let read = store::read_owner_fields(&path, "usr_you").unwrap().unwrap();
        assert_eq!(read["items"], json!(old));
        assert_eq!(queue.shared_items().unwrap().len(), 1200);
        let stamps = || storage::owner_files(&folder).unwrap().into_iter()
            .chain(store::queue_files_checked(&folder).unwrap().into_iter().filter(|file| file != &path))
            .map(|file| (file.clone(), files::file_stamp(&file).unwrap().unwrap()))
            .collect::<std::collections::BTreeMap<_, _>>();
        let before = stamps();
        assert_eq!(before.len(), 1201);
        let mut items = old.clone();
        items[0]["title"] = "After migration".into();
        let kept = old.iter().cloned().map(|row| Arc::new(storage::Row::new(row, false))).collect();
        Document { owner: "usr_you".into(), before: kept, items: items.into() }.save(&queue).unwrap();
        let after = stamps();
        let written: Vec<_> = after.iter().filter(|(file, stamp)| before.get(*file) != Some(*stamp)).collect();
        assert_eq!(written.len(), 1, "only the changed item reaches disk");
        let bytes = fs::metadata(written[0].0).unwrap().len();
        assert!(bytes < 5000, "one item's worth of storage, not the 3 MB queue: {bytes}");
        crate::queue::memory::forget(&queue.root);
        let restarted = Store::new(home.path()).shared_items().unwrap();
        assert_eq!(restarted.len(), 1200);
        assert_eq!(restarted[0].title, "After migration");
        assert_eq!(*restarted[1199].saved, old[1199].as_object().unwrap().clone());
    }
}
