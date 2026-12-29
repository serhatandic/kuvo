use kuvo_os::timer_fires::{self, Timer};
use super::{
    github::{self, Seen},
    items, labels,
    reads::Reads,
    refs::References,
    saved::Shown,
    sessions::Sessions,
    store::{Error, Store, owner_id},
    told,
    view::{self, Query},
};
use http::{HeaderValue, StatusCode, header::CONTENT_TYPE};
use kuvo_engine::{Engine, LocalSessions};
use kuvo_os::watch::WatchHub;
use kuvo_peers::{
    memory_read::Handle as MemoryRead, ownership, relay::RelayHandle, setup_lists::Reader,
};
use kuvo_protocol::{
    JsonStatus,
    routes::{
        get_kuvo_setup_find, get_kuvo_work_queue, get_kuvo_work_queue_events as events, get_kuvo_work_queue_items_item,
        get_kuvo_work_queue_items_item_files_name, get_kuvo_work_queue_refs,
        post_kuvo_work_queue_refs, post_kuvo_work_queue_seen, post_kuvo_work_queue_start_empty,
    },
};
use kuvo_server::{
    Access, Caller, JsonLine, LocalOrigin, Refusal, Registry, RouteReply, Transport,
};
use kuvo_setup::SetupHandle;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{io, path::Path, sync::Arc, time::Duration};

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
    let mut store = Store::deferred(home);
    if let Some(key) = peers.view().roster.here {
        store.computer = kuvo_wire::keys::encode(&key[..8]);
    }
    let startup = store.clone();
    tokio::task::spawn_blocking(move || {
        github::sign_in::prepare(&startup.root.with_file_name("github-sign-in"))?;
        Ok::<_, Error>(())
    })
    .await??;

    // The engine counts saved items. Only the queue's view follows turns, which own the engine.
    engine.attach_queue_items(Arc::new(super::waiting::Kept(store.clone())));
    let store = store.with_turns(super::turns::Turns::new(engine.clone(), sessions.clone(), peers.clone(), home.to_owned()));
    let ready = store.clone();
    let computers = peers.clone();
    let kind = if kuvo_os::mac_box::is_mac(home) { "mac" } else { "machine" };
    Ok(registry.guarded(move |route, request| {
        // These read their own small records, not the queue's items. In particular
        // a held agent must still discover the Work Queue's tools during startup.
        let apart = route.path == "kuvo/work-queue/preferences"
            || route.path == "kuvo/work-queue/start-empty"
            || route.path == "kuvo/work-queue/seen"
            || route.path.starts_with("api/integration/github-work-queue")
            || (route.method == "GET" && route.path == "kuvo/work-queue/tools");
        // Who follows the list shows that it's still opening and asks again by itself, as an
        // agent's tools do: these say so at once. A person waits for the others, so they wait for
        // the queue to open.
        let at_once = route.path == "kuvo/work-queue/events"
            || route.path == "kuvo/work-queue/tools"
            || (route.path == "kuvo/work-queue" && Query::read(&request.path).is_whole_list());
        let (ready, computers) = (ready.clone(), computers.clone());
        async move {
            if apart {
                return Ok(());
            }
            let opened = if at_once { ready.available() } else { ready.opened().await };
            opened.map_err(|error| {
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
    let recovery = (store.clone(), setup.rosters());
    registry.register::<post_kuvo_work_queue_start_empty::Spec, _, _>(Access::LocalApp, move |call| {
        let (store, roster) = recovery.clone();
        async move {
            let confirm = call.body.confirm;
            let eligible = blocking(move || {
                let logged = |error: &Error| eprintln!("Work Queue: it couldn't start empty: {error}");
                let _turn = items::lock_queue(&store).inspect_err(logged)?;
                let alone = roster.borrow().as_ref().is_some_and(|roster| {
                    roster.here.is_some() && roster.main == roster.here && roster.members.is_empty()
                });
                if !alone || !store.saved.missing() {
                    return Ok(false);
                }
                store.saved.start_empty(confirm).inspect_err(logged)
            }).await.map_err(|refusal| {
                // (Said to the person who pressed Start Empty: what went wrong is for the log.)
                if refusal.status() != StatusCode::INTERNAL_SERVER_ERROR { return refusal; }
                Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, "The Work Queue couldn’t be started. Nothing changed. Try again in a moment.")
            })?;
            if !eligible {
                return Err(Refusal::new(StatusCode::CONFLICT, "You can start empty only if the Work Queue is missing on your only computer."));
            }
            typed(json!({"started": confirm}))
        }
    });
    let reader = lists.clone();
    registry.register::<get_kuvo_work_queue::Spec, _, _>(Access::Any, move |call| {
        let reader = reader.clone();
        let query = query(&call.request.path);
        async move {
            let (reply, _) = reader.read(Arc::new(query?), github::WAIT, typed).await?;
            reply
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
    let bringing = super::bringing::Bringing::new(store.clone(), setup.clone(), peers.clone(), memory.clone());
    setup.attach_files_of_items(bringing.for_setup());
    let reads = Reads {
        bringing,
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

    // The Work Queue opened on this computer: its count starts again from now (#5622).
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
                result = here.store.wait_ready() => result.and_then(|()| here.store.available()).map_err(storage_refusal)?,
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
    /// Read the queue into memory once all resident routes can answer.
    pub fn load(&self, stopping: tokio_util::sync::CancellationToken) -> tokio::task::JoinHandle<()> {
        let store = self.reads.store.clone();
        tokio::spawn(async move {
            store.load(stopping).await;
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
        tokio::task::spawn_blocking(move || Standing::read(&here).ok()).await.ok().flatten()
    }

    async fn changed_since(&self, before: Option<&Standing>) -> bool {
        let now = self.standing().await;
        before.zip(now.as_ref()).is_none_or(|(before, now)| before != now)
    }

    /// Finish the reply on the thread that built the rows. Only the encoded
    /// bytes and the time of the next change need to leave that thread.
    async fn read<T: Send + 'static>(
        &self, query: Arc<Query>, wait: Duration, encode: impl FnOnce(Value) -> T + Send + 'static,
    ) -> Result<(T, Option<i64>), Refusal> {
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
        blocking(move || {
            let mut value = view::list(
                &here.store,
                &query,
                &key,
                &here.parser,
                &Sessions::read(&here.sessions),
                here.setup.queue_setup().as_ref(),
                &here.peers.view(),
            )?;
            let words = view::worded::list(&mut value, kuvo_store::now_ms() as f64);
            Ok((encode(value), next.into_iter().chain(words).min()))
        })
        .await
    }
}

/// What a list is made from on this computer, to tell whether it changed since without making the
/// list: one change can be told of more than once, and what's told of may show in no list (a turn
/// that ended).
#[derive(PartialEq)]
struct Standing {
    queue: Shown,
    /// What the sessions on its items make them show.
    covered: Vec<(String, super::turns::Covered)>,
    /// When GitHub is asked again after a read that failed.
    retry: i64,
    /// What it shows of the bots and conversations here.
    bots: Vec<Value>,
    conversations: [u8; 32],
    setup: Option<kuvo_setup::QueueSetup>,
}

impl Standing {
    fn read(views: &Views) -> Result<Self, Error> {
        let store = &views.store;
        store.available()?;
        let assignees = super::assignees::Assignees::read(store);
        let mut bots = assignees.rows();
        bots.extend(assignees.bots().map(|(id, _, session)| json!([id, session])));
        Ok(Self {
            queue: store.view()?.shown(), covered: store.covered()?, bots,
            retry: views.github.retry(),
            conversations: view::conversations_shown(&Sessions::read(&views.sessions)),
            setup: views.setup.queue_setup(),
        })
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

type QueueLine = JsonLine<events::Spec, 200>;

/// Remember what this reader received without keeping a parsed copy of every row.
fn changed_line(value: Value, last: Option<[u8; 32]>) -> io::Result<Option<(QueueLine, [u8; 32])>> {
    let answer: events::Status200 = serde_json::from_value(value).map_err(io::Error::other)?;
    let line = QueueLine::new(answer)?;
    let digest = Sha256::digest(line.as_bytes()).into();
    Ok((last != Some(digest)).then_some((line, digest)))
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
            let mut catalog = reader.sessions.clone();
            let mut peers = reader.peers.clone();
            let mut peer_view = peers.view();
            let mut setup = reader.setup.clone();
            let mut readings = reader.github.changes();
            let mut writes = super::store::writes();
            let mut bots_files = kuvo_os::watch::FileSet::new(watchers.clone());
            if let Some(home) = folder.parent().and_then(std::path::Path::parent) {
                bots_files.set_child_files(home.join("bots"), ["bot.json", "session"]);
            }
            Ok(RouteReply::ndjson::<200>(async_stream::try_stream! {
                let mut last = None;
                loop {
                    let standing = reader.standing().await;
                    let Ok((change, read_at)) = reader.read(query.clone(), Duration::ZERO, move |value| {
                        changed_line(value, last)
                    }).await else { break };
                    // The due-date calculation needs the local calendar and time zone.
                    let date = jiff::Zoned::now();
                    // Today is part of the answer, even when the queue is empty.
                    let midnight = date.date().checked_add(jiff::Span::new().days(1)).ok()
                        .and_then(|tomorrow| tomorrow.at(0, 0, 0, 0).to_zoned(date.time_zone().clone()).ok())
                        .map(|when| when.timestamp().as_millisecond());

                    if let Some((line, digest)) = change? {
                        last = Some(digest);
                        yield line;
                    }
                    // Ignore peer traffic that can't change the queue's routing or standing, whose an item is,
                    // or what the sessions on it make it show.
                    loop {
                        let now = kuvo_store::now_ms();
                        let peer_now = peers.now();
                        let peer_deadline = peer_view.next_standing_change(peer_now)
                            .map(|at| now.saturating_add(at.saturating_sub(peer_now)));
                        let deadline = [read_at, midnight, peer_deadline].into_iter().flatten().min();
                        let relevant = tokio::select! {
                            () = call.cancel.cancelled() => return,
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
                                    || view::owners_changed(&peer_view, &current, peers.now())
                                    || !standing.as_ref().is_some_and(|before| reader.store.covered().is_ok_and(|now| now == before.covered));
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
        Error::Starting => Refusal::json(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"message":error.to_string(),"retryToolCall":true}),
        ),
        // A multi-step tool may have saved its first mutation and its
        // receipt before taking another lock. Do not replay the whole native
        // tool automatically on a later lock failure. Forwarded writes have
        // their own operation receipt and retry path.
        Error::Busy => Refusal::new(StatusCode::SERVICE_UNAVAILABLE, error.to_string()),
        // (One that's missing is said like one that can't be read: "not now" would show as still loading.)
        _ => internal(error),
    }
}

impl From<Error> for Refusal {
    fn from(error: Error) -> Self {
        storage_refusal(error)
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
#[cfg(test)]
mod turn_tests;
