//! A project put on another of your computers: what one computer asks another of a project there
//! (its facts, a pack of it, an action on it), and the pack's bytes pulled a chunk at a time.
//! Only the setup's own computers are answered. Each question has one answer; one that's lost is
//! asked again by whoever asked (a chunk is read again from where it is), so nothing here is kept.

use std::{
    collections::HashMap,
    future::Future,
    io,
    pin::Pin,
    sync::{Arc, Mutex},
    time::Duration,
};

use base64::Engine as _;
use kuvo_wire::mail::Envelope;
use serde_json::{Map, Value, json};
use tokio::sync::{Semaphore, broadcast, oneshot};

use crate::{
    directory::ComputerKey,
    relay::{RelayEvent, RelayHandle},
    setup_lists::Reader,
};

/// A computer that takes a project from another and gives its own.
pub const FEATURE: &str = "projects.place";

/// COMPAT(2027-03-11): a beta copy has no snapshot to return to.
pub fn older_copy(computer: &str) -> String {
    format!("This copy was made by an older version. Its files stay on {computer}.")
}

/// The mail field the link's questions and answers go in.
const FIELD: &str = "projectLink";
/// The most of a pack one answer carries: its base64 fits one mail with room to spare.
pub const CHUNK: u32 = 46_000;
/// Questions answered at once here, from all computers together.
const ANSWERING: usize = 16;
/// Chunks answered at once here, apart from questions so a big copy never keeps one waiting.
const CHUNKS: usize = 8;

pub type Answering<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// What this computer answers of its own projects.
pub trait Source: Send + Sync + 'static {
    /// A question's answer (a JSON object), or why not.
    fn answer(&self, from: ComputerKey, ask: Value) -> Answering<'_, Result<Value, String>>;
    /// `len` bytes of `pack` from `offset` (fewer at its end).
    fn chunk(&self, from: ComputerKey, pack: String, offset: u64, len: u32) -> Answering<'_, io::Result<Vec<u8>>>;
}

/// Why a question got no answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unanswered {
    /// It isn't one of the setup's computers, or this one isn't connected.
    Unknown,
    /// It's an older Kuvo that doesn't take projects.
    Older,
    /// It didn't answer in time (it may be away).
    Away,
    /// It answered that it couldn't.
    Refused(String),
}

type Waiting = Arc<Mutex<HashMap<String, Pending>>>;
struct Pending {
    peer: ComputerKey,
    reply: oneshot::Sender<Result<Answer,String>>,
    progress: Option<(String, tokio::sync::watch::Sender<u64>)>,
}
struct Registered<'a>(&'a Waiting, String);
impl Drop for Registered<'_> {
    fn drop(&mut self) {
        if let Ok(mut waiting) = self.0.lock() { waiting.remove(&self.1); }
    }
}

// The last answer covers the entire folder. Successful reads of that
// pack by that computer renew the deadline, with no extra relay messages.
async fn while_progressing(
    mut answer: oneshot::Receiver<Result<Answer,String>>,
    mut progress: tokio::sync::watch::Receiver<u64>,
    within: Duration,
) -> Option<Result<Answer,String>> {
    loop {
        tokio::select! {
            result = &mut answer => return result.ok(),
            Ok(()) = progress.changed() => {},
            _ = tokio::time::sleep(within) => return None,
        }
    }
}

enum Answer {
    Value(Value),
    Bytes(Vec<u8>),
}

/// This computer's end of the link.
#[derive(Clone)]
pub struct Link {
    reader: Reader,
    relay: RelayHandle,
    waiting: Waiting,
    /// Rented computers on standby, woken for what the person asks of their projects.
    rentals: Option<crate::ownership::Handle>,
}

fn envelope(contents: Value) -> Envelope {
    let mut fields = Map::new();
    fields.insert("at".into(), kuvo_store::now_ms_u64().into());
    fields.insert(FIELD.into(), contents);
    Envelope(fields)
}

fn question_id() -> io::Result<String> {
    let mut random = [0u8; 12];
    getrandom::fill(&mut random).map_err(io::Error::other)?;
    Ok(random.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn valid_id(id: &str) -> bool { id.len() == 24 && id.bytes().all(|b| b.is_ascii_hexdigit()) }

impl Link {
    /// Answers the setup's computers from `source`, and takes this computer's answers, while the
    /// relay runs. None without a relay connection.
    pub fn start(reader: Reader, relay: RelayHandle, source: Arc<dyn Source>) -> Option<(Self, tokio::task::JoinHandle<()>)> {
        let mut events = relay.subscribe()?;
        let link = Self { reader, relay, waiting: Arc::default(), rentals: None };
        let serving = link.clone();
        let task = tokio::spawn(async move {
            let (limit, chunks) = (Arc::new(Semaphore::new(ANSWERING)), Arc::new(Semaphore::new(CHUNKS)));
            loop {
                let event = match events.recv().await {
                    Ok(event) => event,
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => return,
                };
                let RelayEvent::Mail { key, envelope, .. } = &*event else { continue };
                let Some(said) = envelope.0.get(FIELD).and_then(Value::as_object) else { continue };
                let Some(id) = said.get("id").and_then(Value::as_str).filter(|id| valid_id(id)) else { continue };
                if serving.reader.view().roster.member(key).is_none() {
                    continue;
                }
                if said.contains_key("ask") || said.contains_key("chunk") {
                    let lane = if said.contains_key("chunk") { &chunks } else { &limit };
                    let Ok(permit) = lane.clone().acquire_owned().await else { return };
                    let (link, source, key, id, said) = (serving.clone(), source.clone(), *key, id.to_owned(), said.clone());
                    tokio::spawn(async move {
                        link.reply(&*source, key, id, &said).await;
                        drop(permit);
                    });
                } else {
                    serving.answered(*key, id, said);
                }
            }
        });
        Some((link, task))
    }

    async fn reply(&self, source: &dyn Source, from: ComputerKey, id: String, said: &Map<String, Value>) {
        let answer = if let Some(ask) = said.get("ask") {
            match source.answer(from, ask.clone()).await {
                Ok(value) => json!({"id": id, "answer": value}),
                Err(why) => json!({"id": id, "failed": why}),
            }
        } else {
            let chunk = &said["chunk"];
            let (Some(pack), Some(offset), Some(len)) = (chunk["pack"].as_str(), chunk["offset"].as_u64(), chunk["len"].as_u64()) else { return };
            match source.chunk(from, pack.to_owned(), offset, (len as u32).min(CHUNK)).await {
                Ok(bytes) => {
                    if let Ok(waiting)=self.waiting.lock() {
                        for waiter in waiting.values().filter(|w| w.peer==from) {
                            if let Some((hash,progress))=&waiter.progress && hash==pack {
                                let end=offset.saturating_add(bytes.len() as u64);
                                progress.send_if_modified(|at| if end>*at { *at=end; true } else {false});
                            }
                        }
                    }
                    json!({"id": id, "bytes": base64::engine::general_purpose::STANDARD.encode(bytes)})
                },
                Err(error) => json!({"id": id, "failed": error.to_string()}),
            }
        };
        let Some(host) = self.reader.view().roster.member(&from).and_then(|member| member.host()) else { return };
        let _ = if said.contains_key("chunk") {
            self.relay.sender.bulk_mail(host, envelope(answer)).await
        } else {
            self.relay.sender.mail(host, envelope(answer)).await
        };
    }

    fn answered(&self, from: ComputerKey, id: &str, said: &Map<String, Value>) {
        let Some(waiter) = self.waiting.lock().ok().and_then(|mut waiting| { if waiting.get(id)?.peer != from {return None} waiting.remove(id) }) else { return };
        let answer = if let Some(value) = said.get("answer") {
            Ok(Answer::Value(value.clone()))
        } else if let Some(bytes) = said.get("bytes").and_then(Value::as_str) {
            base64::engine::general_purpose::STANDARD.decode(bytes).map(Answer::Bytes).map_err(|_| "An unreadable chunk.".to_owned())
        } else {
            Err(said.get("failed").and_then(Value::as_str).unwrap_or("It couldn't.").to_owned())
        };
        let _ = waiter.reply.send(answer);
    }

    async fn question(&self, peer: ComputerKey, contents: Value, within: Duration) -> Result<Answer, Unanswered> {
        let view = self.reader.view();
        let member = view.roster.member(&peer).ok_or(Unanswered::Unknown)?;
        let host = member.host().ok_or(Unanswered::Unknown)?;
        let said = view.announced.get(&kuvo_wire::keys::encode(&peer));
        if said.is_none_or(|said| !said.supports(FEATURE)) {
            return Err(Unanswered::Older);
        }
        drop(view);
        let id = question_id().map_err(|_| Unanswered::Unknown)?;
        let (reply, answer) = oneshot::channel();
        let (sent,progress) = tokio::sync::watch::channel(0);
        let tracking = contents.pointer("/ask/tripPack/pack/id").and_then(Value::as_str).map(|id| (id.to_owned(),sent));
        let _registration = Registered(&self.waiting,id.clone());
        if let Ok(mut waiting) = self.waiting.lock() { waiting.insert(id.clone(), Pending {peer, reply, progress:tracking}); }
        let mut contents = contents;
        contents["id"] = id.clone().into();
        let asked = self.relay.sender.mail(host, envelope(contents)).await.is_ok();
        let answer = if asked { while_progressing(answer,progress,within).await } else { None };
        match answer {
            Some(Ok(answer)) => Ok(answer),
            Some(Err(why)) => Err(Unanswered::Refused(why)),
            None => Err(Unanswered::Away),
        }
    }

    /// `ask` (a JSON object) answered by `peer` within `within`.
    pub async fn ask(&self, peer: ComputerKey, ask: Value, within: Duration) -> Result<Value, Unanswered> {
        match self.question(peer, json!({"ask": ask}), within).await? {
            Answer::Value(value) => Ok(value),
            Answer::Bytes(_) => Err(Unanswered::Refused("An answer of the wrong kind.".into())),
        }
    }

    /// `len` bytes (at most [`CHUNK`]) of `pack` on `peer` from `offset`.
    pub async fn chunk(&self, peer: ComputerKey, pack: &str, offset: u64, len: u32, within: Duration) -> Result<Vec<u8>, Unanswered> {
        let asked = json!({"chunk": {"pack": pack, "offset": offset, "len": len.min(CHUNK)}});
        match self.question(peer, asked, within).await? {
            Answer::Bytes(bytes) if bytes.len() <= len.min(CHUNK) as usize => Ok(bytes),
            _ => Err(Unanswered::Refused("An answer of the wrong kind.".into())),
        }
    }

    /// Whether `peer` is one of the setup's computers and takes projects.
    pub fn takes_projects(&self, peer: &ComputerKey) -> bool {
        let view = self.reader.view();
        view.roster.member(peer).is_some()
            && view.announced.get(&kuvo_wire::keys::encode(peer)).is_some_and(|said| said.supports(FEATURE))
    }

    /// Whether `peer` takes projects and is reachable now (connected, not away).
    pub fn reachable(&self, peer: &ComputerKey) -> bool {
        let view = self.reader.view();
        self.takes_projects(peer) && view.relay_connected && view.reach.away_since(&kuvo_wire::keys::encode(peer)).is_none()
    }

    pub fn reader(&self) -> &Reader { &self.reader }

    /// Rented computers on standby are woken through `rentals` for what the person asks of their
    /// projects ([`Link::wake_for`]).
    pub fn with_rentals(mut self, rentals: crate::ownership::Handle) -> Self {
        self.rentals = Some(rentals);
        self
    }

    /// `peer`, where it's a rented computer on standby, woken for what the person asks of it now
    /// (its projects to start in, its changes brought back, an action on a project there) and
    /// waited for until it takes projects again, at most as long as work sent there waits. Any
    /// other goes at once; one that doesn't wake in time is then asked as an away one is.
    pub async fn wake_for(&self, peer: &ComputerKey) {
        if let Some(rentals) = &self.rentals
            && rentals.sleeping_rental(peer)
        {
            rentals.wake_and_wait(*peer, &[FEATURE], crate::ownership::WakeStatus::WORK_WAITS).await;
        }
    }
}

#[cfg(test)]
#[tokio::test(start_paused=true)]
async fn a_project_waits_for_silence_instead_of_limiting_the_total_copy_time() {
    let (_reply,answer)=oneshot::channel();
    let (chunks,watch)=tokio::sync::watch::channel(0);
    let task=tokio::spawn(while_progressing(answer,watch,Duration::from_secs(600)));
    for i in 1..10 {
        tokio::time::sleep(Duration::from_secs(400)).await;
        assert!(!task.is_finished());
        chunks.send(i).unwrap();
    }
    tokio::time::sleep(Duration::from_secs(601)).await;
    assert!(task.await.unwrap().is_none());
}
