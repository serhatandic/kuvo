//! Stored move state shared with the TypeScript resident.

mod agent_moves;
pub mod archive;
pub use agent_moves::{AgentMoves, BotMove, BotMovePort};
pub use kuvo_agents::session_store::carry::ModelSelection;
mod attachment_paths;
mod background;
mod batch;
mod driver;
mod forward_evidence;
mod handoff;
mod left;
mod listing;
pub mod manifest;
mod notices;
pub mod receipt;
mod session_files;
mod session_notes;
pub mod transfer;
mod wake_archive;
mod wake_folder;

use std::{
    collections::BTreeSet,
    io,
    path::Path,
};

use kuvo_store::{files, format::{ObjectFormat, read_move_journal}};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    directory::{ComputerKey, MoveHint, MoveLocation, Ownership},
    lists::matching_paths,
    reach::Millis,
};

pub(crate) use driver::Handle;
pub(crate) use driver::start;
pub(crate) use listing::{is_mac, plain_name, register, register_start};
pub(crate) use notices::{Announcer, MOVE_DELTAS, Notices};
pub(crate) use session_files::owner_attachment_files;

const DEPARTURE: ObjectFormat = ObjectFormat::additive("Moved conversation");
/// What a place says of the conversation while a turn runs in it.
pub const TURN_RUNS: &str = " A turn is running. The move waits up to a minute for it to finish.";
pub(crate) const ROUTING_FOR: Millis = 2 * 24 * 3_600_000;
/// How long where a conversation went is kept: its computer's own list says it by then.
const DEPARTED_FOR: Millis = 30 * 24 * 3_600_000;

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Role {
    From,
    To,
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Stage {
    Holding,
    Copying,
    Switching,
    Finishing,
}

impl Stage {
    fn switched(self) -> bool {
        matches!(self, Self::Switching | Self::Finishing)
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Chat,
    Bot,
    Group,
}

#[derive(Clone, Deserialize, Serialize)]
struct Shown {
    id: String,
    kind: Kind,
    thing: String,
    name: String,
    from: String,
    to: String,
    role: Role,
    stage: Stage,
    sessions: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sent: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    size: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    waiting: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    progress: Option<String>,
    #[serde(default, flatten)]
    trip: Option<TripShown>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct TripShown {
    trip: String,
    phase: String,
    going: String,
    keep_open: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<String>,
}

/// The local part of the source journal. Session and side-chat membership
/// lives in Journal.sessions, active turn ids in turns, and the approved bot
/// list in the immutable selection referenced by this same journal. Anything
/// outside those lists stays. The queue bodies and file lists are never
/// copied into progress updates.
#[derive(Clone, Deserialize, Serialize)]
struct Reservation {
    settings: SettingsChoice,
    // A key reserves the agent's line even when its first message
    // arrives only after approval. The values are the ranks at approval.
    waiting: std::collections::BTreeMap<String, Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool: Option<ToolMove>,
    #[serde(skip_serializing_if = "Option::is_none")]
    answer: Option<MoveAnswer>,
}

#[derive(Clone, Deserialize, Serialize)]
struct MoveAnswer {
    line: String,
    card: Value,
}

#[derive(Clone, Deserialize, Serialize)]
struct SettingsChoice {
    take: bool,
    files: Vec<String>,
    identity: Option<String>,
}

#[derive(Clone, Deserialize, Serialize)]
struct ToolMove {
    destination: String,
    own: bool,
    direct: bool,
    then: Option<String>,
}

#[derive(Clone, Deserialize, Serialize)]
struct Journal {
    #[serde(skip_serializing_if = "Option::is_none")]
    reservation: Option<Reservation>,
    // Older kept ownership fixtures can lack presentation fields.
    #[serde(default)]
    id: String,
    thing: String,
    peer: String,
    role: Role,
    stage: Stage,
    sessions: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    step: Option<String>,
    started: Millis,
    #[serde(skip_serializing_if = "Option::is_none")]
    failed: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    dropping: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    complete: bool,
    #[serde(rename = "cleanupPending", skip_serializing_if = "Option::is_none")]
    cleanup_pending: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    kind: Option<Kind>,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    from: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    to: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sent: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    size: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    activation: Option<Activation>,
    #[serde(rename = "setUpSince", skip_serializing_if = "Option::is_none")]
    set_up_since: Option<Millis>,
    #[serde(rename = "setUpAt", skip_serializing_if = "Option::is_none")]
    set_up_at: Option<Millis>,
    #[serde(
        rename = "verifyPayloads",
        default,
        skip_serializing_if = "std::ops::Not::not"
    )]
    verify_payloads: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    lane: bool,
    #[serde(
        default,
        alias = "carryDigest",
        skip_serializing_if = "Option::is_none"
    )]
    digest: Option<String>,
    #[serde(rename = "leftOf", default, skip_serializing_if = "Vec::is_empty")]
    left_of: Vec<kuvo_agents::session_store::carry::LeftOf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    payloads: Option<receipt::Payloads>,
    #[serde(flatten)]
    bundle: receipt::Bundle,
    #[serde(flatten)]
    extra: serde_json::Map<String, Value>,
}

#[derive(Clone, Deserialize, Serialize)]
struct Activation {
    at: Millis,
    #[serde(skip_serializing_if = "Option::is_none")]
    last: Option<String>,
}

impl Journal {
    fn read(run: &Path, id: &str) -> io::Result<Option<Self>> {
        if move_id(id).is_none() {
            return Ok(None);
        }
        let Some(stored) = read_move_journal(&journal_file(run, id))
            .map_err(io::Error::other)?
        else {
            return Ok(None);
        };
        let record: Self = serde_json::from_value(stored.fields.into())?;
        Ok((record.id == id).then_some(record))
    }

    fn save(&self, run: &Path) -> io::Result<()> {
        let path = journal_file(run, &self.id);
        read_move_journal(&path).map_err(io::Error::other)?;
        let fields = serde_json::to_value(self)?;
        let Value::Object(fields) = fields else {
            unreachable!("move journal serializes to an object");
        };
        let data = serde_json::to_vec(&kuvo_store::format::encode_move_journal(fields))?;
        files::write_atomic_through(&path, &data, run)
    }

    fn live(&self) -> bool {
        self.failed.as_deref().is_none_or(str::is_empty)
    }

    fn needs_release(&self) -> bool {
        (self.reservation.is_some() || self.extra.contains_key("trip") || self.extra.contains_key("turns") || self.extra.contains_key("toolDestination"))
            && !self.extra.contains_key("released")
    }

    fn listed(&self) -> bool {
        self.live()
            && !(self.role == Role::To && self.dropping
                || self.role == Role::From && self.stage == Stage::Finishing)
    }

    fn away(&self) -> bool {
        self.live() && (self.role == Role::From) == self.stage.switched()
    }

    fn freezes(&self) -> bool {
        self.reservation.is_some() || self.extra.contains_key("toolDestination") || (self.step.as_deref() != Some("check")
            && self.extra.get("phase").and_then(Value::as_str) != Some("copying"))
    }

    fn roots(&self) -> io::Result<Vec<String>> {
        match self.extra.get("trip") {
            Some(t) => Ok(serde_json::from_value(t["sessions"].clone())?),
            None => Ok(vec![self.sessions.first().unwrap_or(&self.thing).clone()]),
        }
    }

    fn cancelled(&self, run: &Path) -> bool {
        self.extra.contains_key("trip")
            && run
                .join("moves")
                .join(format!("{}.cancel", self.id))
                .exists()
    }

    fn set_phase(&mut self, run: &Path, phase: &str) -> io::Result<()> {
        if self.cancelled(run) {
            return Err(io::Error::other("The session stayed here."));
        }
        self.extra.insert("phase".into(), phase.into());
        self.save(run)
    }

    fn shown(&self) -> Option<Shown> {
        Some(Shown {
            id: self.id.clone(),
            kind: self.kind?,
            thing: self.thing.clone(),
            name: self.name.clone()?,
            from: self.from.clone()?,
            to: self.to.clone()?,
            role: self.role,
            stage: self.stage,
            sessions: self.sessions.clone(),
            sent: self.sent,
            size: self.size,
            waiting: None,
            progress: self.extra.get("movingSession")
                .filter(|_| self.extra.contains_key("child") && !self.extra.contains_key("waitingForChild"))
                .and_then(Value::as_str)
                .map(str::to_owned),
            trip: self.extra.get("trip").and_then(|t| {
                let phase = match self.stage {
                    Stage::Holding if self.step.as_deref() == Some("check") => "checking",
                    Stage::Holding => self
                        .extra
                        .get("phase")
                        .and_then(Value::as_str)
                        .unwrap_or("copying"),
                    Stage::Copying => "sending",
                    Stage::Switching => "starting",
                    Stage::Finishing => "done",
                };
                let keep_open = phase != "done";
                let computer = if cfg!(target_os = "macos") {
                    "Mac"
                } else {
                    "PC"
                };
                let state = if kuvo_os::power::laptop() {
                    "open"
                } else {
                    "on"
                };
                Some(TripShown {
                    trip: t["id"].as_str()?.into(),
                    phase: phase.into(),
                    keep_open,
                    going: if t["home"] == true { "home" } else { "away" }.into(),
                    title: (keep_open && phase != "checking").then(|| format!("Keep this {computer} {state}")),
                })
            }),
        })
    }

    fn shown_waiting(&self, waiting: &BTreeSet<String>) -> Option<Shown> {
        let mut movement = self.shown()?;
        movement.waiting = waiting.contains(&self.id).then_some(true);
        Some(movement)
    }
}

fn journal_file(run: &Path, id: &str) -> std::path::PathBuf {
    run.join("moves").join(format!("{id}.json"))
}

fn journal_rows(run: &Path) -> impl Iterator<Item = Result<Journal, kuvo_store::format::Error>> {
    matching_paths(&run.join("moves"), "mov_", Some(".json")).filter_map(|(_, path)| match read_move_journal(&path) {
        Ok(Some(object)) => serde_json::from_value::<Journal>(object.fields.into())
            .ok()
            .map(Ok),
        Err(error @ kuvo_store::format::Error::Unsupported { .. }) => Some(Err(error)),
        _ => None,
    })
}

/// The conversations that live on another computer for now, as moves have them: one arriving
/// here until it's switched to, one leaving once it is. Unreadable records hold nothing back.
pub fn away_sessions(run: &Path) -> std::collections::BTreeSet<String> {
    journal_rows(run)
        .filter_map(Result::ok)
        .filter(Journal::away)
        .flat_map(|record| record.sessions)
        .collect()
}

/// The computer a bot that lived here went to and when (none: its move is still finishing here):
/// from the moment that one has it, for as long as this one remembers the move of its
/// conversation. None once it came back.
pub fn bot_gone_to(run: &Path, bot: &str, session: &str) -> Option<(String, Option<i64>)> {
    let finishing = journal_rows(run).filter_map(Result::ok).find(|record| {
        record.kind == Some(Kind::Bot)
            && record.thing == bot
            && record.role == Role::From
            && record.stage == Stage::Finishing
    });
    if let Some(record) = finishing {
        return Some((record.to.unwrap_or(record.peer), None));
    }
    departure_rows(run)
        .filter_map(Result::ok)
        .find(|row| row.session == session && row.queue.is_none())
        .filter(|row| row.arrived != Some(true))
        .map(|row| (row.key, Some(row.at)))
}

/// Where `bot` is going while this computer takes part in a move of it, from when the move starts
/// until its new computer has it or it's given up: the key of the computer it goes to (empty
/// where the record doesn't say).
pub fn bot_moving_here(run: &Path, bot: &str) -> Option<String> {
    journal_rows(run)
        .filter_map(Result::ok)
        .find(|record| record.kind == Some(Kind::Bot) && record.thing == bot && record.listed())
        .map(|record| {
            let peer = (record.role == Role::From).then_some(record.peer);
            record.to.or(peer).unwrap_or_default()
        })
}

/// Where `bot` is going while two of your other computers move it, as the one moving it told
/// this one lately: the key of the computer it goes to.
pub fn bot_moving_elsewhere(view: &crate::setup_lists::View, bot: &str, now: Millis) -> Option<String> {
    view.move_notices.bot_going_to(&view.roster, bot, now).map(str::to_owned)
}

fn journals(run: &Path) -> Result<Vec<Journal>, kuvo_store::format::Error> {
    let mut records = journal_rows(run).collect::<Result<Vec<_>, _>>()?;
    records.sort_by_key(|record| record.started);
    Ok(records)
}

#[derive(Deserialize, Serialize)]
struct Departure {
    session: String,
    key: String,
    at: Millis,
    #[serde(skip_serializing_if = "Option::is_none")]
    arrived: Option<bool>,
    /// COMPAT(2027-03-11): Only on rows an older version wrote for a Work Queue item it handed
    /// on. Kept as they were and never read as a conversation's owner.
    /// Goes when supported upgrades, restores and rollbacks no longer need the old records.
    #[serde(skip_serializing_if = "Option::is_none")]
    queue: Option<String>,
}

fn departure_rows(
    run: &Path,
) -> impl Iterator<Item = Result<Departure, kuvo_store::format::Error>> {
    let entries =
        crate::kept::read::<Vec<Value>>(&run.join("moves/moved.json")).unwrap_or_default();
    entries
        .into_iter()
        .filter(Value::is_object)
        .filter_map(|entry| match DEPARTURE.decode(entry) {
            Ok(object) => serde_json::from_value(object.fields.into()).ok().map(Ok),
            Err(error) => Some(Err(error)),
        })
}

fn departures(run: &Path) -> Result<Vec<Departure>, kuvo_store::format::Error> {
    departure_rows(run).collect()
}

pub(crate) fn recent_home_hints(
    run: &Path,
    now: Millis,
    memory: Millis,
) -> impl Iterator<Item = MoveHint> {
    departure_rows(run)
        .filter_map(Result::ok)
        .filter(move |row| row.queue.is_none() && now.saturating_sub(row.at) < memory)
        .map(|row| MoveHint {
            session: row.session,
            key: row.key,
            at: row.at,
        })
}

pub(crate) fn recently_arrived(
    run: &Path,
    session: &str,
    here: &str,
    now: Millis,
) -> Result<bool, kuvo_store::format::Error> {
    Ok(departures(run)?.into_iter().any(|row| {
        row.session == session
            && row.key == here
            && row.arrived == Some(true)
            && now.saturating_sub(row.at) < ROUTING_FOR
    }))
}

pub(crate) fn locate(run: &Path, ownership: &mut Ownership) {
    apply_owners(
        ownership,
        departure_rows(run).filter_map(Result::ok),
        journal_rows(run).filter_map(Result::ok).collect(),
    );
}

/// A new owner can speak for a switched root before it has published it.
pub(crate) fn switched_sender(run: &Path, session: &str, key: &ComputerKey) -> Option<String> {
    let peer = kuvo_wire::keys::encode(key);
    journals(run)
        .ok()?
        .into_iter()
        .filter(|row| {
            row.live()
                && row.role == Role::From
                && row.stage.switched()
                && row.peer == peer
                && matches!(row.kind, Some(Kind::Chat | Kind::Bot))
                && row.sessions.first().is_some_and(|root| root == session)
        })
        .min_by_key(|row| row.started)
        .and_then(|row| row.name)
}

/// Admission refuses unreadable durable state. The display projection still
/// lists the known records while a newer resident's record is on disk.
pub(crate) fn locate_checked(run: &Path, ownership: &mut Ownership) -> io::Result<()> {
    let folder = run.join("moves");
    let entries = match std::fs::read_dir(&folder) {
        Ok(entries) => Some(entries),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    let mut active = Vec::new();
    for entry in entries.into_iter().flatten() {
        let entry = entry?;
        let name = entry.file_name();
        if !name
            .to_str()
            .and_then(|name| name.strip_suffix(".json"))
            .is_some_and(|id| move_id(id).is_some())
        {
            continue;
        }
        let Some(row) = read_move_journal(&entry.path()).map_err(io::Error::other)? else {
            continue;
        };
        active.push(serde_json::from_value(row.fields.into())?);
    }
    let mut moved = Vec::new();
    if let Some(rows) = read_json(&folder.join("moved.json"))? {
        let Value::Array(rows) = rows else {
            return Err(io::Error::other("The move departure records aren’t a list"));
        };
        for row in rows {
            let fields = DEPARTURE.decode(row).map_err(io::Error::other)?.fields;
            moved.push(serde_json::from_value(fields.into())?);
        }
    }
    apply_owners(ownership, moved, active);
    Ok(())
}

fn apply_owners(
    ownership: &mut Ownership,
    departures: impl IntoIterator<Item = Departure>,
    mut active: Vec<Journal>,
) {
    let record = crate::lists::record;
    for departure in departures {
        if departure.queue.is_none()
            && let Some(key) = kuvo_wire::keys::decode_exact(&departure.key)
        {
            ownership
                .journal
                .entry(record(&departure.session))
                .or_insert(MoveLocation {
                    key,
                    departed_at: Some(departure.at),
                    retiring: false,
                });
        }
    }
    let mut switching = BTreeSet::new();
    // Keep the known ownership fences even if a different move was written by
    // a newer resident. Client reads and proof replies still check all versions.
    active.sort_by_key(|record| record.started);
    for movement in active.into_iter().filter(Journal::live) {
        let destination = if movement.stage.switched() && movement.role == Role::From {
            kuvo_wire::keys::decode_exact(&movement.peer)
        } else {
            None
        };
        let freezes = movement.freezes();
        for id in std::iter::once(movement.thing).chain(movement.sessions) {
            if freezes {
                ownership.frozen.insert(id.clone());
            }
            if let Some(destination) = destination
                && switching.insert(id.clone())
            {
                ownership.journal.insert(
                    record(&id),
                    MoveLocation {
                        key: destination,
                        departed_at: None,
                        retiring: movement.stage == Stage::Finishing,
                    },
                );
            }
        }
    }
}

use kuvo_store::files::read_json;

fn move_id(id: &str) -> Option<&str> {
    id.strip_prefix("mov_")
        .filter(|tail| !tail.is_empty() && tail.bytes().all(|byte| byte.is_ascii_alphanumeric()))
}

/// Backup needs the complete local ownership fences, including older departures
/// that no longer appear in the list shown to other computers.
#[derive(PartialEq, Eq)]
pub struct BackupFences {
    frozen: BTreeSet<String>,
    owners: std::collections::BTreeMap<String, String>,
}

impl BackupFences {
    pub fn read(run: &Path) -> Result<Self, kuvo_store::format::Error> {
        let mut frozen = BTreeSet::new();
        for movement in journals(run)?.into_iter().filter(Journal::live) {
            if movement.freezes() {
                frozen.insert(movement.thing);
                frozen.extend(movement.sessions);
            }
        }
        let mut owners = std::collections::BTreeMap::new();
        for record in departures(run)? {
            if record.queue.is_none() {
                owners.entry(record.session).or_insert(record.key);
            }
        }
        Ok(Self { frozen, owners })
    }

    pub fn permits(&self, id: &str, local: impl FnOnce(&str) -> bool) -> bool {
        !self.frozen.contains(id) && self.owners.get(id).is_none_or(|owner| local(owner))
    }

    pub fn owner(&self, id: &str) -> Option<&str> {
        self.owners.get(id).map(String::as_str)
    }

    pub fn ids(&self) -> impl Iterator<Item = &str> {
        self.frozen
            .iter()
            .chain(self.owners.keys())
            .map(String::as_str)
    }
}

// Unlike ownership listings, retention must refuse an unreadable record: files
// might belong to the conversation which that record would have protected.
fn retention_journals(run: &Path) -> io::Result<Vec<Journal>> {
    let entries = match std::fs::read_dir(run.join("moves")) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut records = Vec::new();
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let Some(id) = name.to_str().and_then(|name| name.strip_suffix(".json"))
            .filter(|id| move_id(id).is_some())
        else {
            continue;
        };
        let record = read_move_journal(&entry.path()).map_err(io::Error::other)?
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Missing move journal."))?;
        let record: Journal = serde_json::from_value(record.fields.into())?;
        if !record.id.is_empty() && record.id != id {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "Mismatched move journal."));
        }
        records.push(record);
    }
    Ok(records)
}

/// The conversations whose files a move from here still keeps: one under way, or one that arrived
/// lately enough that what it left here hasn't gone yet. An error if that can't all be read.
pub fn keeping(run: &Path) -> io::Result<BTreeSet<String>> {
    // The journals first: a move that ends meanwhile notes what it left before its journal goes.
    let mut sessions: BTreeSet<_> =
        retention_journals(run)?.into_iter().flat_map(|journal| journal.sessions).collect();
    if read_json(&run.join("moves/left.json"))?.is_some_and(|left: Value| !left.is_array()) {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "What moves left here can't be read."));
    }
    sessions.extend(left::read(run)?.into_iter().flat_map(|left| left.sessions));
    Ok(sessions)
}

fn retention_departures(run: &Path) -> io::Result<Vec<Departure>> {
    let Some(bytes) = files::read(&run.join("moves/moved.json"))? else {
        return Ok(Vec::new());
    };
    let entries: Vec<Value> = serde_json::from_slice(&bytes)?;
    entries.into_iter().map(|entry| {
        let decoded = DEPARTURE.decode(entry).map_err(io::Error::other)?;
        Ok(serde_json::from_value(decoded.fields.into())?)
    }).collect()
}

/// Active moves, recent departures, and recently dropped copies keep their
/// attachments on disk until retention can see the whole picture. Fail closed
/// if the move records cannot be read.
pub fn protects_attachments(run: &Path, session: &str, now: Millis) -> bool {
    let Ok(active) = retention_journals(run) else {
        return true;
    };
    if active.into_iter().filter(Journal::live).any(|movement| {
        (movement.reservation.is_some() || movement.step.as_deref() != Some("check"))
            && (movement.thing == session || movement.sessions.iter().any(|id| id == session))
    }) {
        return true;
    }
    let Ok(moved) = retention_departures(run) else {
        return true;
    };
    if moved.into_iter().any(|record| {
        record.queue.is_none()
            && record.session == session
            && now.saturating_sub(record.at) < ROUTING_FOR
    }) {
        return true;
    }
    match receipt::dropped_here(run, now) {
        Ok(dropped) => dropped.contains(session),
        Err(_) => true,
    }
}

// While a move worker starts, peers wait for its capabilities before deciding this computer is older.
pub(crate) const STARTING: &str = "moves.starting";
pub(crate) const AGENTS_STARTING: &str = "moves.agents.starting";
/// A computer that takes a conversation's side chats with it (`kuvo.sideOf`) as part of its move.
pub(crate) const SIDE_CHATS_MOVE: &str = "moves.side-chats";
/// Project sessions travel with their folder and can return to it.
pub const PROJECTS: &str = "moves.projects";
/// Both ends understand the agent's project choices and direct move receipt.
pub const TOOL_MOVES: &str = "moves.tools";
pub const NEXT_BYTES: usize = 512;
