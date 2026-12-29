//! Register the resident's peer reads and desktop grant routes with the common dispatcher.

use std::{collections::HashMap, io};

use futures_util::stream;
use http::StatusCode;
use kuvo_engine::Beside;
use kuvo_protocol::{
    JsonStatus,
    gate::{self, Compatibility},
    json::{BoolLiteral, Null, Nullable},
    routes::{types::*, *},
};
use kuvo_os::timer_fires::{self, Timer};
use kuvo_server::{Access, Caller, JsonLine, Refusal, Registry, RouteReply, Transport};
use kuvo_wire::keys::encode;
use serde_json::{Number, json};

use crate::{
    attention, conversation,
    devices::{self, Devices},
    directory::RecordScope,
    lists::{self, Origin, Place, SessionAction},
    reach::{Millis, Standing},
    setup_lists::{Reader, View},
};

pub const FEATURES: &[&str] = &[
    "attention",
    "computers",
    // (`kuvo/computers/stale`: the quiet line of a page whose computer isn't answering, #994.)
    "computers.stale",
    crate::setup_lists::read_marks::FEATURE,
    "sandbox.work",
    crate::manage::MANAGE_FEATURE,
    crate::manage::RELAY_LEASE_FEATURE,
    crate::session_follow::FEATURE,
    "line.merged-notices",
    crate::setup_lists::ARCHIVE_FEATURE,
    "line.merged-sessions",
    // (`kuvo/setup/sessions/list/events?changes=rows`: only the rows changed, #5346.)
    "line.merged-sessions.changes",
    crate::lists::SUB_SESSIONS_FEATURE,
    crate::lists::MODELS_FEATURE,
    crate::lists::BY_BOTS_FEATURE,
    "line.merged-waiting",
    "line.setup-lists",
    "line.pending-computers",
    "notices",
    "notices.retained",
    "phones",
    "sessions.location",
    // (`kuvo/sessions/:session/open`: where it is, its newest page, whether it runs and its parts
    // in one answer, #5300.)
    crate::open::FEATURE,
    // COMPAT(2027-03-11): (Heard from a computer still on an older version: what's shown of its items until it has
    // sent them to the main, #5340.)
    // Goes when all supported peers, clients and rollback releases use the replacement.
    crate::WORK_QUEUE_SNAPSHOTS,
    crate::WORK_QUEUE_MAIN,
    crate::WORK_QUEUE_STEPS,
    crate::WORK_QUEUE_RECOVERY,
    crate::WORK_QUEUE_MOVE,
    "work-queue.forward",
    "work-queue.attachments",
    "work-queue.labels.restore",
    "work-queue.labels.restore.preview",
];

const NOT_READY: &str = "The session list isn’t ready.";
const WAITING_NOT_READY: &str = "The waiting counts aren’t ready yet.";
const ENGINE_NOT_READY: &str = "The coding agents on this computer aren’t ready yet.";
const CONVERSATION_NOT_READY: &str = "The conversation’s engine isn’t answering.";
const CONVERSATION_GONE: &str = "That conversation isn’t there any more.";

/// Plan service IDs and their display titles, grouped by the owning computer.
pub type LimitServices = std::collections::BTreeMap<String, Vec<(String, String)>>;

#[derive(Clone)]
pub struct ComputerLimits {
    read: std::sync::Arc<dyn Fn() -> LimitServices + Send + Sync>,
    changes: tokio::sync::watch::Receiver<u64>,
}
impl ComputerLimits {
    pub fn new(read: impl Fn() -> LimitServices + Send + Sync + 'static, changes: tokio::sync::watch::Receiver<u64>) -> Self {
        Self { read: std::sync::Arc::new(read), changes }
    }
    fn listed(source: Option<&Self>) -> LimitServices {
        source.map(|source| (source.read)()).unwrap_or_default()
    }
}

/// Rental records come from the account owner, not from the desktop.
pub type RentalRead = std::sync::Arc<dyn Fn() -> Option<Vec<GetKuvoComputersStatus200ComputersItemSandbox>> + Send + Sync>;

/// How many messages this box keeps for each computer until it answers, by its key.
pub type WaitingRead = std::sync::Arc<dyn Fn() -> futures_util::future::BoxFuture<'static, HashMap<String, usize>> + Send + Sync>;

pub fn register(
    registry: &mut Registry,
    peers: Reader,
    devices: Devices,
    follows: crate::session_follow::Follows,
    listing: impl Fn() -> crate::manage::Listing
    + Clone
    + Send
    + Sync
    + 'static,
    // The list is read, not followed: somebody opened it.
    shown: impl Fn() + Send + Sync + 'static,
    limits: Option<ComputerLimits>,
    rentals: Option<RentalRead>,
    waiting: Option<WaitingRead>,
) {
    crate::moves::register(registry, &peers);
    follow::<get_kuvo_setup_sessions_events::Spec>(
        registry,
        &peers,
        |view, now| Some(view.sessions(now)),
        None,
    );
    // (Each follower keeps the list, and is told what changed; with `changes=rows`, only the
    // rows changed, #5346.)
    follow_merged::<get_kuvo_setup_sessions_list_events::Spec>(registry, &peers, Some(ENGINE_NOT_READY), false, sidebar_line);
    follow::<get_kuvo_setup_waiting_events::Spec>(
        registry,
        &peers,
        |view, now| Some(view.waiting(now)),
        None,
    );
    follow::<get_kuvo_setup_queues_events::Spec>(
        registry,
        &peers,
        |view, now| Some(view.queues(now)),
        None,
    );
    follow::<get_kuvo_setup_runs_on_events::Spec>(
        registry,
        &peers,
        |view, now| Some(view.runs_on(now)),
        None,
    );
    follow_merged::<get_kuvo_setup_waiting_counts_events::Spec>(registry, &peers, Some(WAITING_NOT_READY), true, |merged, view, now, _| {
        match merged.next(view, now) {
            lists::Next::Unlisted => None,
            _ => merged.waiting_counts(view, now),
        }
    });
    // (The bell as the device hides it, by its Notifications settings: `hide`, #5619.)
    follow_asked::<get_kuvo_setup_notices_events::Spec, _>(
        registry,
        &peers,
        |path| {
            let hidden = crate::notices::Hidden::of(query(path, "hide").as_deref());
            move |view: &View, now| Some(view.merged_notices_hiding(now, &hidden))
        },
        None,
        None,
        None,
        // (Its rows' times said again as they change: "2m ago", then "3m ago".)
        Some(crate::notices::bell_words_change),
    );
    follow::<get_kuvo_notices_events::Spec>(
        registry,
        &peers,
        |view, now| Some(view.notices(now)),
        None,
    );
    let listed = listing.clone();
    let plan_services = limits.clone();
    let cloud = rentals.clone();
    let wake = follows.clone();
    let poll = cloud.is_some().then_some(std::time::Duration::from_secs(10));
    follow_with_changes::<get_kuvo_computers_events::Spec>(
        registry,
        &peers,
        move |view, now| Some(computers(view, now, listed(), &ComputerLimits::listed(plan_services.as_ref()), read_rentals(cloud.as_ref()).as_deref(), &wake)),
        None,
        limits.as_ref().map(|source| source.changes.clone()),
        poll,
        Some(computer_words_change),
    );
    read::<get_kuvo_notices::Spec>(registry, &peers, NOT_READY, |view, now| Some(view.notices(now)));
    let state = peers.clone();
    let reach_again = follows.clone();
    registry.register::<post_kuvo_computers_key_connect::Spec, _, _>(
        Access::DesktopOrPaired,
        move |call| {
            let state = state.clone();
            let follows = reach_again.clone();
            async move {
                let key = call.param("key").unwrap_or_default();
                if let Some(target) = kuvo_wire::keys::decode_exact::<32>(key) {
                    let work = query(&call.request.path, "wait").as_deref() == Some("work");
                    let ready = if work {
                        follows.prepare_work(target).await?
                    } else {
                        follows.request_wake(target, true).await
                    };
                    if ready {
                        return Ok(RouteReply::json::<202>(serde_json::from_value(json!({})).expect("an empty answer fits the route")));
                    }
                    // A refused wake can't be retried by a relay reconnect.
                    if let Some(crate::ownership::WakeStatus::Retry) = follows.wake_status(target) {
                        return Err(Refusal::json(StatusCode::SERVICE_UNAVAILABLE,
                            json!({"reason":"wakeFailed","message":"Couldn’t wake the sandbox."})));
                    }
                }
                connect(&state.view(), state.now(), key, follows.reach_again()).await
            }
        },
    );
    // The quiet line of a page showing a computer's data while it isn't answering (#994): this
    // box knows which are away, and words it (`stale.rs`).
    let (state, wake, listed, plan_services, cloud) = (peers.clone(), follows.clone(), listing.clone(), limits.clone(), rentals.clone());
    registry.register::<get_kuvo_computers_stale::Spec, _, _>(Access::Any, move |call| {
        let view = state.view();
        let now = state.now();
        let rows = computers(&view, now, listed(), &ComputerLimits::listed(plan_services.as_ref()), read_rentals(cloud.as_ref()).as_deref(), &wake).computers;
        let waiting = waiting.as_ref().map(|waiting| waiting());
        async move {
            let waiting = match waiting { Some(waiting) => waiting.await, None => HashMap::new() };
            stale_lines(&call.request.path, &rows, &waiting, now).map(RouteReply::json_as_kept::<200>)
        }
    });
    let wake = follows.clone();
    read::<get_kuvo_computers::Spec>(registry, &peers, NOT_READY, move |view, now| {
        shown();
        Some(computers(view, now, listing(), &ComputerLimits::listed(limits.as_ref()), read_rentals(rentals.as_ref()).as_deref(), &wake))
    });
    read::<get_kuvo_setup_waiting_counts::Spec>(registry, &peers, WAITING_NOT_READY, View::waiting_counts);

    let (state, checks) = (peers.clone(), follows.clone());
    registry.register::<get_kuvo_sessions_session_location::Spec, _, _>(Access::Any, move |call| {
        let (state, checks) = (state.clone(), checks.clone());
        async move {
            let id = call.param("session").unwrap_or_default().to_owned();
            let with_tools = query(&call.request.path, "tools").as_deref() == Some("1");
            let locate = |computer| location(&state, &id, with_tools, computer);
            let missing = match locate(None).await {
                Err(error) if error.status() == StatusCode::NOT_FOUND => error,
                result => return result.map(RouteReply::json::<200>),
            };
            // Confirm a negative lookup on the computer named by the caller. Unlike open,
            // this route has no page read of its own to verify the address.
            let Some(key) = query(&call.request.path, "computer") else { return Err(missing) };
            let answer = locate(Some(&key)).await?;
            let checked = checks.read(call.dispatcher(), &call.request.caller, &key, &id, Resource::Location, "").await;
            match checked.status {
                StatusCode::OK => Ok(RouteReply::json::<200>(answer)),
                StatusCode::NOT_FOUND => locate(None).await.map(RouteReply::json::<200>),
                _ => Err(Refusal::new(StatusCode::SERVICE_UNAVAILABLE, CONVERSATION_NOT_READY)),
            }
        }
    });
    let (state, opens) = (peers.clone(), follows.clone());
    registry.register::<get_kuvo_sessions_session_open::Spec, _, _>(Access::Any, move |call| {
        let (state, opens) = (state.clone(), opens.clone());
        async move {
            let session = call.param("session").unwrap_or_default().to_owned();
            let query = call.request.path.split_once('?').map_or("", |(_, query)| query).to_owned();
            let reply = crate::open::open(&state, &opens, call.dispatcher(), &call.request.caller, &session, &query).await;
            Ok(RouteReply::<get_kuvo_sessions_session_open::Spec>::forwarded(reply))
        }
    });
    use crate::session_follow::Resource;
    follow_route::<get_kuvo_peer_session_computer_session_location::Spec>(registry, &follows, Resource::Location);
    follow_route::<get_kuvo_peer_session_computer_session_session::Spec>(registry, &follows, Resource::Session);
    follow_route::<get_kuvo_peer_session_computer_session_messages::Spec>(registry, &follows, Resource::Messages);
    follow_route::<get_kuvo_peer_session_computer_session_events::Spec>(registry, &follows, Resource::Events);
    follow_route::<get_kuvo_peer_session_computer_session_queue::Spec>(registry, &follows, Resource::Queue);
    follow_route::<get_kuvo_peer_session_computer_session_queue_events::Spec>(registry, &follows, Resource::QueueEvents);
    follow_route::<get_kuvo_peer_session_computer_session_asks::Spec>(registry, &follows, Resource::Asks);
    follow_route::<get_kuvo_peer_session_computer_session_asks_events::Spec>(registry, &follows, Resource::AsksEvents);
    follow_route::<get_kuvo_peer_session_computer_session_suggestion_events::Spec>(registry, &follows, Resource::SuggestionEvents);
    register_devices(registry, devices);
    register_attention(registry);
}

/// A conversation on another computer, followed from here (or read here, for this one).
fn follow_route<R>(
    registry: &mut Registry,
    follows: &crate::session_follow::Follows,
    resource: crate::session_follow::Resource,
) where
    R: kuvo_protocol::RouteSpec<Body = ()> + Send + Sync + 'static,
{
    let follows = follows.clone();
    registry.register::<R, _, _>(Access::Any, move |call| {
        let follows = follows.clone();
        async move {
            let computer = call.param("computer").unwrap_or_default().to_owned();
            let session = call.param("session").unwrap_or_default().to_owned();
            let query = call
                .request
                .path
                .split_once('?')
                .map_or("", |(_, query)| query)
                .to_owned();
            let reply = follows
                .read(call.dispatcher(), &call.request.caller, &computer, &session, resource, &query)
                .await;
            Ok(RouteReply::<R>::forwarded(reply))
        }
    });
}

pub fn merged_project_page(
    peers: &Reader,
    project: &str,
    shown: usize,
    step: u32,
    listed: Beside,
) -> Option<get_kuvo_sessions_page::Status200> {
    lists::page_listed(&peers.view(), peers.now(), project, shown, step, listed)
}

/// `kuvo/computers/stale`: with `computer`, that computer's line from what the client saw
/// (`seen`, `since`, `tried`); without, a line for each computer this box knows is away, its data
/// from when it was last heard from. Times on the client's clock (`zone`).
fn stale_lines(path: &str, rows: &[GetKuvoComputersStatus200ComputersItem], waiting: &HashMap<String, usize>, now: Millis) -> Result<serde_json::Value, Refusal> {
    use crate::stale::{Asked, Known, Seen, line, zone_named};
    use GetKuvoComputersStatus200ComputersItemReach as Reach;
    let zone = zone_named(query(path, "zone").as_deref());
    let now = i64::try_from(now).unwrap_or(i64::MAX);
    let known = |row: &GetKuvoComputersStatus200ComputersItem| match row.reach {
        Reach::Away => Known::Offline,
        Reach::Connecting => Known::Connecting,
        Reach::Connected => Known::Answering,
    };
    let seen_of = |row: &GetKuvoComputersStatus200ComputersItem| row.last_seen.as_ref().and_then(|seen| seen.as_i64());
    let waits = |row: &GetKuvoComputersStatus200ComputersItem| waiting.get(&row.key).copied().unwrap_or_default();
    let lines: Vec<serde_json::Value> = match query(path, "computer") {
        Some(key) => {
            let row = rows.iter().find(|row| row.key == key && row.here != Some(BoolLiteral)).ok_or_else(|| Refusal::new(StatusCode::NOT_FOUND, "That isn’t one of your other computers."))?;
            let seen = query(path, "seen").as_deref().and_then(Seen::parse).ok_or_else(|| Refusal::new(StatusCode::BAD_REQUEST, "Say what was seen: failed, slow or never."))?;
            let since = query(path, "since").and_then(|since| since.parse::<f64>().ok()).filter(|since| since.is_finite() && *since > 0.).map(|since| since as i64);
            let tried = query(path, "tried").as_deref() == Some("1");
            // Never put a sleeping computer in the general list of offline ones.
            if let Some(line) = rented_line(row, seen, tried) {
                return Ok(json!({"lines": [line]}));
            }
            if says_itself(row) {
                return Ok(json!({"lines": []}));
            }
            vec![line(&Asked { key: &row.key, name: &row.name, seen, known: known(row), since, heard: seen_of(row), waiting: waits(row), tried, now, zone: &zone })]
        }
        None => rows
            .iter()
            .filter(|row| row.here != Some(BoolLiteral) && row.reach == Reach::Away && !says_itself(row))
            .map(|row| line(&Asked { key: &row.key, name: &row.name, seen: Seen::Failed, known: known(row), since: seen_of(row), heard: seen_of(row), waiting: waits(row), tried: false, now, zone: &zone }))
            .collect(),
    };
    Ok(json!({"lines": lines}))
}

/// How a rented computer that isn't answering stands, for the one line under its name on its page:
/// asleep, waking, or being reached. It can be edited on its last copy while it sleeps or wakes.
/// Where nothing of it was read (`detail`), when that shows. None: said as any other computer is.
fn rented_line(row: &GetKuvoComputersStatus200ComputersItem, seen: crate::stale::Seen, tried: bool) -> Option<serde_json::Value> {
    use GetKuvoComputersStatus200ComputersItemReach as Reach;
    use GetKuvoComputersStatus200ComputersItemSandboxState as RentalState;
    use crate::ownership::WakeStatus;
    let rental = row.sandbox.as_ref().filter(|rental| matches!(rental.state, RentalState::Ready | RentalState::Live | RentalState::RenewalFailed))?;
    let status = rental.bot_status.as_ref();
    let waking = status.filter(|status| !status.asleep);
    let name = &row.name;
    let missing = seen == crate::stale::Seen::Never;
    if !on_standby(row) && waking.is_none() {
        // (Reached again after a drop, or as it switches to a new version: nothing to press.)
        return (row.reach == Reach::Connecting).then(|| {
            let mut line = json!({ "computer": row.key, "name": name, "state": "connecting", "writes": false,
                "words": row.reach_titles.get("connecting").unwrap_or(&row.title) });
            if missing { line["detail"] = json!(format!("Shows once {name} is back.")); }
            line
        });
    }
    let failed = tried && waking.is_none();
    let words = match waking {
        Some(waking) => waking.words.clone(),
        None if failed => WakeStatus::Retry.words(name).1,
        None => {
            let stands = if status.is_some() { "Asleep" } else { "On standby" };
            if missing { stands.into() } else { format!("{stands} · Showing last known settings") }
        }
    };
    let mut line = json!({
        "computer": row.key, "name": name, "words": words, "writes": !missing,
        "state": if missing { "wake" } else { "standby" }, "retrying": WakeStatus::Starting.words(name).1,
    });
    if missing { line["detail"] = json!(format!("Shows once {name} is awake.")); }
    // (Looking never wakes it: what isn't here is asked for on purpose.)
    if failed { line["retry"] = json!("Retry"); } else if missing && waking.is_none() { line["retry"] = json!("Wake"); }
    Some(line)
}

pub(crate) fn query(path: &str, key: &str) -> Option<String> {
    form_urlencoded::parse(path.split_once('?')?.1.as_bytes())
        .find_map(|(name, value)| (name == key).then(|| value.into_owned()))
}

fn read<R>(
    registry: &mut Registry,
    peers: &Reader,
    not_ready: &'static str,
    snapshot: impl Fn(&View, Millis) -> Option<<R as JsonStatus<200>>::Body> + Send + Sync + 'static,
) where
    R: JsonStatus<200> + kuvo_protocol::RouteSpec<Body = ()> + 'static,
{
    let peers = peers.clone();
    registry.register::<R, _, _>(Access::Any, move |_| {
        std::future::ready(
            snapshot(&peers.view(), peers.now())
                .map(RouteReply::json::<200>)
                .ok_or_else(|| Refusal::new(StatusCode::SERVICE_UNAVAILABLE, not_ready)),
        )
    });
}

fn read_rentals(read: Option<&RentalRead>) -> Option<Vec<GetKuvoComputersStatus200ComputersItemSandbox>> {
    read.and_then(|read| read())
}

pub(crate) fn follow<R>(
    registry: &mut Registry,
    peers: &Reader,
    snapshot: impl Fn(&View, Millis) -> Option<<R as JsonStatus<200>>::Body>
    + Clone
    + Send
    + Sync
    + 'static,
    refuse_initial: Option<&'static str>,
) where
    R: JsonStatus<200> + kuvo_protocol::RouteSpec<Body = ()> + 'static,
    <R as JsonStatus<200>>::Body: Clone + PartialEq + Send + 'static,
{
    follow_with_changes::<R>(registry, peers, snapshot, refuse_initial, None, None, None);
}

/// The merged list's line for one follower (`lists::MergedList`): the list whole the first time,
/// then each time it changed, whole or (`only_changes`) only the rows changed.
fn sidebar_line(merged: &mut lists::MergedList, view: &View, now: Millis, only_changes: bool) -> Option<lists::SidebarLine> {
    match merged.next(view, now) {
        lists::Next::Unlisted | lists::Next::Same => None,
        lists::Next::Changed { sessions, gone } if only_changes => merged.changed_line(sessions, gone),
        lists::Next::Whole | lists::Next::Changed { .. } => merged.line().cloned(),
    }
}

/// Follow what's made from the merged list, each follower keeping its own (`lists::MergedList`):
/// a change of this computer's rows alone is applied row by row, not made whole again (#5346).
/// `line` says what a follower is told next, if anything; `same_again`: a line the same as the one
/// before isn't told again.
fn follow_merged<R>(
    registry: &mut Registry,
    peers: &Reader,
    refuse_initial: Option<&'static str>,
    same_again: bool,
    line: fn(&mut lists::MergedList, &View, Millis, bool) -> Option<<R as JsonStatus<200>>::Body>,
) where
    R: JsonStatus<200> + kuvo_protocol::RouteSpec<Body = ()> + 'static,
    <R as JsonStatus<200>>::Body: Clone + PartialEq + Send + 'static,
{
    let peers = peers.clone();
    registry.register::<R, _, _>(Access::Any, move |call| {
        let only_changes = query(&call.request.path, "changes").as_deref() == Some("rows");
        let mut merged = lists::MergedList::new(Beside::asked(&call.request.path));
        let first = line(&mut merged, &peers.view(), peers.now(), only_changes);
        let answer = if let (None, Some(message)) = (&first, refuse_initial) {
            Err(Refusal::new(StatusCode::SERVICE_UNAVAILABLE, message))
        } else {
            let states = stream::unfold(
                (peers.clone(), merged, first, None),
                move |(mut peers, mut merged, mut first, mut before)| async move {
                    loop {
                        let next = match first.take() {
                            Some(first) => Some(first),
                            None => {
                                // (As `follow_with_changes` waits: for the view, or the clock.)
                                let now = peers.now();
                                let due = peers.view().next_shown_change(now)
                                    .map(|at| std::time::Duration::from_millis(at.saturating_sub(now).max(1) as u64));
                                tokio::select! {
                                    result = peers.changed() => if result.is_err() { return None; },
                                    () = async {
                                        match due {
                                            Some(due) => timer_fires::sleep(Timer::PeersFollow, due).await,
                                            None => std::future::pending().await,
                                        }
                                    } => {},
                                }
                                line(&mut merged, &peers.view(), peers.now(), only_changes)
                            }
                        };
                        let Some(next) = next else {
                            continue;
                        };
                        if same_again && before.as_ref() == Some(&next) {
                            continue;
                        }
                        before = same_again.then(|| next.clone());
                        return Some((JsonLine::<R, 200>::new(next), (peers, merged, first, before)));
                    }
                },
            );
            Ok(RouteReply::ndjson::<200>(states))
        };
        std::future::ready(answer)
    });
}

fn follow_with_changes<R>(
    registry: &mut Registry,
    peers: &Reader,
    snapshot: impl Fn(&View, Millis) -> Option<<R as JsonStatus<200>>::Body> + Clone + Send + Sync + 'static,
    refuse_initial: Option<&'static str>,
    changes: Option<tokio::sync::watch::Receiver<u64>>,
    poll: Option<std::time::Duration>,
    words_change: Option<fn(&<R as JsonStatus<200>>::Body, Millis) -> Option<Millis>>,
) where
    R: JsonStatus<200> + kuvo_protocol::RouteSpec<Body = ()> + 'static,
    <R as JsonStatus<200>>::Body: Clone + PartialEq + Send + 'static,
{
    follow_asked::<R, _>(registry, peers, move |_| snapshot.clone(), refuse_initial, changes, poll, words_change);
}

/// The same, each follower's snapshot made for what it asked (its request's path and query).
fn follow_asked<R, S>(
    registry: &mut Registry,
    peers: &Reader,
    asked: impl Fn(&str) -> S + Send + Sync + 'static,
    refuse_initial: Option<&'static str>,
    changes: Option<tokio::sync::watch::Receiver<u64>>,
    poll: Option<std::time::Duration>,
    words_change: Option<fn(&<R as JsonStatus<200>>::Body, Millis) -> Option<Millis>>,
) where
    R: JsonStatus<200> + kuvo_protocol::RouteSpec<Body = ()> + 'static,
    <R as JsonStatus<200>>::Body: Clone + PartialEq + Send + 'static,
    S: Fn(&View, Millis) -> Option<<R as JsonStatus<200>>::Body> + Clone + Send + Sync + 'static,
{
    let peers = peers.clone();
    registry.register::<R, _, _>(Access::Any, move |call| {
        let snapshot = asked(&call.request.path);
        let initial = snapshot(&peers.view(), peers.now());
        let answer = if let (None, Some(message)) = (&initial, refuse_initial) {
            Err(Refusal::new(StatusCode::SERVICE_UNAVAILABLE, message))
        } else {
            let snapshot = snapshot.clone();
            let next_poll = poll.map(|period| tokio::time::Instant::now() + period);
            let states = stream::unfold(
                (peers.clone(), Some(initial), None, changes.clone(), next_poll),
                move |(mut peers, mut initial, mut before, mut changes, mut next_poll)| {
                    let snapshot = snapshot.clone();
                    async move {
                        loop {
                            let next = if let Some(first) = initial.take() {
                                first
                            } else {
                                // (What's shown judges the other computers by the clock too: the
                                // view isn't told again for that, only when it changes.)
                                let now = peers.now();
                                let due = peers.view().next_shown_change(now).into_iter()
                                    .chain(before.as_ref().and_then(|value| words_change.and_then(|change| change(value, now))))
                                    .min().map(|at| std::time::Duration::from_millis(at.saturating_sub(now).max(1) as u64));
                                tokio::select! {
                                    result = peers.changed() => if result.is_err() { return None; },
                                    result = async {
                                        match &mut changes {
                                            Some(changes) => changes.changed().await,
                                            None => std::future::pending().await,
                                        }
                                    } => if result.is_err() { changes = None; },
                                    () = async {
                                        match due {
                                            Some(due) => timer_fires::sleep(Timer::PeersFollow, due).await,
                                            None => std::future::pending().await,
                                        }
                                    } => {},
                                    () = async {
                                        match next_poll {
                                            Some(at) => tokio::time::sleep_until(at).await,
                                            None => std::future::pending().await,
                                        }
                                    } => { next_poll = poll.map(|period| tokio::time::Instant::now() + period); },
                                }
                                snapshot(&peers.view(), peers.now())
                            };
                            let Some(next) = next else {
                                continue;
                            };
                            if before.as_ref() == Some(&next) {
                                continue;
                            }
                            before = Some(next.clone());
                            return Some((JsonLine::<R, 200>::new(next), (peers, initial, before, changes, next_poll)));
                        }
                    }
                },
            );
            Ok(RouteReply::ndjson::<200>(states))
        };
        std::future::ready(answer)
    });
}

pub(crate) async fn location(
    reader: &Reader,
    id: &str,
    with_tools: bool,
    started_on: Option<&str>,
) -> Result<get_kuvo_sessions_session_location::Status200, Refusal> {
    use GetKuvoSessionsSessionLocationStatus200 as Answer;
    if !conversation::valid_session(id) {
        return Err(Refusal::new(StatusCode::NOT_FOUND, CONVERSATION_GONE));
    }
    let (view, run, now) = (reader.view(), reader.run.as_path(), reader.now());
    // A confirmed switch retires the source even while the old engine
    // still lists it, or before the session list has refreshed.
    let mut ownership = view.local.ownership.clone();
    ownership.frozen.clear();
    ownership.journal.clear();
    crate::moves::locate(run, &mut ownership);
    if view.local.holds(id) {
        ownership.held.insert((RecordScope::Session, id.into()));
    }
    let journal = view.moved_with(id, now, &ownership);
    let owner = ownership.owner_of(
        RecordScope::Session,
        id,
        &view.roster,
        &view.announced,
        &view.reach,
        now,
    );
    let local = view.local.list.as_ref();
    let entry = local.and_then(|list| list.sessions.get(id));
    let allowed_here = owner.as_ref().is_none_or(|owner| owner.local)
        && journal
            .as_ref()
            .is_none_or(|key| key == &view.roster.local().id);
    if allowed_here && !ownership.frozen.contains(id) {
        let here = match entry {
            Some(row) if row.facts.away != Some(true) => row.place.map(|place| {
                (
                    place,
                    row.turn_runs(),
                    Some(row.facts.directory.as_str()),
                )
            }),
            None if local.is_none_or(|list| !list.gone.contains_key(id)) => view
                .local
                .created
                .get(id)
                .map(|(place, directory)| (*place, false, directory.as_deref())),
            _ => None,
        };
        if let Some((place, running, directory)) = here {
            return Ok(Answer::Object(
                GetKuvoSessionsSessionLocationStatus200Object {
                    place: match place {
                        Place::Engine => GetKuvoAccountsFoundStatus200UnreadItem::Engine,
                        Place::Bridge => GetKuvoAccountsFoundStatus200UnreadItem::Agents,
                    },
                    running,
                    tools: with_tools.then(|| tools(directory, &[])),
                },
            ));
        }
    }

    let destination = journal.clone().or_else(|| {
        owner
            .as_ref()
            .and_then(|owner| owner.key)
            .map(|key| encode(&key))
    });
    for (lists, origin) in view.list_origins(now) {
        if destination
            .as_ref()
            .is_some_and(|key| key != &origin.computer.id)
        {
            continue;
        }
        let Some(row) = lists.sessions.iter().find(|row| row.id == id) else {
            continue;
        };
        let features = if origin.standing == Standing::Live {
            view.announced
                .get(&origin.computer.id)
                .and_then(|peer| peer.features.as_deref())
                .unwrap_or_default()
        } else {
            &[]
        };
        return Ok(Answer::Object2(
            GetKuvoSessionsSessionLocationStatus200Object2 {
                on: origin.remote(&row.actions),
                tools: with_tools.then(|| tools(Some(&row.facts.directory), features)),
            },
        ));
    }
    // Creation answers directly from the chosen computer before its ownership announcement
    // or list reaches us. Use that address only after all known locations and
    // moves. The peer still checks the session locally for both the runtime and the page.
    let destination = destination.as_deref().or_else(|| {
        started_on.filter(|_| owner.is_none() && entry.is_none() && !ownership.frozen.contains(id))
    });
    if let Some(peer) = view
        .roster
        .members
        .iter()
        .find(|peer| destination == Some(encode(&peer.key).as_str()))
    {
        let computer = peer.computer();
        let away = if view.lists.contains_key(&peer.key) {
            view.standing(peer.key, now).away()
        } else {
            !owner
                .as_ref()
                .is_some_and(|owner| owner.key == Some(peer.key) && owner.reachable)
        };
        let features = if away {
            &[]
        } else {
            view.announced
                .get(&computer.id)
                .and_then(|peer| peer.features.as_deref())
                .unwrap_or_default()
        };
        let standing = if away {
            Standing::Away { last_seen: None }
        } else {
            Standing::Live
        };
        return Ok(Answer::Object2(
            GetKuvoSessionsSessionLocationStatus200Object2 {
                tools: with_tools.then(|| tools(None, features)),
                on: Origin {
                    computer,
                    standing,
                    here: false,
                    rental: view.wakes_by_itself(&peer.key),
                }
                .remote(&[SessionAction::Open]),
            },
        ));
    }
    // The list can be current but omit a single unreadable conversation.
    // Confirm only a miss, after moves and peer ownership have been resolved.
    if view.local.knows_its_own()
        && entry.is_none()
        && owner.is_none()
        && journal.is_none()
        && let Some(home) = run.parent()
        && matches!(kuvo_agents::session_store::recorded(home, id).await, Ok(false))
    {
        return Err(Refusal::new(StatusCode::NOT_FOUND, CONVERSATION_GONE));
    }
    Err(Refusal::new(StatusCode::SERVICE_UNAVAILABLE, CONVERSATION_NOT_READY))
}

fn tools(
    directory: Option<&str>,
    features: &[String],
) -> GetKuvoSessionsSessionLocationStatus200ObjectTools {
    let directory = directory.filter(|directory| kuvo_os::platform::absolute_anywhere(directory));
    let supports = |feature| features.iter().any(|each| each == feature);
    GetKuvoSessionsSessionLocationStatus200ObjectTools {
        directory: directory.map_or(Nullable::Null(Null), |path| Nullable::Value(path.into())),
        ready: GetKuvoSessionsSessionLocationStatus200ObjectToolsReady {
            files: directory.is_some() && supports("folders.files"),
            changes: directory.is_some() && supports("git.status"),
            browser: supports("browser.view"),
            terminal: supports("pty.socket"),
        },
    }
}

/// How a peer stands, and whether it's being reached again: Connect asked a moment ago, and
/// not heard from since.
pub(crate) fn peer_reach(
    view: &View,
    key: &crate::directory::ComputerKey,
    now: Millis,
) -> (GetKuvoComputersStatus200ComputersItemReach, bool) {
    use GetKuvoComputersStatus200ComputersItemReach as Reach;
    let id = encode(key);
    let heard = view.announced.get(&id).and_then(|said| said.heard);
    let trying = view
        .reaching
        .get(key)
        .filter(|at| (0..crate::manage::TRY_FOR).contains(&now.saturating_sub(**at)))
        .is_some_and(|at| heard.is_none_or(|heard| heard < *at));
    let reach = if trying {
        Reach::Connecting
    } else if view.reach.peer_is_away(&id, heard, now) {
        Reach::Away
    } else if heard.is_none() {
        Reach::Connecting
    } else {
        Reach::Connected
    };
    (reach, trying)
}

/// Connect: reach a computer that's away again now.
async fn connect(
    view: &View,
    now: Millis,
    key: &str,
    reach_again: &crate::setup_lists::ReachAgain,
) -> Result<RouteReply<post_kuvo_computers_key_connect::Spec>, Refusal> {
    use GetKuvoComputersStatus200ComputersItemReach as Reach;
    let here = &view.roster.name;
    let conflict = |message: String| Refusal::new(StatusCode::CONFLICT, message);
    let unavailable = |message: String| Refusal::new(StatusCode::SERVICE_UNAVAILABLE, message);
    let target = kuvo_wire::keys::decode_exact::<32>(key);
    if target.is_some() && target == view.roster.here {
        return Err(conflict(format!("{here} is the computer you're asking.")));
    }
    let peer = target
        .and_then(|target| view.roster.member(&target))
        .ok_or_else(|| Refusal::new(StatusCode::NOT_FOUND, "That isn't one of your computers."))?;
    let name = &peer.name;
    match peer_reach(view, &peer.key, now).0 {
        Reach::Connecting => return Err(conflict(format!("{here} is reaching {name} now."))),
        Reach::Connected => return Err(conflict(format!("{name} is connected."))),
        Reach::Away => {}
    }
    if !view.relay_connected {
        return Err(unavailable(format!(
            "{here} isn't connected to your other computers now, so it can't reach {name}. Try again in a moment."
        )));
    }
    if !reach_again.ask_and_wait(peer.key).await {
        return Err(unavailable(format!("{here} couldn't try now. Try again in a moment.")));
    }
    Ok(RouteReply::json::<202>(
        serde_json::from_value(json!({})).expect("an empty answer fits the route"),
    ))
}

fn computers(
    view: &View,
    now: Millis,
    listing: crate::manage::Listing,
    services: &LimitServices,
    rentals: Option<&[GetKuvoComputersStatus200ComputersItemSandbox]>,
    wake: &crate::session_follow::Follows,
) -> get_kuvo_computers::Status200 {
    let crate::manage::Listing {
        wipe_pending: pending_wipes,
        manage,
        ssh_connections,
        joining,
        files,
    } = listing;
    use GetKuvoComputersStatus200ComputersItemReach as Reach;
    let here = view.roster.local();
    let mut local = computer_row(
        here.id,
        here.name.clone(),
        Reach::Connected,
        true,
        &here.name,
    );
    if let Some(endpoint) = &view.endpoint {
        local.address = Some(encode(&endpoint.address));
        local.relay = Some(endpoint.url.clone());
        local.engine = endpoint.hello.engine.clone();
        if endpoint.hello.kind == crate::session::ComputerKind::Mac {
            local.kind = GetKuvoBotsStatus200ElsewhereItemKind::Mac;
        }
    }
    if view.versions.is_mac {
        local.kind = GetKuvoBotsStatus200ElsewhereItemKind::Mac;
    }
    local.version.clone_from(&view.versions.version);
    local.kuvo = view.local_running_version().map(str::to_owned);
    local.app_check.clone_from(&view.versions.app_check);
    local.system = view.system.as_deref().map(str::to_owned);
    local.system_type = system_type(match std::env::consts::OS { "macos" => "mac", "linux" => "linux", "windows" => "windows", _ => "unknown" });
    let destinations = kuvo_os::ssh_address::Destinations::here();
    local.ssh = (!destinations.addresses.is_empty()).then_some(destinations.addresses);
    local.ssh_distro = destinations.wsl.as_ref().and_then(|wsl| wsl.distro.clone());
    local.wsl = destinations.wsl.and_then(|wsl| serde_json::from_value(json!(wsl)).ok());
    local.fleet_update = view.local_update_row().cloned();
    let features = view.features();
    local.compatibility = computer_compatibility(gate::compatibility(&features));
    local.features = Some(features.into_iter().map(str::to_owned).collect());
    let mut active = view.at_work();
    local.working = Some(active.len().into());
    local.working_title = Some(working_title(active.len() as u64));
    active.truncate(100);
    local.at_work = Some(active);
    let mut rows = vec![local];
    // COMPAT(2027-03-11): Away released beta.1 Macs: let go from here, as they never update to leave by themselves.
    // Goes once no supported upgrade, repair or rollback can reach this older installation.
    let mut released = std::collections::BTreeSet::new();
    let mut reaching = std::collections::BTreeSet::new();
    for peer in view.roster.members_by_name() {
        let id = encode(&peer.key);
        let said = view.announced.get(&id);
        let heard = said.and_then(|said| said.heard);
        let (reach, trying) = peer_reach(view, &peer.key, now);
        if trying {
            reaching.insert(id.clone());
        }
        let mut row = computer_row(id, peer.name.clone(), reach, false, &here.name);
        row.fleet_update = view.peer_update_row(&peer.key).cloned();
        row.last_seen = if reach == Reach::Away { heard.max(view.standing(peer.key, now).last_seen()).map(Into::into) } else { None };
        row.address = peer.address.as_ref().map(|address| encode(address));
        row.relay = view.endpoint.as_ref().map(|endpoint| endpoint.url.clone());
        if peer.kind == crate::session::ComputerKind::Mac {
            row.kind = GetKuvoBotsStatus200ElsewhereItemKind::Mac;
        }
        if reach == Reach::Away && view.legacy_macs.contains(&peer.key) {
            released.insert(row.key.clone());
        }
        let features = said
            .filter(|said| !said.features_cut)
            .and_then(|said| said.features.as_ref());
        if let Some(features) = features {
            let names: Vec<_> = features.iter().map(String::as_str).collect();
            // (Judged by this computer's own list: one that's newer may have retired a name on it.)
            let runs = said.and_then(|said| said.computer.as_ref()?.kuvo.as_deref());
            row.compatibility = computer_compatibility(gate::compatibility_of(&names, runs, view.local_running_version().unwrap_or_default()));
            row.features = Some(features.clone());
        }
        if let Some(facts) = said.and_then(|said| said.computer.as_ref()) {
            row.version = facts.version.clone();
            row.engine = facts.engine.clone();
            row.system = facts.system.clone();
            row.system_type = facts.system_type.as_deref().and_then(system_type);
            row.kuvo = facts.kuvo.clone();
            let gone = reach == Reach::Away
                && heard.is_none_or(|heard| {
                    now.saturating_sub(heard) > 30 * 60_000
                        || now.saturating_sub(view.reach.away_since(&row.key).unwrap_or(heard))
                            >= 120_000
                });
            if !gone {
                row.agents = facts.agents.clone();
            }
            if let Some(working) = facts.working {
                let working = if gone { 0 } else { working };
                row.working = Some(Number::from(working));
                row.working_title = Some(working_title(working));
                row.at_work = facts.at_work.clone();
                if reach == Reach::Away {
                    for work in row.at_work.iter_mut().flatten() { work.waiting = Some(true); }
                }
            }
        }
        let saved = ssh_connections.get(&row.key);
        row.id = saved.map(|saved| saved.destination.clone()).or_else(|| peer.id.clone());
        let facts = said.and_then(|said| said.computer.as_ref());
        let wsl = facts.and_then(|facts| facts.wsl.as_ref());
        let distro = saved.and_then(|saved| saved.distro.clone())
            .or_else(|| wsl.and_then(|wsl| wsl.distro.clone()));
        let addresses = if wsl.is_some() || saved.is_some_and(|saved| saved.distro.is_some()) {
            wsl.and_then(|wsl| wsl.host.as_ref()).into_iter().collect::<Vec<_>>()
        } else {
            facts.and_then(|facts| facts.addresses.as_ref()).into_iter().flatten().collect()
        };
        let mut ssh = Vec::new();
        for destination in saved.map(|saved| &saved.destination).into_iter().chain(addresses) {
            if kuvo_os::ssh_address::problem(destination).is_none() && !ssh.contains(destination) {
                ssh.push(destination.clone());
            }
            if ssh.len() == 8 { break; }
        }
        if !ssh.is_empty() && (wsl.is_none() || distro.is_some()) {
            row.ssh = Some(ssh);
            row.ssh_distro = distro;
        }
        row.wsl = wsl.and_then(|wsl| serde_json::from_value(json!(wsl)).ok());
        if row.system_type.is_none() {
            let system = row.system.as_deref().unwrap_or_default();
            row.system_type = system_type(if row.kind == GetKuvoBotsStatus200ElsewhereItemKind::Mac || system.starts_with("macOS") {
                "mac"
            } else if system.starts_with("Windows") { "windows" }
            else if !system.is_empty() { "linux" } else { "unknown" });
        }
        rows.push(row);
    }
    let setup_facts = manage.setup.as_ref();
    for row in &mut rows {
        let Some(kept) = files.kept.get(&row.key) else { continue };
        let words = kept.kept(&row.name);
        let with = |said: &str| if said.is_empty() { words.clone() } else { format!("{words} {said}") };
        row.detail = Some(with(row.detail.as_deref().unwrap_or_default()));
        for notice in [&mut row.notice, &mut row.settings_notice].into_iter().flatten() {
            notice.detail = with(&notice.detail);
        }
    }
    let manage = crate::manage::Manage::new(&manage, &files, view, &here.name, now);
    for row in &mut rows {
        let plans = if row.here.is_some() { services.get("here").or_else(|| services.get(&row.key)) } else { services.get(&row.key) };
        if let Some(plans) = plans {
            row.limits = plans.iter().map(|(id, _)| id.clone()).collect();
            row.limit_services = plans.iter().map(|(id, title)| GetKuvoComputersStatus200ComputersItemLimitServicesItem { id: id.clone(), title: title.clone() }).collect();
        }
        row.actions = manage.actions(
            &crate::manage::Row {
                key: &row.key,
                name: &row.name,
                mac: row.kind == GetKuvoBotsStatus200ElsewhereItemKind::Mac,
                here: row.here.is_some(),
                // (Every computer but this one is reached through the relay.)
                relay: row.here.is_none(),
                away: row.reach == Reach::Away,
            },
            reaching.contains(&row.key),
        );
        if released.contains(&row.key) {
            row.actions = vec![legacy_removal(&row.name)];
        }
    }
    // Machines still joining: not members yet, so nothing to do with them here but wait (or try
    // again, `kuvo/computers/joining/retry`).
    let mut joining: Vec<_> = joining
        .into_iter()
        .map(|(id, mut state)| {
            let said = crate::joining::said(&id, &state, now);
            state.state = said.state;
            let mut row = computer_row(String::new(), id.clone(), Reach::Connecting, false, &here.name);
            row.id = Some(id);
            row.kind = GetKuvoBotsStatus200ElsewhereItemKind::Machine;
            row.title = said.title.into();
            row.detail = Some(said.detail);
            row.notice = None;
            row.settings_notice = None;
            row.actions = Vec::new();
            row.joining = Some(state);
            row
        })
        .collect();
    // The update is about enrolled computers, not a paid sandbox that has yet to join.
    use GetKuvoComputersStatus200FleetUpdatePhase as Phase;
    use GetKuvoComputersStatus200FleetUpdateStage as Stage;
    use GetKuvoComputersStatus200SetupUpdateState as Update;
    use GetKuvoComputersStatus200ComputersItemSandboxState as RentalState;
    use GetKuvoComputersStatus200ComputersItemActionsItemId as Action;
    use PostKuvoUpdateRetryStatus202 as Progress;
    let summary = view.fleet_summary();
    let state = summary.map_or(Update::Unknown, |summary| {
        if summary.warning == Some(true) || summary.stage == Stage::Failed || summary.failed.as_u64().unwrap_or_default() > 0 {
            return Update::NeedsAttention;
        }
        match summary.phase {
            Some(Phase::Done | Phase::Waiting) => Update::UpToDate,
            Some(Phase::Ready) => Update::Ready,
            Some(Phase::GettingReady | Phase::Switching) => Update::Updating,
            None if summary.stage == Stage::Finished => Update::UpToDate,
            // (Some are behind and nothing is under way: neither up to date nor updating.)
            None => Update::Unknown,
        }
    });
    let named = |row: &GetKuvoComputersStatus200ComputersItem| GetKuvoComputersStatus200SetupUpdateAwayItem {
        key: row.key.clone(), name: row.name.clone(),
    };
    // How each that isn't up to date stands, as the update menu says it of one.
    let mut updates = std::collections::BTreeMap::new();
    for row in &mut rows {
        let facts = if row.here.is_some() {
            Some(view.local_updates().clone())
        } else {
            kuvo_wire::keys::decode_exact::<32>(&row.key).and_then(|key| view.peer_update(&key, now).1)
        };
        if let Some(status) = row.fleet_update.as_mut().and_then(|update| crate::computer_words::update_stands(update, facts.as_ref(), &row.name, now)) {
            // (When it looked, where what's said of it has how long ago that was.)
            row.update_checked = facts.and_then(|facts| facts.updater?.checked_at).filter(|at| {
                kuvo_protocol::display_words::age(*at as f64, now as f64)
                    .is_some_and(|age| status.detail.as_ref().is_some_and(|detail| detail.contains(&age.words)))
            }).map(Into::into);
            updates.insert(row.key.clone(), status);
        }
    }
    let behind_reason = |row: &GetKuvoComputersStatus200ComputersItem| -> Option<String> {
        match &row.fleet_update {
            Some(Progress::Object(progress)) if progress.state == PostKuvoUpdateRetryStatus202ObjectState::Off => {
                (!matches!(&progress.current, Nullable::Value(version) if version == &progress.target)
                    || progress.target_sha256.as_ref().is_some_and(|target| progress.current_sha256.as_ref() != Some(target)))
                    .then(|| "Updates when it’s back.".into())
            }
            Some(Progress::UpToDate(progress)) if progress.requires_update == Some(true) => Some("Needs the new version.".into()),
            Some(Progress::Cannot(progress)) => Some(progress.reason.clone()),
            _ => updates.get(&row.key)?.detail.clone(),
        }
    };
    let behind_reasons: std::collections::BTreeMap<_, _> = rows.iter()
        .filter_map(|row| Some((row.key.clone(), behind_reason(row)?))).collect();
    let mut setup_update = GetKuvoComputersStatus200SetupUpdate {
        state,
        version: summary.map(|summary| summary.target.clone()).or_else(|| view.local_running_version().map(str::to_owned)),
        away: Vec::new(),
        behind: rows.iter().filter(|row| behind_reasons.contains_key(&row.key)).map(named).collect(),
        reason: summary.and_then(|summary| summary.detail.clone()),
        behind_reasons: Some(behind_reasons),
        title: None,
        words: None,
        updating: Some(rows.iter().filter(|row| updates.get(&row.key).is_some_and(kuvo_protocol::update_menu::Status::under_way)).map(named).collect()),
    };
    for rental in rentals.into_iter().flatten() {
        let mut rental = rental.clone();
        let plan = crate::setup_lists::RentalPlan::of(&rental);
        rental.sleeping = None;
        // An ended plan stays listed while its data can still be exported: the account gives it
        // its banner and line then (`kuvo-box`'s account), and nothing once it's gone.
        let ended = rental.state == RentalState::Ended;
        if ended && rental.banner.is_none() { continue; }
        let key = match &rental.computer_key { Some(Nullable::Value(key)) => Some(key), _ => None };
        let existing = key.and_then(|key| rows.iter_mut().find(|row| &row.key == key));
        if let Some(row) = existing {
            row.actions.retain(|action| !matches!(action.id, Action::Remove | Action::Uninstall));
            row.notice = None;
            row.settings_notice = None;
            let status = plan.said(row.reach, kuvo_wire::keys::decode_exact::<32>(&row.key).and_then(|key| wake.wake_status(key)), &row.name);
            if ended {
                row.actions.clear();
                // (Said by its line: "Plan ended · 3 days left", or how its export goes.)
                if let Some(line) = &rental.line {
                    row.title = line.words.clone();
                    row.reach_titles.insert("away".into(), line.words.clone());
                }
                row.detail = None;
            } else if status.as_ref().is_some_and(|status| !status.asleep) {
                // Waking where someone opened it or sent it work: quietly, here, until it's live.
                rental.bot_status = status;
                let words = crate::ownership::WakeStatus::ROW;
                row.title = words.into();
                row.reach_titles.insert("connecting".into(), words.into());
                row.reach_titles.insert("away".into(), words.into());
                row.detail = None;
                row.reach = Reach::Connecting;
            } else if row.reach == Reach::Away && plan.live() {
                // Stopped while idle, it's on standby, not away: it wakes by itself when used, so
                // it's available. (One that couldn't be woken says so only where it was used.)
                row.title = STANDBY_ROW.into();
                row.reach_titles.insert("away".into(), STANDBY_ROW.into());
                row.detail = Some(STANDBY.into());
                row.last_seen = None;
                rental.standby = Some(GetKuvoComputersStatus200ComputersItemSandboxStandby { words: STANDBY.into() });
                rental.bot_status = status;
            }
            row.sandbox = Some(rental);
        } else {
            let name = rental.name.as_deref().unwrap_or("Sandbox");
            let mut row = computer_row(format!("sandbox:{}", rental.id), name.into(), Reach::Connecting, false, &here.name);
            row.system_type = system_type("linux");
            if ended { row.actions.clear(); }
            row.sandbox = Some(rental);
            row.working = Some(0.into());
            row.at_work = Some(vec![]);
            row.notice = None;
            row.settings_notice = None;
            row.detail = None;
            rows.push(row);
        }
    }
    // Standby is only known once the plan is attached to its computer.
    setup_update.away = rows.iter().filter(|row| row.reach == Reach::Away && !on_standby(row)).map(named).collect();
    for row in &mut rows {
        if let Some(age) = row.last_seen.as_ref().and_then(|at| at.as_f64())
            .and_then(|at| kuvo_protocol::display_words::age(at, now as f64)) {
            row.last_seen_words = Some(age.words);
            row.last_seen_short = Some(age.short);
        }
        for work in row.at_work.iter_mut().flatten() {
            if let Some(age) = work.since.as_ref().and_then(|at| at.as_f64())
                .and_then(|at| kuvo_protocol::display_words::age(at, now as f64)) {
                work.since_words = Some(age.words);
                work.since_short = Some(age.short);
            }
        }
    }
    crate::computer_words::say(&mut rows, &mut joining, &mut setup_update, &updates, setup_facts, &here.name);
    let offer_sandbox = rentals.is_some() && !rows.iter().any(|row| row.sandbox.is_some())
        && rows.iter().any(|row| row.reach == Reach::Away && row.at_work.as_ref().is_some_and(|work| !work.is_empty()));
    get_kuvo_computers::Status200 {
        main_computer: view.roster.main.map(|key| encode(&key)),
        offer_sandbox: Some(offer_sandbox),
        setup_update: Some(setup_update),
        computers: rows,
        fleet_update: view.fleet_summary().cloned(),
        joining: (!joining.is_empty()).then_some(joining),
        wipe_pending: (!pending_wipes.is_empty()).then_some(pending_wipes),
    }
}

fn computer_words_change(rows: &get_kuvo_computers_events::Status200, now: Millis) -> Option<Millis> {
    rows.computers.iter().flat_map(|row| {
        row.last_seen.iter().map(|at| (at, row.last_seen_short.as_deref())).chain(
            row.at_work.iter().flatten().filter_map(|work| Some((work.since.as_ref()?, work.since_short.as_deref()))))
    }).filter_map(|(at, previous)| {
        let age = kuvo_protocol::display_words::age(at.as_f64()?, now as f64)?;
        if previous != Some(age.short.as_str()) { Some(now) } else { age.changes_at }
    }).chain(rows.computers.iter().filter_map(|row| {
        // (How long ago one that's behind looked for an update.)
        let age = kuvo_protocol::display_words::age(row.update_checked.as_ref()?.as_f64()?, now as f64)?;
        let said = rows.setup_update.as_ref()?.behind_reasons.as_ref()?.get(&row.key)?;
        if said.contains(&age.words) { age.changes_at } else { Some(now) }
    })).min()
}


/// A rented computer stopped while idle, on its row and its page.
const STANDBY_ROW: &str = "Available";
const STANDBY: &str = "Standby · wakes automatically";

/// Whether a Computers row is a rented computer on standby: stopped while idle, it wakes by itself
/// when it's used, so it's available, never away, offline or asleep. Its `reach` stays `away` for
/// older clients; anything that words a computer as away (a stale-data line, a notice) asks this
/// first and says nothing of it. One being woken is `connecting`; one whose plan ended says so with
/// its own line and banner.
pub fn on_standby(row: &GetKuvoComputersStatus200ComputersItem) -> bool {
    row.sandbox.as_ref().is_some_and(|sandbox| sandbox.standby.is_some())
}

/// Whether a rented computer's own words say how it stands, so it has no "not answering" line: on
/// standby it's available, and one whose plan ended says when it deletes, which that line would hide.
fn says_itself(row: &GetKuvoComputersStatus200ComputersItem) -> bool {
    use GetKuvoComputersStatus200ComputersItemSandboxState as RentalState;
    on_standby(row) || row.sandbox.as_ref().is_some_and(|sandbox| sandbox.state == RentalState::Ended)
}

fn system_type(value: &str) -> Option<GetKuvoComputersStatus200ComputersItemSystemType> {
    use GetKuvoComputersStatus200ComputersItemSystemType as System;
    Some(match value {
        "mac" => System::Mac, "linux" => System::Linux, "windows" => System::Windows, "unknown" => System::Unknown,
        _ => return None,
    })
}

fn computer_compatibility(
    judged: Compatibility,
) -> Option<GetKuvoComputersStatus200ComputersItemCompatibility> {
    use GetKuvoComputersStatus200ComputersItemCompatibility as Answer;
    use GetKuvoComputersStatus200ComputersItemCompatibilityObjectState as State;
    let (state, missing) = match judged {
        Compatibility::Open => {
            return Some(Answer::Open(
                GetKuvoComputersStatus200ComputersItemCompatibilityOpen {
                    state: GetKuvoComputersStatus200ComputersItemCompatibilityOpenState::Open,
                },
            ));
        }
        Compatibility::Behind { missing } => (State::Behind, missing),
        Compatibility::Held { missing } => (State::Held, missing),
        Compatibility::Unknown => return None,
    };
    Some(Answer::Object(
        GetKuvoComputersStatus200ComputersItemCompatibilityObject { missing, state },
    ))
}

fn working_title(count: u64) -> String {
    let noun = if count == 1 { "session" } else { "sessions" };
    format!("{count} {noun} at work")
}

/// COMPAT(2027-03-11): Removing a released beta.1 Mac that's away: it never updates to leave by itself (a difference
/// from TypeScript, which refused and aged it out after 30 days).
/// Goes once no supported upgrade, repair or rollback can reach this older installation.
fn legacy_removal(name: &str) -> GetKuvoComputersStatus200ComputersItemActionsItem {
    let name = if name.is_empty() { "this Mac" } else { name };
    serde_json::from_value(json!({
        "id": "remove", "label": "Remove",
        "confirm": {"title": format!("Remove {name}?"), "label": "Remove",
            "message": format!("This computer stops counting {name} among your computers, with the computers it listed. Add it again from {name} once it's updated.")},
        "removal": {"choices": ["unlink"]},
    }))
    .expect("a removal action fits the route")
}

fn computer_row(
    key: String,
    name: String,
    reach: GetKuvoComputersStatus200ComputersItemReach,
    here: bool,
    local_name: &str,
) -> GetKuvoComputersStatus200ComputersItem {
    use GetKuvoComputersStatus200ComputersItemReach as Reach;
    let (title, notice, settings_notice) = match reach {
        Reach::Connected => ("Connected", None, None),
        Reach::Connecting => (
            "Connecting",
            Some((
                format!("Connecting to {name}…"),
                format!("{local_name} hasn’t heard from it yet."),
            )),
            Some((
                format!("Connecting to {name}…"),
                format!("Its settings show here once {local_name} hears from it."),
            )),
        ),
        Reach::Away => (
            "Offline",
            Some((
                format!("{name} is offline"),
                format!(
                    "{local_name} hasn’t heard from it for a while: it may be asleep, off, or offline. It shows here again by itself once it’s back, with what it runs."
                ),
            )),
            Some((
                format!("{name} is offline"),
                format!(
                    "Its settings are kept on {name}, so they can’t be read or changed until {local_name} hears from it again. They show here by themselves once it’s back."
                ),
            )),
        ),
    };
    let note = |(title, detail)| GetKuvoComputersStatus200ComputersItemNotice { title, detail };
    GetKuvoComputersStatus200ComputersItem {
        name,
        key,
        reach,
        title: title.into(),
        here: here.then_some(BoolLiteral),
        kind: GetKuvoBotsStatus200ElsewhereItemKind::Machine,
        actions: vec![],
        limit_services: vec![],
        limits: vec![],
        reach_titles: [
            ("connecting", "Connecting…"),
            ("held", "Needs an update"),
            ("away", "Offline"),
            ("notPaired", "Hasn’t taken this app yet"),
            ("unreached", "Can’t be reached from this app"),
        ]
        .into_iter()
        .map(|(key, title)| (key.into(), title.into()))
        .collect(),
        detail: notice.as_ref().map(|(_, detail)| detail.clone()),
        notice: notice.map(note),
        settings_notice: settings_notice.map(note),
        address: None,
        agents: None,
        app_check: None,
        at_work: None,
        compatibility: None,
        engine: None,
        features: None,
        fleet_update: None,
        id: None,
        joining: None,
        kuvo: None,
        relay: None,
        ssh: None,
        ssh_distro: None,
        system: None,
        update: None,
        version: None,
        working: None,
        working_title: None,
        wsl: None,
        system_type: None,
        last_seen: None,
        last_seen_words: None,
        last_seen_short: None,
        sandbox: None,
        status: None,
        line: None,
        compatibility_notice: None,
        update_checked: None,
        make_main: None,
    }
}

fn register_devices(registry: &mut Registry, devices: Devices) {
    let state = devices.clone();
    registry.register::<get_kuvo_phones::Spec, _, _>(Access::Any, move |call| {
        let asking = call.request.caller.pairing().map(|pairing| pairing.key);
        std::future::ready(Ok(RouteReply::json::<200>(state.list(asking))))
    });
    let state = devices.clone();
    registry.register::<post_kuvo_devices_pair::Spec, _, _>(Access::Any, move |call| {
        let state = state.clone();
        async move {
            use kuvo_server::LocalOrigin;
            if !matches!(
                call.request.caller,
                Caller::Local(Transport::Http {
                    origin: LocalOrigin::App | LocalOrigin::Mac,
                    ..
                })
            ) {
                return Ok(RouteReply::json::<403>(post_kuvo_devices_pair::Status403 {
                    message: "Only Kuvo on this computer can add it to your devices.".into(),
                }));
            }
            let request = serde_json::from_slice(&call.request.body)
                .map_err(|_| devices::Error::InvalidDevice);
            let result = match request {
                Ok(request) => {
                    state
                        .pair(
                            request,
                            crate::setup_lists::system_clock(),
                            &call.request.caller,
                        )
                        .await
                }
                Err(error) => Err(error),
            };
            Ok(match result {
                Ok(pairing) => RouteReply::json::<200>(post_kuvo_devices_pair::Status200 {
                    pairing,
                    paired: BoolLiteral,
                }),
                Err(devices::Error::InvalidDevice) => {
                    RouteReply::json::<400>(post_kuvo_devices_pair::Status400 {
                        message: devices::Error::InvalidDevice.to_string(),
                    })
                }
                Err(devices::Error::WaitingForMain(message)) => {
                    RouteReply::json::<503>(post_kuvo_devices_pair::Status503 { message })
                }
                Err(error) => {
                    let reason = matches!(error, devices::Error::Removed)
                        .then_some(PostKuvoDevicesPairStatus409Reason::Removed);
                    RouteReply::json::<409>(post_kuvo_devices_pair::Status409 {
                        message: error.to_string(),
                        reason,
                    })
                }
            })
        }
    });
    registry.register::<post_kuvo_phones_remove::Spec, _, _>(Access::Any, move |call| {
        let devices = devices.clone();
        async move {
            use kuvo_server::LocalOrigin;
            let actor = if matches!(
                call.request.caller,
                Caller::Local(Transport::Http {
                    origin: LocalOrigin::App | LocalOrigin::Mac,
                    ..
                })
            ) {
                None
            } else {
                let pairing = call.request.caller.pairing().ok_or_else(|| {
                    Refusal::new(
                        StatusCode::BAD_REQUEST,
                        "Only a device paired with your setup can remove devices.",
                    )
                })?;
                Some(devices::Actor {
                    key: pairing.key,
                    pairing: pairing.id.clone(),
                })
            };
            let request = serde_json::from_slice(&call.request.body).map_err(|_| {
                Refusal::new(
                    StatusCode::BAD_REQUEST,
                    devices::Error::InvalidRemoval.to_string(),
                )
            })?;
            devices
                .remove(request, actor, &call.request.caller)
                .await
                .map_err(|error| {
                    let status = if matches!(error, devices::Error::InvalidRemoval) {
                        StatusCode::BAD_REQUEST
                    } else {
                        StatusCode::CONFLICT
                    };
                    Refusal::new(status, error.to_string())
                })?;
            let answer: post_kuvo_phones_remove::Status200 =
                serde_json::from_str("{}").map_err(internal)?;
            Ok(RouteReply::json::<200>(answer))
        }
    });
}

fn register_attention(registry: &mut Registry) {
    let leases = attention::Leases::start();
    let read = leases.clone();
    registry.register::<get_kuvo_attention::Spec, _, _>(Access::Any, move |_| {
        let read = read.clone();
        async move {
            Ok(RouteReply::json::<200>(get_kuvo_attention::Status200 {
                in_use: read.in_use().await,
                held: 0.into(),
            }))
        }
    });
    registry.register::<post_kuvo_attention::Spec, _, _>(Access::Any, move |call| {
        let leases = leases.clone();
        async move {
            let invalid = || Refusal::new(StatusCode::BAD_REQUEST,
                "Say for how many seconds you're in use (for: 0 for not), and which conversations are on your screen (sessions).");
            let given = serde_json::from_slice(&call.request.body).map_err(|_| invalid())?;
            let seconds = leases.attend(&call.request.caller, given).await.ok_or_else(invalid)?;
            let number = if seconds.fract() == 0.0 { Number::from(seconds as u64) }
                else { Number::from_f64(seconds).expect("checked attention duration") };
            let value = serde_json::from_value(serde_json::json!({"for":number})).map_err(internal)?;
            Ok(RouteReply::json::<200>(value))
        }
    });
}

fn internal(error: impl Into<io::Error>) -> Refusal {
    Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, error.into().to_string())
}

#[cfg(test)]
mod stale_tests {
    use super::*;
    use GetKuvoComputersStatus200ComputersItemReach as Reach;

    fn rows() -> Vec<GetKuvoComputersStatus200ComputersItem> {
        let mut away = computer_row("k_away".into(), "studio-mini".into(), Reach::Away, false, "Studio");
        away.last_seen = Some(Number::from(1_796_547_600_000_i64 - 3_600_000));
        vec![
            computer_row("k_here".into(), "Studio".into(), Reach::Connected, true, "Studio"),
            computer_row("k_up".into(), "devbox".into(), Reach::Connected, false, "Studio"),
            away,
        ]
    }

    /// The box words the line from what it knows: a computer away is offline whatever the client
    /// saw; one connected that didn't answer the client failed; every away one is listed without
    /// `computer`, its data from when it was last heard from.
    #[test]
    fn the_line_is_this_boxs_from_what_it_knows_of_each_computer() {
        let now = 1_796_547_600_000;
        let lines = stale_lines("kuvo/computers/stale?zone=Europe/Istanbul", &rows(), &HashMap::new(), now).ok().expect("lines");
        let lines = lines["lines"].as_array().unwrap();
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0]["computer"], "k_away");
        assert_eq!(lines[0]["words"], "studio-mini is offline · showing data from 11:00 · changes aren’t available while it’s offline");
        assert_eq!(lines[0]["short"], "Offline · data from 11:00");
        assert_eq!(lines[0]["away"]["line"], "Not answering since 11:00. This is how it was then.");
        let waiting = HashMap::from([("k_away".to_owned(), 2), ("k_up".to_owned(), 5)]);
        let away = stale_lines("kuvo/computers/stale?zone=Europe/Istanbul&computer=k_away&seen=never", &rows(), &waiting, now).ok().expect("a line");
        assert_eq!(away["lines"][0]["away"], json!({
            "line": "Not answering since 11:00.",
            "check": { "title": "Check that studio-mini is on and online", "words": "Kuvo keeps trying, and 2 messages wait for it.", "retry": "Try Now" },
        }));
        let one = |query: &str| stale_lines(&format!("kuvo/computers/stale?zone=Europe/Istanbul&{query}"), &rows(), &HashMap::new(), now);
        let slow_away = one("computer=k_away&seen=slow&since=1796547600000").ok().expect("a line");
        assert_eq!((slow_away["lines"][0]["state"].as_str(), slow_away["lines"][0]["writes"].as_bool()), (Some("offline"), Some(false)));
        let failed = one("computer=k_up&seen=failed&since=1796547600000&tried=1").ok().expect("a line");
        assert_eq!(failed["lines"][0]["words"], "Couldn’t refresh from devbox · showing data from 12:00");
        assert!(failed["lines"][0].get("away").is_none(), "it's on");
        assert_eq!(failed["lines"][0]["tried"], "Tried just now");
        assert_eq!(one("computer=k_here&seen=failed").err().map(|refusal| refusal.status()), Some(StatusCode::NOT_FOUND));
        assert_eq!(one("computer=k_up&seen=maybe").err().map(|refusal| refusal.status()), Some(StatusCode::BAD_REQUEST));
    }

    #[test]
    fn retrying_a_computer_keeps_its_data_read_only_until_it_answers() {
        use std::sync::Arc;
        use crate::{
            directory::{Announcement, Member, PreparedRelease, Roster},
            manage::TRY_FOR,
            session::ComputerKind,
            setup_lists::{BridgeAdmission, controlled_reader},
        };

        let run = tempfile::tempdir().unwrap();
        let now = 1_796_547_600_000;
        let key = [7; 32];
        let id = encode(&key);
        let peer = Member { id: None, key, address: None, name: "Other".into(), kind: ComputerKind::Machine };
        let roster = Roster { here: None, name: "Here".into(), main: None, members: vec![peer] };
        let bridge = BridgeAdmission { release: PreparedRelease { version: "0.8.0".into(), sha256: "fixture".into() }, local_trial: false };
        let (reader, _published) = controlled_reader(run.path().to_owned(), roster, bridge, now);
        let mut view = (*reader.view()).clone();
        let check = |view: &View, at, expected, writes: bool| {
            let (reach, _) = peer_reach(view, &key, at);
            assert_eq!(reach, expected);
            let row = computer_row(id.clone(), "Other".into(), reach, false, "Here");
            for seen in ["failed", "slow", "never"] {
                let path = format!("kuvo/computers/stale?computer={id}&seen={seen}&since={now}");
                let answer = stale_lines(&path, std::slice::from_ref(&row), &HashMap::new(), at).ok().expect("a line");
                let line = &answer["lines"][0];
                assert_eq!(line["computer"], id);
                assert_eq!(line["writes"], writes, "{reach:?} after {seen}");
                if reach == Reach::Connected {
                    assert_ne!(line["state"], "offline");
                }
            }
        };
        Arc::make_mut(&mut view.announced).insert(id.clone(), Announcement { heard: Some(now), ..Default::default() });
        Arc::make_mut(&mut view.reach).unreachable(run.path(), &id, now + 1).unwrap();
        check(&view, now + 1, Reach::Away, false);
        Arc::make_mut(&mut view.reaching).insert(key, now + 2);
        check(&view, now + 2, Reach::Connecting, false);
        check(&view, now + 2 + TRY_FOR, Reach::Away, false);

        let retry = now + 3 + TRY_FOR;
        Arc::make_mut(&mut view.reaching).insert(key, retry);
        check(&view, retry, Reach::Connecting, false);
        Arc::make_mut(&mut view.reach).heard(run.path(), &id).unwrap();
        Arc::make_mut(&mut view.announced).get_mut(&id).unwrap().heard = Some(retry + 1);
        check(&view, retry + 1, Reach::Connected, true);
        check(&view, retry + TRY_FOR, Reach::Connected, true);
    }

    #[tokio::test(start_paused = true)]
    async fn queued_sends_back_off_together_across_restarts() {
        use crate::{directory::{ComputerKey, Member, Roster}, session::ComputerKind, setup_lists::ResidentPeers};
        use crate::ownership::{Action, Custody, CustodyFuture, CustodyStatus, Handle, Request, SetupState, Submitter};
        use std::sync::{Arc, atomic::{AtomicI64, AtomicUsize, Ordering}};
        struct Refuse(AtomicUsize);
        impl Custody for Refuse {
            fn wake(&self, _: ComputerKey) -> CustodyFuture<'_, bool> {
                self.0.fetch_add(1, Ordering::SeqCst);
                Box::pin(async { false })
            }
            fn hold<'a>(&'a self, _: ComputerKey, _: &'a Request, _: bool) -> CustodyFuture<'a, (CustodyStatus, crate::ownership::HoldWake)> { unreachable!() }
            fn take(&self) -> CustodyFuture<'_, Result<Option<(ComputerKey, Request)>, crate::ownership::Error>> { unreachable!() }
            fn ack<'a>(&'a self, _: ComputerKey, _: &'a str) -> CustodyFuture<'a, ()> { unreachable!() }
        }
        let home = tempfile::tempdir().unwrap();
        let key = [7; 32];
        let member = Member { id: None, key, address: Some([8; 16]), name: "Lab".into(), kind: ComputerKind::Machine };
        let roster = Roster { here: Some([1; 32]), name: "Here".into(), main: Some([1; 32]), members: vec![member] };
        let now = 1_796_547_600_000;
        let time = Arc::new(AtomicI64::new(now));
        let clock = time.clone();
        let peers = ResidentPeers::start(home.path(), roster, None, None, Arc::new(move || clock.load(Ordering::SeqCst))).await.unwrap();
        let devices = Devices::load(home.path(), "Here".into(), ComputerKind::Machine).await.unwrap().devices;
        let relay = Arc::new(Refuse(AtomicUsize::new(0)));
        let reopen = || {
            let mut reader = peers.reader().with_delivery_socket(true);
            reader.wakes = Default::default();
            Handle::new(reader, None, devices.clone(), || SetupState {
                id: Some(format!("set_{}", encode(&[1; 16]))), grants_current: true, ..Default::default()
            }).with_custody(Some(relay.clone()), false, move |_, peer| peer == &key)
        };
        let attachment = |n, at| Request {
            setup: format!("set_{}", encode(&[1; 16])), session: "ses_rented".into(),
            operation: encode(&[n; 32]), submitter: Submitter::Computer,
            action: Action::Deliver { message: json!({"savedAt":at,"draft":{"message":{"files":[{"kept":{"id":"file"}}]}}}) },
        };
        for (after, count) in [(0,1), (59,1), (1,2), (119,2), (1,3), (299,3), (1,4), (599,4), (1,5)] {
            let handle = reopen();
            time.fetch_add(after * 1000, Ordering::SeqCst);
            for n in [1,2,1,2] {
                assert_eq!(handle.hold_if_rental(key, &attachment(n, now)).await, CustodyStatus::Refused);
            }
            assert_eq!(relay.0.load(Ordering::SeqCst), count);
        }
        let handle = reopen();
        // Both queues are already populated at reconnect. Whichever
        // driver gets there first covers the other, even after a restart.
        let publish = || kuvo_store::send_order::begin(&home.path().join("run")).unwrap().number;
        let draft = publish();
        let letter = publish();
        handle.delivery_waiting([(key, draft)].into());
        handle.hold_if_rental(key, &attachment(1, now)).await;
        assert_eq!(relay.0.load(Ordering::SeqCst), 6, "a later send can try again");
        reopen().start_for_letter(key, letter);
        tokio::task::yield_now().await;
        assert_eq!(relay.0.load(Ordering::SeqCst), 6, "the same burst retried from the other queue");
        reopen().start_for_letter(key, publish());
        tokio::task::yield_now().await;
        assert_eq!(relay.0.load(Ordering::SeqCst), 7);
    }

    #[tokio::test(start_paused = true)]
    async fn a_refused_or_timed_out_start_waits_for_a_new_attempt() {
        use crate::{directory::{ComputerKey, Member, Roster}, session::ComputerKind, setup_lists::{BridgeAdmission, controlled_reader}, directory::PreparedRelease};
        use crate::ownership::{Custody, CustodyFuture, CustodyStatus, Handle, Request, SetupState, WakeStatus};
        use std::sync::{Arc, atomic::{AtomicUsize, Ordering}};
        struct Relay(AtomicUsize);
        impl Custody for Relay {
            fn wake(&self, _: ComputerKey) -> CustodyFuture<'_, bool> {
                Box::pin(async {
                    let n = self.0.fetch_add(1, Ordering::SeqCst);
                    tokio::task::yield_now().await;
                    n != 0
                })
            }
            fn hold<'a>(&'a self, _: ComputerKey, _: &'a Request, _: bool) -> CustodyFuture<'a, (CustodyStatus, crate::ownership::HoldWake)> { unreachable!() }
            fn take(&self) -> CustodyFuture<'_, Result<Option<(ComputerKey, Request)>, crate::ownership::Error>> { unreachable!() }
            fn ack<'a>(&'a self, _: ComputerKey, _: &'a str) -> CustodyFuture<'a, ()> { unreachable!() }
        }
        let home = tempfile::tempdir().unwrap();
        let key = [7; 32];
        let member = Member { id: None, key, address: None, name: "Lab".into(), kind: ComputerKind::Machine };
        let roster = Roster { here: Some([1; 32]), name: "Here".into(), main: Some([1; 32]), members: vec![member] };
        let (reader, publish) = controlled_reader(home.path().to_owned(), roster, BridgeAdmission {
            release: PreparedRelease { version: "0.8.0".into(), sha256: "same".into() }, local_trial: false,
        }, 1_796_547_600_000);
        publish.send_modify(|view| Arc::make_mut(view).relay_connected = true);
        let devices = Devices::load(home.path(), "Here".into(), ComputerKind::Machine).await.unwrap().devices;
        let relay = Arc::new(Relay(AtomicUsize::new(0)));
        let handle = Handle::new(reader, None, devices, || SetupState {
            id: Some(format!("set_{}", encode(&[1; 16]))), grants_current: true, ..Default::default()
        }).with_custody(Some(relay.clone()), false, move |_, peer| peer == &key);
        let first = handle.before_work(key, &["moves"]);
        let second = handle.before_work(key, &["projects.remove.remote"]);
        let (a, b) = tokio::join!(first, second);
        assert_eq!(a.unwrap_err().to_string(), "Couldn’t wake Lab.");
        assert!(b.is_err());
        assert!(!handle.wake_rental(key, false).await);
        assert_eq!(relay.0.load(Ordering::SeqCst), 1);
        let since = tokio::time::Instant::now();
        assert!(handle.before_work(key, &[]).await.is_err());
        assert_eq!(since.elapsed(), WakeStatus::WORK_WAITS);
        assert!(!handle.wake_rental(key, false).await);
        assert_eq!(relay.0.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn rental_standby_agrees_with_the_update_and_current_plan() {
        use std::sync::Arc;
        use crate::{directory::{Announcement, Member, Roster}, session::ComputerKind, setup_lists::ResidentPeers};

        let home = tempfile::tempdir().unwrap();
        let now = 1_796_547_600_000;
        let key = [7; 32];
        let id = encode(&key);
        let peer = Member { id: None, key, address: Some([8; 16]), name: "Other".into(), kind: ComputerKind::Machine };
        let roster = Roster { here: Some([1; 32]), name: "Here".into(), main: Some([1; 32]), members: vec![peer] };
        let peers = ResidentPeers::start(home.path(), roster, None, None, Arc::new(move || now)).await.unwrap();
        let wake = crate::session_follow::Follows::new(peers.reader(), None, peers.reach_again());
        let mut view = (*peers.reader().view()).clone();
        let features = Some(vec![crate::manage::RENTAL_GUEST_FEATURE.into()]);
        Arc::make_mut(&mut view.announced).insert(id.clone(), Announcement { heard: Some(now), features, ..Default::default() });
        Arc::make_mut(&mut view.reach).unreachable(&home.path().join("run"), &id, now + 1).unwrap();
        let mut rental: GetKuvoComputersStatus200ComputersItemSandbox = serde_json::from_value(json!({ "id":"sb_1", "plan":"pro", "billing":"monthly", "state":"ready", "sleeping":true,
            "computerKey":id, "pendingPlan":null, "pendingBilling":null, "overCapacity":false,
            "subscriptionId":"sub_1", "renews":null, "status":"active" })).unwrap();
        assert!(view.wakes_by_itself(&key));
        view.rental_plans = Some(Arc::new([(key, crate::setup_lists::RentalPlan::of(&rental))].into()));
        let list = computers(&view, now + 1, Default::default(), &Default::default(), Some(std::slice::from_ref(&rental)), &wake);
        assert!(list.computers.iter().any(|row| row.key == id && on_standby(row)));
        assert!(list.setup_update.unwrap().away.is_empty());
        let row = list.computers.iter().find(|row| row.key == id).unwrap();
        let status = row.sandbox.as_ref().unwrap().bot_status.as_ref().unwrap();
        assert!(status.asleep);
        assert_eq!(status.words, "Asleep on Other");
        for sleeping in [Some(false), None] {
            rental.sleeping = sleeping;
            let list = computers(&view, now + 1, Default::default(), &Default::default(), Some(std::slice::from_ref(&rental)), &wake);
            let row = list.computers.iter().find(|row| row.key == id).unwrap();
            assert!(row.sandbox.as_ref().unwrap().bot_status.is_none());
        }
        // The relay accepts a message while the service still says sleeping.
        // The same wake that changes the Computers row takes precedence for its bots.
        use crate::directory::ComputerKey;
        use crate::ownership::{Action, Custody, CustodyFuture, CustodyStatus, Handle, Request, SetupState, Submitter};
        struct Relay;
        impl Custody for Relay {
            fn hold<'a>(&'a self, _: ComputerKey, _: &'a Request, _: bool) -> CustodyFuture<'a, (CustodyStatus, crate::ownership::HoldWake)> {
                Box::pin(async { (CustodyStatus::Held(tokio::time::Instant::now() + std::time::Duration::from_secs(300)), crate::ownership::HoldWake::Accepted) })
            }
            fn take(&self) -> CustodyFuture<'_, Result<Option<(ComputerKey, Request)>, crate::ownership::Error>> { unreachable!() }
            fn ack<'a>(&'a self, _: ComputerKey, _: &'a str) -> CustodyFuture<'a, ()> { unreachable!() }
        }
        let devices = Devices::load(home.path(), "Here".into(), ComputerKind::Machine).await.unwrap().devices;
        let setup = format!("set_{}", encode(&[1; 16]));
        let message = Request {
            setup: setup.clone(), session: "ses_rented".into(), operation: encode(&[2; 32]),
            submitter: Submitter::Computer, action: Action::Submit { draft: json!({"id":"msg_held"}) },
        };
        let handle = Handle::new(peers.reader().with_delivery_socket(true), None, devices, move || SetupState {
            id: Some(setup.clone()), grants_current: true, ..Default::default()
        }).with_custody(Some(Arc::new(Relay)), false, move |_, peer| peer == &key);
        assert!(matches!(handle.hold_if_rental(key, &message).await, CustodyStatus::Held(_)));
        rental.sleeping = Some(true);
        let list = computers(&view, now + 1, Default::default(), &Default::default(), Some(&[rental]), &wake.with_rentals(handle));
        let row = list.computers.iter().find(|row| row.key == id).unwrap();
        assert_eq!(row.reach, Reach::Connecting);
        let status = row.sandbox.as_ref().unwrap().bot_status.as_ref().unwrap();
        assert!(!status.asleep);
        assert_eq!(status.words, "Waking Other…");
        let path = format!("?computer={id}&seen=failed");
        let line = stale_lines(&path, &list.computers, &HashMap::new(), now + 1).ok().unwrap();
        assert_eq!(line["lines"][0]["state"], "standby");
        assert_eq!(line["lines"][0]["retrying"], status.words);
        // Waking is said also where nothing of it was read, and after a try that failed before.
        let path = format!("?computer={id}&seen=never&tried=1");
        let line = stale_lines(&path, &list.computers, &HashMap::new(), now + 1).ok().unwrap();
        assert_eq!(line["lines"][0]["words"], status.words);
        assert!(line["lines"][0]["retry"].is_null());

        view.rental_plans = Some(Arc::default());
        assert!(!view.wakes_by_itself(&key));
    }

    /// Standby is omitted from the offline list. Settings can use a retained tab or ask to wake.
    #[test]
    fn sleeping_sandbox_settings_wake_only_for_a_missing_page_or_change() {
        let now = 1_796_547_600_000;
        let rented = |key: &str, state: &str, says: serde_json::Value| {
            let mut row = computer_row(key.into(), "Sandbox".into(), Reach::Away, false, "Studio");
            let mut sandbox = json!({ "id": "sb_1", "plan": "pro", "billing": "monthly", "state": state, "computerKey": key, "pendingPlan": null,
                "pendingBilling": null, "overCapacity": false, "subscriptionId": "sub_1", "renews": null, "status": "active" });
            sandbox.as_object_mut().unwrap().extend(says.as_object().unwrap().clone());
            row.sandbox = Some(serde_json::from_value(sandbox).expect("a rental as the route has it"));
            row
        };
        let mut rows = rows();
        rows.push(rented("k_standby", "ready", json!({ "standby": { "words": STANDBY } })));
        rows.push(rented("k_ended", "ended", json!({ "line": { "words": "Deletes in 2 days", "tone": "urgent" },
            "banner": { "title": "Plan ended", "deletesAt": "2026-12-08T09:00:00.000Z", "fileName": "Sandbox-export.tar",
                "exportLabel": "Export Data", "resubscribeLabel": "Resubscribe", "heading": "Deletes in 2 days" } })));
        // (Being reached again, or switching to a new version: it isn't asleep, and nothing is wrong.)
        let mut back = rented("k_back", "ready", json!({}));
        back.reach = Reach::Connecting;
        rows.push(back);
        // (One that's neither, and can't be reached, is said as any other.)
        rows.push(rented("k_failed", "failed", json!({})));
        let lines = |query: &str| stale_lines(&format!("kuvo/computers/stale?zone=Europe/Istanbul{query}"), &rows, &HashMap::new(), now).ok().expect("lines")["lines"]
            .as_array().unwrap().iter().map(|line| line["computer"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
        assert_eq!(lines(""), ["k_away", "k_failed"]);
        for seen in ["failed", "slow", "never"] {
            let answer = stale_lines(&format!("?computer=k_standby&seen={seen}"), &rows, &HashMap::new(), now).ok().unwrap();
            let line = &answer["lines"][0];
            assert_eq!(line["state"], if seen == "never" { "wake" } else { "standby" });
            assert_eq!(line["writes"], seen != "never");
            assert_eq!(line["words"], if seen == "never" { "On standby" } else { "On standby · Showing last known settings" });
            assert_eq!(line["detail"].as_str(), (seen == "never").then_some("Shows once Sandbox is awake."));
            assert_eq!(line["retry"].as_str(), (seen == "never").then_some("Wake"));
            let failed = stale_lines(&format!("?computer=k_standby&seen={seen}&tried=1"), &rows, &HashMap::new(), now).ok().unwrap();
            assert!(failed["lines"][0]["retry"].is_string());
            assert!(lines(&format!("&computer=k_ended&seen={seen}")).is_empty(), "ended, {seen}");
            assert_eq!(lines(&format!("&computer=k_failed&seen={seen}")), ["k_failed"]);
            let back = &stale_lines(&format!("?computer=k_back&seen={seen}"), &rows, &HashMap::new(), now).ok().unwrap()["lines"][0];
            assert_eq!((back["state"].as_str(), back["writes"].as_bool()), (Some("connecting"), Some(false)));
            assert_eq!(back["detail"].as_str(), (seen == "never").then_some("Shows once Sandbox is back."));
        }
    }
}

#[cfg(test)]
mod tools_tests {
    use super::*;

    #[test]
    fn files_and_changes_open_in_a_folder_of_any_computer() {
        let features = ["folders.files".to_owned(), "git.status".to_owned()];
        for folder in ["/work/app", r"C:\work\app", "d:/work/app", r"\\server\share\app"] {
            let tools = tools(Some(folder), &features);
            assert!(tools.ready.files && tools.ready.changes, "{folder}");
        }
        for folder in [None, Some(""), Some("app"), Some("C:app")] {
            let tools = tools(folder, &features);
            assert!(!tools.ready.files && !tools.ready.changes, "{folder:?}");
        }
    }
}
