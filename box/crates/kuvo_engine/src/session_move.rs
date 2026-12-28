//! OpenCode's part of a move. The peer worker owns admission, the journal and
//! the activation decision. This handle pins the engine for the lifetime of the lease.

use std::{
    collections::HashSet,
    fmt, fs, io,
    path::{Path, PathBuf},
    time::Duration,
};

use http::{Method, StatusCode};
use kuvo_os::process::ProcessIdentity;
use kuvo_server::Refusal;
use kuvo_store::{files, format::{ObjectFormat, read_move_journal}};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::time::Instant;

use crate::{
    Engine, api,
    queue,
};

const DEPARTURE: ObjectFormat = ObjectFormat::additive("Moved conversation");
const RECENT_DEPARTURE: u64 = 2 * 24 * 60 * 60_000;
const HELD: &str = "This record is held while its owner changes.";
/// The `reason` a refusal carries while the conversation's owner changes. Retries and other
/// computers recognise the refusal by it, never by its words.
const HELD_REASON: &str = "held";
/// Computers with this capability send a reason for a move fence.
pub(crate) const REFUSAL_REASON_FEATURE: &str = "moves.refusal-reason";
pub(crate) const MOVING: &str = "It’s moving to another computer. Try again once it’s there.";

pub(crate) struct ActionFence {
    pub held: bool,
    pub elsewhere: Option<(String, String)>,
}

pub(crate) fn moved_elsewhere(computer: &str, name: &str) -> Refusal {
    let clean = name
        .replace(
            |c: char| {
                matches!(
                    c,
                    '\u{0000}'..='\u{001f}'
                        | '\u{007f}'
                        | '\u{200e}'
                        | '\u{200f}'
                        | '\u{202a}'..='\u{202e}'
                        | '\u{2066}'..='\u{2069}'
                )
            },
            " ",
        )
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let shown = if clean.is_empty() {
        "another of your computers"
    } else {
        clean.as_str()
    };
    Refusal::json(
        StatusCode::CONFLICT,
        json!({
            "message": format!("This conversation is on {shown} now. Open it from your list to change it."),
            "computer": computer,
        }),
    )
}

/// The refusal while the conversation's owner changes: `{"message", "reason": "held"}`.
fn held() -> Refusal {
    Refusal::json(
        StatusCode::CONFLICT,
        json!({ "message": HELD, "reason": HELD_REASON }),
    )
}

pub(crate) fn check_action(fence: &ActionFence) -> Result<(), Refusal> {
    if let Some((computer, name)) = &fence.elsewhere {
        return Err(moved_elsewhere(computer, name));
    }
    if fence.held {
        return Err(held());
    }
    Ok(())
}

pub(crate) async fn action_state(engine: &Engine, session: &str) -> Result<ActionFence, Refusal> {
    let mut elsewhere = None;
    let mut held = false;
    if let Some(authority) = &engine.ownership
        && let Ok(scope) = authority.scope(session, None)
    {
        held |= scope.held;
        if let Some(owner) = scope.owner
            && !owner.local
            && let Some(key) = owner.key
        {
            let computer = kuvo_wire::keys::encode(&key);
            let name = if owner.name == computer {
                String::new()
            } else {
                owner.name
            };
            elsewhere = Some((computer, name));
        }
    }
    let run = engine.home.join("run");
    let target = session.to_owned();
    let disk = tokio::task::spawn_blocking(move || {
        Ok::<_, io::Error>((
            journal_held(&run, &target, None, false)?,
            recent_departure(&run, &target)?,
        ))
    })
    .await;
    let (disk_held, departure) = match disk {
        Ok(Ok(found)) => found,
        Ok(Err(error)) => return Err(fence_failure(error)),
        Err(error) => return Err(fence_failure(error)),
    };
    held |= disk_held;
    if elsewhere.is_none()
        && let Some(computer) = departure
    {
        let name = engine
            .ownership
            .as_ref()
            .and_then(|authority| {
                let key = kuvo_wire::keys::decode_exact(&computer)?;
                authority
                    .members()
                    .into_iter()
                    .find(|member| member.key == Some(key))
                    .map(|member| member.name)
            })
            .filter(|name| name != &computer)
            .unwrap_or_default();
        elsewhere = Some((computer, name));
    }
    Ok(ActionFence { held, elsewhere })
}

/// Whether an answer, from here or from the conversation's owner, is `held()`.
pub(crate) fn refused(status: StatusCode, body: &Value) -> bool {
    status == StatusCode::CONFLICT && body["reason"].as_str() == Some(HELD_REASON)
}

pub(crate) fn prompt_target(method: &Method, path: &str) -> Option<String> {
    let mut tail = path.strip_prefix("api/session/")?.split('/');
    let id = percent_encoding::percent_decode_str(tail.next()?)
        .decode_utf8()
        .ok()?;
    if !crate::sessions::valid_id(&id) {
        return None;
    }
    let guarded = match (method, tail.next()?, tail.next()) {
        (&Method::POST, "prompt" | "compact" | "summarize", None) => true,
        (&Method::POST | &Method::DELETE, "permission" | "form", Some(token)) => {
            !token.is_empty()
                && matches!(tail.next(), None | Some("reply"))
                && tail.next().is_none()
        }
        _ => false,
    };
    guarded.then(|| id.into_owned())
}

/// A write registers before looking for a fence. A snapshot taken after a
/// durable fence then either waits for the write or knows it was refused.
pub(crate) struct PromptWrite(PathBuf);

impl Drop for PromptWrite {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[derive(Deserialize)]
struct Fence {
    phase: Option<String>,
    id: String,
    thing: String,
    role: String,
    stage: Option<String>,
    sessions: Vec<String>,
    step: Option<String>,
    failed: Option<String>,
    activation: Option<serde::de::IgnoredAny>,
    #[serde(default, rename = "queueSettled")]
    queue_settled: bool,
}

#[derive(Deserialize)]
struct Departure {
    session: String,
    key: String,
    at: u64,
    arrived: Option<bool>,
    queue: Option<String>,
}

pub(crate) async fn admit(
    engine: &Engine,
    session: &str,
    activating: Option<&str>,
) -> Result<PromptWrite, Refusal> {
    admit_write(engine, session, activating, false).await
}

pub(crate) async fn admit_queue_hold(
    engine: &Engine,
    session: &str,
) -> Result<PromptWrite, Refusal> {
    admit_write(engine, session, None, true).await
}

async fn admit_write(
    engine: &Engine,
    session: &str,
    activating: Option<&str>,
    queue_hold: bool,
) -> Result<PromptWrite, Refusal> {
    let run = engine.home.join("run");
    let session = session.to_owned();
    let activating = activating.map(str::to_owned);
    let admission = tokio::task::spawn_blocking(move || {
        let mut nonce = [0; 16];
        getrandom::fill(&mut nonce).map_err(io::Error::other)?;
        let marker = run.join("move-prompt-writes").join(format!(
            "{}-{}-{}",
            write_prefix(&session),
            std::process::id(),
            hex::encode(nonce),
        ));
        // (Only while this process lives: one a gone process left is cleared.)
        files::write_atomic_unflushed(&marker, &[])?;
        let write = PromptWrite(marker);
        if frozen(&run, &session, activating.as_deref(), queue_hold)? {
            Ok::<_, io::Error>(None)
        } else {
            Ok(Some(write))
        }
    })
    .await;
    match admission {
        Ok(Ok(Some(write))) => Ok(write),
        Ok(Ok(None)) => Err(held()),
        Ok(Err(error)) => Err(fence_failure(error)),
        Err(error) => Err(fence_failure(error)),
    }
}

fn fence_failure(error: impl fmt::Display) -> Refusal {
    eprintln!("Reading move admission: {error}");
    Refusal::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "The computer couldn’t check whether this conversation is moving.",
    )
}

fn entries(path: &Path) -> io::Result<impl Iterator<Item = io::Result<fs::DirEntry>>> {
    let read = match fs::read_dir(path) {
        Ok(read) => Some(read),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    Ok(read.into_iter().flatten())
}

fn frozen(
    run: &Path,
    session: &str,
    activating: Option<&str>,
    queue_hold: bool,
) -> io::Result<bool> {
    Ok(journal_held(run, session, activating, queue_hold)?
        || recent_departure(run, session)?.is_some())
}

fn journal_held(
    run: &Path,
    session: &str,
    activating: Option<&str>,
    queue_hold: bool,
) -> io::Result<bool> {
    let root = run.join("moves");
    for entry in entries(&root)? {
        let entry = entry?;
        let name = entry.file_name();
        if !name
            .to_str()
            .and_then(|name| name.strip_prefix("mov_")?.strip_suffix(".json"))
            .is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric()))
        {
            continue;
        }
        let Some(stored) = read_move_journal(&entry.path()).map_err(io::Error::other)? else {
            continue;
        };
        let row: Fence = serde_json::from_value(stored.fields.into())?;
        if !matches!(row.role.as_str(), "from" | "to") {
            return Err(io::Error::other("An ownership record could not be read"));
        }
        if row.step.as_deref() == Some("check")
            || row.phase.as_deref() == Some("copying")
            || row.failed.as_deref().is_some_and(|text| !text.is_empty())
        {
            continue;
        }
        let member = row.sessions.iter().any(|id| id == session);
        let own_activation = activating == Some(row.id.as_str())
            && row.role == "to"
            && row.activation.is_some()
            && member;
        let settling = queue_hold
            && row.role == "from"
            && row.stage.as_deref() == Some("holding")
            && !row.queue_settled;
        if !own_activation && !settling && (row.thing == session || member) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn recent_departure(run: &Path, session: &str) -> io::Result<Option<String>> {
    let Some(raw) = files::read(&run.join("moves/moved.json"))? else {
        return Ok(None);
    };
    let Ok(Value::Array(rows)) = serde_json::from_slice(&raw) else {
        return Ok(None);
    };
    let now = crate::disk::now();
    for row in rows.into_iter().filter(Value::is_object) {
        let fields = DEPARTURE.decode(row).map_err(io::Error::other)?.fields;
        if let Ok(row) = serde_json::from_value::<Departure>(fields.into())
            && row.session == session
            && !row.key.is_empty()
            && row.arrived != Some(true)
            && row.queue.is_none()
            && now.saturating_sub(row.at) < RECENT_DEPARTURE
        {
            return Ok(Some(row.key));
        }
    }
    Ok(None)
}

fn write_prefix(session: &str) -> String {
    hex::encode(Sha256::digest(session.as_bytes()))
}

fn in_flight(folder: &Path, prefixes: Option<&HashSet<String>>) -> io::Result<bool> {
    for entry in entries(folder)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some((hash, pid)) = name.to_str().and_then(|name| {
            let (hash, rest) = name.split_once('-')?;
            let (pid, _) = rest.split_once('-')?;
            let pid: u32 = pid.parse().ok()?;
            (pid > 0).then_some((hash, pid))
        }) else {
            continue;
        };
        if prefixes.is_some_and(|prefixes| !prefixes.contains(hash)) {
            continue;
        }
        if ProcessIdentity::read(pid)?.is_some() {
            return Ok(true);
        }
        files::remove_file_synced(&entry.path())?;
    }
    Ok(false)
}

#[derive(Debug)]
pub enum MoveEngineError {
    Unavailable,
    InvalidTree,
    MissingOwnership,
    Busy,
    WaitingQueue,
    SigningIn,
    NeedsWaits,
    UnreadableQueue(io::Error),
    Storage(io::Error),
    Upstream(Box<dyn std::error::Error + Send + Sync>),
}

pub struct LetterText {
    pub text: String,
    pub metadata: Option<Value>,
}

pub struct LetterPrompt {
    pub id: String,
    pub immediate: LetterText,
    pub when_queued: Option<LetterText>,
    pub from: String,
    pub words: String,
    pub timing: LetterTiming,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LetterTiming {
    Now,
    Step,
    Turn,
    /// Internal notes and a new session's first task retain their existing behaviour.
    // COMPAT(2027-03-11): Accept letters with only the old steer flag. Goes when no supported peer, client or rollback release uses the earlier protocol.
    Legacy {
        steer: bool,
    },
}

impl LetterTiming {
    pub fn parse(value: Option<&str>) -> Option<Self> {
        match value {
            None | Some("now") => Some(Self::Now),
            Some("steer") => Some(Self::Step),
            Some("queue") => Some(Self::Turn),
            _ => None,
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Now => "now",
            Self::Step | Self::Legacy { steer: true } => "steer",
            Self::Turn | Self::Legacy { steer: false } => "queue",
        }
    }
}

pub struct LetterReport {
    pub delivery: LetterDelivery,
    pub turn_started: Option<u64>,
    pub step: Option<RunningStep>,
}

/// Only timing and identity leave the conversation, never the tool's arguments.
pub struct RunningStep {
    pub id: String,
    pub started: u64,
    pub tool_started: Option<u64>,
    pub command: bool,
}

impl RunningStep {
    async fn in_turn(source: &dyn crate::AgentSessionSource, session: &str, turn: &str) -> Option<Self> {
        // Parallel calls can outlast several steps, and steers add user rows.
        const PAGE: u32 = 32;
        let prefix = format!("msg_{turn}_");
        let mut rows = source.recent(session, PAGE).await.ok()?;
        loop {
            for row in &rows {
                if row["type"] == "idle" || row["id"] == turn {
                    return None;
                }
                if row["type"] != "assistant" {
                    continue;
                }
                let id = row["id"].as_str()?;
                if !id.starts_with(&prefix) {
                    return None;
                }
                // Claude may close the model step before the command finishes.
                if let Some(tool) = row["content"].as_array()?.iter().rev().find(|part| {
                    part["type"] == "tool" && part["state"]["status"] == "running"
                }) {
                    return Some(Self {
                        id: id.to_owned(),
                        started: row["time"]["created"].as_u64()?,
                        tool_started: tool["time"]["ran"].as_u64(),
                        command: tool["name"] == "shell",
                    });
                }
            }
            if rows.len() < PAGE as usize {
                return None;
            }
            let before = rows.last()?["id"].as_str()?;
            rows = source.before(session, before, PAGE).await.ok()??;
        }
    }
}

pub enum LetterDelivery {
    Accepted,
    Steered,
    Started,
    Queued(String),
}

/// What is known about acceptance when an attempt cannot finish. A failure
/// before writing is not a delivery failure; neither is a lost confirmation
/// after an inbox or queue has accepted the letter.
pub enum LetterDeliveryError {
    Before(Refusal),
    Uncertain(Refusal),
    Accepted(Refusal),
}

impl From<Refusal> for LetterDeliveryError {
    fn from(refusal: Refusal) -> Self {
        Self::Before(refusal)
    }
}

impl LetterDeliveryError {
    fn refusal(self) -> Refusal {
        match self {
            Self::Before(refusal) | Self::Uncertain(refusal) | Self::Accepted(refusal) => refusal,
        }
    }
}

impl fmt::Display for MoveEngineError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable => out.write_str("The coding agents on this computer aren’t ready yet."),
            Self::InvalidTree => out.write_str("Its conversations aren’t its own."),
            Self::MissingOwnership => {
                out.write_str("The conversation copy has no import ownership receipt")
            }
            Self::Busy => out.write_str("Its conversation is still running."),
            Self::SigningIn => out.write_str("Finish or cancel the sign-in before moving this conversation."),
            Self::NeedsWaits => out.write_str("Update Kuvo on the other computer before moving these waiting messages."),
            Self::WaitingQueue => {
                out.write_str("The conversation still has messages on their way.")
            }
            Self::UnreadableQueue(_) => {
                out.write_str("A message waiting for the conversation couldn’t be read.")
            }
            Self::Upstream(error) => write!(out, "{error}"),
            Self::Storage(error) => write!(out, "{error}"),
        }
    }
}

impl std::error::Error for MoveEngineError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Upstream(error) => Some(error.as_ref()),
            Self::Storage(error) => Some(error),
            Self::UnreadableQueue(error) => Some(error),
            _ => None,
        }
    }
}

impl From<api::Error> for MoveEngineError {
    fn from(error: api::Error) -> Self {
        Self::Upstream(Box::new(error))
    }
}

impl Engine {
    pub fn letter_id(&self) -> Result<String, Refusal> {
        crate::send::new_id(self)
    }

    /// The conversation a letter is to or from: the coding agents'.
    pub async fn letter_lookup(&self, session: &str) -> Result<Option<Value>, MoveEngineError> {
        if !valid_session(session) {
            return Err(MoveEngineError::InvalidTree);
        }
        Ok(self
            .agent_session(session)
            .await
            .map_err(|_| MoveEngineError::Unavailable)?
            .map(|(_, header)| Value::Object(header)))
    }

    /// Letters and the composer share the same conversation target and Send Now operation.
    pub async fn deliver_letter(
        &self,
        session: &str,
        letter: LetterPrompt,
    ) -> Result<LetterDelivery, Refusal> {
        self.deliver_letter_checked(session, letter)
            .await
            .map(|report| report.delivery)
            .map_err(LetterDeliveryError::refusal)
    }

    /// The caller of send_message needs the acceptance boundary, not just the
    /// HTTP refusal. Other callers keep their existing same-ID retry protocol.
    pub async fn deliver_letter_checked(
        &self,
        session: &str,
        letter: LetterPrompt,
    ) -> Result<LetterReport, LetterDeliveryError> {
        let id = letter.id.clone();
        let timing = letter.timing;
        let delivery = self.admit_letter(session, letter).await?;
        let mut report = LetterReport { delivery, turn_started: None, step: None };
        if !matches!(report.delivery, LetterDelivery::Accepted)
            || matches!(timing, LetterTiming::Legacy { .. })
        {
            return Ok(report);
        }

        // Admission returns before the adapter answers. Follow this ID outside
        // the queue lock, subscribing before reading so a fast steer can't race us.
        let Some(source) = self.agent_source() else { return Ok(report) };
        let mut changes = source.line_changes();
        let until = Instant::now() + Duration::from_secs(2);
        let target = queue::Target(source.as_ref());
        let delivery = loop {
            let line = target.inbox(self, session).await
                .map_err(|error| LetterDeliveryError::Accepted(fence_failure(error)))?;
            let Some(item) = line.iter().find(|item| item.id == id) else {
                if !target.has_message(self, session, &id).await
                    .map_err(|error| LetterDeliveryError::Accepted(fence_failure(error)))?
                {
                    return Err(LetterDeliveryError::Accepted(fence_failure("Missing delivery receipt")));
                }
                break None;
            };
            // In the turn under way already, which reads it at its next step.
            if item.taken {
                break None;
            }
            // Its own turn is starting, however long its agent takes to say anything.
            if item.preparing {
                break Some(LetterDelivery::Started);
            }
            if !item.is_queued() && timing != LetterTiming::Turn
                && let Some(watch) = changes.as_mut()
                && Instant::now() < until
            {
                if !matches!(tokio::time::timeout_at(until, watch.changed()).await, Ok(Ok(()))) {
                    changes = None;
                }
                continue; // Read once more even after the deadline.
            }
            if item.unconfirmed {
                return Err(LetterDeliveryError::Accepted(fence_failure("Unconfirmed handoff")));
            }
            break Some(LetterDelivery::Queued("Your message is waiting in that conversation.".into()));
        };
        let turn = source.current_turn(session).await.ok().flatten();
        report.delivery = delivery.unwrap_or(if turn.as_deref() == Some(&id) {
            LetterDelivery::Started
        } else {
            LetterDelivery::Steered
        });
        if let Some(turn) = turn.filter(|turn| turn != &id) {
            let created = source.message_created(session, &turn).await.ok().flatten();
            let step = RunningStep::in_turn(source.as_ref(), session, &turn).await;
            if source.current_turn(session).await.ok().flatten().as_ref() == Some(&turn) {
                report.turn_started = created;
                report.step = step;
            }
        }
        Ok(report)
    }

    async fn admit_letter(
        &self,
        session: &str,
        letter: LetterPrompt,
    ) -> Result<LetterDelivery, LetterDeliveryError> {
        let _turn = self.turn(session).await;
        let _admitted = admit(self, session, None).await?;
        kuvo_telemetry::origins::mark(session, kuvo_telemetry::catalog::StartedBy::Agent);
        let place = queue::command_target(self, session).await?;
        let target = place.target();
        let force = queue::limit::admit(self, target, session, queue::Delivery::Queue).await.map_err(fence_failure)?;
        let queue = self.queues.get(session).await.map_err(fence_failure)?;
        let saved_here = queue.contains(&letter.id);
        let running = target
            .is_running(self, session)
            .await
            .map_err(|error| {
                let refusal = fence_failure(error);
                if saved_here {
                    LetterDeliveryError::Accepted(refusal)
                } else {
                    LetterDeliveryError::Before(refusal)
                }
            })?;
        let now = letter.timing == LetterTiming::Now;
        let outcome = || match letter.timing {
            LetterTiming::Legacy { .. } => LetterDelivery::Accepted,
            _ if !running => LetterDelivery::Started,
            _ => LetterDelivery::Accepted,
        };
        if saved_here {
            if queue::limit::release_ready(self, target, session, &queue).await
                .map_err(|error| LetterDeliveryError::Accepted(fence_failure(error)))? {
                let saved = self.queues.get(session).await
                    .map_err(|error| LetterDeliveryError::Accepted(fence_failure(error)))?;
                return Ok(if saved.contains(&letter.id) { LetterDelivery::Queued(saved.letter_wait_reason(&self.home)) } else { outcome() });
            }
            if now && running && !force && !queue.has_limit_stop() {
                queue::advance(self, target, session, &letter.id, queue::Advance::Now)
                    .await
                    .map_err(LetterDeliveryError::Accepted)?;
                let saved = self.queues.get(session).await
                    .map_err(|error| LetterDeliveryError::Accepted(fence_failure(error)))?;
                if !saved.contains(&letter.id) {
                    return Ok(outcome());
                }
                return Ok(LetterDelivery::Queued(saved.letter_wait_reason(&self.home)));
            }
            let saved = self.queues.get(session).await
                .map_err(|error| LetterDeliveryError::Accepted(fence_failure(error)))?;
            return Ok(LetterDelivery::Queued(saved.letter_wait_reason(&self.home)));
        }
        if target
            .has_message(self, session, &letter.id)
            .await
            .map_err(fence_failure)?
        {
            return Ok(outcome());
        }
        if target
            .inbox(self, session)
            .await
            .map_err(fence_failure)?
            .iter()
            .any(|item| item.id == letter.id)
        {
            if queue.has_limit_stop() {
                queue::limit::release_ready(self, target, session, &queue).await
                    .map_err(|error| LetterDeliveryError::Accepted(fence_failure(error)))?;
                let saved = self.queues.get(session).await
                    .map_err(|error| LetterDeliveryError::Accepted(fence_failure(error)))?;
                if saved.is_paused() || target.inbox(self, session).await.map_err(|error| LetterDeliveryError::Accepted(fence_failure(error)))?.iter().any(|item| item.id == letter.id) {
                    return Ok(LetterDelivery::Queued(saved.letter_wait_reason(&self.home)));
                }
                return Ok(outcome());
            }
            if force {
                return Ok(LetterDelivery::Queued(queue.letter_wait_reason(&self.home)));
            }
            if now {
                queue::advance(self, target, session, &letter.id, queue::Advance::Now)
                    .await
                    .map_err(LetterDeliveryError::Accepted)?;
            }
            return Ok(outcome());
        }
        let mut prompt = queue::Prompt {
            id: letter.id,
            text: letter.immediate.text,
            delivery: queue::Delivery::Queue,
            send_now: false,
            metadata: letter.immediate.metadata,
            files: vec![],
        };
        let queued = letter.when_queued.map(|body| queue::Prompt {
            text: body.text,
            metadata: body.metadata,
            ..prompt.clone()
        });
        let kept = self
            .queues
            .keep(
                session,
                queued.as_ref().unwrap_or(&prompt),
                Some(&letter.words),
                Some(letter.from),
                None,
                force,
            )
            .await
            .map_err(|error| LetterDeliveryError::Uncertain(fence_failure(error)))?;
        if kept {
            let saved = self.queues.get(session).await
                .map_err(|error| LetterDeliveryError::Accepted(fence_failure(error)))?;
            if queue::limit::release_ready(self, target, session, &saved).await
                .map_err(|error| LetterDeliveryError::Accepted(fence_failure(error)))? {
                let saved = self.queues.get(session).await
                    .map_err(|error| LetterDeliveryError::Accepted(fence_failure(error)))?;
                return Ok(if saved.contains(&prompt.id) { LetterDelivery::Queued(saved.letter_wait_reason(&self.home)) } else { outcome() });
            }
            if now && running && !force && !saved.has_limit_stop() {
                queue::advance(self, target, session, &prompt.id, queue::Advance::Now)
                    .await
                    .map_err(LetterDeliveryError::Accepted)?;
                let saved = self.queues.get(session).await
                    .map_err(|error| LetterDeliveryError::Accepted(fence_failure(error)))?;
                if !saved.contains(&prompt.id) {
                    return Ok(outcome());
                }
                return Ok(LetterDelivery::Queued(saved.letter_wait_reason(&self.home)));
            }
            let reason = self
                .queues
                .get(session)
                .await
                .unwrap_or_else(|_| queue.clone())
                .letter_wait_reason(&self.home);
            return Ok(LetterDelivery::Queued(reason));
        }
        if matches!(
            letter.timing,
            LetterTiming::Step | LetterTiming::Legacy { steer: true }
        ) {
            prompt.delivery = queue::Delivery::Steer;
        }
        crate::send::post(self, target, session, &prompt)
            .await
            .map_err(LetterDeliveryError::Uncertain)?;
        self.queues.notify();
        if now {
            queue::advance(self, target, session, &prompt.id, queue::Advance::Now)
                .await
                .map_err(LetterDeliveryError::Accepted)?;
        }
        Ok(outcome())
    }
}

fn valid_session(id: &str) -> bool {
    id.strip_prefix("ses_").is_some_and(|suffix| {
        (1..=60).contains(&suffix.len()) && suffix.bytes().all(|byte| byte.is_ascii_alphanumeric())
    })
}

async fn settle_writes(engine: &Engine, sessions: &[String]) -> Result<(), MoveEngineError> {
    let folder = std::sync::Arc::new(engine.home.join("run/move-prompt-writes"));
    let prefixes = std::sync::Arc::new(
        sessions
            .iter()
            .map(|id| write_prefix(id))
            .collect::<HashSet<_>>(),
    );
    let deadline = Instant::now() + Duration::from_secs(125);
    loop {
        let folder = folder.clone();
        let prefixes = prefixes.clone();
        let busy = tokio::task::spawn_blocking(move || in_flight(&folder, Some(&prefixes)))
            .await
            .map_err(|error| MoveEngineError::Storage(io::Error::other(error)))?
            .map_err(MoveEngineError::Storage)?;
        if !busy {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(MoveEngineError::Storage(io::Error::new(
                io::ErrorKind::TimedOut,
                "A prompt write has not finished",
            )));
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

/// The agent-conversation path never takes an OpenCode engine lease.
#[derive(Clone)]
pub struct AgentMove {
    engine: Engine,
    source: std::sync::Arc<dyn crate::AgentSessionSource>,
}

impl Engine {
    pub fn agent_move(&self) -> Option<AgentMove> {
        Some(AgentMove {
            engine: self.clone(),
            source: self.agent_sessions.get().cloned()?,
        })
    }

    /// A direct agent-route prompt has the same durable write admission as the composer.
    pub async fn admit_agent_prompt(&self, session: &str) -> Result<impl Drop + use<>, Refusal> {
        admit(self, session, None).await
    }
}

/// A tool can end its turn to travel. A cut and a requested next step
/// on the same conversation are one message, under the queue's existing hold.
#[derive(Clone, Copy)]
pub struct MoveNext<'a> {
    pub movement: &'a str,
    pub at: u64,
    pub destination: &'a str,
    pub turns: Option<&'a Value>,
    pub then: Option<&'a str>,
    pub answers_you: bool,
}

impl AgentMove {
    pub async fn model_needs(&self, model: &Value) -> Option<Value> {
        self.engine.model_needs(model).await
    }

    pub async fn prepare(&self, session: &str) -> Result<(), MoveEngineError> {
        self.source
            .prepare_move(session)
            .await
            .map_err(MoveEngineError::Storage)
    }
    pub fn running(&self, session: &str) -> bool {
        self.source
            .running_changes()
            .is_some_and(|running| running.borrow().contains(session))
    }
    /// The conversations in a turn here, told as they change; none where the agents don't say.
    pub fn running_changes(
        &self,
    ) -> Option<tokio::sync::watch::Receiver<std::sync::Arc<std::collections::BTreeSet<String>>>> {
        self.source.running_changes()
    }
    /// Told as any conversation's words are saved; none where the agents don't say.
    pub fn message_changes(&self) -> Option<tokio::sync::watch::Receiver<u64>> {
        self.source.message_changes()
    }
    pub async fn lookup(&self, session: &str) -> Result<Option<Value>, MoveEngineError> {
        self.source
            .session(session)
            .await
            .map(|header| header.map(Value::Object))
            .map_err(MoveEngineError::Storage)
    }
    pub async fn recent_messages(
        &self,
        session: &str,
        limit: u8,
    ) -> Result<Option<Vec<Value>>, MoveEngineError> {
        if self.lookup(session).await?.is_none() {
            return Ok(None);
        }
        self.source
            .recent(session, u32::from(limit))
            .await
            .map(Some)
            .map_err(MoveEngineError::Storage)
    }
    /// Read the owning store in transcript order, anchored at the actual message ID.
    pub async fn messages_after(
        &self,
        session: &str,
        message: &str,
        limit: u32,
    ) -> Result<Vec<Value>, MoveEngineError> {
        self.source
            .after(session, message, limit)
            .await
            .map_err(MoveEngineError::Storage)
    }

    pub async fn project_sessions(&self) -> io::Result<Vec<crate::AgentSessionRow>> {
        self.source.inventory().await
    }
    /// Close the prompt fence and drain writers without waiting for the turn we need to pause.
    pub async fn settle_writes(&self, sessions: &[String]) -> io::Result<()> {
        settle_writes(&self.engine, sessions).await.map_err(io::Error::other)
    }

    pub async fn continue_cut(&self, session: &str, turn: &str) -> io::Result<()> {
        queue::continue_move(&self.engine, session, turn).await
    }

    pub async fn settle(&self, sessions: &[String]) -> Result<(), MoveEngineError> {
        settle_writes(&self.engine, sessions).await?;
        let Some(mut running) = self.source.running_changes() else {
            return Ok(());
        };
        tokio::time::timeout(
            Duration::from_secs(60),
            running.wait_for(|running| !sessions.iter().any(|session| running.contains(session))),
        )
        .await
        .map_err(|_| MoveEngineError::Busy)?
        .map_err(|_| MoveEngineError::Unavailable)?;
        Ok(())
    }

    /// An admitted save can still be in progress. Let the move put up its
    /// fence before waiting for that save and checking the queues again.
    /// Include the affected session when the failure belongs to one queue.
    pub async fn preflight_waits(
        &self, sessions: Vec<String>, accepts: bool,
    ) -> Result<(), (Option<String>, MoveEngineError)> {
        if let Some(id) = sessions.iter().find(|id| self.engine.queues.choosing(id)) {
            return Err((Some(id.clone()), MoveEngineError::SigningIn));
        }
        let home = self.engine.home.clone();
        tokio::task::spawn_blocking(move || queue::QueueStore::check_saved_waits(&home, &sessions, accepts))
            .await.map_err(|error| (None, MoveEngineError::Storage(io::Error::other(error))))?
    }

    /// Once the family is fenced, read through the writer before packing.
    pub async fn check_waits(&self, sessions: &[String], accepts_waits: bool) -> Result<(), MoveEngineError> {
        for session in sessions {
            if self.engine.queues.choosing(session) { return Err(MoveEngineError::SigningIn); }
            self.engine.queues.get(session).await.map_err(MoveEngineError::UnreadableQueue)?
                .check_move(accepts_waits)?;
        }
        Ok(())
    }

    pub async fn queue_snapshot(
        &self,
        sessions: &[String],
        next: Option<MoveNext<'_>>,
    ) -> Result<std::collections::BTreeMap<String, Value>, MoveEngineError> {
        queue::pack_move(
            &self.engine,
            queue::Target(self.source.as_ref()),
            sessions,
            next,
        )
        .await
    }
    pub async fn place_queues(
        &self,
        sessions: &[String],
        queues: std::collections::BTreeMap<String, Value>,
    ) -> Result<Vec<String>, MoveEngineError> {
        for session in sessions {
            if let Some(header) = self.source.session(session).await.map_err(MoveEngineError::Storage)?
                && header.get("metadata").is_some_and(|m| m["kuvo"]["waitsForModel"] == true)
                && header.get("model").is_none_or(|m| !m["providerID"].is_string()) {
                self.engine.wait_for_model(session, None);
            }
        }
        queue::place_move(&self.engine, sessions, queues)
            .await
            .map_err(MoveEngineError::Storage)
    }
    pub async fn forget_queues(&self, session: &str) -> Result<(), MoveEngineError> {
        queue::forget_moved(&self.engine, session)
            .await
            .map_err(MoveEngineError::Storage)
    }
    pub async fn remove_retired(&self, session: &str) -> Result<(), MoveEngineError> {
        self.source
            .retire_moved(session)
            .await
            .map_err(MoveEngineError::Storage)?;
        // A move deliberately sends no session.deleted. The Mac's switch stays here.
        self.engine.withdraw_mac_request(session).await;
        self.engine.forget_words(session);
        self.forget_queues(session).await
    }
    pub async fn activate_queues(
        &self,
        move_id: &str,
        sessions: &[String],
    ) -> Result<(), MoveEngineError> {
        for session in sessions {
            queue::resume_move(
                &self.engine,
                queue::Target(self.source.as_ref()),
                session,
                move_id,
            )
            .await
            .map_err(|error| {
                MoveEngineError::Storage(io::Error::other(format!(
                    "Activating the move queue: {}",
                    error.reply().status
                )))
            })?;
        }
        Ok(())
    }
    /// Activation still fences prompts. Replaying the same decision keeps one
    /// line in the moved conversation and starts no turn.
    pub async fn moved_notice(&self, session: &str, movement: &str, line: String) -> io::Result<()> {
        let id = format!("msg_moved{}", movement.trim_start_matches("mov_"));
        if !self.source.keep_line(session, &id, line, json!({"kuvo":{"notice":true}})).await? {
            return Err(io::Error::other("The moved conversation isn't ready."));
        }
        Ok(())
    }

    pub async fn moved_instruction(
        &self,
        session: &str,
        words: &str,
    ) -> Result<(), MoveEngineError> {
        self.source
            .set_instruction(session, "kuvo.moved", Some(words.into()))
            .await
            .map_err(MoveEngineError::Storage)?;
        Ok(())
    }
}
