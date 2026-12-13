//! HTTP and line routes for artifacts (`kuvo/artifacts…`) and merged setup outputs
//! (`kuvo/setup/outputs…`), matching `box/src/link/artifacts/routes.ts` and `areas/setup-outputs.ts`.

use kuvo_os::timer_fires::{self, Timer};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    future::Future,
    pin::Pin,
    sync::Arc,
    time::Duration,
};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use futures_util::stream;
use http::{
    HeaderValue, StatusCode,
    header::{CACHE_CONTROL, CONTENT_LENGTH, CONTENT_TYPE},
};
use kuvo_protocol::{
    ByteStatus, JsonStatus, Route, RouteSpec,
    routes::{
        get_kuvo_artifacts, get_kuvo_artifacts_id, get_kuvo_artifacts_id_versions_n,
        get_kuvo_artifacts_id_versions_n_changes, get_kuvo_artifacts_storage,
        get_kuvo_artifacts_timeline, get_kuvo_setup_outputs, get_kuvo_setup_outputs_events,
        post_kuvo_artifacts_id_pin, post_kuvo_artifacts_id_restore, post_kuvo_artifacts_storage,
        post_kuvo_artifacts_storage_clear,
    },
    shape::{Primitive, Shape},
    version::{FormatRefusalCode, UnsupportedFormatVersion},
};
use kuvo_server::{Access, JsonLine, Refusal, Registry, RouteReply};
use serde_json::{Map, Value, json};
use tokio::sync::{broadcast, watch};
use tokio_util::sync::CancellationToken;

use super::{
    changes::changes,
    kinds::{Kind, is_prose, is_text, matches_output_kind, shelf_of},
    policy::NoCopy,
    store::{
        Artifact, ArtifactHeader, ArtifactStore, PinBy, Scope, StoreError, Summary, Version,
        VersionStatus, parse_seconds,
    },
};

pub const FEATURES: &[&str] = &["artifacts", "line.merged-outputs", OUTPUTS_PAGES_FEATURE, OUTPUTS_KIND_FEATURE];

pub(crate) static ANY_SHAPE: Shape = Shape::Primitive(Primitive::Any);

macro_rules! any_get_route {
    ($name:ident, $path:literal, $feature:literal) => {
        pub(crate) struct $name;
        impl RouteSpec for $name {
            type Body = ();
            const ROUTE: &'static Route = &Route {
                method: "GET",
                path: $path,
                feature: $feature,
                answers: &[(200, &$crate::artifacts::routes::ANY_SHAPE)],
                body: None,
            };
        }
        impl JsonStatus<200> for $name {
            type Body = Value;
        }
    };
}
pub(crate) use any_get_route;

any_get_route!(GetArtifactsEvents, "kuvo/artifacts/events", "artifacts");
any_get_route!(GetArtifactsTimelineEvents, "kuvo/artifacts/timeline/events", "artifacts");

/// The feature of a computer that answers for its own outputs, a page at a time.
pub const OUTPUTS_PAGES_FEATURE: &str = "outputs.pages";
pub const OUTPUTS_KIND_FEATURE: &str = "outputs.kind";
/// How many outputs a page lists.
pub const OUTPUTS_PAGE: usize = 200;

#[derive(Clone, Debug, serde::Deserialize, serde::Serialize)]
pub struct PeerOutputRow {
    pub id: String,
    pub path: String,
    pub name: String,
    pub kind: Kind,
    #[serde(rename = "type")]
    pub mime: String,
    pub gone: Option<f64>,
    pub updated: Option<f64>,
    pub pinned: bool,
    pub latest: PeerOutputLatest,
    pub sessions: Vec<String>,
}

#[derive(Clone, Debug, serde::Deserialize, serde::Serialize)]
pub struct PeerOutputLatest {
    pub n: u64,
    pub hash: Option<String>,
    /// None from a computer that didn't send the recorded size of this version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Clone, Debug)]
pub struct PendingComputer { pub id: String, pub name: String }

/// What a computer is asked for: a page of its own outputs, those of some conversations (a
/// conversation and the ones it delegated to), with some words in their path, or both, after
/// the last row of the page before. The page is filtered and ordered by the computer that has
/// them; nothing is copied ahead.
#[derive(Clone, Debug, Default, PartialEq, serde::Deserialize, serde::Serialize)]
pub struct OutputsAsk {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sessions: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub words: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<Kind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<OutputOrder>,
    /// The id it is known by to the computer asking: its rows are ordered by it.
    #[serde(rename = "as")]
    pub computer: String,
}

/// One computer's page: its first rows after `before`, in order, and whether it has more.
#[derive(Clone, Debug, Default, serde::Deserialize, serde::Serialize)]
pub struct OutputsPage {
    pub artifacts: Vec<PeerOutputRow>,
    pub more: bool,
    /// Counts before pagination. Absent on older computers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_total: Option<usize>,
}

/// How another computer answered for its outputs.
#[derive(Clone, Debug)]
pub enum PeerOutputs {
    There(OutputsPage),
    /// It's away, or didn't answer: the words say so.
    Away(String),
    /// Its Kuvo Code is too old to answer.
    Older(String),
    Failed(String),
}

#[derive(Clone, Debug)]
pub struct AskedOutputs {
    pub id: String,
    pub name: String,
    pub outputs: PeerOutputs,
}

pub type AskedFuture<'a> = Pin<Box<dyn Future<Output = Vec<AskedOutputs>> + Send + 'a>>;

/// The other computers, as the setup's outputs reach them.
pub trait OutputsPeers: Send + Sync {
    /// This computer's id and name.
    fn local(&self) -> (String, String);
    /// The conversations each conversation delegated to, on every computer.
    fn children(&self) -> HashMap<String, Vec<String>>;
    /// Each other computer's page for `ask` (its `computer` set for each), and each that should
    /// have answered and didn't. For a conversation's outputs, a computer is named only when the
    /// conversation is or was on it.
    fn ask<'a>(&'a self, ask: &'a OutputsAsk) -> AskedFuture<'a>;
    fn changes(&self) -> watch::Receiver<u64>;
    fn next_change(&self) -> Option<Duration> { None }
}

#[derive(Clone)]
pub enum ArtifactHandle {
    Ready(ArtifactStore),
    UnsupportedFormat(String),
    Unavailable,
}

impl ArtifactHandle {
    fn store(&self) -> Result<&ArtifactStore, Refusal> {
        match self {
            Self::Ready(store) => { store.ensure_open().map_err(open_refusal)?; Ok(store) },
            Self::UnsupportedFormat(msg) => Err(unsupported_refusal(msg.clone())),
            Self::Unavailable => Err(Refusal::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "This computer's record of outputs isn't running. Try again in a moment.",
            )),
        }
    }
}

fn open_refusal(error: StoreError) -> Refusal {
    match error {
        StoreError::UnsupportedFormat(message) => unsupported_refusal(message),
        _ => Refusal::new(StatusCode::SERVICE_UNAVAILABLE,
            "This computer's record of outputs isn't running. Try again in a moment."),
    }
}

pub(crate) fn unsupported_refusal(message: String) -> Refusal {
    Refusal::unsupported_record(UnsupportedFormatVersion {
        code: FormatRefusalCode::UnsupportedFormatVersion,
        message,
    })
}

pub(crate) fn parse_query(path: &str) -> BTreeMap<String, String> {
    path.split_once('?')
        .map_or_else(BTreeMap::new, |(_, qs)| form_urlencoded::parse(qs.as_bytes()).into_owned().collect())
}

pub(crate) fn decode_param(raw: &str) -> String {
    percent_encoding::percent_decode_str(raw).decode_utf8_lossy().into_owned()
}

pub(crate) fn bytes_reply<R: ByteStatus<200>>(mime: &str, bytes: Vec<u8>, no_cache: bool) -> RouteReply<R> {
    let len = bytes.len();
    let mut reply = RouteReply::bytes::<200>("application/octet-stream", bytes);
    if let Ok(ct) = HeaderValue::from_str(mime) { reply.headers_mut().insert(CONTENT_TYPE, ct); }
    reply.headers_mut().insert(CONTENT_LENGTH, HeaderValue::from(len));
    if no_cache { reply.headers_mut().insert(CACHE_CONTROL, HeaderValue::from_static("no-cache")); }
    reply
}

pub(crate) async fn recv_broadcast_opt<T: Clone>(rx: &mut Option<broadcast::Receiver<T>>) -> bool {
    match rx {
        Some(r) => match r.recv().await {
            Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => true,
            Err(broadcast::error::RecvError::Closed) => { *rx = None; false }
        },
        None => std::future::pending().await,
    }
}

pub(crate) async fn watch_opt(rx: &mut Option<watch::Receiver<u64>>) -> bool {
    match rx {
        Some(r) => match r.changed().await {
            Ok(()) => true,
            Err(_) => { *rx = None; false }
        },
        None => std::future::pending().await,
    }
}

pub(crate) fn merged_ndjson<R, T, F, Fut>(
    local_rx: Option<broadcast::Receiver<T>>,
    peer_rx: Option<watch::Receiver<u64>>,
    cancel: CancellationToken,
    read: F,
    deadline: impl Fn() -> Option<Duration> + Send + 'static,
    source_paths: impl Fn(&mut kuvo_os::watch::FileSet, &Value) + Send + 'static,
    reword: Option<fn(&mut Value) -> Option<i64>>,
) -> RouteReply<R>
where
    R: JsonStatus<200>,
    <R as JsonStatus<200>>::Body: serde::de::DeserializeOwned + Send + 'static,
    T: Clone + Send + 'static,
    F: Fn() -> Fut + Send + 'static,
    Fut: Future<Output = Option<Value>> + Send,
{
    let sources = kuvo_os::watch::FileSet::new(kuvo_os::watch::WatchHub::default());
    let stream = stream::unfold(
        (read, deadline, source_paths, sources, local_rx, peer_rx, cancel, None::<Value>, None::<i64>, true),
        move |(read, deadline, source_paths, mut sources, mut local_rx, mut peer_rx, cancel, mut last, mut words_at, mut first)| async move {
            loop {
                if cancel.is_cancelled() { return None; }
                let only_words = if first {
                    first = false;
                    false
                } else {
                    let due = deadline();
                    tokio::select! {
                        biased;
                        () = cancel.cancelled() => return None,
                        _ = sources.changed() => false,
                        _ = recv_broadcast_opt(&mut local_rx) => false,
                        _ = watch_opt(&mut peer_rx) => false,
                        _ = async { match due { Some(delay) => timer_fires::sleep(Timer::ArtifactsFollow, delay).await, None => std::future::pending().await } } => false,
                        _ = async {
                            match words_at {
                                Some(at) => timer_fires::sleep(Timer::LibraryFollow, Duration::from_millis(at.saturating_sub(kuvo_store::now_ms()).max(1) as u64)).await,
                                None => std::future::pending().await,
                            }
                        } => true,
                    }
                };
                let state = if only_words {
                    // A time label changing doesn't make a file or a peer's search result new.
                    last.clone()
                } else {
                    // These are invalidations, not individual rows. A backfill may
                    // have emitted hundreds while the previous snapshot was read;
                    // reread once for the whole pending batch.
                    if let Some(rx) = &mut local_rx {
                        while matches!(rx.try_recv(), Ok(_) | Err(broadcast::error::TryRecvError::Lagged(_))) {}
                    }
                    let state = read().await;
                    if let Some(state) = &state { source_paths(&mut sources, state); }
                    state
                };
                if let Some(mut state) = state {
                    words_at = reword.and_then(|word| word(&mut state));
                    if last.as_ref() != Some(&state) {
                        last = Some(state.clone());
                        let item = serde_json::from_value(state)
                            .map_err(std::io::Error::other)
                            .and_then(JsonLine::<R, 200>::new);
                        return Some((item, (read, deadline, source_paths, sources, local_rx, peer_rx, cancel, last, words_at, false)));
                    }
                } else {
                    words_at = None;
                }
            }
        },
    );
    let mut reply = RouteReply::ndjson::<200>(stream);
    reply.headers_mut().insert(CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    reply
}

/// `id`'s record. A listed picture still waiting to be recorded is recorded first: what's asked
/// of it (a pin, its history) needs its record.
async fn recorded_artifact(store: &ArtifactStore, id: &str) -> Result<Artifact, Refusal> {
    store.take_in(id).await;
    find_artifact(store, id)
}

fn find_artifact(store: &ArtifactStore, id: &str) -> Result<Artifact, Refusal> {
    store.get(id).ok_or_else(|| Refusal::new(StatusCode::NOT_FOUND, "That isn't in this computer's record."))
}

fn find_version<'a>(artifact: &'a Artifact, n_raw: &str) -> Result<(u64, &'a Version), Refusal> {
    let missing = || Refusal::new(StatusCode::NOT_FOUND, "There's no such version.");
    let n = n_raw.parse::<u64>().map_err(|_| missing())?;
    let v = artifact.versions.iter().find(|v| v.n == n).ok_or_else(missing)?;
    Ok((n, v))
}

fn parse_json_body(bytes: &[u8]) -> Value {
    serde_json::from_slice(bytes).unwrap_or_else(|_| Value::Object(Map::new()))
}

pub fn register(registry: &mut Registry, handle: ArtifactHandle, peers: Option<Arc<dyn OutputsPeers>>) {
    let h = handle.clone();
    registry.register::<get_kuvo_artifacts::Spec, _, _>(Access::Any, move |call| {
        let (h, query) = (h.clone(), parse_query(&call.request.path));
        async move {
            let store = h.store()?;
            let scope = scope_of(&query)?;
            let before = query.get("before").filter(|s| !s.is_empty()).map(String::as_str);
            Ok(RouteReply::json_as_kept::<200>(list_json(store, &scope, parse_limit(&query), before)))
        }
    });

    let h = handle.clone();
    registry.register::<GetArtifactsEvents, _, _>(Access::Any, move |call| {
        let (h, query, cancel) = (h.clone(), parse_query(&call.request.path), call.cancel.clone());
        async move {
            let store = h.store()?.clone();
            let scope = scope_of(&query)?;
            Ok(followed_artifacts(store.clone(), move || list_json(&store, &scope, 200, None), cancel))
        }
    });

    let h = handle.clone();
    registry.register::<get_kuvo_artifacts_timeline::Spec, _, _>(Access::Any, move |call| {
        let (h, query) = (h.clone(), parse_query(&call.request.path));
        async move {
            let store = h.store()?;
            store.settled().await;
            let scope = scope_of(&query)?;
            let before = query.get("before").filter(|s| !s.is_empty()).map(String::as_str);
            Ok(RouteReply::json_as_kept::<200>(timeline_json(store, &scope, parse_limit(&query), before)))
        }
    });

    let h = handle.clone();
    registry.register::<GetArtifactsTimelineEvents, _, _>(Access::Any, move |call| {
        let (h, query, cancel) = (h.clone(), parse_query(&call.request.path), call.cancel.clone());
        async move {
            let store = h.store()?.clone();
            store.settled().await;
            let scope = scope_of(&query)?;
            Ok(followed_artifacts(store.clone(), move || timeline_json(&store, &scope, 200, None), cancel))
        }
    });

    let h = handle.clone();
    registry.register::<get_kuvo_artifacts_storage::Spec, _, _>(Access::Any, move |_| {
        let h = h.clone();
        async move {
            let store = h.store()?;
            store.settled().await;
            Ok(RouteReply::json_as_kept::<200>(json!(store.storage().map_err(open_refusal)?)))
        }
    });

    let h = handle.clone();
    registry.register::<post_kuvo_artifacts_storage::Spec, _, _>(Access::Any, move |call| {
        let (h, raw) = (h.clone(), call.request.body.clone());
        async move {
            let store = h.store()?;
            store.settled().await;
            let given = parse_json_body(&raw);
            let budget = given.get("budget").and_then(Value::as_f64).filter(|b| b.is_finite() && *b >= 0.0)
                .ok_or_else(|| Refusal::new(StatusCode::BAD_REQUEST, "Say the budget for older versions, in bytes (budget)."))?;
            let current = store.storage().map_err(open_refusal)?;
            if given.get("was").is_some_and(|w| w.as_f64() != Some(current.budget as f64))
                || given.get("wasOlder").is_some_and(|w| w.as_f64() != Some(current.older as f64))
            {
                return Err(Refusal::new(StatusCode::CONFLICT, "It changed since you read it."));
            }
            let confirmed = given.get("confirmed").and_then(Value::as_bool) == Some(true);
            match store.set_budget(budget.floor() as u64, confirmed) {
                Ok(Some(msg)) => Err(Refusal::new(StatusCode::BAD_REQUEST, msg)),
                Ok(None) => Ok(RouteReply::json_as_kept::<200>(json!(store.storage().map_err(open_refusal)?))),
                Err(StoreError::UnsupportedFormat(msg)) => Err(unsupported_refusal(msg)),
                Err(err) => Err(Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, err.to_string())),
            }
        }
    });

    let h = handle.clone();
    registry.register::<post_kuvo_artifacts_storage_clear::Spec, _, _>(Access::Any, move |call| {
        let (h, raw) = (h.clone(), call.request.body.clone());
        async move {
            let store = h.store()?;
            store.settled().await;
            let given = parse_json_body(&raw);
            let current = store.storage().map_err(open_refusal)?;
            if given.get("was").is_some_and(|w| w.as_f64() != Some(current.older as f64)) {
                return Err(Refusal::new(StatusCode::CONFLICT, "It changed since you read it."));
            }
            let before_iso = given.get("before").and_then(Value::as_f64).filter(|v| v.is_finite())
                .and_then(|s| jiff::Timestamp::from_millisecond((s * 1000.0) as i64).ok())
                .map(super::store::stamp);
            let cleared = store.clear_older(before_iso.as_deref()).map_err(open_refusal)?;
            let mut obj = serde_json::to_value(store.storage().map_err(open_refusal)?).unwrap();
            obj.as_object_mut().unwrap().insert("cleared".into(), json!(cleared));
            Ok(RouteReply::json_as_kept::<200>(obj))
        }
    });

    let h = handle.clone();
    registry.register::<get_kuvo_artifacts_id::Spec, _, _>(Access::Any, move |call| {
        let (h, id) = (h.clone(), decode_param(call.param("id").unwrap_or("")));
        async move {
            let store = h.store()?;
            store.settled().await;
            let artifact = recorded_artifact(store, &id).await?;
            let checked = store.check_gone(&artifact.id).await.unwrap_or(artifact);
            Ok(RouteReply::json_as_kept::<200>(client_artifact(&checked, store)))
        }
    });

    let h = handle.clone();
    registry.register::<post_kuvo_artifacts_id_pin::Spec, _, _>(Access::Any, move |call| {
        let (h, id, raw) = (h.clone(), decode_param(call.param("id").unwrap_or("")), call.request.body.clone());
        async move {
            let store = h.store()?;
            store.settled().await;
            let artifact = recorded_artifact(store, &id).await?;
            let given = parse_json_body(&raw);
            let pinned = given.get("pinned").and_then(Value::as_bool)
                .ok_or_else(|| Refusal::new(StatusCode::BAD_REQUEST, "Say whether it's pinned (pinned)."))?;
            let note = given.get("note").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
            let changed = store.pin(&artifact.id, pinned.then_some((PinBy::You, note))).await
                .ok_or_else(|| Refusal::new(StatusCode::CONFLICT, "It couldn't be kept now. Try again in a moment."))?;
            Ok(RouteReply::json_as_kept::<200>(client_artifact(&changed, store)))
        }
    });

    let h = handle.clone();
    registry.register::<post_kuvo_artifacts_id_restore::Spec, _, _>(Access::Any, move |call| {
        let (h, id, raw) = (h.clone(), decode_param(call.param("id").unwrap_or("")), call.request.body.clone());
        async move {
            let store = h.store()?;
            store.settled().await;
            let artifact = recorded_artifact(store, &id).await?;
            let version = parse_json_body(&raw).get("version").and_then(Value::as_f64)
                .filter(|v| v.is_finite() && v.fract() == 0.0 && *v >= 0.0)
                .map(|v| v as u64)
                .ok_or_else(|| Refusal::new(StatusCode::BAD_REQUEST, "Say which version to put back (version)."))?;
            let restored = store.restore(&artifact.id, version, None).await
                .map_err(|msg| Refusal::new(StatusCode::CONFLICT, msg))?;
            Ok(RouteReply::json_as_kept::<200>(client_artifact(&restored, store)))
        }
    });

    let h = handle.clone();
    registry.register::<get_kuvo_artifacts_id_versions_n::Spec, _, _>(Access::Any, move |call| {
        let (h, id, n_raw, query) = (
            h.clone(),
            decode_param(call.param("id").unwrap_or("")),
            decode_param(call.param("n").unwrap_or("")),
            parse_query(&call.request.path),
        );
        async move {
            let store = h.store()?;
            // (A picture still waiting to be recorded is read as it is, at once.)
            let artifact = match store.waiting(&id) {
                Some(artifact) => artifact,
                None => find_artifact(store, &id)?,
            };
            let (n, version) = find_version(&artifact, &n_raw)?;
            let bytes = if query.get("preview").map(String::as_str) == Some("1")
                || version.via.iter().any(|via| via == "attachment") {
                store.image_preview(&artifact.id, n).await.flatten()
            } else {
                store.bytes(&artifact.id, n).flatten()
            }
            .ok_or_else(|| Refusal::new(StatusCode::GONE, not_kept(version)))?;
            Ok(bytes_reply(&artifact.mime, bytes, false))
        }
    });

    let h = handle.clone();
    registry.register::<get_kuvo_artifacts_id_versions_n_changes::Spec, _, _>(Access::Any, move |call| {
        let (h, id, n_raw, query) = (
            h.clone(),
            decode_param(call.param("id").unwrap_or("")),
            decode_param(call.param("n").unwrap_or("")),
            parse_query(&call.request.path),
        );
        async move {
            let store = h.store()?;
            store.settled().await;
            let artifact = recorded_artifact(store, &id).await?;
            let (n, version) = find_version(&artifact, &n_raw)?;
            let from = match query.get("from") {
                Some(raw) => raw.parse::<u64>().ok().and_then(|m| artifact.versions.iter().find(|v| v.n == m)),
                None => artifact.versions.iter().rev().find(|v| v.n < n),
            };
            if version.reason.is_some_and(NoCopy::is_private) {
                return Err(Refusal::new(StatusCode::GONE, not_kept(version)));
            }
            if let Some(patch) = &version.patch {
                return Ok(RouteReply::json_as_kept::<200>(json!({
                    "style": "lines", "patch": patch,
                    "added": version.lines.as_ref().map_or(0, |l| l.added),
                    "removed": version.lines.as_ref().map_or(0, |l| l.removed),
                    "from": from.map(|v| v.n), "to": n,
                })));
            }
            if !is_text(&artifact.mime) {
                let style = if artifact.kind == Kind::Image || artifact.mime == "application/pdf" { "pair" } else { "none" };
                return Ok(RouteReply::json_as_kept::<200>(json!({ "style": style, "from": from.map(|v| v.n), "to": n })));
            }
            let read_v = |v: &Version| if v.status == VersionStatus::Deleted { Some(Vec::new()) } else { store.bytes(&artifact.id, v.n).flatten() };
            let after = read_v(version);
            let before = from.map_or_else(|| Some(Vec::new()), read_v);
            let (Some(before_bytes), Some(after_bytes)) = (before, after) else {
                let msg = if version.kept { "The version before isn't kept, so what changed can't be shown." } else { not_kept(version) };
                return Err(Refusal::new(StatusCode::GONE, msg));
            };
            let mut diff = serde_json::to_value(changes(
                &String::from_utf8_lossy(&before_bytes),
                &String::from_utf8_lossy(&after_bytes),
                is_prose(&artifact.path),
            )).unwrap();
            if let Some(obj) = diff.as_object_mut() {
                obj.insert("from".into(), from.map_or(Value::Null, |v| Value::from(v.n)));
                obj.insert("to".into(), Value::from(n));
            }
            Ok(RouteReply::json_as_kept::<200>(diff))
        }
    });

    let (h, p) = (handle.clone(), peers.clone());
    registry.register::<get_kuvo_setup_outputs::Spec, _, _>(Access::Any, move |call| {
        let (h, p, query) = (h.clone(), p.clone(), parse_query(&call.request.path));
        async move {
            let shown = shown_outputs(&query)?;
            let state = build_setup_outputs(&h, p.as_deref(), &shown).await
                .ok_or_else(|| Refusal::new(StatusCode::SERVICE_UNAVAILABLE, "The outputs aren't ready yet."))?;
            Ok(RouteReply::json_as_kept::<200>(state))
        }
    });

    registry.register::<get_kuvo_setup_outputs_events::Spec, _, _>(Access::Any, move |call| {
        let (h, p, query, cancel) = (handle.clone(), peers.clone(), parse_query(&call.request.path), call.cancel.clone());
        async move {
            let shown = shown_outputs(&query)?;
            let local_rx = match &h { ArtifactHandle::Ready(store) => Some(store.subscribe()), _ => None };
            let peer_rx = p.as_ref().map(|peers| peers.changes());
            let deadlines = p.clone();
            let watch_handle = h.clone();
            let watch_session = shown.session.is_some();
            Ok(merged_ndjson::<get_kuvo_setup_outputs_events::Spec, _, _, _>(
                local_rx,
                peer_rx,
                cancel,
                move || {
                    let (h, p, shown) = (h.clone(), p.clone(), shown.clone());
                    async move { build_setup_outputs(&h, p.as_deref(), &shown).await }
                },
                move || deadlines.as_deref().and_then(OutputsPeers::next_change),
                move |sources, _| {
                    if watch_session && let ArtifactHandle::Ready(store) = &watch_handle {
                        sources.set_targets(Vec::new(), vec![(store.attachment_root(), true)]);
                    }
                },
                None,
            ))
        }
    });
}

fn followed_artifacts<R>(
    store: ArtifactStore,
    read: impl Fn() -> Value + Send + 'static,
    cancel: CancellationToken,
) -> RouteReply<R>
where
    R: JsonStatus<200>,
    <R as JsonStatus<200>>::Body: serde::de::DeserializeOwned,
{
    let stream = stream::unfold(
        (store.subscribe(), read, cancel, None::<String>, true),
        |(mut rx, read, cancel, mut last, first)| async move {
            loop {
                if cancel.is_cancelled() { return None; }
                if !first {
                    tokio::select! {
                        () = cancel.cancelled() => return None,
                        res = rx.recv() => if matches!(res, Err(broadcast::error::RecvError::Closed)) { return None; }
                    }
                    tokio::select! {
                        () = cancel.cancelled() => return None,
                        () = timer_fires::sleep(Timer::ArtifactsFollow, Duration::from_millis(100)) => {}
                    }
                    while rx.try_recv().is_ok() {}
                }
                let value = read();
                let line = serde_json::to_string(&value).unwrap_or_default();
                if last.as_deref() != Some(line.as_str()) {
                    last = Some(line);
                    let item = serde_json::from_value(value).map_err(std::io::Error::other).and_then(JsonLine::<R, 200>::new);
                    return Some((item, (rx, read, cancel, last, false)));
                }
                if first { return None; }
            }
        },
    );
    let mut reply = RouteReply::ndjson::<200>(stream);
    reply.headers_mut().insert(CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    reply
}

pub fn local_output_copy(store: &ArtifactStore, sessions: Option<&[String]>) -> Vec<PeerOutputRow> {
    store.session_outputs(sessions).into_iter().map(row_of).collect()
}

fn row_of(s: Summary) -> PeerOutputRow {
    PeerOutputRow {
        id: s.header.id,
        path: s.header.path,
        name: s.header.name,
        kind: s.header.kind,
        mime: s.header.mime,
        gone: s.header.gone.as_deref().and_then(parse_seconds),
        updated: parse_seconds(&s.header.updated),
        pinned: s.header.pinned.is_some(),
        latest: PeerOutputLatest {
            n: s.latest.n,
            hash: s.latest.hash,
            size: Some(s.latest.size),
            reason: s.latest.reason.map(|r| serde_json::to_value(r).unwrap().as_str().unwrap().to_owned()),
        },
        sessions: s.header.where_.sessions,
    }
}

/// Where a row stands in the setup's outputs: pinned first, then the latest changed, then by
/// its row id (`<computer>:<artifact>`) and computer. With a kind filter, ignore pinning.
pub type OutputOrder = (i64, f64, String, String);

pub fn order_of(row: &PeerOutputRow, computer: &str, kind: Option<Kind>) -> OutputOrder {
    (i64::from(kind.is_none() && row.pinned), row.updated.unwrap_or(0.0), format!("{computer}:{}", row.id), computer.to_owned())
}

/// Whether every one of `words` is in its path, in any case.
fn has_words(row: &PeerOutputRow, words: &[String]) -> bool {
    let path = row.path.to_lowercase();
    words.iter().all(|word| path.contains(word.as_str()))
}

fn words_of(words: Option<&str>) -> Vec<String> {
    words.map(|w| w.split_whitespace().map(str::to_lowercase).collect()).unwrap_or_default()
}

/// This computer's page for `ask`: its outputs filtered and ordered here, the first
/// `limit` after `ask.before`, and whether there are more.
pub fn outputs_page(store: &ArtifactStore, ask: &OutputsAsk, limit: usize) -> std::io::Result<OutputsPage> {
    let words = words_of(ask.words.as_deref());
    // Start at the beginning so aliases are deduplicated across page boundaries,
    // and counts describe the selection, not the remainder after the cursor.
    let (mut rows, mut more, mut total, mut image_total) = (Vec::new(), false, 0, 0);
    store.ordered_outputs(ask.sessions.as_deref(), &words, ask.kind, |summary| {
        let row = row_of(summary);
        total += 1;
        if matches_output_kind(Kind::Image, row.kind, &row.name) { image_total += 1; }
        let after = ask.before.as_ref().is_none_or(|before| compare_output_order(&order_of(&row, &ask.computer, ask.kind), before).is_gt());
        if after {
            if rows.len() == limit { more = true; } else { rows.push(row); }
        }
    })?;
    Ok(OutputsPage { artifacts: rows, more, total: Some(total), image_total: Some(image_total) })
}

/// A page for `ask` of rows a computer sent whole (an older computer's copy of its outputs, until
/// every computer answers for its own): filtered and ordered here, as that computer would.
pub fn page_of_rows(rows: Vec<PeerOutputRow>, ask: &OutputsAsk, limit: usize) -> OutputsPage {
    let words = words_of(ask.words.as_deref());
    let mut rows: Vec<(OutputOrder, PeerOutputRow)> = rows.into_iter()
        .filter(|row| ask.sessions.as_ref().is_none_or(|sessions| row.sessions.iter().any(|s| sessions.contains(s))))
        .filter(|row| ask.kind.is_none_or(|kind| matches_output_kind(kind, row.kind, &row.name)) && has_words(row, &words))
        .map(|row| (order_of(&row, &ask.computer, ask.kind), row))
        .collect();
    let total = rows.len();
    let image_total = rows.iter().filter(|(_, row)| matches_output_kind(Kind::Image, row.kind, &row.name)).count();
    rows.retain(|(order, _)| ask.before.as_ref().is_none_or(|before| compare_output_order(order, before).is_gt()));
    rows.sort_by(|(a, _), (b, _)| compare_output_order(a, b));
    let more = rows.len() > limit;
    rows.truncate(limit);
    OutputsPage { artifacts: rows.into_iter().map(|(_, row)| row).collect(), more, total: Some(total), image_total: Some(image_total) }
}

fn parse_outputs_before(raw: Option<&str>) -> Option<OutputOrder> {
    let bytes = URL_SAFE_NO_PAD.decode(raw?).ok()?;
    let arr = serde_json::from_slice::<Value>(&bytes).ok()?.as_array()?.clone();
    if arr.len() != 4 { return None; }
    Some((arr[0].as_i64()?, arr[1].as_f64()?, arr[2].as_str()?.to_owned(), arr[3].as_str()?.to_owned()))
}

fn compare_output_order(a: &OutputOrder, b: &OutputOrder) -> std::cmp::Ordering {
    b.0.cmp(&a.0).then_with(|| b.1.total_cmp(&a.1)).then_with(|| b.2.cmp(&a.2)).then_with(|| b.3.cmp(&a.3))
}

/// What the setup's outputs are asked to show: a conversation's (`session`), those with some
/// words in their path (`q`), or both; after `before`.
#[derive(Clone, Debug)]
struct ShownOutputs {
    session: Option<String>,
    words: Option<String>,
    kind: Option<Kind>,
    limit: usize,
    before: Option<OutputOrder>,
}

fn shown_outputs(query: &BTreeMap<String, String>) -> Result<ShownOutputs, Refusal> {
    let session = query.get("session").filter(|s| !s.is_empty());
    let valid = |session: &String| session.strip_prefix("ses_").is_some_and(|r| {
        !r.is_empty() && r.len() <= 95 && r.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    });
    let words = query.get("q").map(|q| q.trim().chars().take(200).collect::<String>()).filter(|q| !q.is_empty());
    if session.is_some_and(|s| !valid(s)) || session.is_none() && words.is_none() {
        return Err(Refusal::new(StatusCode::BAD_REQUEST, "Choose a conversation."));
    }
    let kind = match query.get("kind") {
        Some(kind) if kind == "picture" => Some(Kind::Image),
        Some(kind) => Some(Kind::parse(kind).ok_or_else(|| Refusal::new(StatusCode::BAD_REQUEST, "Choose an output kind."))?),
        None => None,
    };
    Ok(ShownOutputs {
        kind,
        limit: if kind.is_some() { parse_limit(query).min(OUTPUTS_PAGE) } else { OUTPUTS_PAGE },
        session: session.cloned(),
        words,
        before: parse_outputs_before(query.get("before").map(String::as_str)),
    })
}

fn conversation_sessions(root: &str, peers: Option<&dyn OutputsPeers>) -> Vec<String> {
    let children = peers.map(OutputsPeers::children).unwrap_or_default();
    let (mut sessions, mut queue) = (vec![root.to_owned()], vec![root.to_owned()]);
    let mut seen = HashSet::from([root.to_owned()]);
    while let Some(s) = queue.pop() {
        for child in children.get(&s).into_iter().flatten() {
            if seen.insert(child.clone()) {
                sessions.push(child.clone());
                queue.push(child.clone());
            }
        }
    }
    sessions
}

/// The setup's outputs as asked: this computer's own, and each other computer's page, asked of
/// it now (nothing is copied ahead). One that should have answered and didn't is named in
/// `computers`, with words that say so; what's listed never stands for the whole when it isn't.
async fn build_setup_outputs(handle: &ArtifactHandle, peers: Option<&dyn OutputsPeers>, shown: &ShownOutputs) -> Option<Value> {
    let sessions = shown.session.as_ref().map(|root| conversation_sessions(root, peers));
    let (local_id, local_name) = peers.map_or_else(|| ("here".to_owned(), "this computer".to_owned()), OutputsPeers::local);
    let ask = OutputsAsk { sessions, words: shown.words.clone(), kind: shown.kind, before: shown.before.clone(), computer: local_id.clone() };
    let here = match handle {
        ArtifactHandle::Ready(store) if store.ensure_history().is_ok() => {
            // (Off the runtime's threads: a search reads the whole record.)
            let (store, local) = (store.clone(), ask.clone());
            if store.find_output_pictures(local.sessions.as_deref()).await.is_err() { None }
            else { tokio::task::spawn_blocking(move || outputs_page(&store, &local, OUTPUTS_PAGE)).await.ok().and_then(Result::ok) }
        }
        _ => None,
    };
    let asked = match peers { Some(peers) => peers.ask(&ask).await, None => Vec::new() };
    if here.is_none() && asked.is_empty() { return None; }

    let mut rows: Vec<(OutputOrder, Value)> = Vec::new();
    let mut more = false;
    let mut computers = Vec::new();
    let (mut total, mut image_total) = (Some(0usize), Some(0usize));
    let mut add_page = |page: &OutputsPage, id: &str, name: &str, here: bool| {
        more |= page.more;
        // An old peer's first, complete page is also enough to know its count.
        let complete = shown.before.is_none() && !page.more;
        total = total.zip(page.total.or_else(|| complete.then_some(page.artifacts.len()))).map(|(a, b)| a + b);
        image_total = image_total.zip(page.image_total.or_else(|| complete.then(|| page.artifacts.iter()
            .filter(|row| matches_output_kind(Kind::Image, row.kind, &row.name)).count()))).map(|(a, b)| a + b);
        for row in &page.artifacts {
            let mut computer = json!({ "id": id, "name": name });
            if here { computer["here"] = json!(true); }
            let ord = order_of(row, id, shown.kind);
            let mut latest = json!(row.latest);
            kuvo_protocol::display_words::size_fields(&mut latest);
            rows.push((ord.clone(), json!({
                "id": ord.2, "artifactId": row.id, "path": row.path, "name": row.name,
                "kind": row.kind, "shelf": shelf_of(row.kind, &row.name), "type": row.mime, "gone": row.gone,
                "updated": row.updated, "pinned": row.pinned, "latest": latest, "computer": computer, "away": false,
            })));
        }
    };
    match &here {
        Some(page) => {
            add_page(page, &local_id, &local_name, true);
            computers.push(json!({ "id": local_id, "name": local_name, "here": true, "state": "here" }));
        }
        None => computers.push(json!({ "id": local_id, "name": local_name, "here": true, "state": "failed",
            "message": format!("{local_name}’s outputs couldn’t be read. Try again in a moment.") })),
    }
    for peer in &asked {
        let (state, message) = match &peer.outputs {
            PeerOutputs::There(page) => { add_page(page, &peer.id, &peer.name, false); ("there", None) }
            PeerOutputs::Away(message) => ("away", Some(message)),
            PeerOutputs::Older(message) => ("older", Some(message)),
            PeerOutputs::Failed(message) => ("failed", Some(message)),
        };
        let mut computer = json!({ "id": peer.id, "name": peer.name, "state": state });
        if let Some(message) = message { computer["message"] = json!(message); }
        computers.push(computer);
    }
    rows.sort_by(|(a, _), (b, _)| compare_output_order(a, b));
    // (Each computer gave its first page: past the first `OUTPUTS_PAGE` of them all, the next
    // page asks each again from the last row shown.)
    let has_more = more || rows.len() > shown.limit;
    rows.truncate(shown.limit);
    let next = has_more.then(|| {
        rows.last().map(|(ord, _)| URL_SAFE_NO_PAD.encode(serde_json::to_vec(&json!([ord.0, ord.1, ord.2, ord.3])).unwrap()))
    }).flatten();
    let artifacts: Vec<Value> = rows.into_iter().map(|(_, v)| v).collect();
    let complete = computers.iter().all(|computer| matches!(computer["state"].as_str(), Some("here" | "there")));
    let mut result = json!({ "artifacts": artifacts, "next": next, "pendingComputers": [], "computers": computers });
    if complete {
        if let Some(total) = total { result["total"] = json!(total); }
        if let Some(image_total) = image_total { result["imageTotal"] = json!(image_total); }
    }
    Some(result)
}

fn parse_limit(query: &BTreeMap<String, String>) -> usize {
    query.get("limit").and_then(|s| s.parse::<f64>().ok())
        .filter(|n| n.is_finite() && *n > 0.0)
        .map_or(200, |n| (n as usize).clamp(1, 500))
}

fn scope_of(query: &BTreeMap<String, String>) -> Result<Scope, Refusal> {
    let get = |k: &str| query.get(k).filter(|s| !s.is_empty()).cloned();
    let scope = Scope {
        session: get("session"),
        bot: get("bot"),
        group: get("group"),
        project: get("project"),
        kind: match get("kind") {
            Some(k) => Some(Kind::parse(&k).ok_or_else(|| Refusal::new(StatusCode::BAD_REQUEST, format!("There's no kind called {k}.")))?),
            None => None,
        },
        pinned: (query.get("pinned").map(String::as_str) == Some("1")).then_some(true),
        by: get("by"),
    };
    let named = [scope.session.is_some(), scope.bot.is_some(), scope.group.is_some(), scope.project.is_some()]
        .into_iter().filter(|&b| b).count();
    if named != 1 {
        return Err(Refusal::new(StatusCode::BAD_REQUEST, "Say whose: one of session, bot, group or project."));
    }
    Ok(scope)
}

fn client_version(version: &Version) -> Value {
    let mut val = serde_json::to_value(version).unwrap();
    val["at"] = parse_seconds(&version.at).map_or(Value::Null, Value::from);
    kuvo_protocol::display_words::size_fields(&mut val);
    val
}

fn client_header(header: &ArtifactHeader, store: &ArtifactStore) -> Map<String, Value> {
    let mut val = serde_json::to_value(header).unwrap();
    let obj = val.as_object_mut().unwrap();
    obj.insert("restorable".into(), json!(store.can_restore(header)));
    obj.insert("updated".into(), parse_seconds(&header.updated).map_or(Value::Null, Value::from));
    obj.insert("gone".into(), header.gone.as_deref().and_then(parse_seconds).map_or(Value::Null, Value::from));
    if let Some(shown) = &header.shown {
        obj.insert("shown".into(), parse_seconds(shown).map_or(Value::Null, Value::from));
    }
    obj.insert("pinned".into(), match &header.pinned {
        Some(pinned) => {
            let mut p = json!({ "by": pinned.by, "at": parse_seconds(&pinned.at) });
            if let Some(note) = &pinned.note { p["note"] = json!(note); }
            p
        }
        None => Value::Null,
    });
    std::mem::take(obj)
}

pub(crate) fn client_summary(summary: &Summary, store: &ArtifactStore) -> Value {
    let mut obj = client_header(&summary.header, store);
    obj.insert("versions".into(), json!(summary.versions));
    obj.insert("latest".into(), client_version(&summary.latest));
    Value::Object(obj)
}

pub(crate) fn client_artifact(artifact: &Artifact, store: &ArtifactStore) -> Value {
    let mut obj = client_header(&artifact.header, store);
    obj.insert("versions".into(), Value::Array(artifact.versions.iter().map(client_version).collect()));
    Value::Object(obj)
}

fn list_json(store: &ArtifactStore, scope: &Scope, limit: usize, before: Option<&str>) -> Value {
    let (artifacts, next) = store.list(scope, limit, before);
    json!({ "artifacts": artifacts.iter().map(|s| client_summary(s, store)).collect::<Vec<_>>(), "next": next })
}

fn timeline_json(store: &ArtifactStore, scope: &Scope, limit: usize, before: Option<&str>) -> Value {
    let (entries, next) = store.timeline(scope, limit, before);
    let items: Vec<Value> = entries.iter().map(|(h, v)| {
        json!({ "artifact": Value::Object(client_header(h, store)), "version": client_version(v) })
    }).collect();
    json!({ "entries": items, "next": next })
}

fn not_kept(version: &Version) -> &'static str {
    if version.status == VersionStatus::Deleted { return "It was deleted then."; }
    match version.reason {
        Some(NoCopy::Secret) => "It looks like it holds a secret, so no copy is kept.",
        Some(NoCopy::Ignored) => "Git ignores it, so no copy is kept.",
        Some(NoCopy::Git) => "Git keeps this file's history: see it in Changes.",
        Some(NoCopy::TooBig) => "It's too big to keep a copy of.",
        Some(NoCopy::LowDisk) => "The disk was nearly full, so no copy was kept.",
        _ => "That version is no longer kept.",
    }
}
