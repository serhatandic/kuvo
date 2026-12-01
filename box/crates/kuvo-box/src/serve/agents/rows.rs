//! Settings › Accounts' rows, the agents' program updates and update notices, and the agents'
//! events (`kuvo/agents/api/event`).

use kuvo_os::timer_fires::{self, Timer};
use std::time::Duration;

use bytes::Bytes;
use kuvo_agents::{
    account_rows::{AccountRows, Refused},
    accounts::AgentKind,
    feed::{Feed, FeedEvent},
    session_runs::SessionRuns,
    session_store::SessionStore,
};
use kuvo_protocol::routes::{
    delete_kuvo_agents_api_kuvo_updates_notices_id as seen_notice,
    delete_kuvo_agents_api_kuvo_updates_provider as forget_update,
    get_kuvo_agents_api_event as events, get_kuvo_agents_api_integration as list,
    get_kuvo_agents_api_integration_provider as one,
    get_kuvo_agents_api_kuvo_updates_notices as notices,
    post_kuvo_agents_api_integration_provider_install as install,
    post_kuvo_agents_api_kuvo_updates as update_all,
    post_kuvo_agents_api_kuvo_updates_provider as update_one,
};
use kuvo_server::{Access, Refusal, Registry, RouteReply};
use kuvo_work::notices::{Notice, Notices};
use serde_json::{Value, json};

use super::{located, provider};

/// Forward the agent updater's newly decided notice to the common history. The updater decides
/// when a version is news and keeps the longer-lived, actionable notice in its own list.
pub(crate) fn tell_update(notices: &Notices, event: &Value) {
    let given = &event["notice"];
    let (Some(id), Some(program), Some(title), Some(at)) = (
        given["id"].as_str(),
        given["program"].as_str(),
        given["title"].as_str(),
        given["at"].as_i64(),
    ) else {
        return;
    };
    let notice = Notice {
        category: "update".into(),
        title: title.into(),
        body: given["body"].as_str().map(str::to_owned),
        thread: Some(format!("update:{program}")),
        data: update_data(id, program, given),
        ..Notice::default()
    };
    let _ = notices.keep_at(notice, false, at, |kept| {
        kept.iter()
            .any(|entry| {
                entry.notice.category == "update"
                    && entry.notice.data.get("notice").and_then(Value::as_str) == Some(id)
            })
            .then(|| "Already told.".into())
    });
}

/// What a client needs to draw an update notice and act on it (PROTOCOL.md, "Notifications"):
/// the agent (`provider`, whose route updates it, and `service`, its mark, as Accounts names it),
/// whether a version is `available` or the agent `updated` itself, `action: "update"` where Kuvo
/// Code can update it, and `system: "0"` for an update done on its own, which is news for the
/// bell but not worth a system notification.
fn update_data(id: &str, program: &str, given: &Value) -> serde_json::Map<String, Value> {
    let mut data = serde_json::Map::new();
    data.insert("notice".into(), json!(id));
    if let Some(kind) = AgentKind::ALL.iter().find(|kind| kind.name() == program) {
        data.insert("service".into(), json!(kind.name()));
    }
    if let Some(provider) = given["provider"].as_str() {
        data.insert("provider".into(), json!(provider));
    }
    let kind = given["kind"].as_str();
    if let Some(kind) = kind {
        data.insert("update".into(), json!(kind));
    }
    if given["action"]["id"].as_str() == Some("update") {
        data.insert("action".into(), json!("update"));
    }
    if kind == Some("updated") {
        data.insert("system".into(), json!("0"));
    }
    data
}

/// An update decision is saved before its event is sent. Recover any still-recent news if
/// the resident stopped in that gap, or missed events. Keeping it again is idempotent.
pub(crate) fn replay_updates(rows: &AccountRows, notices: &Notices) {
    for notice in rows.notices() {
        tell_update(notices, &json!({"notice": notice}));
    }
}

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

pub(crate) fn register(
    rows: AccountRows,
    runs: Option<SessionRuns>,
    store: SessionStore,
    routes: &mut Registry,
) {
    follow_background(rows.feed().clone(), store.clone());
    let listing = rows.clone();
    routes.register::<list::Spec, _, _>(Access::Any, move |call| {
        let rows = listing.clone();
        async move {
            // `fresh`: asked anew (you refreshed, or came back to the app).
            let fresh = query(&call.request.path, "fresh") == Some("1");
            let data = rows.list(fresh).await;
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
            let result = rows.install(&provider).await.map_err(refused)?;
            Ok(RouteReply::json::<200>(answer(json!({ "data": result }))?))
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

    let served = rows.clone();
    routes.register::<notices::Spec, _, _>(Access::Any, move |_call| {
        let rows = served.clone();
        async move {
            let notices = rows.notices();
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
            rows.seen(&id);
            Ok(RouteReply::json::<200>(answer(json!({}))?))
        }
    });

    routes.register::<events::Spec, _, _>(Access::Any, move |call| {
        let mut feed = rows.feed().subscribe();
        let mut turns = runs.as_ref().map(SessionRuns::events);
        let store = store.clone();
        async move {
            Ok(RouteReply::stream::<200>(
                "text/event-stream",
                async_stream::stream! {
                    yield Ok(said("server.connected", json!({}), None));
                    // (Each conversation's folder, read once: streamed pieces come many to a turn.)
                    let mut folders: std::collections::HashMap<String, Option<String>> = Default::default();
                    let mut beat = timer_fires::interval_at(Timer::WireSse,
                        tokio::time::Instant::now() + HEARTBEAT,
                        HEARTBEAT,
                    );
                    loop {
                        let next = tokio::select! {
                            () = call.cancel.cancelled() => break,
                            _ = beat.tick() => Some(said("server.heartbeat", json!({}), None)),
                            // One that fell behind ends: its client follows it again and reads what
                            // it missed, rather than showing a run that ended as still running.
                            event = feed.recv() => match event {
                                Ok(FeedEvent { kind, data, directory }) => Some(said(&kind, data, directory)),
                                Err(_) => break,
                            },
                            event = async { turns.as_mut()?.recv().await.ok() }, if turns.is_some() => {
                                match event {
                                    Some(event) => {
                                        let (session, kind, data) = event.engine_words();
                                        let folder = match folders.get(session) {
                                            Some(folder) => folder.clone(),
                                            None => {
                                                let folder = directory(&store, session).await;
                                                folders.insert(session.to_owned(), folder.clone());
                                                folder
                                            }
                                        };
                                        Some(said(kind, data, folder))
                                    }
                                    None => break,
                                }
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

/// How often a feed with nothing to say says it's there.
const HEARTBEAT: Duration = Duration::from_secs(15);

/// An event as the feed says it: `data: {id, type, created, data, location?}`.
fn said(kind: &str, data: Value, directory: Option<String>) -> Bytes {
    let mut event = json!({
        "id": format!("evt_{}", uuid_like()),
        "type": kind,
        "created": jiff::Timestamp::now().as_millisecond(),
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
    let now = jiff::Timestamp::now().as_nanosecond();
    format!("{now:x}{:06x}", NEXT.fetch_add(1, Ordering::Relaxed))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::update_data;

    #[test]
    fn an_update_notice_names_its_agent_and_whether_it_is_worth_a_system_notification() {
        let available = json!({ "provider": "codex-cli", "kind": "available", "action": { "id": "update", "label": "Update" } });
        assert_eq!(
            serde_json::Value::Object(update_data("codex-available-2.0.0", "codex", &available)),
            json!({ "notice": "codex-available-2.0.0", "service": "codex", "provider": "codex-cli", "update": "available", "action": "update" })
        );
        // One Kuvo Code can't update: no action. One it updated on its own: the bell alone.
        let updated = json!({ "provider": "codex-cli", "kind": "updated" });
        assert_eq!(
            serde_json::Value::Object(update_data("codex-updated-2.0.0", "codex", &updated)),
            json!({ "notice": "codex-updated-2.0.0", "service": "codex", "provider": "codex-cli", "update": "updated", "system": "0" })
        );
    }
}
