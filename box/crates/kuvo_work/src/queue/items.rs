//! Client creation and local deletion/restore through the queue's writer lock.

mod book;
mod edit;
mod fences;
pub(super) use fences::remove_deleted;
mod importing;
mod main_writes;
pub(super) mod notes;
pub(in crate::queue) use main_writes::AREA as MAIN_AREA;
pub(in crate::queue) mod moving;
pub(in crate::queue) use moving::FEATURE as MOVE_FEATURE;
pub(super) mod offline;
mod peer_actions;
mod replace;
#[cfg(test)]
pub(super) mod served;
pub(super) mod session_links;
pub use session_links::StartLink;
mod tools;
#[cfg(test)]
mod written_tests;

use kuvo_os::timer_fires::{self, Timer};
use super::{
    copies::{Copies, Role},
    assignees::Assignees,
    attachments::staging::{ClientFiles, Staged},
    acts::{Acts, records::{Act, MainActs}},
    labels,
    mentions::Index,
    numbers::{Grant, Held, Numbers},
    reads::Reads,
    refs::{Reference, References},
    retries::Retries,
    routes::{blocking, internal, local_work_queue_app, storage_refusal, typed, work_queue_client},
    saved::ADDED,
    status::{self, PRIORITIES, STATUSES},
    store::{self, Error, Item, Items, QueueLock, Store, limit, owner_id, plain_name},
    told, view,
};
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
    age, files,
    format::Fields,
    work_queue::{Fence, Receipt, state},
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
    /// Writes from other computers being made here and recent busy answers.
    main_acts: Arc<std::sync::Mutex<MainActs>>,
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
    let copies = Copies::new(store.clone(), setup.clone(), peers.clone(), relay.clone(), move |by| lock_queue_by(&locked_store, true, by));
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
            here.confirm(call.extension::<tools::Once>()).await;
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
            let answer = here.change(name, Removal::Delete, call.extension::<tools::Once>().cloned()).await?;
            here.confirm(call.extension::<tools::Once>()).await;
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
            let answer = here.change(name, Removal::Restore, call.extension::<tools::Once>().cloned()).await?;
            here.confirm(call.extension::<tools::Once>()).await;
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
    bringing: tokio::task::JoinHandle<()>,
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
        self.bringing.abort();
    }
}

/// How often it lets go of what's past keeping.
const DAY: i64 = 86_400_000;

#[derive(Default)]
struct Exchange {
    label_revision: Option<(String, u64)>,
    returned_computers: std::collections::BTreeMap<String, String>,
    offline: std::collections::HashMap<String, i64>,
    /// When it last let go of what old tool calls answered.
    answers_let_go: i64,
    waiting_numbers: bool,
    /// What's kept from before the queue lived on the main, settled in this role.
    settled_before: Option<Role>,
    /// The setup and how many items were deleted for good as their attachments were last taken away.
    attachments_of: Option<(Option<String>, u64)>,
    /// The rounds that find the queue busy, each logged once per streak (#5580).
    retries: Rounds,
}

struct Rounds {
    exchange: Retries,
    copies: Retries,
    moving: Retries,
    attachments: Retries,
}

impl Default for Rounds {
    fn default() -> Self {
        Self {
            exchange: Retries::new("Work Queue exchange"),
            copies: Retries::new("Work Queue copies"),
            moving: Retries::new("Work Queue move to the main"),
            attachments: Retries::new("Attachments of deleted Work Queue items"),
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
        let bringing = tokio::spawn(self.reads.bringing.clone().run());
        let task = tokio::spawn(async move {
            let mut exchange = Exchange::default();
            let mut setup = self.setup.clone();
            let mut peers = self.peers.clone();
            let mut view = peers.view();
            let mut written = store::writes();
            let run = self.store.root.parent().expect("Work Queue under run");
            let mut lease_files = kuvo_os::watch::FileSet::new(kuvo_os::watch::WatchHub::default());
            let mut bots_files = kuvo_os::watch::FileSet::new(kuvo_os::watch::WatchHub::default());
            let bots_root = run.parent().expect("run under home").join("bots");
            let mut watch_bots = !view.roster.members.is_empty();
            if watch_bots {
                bots_files.set_child_files(bots_root.clone(), ["bot.json", "session"]);
            }
            // This actor also answers forwarded conversation, Library and Marketplace
            // actions. A Work Queue that's still opening or can't be read must not stop those
            // services; what's about the queue itself is taken in once it has opened.
            self.store.wait_serving().await;
            let mut held = std::collections::VecDeque::new();
            loop {
                let message = tokio::select! {
                    biased;
                    _ = self.store.wait_ready() => break,
                    message = next_mail(&mut incoming) => message,
                };
                let Some(message) = message else { continue };
                let Some((relay, key, value)) = queue_mail(relay.as_ref(), &message) else { continue };
                if beside_the_queue(&value) {
                    if let Err(error) = self.received(relay, key, &value).await {
                        eprintln!("Work Queue mail: {error}");
                    }
                } else {
                    // (As many as the relay's own line keeps, the latest.)
                    if held.len() == HELD_MAIL { held.pop_front(); }
                    held.push_back(message);
                }
            }
            for message in held {
                if let Some((relay, key, value)) = queue_mail(relay.as_ref(), &message)
                    && let Err(error) = self.received(relay, key, &value).await
                {
                    eprintln!("Work Queue mail: {error}");
                }
            }
            let mut next = self.exchange_round(relay.as_ref(), &mut exchange).await;
            let mut watch_lease = exchange.waiting_numbers;
            if watch_lease {
                lease_files.set_files(vec![run.join("setup-relay-lease.json")]);
            }
            loop {
                let changed = tokio::select! {
                    _ = wait_exchange(next) => true,
                    _ = written.changed() => true,
                    _ = lease_files.changed(), if watch_lease => true,
                    _ = bots_files.changed(), if watch_bots => true,
                    _ = self.waiting_changed.notified() => true,
                    changed = setup.changed() => {
                        if !changed { return; }
                        true
                    }
                    // Ownership changes can reroute pending work. Conversation
                    // titles and activity are followed by the queue views alone.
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
                    message = next_mail(&mut incoming) => {
                        match message.as_deref().map(|message| queue_mail(relay.as_ref(), message)) {
                            Some(Some((relay, key, value))) => {
                                if let Err(error) = self.received(relay, key, &value).await {
                                    eprintln!("Work Queue mail: {error}");
                                }
                                true
                            }
                            Some(None) => false,
                            None => true,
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
            bringing,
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
        timer_fires::fired(Timer::WorkQueueRound);
        let result = self.upkeep(relay, exchange).await;
        let now = kuvo_store::now_ms();
        match result {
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
        if let Some(setup) = self.setup.queue_setup()
            && let Some(accepted) = setup.labels
        {
            let revision = (setup.id, accepted.sequence);
            if exchange.label_revision.as_ref() != Some(&revision) {
                let writer = self.clone();
                let _removing = self.store.removing_labels().await;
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
                let mapping = returned.clone();
                self.round_in_turn(move |writer| {
                    let mut rows = crate::queue::copies::files::own_rows_where(&writer.store, |item| {
                        store::array(item.saved.get("sessions")).iter()
                            .any(|link| link["computer"].as_str().is_some_and(|key| mapping.contains_key(key)))
                    })?;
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
                    writer.store.save_items(super::saved::Place::Own, rows, Vec::new())
                }).await?;
                exchange.returned_computers = returned;
            }
        } else {
            exchange.returned_computers.clear();
        }
        let now = kuvo_store::now_ms();
        let mut next = None;
        let grants = self.numbers.answer_own(self.held().await?, now).await?;
        let waiting = self.waiting().await?;
        if grants.is_some() || waiting {
            self.number_waiting(grants).await?;
        }
        exchange.waiting_numbers = waiting;
        if let Some(at) = self.retry_offline(now, &mut exchange.offline).await? {
            earlier(&mut next, at);
        }
        if now.saturating_sub(exchange.answers_let_go) >= DAY {
            let store = self.store.clone();
            tokio::task::spawn_blocking(move || {
                store.forget_answers_before(now - age::KEPT)?;
                // (Kept until `age::ends`: from then on a change asked for again is refused.)
                store.forget_made_before(now - (age::ends(now) - now))
            }).await.map_err(io::Error::other)??;
            exchange.answers_let_go = now;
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
        // (An item can be deleted for good on another computer, or before a power cut here.)
        let (store, setup, before) = (self.store.clone(), self.copies_setup(), exchange.attachments_of.clone());
        let taken = tokio::task::spawn_blocking(move || {
            let of = (setup, store.deletions()?);
            if before.as_ref() != Some(&of) {
                crate::queue::attachments::forget_deleted(&store, of.0.as_deref())?;
            }
            Ok::<_, Error>(of)
        }).await.map_err(io::Error::other)?;
        match taken {
            Ok(of) => {
                Retries::log(exchange.retries.attachments.succeeded(now));
                exchange.attachments_of = Some(of);
            }
            Err(error) => {
                Retries::log(exchange.retries.attachments.failed(&error, now));
                earlier(&mut next, now.saturating_add(60_000));
            }
        }
        self.send_waiting_soon();
        if !self.store.view()?.waiting().is_empty() {
            earlier(&mut next, now.saturating_add(5_000));
        }
        Ok(next)
    }

    /// Waits until another computer holds a change made here. One that another computer asked for is
    /// held by that one, with its answer (`Copies::reply`).
    async fn confirm(&self, once: Option<&tools::Once>) {
        if !matches!(once, Some(tools::Once::Sent(_))) {
            self.copies.confirm().await;
        }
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
                Ok(store.fields(state::HANDED).is_ok_and(|seen| seen.contains_key(&given)))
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
            && let Some(act) = Act::from_mail(envelope)
        {
            let changes = !matches!(act.method, super::acts::records::Method::Get);
            if act.area.as_deref() == Some(MAIN_AREA) {
                // (Made off the exchange, which goes on meanwhile. A resend while it's being made is left
                // unanswered: the sender waits for the first's answer.)
                let Some((call, refused)) = self.main_acts.lock().unwrap_or_else(|error| error.into_inner()).begin(&by, &act, now) else {
                    return Ok(());
                };
                let (writer, peer, by) = (self.clone(), peer.clone(), by.clone());
                let answering = self.copies.answering(*key);
                tokio::spawn(async move {
                    let id = act.id.clone();
                    let answer = match refused {
                        Some(answer) => answer,
                        None => writer.respond_to_act(&by, act, now, None).await.unwrap_or_else(|error| {
                            eprintln!("Work Queue write from another computer: {error}");
                            super::acts::records::Reply { status: 503, value: json!({"message":"The main computer couldn't save that. Try again in a moment."}) }
                        }),
                    };
                    let refusal = (answer.status == 503).then(|| answer.clone());
                    let view = writer.peers.view();
                    let answered = kuvo_peers::Answered { status: answer.status, value: answer.value, changes, here: &view.roster.name };
                    writer.copies.reply(answering, peer, &id, answered).await;
                    let mut acts = writer.main_acts.lock().unwrap_or_else(|error| error.into_inner());
                    acts.finish(call, refusal);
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
            self.answer(relay, peer.clone(), &id, changes, answer, now).await;
        }
        if let Some(given) = queue.get("scopedAct")
            && self.forward.admits(*key)
            && let Some(given) = super::acts::scoped::Given::read(given)
        {
            let id = given.act.id.clone();
            let changes = !matches!(given.act.method, super::acts::records::Method::Get);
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
            if let Some(answer) = answer {
                self.answer(relay, peer.clone(), &id, changes, answer, now).await;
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

    /// Answers another computer's operation `id`.
    async fn answer(&self, relay: &RelayHandle, to: kuvo_wire::keys::Host, id: &str, changes: bool, answer: super::acts::records::Reply, now: i64) {
        let view = self.peers.view();
        let answered = kuvo_peers::Answered { status: answer.status, value: answer.value, changes, here: &view.roster.name };
        for mail in kuvo_peers::answer_mails(answered, now, |status, value| json!({"acted":{"id":id,"status":status,"value":value}})) {
            let _ = relay.sender.mail(to.clone(), mail).await;
        }
    }

    /// Sends the writes waiting for the main, off the exchange (each waits for the main's answer).
    fn send_waiting_soon(&self) {
        use std::sync::atomic::Ordering;
        if self.store.view().is_ok_and(|view| view.waiting().is_empty()) || self.sending_waiting.swap(true, Ordering::AcqRel) {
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

    async fn held(&self) -> Result<Held, Error> {
        let store = self.store.clone();
        tokio::task::spawn_blocking(move || store.shared_items().map(|items| Held::by(&items)))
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
                        && Self::may_number(item, &numberable)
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
                    && Self::needs_number(item)
            })
            .map(|item| item.owner.as_str())
            .collect::<HashSet<_>>()
            .into_iter()
            .filter(|owner| self.admit(owner).is_ok())
            .map(str::to_owned)
            .collect()
    }

    // An issue added as such uses its outside number alone. A queue item linked to an
    // issue later keeps a queue number too, including when its first one had to change.
    fn needs_number(item: &Item) -> bool {
        item.source().is_none() || book::flag(item, "renumber")
    }

    fn may_number(item: &Item, owners: &HashSet<String>) -> bool {
        Self::needs_number(item) && owners.contains(&item.owner)
    }

    async fn number_waiting(&self, received: Option<Grant>) -> Result<(), Error> {
        let mut numbers = self.numbers.turn().await?;
        self.round_in_turn(move |writer| {
            let items = writer.store.shared_items()?;
            let numberable = writer.numberable(&items);
            let sync_mentions = crate::queue::mentions::before_numbering(&items);
            let mut book = book::Book::new(&items);
            let now = kuvo_store::now_ms();
            writer.store.change(|| {
                let grant = match received {
                    Some(answer) => Some(answer),
                    None => {
                        let asked = numbers.asking_claims()?;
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
                        let claims = claims.into_iter().map(|(number, _)| number).collect();
                        numbers.claim(claims, restores, &Held::by(&book.items), now)?
                    }
                };
                let (waiting, used) = book.settle(grant, |item| Self::may_number(item, &numberable), now);
                let assigned = numbers.allocate_with_used(waiting.len(), used, &Held::by(&book.items), now)?;
                for (index, number) in waiting.into_iter().zip(assigned) {
                    book::assign(book.mark(index), number);
                }
                if let Some(before) = sync_mentions {
                    book.sync_mentions(writer, &before);
                }
                book.save(writer, None, None, &Value::Null).map_err(|error| {
                    io::Error::other(format!(
                        "Cannot persist Work Queue numbers (status {}).",
                        error.reply().status
                    ))
                })?;
                Ok(())
            })
        })
        .await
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
        let id = format!("wqi_{}", &key(json!([scope, nonce]))[..20]);
        let selected: Fields = CREATION_FIELDS
            .into_iter()
            .filter_map(|name| body.get(name).map(|value| (name.into(), value.clone())))
            .collect();
        let digest = key(Value::Object(selected));
        let now = kuvo_store::now_ms();
        let writer = self.clone();
        let prepared = tokio::task::spawn_blocking(move || {
            let all = writer.own_items()?;
            if let Some(answer) = writer.created(&all, &id, &digest)? {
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
            Ok::<_, Refusal>(Prepared::New { item, owner, assignees, all, digest, staged, body_changed: body.get("body").is_some() })
        }).await.map_err(internal)??;
        let Prepared::New { mut item, owner, assignees, all: before, digest, staged, body_changed } = prepared
        else {
            let Prepared::Replay(value) = prepared else { unreachable!() };
            return Ok(value);
        };
        let held = Held::by(&before);
        let answer = self.add_in_turn(role, held, now, move |writer, number| {
            let (all, mut compaction) = writer.changes()?;
            let id = item["id"].as_str().expect("new item id").to_owned();
            if let Some(answer) = writer.created(&all, &id, &digest)? {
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
            let answer = writer.shown(&reader, &assignees);
            published.commit();
            let mut changes = replace::Changes::default();
            changes.put(&owner, item);
            let receipt = Receipt { digest, answer: Some(answer.clone()), at: Some(now) };
            writer.store.change(|| {
                writer.store.put_receipt(ADDED, &id, receipt).map_err(storage_refusal)?;
                writer.save(changes, compaction)
            })?;
            Ok(answer)
        })
        .await?;
        kuvo_telemetry::record(kuvo_telemetry::catalog::FeatureUsed {
            feature: Some(kuvo_telemetry::catalog::Feature::WorkQueueAdded),
        });
        Ok(answer)
    }

    /// What a change of the app's answers with: the item as it shows.
    fn shown(&self, item: &Item, people: &Assignees) -> Value {
        view::mutation(&self.store.as_shown(item, None), people)
    }

    /// What adding an item the app names by its request answered. None: it's to be added. (Where the
    /// receipt is gone, or on another computer, the item itself says it was.)
    fn created(&self, all: &[Arc<Item>], id: &str, digest: &str) -> Result<Option<Value>, Refusal> {
        if let Some(receipt) = self.store.receipt(ADDED, id).map_err(storage_refusal)? {
            return if receipt.digest == digest { Ok(receipt.answer) } else { Err(reused()) };
        }
        if let Some(item) = all.iter().find(|item| item.id == id) {
            return Ok(Some(self.shown(item, &Assignees::read(&self.store))));
        }
        for family in [Fence::Deleted, Fence::Departed] {
            if self.store.fence(family, id).map_err(storage_refusal)?.is_some() {
                return Err(reused());
            }
        }
        Ok(None)
    }

    /// This computer's own items, as last saved.
    fn own_items(&self) -> Result<Items, Refusal> {
        self.store.shared_items().map_err(storage_refusal)
    }

    /// Adds an item in the queue's turn, with a number for it. The ledger has its own lock and can
    /// wait for a lease, so the number comes first, and `add` rechecks the receipt, space and order.
    #[track_caller]
    fn add_in_turn<T: Send + 'static>(
        &self,
        role: Role,
        held: Held,
        now: i64,
        add: impl FnOnce(&Self, Option<u64>) -> Result<T, Refusal> + Send + 'static,
    ) -> impl std::future::Future<Output = Result<T, Refusal>> + Send {
        let by = std::panic::Location::caller();
        async move {
            if self.copies.role() != role { return Err(storage_refusal(Error::Busy)); }
            let number = self.numbers.allocate(1, held, now).await.map_err(storage_refusal)?.first().copied();
            self.in_turn_by(by, move |writer| {
                if writer.copies.role() != role { return Err(storage_refusal(Error::Busy)); }
                add(writer, number)
            }).await
        }
    }

    /// Saves a change, and binds the mentions of a number it gives with it.
    fn save(&self, changes: replace::Changes, compaction: fences::Compaction) -> Result<(), Refusal> {
        self.store.change(|| {
            changes.save(&self.store).map_err(storage_refusal)?;
            compaction.finish(self)
        })
    }

    /// One item, new or changed, in its queue.
    fn save_row(&self, owner: &str, row: Value) -> Result<(), Refusal> {
        let mut changes = replace::Changes::default();
        changes.put(owner, row);
        changes.save(&self.store).map_err(storage_refusal)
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

    async fn change(&self, name: String, removal: Removal, once: Option<tools::Once>) -> Result<Value, Refusal> {
        self.change_as(name, removal, json!({"user":true}), once)
            .await
    }

    async fn change_as(
        &self,
        name: String,
        removal: Removal,
        who: Value,
        once: Option<tools::Once>,
    ) -> Result<Value, Refusal> {
        self.in_turn(move |writer| {
            let now = kuvo_store::now_ms();
            let Some(reference) = writer.refs.parse(&name) else {
                return Err(Refusal::new(StatusCode::NOT_FOUND, "There's no such item."));
            };
            let (all, mut compaction) = writer.changes()?;
            let agent = who["user"] != true;
            let answered = tools::answered(&writer.store, once.as_ref())?;
            if let Some(answer) = answered.clone().filter(|_| agent) {
                return Ok(answer);
            }
            let Some(item) = writer.refs.find(&all, &reference) else {
                return Err(Refusal::new(
                    StatusCode::NOT_FOUND,
                    "There's no item like that.",
                ));
            };
            writer.admit(&item.owner)?;
            if answered.is_some() {
                return Ok(writer.shown(item, &Assignees::read(&writer.store)));
            }
            let mut changes = replace::Changes::default();
            let saved = changes.row(item);
            let stamp = json!({"at":now,"by":who});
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
                        append_event(saved, json!({"at":now,"by":{"source":"kuvo","name":"Kuvo"},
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
                tools::said(match removal {
                    Removal::Delete => format!("Deleted {display}. Bring it back within 30 days with queue_remove and undo."),
                    Removal::Restore => format!("Brought back {display}."),
                })
            } else {
                writer.shown(&response, &Assignees::read(&writer.store))
            };
            changes.made(once.as_ref(), &item.id, Some(&answer).filter(|_| agent));
            if matches!(removal, Removal::Restore) {
                // Its number is live again: mentions of it that were unbound bind.
                compaction.numbered(&all);
            }
            writer.save(changes, compaction)?;
            Ok(answer)
        })
        .await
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

    /// Does `work` in the queue's turn, all of it on one thread (see `QueueLock`).
    #[track_caller]
    fn in_turn<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Self) -> Result<T, Refusal> + Send + 'static,
    ) -> impl std::future::Future<Output = Result<T, Refusal>> + Send + 'static {
        self.in_turn_by(std::panic::Location::caller(), work)
    }

    fn in_turn_by<T: Send + 'static>(
        &self,
        by: &'static std::panic::Location<'static>,
        work: impl FnOnce(&Self) -> Result<T, Refusal> + Send + 'static,
    ) -> impl std::future::Future<Output = Result<T, Refusal>> + Send + 'static {
        let writer = self.clone();
        async move {
            tokio::task::spawn_blocking(move || {
                writer.expire_deleted(kuvo_store::now_ms())?;
                let _turn = lock_queue_by(&writer.store, true, by).map_err(storage_refusal)?;
                work(&writer)
            }).await.map_err(internal)?
        }
    }

    /// `in_turn` for a round, its failure kept as it was: a busy queue is `Error::Busy`, which the
    /// round logs once per streak (#5580); any other fault stays itself.
    #[track_caller]
    fn round_in_turn<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Self) -> Result<T, Error> + Send + 'static,
    ) -> impl std::future::Future<Output = Result<T, Error>> + Send + 'static {
        let (writer, by) = (self.clone(), std::panic::Location::caller());
        async move {
            tokio::task::spawn_blocking(move || {
                let _turn = lock_queue_by(&writer.store, true, by)?;
                work(&writer)
            }).await.map_err(io::Error::other)?
        }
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
            let caps = [told::FEATURE, super::copies::FEATURE, MOVE_FEATURE, kuvo_peers::WORK_QUEUE_RECOVERY].map(|feature| view.advertises(&member.key, feature));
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

/// How much of the Work Queue's mail is held while it opens.
const HELD_MAIL: usize = 128;

/// A message of the Work Queue's exchange, by the computer it's from.
fn queue_mail<'a>(relay: Option<&'a RelayHandle>, message: &'a RelayEvent) -> Option<(&'a RelayHandle, &'a kuvo_peers::directory::ComputerKey, Value)> {
    match message {
        RelayEvent::Mail { key, envelope, .. } if envelope.0.get("workQueue").is_some() => {
            Some((relay?, key, Value::Object(envelope.0.clone())))
        }
        _ => None,
    }
}

/// Whether it only asks for something that isn't about the Work Queue.
fn beside_the_queue(mail: &Value) -> bool {
    use super::acts::{records::Kept, scoped::Given};
    let queue = &mail["workQueue"];
    if queue.as_object().is_none_or(|asked| asked.len() != 1) {
        return false;
    }
    let act = Act::from_mail(mail).or_else(|| queue.get("scopedAct").and_then(Given::read).map(|given| given.act));
    act.is_some_and(|act| act.kept() == Kept::Files)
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
        digest: String,
        staged: Staged,
        body_changed: bool,
    },
}

#[track_caller]
pub(super) fn lock_queue(queue: &Store) -> Result<QueueLock, Error> {
    lock_queue_by(queue, true, std::panic::Location::caller())
}

/// The turn to change the queue. Without `waits`: only if no one has it.
pub(super) fn lock_queue_by(queue: &Store, waits: bool, by: &'static std::panic::Location<'static>) -> Result<QueueLock, Error> {
    queue.check_ready()?;
    QueueLock::take_by(&queue.root, waits, by)
        .map_err(|error| if error.kind() == io::ErrorKind::WouldBlock { Error::Busy } else { error.into() })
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

/// Whether an item was removed for good in this setup, or while there was none. What another setup
/// removed says nothing of this one's list.
pub(in crate::queue) fn has_deleted_receipt(store: &Store, setup: Option<&str>, id: &str) -> Result<bool, Error> {
    Ok(store.fence(Fence::Deleted, id)?.is_some_and(|kept| kept["setup"].as_str().zip(setup).is_none_or(|(of, setup)| of == setup)))
}

fn key(value: Value) -> String {
    kuvo_wire::keys::encode(&kuvo_wire::json::digest(&value))
}

fn event(item: &mut Value, now: i64, kind: &str) {
    append_event(item, json!({"at":now,"by":{"user":true},"kind":kind}));
}

/// A notice about a number isn't a reference to the item now holding it. Keep one
/// empty slot for it, so existing links still refer to the same items after a clash.
pub(super) fn number_note(row: &mut Value, text: String, now: i64) {
    append_note(row, json!({"at":now,"by":{"user":true},"text":text}));
    let count = store::array(row.get("notes")).len();
    if let Ok(mut index) = serde_json::from_value::<Index>(row["mentionIndex"].clone()) {
        index.notes.push(Vec::new());
        index.notes.drain(..index.notes.len().saturating_sub(count));
        row["mentionIndex"] = json!(Index::from_ranges(index.body, index.notes));
    }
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
    let skip = events.len().saturating_sub(50);
    for retired in &events[..skip] {
        session_links::retire(item, retired, &events[skip..]);
    }
    events.drain(..skip);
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
