//! Live, read-only conversation follows over authenticated peer mail. The owning computer serves
//! the allowlisted read; each subscription has a lease, so a vanished follower leaves no stream.
//! A follower listens to the relay only while someone follows; the owner answers only what it's
//! asked, and nothing runs when nobody follows.

use std::{
    collections::{HashMap, HashSet},
    io::{self, Write},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    time::Duration,
};

use base64::Engine as _;
use bytes::Bytes;
use flate2::{Compress, Compression, Decompress, FlushCompress, FlushDecompress, Status, write::ZlibEncoder};
use futures_util::StreamExt;
use http::{HeaderValue, Method, StatusCode, header::CONTENT_TYPE};
use http_body_util::BodyExt;
use kuvo_server::{
    Caller, DispatchRequest, Dispatcher, LocalOrigin, Refusal, Reply, Transport, WeakDispatcher,
};
use kuvo_wire::{keys::encode, mail::Envelope, page};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::{
    sync::{broadcast, mpsc},
    time::Instant,
};
use tokio_util::sync::CancellationToken;

use crate::{
    conversation,
    directory::{ComputerKey, Member},
    ownership::{self, PairingState},
    reach::Millis,
    relay::{RelayEvent, RelayHandle},
    setup_lists::{ReachAgain, Reader, View},
};

const LEASE: Duration = Duration::from_secs(35);
const RENEW: Duration = Duration::from_secs(10);
/// All that's followed on one computer is kept with one mail this often, answered with one, where
/// both know `TOGETHER_FEATURE`.
const TOGETHER: Duration = Duration::from_secs(30);
/// How long that answer may take before it's asked once more, and then before it's taken to be gone.
const ANSWER: Duration = Duration::from_secs(8);
/// What nobody kept for this long ends on its owner: over two of those mails lost.
const TOGETHER_LEASE: Duration = Duration::from_secs(75);
/// An agent's words go this often at most, everything else at once.
const WORDS: Duration = Duration::from_millis(500);
const MOST_WORDS: usize = 64 * 1024;
const MAX_STREAMS: usize = 128;
const CHUNK: usize = 32_000;
// Compress a bounded block of the unmodified response; older peers still get raw chunks.
const COMPRESSED_BLOCK: usize = 256 * 1024;
const MAX_BUFFER: usize = 4 * 1024 * 1024;
/// The newest pages kept to read only what changed next time. One whose conversation is followed is
/// kept until it isn't, whatever its size: let go of, it would come whole again at each step. Of the
/// others, this much in all, each this long after it was last read.
const PAGES_HELD: usize = 16 * 1024 * 1024;
const HELD_FOR: Duration = Duration::from_secs(120);
/// A newest page carried larger than this isn't kept.
const MOST_KEPT_PAGE: usize = 16 * 1024 * 1024;
pub const FEATURE: &str = "line.peer-conversation";
pub const TOGETHER_FEATURE: &str = "line.peer-conversation.together";
const SUGGESTIONS: &str = "sessions.suggestion";
const UNAVAILABLE: &str = "The conversation’s computer isn’t answering.";
const NO_COMPUTER: &str = "There’s no such computer in this setup.";
const ELSEWHERE: &str = "Open the conversation on its current computer.";
const GONE: &str = "That conversation isn’t there any more.";

/// What of a conversation can be followed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resource {
    Location,
    Session,
    Messages,
    Events,
    Queue,
    QueueEvents,
    Asks,
    AsksEvents,
    SuggestionEvents,
}

impl Resource {
    const ALL: [Resource; 9] = [
        Resource::Location,
        Resource::Session,
        Resource::Messages,
        Resource::Events,
        Resource::Queue,
        Resource::QueueEvents,
        Resource::Asks,
        Resource::AsksEvents,
        Resource::SuggestionEvents,
    ];

    fn path(self) -> &'static str {
        match self {
            Resource::Location => "location",
            Resource::Session => "session",
            Resource::Messages => "messages",
            Resource::Events => "events",
            Resource::Queue => "queue",
            Resource::QueueEvents => "queue/events",
            Resource::Asks => "asks",
            Resource::AsksEvents => "asks/events",
            Resource::SuggestionEvents => "suggestion/events",
        }
    }

    fn parse(path: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|resource| resource.path() == path)
    }
}

/// Who a read is for, as the owner checks it again.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum Client {
    Computer,
    Paired { key: String, pairing: String },
}

#[derive(Default, Deserialize, Serialize)]
struct Part {
    sequence: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<u16>,
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    body: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    end: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    failed: bool,
    #[serde(rename = "rawBytes", skip_serializing_if = "Option::is_none")]
    raw_bytes: Option<usize>,
    /// The body goes on the answer's one compressed stream, from its first part to its last.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    flowing: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    beat: bool,
}

fn mail(id: &str, contents: Value) -> Envelope {
    let mut follow = json!({"id": id});
    if let (Some(follow), Value::Object(contents)) = (follow.as_object_mut(), contents) {
        follow.extend(contents);
    }
    let at = kuvo_store::now_ms_u64();
    let mut fields = serde_json::Map::new();
    fields.insert("at".into(), at.into());
    fields.insert("sessionFollow".into(), follow);
    Envelope(fields)
}

/// Keeps every follow in `ids` on the computer that has them (`keep`), or answers how many parts of
/// each have gone, null for one that's over (`serves`).
fn mail_together(contents: Value) -> Envelope {
    let mut fields = serde_json::Map::new();
    fields.insert("at".into(), kuvo_store::now_ms_u64().into());
    fields.insert("sessionFollows".into(), contents);
    Envelope(fields)
}

fn together_of<'a>(event: &'a RelayEvent, what: &str) -> Option<(&'a ComputerKey, &'a Value)> {
    let RelayEvent::Mail { key, envelope, .. } = event else { return None };
    Some((key, envelope.0.get("sessionFollows")?.get(what)?))
}

fn follow_of(event: &RelayEvent) -> Option<(&ComputerKey, &serde_json::Map<String, Value>)> {
    let RelayEvent::Mail { key, envelope, .. } = event else {
        return None;
    };
    let follow = envelope.0.get("sessionFollow")?.as_object()?;
    let id = follow.get("id")?.as_str()?;
    valid_id(id).then_some((key, follow))
}

fn valid_id(id: &str) -> bool {
    id.len() == 36 && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
}

fn subscription_id() -> io::Result<String> {
    let mut random = [0u8; 16];
    getrandom::fill(&mut random).map_err(io::Error::other)?;
    random[6] = (random[6] & 0x0f) | 0x40;
    random[8] = (random[8] & 0x3f) | 0x80;
    let hex: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    ))
}

fn refused(status: StatusCode, message: &str) -> Reply {
    Refusal::new(status, message.to_owned()).reply()
}

pub(crate) fn local_caller() -> Caller {
    Caller::Local(Transport::Http {
        origin: LocalOrigin::App,
        internal: true,
    })
}

pub(crate) async fn read_here(dispatcher: &Dispatcher, path: String, cancel: CancellationToken) -> Reply {
    dispatcher
        .dispatch(
            DispatchRequest {
                method: Method::GET,
                path,
                headers: Default::default(),
                body: Bytes::new(),
                caller: local_caller(),
            },
            cancel,
        )
        .await
}

/// A conversation's read on the computer that owns it: from its own list for where it is, and
/// from its engine for its pages and events (those of this conversation only).
pub(crate) async fn own_conversation(
    reader: &Reader,
    dispatcher: &Dispatcher,
    session: &str,
    resource: Resource,
    query: &str,
    cancel: CancellationToken,
) -> Reply {
    if !conversation::valid_session(session) {
        return refused(StatusCode::NOT_FOUND, GONE);
    }
    let with_tools = query_value(query, "tools").as_deref() == Some("1");
    let mut place = match crate::routes::location(reader, session, with_tools, None).await {
        Ok(found) => match serde_json::to_value(&found) {
            Ok(value) if value.get("place").is_some() => value,
            Ok(_) => return refused(StatusCode::CONFLICT, ELSEWHERE),
            Err(error) => return refused(StatusCode::INTERNAL_SERVER_ERROR, &error.to_string()),
        },
        Err(refusal) => return refusal.reply(),
    };
    let read = |path: String| read_here(dispatcher, path, cancel.clone());
    match resource {
        Resource::Location => {
            // The list identifies the owner and runtime, but may still say
            // a turn runs just after that runtime sent execution.succeeded.
            // A remote open after the end must read the live state exactly
            // as an open on the owner does, not restore the list's old flag.
            let prefix = if place["place"] == "agents" { "kuvo/agents/" } else { "" };
            let active = crate::open::whole(read(format!("{prefix}api/session/active")).await).await;
            let active = active.ok();
            let Some(running) = active.as_ref().and_then(|active| crate::open::active_session(active, session)) else {
                return refused(StatusCode::SERVICE_UNAVAILABLE, "Couldn’t check whether this conversation is working. Try again.");
            };
            place["running"] = running.into();
            if let Some(turn) = active.as_ref().and_then(|active| crate::open::active_turn(active, session)) {
                place["turn"] = turn.into();
            }
            if let Some(activity) = active.as_ref().and_then(|active| crate::open::active_line(active, session)) {
                place["activity"] = activity.clone();
            }
            Reply::json(StatusCode::OK, place)
        },
        Resource::Queue | Resource::QueueEvents => {
            let mut path = format!("kuvo/sessions/{session}/{}", resource.path());
            if resource == Resource::Queue {
                path.push_str("?items=1");
            }
            if query_value(query, "stops").as_deref() == Some("1") {
                path.push_str(if resource == Resource::Queue { "&stops=1" } else { "?stops=1" });
            }
            read(path).await
        }
        Resource::Asks | Resource::AsksEvents | Resource::SuggestionEvents => {
            read(format!("kuvo/sessions/{session}/{}", resource.path())).await
        }
        Resource::Session | Resource::Messages | Resource::Events => {
            let prefix = if place["place"] == "agents" {
                "kuvo/agents/"
            } else {
                ""
            };
            match resource {
                Resource::Events => {
                    let mut route = format!("{prefix}api/event");
                    if query_value(query, "changes").as_deref() == Some("append") {
                        let scope = form_urlencoded::Serializer::new(String::new())
                            .append_pair("session", session).append_pair("changes", "append").finish();
                        route.push('?');
                        route.push_str(&scope);
                        if query_value(query, "outputs").as_deref() == Some("folded") {
                            route.push_str("&outputs=folded");
                        }
                    }
                    scoped_events(read(route).await, session)
                }
                Resource::Session => read(format!("{prefix}api/session/{session}")).await,
                _ => read(format!("{prefix}api/session/{session}/message?{query}")).await,
            }
        }
    }
}

pub(crate) fn query_value(query: &str, key: &str) -> Option<String> {
    form_urlencoded::parse(query.as_bytes())
        .find_map(|(name, value)| (name == key).then(|| value.into_owned()))
}

/// Only this conversation's events, whole, from the engine's stream of all of them, with the
/// feed's own words that it's followed and still there.
fn scoped_events(reply: Reply, session: &str) -> Reply {
    if reply.status != StatusCode::OK {
        return reply;
    }
    let session = session.to_owned();
    let headers = reply.headers;
    let body = reply.body.into_data_stream();
    let blocks = futures_util::stream::unfold(
        (body, Vec::<u8>::new(), false),
        move |(mut body, mut rest, done)| {
            let session = session.clone();
            async move {
                loop {
                    if let Some((block, after)) = next_block(&rest) {
                        let kept = event_for(&rest[..block], &session).then(|| {
                            let mut out = rest[..block].to_vec();
                            out.extend_from_slice(b"\n\n");
                            Bytes::from(out)
                        });
                        rest.drain(..after);
                        if let Some(kept) = kept {
                            return Some((Ok(kept), (body, rest, done)));
                        }
                        continue;
                    }
                    if done {
                        return None;
                    }
                    match body.next().await {
                        Some(Ok(chunk)) => rest.extend_from_slice(&chunk),
                        Some(Err(error)) => {
                            return Some((Err(io::Error::other(error)), (body, rest, true)));
                        }
                        None if rest.is_empty() => return None,
                        None => {
                            return Some((
                                Err(io::Error::other("Incomplete conversation event.")),
                                (body, Vec::new(), true),
                            ));
                        }
                    }
                    if rest.len() > MAX_BUFFER {
                        return Some((
                            Err(io::Error::other("The conversation event is too large.")),
                            (body, Vec::new(), true),
                        ));
                    }
                }
            }
        },
    );
    let mut scoped = Reply::stream(StatusCode::OK, "text/event-stream", blocks);
    scoped.headers = headers;
    scoped
}

/// Where the next whole event block ends, and where the one after it starts.
fn next_block(bytes: &[u8]) -> Option<(usize, usize)> {
    let lf = bytes
        .windows(2)
        .position(|pair| pair == b"\n\n")
        .map(|at| (at, at + 2));
    let crlf = bytes
        .windows(4)
        .position(|four| four == b"\r\n\r\n")
        .map(|at| (at, at + 4));
    match (lf, crlf) {
        (Some(a), Some(b)) => Some(if a.0 <= b.0 { a } else { b }),
        (found, None) | (None, found) => found,
    }
}

fn read_event(block: &[u8]) -> Option<Value> {
    let data = std::str::from_utf8(block).ok()?.lines().find_map(|line| line.strip_prefix("data:"))?;
    serde_json::from_str(data).ok()
}

/// What an event says it is.
fn event_kind(block: &[u8]) -> Option<String> {
    Some(read_event(block)?.get("type")?.as_str()?.to_owned())
}

fn event_for(block: &[u8], session: &str) -> bool {
    let text = String::from_utf8_lossy(block);
    let lines: Vec<&str> = text
        .split('\n')
        .map(|line| line.trim_end_matches('\r'))
        .collect();
    let body = lines
        .iter()
        .filter_map(|line| line.strip_prefix("data:"))
        .map(str::trim_start)
        .collect::<Vec<_>>()
        .join("\n");
    if body.is_empty() {
        return lines.iter().all(|line| line.starts_with(':'));
    }
    let Ok(event) = serde_json::from_str::<Value>(&body) else {
        return false;
    };
    // The feed's own words, as a follower here hears them: that it's followed (said once it
    // is: from then on nothing of this conversation is missed), and that it's still there while
    // the conversation is quiet (or its follower's line, hearing nothing, opens it again).
    if matches!(event["type"].as_str(), Some("server.connected" | "server.heartbeat")) {
        return true;
    }
    let data = event
        .get("data")
        .filter(|data| data.is_object())
        .or_else(|| event.get("properties").filter(|data| data.is_object()));
    let Some(data) = data else {
        return false;
    };
    data.get("sessionID")
        .or_else(|| data.get("info").and_then(|info| info.get("id")))
        .and_then(Value::as_str)
        == Some(session)
}

/// Following another computer's conversations from here.
#[derive(Clone)]
pub struct Follows {
    reader: Reader,
    relay: Option<RelayHandle>,
    reach_again: ReachAgain,
    open: Arc<AtomicUsize>,
    pages: Arc<Mutex<Vec<HeldPage>>>,
    followed: Followed,
    kept: KeptTogether,
    given: Arc<Mutex<page::Given>>,
    rentals: Option<ownership::Handle>,
}

/// What's followed on each computer and kept with one mail, by its ID: cancelled when that computer
/// stops answering.
type KeptTogether = Arc<Mutex<HashMap<ComputerKey, HashMap<String, CancellationToken>>>>;

/// One of them, for as long as this is kept.
struct Kept {
    peer: ComputerKey,
    id: String,
    over: CancellationToken,
    kept: KeptTogether,
}

impl Kept {
    /// (Made once its `open` has gone, so that no mail keeps it before that.)
    fn new(follows: &Follows, relay: &RelayHandle, host: &kuvo_wire::keys::Host, peer: ComputerKey, id: &str) -> Self {
        let over = CancellationToken::new();
        if let Ok(mut kept) = follows.kept.lock() {
            let keeps = kept.contains_key(&peer);
            kept.entry(peer).or_default().insert(id.to_owned(), over.clone());
            if !keeps {
                tokio::spawn(keep_together(follows.kept.clone(), follows.reader.clone(), relay.clone(), host.clone(), peer));
            }
        }
        Self { peer, id: id.to_owned(), over, kept: follows.kept.clone() }
    }
}

impl Drop for Kept {
    fn drop(&mut self) {
        if let Ok(mut kept) = self.kept.lock() && let Some(ids) = kept.get_mut(&self.peer) {
            ids.remove(&self.id);
        }
    }
}

/// Keeps all that's followed on `peer` until nothing is, or it stops answering.
async fn keep_together(kept: KeptTogether, reader: Reader, relay: RelayHandle, host: kuvo_wire::keys::Host, peer: ComputerKey) {
    loop {
        tokio::time::sleep(TOGETHER).await;
        let ids: Vec<String> = {
            let Ok(mut kept) = kept.lock() else { return };
            match kept.get(&peer) {
                Some(ids) if !ids.is_empty() => ids.keys().cloned().collect(),
                _ => {
                    kept.remove(&peer);
                    return;
                }
            }
        };
        let mut answered = false;
        for _ in 0..2 {
            let view = reader.view();
            let Some(mut events) = relay.subscribe().filter(|_| view.relay_connected && view.roster.member(&peer).is_some()) else { break };
            if relay.sender.mail(host.clone(), mail_together(json!({"keep": ids}))).await.is_err() {
                break;
            }
            answered = tokio::time::timeout(ANSWER, async {
                loop {
                    match events.recv().await {
                        Ok(event) if together_of(&event, "serves").is_some_and(|(key, _)| *key == peer) => return true,
                        Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                        Err(broadcast::error::RecvError::Closed) => return false,
                    }
                }
            }).await.unwrap_or(false);
            if answered {
                break;
            }
        }
        if !answered {
            if let Some(ids) = kept.lock().ok().and_then(|mut kept| kept.remove(&peer)) {
                ids.values().for_each(CancellationToken::cancel);
            }
            return;
        }
    }
}

/// A conversation on another computer.
type Of = (ComputerKey, String);
/// Those whose events are followed from here now, and by how many.
type Followed = Arc<Mutex<HashMap<Of, Readers>>>;

#[derive(Default)]
struct Readers {
    count: usize,
    finished: Option<page::Words>,
}

/// One that's followed, for as long as this is kept.
struct Following {
    of: Of,
    followed: Followed,
}

impl Following {
    fn new(of: Of, followed: &Followed) -> Self {
        if let Ok(mut followed) = followed.lock() {
            followed.entry(of.clone()).or_default().count += 1;
        }
        Self { of, followed: followed.clone() }
    }
}

impl Drop for Following {
    fn drop(&mut self) {
        let Ok(mut followed) = self.followed.lock() else { return };
        if let Some(by) = followed.get_mut(&self.of) {
            by.count -= 1;
            if by.count == 0 {
                followed.remove(&self.of);
            }
        }
    }
}

/// The newest page last read of a conversation on another computer, as its owner named it.
struct HeldPage {
    of: Of,
    query: String,
    page: Arc<page::Page>,
    read: Instant,
}

/// Which of `pages`, the last read last, stay whatever their size and age: the last read of each
/// conversation that's followed.
fn staying(pages: &[HeldPage], followed: &Followed) -> Vec<bool> {
    let Ok(followed) = followed.lock() else { return vec![false; pages.len()] };
    let mut seen = HashSet::new();
    let mut staying: Vec<bool> = pages.iter().rev().map(|held| followed.contains_key(&held.of) && seen.insert(&held.of)).collect();
    staying.reverse();
    staying
}

impl Follows {
    pub fn reach_again(&self) -> &ReachAgain {
        &self.reach_again
    }

    pub fn new(reader: Reader, relay: Option<RelayHandle>, reach_again: ReachAgain) -> Self {
        Self {
            reader,
            relay,
            reach_again,
            open: Arc::default(),
            pages: Arc::default(),
            followed: Arc::default(),
            kept: Arc::default(),
            given: Arc::default(),
            rentals: None,
        }
    }

    pub fn with_rentals(mut self, rentals: ownership::Handle) -> Self { self.rentals = Some(rentals); self }
    pub fn wake_status(&self, peer: ComputerKey) -> Option<ownership::WakeStatus> { self.rentals.as_ref()?.wake_status(peer) }
    pub async fn request_wake(&self, peer: ComputerKey, retry: bool) -> bool {
        match &self.rentals { Some(rentals) => rentals.wake_rental(peer, retry).await, None => false }
    }

    pub(crate) async fn prepare_work(&self, peer: ComputerKey) -> Result<bool, ownership::WakeFailed> {
        let Some(owners) = &self.rentals else { return Ok(false) };
        if !owners.active_rental(&peer) { return Ok(false); }
        owners.before_work(peer, &[]).await?;
        Ok(true)
    }

    /// The pages this box's own clients were given.
    pub(crate) fn given(&self) -> &Mutex<page::Given> {
        &self.given
    }

    /// The page last read so, or a longer or shorter one of the same conversation.
    fn held(&self, peer: ComputerKey, session: &str, query: &str) -> Option<Arc<page::Page>> {
        let pages = self.pages.lock().ok()?;
        let mut same = pages.iter().rev().filter(|held| held.of.0 == peer && held.of.1 == session);
        same.clone().find(|held| held.query == query).or_else(|| same.next()).map(|held| held.page.clone())
    }

    fn let_go(&self, peer: ComputerKey, session: &str) {
        if let Ok(mut pages) = self.pages.lock() {
            pages.retain(|held| held.of.0 != peer || held.of.1 != session);
        }
    }

    /// Keeps `page` to go on from. When it was read, unless it's the one last read of the
    /// conversation: then its last copy is already kept too.
    fn hold(&self, peer: ComputerKey, session: &str, query: &str, page: page::Page) -> Option<Millis> {
        let now = self.reader.now();
        let Ok(mut pages) = self.pages.lock() else { return Some(now) };
        let watched = !pages.is_empty();
        let of = (peer, session.to_owned());
        let last = pages.iter().rev().find(|held| held.of == of);
        let new = last.is_none_or(|last| last.page.name != page.name || last.query != query).then_some(now);
        pages.retain(|held| held.of != of || held.query != query);
        pages.push(HeldPage { of, query: query.to_owned(), page: Arc::new(page), read: Instant::now() });
        let stays = staying(&pages, &self.followed);
        let mut size = pages.iter().zip(&stays).filter(|(_, stays)| !**stays).map(|(held, _)| held.page.rows.len()).sum::<usize>();
        // (The oldest first.)
        let mut stays = stays.into_iter();
        pages.retain(|held| {
            if stays.next() == Some(true) || size <= PAGES_HELD {
                return true;
            }
            size -= held.page.rows.len();
            false
        });
        if watched || pages.is_empty() {
            return new;
        }
        drop(pages);
        // Let go of once nobody reads them: one task, while there are any.
        let (pages, followed) = (Arc::downgrade(&self.pages), self.followed.clone());
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(HELD_FOR / 2).await;
                let Some(pages) = pages.upgrade() else { return };
                let Ok(mut pages) = pages.lock() else { return };
                let mut stays = staying(&pages, &followed).into_iter();
                pages.retain(|held| stays.next() == Some(true) || held.read.elapsed() < HELD_FOR);
                if pages.is_empty() {
                    return;
                }
            }
        });
        new
    }

    /// The newest page whole, from what its owner sent of it and `had`, the one it was asked to
    /// go on from. Kept, for the next read and for while its computer is away.
    async fn newest(&self, peer: ComputerKey, session: &str, query: &str, answer: Reply, had: Option<Arc<page::Page>>, words: &page::Words) -> Result<Reply, page::Missing> {
        if answer.status != StatusCode::OK {
            if answer.status == StatusCode::NOT_FOUND {
                self.let_go(peer, session);
            }
            return Ok(answer);
        }
        let mut answer = match crate::open::whole(answer).await {
            Ok(answer) => answer,
            Err(refused) => return Ok(refused),
        };
        let page = page::whole_with(&mut answer, had.as_deref(), words).inspect_err(|_| self.let_go(peer, session))?;
        let new = match page {
            Some(page) => self.hold(peer, session, query, page),
            None => Some(self.reader.now()),
        };
        let body = Bytes::from(answer.to_string());
        if let Some(at) = new && body.len() <= MOST_KEPT_PAGE && let Some(Value::Array(data)) = answer.get_mut("data").map(Value::take) {
            let (run, of) = (self.reader.run.clone(), session.to_owned());
            // Kept before it's answered, so the next read finds it.
            let kept = tokio::task::spawn_blocking(move || {
                conversation::keep(&run, &peer, &of, conversation::Page { at, data })
            })
            .await;
            if !matches!(kept, Ok(Ok(()))) {
                self.let_go(peer, session);
            }
        }
        Ok(Reply::bytes(StatusCode::OK, "application/json", body))
    }

    /// The read `resource` of `session` on `computer` (`here`, or this computer's own key, is a
    /// read here).
    pub async fn read(
        &self,
        dispatcher: Dispatcher,
        caller: &Caller,
        computer: &str,
        session: &str,
        resource: Resource,
        query: &str,
    ) -> Reply {
        self.read_from(dispatcher, caller, computer, session, resource, query, true).await
    }

    /// (`go_on`: from the page held, where one is.)
    #[allow(clippy::too_many_arguments)]
    async fn read_from(
        &self,
        dispatcher: Dispatcher,
        caller: &Caller,
        computer: &str,
        session: &str,
        resource: Resource,
        query: &str,
        go_on: bool,
    ) -> Reply {
        let view = self.reader.view();
        let own = view.roster.here.map(|key| encode(&key));
        if computer == "here" || own.as_deref() == Some(computer) {
            return own_conversation(
                &self.reader,
                &dispatcher,
                session,
                resource,
                query,
                CancellationToken::new(),
            )
            .await;
        }
        let client = match caller {
            Caller::Paired { pairing, .. } if pairing.is_current() => Client::Paired {
                key: encode(&pairing.key),
                pairing: pairing.id.clone(),
            },
            Caller::Local(Transport::Http {
                origin: LocalOrigin::App | LocalOrigin::Mac,
                ..
            }) => Client::Computer,
            _ => {
                return refused(
                    StatusCode::FORBIDDEN,
                    "Open the conversation from Kuvo.",
                );
            }
        };
        let Some(peer) = view
            .roster
            .members
            .iter()
            .find(|peer| encode(&peer.key) == computer)
            .filter(|_| conversation::valid_session(session))
            .cloned()
        else {
            return refused(StatusCode::NOT_FOUND, NO_COMPUTER);
        };
        // (An extra beside the conversation: it never wakes a computer or keeps one awake.)
        let suggests = resource == Resource::SuggestionEvents;
        if suggests && view.announced.get(computer).is_some_and(|said| said.features.is_some() && !said.features_cut && !said.supports(SUGGESTIONS)) {
            return refused(StatusCode::NOT_FOUND, "That computer doesn’t suggest prompts yet.");
        }
        // Stream restoration, a location lookup and a cached page are all passive.
        // Only the person opening a missing page requests work through Connect.
        let newest = resource == Resource::Messages && query_value(query, "cursor").is_none();
        if self.rentals.as_ref().is_some_and(|owners| owners.sleeping_rental(&peer.key)) {
            return if newest {
                self.last_copy(&view, &peer, session).await
            } else {
                refused(StatusCode::SERVICE_UNAVAILABLE, &format!("{} is on standby.", peer.name))
            };
        }
        if view
            .announced
            .get(computer)
            .is_none_or(|said| !said.supports(FEATURE))
        {
            return refused(
                StatusCode::SERVICE_UNAVAILABLE,
                &format!("{} needs a newer version of Kuvo to follow it from here. It updates by itself: try again once it has.", peer.name),
            );
        }
        // The newest page is kept as it's carried, and answered from there while its computer
        // is away (asked again meanwhile, so the next read finds it as soon as it answers).
        let welcomed = view.relay_connected && self.relay.is_some();
        if newest && (!welcomed || view.reach.away_since(computer).is_some()) {
            let trying = view.reaching.get(&peer.key).is_some_and(|at| {
                (0..crate::manage::TRY_FOR).contains(&self.reader.now().saturating_sub(*at))
            });
            if welcomed && !trying {
                self.reach_again.ask(peer.key);
            }
            return self.last_copy(&view, &peer, session).await;
        }
        let (Some(relay), Some(host)) = (self.relay.as_ref(), peer.host()) else {
            return refused(StatusCode::SERVICE_UNAVAILABLE, UNAVAILABLE);
        };
        if !welcomed || self.open.load(Ordering::SeqCst) >= MAX_STREAMS {
            return refused(StatusCode::SERVICE_UNAVAILABLE, UNAVAILABLE);
        }
        let Some(events) = relay.subscribe() else {
            return refused(StatusCode::SERVICE_UNAVAILABLE, UNAVAILABLE);
        };
        let Ok(id) = subscription_id() else {
            return refused(StatusCode::SERVICE_UNAVAILABLE, UNAVAILABLE);
        };
        // COMPAT(2027-06-25): 0.8.0-beta.103 and earlier keep each conversation by itself.
        // Goes when all supported peers and rollback releases name it.
        let together = view.announced.get(computer).is_some_and(|said| said.supports(TOGETHER_FEATURE));
        let mut opened = Opened {
            follows: self.clone(),
            relay: relay.clone(),
            host,
            peer: peer.clone(),
            id,
            kept: None,
            events: resource == Resource::Events,
            following: (resource == Resource::Events).then(|| Following::new((peer.key, session.to_owned()), &self.followed)),
        };
        self.open.fetch_add(1, Ordering::SeqCst);
        let resource_path = format!(
            "kuvo/session-read/{session}/{}{}",
            resource.path(),
            if query.is_empty() {
                String::new()
            } else {
                format!("?{query}")
            }
        );
        let had = (newest && go_on).then(|| self.held(peer.key, session, query)).flatten();
        // This hop has its own page and its own copy of the words. Rebuild
        // the complete page here too, so it is still available offline.
        let words = if newest && go_on {
            self.followed.lock().ok().and_then(|mut follows| {
                follows.get_mut(&(peer.key, session.into()))?.finished.take()
            }).unwrap_or_default()
        } else { page::Words::default() };
        let mut open =
            json!({"open": {"resource": resource_path, "client": client, "compressed": true, "flowing": true}});
        if together {
            open["open"]["together"] = true.into();
        }
        if newest {
            open["open"]["since"] = had.as_ref().map_or("", |had| &had.name).into();
            if let Some(hint) = words.hint() { open["open"]["heard"] = hint.into(); }
        }
        let sent = relay
            .sender
            .mail(opened.host.clone(), mail(&opened.id, open))
            .await;
        if together && sent.is_ok() {
            opened.kept = Some(Kept::new(self, relay, &opened.host, peer.key, &opened.id));
        }
        let unanswered = if sent.is_ok() {
            match opened.head(events, newest).await {
                Ok(answer) => {
                    if !newest {
                        return answer;
                    }
                    return match self.newest(peer.key, session, query, answer, had, &words).await {
                        Ok(page) => page,
                        // What changed doesn't go with the page held: the page whole, once.
                        Err(page::Missing) if go_on =>
                            Box::pin(self.read_from(dispatcher, caller, computer, session, resource, query, false)).await,
                        Err(page::Missing) => refused(StatusCode::SERVICE_UNAVAILABLE, UNAVAILABLE),
                    };
                },
                Err(unanswered) => *unanswered,
            }
        } else {
            opened
        };
        unanswered.stop().await;
        if newest {
            self.last_copy(&self.reader.view(), &peer, session).await
        } else {
            if let Some(status) = self.wake_status(peer.key) {
                let said = status.said(&peer.name);
                let mut refusal = json!({"message":said["message"],"wake":said["state"]});
                if let Some(retry) = said.get("retry") { refusal["retry"] = retry.clone(); }
                Reply::json(StatusCode::SERVICE_UNAVAILABLE, refusal)
            } else { refused(StatusCode::SERVICE_UNAVAILABLE, UNAVAILABLE) }
        }
    }

    /// The newest page kept of `session`, said as its computer's last copy while it's away.
    async fn last_copy(&self, view: &View, peer: &Member, session: &str) -> Reply {
        let run = self.reader.run.clone();
        let (key, id) = (peer.key, session.to_owned());
        let kept = tokio::task::spawn_blocking(move || conversation::load(&run, &key, &id))
            .await
            .ok()
            .flatten();
        let standing = view.standing(peer.key, self.reader.now());
        let seen = standing
            .away()
            .then(|| {
                standing
                    .last_seen()
                    .unwrap_or_default()
                    .max(kept.as_ref().map_or(0, |page| page.at))
            })
            .filter(|seen| *seen != 0);
        let mut away = json!({"computer": peer.computer()});
        // A rented computer stopped while idle is on standby, not away: it wakes when it's used.
        if self.rentals.as_ref().is_some_and(|rentals| rentals.sleeping_rental(&peer.key)) {
            away["standby"] = true.into();
            if kept.is_none() { away["missing"] = true.into(); }
        }
        let wake = self.wake_status(peer.key).map(|status| {
            let said = status.said(&peer.name);
            away["wake"] = said["state"].clone();
            away["message"] = said["message"].clone();
            said
        });
        if let Some(seen) = seen {
            away["lastSeen"] = seen.into();
        }
        if standing.updating() == Some(true) {
            away["updating"] = true.into();
            if let Some(back) = view.back_at(peer.key) {
                away["backAt"] = back.into();
            }
        }
        let mut data = kept.map_or_else(Vec::new, |page| page.data);
        // A saved copy cannot restore files or resend on behalf of its owner.
        for row in &mut data {
            if row["type"] == "user" {
                row["canEdit"] = false.into();
            }
        }
        let mut answer = json!({"data": data, "away": away});
        if let Some(wake) = wake { answer["wake"] = wake; }
        Reply::json(StatusCode::OK, answer)
    }
}

/// One follow under way: its subscription on the owner, while it lasts.
struct Opened {
    follows: Follows,
    relay: RelayHandle,
    host: kuvo_wire::keys::Host,
    peer: Member,
    id: String,
    /// Kept with the others there, rather than on its own.
    kept: Option<Kept>,
    events: bool,
    /// While its events are followed, its page is kept.
    following: Option<Following>,
}

const STILL_THERE: &[u8] = b"data: {\"type\":\"server.heartbeat\",\"data\":{}}\n\n";

impl Drop for Opened {
    fn drop(&mut self) {
        self.follows.open.fetch_sub(1, Ordering::SeqCst);
    }
}

enum Heard {
    Part(Part),
    /// It's still there, and all it sent came.
    Kept,
    Over,
    Nothing,
}

impl Opened {
    fn still_allowed(&self) -> bool {
        let view = self.follows.reader.view();
        view.relay_connected && view.roster.member(&self.peer.key).is_some()
    }

    async fn stop(self) {
        let _ = self
            .relay
            .sender
            .mail(self.host.clone(), mail(&self.id, json!({"stop": true})))
            .await;
    }

    /// What came next from the owner for this follow, of which `had` parts came, keeping it while
    /// it waits.
    async fn hear(
        &self,
        had: u64,
        events: &mut broadcast::Receiver<Arc<RelayEvent>>,
        heard: &mut Instant,
        renew: &mut tokio::time::Interval,
    ) -> Heard {
        loop {
            tokio::select! {
                () = async { self.kept.as_ref().expect("kept together").over.cancelled().await }, if self.kept.is_some() => return Heard::Over,
                _ = renew.tick() => {
                    // (Kept together, it's quiet for as long as it's kept, once it answered.)
                    if !self.still_allowed() || heard.elapsed() >= LEASE && (self.kept.is_none() || had == 0) {
                        return Heard::Over;
                    }
                    if self.kept.is_some() {
                        continue;
                    }
                    if self.relay.sender.mail(self.host.clone(), mail(&self.id, json!({"keep": true}))).await.is_err() {
                        return Heard::Over;
                    }
                }
                event = events.recv() => match event {
                    Ok(event) => {
                        match event.as_ref() {
                            RelayEvent::Unreachable { address, .. } | RelayEvent::Gone { address, .. }
                                if *address == self.host.address => return Heard::Over,
                            RelayEvent::Disconnected(_) => return Heard::Over,
                            _ => {}
                        }
                        if let Some((key, serves)) = together_of(&event, "serves") {
                            match serves.get(&self.id).filter(|_| *key == self.peer.key) {
                                None => continue,
                                Some(sent) if sent.as_u64().is_some_and(|sent| sent <= had) => return Heard::Kept,
                                // Over there, or a part of it never came.
                                Some(_) => return Heard::Over,
                            }
                        }
                        let Some((key, follow)) = follow_of(&event) else { continue };
                        if *key != self.peer.key || follow.get("id").and_then(Value::as_str) != Some(&self.id) {
                            continue;
                        }
                        let Some(part) = follow.get("part") else { continue };
                        let Ok(part) = serde_json::from_value::<Part>(part.clone()) else { return Heard::Over };
                        *heard = Instant::now();
                        return Heard::Part(part);
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => return Heard::Over,
                    Err(broadcast::error::RecvError::Closed) => return Heard::Nothing,
                },
            }
        }
    }

    /// The answer's head once it comes, its body following as it's carried; none when no answer
    /// came (or, for the newest page, the owner's engine isn't answering yet).
    async fn head(
        self,
        mut events: broadcast::Receiver<Arc<RelayEvent>>,
        newest: bool,
    ) -> Result<Reply, Box<Self>> {
        let mut heard = Instant::now();
        let mut renew = tokio::time::interval_at(Instant::now() + RENEW, RENEW);
        let mut sequence = 0;
        let (status, kind, first) = loop {
            let part = match self.hear(sequence, &mut events, &mut heard, &mut renew).await {
                Heard::Part(part) => part,
                Heard::Kept => continue,
                Heard::Over | Heard::Nothing => return Err(Box::new(self)),
            };
            if part.sequence != sequence {
                return Err(Box::new(self));
            }
            sequence += 1;
            if part.failed {
                return Err(Box::new(self));
            }
            if part.beat {
                continue;
            }
            let (Some(status), Some(kind)) = (part.status, part.kind.clone()) else {
                return Err(Box::new(self));
            };
            if newest && status >= 500 {
                return Err(Box::new(self));
            }
            break (status, kind, part);
        };
        let (tx, rx) = mpsc::channel::<io::Result<Bytes>>(64);
        let queued = Arc::new(AtomicUsize::new(0));
        tokio::spawn(self.carry(events, heard, renew, first, tx, queued.clone()));
        let body = futures_util::stream::unfold((rx, queued), |(mut rx, queued)| async move {
            let piece = rx.recv().await?;
            if let Ok(bytes) = &piece {
                queued.fetch_sub(bytes.len(), Ordering::SeqCst);
            }
            Some((piece, (rx, queued)))
        });
        let mut reply = Reply::stream(
            StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY),
            "application/json",
            body,
        );
        if let Ok(kind) = HeaderValue::from_str(&kind) {
            reply.headers.insert(CONTENT_TYPE, kind);
        }
        Ok(reply)
    }

    async fn carry(
        self,
        mut events: broadcast::Receiver<Arc<RelayEvent>>,
        mut heard: Instant,
        mut renew: tokio::time::Interval,
        first: Part,
        tx: mpsc::Sender<io::Result<Bytes>>,
        queued: Arc<AtomicUsize>,
    ) {
        let mut sequence = first.sequence;
        let mut first = Some(first);
        let mut whole = false;
        let mut flow = Decompress::new(true);
        let mut turn = page::Turn::default();
        let mut pending = Vec::new();
        loop {
            let part = match first.take() {
                Some(part) => Heard::Part(part),
                None => tokio::select! {
                    () = tx.closed() => break,
                    heard = self.hear(sequence, &mut events, &mut heard, &mut renew) => heard,
                },
            };
            let part = match part {
                Heard::Part(part) => part,
                // (Its feed's own word for that isn't sent along.)
                Heard::Kept => {
                    if self.events {
                        queued.fetch_add(STILL_THERE.len(), Ordering::SeqCst);
                        if tx.send(Ok(Bytes::from_static(STILL_THERE))).await.is_err() {
                            break;
                        }
                    }
                    continue;
                }
                Heard::Over | Heard::Nothing => break,
            };
            if part.sequence != sequence
                || part.failed
                || (part.raw_bytes.is_some() && part.body.is_none())
            {
                break;
            }
            sequence += 1;
            if let Some(body) = part.body.as_deref() {
                let body = if part.flowing { flowed(&mut flow, body) } else { decode_body(body, part.raw_bytes) };
                let Ok(body) = body else {
                    break;
                };
                if queued.fetch_add(body.len(), Ordering::SeqCst) + body.len() > MAX_BUFFER {
                    break;
                }
                if let Some(follow) = &self.following {
                    // Compression can split one event across several frames
                    // or combine several deltas in one.
                    pending.extend_from_slice(&body);
                    let mut at = 0;
                    while let Some((end, next)) = next_block(&pending[at..]) {
                        if let Some(event) = read_event(&pending[at..at + end])
                            && event["data"]["sessionID"] == follow.of.1
                            && let Some(words) = turn.event(&event)
                            && let Ok(mut map) = follow.followed.lock()
                            && let Some(readers) = map.get_mut(&follow.of)
                        {
                            readers.finished = Some(words);
                        }
                        at += next;
                    }
                    pending.drain(..at);
                    if pending.len() > MAX_BUFFER { pending.clear(); }
                }
                if tx.send(Ok(Bytes::from(body))).await.is_err() {
                    break;
                }
            }
            if part.end {
                whole = true;
                break;
            }
        }
        if !whole {
            // Dropping the channel alone would turn the prefix into a successful HTTP body.
            // There is no replay of a follow's parts, so its client must open a fresh read.
            let _ = tx.send(Err(io::Error::other(UNAVAILABLE))).await;
        }
        drop(tx);
        self.stop().await;
    }
}

/// The owner's side: what others follow of this computer's conversations, each while it's kept.
pub fn serve(
    reader: Reader,
    relay: RelayHandle,
    dispatcher: WeakDispatcher,
    owners: ownership::Handle,
) -> Option<tokio::task::JoinHandle<()>> {
    let mut events = relay.subscribe()?;
    Some(tokio::spawn(async move {
        let serving: Arc<Mutex<HashMap<(ComputerKey, String), Serving>>> = Arc::default();
        let given: Arc<Mutex<page::Given>> = Arc::default();
        loop {
            let event = match events.recv().await {
                Ok(event) => event,
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => return,
            };
            if let Some((key, ids)) = together_of(&event, "keep") {
                let Some(host) = reader.view().roster.member(key).and_then(Member::host) else { continue };
                let serves: serde_json::Map<String, Value> = {
                    let Ok(serving) = serving.lock() else { continue };
                    ids.as_array().into_iter().flatten().take(MAX_STREAMS).filter_map(Value::as_str).filter(|id| valid_id(id)).map(|id| {
                        let kept = serving.get(&(*key, id.to_owned())).filter(|kept| !kept.end.is_cancelled());
                        if let Some(mut renewed) = kept.and_then(|kept| kept.renewed.lock().ok()) {
                            *renewed = Instant::now();
                        }
                        (id.to_owned(), kept.map_or(Value::Null, |kept| kept.sent.load(Ordering::SeqCst).into()))
                    }).collect()
                };
                let _ = relay.sender.mail(host, mail_together(json!({"serves": serves}))).await;
                continue;
            }
            let Some((key, follow)) = follow_of(&event) else {
                continue;
            };
            if follow.contains_key("part") {
                continue;
            }
            let view = reader.view();
            let Some(peer) = view.roster.member(key).cloned() else {
                continue;
            };
            let Some(host) = peer.host() else { continue };
            let id = follow["id"].as_str().unwrap_or_default().to_owned();
            let slot = (peer.key, id.clone());
            let existing = serving
                .lock()
                .map(|map| map.get(&slot).cloned())
                .unwrap_or_default();
            if follow.get("stop") == Some(&Value::Bool(true)) {
                if let Some(existing) = existing {
                    existing.end.cancel();
                }
                continue;
            }
            if follow.get("keep") == Some(&Value::Bool(true)) {
                if let Some(existing) = existing
                    && let Ok(mut renewed) = existing.renewed.lock()
                {
                    *renewed = Instant::now();
                }
                continue;
            }
            if existing.is_some() {
                continue;
            }
            let Some((session, resource, query, client)) = read_of(follow.get("open")) else {
                continue;
            };
            let allowed = match &client {
                Client::Computer => true,
                Client::Paired { key, pairing } => {
                    kuvo_wire::keys::decode_exact(key).is_some_and(|key| {
                        owners.current_pairing(&key, pairing) == PairingState::Allowed
                    })
                }
            };
            let full = serving.lock().map_or(true, |map| full_for(&map, key));
            let Some(dispatcher) = dispatcher.upgrade().filter(|_| allowed && !full) else {
                let status = if allowed { 503 } else { 403 };
                let message = json!({"message": "This conversation can’t be followed from here."});
                let body = base64::engine::general_purpose::STANDARD.encode(message.to_string());
                let part = json!({"part": {"sequence": 0, "status": status, "type": "application/json", "body": body, "end": true}});
                let _ = relay.sender.mail(host, mail(&id, part)).await;
                continue;
            };
            let state = Serving {
                end: CancellationToken::new(),
                renewed: Arc::new(Mutex::new(Instant::now())),
                together: follow["open"]["together"].as_bool() == Some(true),
                sent: Arc::default(),
            };
            if let Ok(mut map) = serving.lock() {
                map.insert(slot.clone(), state.clone());
            }
            let answer = Answer {
                reader: reader.clone(),
                relay: relay.clone(),
                host,
                peer: peer.key,
                id,
                sequence: 0,
                compressed: resource == Resource::Messages
                    && follow["open"]["compressed"].as_bool() == Some(true),
                flow: (resource == Resource::Events && follow["open"]["flowing"].as_bool() == Some(true))
                    .then(|| Compress::new(Compression::fast(), true)),
                since: follow["open"]["since"].as_str().filter(|_| resource == Resource::Messages)
                    .map(|since| (since.to_owned(), given.clone())),
                heard: follow["open"]["heard"].as_str().map(str::to_owned),
                state,
            };
            let serving = serving.clone();
            tokio::spawn(async move {
                answer.run(dispatcher, session, resource, query).await;
                if let Ok(mut map) = serving.lock() {
                    map.remove(&slot);
                }
            });
        }
    }))
}

// The owner serializes opens. Leave half the shared capacity for other computers.
fn full_for(serving: &HashMap<(ComputerKey, String), Serving>, peer: &ComputerKey) -> bool {
    serving.len() >= MAX_STREAMS
        || serving.keys().filter(|(key, _)| key == peer).count() >= MAX_STREAMS / 2
}

#[derive(Clone)]
struct Serving {
    end: CancellationToken,
    renewed: Arc<Mutex<Instant>>,
    together: bool,
    /// How many of its parts have gone.
    sent: Arc<AtomicU64>,
}

fn read_of(open: Option<&Value>) -> Option<(String, Resource, String, Client)> {
    let open = open?.as_object()?;
    let resource = open
        .get("resource")?
        .as_str()
        .filter(|text| text.len() <= 2048)?;
    let (path, query) = resource.split_once('?').unwrap_or((resource, ""));
    let rest = path.strip_prefix("kuvo/session-read/")?;
    let (session, what) = rest.split_once('/')?;
    if !conversation::valid_session(session) {
        return None;
    }
    let client = serde_json::from_value::<Client>(open.get("client")?.clone()).ok()?;
    Some((
        session.to_owned(),
        Resource::parse(what)?,
        query.to_owned(),
        client,
    ))
}

/// One answer on its way to the follower, in parts, while it's kept.
struct Answer {
    reader: Reader,
    relay: RelayHandle,
    host: kuvo_wire::keys::Host,
    peer: ComputerKey,
    id: String,
    sequence: u64,
    compressed: bool,
    /// Its events, on one compressed stream: each is small, and says much of what the last did.
    flow: Option<Compress>,
    /// The page its reader has, to answer with what changed since.
    since: Option<(String, Arc<Mutex<page::Given>>)>,
    heard: Option<String>,
    state: Serving,
}

impl Answer {
    fn live(&self) -> bool {
        let view = self.reader.view();
        !self.state.end.is_cancelled()
            && view.relay_connected
            && view.roster.member(&self.peer).is_some()
            && self
                .state
                .renewed
                .lock()
                .is_ok_and(|at| at.elapsed() < if self.state.together { TOGETHER_LEASE } else { LEASE })
    }

    async fn send(&mut self, part: Part) -> bool {
        let mut value = serde_json::to_value(&part).unwrap_or_default();
        value["sequence"] = self.sequence.into();
        self.sequence += 1;
        let sent = self
            .relay
            .sender
            .mail(self.host.clone(), mail(&self.id, json!({"part": value})))
            .await
            .is_ok();
        if sent {
            self.state.sent.store(self.sequence, Ordering::SeqCst);
        } else {
            self.state.end.cancel();
        }
        sent
    }

    async fn run(
        mut self,
        dispatcher: Dispatcher,
        session: String,
        resource: Resource,
        query: String,
    ) {
        let end = self.state.end.clone();
        // The remote event stream is a live view too. Its lease
        // releases the admission even when the viewer disappears without closing it.
        let admission = if resource == Resource::Location { Ok(None) } else { kuvo_os::rental::enter() };
        let reply = if let Err(reason) = &admission {
            refused(if *reason == kuvo_os::rental::Blocked::Unpaid { StatusCode::PAYMENT_REQUIRED } else { StatusCode::SERVICE_UNAVAILABLE }, "The rented computer cannot take work right now.")
        } else {
            tokio::select! {
                () = end.cancelled() => return,
                reply = own_conversation(&self.reader, &dispatcher, &session, resource, &query, end.clone()) => reply,
            }
        };
        let reply = match self.since.take().filter(|_| reply.status == StatusCode::OK) {
            Some((since, given)) => match crate::open::whole_page(reply).await {
                Ok(mut answer) => {
                    if let Ok(mut given) = given.lock() {
                        given.answer(&mut answer, &session, &since);
                    }
                    if let Some(heard) = self.heard.as_deref() {
                        page::reuse(&mut answer, heard);
                    }
                    Reply::json(StatusCode::OK, answer)
                }
                Err(refused) => refused,
            },
            None => reply,
        };
        // A resident may have replaced most rows with references. Count
        // that answer, never the full local page used to prepare it.
        let path = format!("kuvo/peer-session/:computer/:session/{}", resource.path());
        let reply = kuvo_server::answers::Answer::route("GET", &path).measure(reply);
        let kind = reply
            .headers
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("application/json")
            .to_owned();
        let mut body = reply.body.into_data_stream();
        let mut beat = tokio::time::interval_at(Instant::now() + RENEW, RENEW);
        let mut whole = false;
        // An agent's words that wait to go together, and when the next may go.
        let (mut words, mut next_words) = (Vec::new(), Instant::now());
        if self
            .send(Part {
                status: Some(reply.status.as_u16()),
                kind: Some(kind),
                ..Part::default()
            })
            .await
        {
            loop {
                tokio::select! {
                    () = end.cancelled() => break,
                    _ = beat.tick() => {
                        if !self.live() || !self.state.together && !self.send(Part { beat: true, ..Part::default() }).await {
                            break;
                        }
                    }
                    () = tokio::time::sleep_until(next_words), if !words.is_empty() => {
                        next_words = Instant::now() + WORDS;
                        if !self.send_bytes(&std::mem::take(&mut words)).await {
                            break;
                        }
                    }
                    piece = body.next() => match piece {
                        Some(Ok(bytes)) if resource == Resource::Events => {
                            let kind = event_kind(&bytes);
                            if self.state.together && kind.as_deref() == Some("server.heartbeat") {
                                continue;
                            }
                            // (In the order they came, whatever comes after words.)
                            words.extend_from_slice(&bytes);
                            if kind.is_some_and(|kind| kind.ends_with(".delta")) && Instant::now() < next_words && words.len() < MOST_WORDS {
                                continue;
                            }
                            next_words = Instant::now() + WORDS;
                            if !self.send_bytes(&std::mem::take(&mut words)).await {
                                break;
                            }
                        }
                        Some(Ok(bytes)) => {
                            if !self.send_bytes(&bytes).await {
                                break;
                            }
                        }
                        Some(Err(_)) => break,
                        None => {
                            whole = self.live() && (words.is_empty() || self.send_bytes(&std::mem::take(&mut words)).await);
                            break;
                        }
                    },
                }
            }
        }
        if self.reader.view().relay_connected {
            self.send(Part {
                end: whole,
                failed: !whole,
                ..Part::default()
            })
            .await;
        }
    }
}

// A compressed block is independent of the preceding one. Decode at most its advertised
// (bounded) size and never allocate from an unbounded size supplied by a peer.
fn decode_body(body: &str, raw_bytes: Option<usize>) -> io::Result<Vec<u8>> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(body)
        .map_err(io::Error::other)?;
    if bytes.len() > CHUNK {
        return Err(io::Error::other("Conversation part is too large."));
    }
    let Some(size) = raw_bytes else {
        return Ok(bytes);
    };
    if size > COMPRESSED_BLOCK {
        return Err(io::Error::other("Conversation block is too large."));
    }
    let mut decoded = Vec::with_capacity(size + 1);
    let mut decoder = Decompress::new(true);
    let status = decoder
        .decompress_vec(&bytes, &mut decoded, FlushDecompress::Finish)
        .map_err(io::Error::other)?;
    if status != Status::StreamEnd
        || decoder.total_in() != bytes.len() as u64
        || decoded.len() != size
    {
        return Err(io::Error::other("Incomplete conversation block."));
    }
    Ok(decoded)
}

/// The next of a flowing answer's bytes. Each part ends where its reader can read all of it.
fn flowing(flow: &mut Compress, bytes: &[u8]) -> io::Result<Vec<u8>> {
    let mut out = Vec::with_capacity(bytes.len() / 2 + 64);
    let start = flow.total_in();
    let mut cut = false;
    loop {
        let taken = (flow.total_in() - start) as usize;
        flow.compress_vec(&bytes[taken..], &mut out, FlushCompress::Sync).map_err(io::Error::other)?;
        if out.len() == out.capacity() {
            out.reserve(out.len().max(1024));
            cut = true;
        } else if std::mem::take(&mut cut) {
            // The call after one cut short may only write out what that one had ready, so another
            // follows it: the event's end never waits for the next event.
        } else {
            return Ok(out);
        }
    }
}

fn flowed(flow: &mut Decompress, body: &str) -> io::Result<Vec<u8>> {
    let bytes = base64::engine::general_purpose::STANDARD.decode(body).map_err(io::Error::other)?;
    let mut out = Vec::with_capacity(bytes.len() * 4 + 256);
    let start = flow.total_in();
    loop {
        let (read, had) = (flow.total_in(), out.len());
        flow.decompress_vec(&bytes[(read - start) as usize..], &mut out, FlushDecompress::Sync).map_err(io::Error::other)?;
        // (Never more than its reader may have waiting.)
        if out.len() > MAX_BUFFER {
            return Err(io::Error::other("Conversation part is too large."));
        }
        if out.len() == out.capacity() {
            out.reserve(out.len());
        } else if flow.total_in() == read && out.len() == had {
            // Over only once nothing more comes with room for it: it unpacks a window at a time,
            // and may hold the rest of one with all its input read.
            return Ok(out);
        }
    }
}

fn compressed_body(bytes: &[u8]) -> Option<Vec<u8>> {
    if bytes.len() < 1024 {
        return None;
    }
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
    let compressed = encoder
        .write_all(bytes)
        .and_then(|_| encoder.finish())
        .ok()?;
    (compressed.len() <= CHUNK && compressed.len() < bytes.len()).then_some(compressed)
}

impl Answer {
    async fn send_bytes(&mut self, bytes: &[u8]) -> bool {
        if let Some(flow) = self.flow.as_mut() {
            let Ok(bytes) = flowing(flow, bytes) else { return false };
            for chunk in bytes.chunks(CHUNK) {
                let body = Some(base64::engine::general_purpose::STANDARD.encode(chunk));
                if !self.live() || !self.send(Part { body, flowing: true, ..Part::default() }).await {
                    return false;
                }
            }
            return true;
        }
        let block = if self.compressed {
            COMPRESSED_BLOCK
        } else {
            CHUNK
        };
        for bytes in bytes.chunks(block) {
            if self.compressed
                && bytes.len() > CHUNK
                && let Some(compressed) = compressed_body(bytes)
            {
                if !self.send_body(&compressed, Some(bytes.len())).await {
                    return false;
                }
                continue;
            }
            // Less compressible blocks still benefit from compressing each smaller part.
            for chunk in bytes.chunks(CHUNK) {
                let sent = if self.compressed
                    && let Some(compressed) = compressed_body(chunk)
                {
                    self.send_body(&compressed, Some(chunk.len())).await
                } else {
                    self.send_body(chunk, None).await
                };
                if !sent {
                    return false;
                }
            }
        }
        true
    }

    async fn send_body(&mut self, bytes: &[u8], raw_bytes: Option<usize>) -> bool {
        self.live()
            && self
                .send(Part {
                    body: Some(base64::engine::general_purpose::STANDARD.encode(bytes)),
                    raw_bytes,
                    ..Part::default()
                })
                .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_computer_leaves_room_for_other_followers() {
        let mut serving = HashMap::new();
        let first = [1; 32];
        let next = [2; 32];
        let stream = Serving {
            end: CancellationToken::new(), renewed: Arc::new(Mutex::new(Instant::now())),
            together: false, sent: Arc::default(),
        };
        for n in 0..MAX_STREAMS / 2 {
            assert!(!full_for(&serving, &first));
            serving.insert((first, n.to_string()), stream.clone());
        }
        assert!(full_for(&serving, &first));
        assert!(!full_for(&serving, &next));
        for n in 0..MAX_STREAMS / 2 {
            serving.insert((next, n.to_string()), stream.clone());
        }
        assert!(full_for(&serving, &[3; 32]));
        serving.remove(&(first, "0".to_owned()));
        assert!(!full_for(&serving, &first));
    }

    // Each event is read as soon as its part comes, however small or large, and one like the
    // last costs next to nothing.
    #[test]
    fn events_on_one_stream_are_each_whole_when_they_come() {
        let (mut out, mut back) = (Compress::new(Compression::fast(), true), Decompress::new(true));
        let mut seed = 1u64;
        let noise: String = (0..60_000).map(|_| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            char::from(b'a' + (seed >> 40) as u8 % 26)
        }).collect();
        let event = |text: &str| format!("data: {{\"type\":\"session.text.delta\",\"data\":{{\"sessionID\":\"ses_one\",\"delta\":\"{text}\"}}}}\n\n");
        let said = [event("Hello"), event(" there"), event(&noise), event(&"same ".repeat(400_000)), event("."), event("..")];
        let mut sizes = Vec::new();
        for event in &said {
            let sent = flowing(&mut out, event.as_bytes()).unwrap();
            sizes.push(sent.len());
            let mut heard = Vec::new();
            for chunk in sent.chunks(CHUNK) {
                let body = base64::engine::general_purpose::STANDARD.encode(chunk);
                heard.extend(flowed(&mut back, &body).unwrap());
            }
            assert!(heard == event.as_bytes());
        }
        assert!(sizes[2] > CHUNK, "more than one part: {sizes:?}");
        assert!(sizes[5] < 40, "{sizes:?}");
        // One that unpacks to more than its reader may hold is turned down.
        let bomb = flowing(&mut out, &vec![b' '; 3 * MAX_BUFFER]).unwrap();
        assert!(flowed(&mut back, &base64::engine::general_purpose::STANDARD.encode(bomb)).is_err());
    }

    // However long two followed chats' pages are, neither takes the other's place: each refresh of
    // either brings only what changed. Once nobody follows them they count as any other.
    #[tokio::test]
    async fn long_pages_of_followed_conversations_never_push_each_other_out() {
        use crate::{directory::Roster, setup_lists::ResidentPeers};
        let home = tempfile::tempdir().unwrap();
        let peers = ResidentPeers::start(home.path(), Roster {
            here: Some([1; 32]), main: Some([1; 32]), name: "Here".into(), members: vec![],
        }, None, None, Arc::new(|| 1234)).await.unwrap();
        let follows = Follows::new(peers.reader(), None, peers.reach_again());
        let peer = [2; 32];
        let hold = |session: &str, name: &str, query: &str, size: usize| {
            follows.hold(peer, session, query, page::Page { name: name.into(), rows: "x".repeat(size) });
        };
        let held = |session: &str, query: &str| follows.held(peer, session, query).map(|page| page.name.clone());
        let long = PAGES_HELD / 16 * 9;
        let one = Following::new((peer, "ses_one".into()), &follows.followed);
        let two = Following::new((peer, "ses_two".into()), &follows.followed);
        let again = Following::new((peer, "ses_two".into()), &follows.followed);
        for step in ["1", "2", "3"] {
            hold("ses_one", step, "limit=100", long);
            hold("ses_two", step, "limit=100", long);
            assert_eq!(held("ses_one", "limit=100").as_deref(), Some(step));
            assert_eq!(held("ses_two", "limit=100").as_deref(), Some(step));
        }
        // Only the last read of each: asked for in other lengths, it doesn't add up.
        for query in ["limit=101", "limit=102", "limit=103"] {
            hold("ses_one", query, query, long);
        }
        assert_eq!(follows.pages.lock().unwrap().iter().filter(|held| held.of.1 == "ses_one").count(), 2);
        // One of its two readers gone, it's still followed.
        drop((one, again));
        hold("ses_other", "1", "limit=100", long);
        assert_eq!(held("ses_two", "limit=100").as_deref(), Some("3"));
        assert_eq!((held("ses_one", "limit=100"), held("ses_other", "limit=100").as_deref()), (None, Some("1")));
        drop(two);
        assert!(follows.followed.lock().unwrap().is_empty());
        hold("ses_last", "1", "limit=100", long);
        assert_eq!(follows.pages.lock().unwrap().iter().map(|held| held.of.1.as_str()).collect::<Vec<_>>(), ["ses_last"]);
    }

    // The owner's list is deliberately one publication behind its live agent
    // route, as it can be immediately after execution.succeeded. The remote
    // conversation must not restore Working when its end triggers an open.
    #[tokio::test]
    async fn an_ended_conversation_on_another_computer_does_not_open_as_working() {
        use kuvo_protocol::routes::get_kuvo_agents_api_session_active as active;
        use kuvo_server::{Access, LineTiming, Registry, RouteReply};
        use crate::{directory::Roster, lists::Local, setup_lists::ResidentPeers};
        let home = tempfile::tempdir().unwrap();
        let peers = ResidentPeers::start(home.path(), Roster {
            here: Some([1; 32]), main: Some([1; 32]), name: "Owner".into(), members: vec![],
        }, None, None, Arc::new(|| 1234)).await.unwrap();
        let mut local = Local::default();
        local.list = Some(serde_json::from_value(json!({
            "epoch":"owner", "seq":1, "floor":0, "gone":{}, "projects":{}, "sessions":{
                "ses_ended":{"seq":1,"place":"bridge","turn":true,"facts":{
                    "kind":"chat","created":1,"updated":2,"directory":"/scratch","running":true
                }},
                "ses_started":{"seq":1,"place":"bridge","turn":false,"facts":{
                    "kind":"chat","created":1,"updated":2,"directory":"/scratch"
                }}
            }
        })).unwrap());
        peers.local(local).await;
        let mut registry = Registry::new();
        // The agent runtime, unlike the kept list, already knows the first
        // turn ended and the other began. Use the same wire shape as the
        // resident's live active route.
        registry.register::<active::Spec, _, _>(Access::Any, |_| async {
            Ok(RouteReply::json::<200>(serde_json::from_value(json!({
                "data":{"ses_started":{"type":"busy"}}
            })).unwrap()))
        });
        let dispatcher = registry.build(LineTiming::default());
        for (session, running) in [("ses_ended", false), ("ses_started", true)] {
            let reply = own_conversation(&peers.reader(), &dispatcher, session, Resource::Location, "", CancellationToken::new()).await;
            assert_eq!(reply.status, StatusCode::OK);
            let value: Value = serde_json::from_slice(&reply.body.collect().await.unwrap().to_bytes()).unwrap();
            assert_eq!(value["place"], "agents");
            assert_eq!(value["running"], running, "{session} must follow the owner's active runtime, not its previous list");
        }
    }

    /// A follower on another computer is told the feed is followed, as one here is (what it waits
    /// on before it sends, so nothing of the turn is missed), and that it's still there, then only
    /// its conversation's events.
    #[tokio::test]
    async fn a_followed_conversations_events_start_with_the_word_that_its_feed_is_followed() {
        let said = [
            r#"data: {"type":"server.connected","data":{}}"#,
            r#"data: {"type":"session.text.delta","data":{"sessionID":"ses_other","delta":"no"}}"#,
            r#"data: {"type":"server.heartbeat","data":{}}"#,
            r#"data: {"type":"session.text.delta","data":{"sessionID":"ses_mine","delta":"yes"}}"#,
        ];
        let chunks: Vec<io::Result<Bytes>> =
            said.iter().map(|event| Ok(Bytes::from(format!("{event}\n\n")))).collect();
        let reply = Reply::stream(StatusCode::OK, "text/event-stream", futures_util::stream::iter(chunks));
        let body = scoped_events(reply, "ses_mine").body.collect().await.unwrap().to_bytes();
        assert_eq!(
            String::from_utf8_lossy(&body),
            format!("{}\n\n{}\n\n{}\n\n", said[0], said[2], said[3]),
        );
    }
}
