//! Authenticated immediate peer calls, with no outbox, reply files, or reach changes.

use std::{
    collections::{BTreeMap, HashMap},
    future::Future,
    io,
    sync::Arc,
    time::Duration,
};

use kuvo_wire::{
    keys::{Address, Host, decode_exact, encode},
    mail::Envelope,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::{
    sync::{broadcast, oneshot},
    task::JoinSet,
    time::Instant,
};

use crate::{
    directory::ComputerKey,
    relay::{RelayEvent, RelayHandle},
    setup_lists::Reader,
};

pub const FEATURE: &str = "work-queue.forward.memory";
pub const PROJECT_REMOVAL_FEATURE: &str = "projects.remove.remote";
pub const SEARCH_FEATURE: &str = "search.setup";
/// Peer-only. A sandbox can leave settled search rows on one personal computer.
pub const SEARCH_COPY: &str = "search.sandbox-copy";
/// Peer-only and temporary: this computer serves the reads above, and holds them back only while
/// it starts. Without it, a computer that leaves them out is older.
pub const STARTING: &str = "conversations.starting";
const FENCE: &[u8] = b"kuvo-fence:";
const MAX_ACTIVE: usize = 16;
const MAX_RECENT: usize = 2_000;

#[derive(Clone)]
pub struct Handle {
    reader: Reader,
    rentals: Option<Arc<crate::ownership::Handle>>,
    relay: Option<RelayHandle>,
    setup: Arc<dyn Fn() -> Option<String> + Send + Sync>,
}

#[derive(Clone, Debug)]
pub struct Read {
    pub area: Option<String>,
    pub item: String,
    pub kind: Kind,
    pub body: Option<Map<String, Value>>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Kind {
    Record,
    File {
        name: String,
        /// Only part of it, by what the file is. (An earlier version sends all of what has the name.)
        piece: Option<Piece>,
    },
    /// Explicit project removal, never a queued operation.
    ProjectRemoval,
    /// OAuth browser return: never written to an outbox or replay ledger.
    MarketplaceSignIn,
    /// Something a person does on a page of Settings to another of their computers, never kept for
    /// later. `area` and `item` say what: to a coding agent's account there, or installing or
    /// updating its agent (`accounts`), or looking for updates there (`updates`).
    SettingsChange,
    /// Apply a revision-checked batch to the sender's rebuildable search index.
    SearchCopy,
    /// Exact turn end times from sessions on a sleeping computer. Never starts it.
    ReadTurns,
}

/// A part of an item's file: the file as the item's entry names it, and where the part begins.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct Piece {
    pub from: u64,
    pub size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    /// What it was called before two copies' meeting gave it another name, for one without a digest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub named: Option<String>,
}

impl Kind {
    /// It changes something: done at most once, and never after its asker stopped waiting.
    fn changes(&self) -> bool {
        matches!(self, Kind::ProjectRemoval | Kind::MarketplaceSignIn | Kind::SettingsChange | Kind::SearchCopy | Kind::ReadTurns)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Answer {
    pub status: u16,
    #[serde(default)]
    pub value: Value,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Standing {
    Ready,
    Away,
    Unavailable,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("The relay isn't connected.")]
    Offline,
    #[error(transparent)]
    Wake(#[from] crate::ownership::WakeFailed),
    #[error("That computer isn't one of yours.")]
    UnknownPeer,
    #[error("The accepted setup changed.")]
    SetupChanged,
    #[error("That isn't a valid read request.")]
    Invalid,
    #[error("The read exceeds the relay mail limit.")]
    TooLarge,
    #[error("The other computer didn't answer the read.")]
    Timeout,
    #[error("The other computer isn't reachable.")]
    Unreachable,
    #[error(transparent)]
    Storage(#[from] io::Error),
    #[error(transparent)]
    Relay(#[from] crate::relay::Error),
}

#[derive(Deserialize, Serialize)]
struct Act {
    id: String,
    at: i64,
    method: String,
    item: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    area: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    action: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    piece: Option<Piece>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    body: Option<Map<String, Value>>,
}

#[derive(Deserialize, Serialize)]
struct Acted {
    id: String,
    #[serde(flatten)]
    answer: Answer,
}

impl Handle {
    pub fn new(
        reader: Reader,
        relay: Option<RelayHandle>,
        setup: impl Fn() -> Option<String> + Send + Sync + 'static,
    ) -> Self {
        Self {
            reader,
            relay,
            setup: Arc::new(setup),
            rentals: None,
        }
    }

    pub fn with_rentals(mut self, owners: crate::ownership::Handle) -> Self {
        self.rentals = Some(Arc::new(owners));
        self
    }

    pub fn sleeping_rental(&self, peer: &ComputerKey) -> bool {
        self.rentals.as_ref().is_some_and(|owners| owners.sleeping_rental(peer))
    }

    pub fn awaiting_work(&self, peer: &ComputerKey) -> bool {
        self.rentals.as_ref().is_some_and(|owners| owners.awaiting_work(peer))
    }

    pub fn standing(&self, peer: ComputerKey, feature: &str) -> Standing {
        let view = self.reader.view();
        if view
            .roster
            .member(&peer)
            .is_none_or(|member| member.address.is_none())
        {
            return Standing::Away;
        }
        let key = encode(&peer);
        if !view.relay_connected || view.reach.away_since(&key).is_some() {
            let said = view.announced.get(&key);
            if view
                .reach
                .standing_of(
                    &key,
                    true,
                    said.and_then(|value| value.heard),
                    said.and_then(crate::directory::Announcement::release),
                    self.reader.now(),
                )
                .away()
            {
                return Standing::Away;
            }
            return Standing::Unavailable;
        }
        if view.advertises(&peer, feature) && view.advertises(&peer, FEATURE) {
            Standing::Ready
        } else {
            Standing::Unavailable
        }
    }

    /// The same durable destinations used by lists. Unrelated duplicate
    /// inventory rows are left for the search merge to settle.
    pub fn moved_sessions(&self, sessions: &[&str]) -> BTreeMap<String, ComputerKey> {
        let view = self.reader.view();
        let mut ownership = view.local.ownership.clone();
        crate::moves::locate(&self.reader.run, &mut ownership);
        let now = self.reader.now();
        sessions
            .iter()
            .filter_map(|&id| {
                let key = view.moved_with(id, now, &ownership)?;
                Some((id.to_owned(), decode_exact(&key)?))
            })
            .collect()
    }

    pub fn missed(&self, peer: ComputerKey) -> Standing {
        if self
            .reader
            .view()
            .reach
            .away_since(&encode(&peer))
            .is_some()
        {
            Standing::Away
        } else {
            Standing::Unavailable
        }
    }

    fn destination(&self, peer: ComputerKey, setup: &str) -> Result<Host, Error> {
        if (self.setup)().as_deref() != Some(setup) {
            return Err(Error::SetupChanged);
        }
        self.reader
            .view()
            .roster
            .member(&peer)
            .and_then(|member| member.host())
            .ok_or(Error::UnknownPeer)
    }

    pub async fn request(&self, peer: ComputerKey, read: Read) -> Result<Answer, Error> {
        let wait = read.wait();
        let relay = self.relay.as_ref().ok_or(Error::Offline)?;
        let setup = (self.setup)().ok_or(Error::SetupChanged)?;
        if let Some(owners) = &self.rentals {
            if let Some(feature) = read.work_feature() {
                owners.before_work(peer, &[feature]).await?;
            } else if owners.sleeping_rental(&peer) {
                return Err(Error::Unreachable);
            }
        }
        // Recheck membership and the setup after the wait. Start the ordinary call
        // timeout, request ID and replay window only once there's a destination.
        let mut events = relay.subscribe().ok_or(Error::Offline)?;
        let host = self.destination(peer, &setup)?;
        let mut random = [0; 16];
        getrandom::fill(&mut random).map_err(io::Error::other)?;
        let id = format!("wqa_{}", encode(&random));
        let at = self.reader.now();
        let removing = read.kind.changes();
        let act = Act::new(id.clone(), at, read);
        if !act.valid() {
            return Err(Error::Invalid);
        }
        let mails = crate::parts::memory_work_queue_mails(json!({"act": act}), at)
            .ok_or(Error::TooLarge)?;
        let answer = async {
            let (could_not_deliver, mut failed) = oneshot::channel();
            relay
                .sender
                .memory_mail(host, mails, Some(could_not_deliver))
                .await?;
            let mut watching_delivery = true;
            loop {
                let event = tokio::select! {
                    result = &mut failed, if watching_delivery => {
                        if result.is_ok() {
                            return Err(Error::Unreachable);
                        }
                        watching_delivery = false;
                        continue;
                    }
                    event = receive(&mut events) => match event {
                        Err(Error::Offline) if removing => return Err(Error::Timeout),
                        event => event?,
                    },
                };
                if let Some(answer) = self.check_reply(&event, peer, &id, &setup)? {
                    return Ok(answer);
                }
            }
        };
        tokio::time::timeout(wait, answer)
            .await
            .map_err(|_| Error::Timeout)?
    }

    fn check_reply(
        &self,
        event: &RelayEvent,
        peer: ComputerKey,
        id: &str,
        setup: &str,
    ) -> Result<Option<Answer>, Error> {
        let RelayEvent::Mail { key, envelope, .. } = event else {
            return Ok(None);
        };
        if *key != peer {
            return Ok(None);
        }
        let Some(acted) = packet::<Acted>(envelope, "acted") else {
            return Ok(None);
        };
        if acted.id != id || !(200..=599).contains(&acted.answer.status) {
            return Ok(None);
        }
        self.destination(peer, setup)?;
        Ok(Some(acted.answer))
    }

    /// Each service selects the operations it accepts. Only the explicitly
    /// admitted project removal, Marketplace sign-in, read marks, search copy and settings changes
    /// can reach a handler with a non-GET method.
    pub fn serve<F, Fut>(&self, handler: F) -> Option<tokio::task::JoinHandle<()>>
    where
        F: Fn(ComputerKey, Read) -> Fut + Send + 'static,
        Fut: Future<Output = Answer> + Send + 'static,
    {
        // (From the connection's start: a read asked before this is served is answered, not lost.)
        let events = self.relay.as_ref().and_then(RelayHandle::subscribe_from_start)?;
        let handle = self.clone();
        Some(tokio::spawn(async move {
            handle.serve_events(events, handler).await
        }))
    }

    async fn serve_events<F, Fut>(
        &self,
        mut events: broadcast::Receiver<Arc<RelayEvent>>,
        handler: F,
    ) where
        F: Fn(ComputerKey, Read) -> Fut + Send,
        Fut: Future<Output = Answer> + Send + 'static,
    {
        let mut active = JoinSet::new();
        let mut recent = HashMap::<(ComputerKey, String), Instant>::new();
        loop {
            let event = tokio::select! {
                result = active.join_next(), if !active.is_empty() => {
                    if let Some(Ok((key, false))) = result {
                        recent.insert(key, Instant::now() + Duration::from_secs(4));
                    }
                    continue;
                }
                event = receive(&mut events), if active.len() < MAX_ACTIVE => match event {
                    Ok(event) => event,
                    Err(_) => break,
                },
            };
            let RelayEvent::Mail { key, envelope, .. } = event.as_ref() else {
                continue;
            };
            let Some(act) = packet::<Act>(envelope, "act").filter(Act::valid) else {
                continue;
            };
            let Some(setup) = (self.setup)() else {
                continue;
            };
            if self.destination(*key, &setup).is_err() {
                continue;
            }
            let now = Instant::now();
            recent.retain(|_, deadline| *deadline > now);
            let key = (*key, act.id.clone());
            if recent.contains_key(&key) || recent.len() == MAX_RECENT {
                continue;
            }
            let at = self.reader.now();
            let sent = act.at;
            let read = act.into_read();
            let late = match read.kind {
                Kind::MarketplaceSignIn => "The sign-in request arrived too late. Try again.",
                Kind::SettingsChange | Kind::SearchCopy | Kind::ReadTurns => "The request arrived too late. Nothing was changed; try again.",
                _ => "The request arrived too late. The project wasn't removed; try again.",
            };
            let removing = read.kind.changes();
            // Status and connection polls only observe the attempt or local grant.
            // They must not consume the two-minute mutation replay ledger: the
            // client can poll them while another computer is going away.
            let mutating = removing && !read.is_marketplace_poll();
            let age = at.saturating_sub(sent).max(0) as u64;
            // A late mutation must not start a fresh timeout after its sender has
            // already stopped waiting. Read operations keep their historic window.
            let wait = if removing {
                read.wait().saturating_sub(Duration::from_millis(age))
            } else {
                read.wait()
            };
            let remember = if mutating {
                Duration::from_secs(120).max(wait)
            } else {
                wait + Duration::from_secs(4)
            };
            recent.insert(key.clone(), now + remember);
            let view = self.reader.view();
            let expired = removing && wait.is_zero();
            let clock = age > 600_000 || sent.saturating_sub(at) > 60_000;
            let future = (!clock && !expired).then(|| handler(key.0, read));
            let handle = self.clone();
            active.spawn(async move {
                let answer = match future {
                    Some(read) => match tokio::time::timeout(wait, read).await {
                        Ok(answer) => answer,
                        Err(_) => return (key, mutating),
                    },
                    None if expired => Answer {
                        status: 503,
                        value: json!({"message": late}),
                    },
                    None => Answer {
                        status: if removing { 400 } else { 409 },
                        value: json!({"message": format!(
                            "{}'s clock and {}'s are too far apart to take it: check both computers' time.",
                            view.roster.name, view.roster.member(&key.0).map_or("", |member| &member.name)
                        )}),
                    },
                };
                let _ = handle.send_reply(key.0, &setup, &key.1, answer, mutating).await;
                (key, mutating)
            });
        }
    }

    async fn send_reply(
        &self,
        peer: ComputerKey,
        setup: &str,
        id: &str,
        answer: Answer,
        changes: bool,
    ) -> Result<(), Error> {
        let relay = self.relay.as_ref().ok_or(Error::Offline)?;
        let host = self.destination(peer, setup)?;
        let view = self.reader.view();
        let answered = crate::Answered { status: answer.status, value: answer.value, changes, here: &view.roster.name };
        let mails = crate::parts::memory_answer_mails(answered, self.reader.now(), |status, value| {
            json!({"acted": Acted { id: id.to_owned(), answer: Answer { status, value } }})
        });
        relay.sender.memory_mail(host, mails, None).await?;
        Ok(())
    }
}

impl Read {
    fn work_feature(&self) -> Option<&'static str> {
        match self.kind {
            Kind::ProjectRemoval => Some(PROJECT_REMOVAL_FEATURE),
            Kind::SettingsChange => (self.area.as_deref() != Some("updates")).then_some(FEATURE),
            Kind::MarketplaceSignIn => (!self.is_marketplace_poll()).then_some("marketplace.remote-sign-in"),
            Kind::ReadTurns | Kind::SearchCopy | Kind::Record | Kind::File { .. } => None,
        }
    }

    fn is_marketplace_poll(&self) -> bool {
        self.kind == Kind::MarketplaceSignIn
            && (self.item.starts_with("app-connection/remote-status/")
                || self.item.starts_with("app-connection/remote-connection/"))
    }

    fn wait(&self) -> Duration {
        if self.kind == Kind::SettingsChange {
            // (An agent's installer downloads its program.)
            return Duration::from_secs(if self.item == "install" { 600 } else { 60 });
        }
        if self.kind == Kind::MarketplaceSignIn {
            return Duration::from_secs(if self.item.starts_with("app-connection/remote-start/") { 60 }
                else if self.item.starts_with("app-connection/remote-status/") || self.item.starts_with("app-connection/remote-connection/") { 5 }
                else { 20 });
        }
        Duration::from_secs(
            if matches!(self.kind, Kind::File { .. } | Kind::ProjectRemoval)
                || self.area.as_deref() == Some("backup")
            {
                60
            } else {
                20
            },
        )
    }
}

impl Act {
    fn new(id: String, at: i64, read: Read) -> Self {
        let (method, action, name, piece) = match read.kind {
            Kind::Record => ("GET", None, None, None),
            Kind::File { name, piece } => ("GET", Some("file".to_owned()), Some(name), piece),
            Kind::ProjectRemoval => ("DELETE", None, None, None),
            Kind::MarketplaceSignIn | Kind::SettingsChange | Kind::SearchCopy | Kind::ReadTurns => ("POST", None, None, None),
        };
        Self {
            id,
            at,
            method: method.to_owned(),
            item: read.item,
            area: read.area,
            action,
            name,
            piece,
            body: read.body,
        }
    }

    fn valid(&self) -> bool {
        let short = |text: &str| (1..=300).contains(&text.encode_utf16().count());
        let id = self.id.strip_prefix("wqa_").is_some_and(|id| {
            (16..=40).contains(&id.len())
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
        });
        id && short(&self.item)
            && match self.method.as_str() {
                "GET" => match self.action.as_deref() {
                    None => true,
                    Some("file") => self.name.as_deref().is_some_and(short),
                    _ => false,
                },
                "POST" => self.action.is_none() && self.name.is_none() && match self.area.as_deref() {
                    Some("marketplace") => marketplace_sign_in_item(&self.item),
                    Some("accounts") => matches!(self.item.as_str(), "install" | "rename" | "signOut" | "disconnect" | "remove" | "update"),
                    Some("updates") => self.item == "look",
                    Some("search") => self.item == "copy",
                    Some("sessions") => self.item == "read",
                    _ => false,
                },
                "DELETE" => {
                    self.area.as_deref() == Some("projects")
                        && self.item == "remove"
                        && self.action.is_none()
                        && self.name.is_none()
                }
                _ => false,
            }
    }

    fn into_read(self) -> Read {
        let kind = if self.method == "DELETE" {
            Kind::ProjectRemoval
        } else if self.method == "POST" && self.area.as_deref() == Some("sessions") {
            Kind::ReadTurns
        } else if self.method == "POST" && self.area.as_deref() == Some("search") {
            Kind::SearchCopy
        } else if self.method == "POST" && matches!(self.area.as_deref(), Some("accounts" | "updates")) {
            Kind::SettingsChange
        } else if self.method == "POST" {
            Kind::MarketplaceSignIn
        } else if self.action.as_deref() == Some("file") {
            Kind::File {
                name: self.name.unwrap_or_default(),
                piece: self.piece,
            }
        } else {
            Kind::Record
        };
        Read {
            area: self.area,
            item: self.item,
            kind,
            body: self.body,
        }
    }
}

/// The exact operations on an integration the immediate peer lane admits: its sign-in, and turning
/// it off and on for that computer.
pub fn marketplace_sign_in_item(item: &str) -> bool {
    item.strip_prefix("app-connection/").and_then(|s| s.split_once('/'))
        .is_some_and(|(action, id)| {
            matches!(action, "remote-start" | "remote-finish" | "remote-status" | "remote-cancel" | "remote-connection" | "remote-sign-out" | "remote-turn-off" | "remote-turn-on")
            && !id.is_empty() && id.len() <= 100
            && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        })
}

pub(crate) fn is_memory(envelope: &Envelope) -> bool {
    envelope
        .0
        .get("workQueue")
        .and_then(|queue| queue["memory"].as_bool())
        == Some(true)
}

fn packet<T: serde::de::DeserializeOwned>(envelope: &Envelope, name: &str) -> Option<T> {
    if !is_memory(envelope) {
        return None;
    }
    let value = envelope.0.get("workQueue")?.get(name)?;
    if value
        .get("formatVersion")
        .is_some_and(|version| !matches!(version.as_u64(), Some(0 | 1)))
    {
        return None;
    }
    serde_json::from_value(value.clone()).ok()
}

async fn receive(
    events: &mut broadcast::Receiver<Arc<RelayEvent>>,
) -> Result<Arc<RelayEvent>, Error> {
    loop {
        match events.recv().await {
            Ok(event) => return Ok(event),
            Err(broadcast::error::RecvError::Lagged(_)) => continue,
            Err(broadcast::error::RecvError::Closed) => return Err(Error::Offline),
        }
    }
}

type Failure = Option<oneshot::Sender<()>>;
type Delivery = (Address, Failure, bool);

/// Relay failures are ordered with its self-deliveries. The relay retains the
/// request's failure sender only between its echoes. Quiet reads do not change reach.
#[derive(Default)]
pub(crate) struct Fences {
    next: u64,
    pending: HashMap<u64, Option<Delivery>>,
    active: Option<Delivery>,
}

impl Fences {
    pub(crate) fn pair(&mut self, to: Address, fail: Failure, quiet: bool) -> (Vec<u8>, Vec<u8>) {
        (self.mark(Some((to, fail, quiet))), self.mark(None))
    }

    fn mark(&mut self, value: Option<Delivery>) -> Vec<u8> {
        self.next = self.next.wrapping_add(1);
        self.pending.insert(self.next, value);
        [FENCE, format!("{:016x}", self.next).as_bytes()].concat()
    }

    pub(crate) fn echo(&mut self, payload: &[u8]) {
        if let Some(mark) = payload
            .strip_prefix(FENCE)
            .and_then(|rest| std::str::from_utf8(rest).ok())
            .and_then(|text| u64::from_str_radix(text, 16).ok())
            && let Some(delivery) = self.pending.remove(&mark)
        {
            self.active = delivery;
        }
    }

    pub(crate) fn unreachable(&mut self, address: Address) -> bool {
        if let Some((to, failure, quiet)) = &mut self.active
            && *to == address
        {
            if let Some(failure) = failure.take() {
                let _ = failure.send(());
            }
            return *quiet;
        }
        false
    }
}

#[cfg(test)]
mod turn_tests {
    use super::*;

    #[test]
    fn a_read_receipt_only_needs_the_selected_turns_and_never_starts_a_guest() {
        let at = 1_800_000_000_000;
        let request = |turns| Read {
            kind: Kind::ReadTurns, area: Some("sessions".into()), item: "read".into(),
            body: json!({"turns":turns}).as_object().cloned(),
        };
        let bytes = |mail: Vec<kuvo_wire::mail::Envelope>, from, to| {
            let receiver = kuvo_wire::keys::Identity::from_bytes([to; 32], [0; 32]).public();
            assert_eq!(mail.len(), 1);
            mail[0].seal(&[from; 32], &receiver).unwrap().len() + 17
        };
        let mut selected = serde_json::Map::new();
        for i in 0..2000 {
            let key = format!("ses_{i:032x}");
            if i % 16 != 0 { continue; }
            selected.insert(key, json!(at));
            let id = format!("wqa_{}", kuvo_wire::keys::encode(&[1; 16]));
            let act = Act::new(id.clone(), at, request(selected.clone()));
            assert!(act.valid());
            let mail = crate::parts::memory_work_queue_mails(json!({"act":act}), at).unwrap();
            let read = act.into_read();
            assert!(read.kind.changes() && read.work_feature().is_none());
            assert_eq!(read.kind, Kind::ReadTurns);
            let receipt = crate::parts::memory_answer_mails(
                crate::Answered { status: 200, value: json!({}), changes: true, here: "Guest" }, at,
                |status, value| json!({"acted": Acted { id: id.clone(), answer: Answer { status, value } }}),
            );
            let cost = bytes(mail, 1, 2) + bytes(receipt, 2, 1);
            if selected.len() == 1 || selected.len() == 125 {
                eprintln!("{} of 2000 read, with receipt: {cost} bytes", selected.len());
            }
            assert!(cost < 800 + 56 * selected.len());
        }
    }
}
