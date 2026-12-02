//! Client creation and local deletion/restore through the queue's writer lock.

mod book;
mod edit;
mod fences;
mod hand;
mod importing;
mod main_writes;
pub(in crate::queue) use main_writes::AREA as MAIN_AREA;
mod moving;
pub(in crate::queue) use moving::{FEATURE as MOVE_FEATURE, moved_path};
mod offline;
mod peer_actions;
mod review;
mod session_links;
pub use session_links::StartLink;
mod started;
mod tools;

use kuvo_os::timer_fires::{self, Timer};
use super::{
    copies::{Copies, Role},
    assignees::Assignees,
    attachments::staging::{ClientFiles, Staged},
    forward::{Forward, records::Act},
    labels,
    mentions::Index,
    migration,
    numbers::{Grant, Numbers},
    peer_reads::PeerReads,
    refs::{Reference, References},
    routes::{blocking, internal, local_work_queue_app, storage_refusal, typed, work_queue_client},
    status::{self, PRIORITIES, STATUSES},
    store::{self, Error, Item, QUEUE, Store, limit, owner_id, plain_name, queue_files},
    told, view,
};
use fences::{Compaction, Fence};
use http::{HeaderMap, StatusCode};
use jiff::Timestamp;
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
    locks::OwnedLock,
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

const CLIENT: &str = "Only Kuvo Code on your Mac or iPhone can do this: agents change the Work Queue with their tools.";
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
    all: &'a [Item],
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
    reads: PeerReads,
    forward: Forward,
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
    retell: told::Retell,
    tool_operations: tools::InFlight,
    /// The Work Queue on the main (#5340): its copies, and the writes waiting for it.
    copies: Copies,
    waiting_changed: Arc<tokio::sync::Notify>,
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
    reads: PeerReads,
    owners: ownership::Handle,
    retell: told::Retell,
) -> Runtime {
    let PeerReads {
        store,
        peers,
        refs,
        sessions,
        ..
    } = &reads;
    let root = store.root.clone();
    let copies = Copies::new(store.clone(), setup.clone(), peers.clone(), relay.clone(), move || lock_queue(&root));
    let writer = Writer {
        copies,
        waiting_changed: Default::default(),
        sending_waiting: Default::default(),
        moving: Default::default(),
        main_acts: Default::default(),
        session_computers: Default::default(),
        retell,
        tool_operations: Default::default(),
        revisions: Arc::new(offline::Revisions::new()),
        numbers: Numbers::new(store, setup.clone(), peers.clone()),
        files: Arc::new(ClientFiles::new()),
        forward: Forward::new(store.clone(), owners.clone(), relay.clone()),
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
            kuvo_telemetry::record(kuvo_telemetry::catalog::FeatureUsed {
                feature: Some(kuvo_telemetry::catalog::Feature::WorkQueueAdded),
            });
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
            let client = here.client(&call.request.caller, &call.request.headers, Some(&body));
            let answer = here.change_for_client(name, Removal::Delete, client).await?;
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
            let body: Value = serde_json::from_slice(&call.request.body).unwrap_or(Value::Null);
            if let Some(answer) = here.app_to_main(&call.request, Some(&name)).await? {
                return typed(answer);
            }
            let client = here.client(&call.request.caller, &call.request.headers, Some(&body));
            let answer = here.change_for_client(name, Removal::Restore, client).await?;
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
    pub(super) review: Arc<dyn kuvo_setup::backup::QueueReview>,
    pub(super) archives: Arc<
        tokio::sync::OnceCell<(
            kuvo_services::settings::ArchiveHandle,
            kuvo_server::WeakDispatcher,
        )>,
    >,
    pub(super) session_write_forward: Arc<dyn kuvo_engine::SessionWriteForward>,
    pub(super) archive_forward: Arc<dyn kuvo_services::settings::ArchiveForward>,
    pub(super) library_forward: super::forward::LibraryForward,
    pub(super) library: Arc<tokio::sync::OnceCell<kuvo_services::library::LibraryHandle>>,
    pub(super) marketplace_forward: super::forward::MarketplaceForward,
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
    snapshots: told::Delivery,
    offline: std::collections::HashMap<String, i64>,
    handings: hand::Delivery,
    settled_migration: bool,
    waiting_numbers: bool,
}

impl Writer {
    fn start(self, relay: Option<RelayHandle>) -> Runtime {
        let mut incoming = relay.as_ref().and_then(RelayHandle::subscribe);
        let edits = Arc::new(offline::Routes(self.clone()));
        let review = Arc::new(self.clone());
        let link = session_links::StartLink(self.clone());
        let archives = self.archives.clone();
        let archive_forward = Arc::new(self.forward.clone());
        let session_write_forward = Arc::new(self.forward.clone());
        let marketplace_forward = super::forward::MarketplaceForward(self.forward.clone());
        let marketplace = self.marketplace.clone();
        let library = self.library.clone();
        let library_forward = super::forward::LibraryForward(self.forward.clone());
        let task = tokio::spawn(async move {
            let mut exchange = Exchange::default();
            let mut setup = self.setup.clone();
            let mut peers = self.peers.clone();
            let mut view = peers.view();
            let mut sessions = self.sessions.clone();
            let mut engine = self.engine.states();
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
            // Subscribe before recovery; FileSet re-reads once its native watch is armed.
            let mut next = self.exchange_round(relay.as_ref(), &mut exchange).await;
            let mut watch_lease = exchange.waiting_numbers;
            if watch_lease {
                lease_files.set_files(vec![run.join("setup-relay-lease.json")]);
            }
            loop {
                let changed = tokio::select! {
                    _ = wait_exchange(next) => true,
                    _ = files.changed() => { exchange.snapshots.invalidate(); true }
                    _ = lease_files.changed(), if watch_lease => true,
                    _ = bots_files.changed(), if watch_bots => {
                        exchange.snapshots.invalidate();
                        true
                    }
                    _ = self.retell.changed() => { exchange.snapshots.invalidate(); true }
                    _ = self.waiting_changed.notified() => true,
                    changed = setup.changed() => {
                        if !changed { return; }
                        exchange.snapshots.invalidate();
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
                        if changed { exchange.snapshots.invalidate(); }
                        changed
                    }
                    changed = sessions.changed_beyond_moments() => {
                        if !changed { return; }
                        exchange.snapshots.invalidate();
                        true
                    }
                    changed = engine.changed(), if !exchange.settled_migration => {
                        if changed.is_err() { return; }
                        true
                    }
                    message = next_mail(&mut incoming) => {
                        match (relay.as_ref(), message.as_deref()) {
                            (Some(relay), Some(RelayEvent::Mail { key, envelope, .. }))
                                if envelope.0.get("workQueue").is_some() || envelope.0.get("ask").is_some_and(|ask| ask == "agents") => {
                                let value = Value::Object(envelope.0.clone());
                                if value["workQueue"]["told"].is_object() { exchange.snapshots.invalidate(); }
                                if let Err(error) = self.received(relay, key, &value, &mut exchange).await {
                                    eprintln!("Work Queue mail: {error}");
                                }
                                true
                            }
                            (_, None) => { exchange.snapshots.invalidate(); true }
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
            review,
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
        match self.upkeep(relay, exchange).await {
            Ok(next) => next,
            Err(error) => {
                eprintln!("Work Queue exchange: {error}");
                Some(Timestamp::now().as_millisecond().saturating_add(2_000))
            }
        }
    }

    async fn upkeep(
        &self,
        relay: Option<&RelayHandle>,
        exchange: &mut Exchange,
    ) -> Result<Option<i64>, Error> {
        if let Some(setup) = self.setup.queue_setup()
            && let Some(accepted) = setup.labels
        {
            let revision = (setup.id, accepted.sequence);
            if exchange.label_revision.as_ref() != Some(&revision) {
                let store = self.store.clone();
                tokio::task::spawn_blocking(move || {
                    labels::strip(&store, &accepted.library.removed)
                })
                .await
                .map_err(io::Error::other)??;
                exchange.label_revision = Some(revision);
            }
        }
        let now = Timestamp::now().as_millisecond();
        let mut next = None;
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
        exchange.waiting_numbers = waiting || self.numbers.request_deadline(now).await?.is_some();
        if let Some(at) = self.retry_offline(relay, now, &mut exchange.offline).await? {
            earlier(&mut next, at);
        }
        if let Some(at) = self.send_handings(relay, &mut exchange.handings, now).await? {
            earlier(&mut next, at);
        }
        if self.retell.take() {
            exchange.snapshots.again();
        }
        match self.copies.round().await {
            Ok(Some(at)) => earlier(&mut next, at),
            Ok(None) => {}
            Err(error) => {
                eprintln!("Work Queue copies: {error}");
                earlier(&mut next, now.saturating_add(5_000));
            }
        }
        if let Some(relay) = relay {
            match self.move_round(relay).await {
                Ok(Some(at)) => earlier(&mut next, at),
                Ok(None) => {}
                Err(error) => {
                    eprintln!("Work Queue move to the main: {error}");
                    earlier(&mut next, now.saturating_add(5_000));
                }
            }
        }
        self.send_waiting_soon();
        if fs::read_dir(self.store.root.join("to-main")).is_ok_and(|mut entries| entries.next().is_some()) {
            earlier(&mut next, now.saturating_add(5_000));
        }
        if let Some(relay) = relay {
            let view = self.peers.view();
            let main = self.setup.queue_setup().filter(|setup| !setup.main_here && !setup.merging)
                .and_then(|setup| kuvo_wire::keys::decode_exact(&setup.primary))
                .filter(|key| view.relay_connected && !view.away(key))
                .and_then(|key| view.roster.member(&key).and_then(|member| member.host()));
            if let Some(peer) = main {
                let local_max = self.local_max().await?;
                if let Some((main, ask)) = self.numbers.ask_to_send(local_max, now).await?
                    && kuvo_wire::keys::decode_exact::<32>(&main) == Some(peer.key)
                {
                    send(relay, peer, json!({"ask":ask}), now).await;
                }
                if let Some(at) = self.numbers.request_deadline(now).await? {
                    earlier(&mut next, at);
                }
            }
            if let Some(at) = exchange.snapshots.publish(&self.reads, relay, self.setup.queue_setup(), now).await? {
                earlier(&mut next, at);
            }
        }
        Ok(next)
    }

    async fn received(
        &self,
        relay: &RelayHandle,
        key: &[u8; 32],
        envelope: &Value,
        exchange: &mut Exchange,
    ) -> Result<(), Error> {
        if envelope["ask"] == "agents" && self.peers.view().roster.member(key).is_some() {
            exchange.snapshots.reset(key);
        }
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
        if self.move_received(relay, *key, queue).await? || self.copies.received(*key, queue).await? {
            return Ok(());
        }
        let by = kuvo_wire::keys::encode(key);
        let now = Timestamp::now().as_millisecond();
        self.receive_offline(relay, &peer, &by, queue, now).await?;
        if let Some(hand) = queue.get("evidenceHand").or_else(|| queue.get("hand"))
            && let Some(answer) = self
                .receive_hand(&by, hand.clone(), queue.get("evidenceHand").is_some(), now)
                .await?
        {
            send(relay, peer.clone(), json!({"handed":answer}), now).await;
        }
        if let Some(answer) = queue.get("handed") {
            self.handed_back(*key, answer, &mut exchange.handings, now)
                .await?;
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
                        super::forward::records::Reply { status: 503, value: json!({"message":"The main computer couldn't save that. Try again in a moment."}) }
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
                    super::forward::records::Reply {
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
            && let Some(given) = super::forward::scoped::Given::read(given)
        {
            let id = given.act.id.clone();
            let answer = match self.respond_to_scoped(&by, given, now).await {
                Ok(answer) => answer,
                Err(error) => {
                    eprintln!("Work Queue forwarded action: {error}");
                    Some(super::forward::records::Reply {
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
        if let Some(had) = queue["had"].as_str() {
            exchange.snapshots.acknowledge(key, had);
        }
        if let Some(told) = queue.get("told").filter(|told| told.is_object()) {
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
        if queue["ask"].is_object() && queue.get("to").is_none() && queue.get("for").is_none() {
            let local_max = self.local_max().await?;
            if let Some(block) = self
                .numbers
                .give(by, queue["ask"].clone(), local_max, now)
                .await?
            {
                send(relay, peer, json!({"give":block,"quorumGrant":true}), now).await;
            }
        } else if queue["give"].is_object() && queue.get("for").is_none() {
            let local_max = self.local_max().await?;
            if let Some(grant) = self
                .numbers
                .accept(by, queue["give"].clone(), local_max)
                .await?
            {
                self.number_waiting(Some(grant)).await?;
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
                        && !item.saved.contains_key("handing")
                        && (item.number.is_none() || book::wanted(item).is_some())
                })
            })
        })
        .await
        .map_err(io::Error::other)?
    }

    // Read durable ownership once per possible owner, on the disk worker while
    // the queue lock is held. A move starting afterwards must wait for that lock.
    fn numberable(&self, items: &[Item]) -> HashSet<String> {
        items
            .iter()
            .filter(|item| {
                (item.number.is_none() || book::wanted(item).is_some())
                    && item.source().is_none()
                    && !item.saved.contains_key("handing")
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
            && !item.saved.contains_key("handing")
            && owners.contains(&item.owner)
    }

    async fn number_waiting(&self, received: Option<Grant>) -> Result<(), Error> {
        let root = self.store.root.clone();
        let guard = tokio::task::spawn_blocking(move || {
            migration::migrate(&root)?;
            Ok::<_, Error>(store::exclusive(
                &root.join(".lock"),
                Duration::from_secs(3),
            )?)
        })
        .await
        .map_err(io::Error::other)??;
        let writer = self.clone();
        let (items, numberable, sync_mentions) = tokio::task::spawn_blocking(move || {
            let items = writer.store.items()?;
            let numberable = writer.numberable(&items);
            let sync_mentions = crate::queue::mentions::before_numbering(&items);
            Ok::<_, Error>((items, numberable, sync_mentions))
        })
        .await
        .map_err(io::Error::other)??;
        let mut book = book::Book::new(items);
        let now = Timestamp::now().as_millisecond();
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
        let now = Timestamp::now().as_millisecond();
        let guard = self.lock().await?;
        let writer = self.clone();
        let prepared = tokio::task::spawn_blocking(move || {
            let (all, compaction) = writer.changes(now)?;
            if let Some(receipt) = writer.receipt(&all, &id)? {
                if receipt["operation"].as_str() == Some(&operation) && receipt["digest"].as_str() == Some(&digest) {
                    compaction.finish(&writer, now)?;
                    return Ok(Prepared::Replay(receipt["answer"]["value"].clone()));
                }
                return Err(reused());
            }
            if all.iter().any(|item| item.id == id) {
                return Err(reused());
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
            let document = writer.read_owner(&owner, now)?;
            Ok(Prepared::New { item, document: Box::new(document), assignees, all, operation, digest, staged, compaction: Box::new(compaction), body_changed: body.get("body").is_some() })
        }).await.map_err(internal)??;
        let Prepared::New {
            mut item,
            mut document,
            assignees,
            all,
            operation,
            digest,
            staged,
            compaction,
            body_changed,
        } = prepared
        else {
            let Prepared::Replay(value) = prepared else {
                unreachable!()
            };
            self.retell.again();
            return Ok(value);
        };
        let assigned = self
            .numbers
            .allocate(1, highest(&all), now)
            .await
            .map_err(storage_refusal)?;
        if let Some(number) = assigned.first() {
            item["number"] = (*number).into();
        }
        let writer = self.clone();
        tokio::task::spawn_blocking(move || {
            let _guard = guard;
            let owner = document.owner.clone();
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
            document.items.push(item);
            document.save(&writer.store).map_err(storage_refusal)?;
            published.commit();
            compaction.finish(&writer, now)?;
            writer.retell.again();
            Ok(answer)
        })
        .await
        .map_err(internal)?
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
        let status = body
            .get("status")
            .map(status_of)
            .transpose()?
            .unwrap_or("todo");
        let position = place(all, None, status, body["top"].as_bool() == Some(true));
        let label_book = labels::shown(&self.store, self.setup.queue_setup().as_ref())
            .map_err(storage_refusal)?;
        let labels = body
            .get("labels")
            .map(|given| labels_of(given, &label_book))
            .transpose()?
            .unwrap_or_default();
        let stamp = json!({"at":now,"by":who});
        let mut item = json!({
            "id":id, "owner":owner, "title":title, "body":"", "status":status, "order":position,
            "labels":labels, "notes":[], "files":[], "links":[], "sessions":[],
            "created":stamp, "updated":stamp, "mentionIndex":{"body":[],"notes":[],"targets":[]},
        });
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

    async fn change(&self, name: String, removal: Removal) -> Result<Value, Refusal> {
        self.change_as(name, removal, json!({"user":true}), None)
            .await
            .inspect(|_| self.retell.again())
    }

    async fn change_as(
        &self,
        name: String,
        removal: Removal,
        who: Value,
        operation: Option<String>,
    ) -> Result<Value, Refusal> {
        let guard = self.lock().await?;
        let writer = self.clone();
        tokio::task::spawn_blocking(move || {
            let _guard = guard;
            let now = Timestamp::now().as_millisecond();
            let Some(reference) = writer.refs.parse(&name) else {
                return Err(Refusal::new(StatusCode::NOT_FOUND, "There's no such item."));
            };
            let (all, compaction) = writer.changes(now)?;
            if let Some(answer) = operation.as_deref().and_then(|operation| tools::kept_answer(&all, operation)) {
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
            let mut file = writer.read_owner(&item.owner, now)?;
            let saved = file
                .items
                .iter_mut()
                .find(|saved| saved["id"] == item.id)
                .ok_or_else(|| Refusal::new(StatusCode::NOT_FOUND, "There's no item like that."))?;
            let stamp = json!({"at":now,"by":who});
            let agent = who["user"] != true;
            let display = tools::item_name(saved);
            match removal {
                Removal::Delete => {
                    if item.removed.is_some() {
                        return Err(if agent { bad(format!("{display} is deleted already.")) } else { bad("It's deleted already.") });
                    }
                    if let Some(handing) = saved.get("handing").filter(|entry| entry.is_object()) {
                        let here = writer.peers.view().roster.here.map(|key| kuvo_wire::keys::encode(&key));
                        if here.as_deref().is_some_and(|key| handing["key"].as_str() == Some(key)) {
                            return Err(bad("Wait for the local handoff to finish before deleting the item."));
                        }
                        if handing["released"].as_str().is_some_and(|proof| !proof.is_empty()) {
                            return Err(bad("That item’s new owner already accepted the handoff."));
                        }
                        let to = handing["name"].as_str().filter(|name| !name.is_empty())
                            .or_else(|| handing["to"].as_str()).unwrap_or_default();
                        let note = json!({"at":now,"by":who,
                            "text":format!("Its hand-off to {to} on another computer was called off.")});
                        let mut notes = store::array(saved.get("notes")).to_vec();
                        notes.push(note);
                        saved["notes"] = notes.into();
                    }
                    saved["removed"] = stamp.clone();
                    saved["sessions"] = json!([]);
                    saved.as_object_mut().expect("queue item").remove("handing");
                    append_event(saved, json!({"at":now,"by":who,"kind":"deleted"}));
                }
                Removal::Restore => {
                    if item.removed.is_none() {
                        return Err(if agent { bad(format!("{display} isn't deleted.")) } else { bad("It isn't deleted.") });
                    }
                    if agent && item.removed.as_ref().is_some_and(|stamp| stamp.by["user"] == true) {
                        return Err(tools::deleted(item));
                    }
                    if agent {
                        edit::refuse_handing(item)?;
                    }
                    let far = told::items_elsewhere(
                        &writer.store, &all, &writer.peers.view(), "all",
                        &super::sessions::Sessions::default(), &[], now,
                    ).map_err(storage_refusal)?;
                    if let Some(other) = far.items.iter().find(|other| other["id"] == item.id) {
                        let computer = other["computer"]["name"].as_str().unwrap_or_default();
                        return Err(bad(format!("{display} is on {computer} now (it got there before its hand-off was called off): change it there.")));
                    }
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

    fn session_scope(&self, owner: &str) -> Result<ownership::Scope, Refusal> {
        self.owners
            .scope(owner, None)
            .map_err(|_| bad("This queue is held while its owner changes."))
    }

    fn admit(&self, owner: &str) -> Result<(), Refusal> {
        // The main keeps every queue, whichever computer its conversation is on (#5340): only a
        // queue held while its owner changes waits.
        let main = matches!(self.copies.role(), Role::Main { .. });
        if main && let Some(refusal) = self.copies.refusal() {
            return Err(Refusal::new(StatusCode::SERVICE_UNAVAILABLE, refusal));
        }
        if owner.starts_with("ses_") {
            let scope = self.session_scope(owner)?;
            if let Some(other) = scope.owner.filter(|owner| !owner.local && !main) {
                return Err(bad(format!(
                    "Open this queue on {} to change it.",
                    other.name
                )));
            }
            if scope.held {
                return Err(bad("This queue is held while its owner changes."));
            }
        } else if owner.starts_with("grp_") {
            // The group admission/seat route is integrated in row 5.3.
            let view = self.peers.view();
            if let Some(other) = view
                .owner_of(RecordScope::Group, owner, self.peers.now())
                .filter(|owner| !owner.local && !main)
            {
                return Err(bad(format!(
                    "Open this queue on {} to change it.",
                    other.name
                )));
            }
            if !self
                .store
                .move_fences()
                .map_err(storage_refusal)?
                .permits(owner, |_| true)
            {
                return Err(bad("This queue is held while its owner changes."));
            }
        }
        Ok(())
    }

    async fn lock(&self) -> Result<OwnedLock, Refusal> {
        let root = self.store.root.clone();
        blocking(move || lock_queue(&root)).await
    }

    fn lock_here(&self) -> Result<OwnedLock, Refusal> {
        lock_queue(&self.store.root).map_err(storage_refusal)
    }

    fn strict_items(&self, now: i64) -> Result<(Vec<String>, Vec<Item>), Refusal> {
        let mut owners = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut repeated = std::collections::HashSet::new();
        for file in queue_files(&self.store.root.join("queues")) {
            if let Some(owner) = file
                .file_stem()
                .and_then(|name| name.to_str())
                .filter(|name| owner_id(name))
            {
                let document = self.read_owner(owner, now)?;
                for row in &document.items {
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
        let items = self.store.items().map_err(storage_refusal)?;
        // A handoff can leave the old row behind if the source write was interrupted.
        // Remove only duplicate rows after all owner files have been validated,
        // keeping the same winner as ordinary reads, before the next mutation.
        if !repeated.is_empty() {
            let winners = items
                .iter()
                .filter(|item| repeated.contains(&item.id))
                .map(|item| (item.id.as_str(), item.owner.as_str()))
                .collect::<std::collections::HashMap<_, _>>();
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
                    if document.items.is_empty() {
                        files::remove_file_synced(&document.path)
                            .map_err(Error::from)
                            .map_err(storage_refusal)?;
                    } else {
                        document.save(&self.store).map_err(storage_refusal)?;
                    }
                }
            }
        }
        Ok((owners, items))
    }

    fn read_owner(&self, owner: &str, now: i64) -> Result<Document, Refusal> {
        let path = self.store.root.join("queues").join(format!("{owner}.json"));
        match QUEUE.read(&path) {
            Ok(None) => Ok(Document {
                owner: owner.into(),
                path,
                items: Vec::new(),
            }),
            Ok(Some(record)) => {
                if let Some(items) = record.fields.get("items").and_then(Value::as_array) {
                    return Ok(Document {
                        owner: owner.into(),
                        path,
                        items: items.clone(),
                    });
                }
                Err(aside(&path, owner, now))
            }
            Err(kuvo_store::format::Error::Unreadable { source, .. }) => {
                if source.downcast_ref::<io::Error>().is_some() {
                    Err(bad(format!(
                        "{owner}'s Work Queue file can't be read just now, so nothing was changed: try again."
                    )))
                } else {
                    Err(aside(&path, owner, now))
                }
            }
            Err(error) => Err(storage_refusal(error.into())),
        }
    }

    fn receipt(&self, all: &[Item], id: &str) -> Result<Option<Value>, Refusal> {
        if let Some(item) = self.refs.find(all, &Reference::Id(id)) {
            return Ok(Some(
                item.saved
                    .get("creationReceipt")
                    .cloned()
                    .unwrap_or(Value::Null),
            ));
        }
        for family in [Fence::Deleted, Fence::Departed] {
            if let Some(record) = self.fence(family, id)? {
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
        let delay = at.saturating_sub(Timestamp::now().as_millisecond()).max(1) as u64;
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
            let caps = [
                told::FEATURE, "data.offline-edits", "data.queued-device-authority",
                hand::MOVE_FEATURE, "data.forward-evidence", super::copies::FEATURE, MOVE_FEATURE,
            ].map(|feature| view.advertises(&member.key, feature));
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

fn highest(items: &[Item]) -> u64 {
    items
        .iter()
        .filter_map(|item| item.number)
        .fold(0.0, f64::max) as u64
}

enum Removal {
    Delete,
    Restore,
}

enum Prepared {
    Replay(Value),
    New {
        item: Value,
        document: Box<Document>,
        assignees: Assignees,
        all: Vec<Item>,
        operation: String,
        digest: String,
        staged: Staged,
        compaction: Box<Compaction>,
        body_changed: bool,
    },
}

struct Document {
    owner: String,
    path: PathBuf,
    items: Vec<Value>,
}

impl Document {
    fn save(self, store: &Store) -> Result<(), Error> {
        let items = self
            .items
            .iter()
            .filter_map(|row| Item::read(&self.owner, row))
            .map(Item::normalized)
            .collect::<Vec<_>>();
        let record = QUEUE.encode(Fields::from_iter([
            ("owner".into(), self.owner.into()),
            ("items".into(), items.into()),
        ]));
        let bytes = serde_json::to_vec(&record).map_err(io::Error::other)?;
        let run = store.root.parent().expect("Work Queue under run");
        files::write_atomic_through(&self.path, &bytes, run).map_err(Into::into)
    }
}

fn lock_queue(root: &Path) -> Result<OwnedLock, Error> {
    files::create_private_dirs(root)?;
    migration::migrate(root)?;
    Ok(store::exclusive(
        &root.join(".lock"),
        Duration::from_secs(3),
    )?)
}

fn aside(path: &Path, owner: &str, now: i64) -> Refusal {
    let folder = path.parent().expect("queue folder").join("aside");
    let aside = folder.join(format!("{owner}-{now}.json"));
    let kept = files::create_private_dirs(&folder).and_then(|()| fs::rename(path, &aside));
    if kept.is_ok() {
        bad(format!(
            "{owner}'s Work Queue file can't be read, so nothing was changed. It's kept at {} for you to look at; try again to carry on with an empty queue for {owner}.",
            aside.display()
        ))
    } else {
        bad(format!(
            "{owner}'s Work Queue file can't be read, so nothing was changed, and it couldn't be moved aside: look at {}.",
            path.display()
        ))
    }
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

fn place(all: &[Item], excluding: Option<&str>, status: &str, top: bool) -> f64 {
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
                    name.to_lowercase() == text.trim_start_matches('&').to_lowercase()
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
