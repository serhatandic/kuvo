//! The local composer's durable handoff and receipt feed.

use kuvo_os::timer_fires::{self, Timer};
use std::{
    collections::{BTreeMap, HashMap},
    io,
    path::{Path, PathBuf},
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use futures_util::StreamExt;
use http::StatusCode;
use http_body_util::BodyExt;
use kuvo_protocol::routes::{
    delete_kuvo_sessions_id_delivery_message as remove,
    get_kuvo_data_messages_operation as receipt,
    get_kuvo_data_messages_operation_events as receipt_events,
    get_kuvo_sessions_id_delivery as read, get_kuvo_sessions_id_delivery_events as events,
    get_kuvo_sessions_id_delivery_message_edit as open_edit, post_kuvo_data_messages as addressed,
    post_kuvo_sessions_id_delivery as save, post_kuvo_sessions_id_delivery_message_ack as ack,
    post_kuvo_sessions_id_delivery_message_edit as save_edit,
    post_kuvo_sessions_id_delivery_message_now as now,
    post_kuvo_sessions_id_delivery_message_steer as steer, post_kuvo_sessions_id_submit as submit,
};
use kuvo_server::{
    Access, Caller, JsonLine, LocalOrigin, Refusal, Registry, RouteCall, RouteReply, Transport,
};
use kuvo_wire::keys::{decode_exact, encode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::{
    sync::{Notify, mpsc, watch},
    task::JoinHandle,
    time::Instant,
};

use crate::{
    Engine, LocalSessions, OwnedRequest, OwnerAction, OwnerMail, Submitter, Unanswered, disk,
    queue, sessions,
    typed::{self, Draft},
};

pub(crate) mod files;
mod owner_queue;


#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "lowercase")]
enum Outcome {
    Pending {
        message: String,
    },
    Committed {
        #[serde(rename = "acceptedAt")]
        accepted_at: u64,
    },
    Interrupted {
        message: String,
    },
}

#[derive(Clone, Serialize, Deserialize)]
struct Receipt {
    operation: String,
    owner: String,
    #[serde(flatten)]
    outcome: Outcome,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    submission: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    session: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    digest: Option<String>,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Mode {
    Steer,
    Now,
}

impl Mode {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Steer => "steer",
            Self::Now => "now",
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Operation {
    setup: String,
    record: String,
    operation: String,
    owner: String,
    body: Value,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    draft: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    delivery: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    scoped: bool,
    submitter: Submitter,
    #[serde(skip_serializing_if = "Option::is_none")]
    delivery_mode: Option<Mode>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Removed {
    id: String,
    draft: String,
    words: String,
    files: Vec<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    receipt: Option<String>,
}

#[derive(Clone, Copy)]
enum Edit {
    TakeBack,
    Acknowledge,
    SetMode(Mode),
    /// Its words and files, for Edit to open.
    Open,
    /// Its words and files changed in its place.
    Change,
}

/// An edit of a draft still waiting here, from the revision it was opened at.
#[derive(Deserialize)]
struct Changed {
    words: String,
    revision: u32,
    files: Option<Vec<Value>>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Saved {
    #[serde(default)]
    format_version: u32,
    record: String,
    setup: String,
    digest: String,
    receipt: Receipt,
    #[serde(default)]
    at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    queue_number: Option<u64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    draft: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    delivery: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    scoped: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    submitter: Option<Submitter>,
    #[serde(skip_serializing_if = "Option::is_none")]
    queued_delivery: Option<Operation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    queued_submission: Option<Operation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    queued_message: Option<Operation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    parked: Option<Operation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    submission: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    removed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    removal_token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    removed_delivery: Option<Removed>,
    /// How many times it was edited while it waited here.
    #[serde(default, skip_serializing_if = "is_zero")]
    revision: u32,
    /// Handed to its conversation's computer once with no answer yet: it may be there. Only that
    /// computer can say now, so it's that computer's to settle (the next try, which it takes once
    /// by its operation), not here's to change or take back.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    tried: bool,
}

fn is_zero(revision: &u32) -> bool {
    *revision == 0
}

impl Saved {
    fn author_matches(&self, viewer: &Submitter) -> bool {
        self.submitter
            .as_ref()
            .is_some_and(|author| author.author_matches(viewer))
    }

    fn queued(&self) -> Option<&Operation> {
        self.queued_delivery
            .as_ref()
            .or(self.queued_submission.as_ref())
            .or(self.queued_message.as_ref())
    }
}

fn hash(mut value: Value) -> String {
    value.sort_all_objects();
    URL_SAFE_NO_PAD.encode(Sha256::digest(value.to_string()))
}

fn operation(setup: &str, session: &str, id: &str) -> String {
    hash(json!(["delivery-v1", setup, session, id]))
}

fn message_operation(setup: &str, session: &str, id: &str) -> String {
    hash(json!([setup, hash(json!([session, id]))]))
}

impl Operation {
    fn canonical_key(&self) -> Option<String> {
        let id = self.body["id"]
            .as_str()
            .filter(|id| crate::send::valid_id(id))?;
        if self.delivery {
            Some(operation(&self.setup, &self.record, id))
        } else if self.scoped {
            crate::submissions::key(&self.record, &self.setup, &self.owner, &self.body)
        } else {
            Some(message_operation(&self.setup, &self.record, id))
        }
    }
}

fn valid_key(key: &str) -> bool {
    key.len() == 43
        && key
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn store_error(_: io::Error) -> Refusal {
    Refusal::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "This computer couldn’t save the message receipt. Try again in a moment.",
    )
}

fn gone() -> Refusal {
    Refusal::new(
        StatusCode::NOT_FOUND,
        "There’s no such message operation here.",
    )
}

struct Target {
    setup: String,
    owner: String,
    name: Option<String>,
    /// How the conversation's computer takes what's held for it.
    mail: OwnerMail,
    /// Whether it brings a message's files itself. None: it hasn't been heard from yet.
    brings: Option<bool>,
    submitter: Submitter,
}

impl Target {
    fn for_session<T>(
        engine: &Engine,
        call: &RouteCall<T>,
        session: &str,
    ) -> Result<Self, Refusal> {
        let submitter = Submitter::from_request(&call.request.caller)?;
        let scope = engine
            .ownership
            .as_ref()
            .map(|authority| authority.scope(session, None))
            .transpose()?;
        let setup = scope
            .as_ref()
            .and_then(|scope| scope.setup.clone())
            .unwrap_or_default();
        let computer =
            crate::query(&call.request.path, "computer").unwrap_or_else(|| "here".into());
        if computer == "here"
            || scope
                .as_ref()
                .and_then(|scope| scope.here)
                .is_some_and(|key| encode(&key) == computer)
        {
            // (This computer by the name its setup has: a Mac's link file holds none.)
            let name = engine
                .ownership
                .as_ref()
                .and_then(|ownership| ownership.here());
            return Ok(Self {
                setup,
                owner: "here".into(),
                name: name.map(|here| here.name).filter(|name| !name.is_empty()),
                mail: OwnerMail::Requests,
                brings: None,
                submitter,
            });
        }
        if !valid_key(&computer) {
            return Err(Refusal::new(
                StatusCode::BAD_REQUEST,
                "Name the conversation’s computer.",
            ));
        }
        let owner = scope
            .and_then(|scope| scope.owner)
            .filter(|owner| owner.key.is_some_and(|key| encode(&key) == computer))
            .or_else(|| {
                engine
                    .ownership
                    .as_ref()?
                    .members()
                    .into_iter()
                    .find(|owner| owner.key.is_some_and(|key| encode(&key) == computer))
            })
            .filter(|_| !setup.is_empty())
            .ok_or_else(|| {
                Refusal::new(
                    StatusCode::NOT_FOUND,
                    "There’s no such computer in this setup.",
                )
            })?;
        Ok(Self {
            setup,
            owner: computer,
            mail: OwnerMail::of(&owner.features),
            brings: files::brings(&owner.features),
            name: Some(owner.name),
            submitter,
        })
    }

    fn named(&self) -> &str { self.name.as_deref().unwrap_or("That computer") }

    fn owns(&self, saved: &Saved) -> bool {
        self.setup == saved.setup
            && self.owner == saved.receipt.owner
            && saved.author_matches(&self.submitter)
    }

    /// A change already waiting on a send can wait for its retry while the
    /// destination is still answering. An away computer gets a busy answer.
    fn reachable(&self, engine: &Engine, session: &str) -> bool {
        let Some(key) = decode_exact(&self.owner) else {
            return false;
        };
        let Some(authority) = &engine.ownership else {
            return false;
        };
        let Ok(scope) = authority.scope(session, None) else {
            return false;
        };
        if scope.held || scope.setup.as_deref() != Some(&self.setup) {
            return false;
        }
        if let Some(owner) = scope.owner {
            return owner.key == Some(key) && owner.reachable;
        }
        authority
            .members()
            .iter()
            .any(|owner| owner.key == Some(key) && owner.reachable)
    }
}

#[derive(Clone)]
pub(crate) struct Delivery {
    store: PathBuf,
    /// Where the box keeps the files messages carry, which a waiting one's files are addressed by.
    kept: kuvo_store::message_files::Kept,
    name: String,
    wake: mpsc::Sender<()>,
    reach: watch::Sender<u64>,
    changes: watch::Receiver<u64>,
    updates: watch::Sender<u64>,
    sending: Sending,
    /// The decision writer, held while the queue reads its records and which first tries are
    /// out, so the two agree (#5323).
    writer: Arc<tokio::sync::Semaphore>,
    _task: Arc<Task>,
}

struct Task(JoinHandle<()>);
impl Drop for Task {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn file(root: &Path, family: &str, key: &str) -> PathBuf {
    root.join(family).join(format!("{key}.json"))
}

fn delivery_record(saved: &Saved, key: &str) -> bool {
    saved.format_version <= 1
        && saved.receipt.operation == key
        && (saved.delivery && saved.receipt.owner == "here" || valid_key(&saved.receipt.owner))
}

async fn lookup(root: &Path, key: &str) -> io::Result<Option<Saved>> {
    if !valid_key(key) {
        return Ok(None);
    }
    // (Settling writes its receipt, then takes it out of the outbox: one that did so between these
    // two reads is in its receipt by now.)
    for family in ["message-receipts", "outbox", "message-receipts"] {
        if let Some(saved) = disk::read::<Saved>(&file(root, family, key)).await? {
            if saved.format_version > 1 {
                return Err(io::Error::other("Unsupported message receipt format."));
            }
            return Ok(delivery_record(&saved, key).then_some(saved));
        }
    }
    Ok(None)
}

async fn pending(root: &Path) -> io::Result<Vec<(Saved, Operation)>> {
    pending_with_retry(root).await.map(|(rows, _)| rows)
}

impl Engine {
    /// How many messages wait here for each computer, by its key.
    pub async fn waiting_messages(&self) -> HashMap<String, usize> {
        let mut waiting = HashMap::new();
        for (_, operation) in pending(&self.home.join("run/owned-data")).await.unwrap_or_default() {
            *waiting.entry(operation.owner).or_default() += 1;
        }
        waiting
    }

    /// Unsettled delivery work must be flushed or handed to its owner before sleeping.
    pub async fn rental_delivery_pending(&self) -> bool {
        pending_with_retry(&self.home.join("run/owned-data"))
            .await
            .map_or(true, |(rows, retry)| retry || !rows.is_empty())
    }
}

async fn pending_with_retry(root: &Path) -> io::Result<(Vec<(Saved, Operation)>, bool)> {
    let mut list = match tokio::fs::read_dir(root.join("outbox")).await {
        Ok(list) => list,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok((Vec::new(), false)),
        Err(error) => return Err(error),
    };
    let mut saved = Vec::new();
    let mut retry = false;
    while let Some(entry) = list.next_entry().await? {
        let name = entry.file_name();
        let Some(key) = name
            .to_str()
            .and_then(|name| name.strip_suffix(".json"))
            .filter(|key| valid_key(key))
        else {
            continue;
        };
        let found = match lookup(root, key).await {
            Ok(Some(found)) => found,
            Ok(None) => continue,
            Err(error) => {
                // Malformed/unsupported records need a file change, not a recurring retry.
                retry |= error.kind() != io::ErrorKind::InvalidData
                    && error.kind() != io::ErrorKind::Other;
                continue;
            }
        };
        if let Some(op) = found.queued().cloned()
            && matches!(found.receipt.outcome, Outcome::Pending { .. })
            && op.setup == found.setup
            && op.operation == key
            && op.owner == found.receipt.owner
            && op.record == found.record
            && found.submitter.as_ref() == Some(&op.submitter)
            && op.delivery == found.delivery
            && op.scoped == found.scoped
            && op.draft == found.draft
            && op.canonical_key().as_deref() == Some(key)
            && sessions::valid_id(&found.record)
        {
            saved.push((found, op));
        }
    }
    saved.sort_by(|(a, _), (b, _)| {
        a.at.cmp(&b.at)
            .then(a.receipt.operation.cmp(&b.receipt.operation))
    });
    Ok((saved, retry))
}

async fn finish(
    engine: &Engine,
    list: &LocalSessions,
    root: &Path,
    mut saved: Saved,
    op: Operation,
    first: bool,
    behind: Option<Instant>,
) -> io::Result<Try> {
    let Some(id) = op.body["id"].as_str().map(str::to_owned) else {
        return Ok(Try::NotTaken);
    };
    let result = if op.owner == "here" {
        if behind.is_some() {
            return Ok(Try::NotTaken);
        }
        apply_delivery(engine, list, op, None)
            .await
            .map_err(Unanswered::Refused)
    } else {
        contact_owner(engine, op, saved.at, first, behind).await
    };
    let (status, response) = match result {
        Ok(response) => (StatusCode::OK, response),
        Err(Unanswered::Lost(_)) => return Ok(Try::MaybeThere),
        Err(Unanswered::Custody(until)) => return Ok(Try::Held(until)),
        Err(Unanswered::Refused(error)) => {
            let response = error.reply();
            if response.status.is_server_error() {
                return Ok(Try::NotTaken);
            }
            let status = response.status;
            let body = response
                .body
                .collect()
                .await
                .ok()
                .and_then(|body| serde_json::from_slice(&body.to_bytes()).ok())
                .unwrap_or_default();
            (status, body)
        }
    };
    if response["ambiguous"] == true {
        return Ok(Try::MaybeThere);
    }
    if crate::session_move::refused(status, &response) {
        return Ok(Try::NotTaken);
    }
    saved.receipt.outcome =
        if status == StatusCode::OK && (!saved.draft || response["message"] == id) {
            Outcome::Committed {
                accepted_at: response["acceptedAt"].as_u64().unwrap_or_else(disk::now),
            }
        } else {
            let message = response["answer"]["error"]
                .as_str()
                .or_else(|| response["message"].as_str())
                .unwrap_or("The message could not be sent.")
                .to_owned();
            Outcome::Interrupted { message }
        };
    saved.parked = saved
        .queued_submission
        .take()
        .filter(|_| matches!(saved.receipt.outcome, Outcome::Interrupted { .. }));
    saved.queued_delivery = None;
    saved.queued_message = None;
    let key = &saved.receipt.operation;
    let _writer = engine
        .decision_writer
        .acquire()
        .await
        .expect("the decision writer stays open");
    if !lookup(root, key)
        .await?
        .is_some_and(|current| !current.removed && current.queued().is_some())
    {
        return Ok(Try::Settled);
    }
    disk::durable(file(root, "message-receipts", key), saved.clone()).await?;
    let _ = tokio::fs::remove_file(file(root, "outbox", key)).await;
    files::forget(root, key).await;
    Ok(Try::Settled)
}

/// How one try of a message ended.
enum Try {
    /// It went, or was refused for good: its receipt says which.
    Settled,
    /// It isn't there: refused for now, or stopped here before any of it went.
    NotTaken,
    /// It went, and no answer came (or one that can't say): it may be there.
    MaybeThere,
    /// The relay holds this operation; later operations can join it in order, not send direct.
    Held(Instant),
}

/// Whether its conversation here has the message, waiting in its queue or delivered. Unknown
/// (the conversation can't be read now) is an error: nothing is handed back meanwhile.
async fn arrived(engine: &Engine, session: &str, id: &str) -> Result<bool, Refusal> {
    let Some(place) = queue::Place::passive(engine, session).await else {
        return Ok(false);
    };
    queue::reached(engine, place.target(), session, id)
        .await
        .map_err(|_| checking())
}

fn checking() -> Refusal {
    Refusal::json(
        StatusCode::CONFLICT,
        json!({ "message": "Kuvo is checking whether the conversation has it.", "busy": true }),
    )
}

/// Busy while the conversation's computer may have the message: only it can say, once it
/// answers.
fn awaiting(target: &Target) -> Refusal {
    match target
        .name
        .as_deref()
        .filter(|name| target.owner != "here" && !name.is_empty())
    {
        Some(name) => Refusal::json(
            StatusCode::CONFLICT,
            json!({ "message": format!("Waiting for {name} to answer before this can change."), "busy": true }),
        ),
        None => checking(),
    }
}

/// Park before marking the draft tried. A change of membership, owner or reach
/// wakes this lane. Unknown reach still goes to the transport for a small probe.
fn waiting_for_owner(engine: &Engine, op: &Operation) -> bool {
    let Some(authority) = &engine.ownership else { return false };
    let Ok(scope) = authority.scope(&op.record, None) else { return false };
    if scope.held { return true }
    let Some(key) = decode_exact(&op.owner) else { return false };
    scope.setup.as_deref() == Some(&op.setup)
        && scope.owner.as_ref().and_then(|owner| owner.key).is_none_or(|owner| owner == key)
        && authority.delivery_away(key)
}

async fn next_owner_change(owner: &mut Option<crate::ownership::OwnershipChanges>) {
    match owner {
        Some(events) => {
            if events.next().await.is_none() {
                *owner = None;
            }
        }
        None => std::future::pending().await,
    }
}

async fn retry_delivery(at: Option<Instant>) {
    match at {
        Some(at) => timer_fires::sleep_until(Timer::DeliveryRecovery, at).await,
        None => std::future::pending().await,
    }
}

/// `saved_at`: when it was saved here, for its computer to keep where it waited.
async fn contact_owner(
    engine: &Engine,
    mut op: Operation,
    saved_at: u64,
    first: bool,
    behind: Option<Instant>,
) -> Result<Value, Unanswered> {
    let unavailable = || {
        Refusal::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Waiting for the conversation’s computer.",
        )
    };
    let authority = engine.ownership.as_ref().ok_or_else(unavailable)?;
    let key = decode_exact(&op.owner).ok_or_else(unavailable)?;
    let scope = authority.scope(&op.record, None)?;
    if scope.held {
        return Err(unavailable().into());
    }
    if scope.setup.as_deref() != Some(&op.setup)
        || scope
            .owner
            .as_ref()
            .and_then(|owner| owner.key)
            .is_some_and(|owner| owner != key)
    {
        return Err(Refusal::new(StatusCode::CONFLICT, "The conversation’s owner changed.").into());
    }
    // (One that needs the update first is waited for: it's said so in the receipt.)
    let owner_features = match &scope.owner {
        Some(owner) => owner.features.clone(),
        None => authority
            .members()
            .into_iter()
            .find(|owner| owner.key == Some(key))
            .map(|owner| owner.features)
            .unwrap_or_default(),
    };
    if OwnerMail::of(&owner_features) == OwnerMail::Neither {
        return Err(unavailable().into());
    }
    // (Saved before it was heard from, or it went back to an earlier Kuvo.)
    if files::waits(&op.body) && files::brings(&owner_features) != Some(true) {
        if owner_features.is_empty() || !files::fits(&op.body) {
            return Err(unavailable().into());
        }
        files::in_message(&mut op.body).await?;
    }
    let awaiting_announcement = op.delivery && scope.owner.is_none();
    let request = OwnedRequest {
        setup: op.setup,
        session: op.record,
        operation: op.operation,
        submitter: op.submitter,
        action: if op.scoped {
            OwnerAction::Submit { draft: op.body }
        } else if op.delivery {
            OwnerAction::Deliver {
                message: json!({"draft":op.body,"deliveryMode":op.delivery_mode,"savedAt":saved_at}),
            }
        } else {
            OwnerAction::Deliver {
                message: json!({"prompt":op.body}),
            }
        },
    };
    let answer = if let Some(until) = behind {
        // Reading the saved draft or its files can itself outlast custody.
        if until <= Instant::now() { return Err(unavailable().into()); }
        authority.hold(key, request, (!first).then_some(until)).await?
    } else if first {
        authority.request(key, request, OWNER_WAIT).await?
    } else {
        authority.resume_delivery(key, request, OWNER_WAIT).await?
    };
    // (An answer that can't be read can't say whether it took it.)
    let status =
        StatusCode::from_u16(answer.status).map_err(|_| Unanswered::Lost(unavailable()))?;
    if awaiting_announcement && status == StatusCode::CONFLICT {
        return Err(unavailable().into());
    }
    // COMPAT(2027-03-11): A released owner could answer a move fence with just a 409 and
    // a message. An unclassified refusal from such an owner can't tell us that it's safe
    // to finish the saved delivery as failed. Wait for it to answer again (or for ownership
    // to change), rather than treating any particular English sentence as a reason.
    // Goes when no supported owner or rollback release lacks moves.refusal-reason.
    if status == StatusCode::CONFLICT
        && !owner_features.iter().any(|feature| feature == crate::session_move::REFUSAL_REASON_FEATURE)
        && answer.body.as_object().is_some_and(|fields| fields.len() == 1 && fields.contains_key("message"))
    {
        return Err(unavailable().into());
    }
    if status.is_success() {
        Ok(answer.body)
    } else {
        Err(Refusal::json(status, answer.body).into())
    }
}

pub(crate) async fn receive(
    engine: &Engine,
    list: &LocalSessions,
    peer: crate::ComputerKey,
    request: OwnedRequest,
    message: Value,
) -> Result<Value, Refusal> {
    let bad = || {
        Refusal::new(
            StatusCode::BAD_REQUEST,
            "Use the original owner and stable message ID.",
        )
    };
    let authority = engine.ownership.as_ref().ok_or_else(bad)?;
    let scope = authority.scope(&request.session, None)?;
    if scope.held {
        return Err(Refusal::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Waiting for the conversation’s computer.",
        ));
    }
    if scope.setup.as_deref() != Some(&request.setup)
        || !scope.owner.is_some_and(|owner| owner.local)
    {
        return Err(Refusal::new(
            StatusCode::CONFLICT,
            "The conversation’s owner changed.",
        ));
    }
    if let Some(prompt) = message["prompt"].as_object() {
        let id = prompt
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| crate::send::valid_id(id))
            .ok_or_else(bad)?;
        // (The earlier Kuvo names one by who sent it, to a computer it doesn't know takes
        // operations of its own, as it takes them itself.)
        let sent_as = hash(json!([request.setup, encode(&peer), request.session, id]));
        if request.operation != message_operation(&request.setup, &request.session, id)
            && request.operation != sent_as
            || !valid_addressed(&message["prompt"])
        {
            return Err(bad());
        }
        request.submitter.authorize(authority.as_ref())?;
        let caller = request.submitter.caller(authority.clone(), true);
        return crate::send::send_draft(engine, list, &request.session, prompt.clone(), &caller)
            .await;
    }
    let id = message["draft"]["id"]
        .as_str()
        .filter(|id| crate::send::valid_id(id))
        .ok_or_else(bad)?;
    if request.operation != operation(&request.setup, &request.session, id) {
        return Err(bad());
    }
    let mut draft = message["draft"].clone();
    if files::waits(&draft) {
        request.submitter.authorize(authority.as_ref())?;
        files::bring(engine, peer, &request.session, &mut draft).await?;
    }
    let delivery_mode =
        serde_json::from_value(message["deliveryMode"].clone()).map_err(|_| bad())?;
    let from = typed::Waited {
        computer: encode(&peer),
        saved_at: message["savedAt"].as_u64(),
        arrived_at: disk::now(),
    };
    apply_delivery(
        engine,
        list,
        Operation {
            setup: request.setup,
            record: request.session,
            operation: request.operation,
            owner: "here".into(),
            body: draft,
            draft: true,
            delivery: true,
            scoped: false,
            submitter: request.submitter,
            delivery_mode,
        },
        Some(from),
    )
    .await
}

/// `from`: the computer it waited on, for one sent from another.
async fn apply_delivery(
    engine: &Engine,
    list: &LocalSessions,
    op: Operation,
    from: Option<typed::Waited>,
) -> Result<Value, Refusal> {
    let caller = if let Some(authority) = &engine.ownership {
        let scope = authority.scope(&op.record, None)?;
        if scope.held {
            return Err(Refusal::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "Waiting for the conversation’s computer.",
            ));
        }
        if scope.setup.as_deref().unwrap_or_default() != op.setup
            || scope.owner.as_ref().is_some_and(|owner| !owner.local)
        {
            return Err(Refusal::new(
                StatusCode::CONFLICT,
                "The conversation’s owner changed.",
            ));
        }
        op.submitter.authorize(authority.as_ref())?;
        op.submitter.caller(authority.clone(), true)
    } else {
        if op.submitter != Submitter::Computer {
            return Err(Refusal::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "Checking the submitting device’s access.",
            ));
        }
        Caller::Local(Transport::Http {
            origin: LocalOrigin::App,
            internal: true,
        })
    };
    let draft = serde_json::from_value::<Draft>(op.body).map_err(|_| {
        Refusal::new(
            StatusCode::BAD_REQUEST,
            "Send a draft with its stable id, text and message fields.",
        )
    })?;
    let author = typed::author(&caller)?;
    typed::submit(
        engine,
        list,
        &op.record,
        draft,
        typed::DraftContext {
            caller: &caller,
            author: &author,
            delivery_mode: op.delivery_mode,
            submission: None,
            request: typed::DraftRequest::Durable,
            from,
        },
    )
    .await
}

/// How long a try that couldn't be made, or wasn't answered, waits before the next.
const AGAIN: Duration = Duration::from_secs(5);
/// How long a try waits for its conversation's computer to answer.
const OWNER_WAIT: Duration = Duration::from_secs(12);

/// The messages being handed to their conversation (here, or on its computer) now, by their
/// operation, and whether it's that message's first try there. Until that try is answered, the
/// message is neither here's to change nor its conversation's yet: an edit of it waits for the
/// answer.
#[derive(Clone, Default)]
struct Sending(Arc<(std::sync::Mutex<HashMap<String, bool>>, tokio::sync::Notify)>);

/// One message out, for as long as it lives.
struct Out(Sending, String);

impl Sending {
    fn begin(&self, key: &str, first: bool) -> Out {
        self.0.0.lock().expect("sending").insert(key.to_owned(), first);
        Out(self.clone(), key.to_owned())
    }

    fn has(&self, key: &str) -> bool {
        self.0.0.lock().expect("sending").contains_key(key)
    }

    /// Whether `key`'s first try is out now: its record says tried (kept so before it went, for a
    /// restart cutting it short), but until that try's answer it's only on its way (#5323).
    fn first_out(&self, key: &str) -> bool {
        self.0.0.lock().expect("sending").get(key).copied().unwrap_or(false)
    }

    /// Waits, at most `most`, for `key`'s try to end; whether it did.
    async fn ended(&self, key: &str, most: Duration) -> bool {
        let ended = async {
            loop {
                // (Heard from the moment it's made, though not waited on yet.)
                let next = self.0.1.notified();
                if !self.has(key) {
                    return;
                }
                next.await;
            }
        };
        tokio::select! {
            () = ended => true,
            () = timer_fires::sleep(Timer::DeliveryRecovery, most) => false,
        }
    }
}

impl Drop for Out {
    fn drop(&mut self) {
        self.0.0.0.lock().expect("sending").remove(&self.1);
        self.0.0.1.notify_waiters();
    }
}

/// Each conversation's lane, by its record: the messages it has to try, in order.
#[derive(Default)]
struct Board(HashMap<String, watch::Sender<Vec<String>>>);

impl Board {
    /// Hands each conversation in `each` its messages, waking its lane only if they changed;
    /// `start` starts a lane for one that has none, or whose lane ended (failed). A conversation
    /// with nothing waiting has its lane let go of.
    fn hand(
        &mut self,
        each: HashMap<String, Vec<String>>,
        mut start: impl FnMut(watch::Receiver<Vec<String>>),
    ) {
        self.0.retain(|record, _| each.contains_key(record));
        for (record, keys) in each {
            match self.0.get(&record).filter(|lane| !lane.is_closed()) {
                Some(lane) => {
                    lane.send_if_modified(|had| {
                        let changed = *had != keys;
                        if changed {
                            *had = keys;
                        }
                        changed
                    });
                }
                None => {
                    let (lane, work) = watch::channel(keys);
                    start(work);
                    self.0.insert(record, lane);
                }
            }
        }
    }
}

/// What the outbox's lanes share.
#[derive(Clone)]
struct Lanes {
    engine: Engine,
    list: LocalSessions,
    root: PathBuf,
    sending: Sending,
    updates: watch::Sender<u64>,
    /// A settled lane's record is gone, so re-read to release the power hold promptly.
    settled: Arc<Notify>,
    /// Whether the authority supplies changes to frozen ownership decisions.
    hears_owners: bool,
    /// Told when the setup's computers changed (one may be back) or a lane is asked to look again:
    /// a lane waiting to try again, or waiting for its computer, tries now.
    reach: watch::Sender<u64>,
    /// Told when where conversations are, this computer's conversations or its engine changed:
    /// what a lane waiting for its computer (or its conversation held here) may wait on too. (Not
    /// a lane that's only waiting to try again: its own tries can fire these.)
    here: watch::Sender<u64>,
}

/// Keep reconnects brisk while there is work to send; clear the hint when the
/// dispatcher stops, including when its owning task is aborted.
struct RemotePending(Option<Arc<dyn crate::SessionOwnership>>);

impl RemotePending {
    fn update(&self, pending: bool) {
        if let Some(authority) = &self.0 {
            authority.delivery_pending(pending);
        }
    }
}

impl Drop for RemotePending {
    fn drop(&mut self) {
        self.update(false);
    }
}

impl Lanes {
    /// The outbox read as it changes, and each conversation's messages handed to that
    /// conversation's own lane, in the order they were saved: one conversation (its computer
    /// asleep, slow or away) never holds up another's.
    async fn dispatch(mut self, mut nudge: mpsc::Receiver<()>) {
        let hub = kuvo_os::watch::WatchHub::default();
        let mut files = kuvo_os::watch::FileSet::new(hub.clone());
        files.set_targets(
            Vec::new(),
            vec![
                (self.root.join("outbox"), false),
                (self.root.join("message-receipts"), false),
            ],
        );
        let run = self.engine.home.join("run");
        let mut routing = kuvo_os::watch::FileSet::new(hub);
        routing.set_targets(
            vec![run.join(kuvo_store::link::NAME)],
            vec![
                (run.join("moves"), false),
                (run.join("moves/decisions"), false),
            ],
        );
        let mut owner = self
            .engine
            .ownership
            .as_ref()
            .and_then(|authority| authority.changes());
        self.hears_owners = owner.is_some();
        let mut sessions = self.list.clone();
        let mut states = self.engine.states();
        // (Each lane's task ends with this one: a lane let go of ends once it's done.)
        let mut running = tokio::task::JoinSet::new();
        let mut lanes = Board::default();
        let mut retry = None;
        let mut read = true;
        let mut power = kuvo_os::power::IdleSleepHold::default();
        let mut resumes = kuvo_os::power::watch_resumes();
        let remote = RemotePending(self.engine.ownership.clone());
        let bump = |updates: &watch::Sender<u64>| {
            updates.send_modify(|change| *change = change.wrapping_add(1))
        };
        loop {
            if read {
                retry = None;
                match pending_with_retry(&self.root).await {
                    Ok((waiting, unreadable)) => {
                        if unreadable {
                            retry = Some(Instant::now() + AGAIN);
                        }
                        let pending_remote = waiting.iter().any(|(_, op)| op.owner != "here");
                        // An unreadable record might still be pending. Don't release an
                        // existing hold or reconnect hint until the outbox is known empty.
                        if pending_remote || !unreadable {
                            power.update(pending_remote && !cfg!(test));
                            remote.update(pending_remote);
                        }
                        let mut each = HashMap::<String, Vec<String>>::new();
                        let mut newest = BTreeMap::new();
                        for (saved, op) in waiting {
                            if op.owner != "here" && let Some(peer) = decode_exact(&op.owner) {
                                let number = newest.entry(peer).or_insert(0);
                                *number = saved.queue_number.unwrap_or_default().max(*number);
                            }
                            each.entry(op.record).or_default().push(op.operation);
                        }
                        if let Some(authority) = &self.engine.ownership {
                            authority.delivery_waiting(newest);
                        }
                        lanes.hand(each, |work| {
                            running.spawn(self.clone().lane(work));
                        });
                    }
                    // A real unreadable durable outbox may recover later.
                    Err(_) => retry = Some(Instant::now() + AGAIN),
                }
            }
            // (Each lane waits on its own: its messages changing, its computer's reach, or its
            // next try's time. The outbox's own writes change none of them, whatever else they
            // fire.)
            read = tokio::select! {
                _ = retry_delivery(retry) => true,
                _ = self.settled.notified() => true,
                _ = files.changed() => { bump(&self.updates); true }
                _ = routing.changed() => { bump(&self.updates); bump(&self.here); false }
                Ok(()) = resumes.changed() => { bump(&self.reach); true }
                _ = next_owner_change(&mut owner) => { bump(&self.updates); bump(&self.reach); false }
                received = nudge.recv() => if received.is_none() { break; } else { true },
                result = sessions.changed_beyond_moments() => if !result { break; } else { bump(&self.here); false },
                result = states.changed() => if result.is_err() { break; } else { bump(&self.here); false },
                // A lane that failed: started again when the outbox is read next, a little later
                // (not at once: it may fail the same way).
                Some(ended) = running.join_next(), if !running.is_empty() => {
                    if ended.is_err() {
                        retry = Some(Instant::now() + AGAIN);
                    }
                    false
                }
            };
        }
    }

    /// One conversation's lane: its messages tried one at a time, in order. One that can't go
    /// now holds back those after it (they go in order), and is tried again a little later, or
    /// as soon as what it waits for changes.
    async fn lane(self, mut work: watch::Receiver<Vec<String>>) {
        let (mut reach, mut here) = (self.reach.subscribe(), self.here.subscribe());
        loop {
            let keys = work.borrow_and_update().clone();
            // (A change while it tries is heard after.)
            reach.borrow_and_update();
            here.borrow_and_update();
            let (mut retry, mut waiting) = (None, false);
            for key in keys {
                // Only an unbroken lease on the prefix permits another upload.
                // If a check crossed expiry or reach changed while we waited,
                // return to the head with the current owner and queue.
                if retry.is_some_and(|until| until <= Instant::now())
                    || reach.has_changed().unwrap_or(true) || work.has_changed().unwrap_or(true)
                {
                    retry = Some(Instant::now());
                    break;
                }
                match self.try_one(&key, retry).await {
                    Tried::Gone => {}
                    Tried::Sent => {
                        self.updates
                            .send_modify(|change| *change = change.wrapping_add(1));
                        self.settled.notify_one();
                    }
                    Tried::Held(until) => {
                        retry = Some(retry.map_or(until, |earlier: Instant| earlier.min(until)));
                    }
                    Tried::Waiting => {
                        waiting = true;
                        break;
                    }
                    Tried::Again => {
                        let again = Instant::now() + AGAIN;
                        retry = Some(retry.map_or(again, |earlier| earlier.min(again)));
                        break;
                    }
                }
            }
            tokio::select! {
                changed = work.changed() => if changed.is_err() { return; },
                changed = reach.changed(), if waiting || retry.is_some() => if changed.is_err() { return; },
                changed = here.changed(), if waiting => if changed.is_err() { return; },
                () = retry_delivery(retry) => {}
            }
        }
    }

    async fn try_one(&self, key: &str, behind: Option<Instant>) -> Tried {
        let (saved, op, first, out) = {
            let _writer = self
                .engine
                .decision_writer
                .acquire()
                .await
                .expect("the decision writer stays open");
            let (saved, op) = match lookup(&self.root, key).await {
                Ok(Some(saved)) => match saved.queued().cloned() {
                    Some(op) => (saved, op),
                    None => return Tried::Gone,
                },
                Ok(None) => return Tried::Gone,
                Err(_) => return Tried::Again,
            };
            if self.hears_owners && waiting_for_owner(&self.engine, &op) {
                return Tried::Waiting;
            }
            // (Still out from a lane let go of while its outbox couldn't be read.)
            if self.sending.has(key) {
                return Tried::Again;
            }
            // (Kept as tried before it goes: a try cut short by a restart may have reached it too.)
            let first = op.owner != "here" && !saved.tried;
            // (Marked out while the writer is held: an edit sees it out, or done. Marked before
            // it's kept as tried, so a read of the queue between the two still says it's only on
            // its way.)
            let out = self.sending.begin(key, first);
            let mut saved = saved;
            if first {
                saved.tried = true;
                if disk::durable(file(&self.root, "outbox", key), saved.clone())
                    .await
                    .is_err()
                {
                    return Tried::Again;
                }
            }
            (saved, op, first, out)
        };
        let tried = match finish(
            &self.engine,
            &self.list,
            &self.root,
            saved,
            op,
            first,
            behind,
        )
        .await
        {
            Ok(Try::Settled) => Tried::Sent,
            Ok(Try::Held(until)) => Tried::Held(until),
            // (Known not there: it's here's again, to change or take back.)
            Ok(Try::NotTaken) if first => {
                self.untried(key).await;
                Tried::Again
            }
            _ => Tried::Again,
        };
        // (A first try ended: what the queue says of it may change with no write of its record,
        // from on its way to maybe there.)
        drop(out);
        if first {
            self.updates.send_modify(|change| *change = change.wrapping_add(1));
        }
        tried
    }

    /// A message whose only try didn't reach its computer, no longer taken as maybe there.
    async fn untried(&self, key: &str) {
        let _writer = self
            .engine
            .decision_writer
            .acquire()
            .await
            .expect("the decision writer stays open");
        if let Ok(Some(mut saved)) = lookup(&self.root, key).await
            && saved.queued().is_some()
            && saved.tried
        {
            saved.tried = false;
            let _ = disk::durable(file(&self.root, "outbox", key), saved).await;
        }
    }
}

/// How one try of a message went.
enum Tried {
    /// It went (or was refused for good): its receipt says how.
    Sent,
    /// It isn't waiting any more (taken back, or settled meanwhile).
    Gone,
    /// Its conversation's ownership is frozen: tried as soon as that changes.
    Waiting,
    /// It couldn't go now (no answer, or its record couldn't be read): tried again soon.
    Again,
    Held(Instant),
}

impl Delivery {
    fn start(engine: Engine, list: LocalSessions, name: String) -> Self {
        let store = engine.home.join("run/owned-data");
        files::sweep(&store);
        let kept = kuvo_store::message_files::Kept::of_home(&engine.home);
        let (wake, nudge) = mpsc::channel::<()>(1);
        let (updates, changes) = watch::channel(0u64);
        let reach = watch::channel(0).0;
        let sending = Sending::default();
        let writer = engine.decision_writer.clone();
        let lanes = Lanes {
            hears_owners: false,
            settled: Arc::new(Notify::new()),
            reach: reach.clone(),
            here: watch::channel(0).0,
            engine,
            list,
            root: store.clone(),
            sending: sending.clone(),
            updates: updates.clone(),
        };
        let task = tokio::spawn(lanes.dispatch(nudge));
        Self {
            store,
            kept,
            name,
            wake,
            reach,
            changes,
            updates,
            sending,
            writer,
            _task: Arc::new(Task(task)),
        }
    }

    async fn save(&self, engine: &Engine, session: &str, body: Value, target: Target, kind: Form<'_>) -> Result<Saved, Refusal> {
        if !matches!(kind, Form::Delivery) || target.owner == "here" {
            return self.save_now(engine, session, body, target, kind).await;
        }
        let key = operation(&target.setup, session, body["id"].as_str().ok_or_else(gone)?);
        let _one = engine.turn(&format!("save {key}")).await;
        let saved = self.save_now(engine, session, body, target, kind).await;
        if saved.is_err() && matches!(lookup(&self.store, &key).await, Ok(None)) {
            files::forget(&self.store, &key).await;
        }
        saved
    }

    async fn save_now(
        &self,
        engine: &Engine,
        session: &str,
        mut body: Value,
        target: Target,
        kind: Form<'_>,
    ) -> Result<Saved, Refusal> {
        let Target {
            setup,
            owner,
            name,
            mail,
            brings,
            submitter,
        } = target;
        let id = body["id"].as_str().ok_or_else(gone)?;
        let (key, digest, submission) = match kind {
            Form::Delivery => (
                operation(&setup, session, id),
                hash(json!({"owner":owner,"body":body,"submitter":submitter})),
                None,
            ),
            Form::Addressed => (
                message_operation(&setup, session, id),
                hash(body.clone()),
                None,
            ),
            Form::Scoped { through } => (
                crate::submissions::key(session, &setup, &owner, &body).ok_or_else(gone)?,
                crate::submissions::intent(&body, &submitter, through),
                body["submission"].as_str().map(str::to_owned),
            ),
        };
        if matches!(kind, Form::Delivery) && owner != "here" && lookup(&self.store, &key).await.map_err(store_error)?.is_none() {
            files::keep(&self.store, &key, &mut body, name.as_deref().unwrap_or("That computer"), brings != Some(false)).await?;
        }
        let _writer = engine
            .decision_writer
            .acquire()
            .await
            .expect("the decision writer stays open");
        if let Some(prior) = lookup(&self.store, &key).await.map_err(store_error)? {
            if prior.digest == digest {
                return Ok(prior);
            }
            return Err(Refusal::new(
                StatusCode::CONFLICT,
                "That message id is already used.",
            ));
        }
        if delivery_destination_changed(engine, session, &owner)? {
            return Err(Refusal::new(
                StatusCode::CONFLICT,
                "The conversation’s owner changed.",
            ));
        }
        // (Only the first here reads those that wait.)
        let mut last = engine.last_waiting.load(Ordering::Relaxed);
        if last == 0 {
            last = pending(&self.store).await.map_err(store_error)?.last().map_or(0, |(prior, _)| prior.at);
        }
        let at = disk::now().max(last.saturating_add(1));
        engine.last_waiting.store(at, Ordering::Relaxed);
        let receipt = Receipt {
            operation: key.clone(),
            owner: owner.clone(),
            outcome: Outcome::Pending {
                message: match (mail, name.as_deref().unwrap_or(&self.name)) {
                    (OwnerMail::Neither, name) => format!(
                        "Unsent. {name} needs the update to the new Kuvo before it can take messages held here."
                    ),
                    (_, name) => format!("Unsent. Delivered when {name} accepts it."),
                },
            },
            submission: None,
            session: None,
            digest: None,
        };
        let delivery = matches!(kind, Form::Delivery);
        let scoped = matches!(kind, Form::Scoped { .. });
        let op = Operation {
            setup: setup.clone(),
            record: session.to_owned(),
            operation: key.clone(),
            owner,
            body,
            draft: delivery || scoped,
            delivery,
            scoped,
            submitter: submitter.clone(),
            delivery_mode: None,
        };
        let mut saved = Saved {
            format_version: 1,
            record: session.to_owned(),
            setup,
            digest,
            receipt,
            at,
            queue_number: None,
            draft: delivery || scoped,
            delivery,
            scoped,
            submitter: Some(submitter),
            queued_delivery: delivery.then(|| op.clone()),
            queued_submission: scoped.then(|| op.clone()),
            queued_message: (!delivery && !scoped).then_some(op),
            parked: None,
            submission,
            removed: false,
            removal_token: None,
            removed_delivery: None,
            revision: 0,
            tried: false,
        };
        let run = engine.home.join("run");
        let path = file(&self.store, "outbox", &key);
        let saved = tokio::task::spawn_blocking(move || {
            let publication = (saved.receipt.owner != "here")
                .then(|| kuvo_store::send_order::begin(&run)).transpose()?;
            saved.queue_number = publication.as_ref().map(|entry| entry.number);
            disk::write(&path, &saved)?;
            Ok::<_, io::Error>(saved)
        }).await.map_err(|error| store_error(error.into()))?.map_err(store_error)?;
        self.changed();
        Ok(saved)
    }

    fn changed(&self) {
        self.updates
            .send_modify(|change| *change = change.wrapping_add(1));
        let _ = self.wake.try_send(());
    }

    /// Editing a draft in place may leave the lane's IDs unchanged; unlike a
    /// routine save notification it explicitly asks the lane to try again.
    fn edited(&self) {
        self.reach
            .send_modify(|change| *change = change.wrapping_add(1));
        self.changed();
    }

    async fn edit(
        &self,
        engine: &Engine,
        call: &RouteCall<()>,
        edit: Edit,
    ) -> Result<Value, Refusal> {
        let session = sessions::id(call)?;
        let target = Target::for_session(engine, call, &session)?;
        let missing = || Refusal::new(StatusCode::NOT_FOUND, "That message isn’t waiting here.");
        let id = call.param("message").ok_or_else(missing)?;
        let key = operation(&target.setup, &session, id);
        let token = crate::query(&call.request.path, "receipt");
        // Out to its conversation now, here or on its computer: what it becomes is that try's to
        // say (it arrived, and its conversation's queue has it; or it waits here still), so a
        // change waits for its answer, and goes to whichever has it. (Opening it changes
        // nothing: its words are read as they are.)
        let mut waited = false;
        let mut changes = self.changes.clone();
        // A resume at the receiving computer can cut the first try short. The
        // request that was already waiting may wait for one more try to settle
        // it, rather than tell the user it is busy just as the peer is back.
        let deadline = Instant::now() + OWNER_WAIT + AGAIN * 2;
        let (_writer, mut saved) = loop {
            changes.borrow_and_update();
            let writer = engine
                .decision_writer
                .acquire()
                .await
                .expect("the decision writer stays open");
            if !matches!(edit, Edit::Open) && self.sending.has(&key) {
                waited = true;
                drop(writer);
                if !self
                    .sending
                    .ended(&key, deadline.saturating_duration_since(Instant::now()))
                    .await
                {
                    return Err(awaiting(&target));
                }
                continue;
            }
            let saved = lookup(&self.store, &key)
                .await
                .map_err(store_error)?
                .filter(|saved| target.owns(saved))
                .ok_or_else(missing)?;
            if waited
                && saved.tried
                && saved.queued_delivery.is_some()
                && target.reachable(engine, &session)
            {
                drop(writer);
                tokio::select! {
                    result = changes.changed() => if result.is_err() { return Err(awaiting(&target)); },
                    _ = tokio::time::sleep_until(deadline) => return Err(awaiting(&target)),
                }
                continue;
            }
            break (writer, saved);
        };
        let terminal = file(&self.store, "message-receipts", &key);
        let outbox = file(&self.store, "outbox", &key);
        if matches!(edit, Edit::Acknowledge) {
            if token.as_deref().is_none_or(str::is_empty) || token != saved.removal_token {
                return Err(Refusal::new(
                    StatusCode::NOT_FOUND,
                    "There’s no such removal here.",
                ));
            }
            if saved.removed_delivery.take().is_some() {
                disk::durable(terminal, saved).await.map_err(store_error)?;
            }
            return Ok(json!({}));
        }
        if matches!(edit, Edit::TakeBack) && saved.removed && token == saved.removal_token {
            return Ok(json!({ "removed": saved.removed_delivery }));
        }
        if saved.removed || saved.queued_delivery.is_none() {
            return Err(missing());
        }
        // Tried on its computer without an answer: it may be there, and its next try settles it.
        if saved.tried && !matches!(edit, Edit::Open) {
            return Err(awaiting(&target));
        }
        // One its conversation here has already is that conversation's: this record is settled
        // (it arrived), and what's asked goes to its queue (the client takes a 404 there).
        // Handing its words back from here would leave the queue's copy to go as well.
        if target.owner == "here" && arrived(engine, &session, id).await? {
            saved.queued_delivery = None;
            saved.receipt.outcome = Outcome::Committed {
                accepted_at: disk::now(),
            };
            disk::durable(terminal, saved).await.map_err(store_error)?;
            let _ = tokio::fs::remove_file(outbox).await;
            self.changed();
            return Err(missing());
        }
        // Tried here before without an answer: its draft is kept as first sent, and the next try
        // settles it. A change waits for that.
        if matches!(edit, Edit::Change)
            && target.owner == "here"
            && typed::tried(engine, &session, id).await
        {
            return Err(checking());
        }
        if matches!(edit, Edit::Change) {
            return self.change(call, saved, id, &target, &key, outbox).await;
        }
        let op = saved.queued_delivery.as_mut().ok_or_else(missing)?;
        let answer = match edit {
            Edit::SetMode(mode) => {
                op.delivery_mode = Some(mode);
                disk::durable(outbox, saved).await.map_err(store_error)?;
                json!({})
            }
            Edit::TakeBack => {
                let words = op.body["quotedText"]
                    .as_str()
                    .or_else(|| op.body["text"].as_str())
                    .unwrap_or_default();
                let mut files = op.body["message"]["files"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                files::given_back(&mut files).await?;
                let removed = Removed {
                    id: id.to_owned(),
                    draft: words.to_owned(),
                    words: words.to_owned(),
                    files,
                    receipt: token.clone().filter(|token| !token.is_empty()),
                };
                saved.queued_delivery = None;
                saved.removed = true;
                saved.removal_token = token;
                saved.removed_delivery = removed.receipt.is_some().then(|| removed.clone());
                saved.receipt.outcome = Outcome::Interrupted {
                    message: "The message was removed.".into(),
                };
                disk::durable(terminal, saved).await.map_err(store_error)?;
                let _ = tokio::fs::remove_file(outbox).await;
                files::forget(&self.store, &key).await;
                json!({ "removed": removed })
            }
            Edit::Open => {
                let words = op.body["quotedText"]
                    .as_str()
                    .or_else(|| op.body["text"].as_str())
                    .unwrap_or_default();
                let mut files = op.body["message"]["files"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                files::given_back(&mut files).await?;
                let attached = queue::sendable(&files);
                return Ok(
                    json!({ "id": id, "words": words, "draft": words, "files": files,
                    "attached": attached, "revision": saved.revision }),
                );
            }
            Edit::Acknowledge | Edit::Change => unreachable!("handled above"),
        };
        if matches!(edit, Edit::SetMode(_)) {
            self.edited();
        } else {
            self.changed();
        }
        Ok(answer)
    }

    /// Its words (and files) changed in its place, from the revision it was opened at; its id,
    /// its receipt and how it goes stay.
    async fn change(
        &self,
        call: &RouteCall<()>,
        mut saved: Saved,
        id: &str,
        target: &Target,
        key: &str,
        outbox: PathBuf,
    ) -> Result<Value, Refusal> {
        let given: Changed = serde_json::from_slice(&call.request.body).map_err(|_| {
            Refusal::new(
                StatusCode::BAD_REQUEST,
                "Give the message's words and the revision it was opened at.",
            )
        })?;
        if given.revision != saved.revision {
            return Err(Refusal::json(
                StatusCode::CONFLICT,
                json!({ "message": "It was changed meanwhile.", "revision": saved.revision, "note": crate::queue::edit::STALE_NOTE }),
            ));
        }
        if given.words.trim().is_empty()
            || given
                .files
                .as_ref()
                .is_some_and(|files| !files.iter().all(|file| inline(file, true)))
        {
            return Err(Refusal::new(
                StatusCode::BAD_REQUEST,
                "Write something, with files this computer can carry.",
            ));
        }
        let op = saved.queued_delivery.as_mut().ok_or_else(|| {
            Refusal::new(StatusCode::NOT_FOUND, "That message isn’t waiting here.")
        })?;
        op.body["text"] = json!(given.words);
        if let Some(body) = op.body.as_object_mut() {
            body.remove("quotedText");
        }
        // (Where its pasted parts were is of the words it had.)
        if let Some(message) = op.body["message"].as_object_mut() {
            message.remove("pasted");
        }
        if let Some(files) = given.files {
            op.body["message"]["files"] = json!(files);
            if target.owner != "here" {
                files::keep(&self.store, key, &mut op.body, target.named(), target.brings != Some(false)).await?;
            }
        }
        saved.revision += 1;
        let revision = saved.revision;
        disk::durable(outbox, saved).await.map_err(store_error)?;
        self.edited();
        Ok(json!({ "edited": { "id": id, "revision": revision } }))
    }

    async fn receipt(
        &self,
        engine: &Engine,
        key: &str,
        viewer: &Submitter,
    ) -> Result<Receipt, Refusal> {
        let saved = lookup(&self.store, key)
            .await
            .map_err(store_error)?
            .ok_or_else(gone)?;
        let setup = engine
            .ownership
            .as_ref()
            .map(|authority| authority.scope(&saved.record, None))
            .transpose()?
            .and_then(|scope| scope.setup)
            .unwrap_or_default();
        if setup != saved.setup || (saved.scoped || saved.delivery) && !saved.author_matches(viewer)
        {
            return Err(gone());
        }
        let mut receipt = saved.receipt;
        if saved.submission.is_some() {
            receipt.submission = saved.submission;
            receipt.session = Some(saved.record);
            receipt.digest = Some(saved.digest);
        }
        Ok(receipt)
    }

    /// The queue as it's saved: what the agents here hold themselves isn't read for it.
    async fn queue(
        &self,
        engine: &Engine,
        session: &str,
        target: &Target,
    ) -> Result<Value, Refusal> {
        self.queue_kept(Some(engine).filter(|_| target.owner != "here"), session, target, &mut None).await
    }

    /// The same, for a follow: `kept` holds what the agents listed last, so while they can't be
    /// read (`items: null`) that stands, and nothing waiting there blinks out.
    async fn queue_kept(
        &self,
        engine: Option<&Engine>,
        session: &str,
        target: &Target,
        kept: &mut Option<Vec<Value>>,
    ) -> Result<Value, Refusal> {
        let mut shown = if let Some(engine) = engine.filter(|_| target.owner == "here") {
            queue::snapshot(engine, session, true).await?
        } else {
            let mut shown = json!({"paused":false,"held":[],"items":[]});
            crate::queue::actions::bar(&mut shown, false, true);
            shown
        };
        let unavailable = target.owner == "here" && engine.is_some() && shown["items"].is_null();
        let mut items = match shown["items"].as_array_mut() {
            Some(listed) => {
                let listed = std::mem::take(listed);
                *kept = Some(listed.clone());
                listed
            }
            None => kept.clone().unwrap_or_default(),
        };
        let ids = items
            .iter()
            .filter_map(|row| row["id"].as_str().map(str::to_owned))
            .collect::<std::collections::BTreeSet<_>>();
        let (mut unsent, mut getting) = (false, None);
        let mut unconfirmed = false;
        // (Each record read with whether its first try is out, under the writer a try marks
        // itself out and tried under, so they agree.)
        let rows = {
            let _writer = self.writer.acquire().await.expect("the decision writer stays open");
            let rows = pending(&self.store).await.map_err(store_error)?;
            rows.into_iter()
                .map(|(saved, op)| {
                    let out = self.sending.first_out(&saved.receipt.operation);
                    (saved, op, out)
                })
                .collect::<Vec<_>>()
        };
        for (saved, op, first_out) in rows
            .into_iter()
            .filter(|(saved, op, _)| op.record == session && target.owns(saved))
        {
            let id = &op.body["id"];
            if id.as_str().is_some_and(|id| ids.contains(id)) {
                continue;
            }
            let words = op.body["quotedText"]
                .as_str()
                .or_else(|| op.body["text"].as_str())
                .unwrap_or_default();
            let files = op.body["message"]["files"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|file| file["name"].as_str())
                .collect::<Vec<_>>();
            // (How it goes, as it was sent or since changed: a steer is the agent's next step's.)
            let steers = op.delivery_mode.is_some()
                || matches!(
                    op.body["message"]["delivery"].as_str(),
                    Some("steer" | "now")
                );
            let delivery = if steers { "steer" } else { "queue" };
            let mut item = json!({"id":id,"words":words,"files":files,"from":null,"on":"box","delivery":delivery,"held":false});
            crate::queue::actions::item(&mut item, true);
            if saved.revision > 0 {
                item["revision"] = json!(saved.revision);
            }
            let carried = crate::queue::sendable(
                op.body["message"]["files"]
                    .as_array()
                    .map_or(&[], Vec::as_slice),
            );
            if let Some(kept) = crate::queue::listed(carried) {
                item["attached"] = kept;
            }
            item["attachments"] = crate::parts::message_files(
                &self.kept,
                op.body["message"]["text"].as_str().unwrap_or(words),
                op.body["message"]["files"].as_array().map_or(&[], Vec::as_slice),
                op.body["message"].get("metadata"),
            )
            .await;
            files::unplaced(&op.body, &mut item);
            if target.owner != "here"
                && let Some(name) = &target.name
            {
                // (Steady while its computer is away: each try marks it tried before it goes and
                // not after the relay says it couldn't reach it. Only a try that went without an
                // answer leaves it maybe there.)
                if saved.tried && !first_out {
                    item["deliveryLine"] = json!(format!("Waiting for {name} to confirm delivery"));
                    unconfirmed = true;
                } else if files::waits(&op.body) && engine.is_some_and(|engine| target.reachable(engine, session)) {
                    let line = if target.brings == Some(false) && !files::fits(&op.body) {
                        format!("Not sent yet · {name} needs a newer Kuvo for files over 5 MB")
                    } else {
                        format!("Not sent yet · {name} is getting the files")
                    };
                    item["deliveryLine"] = json!(line);
                    getting = Some(line);
                } else {
                    item["deliveryLine"] = json!(format!("Not sent yet · waiting to reach {name}"));
                    unsent = true;
                }
            }
            items.push(item);
        }
        shown["items"] = json!(items);
        if unavailable {
            shown["unavailable"] = json!(true);
        }
        if let Some(name) = &target.name {
            if unsent {
                shown["deliveryLine"] = json!(format!("Not sent yet · waiting to reach {name}"));
            } else if let Some(line) = getting {
                shown["deliveryLine"] = json!(line);
            } else if unconfirmed {
                shown["deliveryLine"] = json!(format!("Waiting for {name} to confirm delivery"));
            }
        }
        Ok(shown)
    }
}

pub(crate) async fn listing(
    engine: &Engine,
    session: &str,
    setup: &str,
    viewer: &Submitter,
    query: &Value,
    keys: Vec<String>,
) -> io::Result<Vec<Value>> {
    let root = engine.home.join("run/owned-data");
    let requested = query["submission"].as_str();
    let after = query["after"].as_str().unwrap_or_default();
    let mut outcomes = Vec::new();
    for key in keys {
        let Some(saved) = lookup(&root, &key).await? else {
            if requested.is_none() {
                return Err(io::Error::other("Receipt changed while reading its index."));
            }
            continue;
        };
        let Some(submission) = saved.submission.as_deref() else {
            continue;
        };
        let Some((original_owner, id)) = crate::submissions::listing_id(submission, setup) else {
            continue;
        };
        if !saved.scoped
            || saved.setup != setup
            || saved.record != session
            || submission <= after
            || original_owner != saved.receipt.owner
            || hash(json!(["draft-submission", setup, session, submission])) != key
            || !saved.author_matches(viewer)
            || query["digest"]
                .as_str()
                .is_some_and(|digest| digest != saved.digest)
        {
            continue;
        }
        let mut row = json!({"submission":submission,"originalOwner":original_owner,
            "digest":saved.digest,"submitter":saved.submitter,"evidence":"listing"});
        match saved.receipt.outcome {
            Outcome::Committed { accepted_at } => {
                row["status"] = json!("committed");
                row["acceptedAt"] = json!(accepted_at);
                row["effect"] = json!({"message":id});
            }
            Outcome::Pending { .. } => row["status"] = json!("pending"),
            Outcome::Interrupted { .. } => row["status"] = json!("unknown"),
        }
        if let Some(draft) = saved.queued_submission.or(saved.parked) {
            row["draftAvailable"] = json!(true);
            if requested.is_some() {
                row["draft"] = draft.body;
            }
        }
        outcomes.push(row);
    }
    Ok(outcomes)
}

pub(crate) async fn settle_listing(
    engine: &Engine,
    session: &str,
    setup: &str,
    report: &Value,
) -> io::Result<()> {
    if report["evidence"] != "owner"
        || report["status"] != "committed"
        || report["conflict"] == true
    {
        return Ok(());
    }
    let (Some(submission), Some(accepted_at)) =
        (report["submission"].as_str(), report["acceptedAt"].as_u64())
    else {
        return Ok(());
    };
    let key = hash(json!(["draft-submission", setup, session, submission]));
    let root = engine.home.join("run/owned-data");
    let _writer = engine
        .decision_writer
        .acquire()
        .await
        .expect("the decision writer stays open");
    let Some(mut saved) = lookup(&root, &key).await? else {
        return Ok(());
    };
    if !saved.scoped
        || saved.setup != setup
        || saved.record != session
        || saved.removed
        || saved.digest != report["digest"]
        || saved.receipt.owner != report["originalOwner"]
        || matches!(saved.receipt.outcome, Outcome::Committed { .. })
    {
        return Ok(());
    }
    saved.receipt.outcome = Outcome::Committed { accepted_at };
    saved.queued_submission = None;
    saved.parked = None;
    disk::durable(file(&root, "message-receipts", &key), saved).await?;
    let _ = tokio::fs::remove_file(file(&root, "outbox", &key)).await;
    Ok(())
}

fn delivery_destination_changed(
    engine: &Engine,
    session: &str,
    owner: &str,
) -> Result<bool, Refusal> {
    if owner == "here" {
        return Ok(false);
    }
    let Some(authority) = &engine.ownership else {
        return Ok(true);
    };
    let scope = authority.scope(session, None)?;
    Ok(scope
        .owner
        .and_then(|owner| owner.key)
        .is_some_and(|key| encode(&key) != owner))
}

enum Form<'a> {
    Delivery,
    Addressed,
    Scoped { through: &'a str },
}

fn inline(file: &Value, local: bool) -> bool {
    file["uri"]
        .as_str()
        .is_some_and(|uri| (local && uri.starts_with("file:")) || uri.starts_with("data:"))
        || file["url"]
            .as_str()
            .is_some_and(|url| url.starts_with("data:"))
}

fn valid_addressed(body: &Value) -> bool {
    body["id"].as_str().is_some_and(crate::send::valid_id)
        && (body["words"].is_string() || body["text"].is_string())
        && body.get("command").is_none()
        && body["delivery"] != "now"
        && body.to_string().len() <= 128 * 1024
        && body.get("files").is_none_or(|files| {
            files
                .as_array()
                .is_some_and(|files| files.iter().all(|file| inline(file, false)))
        })
}

fn draft_reply<R>(saved: Saved, body: &Value) -> Result<RouteReply<R>, Refusal>
where
    R: kuvo_protocol::RouteSpec + kuvo_protocol::JsonStatus<200> + kuvo_protocol::JsonStatus<202>,
    <R as kuvo_protocol::JsonStatus<200>>::Body: serde::de::DeserializeOwned,
    <R as kuvo_protocol::JsonStatus<202>>::Body: serde::de::DeserializeOwned,
{
    match saved.receipt.outcome {
        Outcome::Pending { .. } => Ok(RouteReply::json::<202>(sessions::typed(
            serde_json::to_value(saved.receipt)
                .map_err(io::Error::other)
                .map_err(store_error)?,
        )?)),
        Outcome::Committed { accepted_at } => {
            Ok(RouteReply::json::<200>(sessions::typed(json!({
                "answer":{"send":{"text":body["text"],"quoted":true}},"message":body["id"],"acceptedAt":accepted_at
            }))?))
        }
        Outcome::Interrupted { message } => Err(Refusal::json(
            StatusCode::CONFLICT,
            json!({"message":message,"ambiguous":true}),
        )),
    }
}

impl Delivery {
    pub(crate) async fn scoped(
        &self,
        engine: &Engine,
        session: &str,
        body: Value,
        scope: &crate::OwnerScope,
        submitter: Submitter,
    ) -> Result<RouteReply<submit::Spec>, Refusal> {
        let through = scope.here.map(|key| encode(&key)).ok_or_else(gone)?;
        let setup = scope.setup.clone().ok_or_else(gone)?;
        let origin = body["submission"]
            .as_str()
            .and_then(|submission| submission.split('.').nth(1))
            .ok_or_else(gone)?;
        let key = crate::submissions::key(session, &setup, origin, &body).ok_or_else(gone)?;
        if let Some(prior) = lookup(&self.store, &key).await.map_err(store_error)? {
            if prior.digest == crate::submissions::intent(&body, &submitter, &through) {
                return draft_reply(prior, &body);
            }
            return Err(Refusal::new(
                StatusCode::CONFLICT,
                "That message id is already used.",
            ));
        }
        let owner = scope.owner.as_ref()
            .filter(|owner| owner.key.is_some_and(|key| encode(&key) == origin))
            .ok_or_else(|| Refusal::json(StatusCode::CONFLICT, json!({"ambiguous":true,"message":"Look up that submission on its original computer."})))?;
        if !owner
            .features
            .iter()
            .any(|feature| feature == "typed.submission-recovery")
        {
            return Err(Refusal::new(
                StatusCode::CONFLICT,
                format!(
                    "Open the conversation on {} to submit this draft.",
                    owner.name
                ),
            ));
        }
        let target = Target {
            setup,
            owner: origin.into(),
            name: Some(owner.name.clone()),
            mail: OwnerMail::of(&owner.features),
            brings: None,
            submitter,
        };
        if !body["id"].as_str().is_some_and(crate::send::valid_id)
            || body["text"]
                .as_str()
                .is_none_or(|text| text.trim_start().starts_with(['/', '!']))
            || body["side"] == true
            || body["message"]["delivery"] == "now"
            || body.to_string().len() > 128 * 1024
            || body["message"].get("files").is_some_and(|files| {
                !files
                    .as_array()
                    .is_some_and(|files| files.iter().all(|file| inline(file, false)))
            })
        {
            return Err(Refusal::new(
                StatusCode::BAD_REQUEST,
                "Send a message with a stable id and inline attachments under 128 KiB total. Send commands and Send Now on the session’s computer.",
            ));
        }
        let saved = self
            .save(
                engine,
                session,
                body.clone(),
                target,
                Form::Scoped { through: &through },
            )
            .await?;
        draft_reply(saved, &body)
    }
}

fn key<T>(call: &RouteCall<T>) -> Result<String, Refusal> {
    call.param("operation")
        .filter(|key| valid_key(key))
        .map(str::to_owned)
        .ok_or_else(gone)
}

fn register_edit<R>(routes: &mut Registry, engine: &Engine, delivery: &Delivery, edit: Edit)
where
    R: kuvo_protocol::RouteSpec<Body = ()> + kuvo_protocol::JsonStatus<200, Body = Value>,
{
    let store = delivery.clone();
    let engine = engine.clone();
    routes.register::<R, _, _>(Access::Any, move |call| {
        let store = store.clone();
        let engine = engine.clone();
        async move {
            Ok(RouteReply::json::<200>(
                store.edit(&engine, &call, edit).await?,
            ))
        }
    });
}

pub(crate) fn register(engine: &Engine, list: LocalSessions, routes: &mut Registry) -> Delivery {
    let name =
        kuvo_store::link::read::<kuvo_store::link::Link>(&engine.home.join(kuvo_store::link::PATH))
            .map_err(|error| eprintln!("{error}"))
            .ok()
            .flatten()
            .and_then(|link| link.name)
            .unwrap_or_else(|| "this computer".into());
    let delivery = Delivery::start(engine.clone(), list, name);
    register_edit::<remove::Spec>(routes, engine, &delivery, Edit::TakeBack);
    register_edit::<ack::Spec>(routes, engine, &delivery, Edit::Acknowledge);
    register_edit::<steer::Spec>(routes, engine, &delivery, Edit::SetMode(Mode::Steer));
    register_edit::<now::Spec>(routes, engine, &delivery, Edit::SetMode(Mode::Now));
    for (edit, opening) in [(Edit::Open, true), (Edit::Change, false)] {
        let (store, engine) = (delivery.clone(), engine.clone());
        let answer = move |call: RouteCall<()>| {
            let (store, engine) = (store.clone(), engine.clone());
            async move { store.edit(&engine, &call, edit).await }
        };
        if opening {
            routes.register::<open_edit::Spec, _, _>(Access::Any, move |call| {
                let answer = answer.clone();
                async move {
                    Ok(RouteReply::json::<200>(sessions::typed(
                        answer(call).await?,
                    )?))
                }
            });
        } else {
            routes.register::<save_edit::Spec, _, _>(Access::Any, move |call| {
                let answer = answer.clone();
                async move {
                    Ok(RouteReply::json::<200>(sessions::typed(
                        answer(call).await?,
                    )?))
                }
            });
        }
    }
    let store = delivery.clone();
    let here = engine.clone();
    routes.register::<save::Spec, _, _>(Access::Any, move |call| {
        let store = store.clone();
        let here = here.clone();
        async move {
            let session = sessions::id(&call)?;
            let target = Target::for_session(&here, &call, &session)?;
            let draft = typed::read_draft(&call)?;
            let body: Value = serde_json::from_slice(&call.request.body).map_err(|_| Refusal::new(StatusCode::BAD_REQUEST, "Send a draft with its stable id, text and message fields."))?;
            let files = body["message"].get("files");
            let stable = draft.id.strip_prefix("msg_").is_some_and(|id| {
                (1..=80).contains(&id.len()) && id.bytes().all(|byte| byte.is_ascii_alphanumeric())
            });
            if !stable || body["side"] == true || body.to_string().len() > 140 * 1024 * 1024 || files.is_some_and(|files| !files.as_array().is_some_and(|files| files.iter().all(|file| inline(file, true)))) {
                return Err(Refusal::new(StatusCode::BAD_REQUEST, "Send a draft with its stable id, text and message fields."));
            }
            let saved = store.save(&here, &session, body.clone(), target, Form::Delivery).await?;
            draft_reply(saved, &body)
        }
    });
    let store = delivery.clone();
    let here = engine.clone();
    routes.register::<addressed::Spec, _, _>(Access::Any, move |call| {
        let store = store.clone();
        let here = here.clone();
        async move {
            let bad = || Refusal::new(StatusCode::BAD_REQUEST, "Name the conversation and its computer.");
            let session = crate::query(&call.request.path, "session").filter(|id| sessions::valid_id(id)).ok_or_else(bad)?;
            if crate::query(&call.request.path, "group").is_some()
                || !crate::query(&call.request.path, "computer").is_some_and(|computer| valid_key(&computer))
            {
                return Err(bad());
            }
            let changed = || Refusal::new(StatusCode::CONFLICT, "Open the conversation on its current computer to send this message.");
            let target = Target::for_session(&here, &call, &session).map_err(|error| {
                if error.reply().status == StatusCode::NOT_FOUND { changed() } else {
                    Refusal::new(StatusCode::FORBIDDEN, "Open this from a paired Kuvo client.")
                }
            })?;
            if target.owner == "here" { return Err(changed()); }
            if !here.ownership.as_ref().map(|authority| authority.scope(&session, None)).transpose()?
                .and_then(|scope| scope.owner).and_then(|owner| owner.key)
                .is_some_and(|key| encode(&key) == target.owner)
            {
                return Err(changed());
            }
            let body = serde_json::from_slice::<Value>(&call.request.body).ok().filter(valid_addressed)
                .ok_or_else(|| Refusal::new(StatusCode::BAD_REQUEST, "Send a message with a stable id and inline attachments under 128 KiB total. Send commands and Send Now on the session’s computer."))?;
            let saved = store.save(&here, &session, body, target, Form::Addressed).await?;
            let value = serde_json::to_value(&saved.receipt).map_err(io::Error::other).map_err(store_error)?;
            match saved.receipt.outcome {
                Outcome::Pending { .. } => Ok(RouteReply::json::<202>(sessions::typed(value)?)),
                Outcome::Committed { .. } => Ok(RouteReply::json::<200>(sessions::typed(value)?)),
                Outcome::Interrupted { .. } => Err(Refusal::json(StatusCode::CONFLICT, value)),
            }
        }
    });
    let store = delivery.clone();
    let here = engine.clone();
    routes.register::<receipt::Spec, _, _>(Access::Any, move |call| {
        let store = store.clone();
        let here = here.clone();
        async move {
            let viewer = Submitter::from_request(&call.request.caller).map_err(|_| gone())?;
            let receipt = store.receipt(&here, &key(&call)?, &viewer).await?;
            Ok(RouteReply::json::<200>(sessions::typed(
                serde_json::to_value(receipt)
                    .map_err(io::Error::other)
                    .map_err(store_error)?,
            )?))
        }
    });
    let store = delivery.clone();
    let here = engine.clone();
    routes.register::<receipt_events::Spec, _, _>(Access::Any, move |call| {
        let mut store = store.clone();
        let here = here.clone();
        async move {
            let viewer = Submitter::from_request(&call.request.caller).map_err(|_| gone())?;
            let key = key(&call)?;
            let initial = store.receipt(&here, &key, &viewer).await?;
            Ok(RouteReply::ndjson::<200>(async_stream::try_stream! {
                let mut current = initial;
                let mut last = Value::Null;
                loop {
                    let value = serde_json::to_value(&current).map_err(io::Error::other)?;
                    if value != last {
                        yield JsonLine::new(serde_json::from_value(value.clone()).map_err(io::Error::other)?)?;
                        last = value;
                    }
                    tokio::select! {
                        changed = store.changes.changed() => if changed.is_err() { break; },
                        () = call.cancel.cancelled() => break,
                    }
                    let Ok(next) = store.receipt(&here, &key, &viewer).await else { break; };
                    current = next;
                }
            }))
        }
    });
    let store = delivery.clone();
    let here = engine.clone();
    routes.register::<read::Spec, _, _>(Access::Any, move |call| {
        let store = store.clone();
        let here = here.clone();
        async move {
            let session = sessions::id(&call)?;
            let target = Target::for_session(&here, &call, &session)?;
            let mut snapshot = store.queue(&here, &session, &target).await?;
            if matches!(call.request.caller, Caller::Local(_)) {
                snapshot["complete"] = json!(false);
            }
            Ok(RouteReply::json::<200>(sessions::typed(snapshot)?))
        }
    });
    let here = engine.clone();
    let store = delivery.clone();
    routes.register::<events::Spec, _, _>(Access::Any, move |call| {
        let mut store = store.clone();
        let here = here.clone();
        async move {
            let session = sessions::id(&call)?;
            let mut target = Target::for_session(&here, &call, &session)?;
            // (Another computer's conversation: whether that computer answers, said again as it changes.)
            let stops = crate::query(&call.request.path, "stops").as_deref() == Some("1");
            let mut reach = (target.owner != "here").then(|| here.ownership.as_ref().and_then(|authority| authority.changes())).flatten();
            let mut queue_changes = here.queues.changes();
            let mut states = here.states();
            let mut queue_files = queue::follow_files(&here.home);
            // Another computer's conversation: its own queue too, while this follow lasts.
            let following = call.cancel.child_token();
            let local = matches!(call.request.caller, Caller::Local(_));
            let mut owner = (target.owner != "here").then(|| owner_queue::follow(call.dispatcher(), call.request.caller.clone(), &target.owner, &session, stops, following.clone()));
            Ok(RouteReply::ndjson::<200>(async_stream::try_stream! {
                let _following = following.drop_guard();
                let mut fresh = store.queue(&here, &session, &target).await.map_err(|error| io::Error::other(error.reply().status.to_string()))?;
                let mut last = Value::Null;
                let mut listed = None;
                // The first line has only the durable outbox, even for a local chat.
                fresh = owner_queue::partial(fresh);
                let mut initial = true;
                let mut retry = false;
                loop {
                    // Only the app's local line needs the extra information.
                    // Paired readers keep the same outbox payload and cadence.
                    if !local && let Some(fields) = fresh.as_object_mut() {
                        fields.remove("complete");
                        fields.remove("unavailable");
                        if fields.get("items").is_some_and(Value::is_null) {
                            fields.insert("items".into(), json!([]));
                        }
                    }
                    if fresh != last {
                        let shown = queue::actions::for_client(fresh.clone(), stops);
                        yield JsonLine::new(serde_json::from_value(shown).map_err(io::Error::other)?)?;
                        last = fresh.clone();
                    }
                    if initial { initial = false; } else {
                        let deadline = if target.owner == "here" { here.queues.display_deadline(&here.home, &session).await } else { None };
                        tokio::select! {
                            changed = store.changes.changed() => if changed.is_err() { break; },
                            changed = queue_changes.changed(), if target.owner == "here" => if changed.is_err() { break; },
                            changed = states.changed(), if target.owner == "here" => if changed.is_err() { break; },
                            _ = queue_files.changed(), if target.owner == "here" => {},
                            _ = async { match deadline {
                                Some(at) => timer_fires::sleep(Timer::DeliveryFollow, Duration::from_millis(at.saturating_sub(disk::now()).max(1))).await,
                                None => std::future::pending().await,
                            } } => {},
                            _ = timer_fires::sleep(Timer::DeliveryFollow, Duration::from_secs(2)), if retry => {},
                            changed = async { match owner.as_mut() {
                                Some(owner) => owner.changed().await,
                                None => std::future::pending().await,
                            } } => if changed.is_err() { owner = None; },
                            changed = async { match reach.as_mut() {
                                Some(reach) => reach.next().await,
                                None => std::future::pending().await,
                            } } => match changed {
                                None => reach = None,
                                Some(()) => if let Ok(now) = Target::for_session(&here, &call, &session) { target = now; },
                            },
                            () = call.cancel.cancelled() => break,
                        }
                    }
                    match store.queue_kept(Some(&here), &session, &target, &mut listed).await {
                        Ok(queue) => {
                            fresh = if target.owner != "here" {
                                let latest = owner.as_mut().and_then(|owner| owner.borrow_and_update().clone());
                                owner_queue::merged(queue, latest.as_ref())
                            } else if queue["unavailable"] == true {
                                owner_queue::partial(queue)
                            } else {
                                let mut queue = queue;
                                queue["complete"] = json!(true);
                                queue
                            };
                            retry = false;
                        },
                        Err(_) => {
                            retry = true;
                            fresh["complete"] = json!(false);
                            fresh["unavailable"] = json!(true);
                        }
                    }
                }
            }))
        }
    });
    delivery
}

#[cfg(test)]
#[path = "delivery_tests.rs"]
mod tests;
