use kuvo_os::timer_fires::{self, Timer};
use super::{
    github::{self, Seen},
    items, labels, numbers,
    reads::Reads,
    refs::References,
    sessions::Sessions,
    store::{Error, Item, Store, owner_id},
    told,
    view::{self, Query},
};
use http::{HeaderValue, StatusCode, header::CONTENT_TYPE};
use kuvo_engine::{Engine, LocalSessions};
use kuvo_os::watch::{Options, Subscription, WatchHub};
use kuvo_peers::{
    memory_read::Handle as MemoryRead, ownership, relay::RelayHandle, setup_lists::Reader,
};
use kuvo_protocol::{
    JsonStatus,
    routes::{
        get_kuvo_setup_find, get_kuvo_work_queue, get_kuvo_work_queue_events as events, get_kuvo_work_queue_items_item,
        get_kuvo_work_queue_items_item_files_name, get_kuvo_work_queue_refs,
        post_kuvo_work_queue_refs, post_kuvo_work_queue_seen,
    },
};
use kuvo_server::{
    Access, Caller, JsonLine, LocalOrigin, Refusal, Registry, RouteReply, Transport,
};
use kuvo_setup::SetupHandle;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::{io, path::Path, sync::{Arc, Weak}, time::Duration};

pub struct Network {
    pub peers: Reader,
    pub relay: Option<RelayHandle>,
    pub memory: MemoryRead,
    pub owners: ownership::Handle,
}

pub async fn register(
    registry: &mut Registry,
    home: &Path,
    sessions: LocalSessions,
    engine: Engine,
    setup: SetupHandle,
    network: Network,
) -> Result<Runtime, Box<dyn std::error::Error>> {
    let Network {
        peers,
        relay,
        memory,
        owners,
    } = network;
    let store = Store::deferred(home);
    let startup = store.clone();
    tokio::task::spawn_blocking(move || {
        numbers::check(&startup)?;
        let _ = kuvo_store::files::create_private_dirs(&startup.root.join("forward"));
        github::sign_in::prepare(&startup.root.with_file_name("github-sign-in"))?;
        // Keep the cheap format fences on the startup path, but not the cold parse
        // of every item and its history. The queue's routes stay closed until that read.
        match super::migration::current(&startup.root).and_then(|_| {
            if super::items::moved_path(&startup).exists() || super::copies::files::transition_pending(&startup)? { Ok(()) }
            else { super::storage::check_headers(&startup.root.join("queues")) }
        }) {
            Err(error @ Error::Format(kuvo_store::format::Error::Unsupported { .. })) => return Err(error),
            Err(error) => eprintln!("Work Queue unavailable on startup: {error}"),
            Ok(()) => {}
        }
        Ok::<_, Error>(())
    })
    .await??;

    engine.attach_queue_items(Arc::new(super::waiting::Kept(store.clone())));
    let ready = store.clone();
    let computers = peers.clone();
    let kind = if kuvo_os::mac_box::is_mac(home) { "mac" } else { "machine" };
    Ok(registry.guarded(move |route| {
        // These read their own small records, not the queue's items. In particular
        // a held agent must still discover the Work Queue's tools during startup.
        if route.path == "kuvo/work-queue/preferences"
            || route.path == "kuvo/work-queue/seen"
            || route.path.starts_with("api/integration/github-work-queue")
            || (route.method == "GET" && route.path == "kuvo/work-queue/tools")
        {
            Ok(())
        } else {
            ready.check_ready().map_err(|error| {
                if route.path.starts_with("kuvo/work-queue/items/:item")
                    && (route.method != "GET" || route.path.ends_with("/files/:name"))
                {
                    // These routes name the computer that couldn't take the request.
                    let local = computers.view().roster.local();
                    let status = if matches!(&error, Error::Starting) {
                        StatusCode::SERVICE_UNAVAILABLE
                    } else {
                        StatusCode::CONFLICT
                    };
                    return Refusal::json(status, json!({
                        "message":error.to_string(),
                        "computer":{"key":local.id,"name":local.name,"kind":kind},
                    }));
                }
                storage_refusal(error)
            })
        }
    }, |registry| {
        register_routes(registry, home, sessions, engine, setup, peers, relay, memory, owners, store)
    }))
}

#[allow(clippy::too_many_arguments)]
fn register_routes(
    registry: &mut Registry,
    home: &Path,
    sessions: LocalSessions,
    engine: Engine,
    setup: SetupHandle,
    peers: Reader,
    relay: Option<RelayHandle>,
    memory: MemoryRead,
    owners: ownership::Handle,
    store: Store,
) -> Runtime {
    let references = Arc::new(References::new());
    let github = github::Reader::new(&store);
    let sign_in_directory = if kuvo_os::mac_box::started_by_mac_app() {
        home.parent().unwrap_or(home).to_owned()
    } else {
        home.join("workspace")
    };
    let sign_in_directory = sign_in_directory
        .canonicalize()
        .unwrap_or(sign_in_directory);
    let sign_in_directory = kuvo_os::platform::windows_conventional_path(&sign_in_directory)
        .unwrap_or(sign_in_directory);
    let github_sign_in = github::GitHubSignIn::new(
        store.root.with_file_name("github-sign-in"),
        sign_in_directory,
        github.account().clone(),
    );
    github_sign_in.register(registry);
    let lists = Views {
        github: github.clone(),
        store: store.clone(),
        parser: references.clone(),
        peers: peers.clone(),
        sessions: sessions.clone(),
        setup: setup.clone(),
    };
    let reader = lists.clone();
    registry.register::<get_kuvo_work_queue::Spec, _, _>(Access::Any, move |call| {
        let reader = reader.clone();
        let query = query(&call.request.path);
        async move {
            reader
                .read(Arc::new(query?), github::WAIT)
                .await
                .and_then(typed)
        }
    });
    follow(registry, lists.clone());

    let restore_labels = labels::Restores::new(
        store.clone(),
        setup.clone(),
        memory.clone(),
        peers.clone(),
        super::acts::Acts::new(store.clone(), owners.clone(), relay.clone()),
    );
    restore_labels.register(registry);
    let reads = Reads {
        restore_labels,
        github,
        store: store.clone(),
        refs: references.clone(),
        peers: peers.clone(),
        sessions: sessions.clone(),
        setup: setup.clone(),
        transport: memory,
    };
    labels::register(
        registry,
        store.clone(),
        setup.clone(),
        super::acts::Acts::new(store.clone(), owners.clone(), relay.clone()),
    );
    let runtime = items::register(registry, home, setup, engine, relay, reads.clone(), owners);

    let here = lists.clone();
    registry.register::<get_kuvo_work_queue_refs::Spec, _, _>(Access::Any, move |call| {
        let here = here.clone();
        let query = call
            .request
            .path
            .split_once('?')
            .map_or("", |(_, query)| query);
        let listed = url::form_urlencoded::parse(query.as_bytes())
            .find(|(key, _)| key == "refs")
            .map_or_else(String::new, |(_, value)| value.into_owned());
        async move {
            blocking(move || here.references(listed.split(',')))
                .await
                .and_then(typed)
        }
    });

    let here = lists.clone();
    registry.register::<get_kuvo_setup_find::Spec, _, _>(Access::Any, move |call| {
        let here = here.clone();
        let query = call.request.path.split_once('?').map_or("", |(_, query)| query);
        let said = |name: &str| {
            url::form_urlencoded::parse(query.as_bytes()).find(|(key, _)| key == name).map_or_else(String::new, |(_, value)| value.into_owned())
        };
        let words = super::store::limit(said("q").trim(), 200);
        let ids: Vec<String> = said("ids").split(',').filter(|id| !id.is_empty() && id.len() <= 100).take(20).map(str::to_owned).collect();
        async move {
            blocking(move || super::find::find(&here.store, &here.parser, &here.peers.view(), here.peers.now(), &words, &ids))
                .await
                .and_then(typed)
        }
    });

    let here = lists;
    registry.register::<post_kuvo_work_queue_refs::Spec, _, _>(Access::Any, move |call| {
        let here = here.clone();
        async move {
            let body: Value = serde_json::from_slice(&call.request.body).unwrap_or(Value::Null);
            if let Some(text) = body["text"].as_str() {
                if !work_queue_client(&call.request.caller) {
                    return Err(Refusal::new(StatusCode::FORBIDDEN,
                        "Only the Kuvo app can do this. Agents change the Work Queue with their tools."));
                }
                let text = super::store::limit(text, 100_000);
                return blocking(move || Ok(json!({"mentions":here.parser.mentions.find(&text)}))).await.and_then(typed);
            }
            blocking(move || {
                let refs = super::store::array(body.get("refs")).iter().filter_map(Value::as_str);
                here.references(refs)
            }).await.and_then(typed)
        }
    });

    let here = reads.clone();
    registry.register::<get_kuvo_work_queue_items_item::Spec, _, _>(Access::Any, move |call| {
        let here = here.clone();
        let name = decode(call.param("item"));
        let client = work_queue_client(&call.request.caller);
        async move {
            let mut answer = here.item(name, client).await?;
            if let Some(item) = answer.get_mut("item")
                && let Some(at) = view::worded::item(item, kuvo_store::now_ms() as f64)
            {
                item["wordsChangeAt"] = at.into();
            }
            typed(answer)
        }
    });

    // The Work Queue opened on this computer: its rail's count starts again from now (#5622).
    let here = reads.clone();
    registry.register::<post_kuvo_work_queue_seen::Spec, _, _>(Access::Any, move |call| {
        let here = here.clone();
        let client = work_queue_client(&call.request.caller);
        async move {
            if !client {
                return Err(Refusal::new(StatusCode::FORBIDDEN, "Only the Kuvo app can do this."));
            }
            // The desktop sends this once on entering the queue. Keep that visit
            // while the queue opens; never mark an unconfirmed empty queue seen.
            tokio::select! {
                result = here.store.wait_ready() => result.map_err(storage_refusal)?,
                () = call.cancel.cancelled() => return Err(Refusal::new(StatusCode::SERVICE_UNAVAILABLE, "The Work Queue is still starting.")),
            }
            blocking(move || {
                super::badge::open(&here.store, &super::badge::needs_you(&here.store.items()?))?;
                Ok(json!({"badge": 0}))
            })
            .await
            .and_then(typed)
        }
    });

    let here = reads.clone();
    registry.register::<get_kuvo_work_queue_items_item_files_name::Spec, _, _>(
        Access::Any,
        move |call| {
            let here = here.clone();
            let reference = decode(call.param("item"));
            let name = decode(call.param("name"));
            let client = work_queue_client(&call.request.caller);
            async move {
                let file = here.file(reference, name, client).await?;
                let mut answer = RouteReply::bytes::<200>("application/octet-stream", file.bytes);
                answer.headers_mut().insert(
                    CONTENT_TYPE,
                    HeaderValue::from_str(&file.media_type).map_err(internal)?,
                );
                Ok(answer)
            }
        },
    );
    Runtime {
        _writer: runtime,
        reads,
        github_sign_in,
    }
}

pub struct Runtime {
    _writer: items::Runtime,
    reads: Reads,
    /// GitHub for Work Queue's sign-in, which Accounts lists among the rest.
    pub(crate) github_sign_in: github::GitHubSignIn,
}

impl Runtime {
    /// Read the queue into memory once all resident routes can answer, then keep it true to
    /// what other programs change in its files.
    pub fn load(&self, stopping: tokio_util::sync::CancellationToken) -> tokio::task::JoinHandle<()> {
        let store = self.reads.store.clone();
        tokio::spawn(async move {
            store.load(stopping.clone()).await;
            // (On its own: what waits for the queue to be loaded doesn't wait for this to end.)
            tokio::spawn(async move { stopping.run_until_cancelled(super::memory::follow(store)).await });
        })
    }

    pub fn follow_waiting(
        &self,
        peers: Arc<kuvo_peers::setup_lists::ResidentPeers>,
    ) -> tokio::task::JoinHandle<()> {
        super::waiting::follow(self.reads.store.clone(), self.reads.sessions.clone(), peers)
    }

    pub fn session_write_forward(&self) -> Arc<dyn kuvo_engine::SessionWriteForward> {
        self._writer.session_write_forward.clone()
    }

    pub fn archive_forward(&self) -> Arc<dyn kuvo_services::settings::ArchiveForward> {
        self._writer.archive_forward.clone()
    }
    pub fn library_forward(&self) -> super::LibraryForward {
        self._writer.library_forward.clone()
    }

    pub fn serve_library(&self, library: kuvo_services::library::LibraryHandle) {
        let _ = self._writer.library.set(library);
    }

    pub fn marketplace_forward(&self) -> super::MarketplaceForward {
        self._writer.marketplace_forward.clone()
    }

    pub fn serve_marketplace(
        &self,
        marketplace: Arc<kuvo_services::marketplace::routes::MarketplaceService>,
    ) {
        let _ = self._writer.marketplace.set(marketplace);
    }

    pub fn serve_archives(
        &self,
        settings: kuvo_services::settings::ArchiveHandle,
        dispatcher: kuvo_server::Dispatcher,
    ) {
        let _ = self
            ._writer
            .archives
            .set((settings, dispatcher.downgrade()));
    }
    pub fn record_edits(&self) -> Arc<dyn kuvo_setup::RecordEdits> {
        self._writer.edits.clone()
    }

    /// The Work Queue's link for a session a tool starts.
    pub fn start_link(&self) -> super::items::StartLink {
        self._writer.link.clone()
    }

    /// What another computer reads of this one's Work Queue: a label restore's preview, and on the
    /// main, an attachment.
    pub fn reads(&self) -> Reads {
        self.reads.clone()
    }
}

#[derive(Clone)]
struct Views {
    github: github::Reader,
    store: Store,
    parser: Arc<References>,
    peers: Reader,
    sessions: LocalSessions,
    setup: SetupHandle,
}

impl Views {
    fn references<'a>(&self, listed: impl IntoIterator<Item = &'a str>) -> Result<Value, Error> {
        let local = self.store.items()?;
        let seen = Seen::read(&self.store)?;
        let others = told::items_elsewhere(
            &self.store,
            &local,
            &self.peers.view(),
            "all",
            &Sessions::default(),
            &[],
            self.peers.now(),
        )?;
        Ok(view::references(
            &local,
            &others.items,
            &self.parser,
            &seen,
            listed,
        ))
    }

    fn visible_sources(&self, query: &Query) -> Result<Vec<Value>, Error> {
        let view = self.peers.view();
        let sessions = Sessions::read(&self.sessions);
        let all = self.store.items()?;
        let elsewhere = told::items_elsewhere(
            &self.store,
            &all,
            &view,
            &query.owner,
            &sessions,
            &[],
            self.peers.now(),
        )?;
        let visible = all
            .iter()
            .filter(|item| query.visible(item, &sessions) && item.removed.is_none())
            .filter_map(|item| item.source().map(|source| json!({"source":source})));
        Ok(visible
            .chain(
                elsewhere
                    .items
                    .into_iter()
                    .filter(|item| item.get("source").is_some()),
            )
            .collect())
    }

    /// None where it can't be said: then it counts as changed.
    async fn standing(&self) -> Option<Standing> {
        let here = self.clone();
        tokio::task::spawn_blocking(move || Standing::read(&here).ok().flatten()).await.ok().flatten()
    }

    async fn changed_since(&self, before: Option<&Standing>) -> bool {
        let now = self.standing().await;
        before.zip(now.as_ref()).is_none_or(|(before, now)| !before.same(now))
    }

    async fn read(&self, query: Arc<Query>, wait: Duration) -> Result<Value, Refusal> {
        self.read_with_deadline(query, wait).await.map(|(value, _)| value)
    }

    async fn read_with_deadline(&self, query: Arc<Query>, wait: Duration) -> Result<(Value, Option<i64>), Refusal> {
        let seen = async {
            if query.glance {
                return Ok(None);
            }
            let here = self.clone();
            let selected = query.clone();
            let issues = blocking(move || here.visible_sources(&selected)).await?;
            Ok::<_, Refusal>(self.github.read_seen(self.parser.clone(), issues, wait).await)
        };
        let next = seen.await?;
        let here = self.clone();
        let key = self
            .peers
            .view()
            .roster
            .here
            .map_or_else(String::new, |key| kuvo_wire::keys::encode(&key));
        let mut value = blocking(move || {
            view::list(
                &here.store,
                &query,
                &key,
                &here.parser,
                &Sessions::read(&here.sessions),
                here.setup.queue_setup().as_ref(),
                &here.peers.view(),
            )
        })
        .await?;
        let words = view::worded::list(&mut value, kuvo_store::now_ms() as f64);
        Ok((value, next.into_iter().chain(words).min()))
    }
}

/// What a list is made from on this computer, to tell whether it changed since without making the
/// list: one change can be told of more than once (as it's written, by its files, by what read
/// it), and what's told of may show in no list (a receipt, a journal, a turn that ended).
struct Standing {
    items: [Weak<Vec<Arc<Item>>>; 2],
    /// The setup and the main the copy is of.
    copied: Option<(String, String)>,
    /// (Their contents: a file's stamp can repeat, in an inode just freed within one clock tick.)
    beside: [u8; 32],
    /// When GitHub is asked again after a read that failed.
    retry: i64,
    /// What it shows of the bots and conversations here.
    bots: Vec<Value>,
    conversations: [u8; 32],
    setup: Option<kuvo_setup::QueueSetup>,
}

/// The files beside the items that a list shows something of, and the folders of such files.
const BESIDE: [&str; 5] = ["moved.json", "taken.json", "labels.json", "seen.json", "opened.json"];
const BESIDE_FOLDERS: [&str; 3] = ["peers", "copy-merges", "to-main"];

impl Standing {
    fn read(views: &Views) -> Result<Option<Self>, Error> {
        use sha2::{Digest, Sha256};
        let store = &views.store;
        let Some(items) = store.kept_lists()? else { return Ok(None) };
        let mut files: Vec<_> = BESIDE.iter().map(|name| store.root.join(name)).collect();
        for name in BESIDE_FOLDERS {
            files.extend(super::store::queue_files_checked(&store.root.join(name))?);
        }
        // (What became of an agent's new item shows only on a change that still waits for the main.)
        if files.last().is_some_and(|file| file.parent() == Some(&store.root.join("to-main"))) {
            files.extend(super::store::queue_files_checked(&store.root.join("pending-items"))?);
        }
        let mut beside = Sha256::new();
        for file in files {
            if let Some(bytes) = kuvo_store::files::read(&file)? {
                beside.update(file.as_os_str().as_encoded_bytes());
                beside.update([0]);
                beside.update(bytes.len().to_le_bytes());
                beside.update(bytes);
            }
        }
        let copied = super::copies::files::checked_mark(store)?.map(|mark| (mark.setup, mark.main));
        let assignees = super::assignees::Assignees::read(store);
        let mut bots = assignees.rows();
        bots.extend(assignees.bots().map(|(id, _, session)| json!([id, session])));
        Ok(Some(Self {
            items, copied, bots,
            beside: beside.finalize().into(),
            retry: views.github.retry(),
            conversations: view::conversations_shown(&Sessions::read(&views.sessions)),
            setup: views.setup.queue_setup(),
        }))
    }

    fn same(&self, other: &Self) -> bool {
        self.items.iter().zip(&other.items).all(|(mine, theirs)| Weak::ptr_eq(mine, theirs))
            && self.copied == other.copied && self.beside == other.beside && self.retry == other.retry
            && self.bots == other.bots && self.conversations == other.conversations && self.setup == other.setup
    }
}

fn query(path: &str) -> Result<Query, Refusal> {
    let query = Query::read(path);
    if query.owner != "all" && !owner_id(&query.owner) {
        return Err(Refusal::new(
            StatusCode::BAD_REQUEST,
            "Say whose queue (owner): a conversation's address, a group chat's id, or all.",
        ));
    }
    Ok(query)
}

fn follow(registry: &mut Registry, views: Views) {
    let watchers = WatchHub::default();
    registry.register::<events::Spec, _, _>(Access::Any, move |call| {
        let reader = views.clone();
        let watchers = watchers.clone();
        let requested = query(&call.request.path);
        async move {
            let query = Arc::new(requested?);
            let folder = &reader.store.root;
            let peers = folder.join("peers");
            let _ = tokio::task::spawn_blocking(move || kuvo_store::files::create_private_dirs(&peers)).await;
            let mut files = watchers.subscribe(folder, Options { recursive: true, create: false }).await.ok();
            let mut catalog = reader.sessions.clone();
            let mut peers = reader.peers.clone();
            let mut peer_view = peers.view();
            let mut setup = reader.setup.clone();
            let mut readings = reader.github.changes();
            // (Told once a change is finished, however many files it wrote.)
            let mut writes = super::store::writes();
            let mut bots_files = kuvo_os::watch::FileSet::new(watchers.clone());
            if let Some(home) = folder.parent().and_then(std::path::Path::parent) {
                bots_files.set_child_files(home.join("bots"), ["bot.json", "session"]);
            }
            Ok(RouteReply::ndjson::<200>(async_stream::try_stream! {
                let mut last = None;
                loop {
                    let standing = reader.standing().await;
                    let Ok((value, read_at)) = reader.read_with_deadline(query.clone(), Duration::ZERO).await else { break };
                    // The due-date calculation needs the local calendar and time zone.
                    let date = jiff::Zoned::now();
                    // Today is part of the answer, even when the queue is empty.
                    let midnight = date.date().checked_add(jiff::Span::new().days(1)).ok()
                        .and_then(|tomorrow| tomorrow.at(0, 0, 0, 0).to_zoned(date.time_zone().clone()).ok())
                        .map(|when| when.timestamp().as_millisecond());

                    if last.as_ref() != Some(&value) {
                        let answer: events::Status200 = serde_json::from_value(value.clone()).map_err(io::Error::other)?;
                        last = Some(value);
                        yield JsonLine::new(answer)?;
                    }
                    // Ignore peer traffic that can't change the queue's routing or standing, or whose an item is.
                    loop {
                        let now = kuvo_store::now_ms();
                        let peer_now = peers.now();
                        let peer_deadline = peer_view.next_standing_change(peer_now)
                            .map(|at| now.saturating_add(at.saturating_sub(peer_now)));
                        let deadline = [read_at, midnight, peer_deadline].into_iter().flatten().min();
                        let relevant = tokio::select! {
                            () = call.cancel.cancelled() => return,
                            () = beside_change(&mut files) => reader.changed_since(standing.as_ref()).await,
                            _ = writes.changed() => reader.changed_since(standing.as_ref()).await,
                            _ = bots_files.changed() => reader.changed_since(standing.as_ref()).await,
                            changed = catalog.changed_beyond_moments() => {
                                if !changed { return; }
                                reader.changed_since(standing.as_ref()).await
                            }
                            changed = setup.changed() => {
                                if !changed { return; }
                                reader.changed_since(standing.as_ref()).await
                            }
                            changed = readings.changed() => {
                                if changed.is_err() { return; }
                                reader.changed_since(standing.as_ref()).await
                            }
                            changed = peers.changed() => {
                                if changed.is_err() { return; }
                                let current = peers.view();
                                let changed = super::items::queue_routing_changed(&peer_view, &current, peers.now())
                                    || view::owners_changed(&peer_view, &current, peers.now());
                                peer_view = current;
                                changed
                            }
                            () = wait_follow(deadline) => true,
                        };
                        if relevant { break; }
                    }
                }
            }))
        }
    });
}

async fn wait_follow(at: Option<i64>) {
    if let Some(at) = at {
        let delay = at.saturating_sub(kuvo_store::now_ms()).max(1) as u64;
        timer_fires::sleep(Timer::WorkQueueFollow, Duration::from_millis(delay)).await;
    } else {
        std::future::pending::<()>().await;
    }
}

/// A change to the files beside the items. (The items' own are told of by `writes`, those another
/// program changed included.)
async fn beside_change(watcher: &mut Option<Subscription>) {
    use kuvo_os::watch::Notice;
    if let Some(watcher) = watcher {
        while let Some(notice) = watcher.recv().await {
            match notice {
                Notice::Changed { paths }
                    if !paths.iter().any(|path| {
                        path.components().next().is_some_and(|part| {
                            ["peers", "to-main", "moved.json", "labels.json", "seen.json"]
                                .iter()
                                .any(|name| part.as_os_str() == *name)
                        })
                    }) =>
                {
                    continue;
                }
                _ => return,
            }
        }
    }
    std::future::pending::<()>().await;
}

pub(super) fn decode(value: Option<&str>) -> String {
    percent_encoding::percent_decode_str(value.unwrap_or_default())
        .decode_utf8()
        .unwrap_or_default()
        .into_owned()
}

pub(super) async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, Error> + Send + 'static,
) -> Result<T, Refusal> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(internal)?
        .map_err(storage_refusal)
}

pub(super) fn storage_refusal(error: Error) -> Refusal {
    match error {
        Error::Format(kuvo_store::format::Error::Unsupported { .. }) => Refusal::json(
            StatusCode::CONFLICT,
            json!({
                "code": "unsupportedFormatVersion",
                "message": error.to_string(),
            }),
        ),
        Error::Migration(message) => Refusal::new(StatusCode::BAD_REQUEST, message),
        Error::Starting | Error::Transition => Refusal::json(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"message":error.to_string(),"retryToolCall":true}),
        ),
        // A multi-step tool may have saved its first mutation and its
        // receipt before taking another lock. Do not replay the whole native
        // tool automatically on a later lock failure. Forwarded writes have
        // their own operation receipt and retry path.
        Error::Busy => Refusal::new(StatusCode::SERVICE_UNAVAILABLE, error.to_string()),
        _ => internal(error),
    }
}

pub(super) fn internal(error: impl std::fmt::Display) -> Refusal {
    Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, error.to_string())
}

pub(crate) fn typed<R: JsonStatus<200>>(value: Value) -> Result<RouteReply<R>, Refusal>
where
    <R as JsonStatus<200>>::Body: DeserializeOwned,
{
    serde_json::from_value(value)
        .map(RouteReply::json::<200>)
        .map_err(internal)
}

pub(super) fn work_queue_client(caller: &Caller) -> bool {
    local_work_queue_app(caller) || caller.pairing().is_some_and(|pairing| pairing.is_current())
}

pub(crate) fn local_work_queue_app(caller: &Caller) -> bool {
    matches!(
        caller,
        Caller::Local(Transport::Http {
            origin: LocalOrigin::App | LocalOrigin::Mac,
            ..
        })
    )
}

#[cfg(test)]
mod line_tests;
