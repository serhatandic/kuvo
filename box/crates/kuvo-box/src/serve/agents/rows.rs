//! Settings › Accounts' rows, the agents' program updates and update notices, and the agents'
//! events (`kuvo/agents/api/event`).

use kuvo_os::timer_fires::{self, Timer};
use std::time::Duration;

use bytes::Bytes;
use kuvo_agents::{
    account_rows::{AccountRows, Refused, Versions},
    feed::{Feed, FeedEvent},
    program_updates::Target,
    session_runs::SessionRuns,
    session_store::SessionStore,
};
use kuvo_protocol::routes::{
    delete_kuvo_agents_api_integration_provider_install as cancel_install,
    delete_kuvo_agents_api_kuvo_updates_notices_id as seen_notice,
    delete_kuvo_agents_api_kuvo_updates_provider as forget_update,
    get_kuvo_agents_api_event as events, get_kuvo_agents_api_integration as list,
    get_kuvo_agents_api_integration_provider as one,
    get_kuvo_agents_api_kuvo_updates_notices as notices, get_kuvo_models_look as look,
    post_kuvo_agents_api_integration_provider_install as install,
    post_kuvo_agents_api_kuvo_updates as update_all,
    post_kuvo_agents_api_kuvo_updates_provider as update_one,
    post_kuvo_agents_check_updates as check_updates,
    post_kuvo_agents_early_versions as early_versions, post_kuvo_models_look as look_again,
};
use kuvo_server::{Access, Refusal, Registry, RouteReply};
use serde_json::{Value, json};

use super::{located, provider};

fn answer<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, Refusal> {
    serde_json::from_value(value).map_err(|error| super::refuse(error.into()))
}

fn refused(refused: Refused) -> Refusal {
    let status =
        http::StatusCode::from_u16(refused.status).unwrap_or(http::StatusCode::SERVICE_UNAVAILABLE);
    Refusal::new(status, refused.message)
}

/// A query parameter's value.
fn query<'a>(path: &'a str, name: &str) -> Option<&'a str> {
    path.split_once('?')?.1.split('&').find_map(|pair| {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        (key == name).then_some(value)
    })
}

/// The conversation's folder, as its events say where they're from.
async fn directory(store: &SessionStore, session: &str) -> Option<String> {
    let header = store.read(session).await.ok()??;
    header.directory().map(str::to_owned)
}

/// What each conversation's agent keeps going changed: `session.background.updated`.
fn follow_background(feed: Feed, store: SessionStore) {
    tokio::spawn(async move {
        let background = store.background().clone();
        let mut changes = background.changes();
        let mut before = background.work(true);
        while changes.changed().await.is_ok() {
            let now = background.work(true);
            let changed: Vec<String> = before
                .keys()
                .chain(now.keys())
                .filter(|session| before.get(*session) != now.get(*session))
                .cloned()
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .collect();
            for session in changed {
                let directory = directory(&store, &session).await;
                feed.emit_from(
                    "session.background.updated",
                    json!({ "sessionID": session }),
                    directory,
                );
            }
            before = now;
        }
    });
}

/// The agents with a turn under way: an update of theirs shows once it ends.
async fn working(runs: Option<&SessionRuns>, store: &SessionStore) -> Vec<String> {
    let Some(runs) = runs else { return Vec::new() };
    let mut programs = Vec::new();
    for session in runs.running().iter() {
        let Ok(Some(header)) = store.read(session).await else { continue };
        let provider = header.shared_fields().get("model").and_then(|model| model["providerID"].as_str());
        if let Some(program) = provider.and_then(kuvo_agents::accounts::Provider::model_kind)
            && !programs.iter().any(|each| each == program)
        {
            programs.push(program.to_owned());
        }
    }
    programs
}

pub(crate) fn register(
    home: std::path::PathBuf,
    rows: AccountRows,
    runs: Option<SessionRuns>,
    store: SessionStore,
    engine: kuvo_engine::Engine,
    peers: kuvo_peers::setup_lists::Reader,
    routes: &mut Registry,
) {
    follow_background(rows.feed().clone(), store.clone());
    let listing = rows.clone();
    routes.register::<list::Spec, _, _>(Access::Any, move |call| {
        let rows = listing.clone();
        let home = home.clone();
        async move {
            // `fresh`: asked anew (you refreshed, or came back to the app).
            let fresh = query(&call.request.path, "fresh") == Some("1");
            let passive = query(&call.request.path, "passive") == Some("1");
            // On Windows that's one read of the registry, and an installer that ran after Kuvo
            // started has changed only what's there, so every listing takes it.
            if (fresh || cfg!(windows)) && !passive {
                kuvo_agents::login_path::refresh(&home).await;
            }
            let data = if passive {
                rows.list_passive().await
            } else if query(&call.request.path, "deferVersions") == Some("1") {
                // (`versions=known`: for the setup's other computers, which start nothing here.)
                let known = query(&call.request.path, "versions") == Some("known");
                rows.list_deferred(if known { Versions::Known } else { Versions::Later }).await
            } else {
                rows.list(fresh).await
            };
            Ok(RouteReply::json::<200>(answer(located(json!(data)))?))
        }
    });

    let reading = rows.clone();
    routes.register::<one::Spec, _, _>(Access::Any, move |call| {
        let rows = reading.clone();
        async move {
            let provider = provider(call.param("provider"))?;
            let Some(row) = rows.one(&provider).await else {
                return Err(Refusal::new(
                    http::StatusCode::NOT_FOUND,
                    format!("No agent {provider}."),
                ));
            };
            Ok(RouteReply::json::<200>(answer(located(row))?))
        }
    });

    let installing = rows.clone();
    routes.register::<install::Spec, _, _>(Access::Any, move |call| {
        let rows = installing.clone();
        async move {
            let provider = provider(call.param("provider"))?;
            // (`join=1`: only waits for the one under way.)
            let result = if query(&call.request.path, "join") == Some("1") {
                rows.await_install(&provider).await
            } else {
                rows.install(&provider).await
            }
            .map_err(refused)?;
            Ok(RouteReply::json::<200>(answer(json!({ "data": result }))?))
        }
    });

    let cancelling = rows.clone();
    routes.register::<cancel_install::Spec, _, _>(Access::Any, move |call| {
        let rows = cancelling.clone();
        async move {
            let provider = provider(call.param("provider"))?;
            rows.cancel_install(&provider).await.map_err(refused)?;
            Ok(RouteReply::json::<200>(answer(json!({}))?))
        }
    });

    let all = rows.clone();
    routes.register::<update_all::Spec, _, _>(Access::Any, move |_call| {
        let rows = all.clone();
        async move {
            let updating = rows.update_all().await;
            Ok(RouteReply::json::<200>(answer(
                json!({ "data": { "updating": updating } }),
            )?))
        }
    });

    let updating = rows.clone();
    routes.register::<update_one::Spec, _, _>(Access::Any, move |call| {
        let rows = updating.clone();
        async move {
            let provider = provider(call.param("provider"))?;
            let updating = rows.update(&provider).map_err(refused)?;
            Ok(RouteReply::json::<200>(answer(
                json!({ "data": { "updating": updating } }),
            )?))
        }
    });

    let forgetting = rows.clone();
    routes.register::<forget_update::Spec, _, _>(Access::Any, move |call| {
        let rows = forgetting.clone();
        async move {
            let provider = provider(call.param("provider"))?;
            let at = query(&call.request.path, "at").and_then(|at| at.parse().ok());
            rows.forget(&provider, at).map_err(refused)?;
            Ok(RouteReply::json::<200>(answer(json!({}))?))
        }
    });

    let (looking, turns, sessions) = (rows.clone(), runs.clone(), store.clone());
    routes.register::<look::Spec, _, _>(Access::Any, move |_call| {
        let (rows, runs, store) = (looking.clone(), turns.clone(), sessions.clone());
        async move {
            let look = rows.look(&working(runs.as_ref(), &store).await).await;
            Ok(RouteReply::json::<200>(answer(json!(look))?))
        }
    });

    let (asking, turns, sessions) = (rows.clone(), runs.clone(), store.clone());
    routes.register::<look_again::Spec, _, _>(Access::Any, move |call| {
        let (rows, runs, store) = (asking.clone(), turns.clone(), sessions.clone());
        async move {
            rows.look_again(call.body.provider.as_deref()).await;
            let look = rows.look(&working(runs.as_ref(), &store).await).await;
            Ok(RouteReply::json::<200>(answer(json!(look))?))
        }
    });

    let checking = rows.clone();
    routes.register::<check_updates::Spec, _, _>(Access::Any, move |call| {
        let rows = checking.clone();
        async move {
            rows.check_again(call.body.provider.as_deref());
            Ok(RouteReply::json::<200>(answer(json!({}))?))
        }
    });

    let early = rows.clone();
    routes.register::<early_versions::Spec, _, _>(Access::Any, move |call| {
        let rows = early.clone();
        async move {
            let provider = provider(Some(&call.body.provider))?;
            match call.body.field_do.as_str() {
                "get" => rows.move_to(&provider, Target::Early).map(drop),
                "back" => rows.move_to(&provider, Target::Normal).map(drop),
                _ => return Err(Refusal::new(http::StatusCode::BAD_REQUEST, "This version of Kuvo can’t do that.")),
            }
            .map_err(refused)?;
            Ok(RouteReply::json::<200>(answer(json!({}))?))
        }
    });

    let served = rows.clone();
    routes.register::<notices::Spec, _, _>(Access::Any, move |_call| {
        let rows = served.clone();
        let peers = peers.clone();
        async move {
            let view = peers.view();
            let notices: Vec<_> = rows
                .notices()
                .into_iter()
                .filter(|notice| !view.update_acknowledged(&notice.id))
                .collect();
            Ok(RouteReply::json::<200>(answer(
                json!({ "data": { "notices": notices } }),
            )?))
        }
    });

    let seeing = rows.clone();
    routes.register::<seen_notice::Spec, _, _>(Access::Any, move |call| {
        let rows = seeing.clone();
        async move {
            let given = call.param("id").unwrap_or_default();
            let id = percent_encoding::percent_decode_str(given).decode_utf8_lossy();
            rows.seen(&id).map_err(|_| {
                Refusal::new(
                    http::StatusCode::SERVICE_UNAVAILABLE,
                    "Could not save the update as seen.",
                )
            })?;
            Ok(RouteReply::json::<200>(answer(json!({}))?))
        }
    });

    routes.register::<events::Spec, _, _>(Access::Any, move |call| {
        let mut feed = rows.feed().subscribe();
        let mut turns = runs.as_ref().map(SessionRuns::events);
        let mut lines = engine.activity_changes();
        let store = store.clone();
        let engine = engine.clone();
        async move {
            Ok(RouteReply::stream::<200>(
                "text/event-stream",
                async_stream::stream! {
                    yield Ok(said("server.connected", json!({}), None));
                    // (Each conversation's folder, read once: streamed pieces come many to a turn.)
                    let mut folders = Folders::default();
                    let mut beat = timer_fires::interval_at(Timer::WireSse,
                        tokio::time::Instant::now() + HEARTBEAT,
                        HEARTBEAT,
                    );
                    loop {
                        let next = tokio::select! {
                            // (In this order: a turn's start and end are told before what its line says.)
                            biased;
                            () = call.cancel.cancelled() => break,
                            _ = beat.tick() => Some(said("server.heartbeat", json!({}), None)),
                            // One that fell behind ends: its client follows it again and reads what
                            // it missed, rather than showing a run that ended as still running.
                            event = feed.recv() => match event {
                                // (A subagent's turn is told here.)
                                Ok(FeedEvent { kind, mut data, directory }) => {
                                    mark_live(&engine, &kind, &mut data).await;
                                    Some(said(&kind, data, directory))
                                }
                                Err(_) => break,
                            },
                            event = async { turns.as_mut()?.recv().await.ok() }, if turns.is_some() => {
                                match event {
                                    Some(event) => {
                                        let (session, kind, mut data) = event.engine_words();
                                        mark_live(&engine, kind, &mut data).await;
                                        let folder = folder_of(&store, &mut folders, session).await;
                                        Some(said(kind, data, folder))
                                    }
                                    None => break,
                                }
                            }
                            // What a running turn's line says, as it changes.
                            Some((session, data)) = lines.recv() => {
                                let folder = folder_of(&store, &mut folders, &session).await;
                                Some(said(kuvo_engine::ACTIVITY_CHANGED, data, folder))
                            }
                        };
                        if let Some(next) = next {
                            yield Ok(next);
                        }
                    }
                },
            ))
        }
    });
}

type Folders = std::collections::HashMap<String, Option<String>>;

async fn folder_of(store: &SessionStore, folders: &mut Folders, session: &str) -> Option<String> {
    if let Some(folder) = folders.get(session) {
        return folder.clone();
    }
    let folder = directory(store, session).await;
    folders.insert(session.to_owned(), folder.clone());
    folder
}

/// The groups a step's row is in as it starts, is called or ends (`stepGroups`, as its page says
/// them): a client draws it in its group before the page is read again. As a bot's next message
/// starts, the words before it that now go with its steps (`folded`, by row).
async fn mark_live(engine: &kuvo_engine::Engine, kind: &str, data: &mut Value) {
    let Some(session) = data["sessionID"].as_str() else { return };
    if kind == "session.text.started" && let Some(row) = data["assistantMessageID"].as_str() {
        if let Some(folded) = engine.live_folded(session, row).await {
            data["folded"] = folded;
        }
        return;
    }
    if !matches!(kind, "session.reasoning.started" | "session.tool.input.started" | "session.tool.called" | "session.tool.success" | "session.tool.failed") {
        return;
    }
    let Some(row) = data["assistantMessageID"].as_str() else { return };
    let groups = engine.live_step_groups(session, row).await;
    if let Some(groups) = groups {
        data["stepGroups"] = groups;
    }
}

/// How often a feed with nothing to say says it's there.
const HEARTBEAT: Duration = Duration::from_secs(15);

/// An event as the feed says it: `data: {id, type, created, data, location?}`.
fn said(kind: &str, data: Value, directory: Option<String>) -> Bytes {
    let mut event = json!({
        "id": format!("evt_{}", uuid_like()),
        "type": kind,
        "created": kuvo_store::now_ms(),
        "data": data,
    });
    if let Some(directory) = directory {
        event["location"] = json!({ "directory": directory });
    }
    Bytes::from(format!("data: {event}\n\n"))
}

/// A unique enough id for one event.
fn uuid_like() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let now = kuvo_store::since_epoch().as_nanos() as i128;
    format!("{now:x}{:06x}", NEXT.fetch_add(1, Ordering::Relaxed))
}
