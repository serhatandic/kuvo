//! A group lives on its owner, but a bot on another computer answers it in its own conversation
//! there. Only the turn's words and result cross the authenticated relay.
use super::{
    rules::Said,
    store::group_id,
    voice::{Posted, Progress, Told, Voices, Watch},
};
use crate::bots::here::bot_id;
use kuvo_peers::{
    PeerMailParts,
    directory::{AgentKind, ComputerKey},
    relay::RelayHandle,
    peer_mails,
    setup_lists::Reader,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    io,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;

const MAIL_LIMIT: usize = 512 * 1024;
const REPORT_LIMIT: usize = 64_000;
const RETRY: Duration = Duration::from_secs(15);
const AWAY: Duration = Duration::from_secs(45);
const HEARTBEAT: Duration = Duration::from_secs(5);
const ACTIVITY_EVERY: Duration = Duration::from_millis(1500);

/// A busy bot can change its activity more often than the host needs it.
/// Send the first change immediately, then keep only the newest pending one.
#[derive(Default)]
struct ActivityPace {
    last: Option<tokio::time::Instant>,
    latest: Option<Vec<Value>>,
}
impl ActivityPace {
    fn offer(&mut self, activity: Vec<Value>, now: tokio::time::Instant) -> Option<Vec<Value>> {
        self.latest = Some(activity);
        self.take(now)
    }

    fn due(&self) -> Option<tokio::time::Instant> {
        self.latest.as_ref()?;
        self.last.map(|last| last + ACTIVITY_EVERY)
    }

    fn take(&mut self, now: tokio::time::Instant) -> Option<Vec<Value>> {
        if self.due().is_some_and(|due| now < due) {
            return None;
        }
        let activity = self.latest.take()?;
        self.last = Some(now);
        Some(activity)
    }
}
const RESULT_KEPT: i64 = 15 * 60 * 1000;
const TURN_KEPT: i64 = 24 * 60 * 60 * 1000;

#[derive(Clone, Debug)]
pub struct PeerBot {
    pub id: String,
    pub name: String,
    pub job: String,
    pub session: String,
    pub look: Option<Value>,
    pub computer: String,
    pub key: ComputerKey,
    /// Its computer takes part in groups held elsewhere: their turns, work and memory.
    pub takes_groups: bool,
    /// Its bots answer groups in their own conversations: older computers made separate seats.
    pub own_turns: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Participant {
    pub id: String,
    pub name: String,
    pub job: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Context {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub purpose: Option<String>,
    pub members: Vec<Participant>,
    /// Who leads it, though its computer may not be listed now; an older owner sends none, its
    /// first member leading.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lead: Option<String>,
}

impl Context {
    pub fn is_lead(&self, bot: &str) -> bool {
        self.lead.as_deref().or_else(|| self.members.first().map(|member| member.id.as_str())) == Some(bot)
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    Turn,
    WrapUp,
    Guest,
    // COMPAT(2027-03-11): Only older owners request this separate turn.
    Split,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Turn {
    pub id: String,
    pub chat: Context,
    pub bot: String,
    pub kind: Kind,
    pub text: String,
    /// What the card in the bot's conversation shows; an older owner sends none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub card: Option<String>,
    /// The host will retry this exact request after restarting, and settle it
    /// after its transcript is durable. Older hosts keep the short-lived cache.
    #[serde(default, skip_serializing_if = "is_false")]
    pub recoverable: bool,
}
fn is_false(value: &bool) -> bool { !*value }
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "phase", rename_all = "camelCase")]
pub enum State {
    Taken,
    Started,
    Working,
    /// The bot's message waits behind what it's doing (true), or it has it now (false).
    Busy {
        busy: bool,
    },
    /// You stopped the bot's own conversation (true), or let it go on (false).
    Stopped {
        stopped: bool,
    },
    Activity {
        /// Older peers sent raw transcript rows without verifying the activity's prompt.
        #[serde(default)]
        by_kind: bool,
        activity: Vec<Value>,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Answer {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub steps: Option<Vec<Value>>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub passed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handout: Option<super::rules::Handout>,
}

impl Answer {
    fn failed(why: String) -> Self {
        Self {
            ok: false,
            text: None,
            why: Some(why),
            steps: None,
            passed: false,
            handout: None,
        }
    }
    fn success(said: Said) -> Self {
        if said.text.is_empty()
            && let Some(error) = said.error
        {
            return Self::failed(error);
        }
        Self {
            ok: true,
            text: Some(if said.passed { String::new() } else { said.text }),
            why: None,
            steps: Some(said.steps),
            passed: said.passed,
            handout: said.handout,
        }
    }
    pub fn said(self) -> io::Result<Said> {
        if !self.ok {
            return Err(io::Error::other(
                self.why.unwrap_or_else(|| "it couldn't answer.".into()),
            ));
        }
        Ok(Said {
            text: self.text.unwrap_or_default(),
            steps: self.steps.unwrap_or_default(),
            passed: self.passed,
            handout: self.handout,
            ..Said::default()
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Mail {
    Turn {
        turn: Turn,
    },
    State {
        id: String,
        state: State,
    },
    Result {
        id: String,
        result: Answer,
    },
    Stop {
        id: String,
    },
    Settled {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        posted: Option<Posted>,
    },
    Work {
        work: WorkGiven,
    },
    Held {
        task: String,
        #[serde(rename = "wrapUp")]
        wrap_up: String,
        chat: String,
        stopped: bool,
    },
    Report {
        task: String,
        #[serde(rename = "wrapUp")]
        wrap_up: String,
        chat: String,
        result: Answer,
    },
    Memory {
        memory: MemoryGiven,
    },
    /// The answer to turn `id` was posted to its group: its bot's conversation marks it so. An
    /// older home doesn't know this mail and leaves its answer unmarked.
    Posted {
        id: String,
        posted: Posted,
    },
    /// One quiet line for group `chat`, from the computer where one of its bots' asks was
    /// answered (what was chosen, never what was typed). An older host doesn't know this mail and
    /// leaves no line.
    Note {
        chat: String,
        text: String,
    },
    /// COMPAT(2027-03-11): A seat an older owner made for its group's bot, from before bots spoke in their own
    /// conversations: retired. Goes with the releases that made seats.
    Drop {
        seat: String,
        agents: bool,
        bot: String,
        chat: String,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkGiven {
    /// An older host cannot distinguish a lead's go signal from the user's.
    #[serde(default, skip_serializing_if = "is_false")]
    pub user_started: bool,
    pub task: String,
    pub wrap_up: String,
    pub chat: String,
    pub bot: String,
    pub text: String,
    pub started: String,
    /// The group's name, which its message to the bot is from. COMPAT(2027-03-11): (since 2026-12-05) a host from
    /// before it was sent leaves it out; the message is then from "Group chat", never the id.
    /// Goes, with the fallback, once no computer runs a release from before the one this ships in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

impl WorkGiven {
    /// Who the bot's conversation shows the work is from: its group, by name.
    fn from(&self) -> String {
        self.name.clone().filter(|name| !name.trim().is_empty()).unwrap_or_else(|| "Group chat".into())
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MemoryGiven {
    pub chat: String,
    pub bot: String,
    pub at: Option<i64>,
    pub forget: Option<bool>,
    pub name: Option<String>,
    #[serde(rename = "with")]
    pub others: Option<Vec<String>>,
    pub recap: Option<String>,
    pub transcript: Option<String>,
    pub time: Option<String>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct KeptWork {
    host: String,
    chat: String,
    wrap_up: String,
    bot: String,
    started: String,
    prompt: Option<String>,
    sent: Option<bool>,
    done: Option<bool>,
    result: Option<Answer>,
    finished: Option<String>,
}

use kuvo_store::now_ms as now;
fn wire_size(mail: &Mail) -> usize {
    serde_json::to_vec(mail).map_or(usize::MAX, |bytes| bytes.len())
}
fn cut(mut s: String, most: usize) -> String {
    const NOTE: &str = "\n\n[Cut here: the rest is in its own conversation on its computer.]";
    if s.len() > most {
        let mut end = most.saturating_sub(NOTE.len()).min(s.len());
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        s.truncate(end);
        s += NOTE;
    }
    s
}
fn fit_result(id: &str, mut result: Answer) -> Answer {
    if !result.ok {
        result.why = result.why.map(|why| cut(why, 2000));
        return result;
    }
    if wire_size(&Mail::Result {
        id: id.into(),
        result: result.clone(),
    }) > MAIL_LIMIT
    {
        result.steps = Some(vec![]);
        if wire_size(&Mail::Result {
            id: id.into(),
            result: result.clone(),
        }) > MAIL_LIMIT
        {
            result.text = result.text.map(|text| cut(text, REPORT_LIMIT));
        }
    }
    result
}
fn fits(turn: &Turn) -> bool {
    wire_size(&Mail::Turn { turn: turn.clone() }) <= MAIL_LIMIT
}

pub fn turn_id() -> io::Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|error| io::Error::other(error.to_string()))?;
    Ok(format!("trn_{}", hex::encode(bytes)))
}
fn valid_turn_id(id: &str) -> bool {
    id.strip_prefix("trn_").is_some_and(|rest| {
        !rest.is_empty()
            && rest.len() <= 80
            && rest.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    })
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct KeptTurn {
    host: String,
    at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    bot: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    session: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    prompt: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sent: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<Answer>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ended: Option<i64>,
    /// The rows of the bot's conversation its answer is from, marked once the host posts it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    rows: Vec<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    recoverable: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    settled: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    stop_requested: bool,
}

#[derive(Debug)]
struct TurnStorageError(io::Error);
impl std::fmt::Display for TurnStorageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { write!(f, "{}", self.0) }
}
impl std::error::Error for TurnStorageError {}

/// Group mail kept until its peer has it. Kept under `seat`, as the releases that made seats
/// read and wrote it (and the outbox knows it by).
#[derive(Serialize, Deserialize)]
struct Letter {
    peer: String,
    #[serde(rename = "seat")]
    mail: Mail,
    at: i64,
    #[serde(default)]
    aged: i64,
}
fn read_letter(file: &std::path::Path) -> Option<Letter> {
    serde_json::from_slice(&kuvo_store::files::read(file).ok()??).ok()
}
fn valid_letter(id: &str) -> bool {
    (6..=80).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

struct Inbound {
    host: ComputerKey,
    cancel: CancellationToken,
    states: Vec<State>,
    done: watch::Sender<bool>,
}
#[derive(Debug, thiserror::Error)]
#[error("couldn't read the kept group report: {0}")]
pub(super) struct ReportStorageError(io::Error);

struct Outbound {
    host: ComputerKey,
    answer: mpsc::Sender<Mail>,
}
struct Inner {
    home: PathBuf,
    voices: Arc<Voices>,
    peers: Reader,
    relay: RelayHandle,
    parts: Mutex<PeerMailParts>,
    incoming: Mutex<HashMap<String, Inbound>>,
    stopping: Mutex<HashSet<(ComputerKey, String)>>,
    outgoing: Mutex<HashMap<String, Outbound>>,
    journal: Mutex<Option<BTreeMap<String, KeptTurn>>>,
    away: Mutex<HashMap<ComputerKey, i64>>,
    letters: Mutex<Option<tokio::task::JoinHandle<()>>>,
    letters_disk: Mutex<()>,
    work: Mutex<HashSet<String>>,
    work_journal: Mutex<()>,
    memory: Mutex<()>,
    remembered: Mutex<HashMap<(ComputerKey, String, String), [u8; 32]>>,
    last_memory: std::sync::atomic::AtomicI64,
    /// Where a line a member's computer sends for a group hosted here goes.
    notes: std::sync::OnceLock<Arc<dyn Fn(String, String) + Send + Sync>>,
}

#[derive(Clone)]
pub struct Network(Arc<Inner>);

impl Network {
    pub fn new(home: PathBuf, voices: Arc<Voices>, peers: Reader, relay: RelayHandle) -> Self {
        let network = Self(Arc::new(Inner {
            home,
            voices,
            peers,
            relay: relay.clone(),
            parts: Mutex::new(PeerMailParts::default()),
            incoming: Mutex::new(HashMap::new()),
            stopping: Mutex::new(HashSet::new()),
            outgoing: Mutex::new(HashMap::new()),
            journal: Mutex::new(None),
            away: Mutex::new(HashMap::new()),
            letters: Mutex::new(None),
            letters_disk: Mutex::new(()),
            work: Mutex::new(HashSet::new()),
            work_journal: Mutex::new(()),
            memory: Mutex::new(()),
            remembered: Mutex::new(HashMap::new()),
            last_memory: std::sync::atomic::AtomicI64::new(0),
            notes: std::sync::OnceLock::new(),
        }));
        let weak = Arc::downgrade(&network.0);
        // No peer task is started until an authenticated group mail arrives.
        relay.receive_peer_mail(Arc::new(move |key, envelope| {
            if let Some(inner) = weak.upgrade() {
                Network(inner).received(key, envelope);
            }
        }));
        if !network.pending_letters().is_empty() {
            network.follow_letters();
        }
        network.resume_kept_work();
        network
    }

    pub fn bots(&self) -> Vec<PeerBot> {
        let view = self.0.peers.view();
        view.roster
            .members
            .iter()
            .flat_map(|computer| {
                let takes = view.advertises(&computer.key, kuvo_peers::GROUPS_TAKEN);
                let own = view.advertises(&computer.key, kuvo_peers::GROUPS_OWN_TURNS);
                view.told_agents(&computer.key)
                    .into_iter()
                    .filter(|agent| agent.kind == AgentKind::Bot)
                    .filter_map(move |agent| {
                        Some(PeerBot {
                            id: agent.id?,
                            name: agent.name,
                            job: agent.about.unwrap_or_default(),
                            session: agent.session,
                            look: agent.look.and_then(|look| serde_json::to_value(look).ok()),
                            computer: computer.name.clone(),
                            key: computer.key,
                            takes_groups: takes,
                            own_turns: own,
                        })
                    })
            })
            .collect()
    }
    pub fn bot(&self, id: &str) -> Option<PeerBot> {
        self.bots().into_iter().find(|bot| bot.id == id)
    }

    /// Where lines for groups hosted here, sent by their members' computers, go.
    pub fn on_note(&self, take: Arc<dyn Fn(String, String) + Send + Sync>) {
        let _ = self.0.notes.set(take);
    }

    /// A line for group `chat` on its host `key`.
    pub async fn send_note(&self, key: ComputerKey, chat: String, text: String) -> bool {
        self.send(key, Mail::Note { chat, text }).await
    }

    async fn send(&self, key: ComputerKey, mail: Mail) -> bool {
        self.send_letter(key, mail, None).await
    }
    async fn send_letter(&self, key: ComputerKey, mail: Mail, id: Option<&str>) -> bool {
        let view = self.0.peers.view();
        let Some(host) = view.roster.member(&key).and_then(|member| member.host()) else {
            return false;
        };
        let Ok(value) = serde_json::to_value(mail) else {
            return false;
        };
        let Some(frames) = peer_mails(value, now(), id) else {
            return false;
        };
        for envelope in frames {
            if self
                .0
                .relay
                .sender
                .mail(host.clone(), envelope)
                .await
                .is_err()
            {
                return false;
            }
        }
        true
    }
    fn say(&self, key: ComputerKey, mail: Mail) {
        let network = self.clone();
        tokio::spawn(async move {
            network.send(key, mail).await;
        });
    }

    fn received(&self, key: ComputerKey, envelope: &kuvo_wire::mail::Envelope) {
        if self.0.peers.view().roster.member(&key).is_none() {
            return;
        }
        let from = kuvo_wire::keys::encode(&key);
        if let Some(receipt) = envelope.0.get("delivered") {
            if let Some(id) = receipt
                .get("id")
                .and_then(Value::as_str)
                .filter(|id| valid_letter(id))
            {
                let Ok(_guard) = self.0.letters_disk.lock() else {
                    return;
                };
                let file = self.letter_file(id);
                if let Some(letter) = read_letter(&file)
                    && letter.peer == from
                    && (receipt["ok"] == true || receipt["retry"] != true)
                {
                    if let Err(error) = kuvo_store::files::remove_file_synced(&file) {
                        eprintln!("Kuvo could not retire group mail: {error}");
                    }
                }
            }
            return;
        }
        let value = self
            .0
            .parts
            .lock()
            .ok()
            .and_then(|mut parts| parts.take_with_id(&from, envelope));
        let Some((value, letter)) = value else {
            return;
        };
        if letter.as_ref().is_some_and(|id| !valid_letter(id)) {
            return;
        }
        let Ok(mail) = serde_json::from_value::<Mail>(value) else {
            return;
        };
        if let Ok(mut away) = self.0.away.lock() {
            away.remove(&key);
        }
        match mail {
            Mail::State { ref id, .. } | Mail::Result { ref id, .. } => {
                let send = self.0.outgoing.lock().ok().and_then(|out| {
                    out.get(id)
                        .filter(|out| out.host == key)
                        .map(|out| out.answer.clone())
                });
                if let Some(send) = send {
                    let _ = send.try_send(mail);
                }
            }
            Mail::Turn { turn } => self.take_turn(key, turn),
            Mail::Stop { id } => self.take_stop(key, id, letter),
            Mail::Settled { id, posted } => {
                if valid_turn_id(&id) {
                    let network = self.clone();
                    tokio::spawn(async move {
                        let result = network.take_settled(key, &id, posted).await;
                        if let Err(error) = &result {
                            eprintln!("Kuvo could not settle a group answer: {error}");
                        }
                        network.receipt(key, letter, result.is_ok()).await;
                    });
                }
            }
            Mail::Posted { id, posted } => self.take_posted(key, &id, posted),
            Mail::Note { chat, text } => {
                // (Short, for a group hosted here; the runner refuses one it doesn't run.)
                if group_id(&chat) && !text.trim().is_empty() && text.chars().count() <= 300
                    && let Some(take) = self.0.notes.get()
                {
                    take(chat, text);
                }
            }
            Mail::Work { work } => self.take_work(key, work, letter, false),
            Mail::Held { ref task, .. } => {
                // Held is live progress, sent without a letter; it carries no
                // durable receipt obligation.
                let send = self.0.outgoing.lock().ok().and_then(|out| {
                    out.get(task).filter(|out| out.host == key).map(|out| out.answer.clone())
                });
                if let Some(send) = send {
                    let _ = send.try_send(mail);
                }
            }
            Mail::Report { ref task, ref chat, .. } => {
                if !valid_letter(task) || !group_id(chat) { return; }
                let network = self.clone();
                let task = task.clone();
                tokio::spawn(async move {
                    // The receipt retires the peer's outbox. Keep the terminal
                    // result independently of the actor mailbox first; the
                    // actor replays it by task ID after any failed transcript save.
                    let save = network.clone();
                    let report = mail.clone();
                    let ok = tokio::task::spawn_blocking(move || save.keep_report(key, &report))
                        .await.is_ok_and(|result| result.is_ok());
                    if ok {
                        let send = network.0.outgoing.lock().ok().and_then(|out| {
                            out.get(&task).filter(|out| out.host == key).map(|out| out.answer.clone())
                        });
                        if let Some(send) = send { let _ = send.try_send(mail); }
                    }
                    network.receipt(key, letter, ok).await;
                });
            }
            Mail::Memory { memory } => {
                let network = self.clone();
                tokio::spawn(async move {
                    let ok = network.take_memory(key, memory).await.is_ok();
                    network.receipt(key, letter, ok).await;
                });
            }
            Mail::Drop {
                seat, bot, chat, ..
            } => {
                let network = self.clone();
                if group_id(&chat) && bot_id(&bot) {
                    tokio::spawn(async move {
                        let ok = network.0.voices.retire(&seat, &chat, &bot).await.is_ok();
                        network.receipt(key, letter, ok).await;
                    });
                }
            }
        }
    }

    pub fn durable_turns(&self, host: ComputerKey) -> bool {
        self.0.peers.view().advertises(&host, kuvo_peers::GROUPS_DURABLE_TURNS)
    }

    pub fn stop_turn(&self, host: ComputerKey, turn: &Turn) -> io::Result<()> {
        let mail = Mail::Stop { id: turn.id.clone() };
        if turn.recoverable {
            // Stable letter identity across a crash between publication of
            // the outbox and retirement of the owner's stop intent.
            let id = format!("stop-{}", turn.id);
            self.durable_letter(host, mail, id)?;
        } else {
            // Older peers don't acknowledge group Stop mail.
            self.say(host, mail);
        }
        Ok(())
    }

    pub fn settled(&self, host: ComputerKey, id: String, posted: Option<Posted>) -> io::Result<()> {
        let letter = format!("settled-{id}");
        self.durable_letter(host, Mail::Settled { id, posted }, letter)
    }

    async fn take_settled(&self, host: ComputerKey, id: &str, posted: Option<Posted>) -> io::Result<()> {
        let Some(record) = self.kept(id)? else {
            // A duplicate receipt may arrive after the peer already aged out
            // an acknowledged result. No result is created by settlement.
            return Ok(());
        };
        if record.host != kuvo_wire::keys::encode(&host) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        if record.settled {
            return Ok(());
        }
        if record.ended.is_none() {
            return Err(io::Error::other("The group turn has not ended."));
        }
        if let Some(posted) = posted {
            self.apply_posted(host, id, posted).await?;
        }
        self.keep(id, host, |record| record.settled = true)
    }

    /// The host's one outstanding turn. The same turn id is retried; a reply
    /// from a different authenticated computer is never taken. A bot busy with
    /// something else answers when that ends: its computer's heartbeat keeps it.
    pub async fn turn(
        &self,
        host: ComputerKey,
        turn: Turn,
        sent: i64,
        recovering: bool,
        cancel: &CancellationToken,
        state: impl Fn(State),
    ) -> io::Result<Answer> {
        if !turn.recoverable && !recovering && self
            .0
            .away
            .lock()
            .ok()
            .is_some_and(|away| away.get(&host).is_some_and(|at| now() - at < 5 * 60_000))
        {
            return Err(io::Error::other("Its computer can’t be reached now."));
        }
        // An old receiver forgets IDs after a day. Replaying beyond that
        // horizon could ask its bot a second time; report instead of guessing.
        let expired = || {
            let legacy = !turn.recoverable
                || self.0.peers.view().lacks(&host, kuvo_peers::GROUPS_DURABLE_TURNS);
            legacy && now().saturating_sub(sent) >= TURN_KEPT
        };
        // After the old dedup window, wait for a positive capability
        // announcement before transmitting. An absent announcement during
        // startup isn't proof that the peer still supports the new protocol.
        let may_send = || now().saturating_sub(sent) < TURN_KEPT
            || self.durable_turns(host);
        if expired() {
            return Err(io::Error::other("The earlier turn can no longer be recovered from that computer."));
        }
        if !fits(&turn) {
            return Err(io::Error::other(
                "The chat is too long to send to its computer.",
            ));
        }
        let id = turn.id.clone();
        let (answer, mut replies) = mpsc::channel(32);
        self.0
            .outgoing
            .lock()
            .map_err(|_| io::Error::other("Group turns unavailable"))?
            .insert(id.clone(), Outbound { host, answer: answer.clone() });
        let result = async {
            if may_send() {
                self.send(host, Mail::Turn { turn: turn.clone() }).await;
            }
            let mut heard = tokio::time::Instant::now();
            let mut retry = tokio::time::interval(RETRY);
            retry.tick().await;
            loop {
                tokio::select! {
                    _ = cancel.cancelled() => {
                        // Detaching the local follower is not a Stop. The
                        // owner's explicitly committed cancellation sends that mail.
                        return Err(io::ErrorKind::Interrupted.into());
                    }
                    _ = retry.tick() => {
                        if expired() {
                            return Err(io::Error::other("The earlier turn can no longer be recovered from that computer."));
                        }
                        if !turn.recoverable && !recovering && heard.elapsed() >= AWAY {
                            if let Ok(mut away) = self.0.away.lock() { away.insert(host, now()); }
                            self.say(host, Mail::Stop { id: id.clone() });
                            return Err(io::Error::other("Its computer can’t be reached now."));
                        }
                        if may_send() {
                            self.send(host, Mail::Turn { turn: turn.clone() }).await;
                        }
                    }
                    reply = replies.recv() => {
                        let Some(reply) = reply else { return Err(io::ErrorKind::BrokenPipe.into()); };
                        heard = tokio::time::Instant::now();
                        match reply {
                            Mail::State { state: next, .. } => state(next),
                            Mail::Result { result, .. } => return Ok(result),
                            _ => (),
                        }
                    }
                }
            }
        }
        .await;
        if let Ok(mut outgoing) = self.0.outgoing.lock()
            && outgoing.get(&id).is_some_and(|out| out.answer.same_channel(&answer))
        {
            outgoing.remove(&id);
        }
        result
    }

    /// Tells the home of turn `id`'s bot that its answer was posted. Once only: a lost word leaves
    /// the answer unmarked, nothing more.
    pub fn posted(&self, key: ComputerKey, id: String, posted: Posted) {
        self.say(key, Mail::Posted { id, posted });
    }

    /// The answer to turn `id`, which `host` asked of a bot here, marked as posted in its
    /// conversation.
    fn take_posted(&self, host: ComputerKey, id: &str, posted: Posted) {
        let (network, id) = (self.clone(), id.to_owned());
        tokio::spawn(async move {
            if let Err(error) = network.apply_posted(host, &id, posted).await {
                eprintln!("Kuvo could not mark a group answer as posted: {error}");
            }
        });
    }

    async fn apply_posted(&self, host: ComputerKey, id: &str, posted: Posted) -> io::Result<()> {
        if !valid_turn_id(id) || !group_id(&posted.group) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        if let Some(KeptTurn { bot: Some(bot), session, rows, .. }) = self.kept(id)?
            .filter(|kept| kept.host == kuvo_wire::keys::encode(&host))
        {
            self.0.voices.posted_in(&bot, session.as_deref(), &rows, posted).await?;
        }
        Ok(())
    }

    pub fn drop_seat(&self, key: ComputerKey, seat: String, bot: String, chat: String) {
        let _ = self.durable(
            key,
            Mail::Drop {
                seat,
                agents: true,
                bot,
                chat,
            },
        );
    }

    fn report_file(&self, key: ComputerKey, chat: &str, task: &str) -> PathBuf {
        self.0.home.join("groups/peer-reports").join(chat)
            .join(format!("{}-{task}.json", hex::encode(key)))
    }

    fn keep_report(&self, key: ComputerKey, mail: &Mail) -> io::Result<()> {
        let Mail::Report { chat, task, .. } = mail else { return Err(io::ErrorKind::InvalidInput.into()) };
        // Both names are validated before entering the blocking worker.
        let _guard = self.0.work_journal.lock().map_err(|_| io::Error::other("Group work unavailable"))?;
        let path = self.report_file(key, chat, task);
        let bytes = serde_json::to_vec(mail)?;
        // Only accept a report for work durably assigned to this peer. A
        // duplicate of an already kept report can still retire its sender.
        if kuvo_store::files::read(&path)?.is_none() {
            let group = super::store::Store::new(&self.0.home).read(chat)?
                .ok_or(io::ErrorKind::NotFound)?;
            let Mail::Report { wrap_up, .. } = mail else { unreachable!() };
            let expected = format!("peer:{}", kuvo_wire::keys::encode(&key));
            let part = group.messages.iter().filter(|m| m.id == *wrap_up)
                .flat_map(|m| m.tasks.iter().flatten())
                .find(|part| part.id == *task && part.prompt.as_deref() == Some(expected.as_str()))
                .ok_or_else(|| io::Error::other("Report does not match assigned group work"))?;
            if matches!(part.state, super::store::TaskState::Done | super::store::TaskState::Failed) {
                // A replay after actor commit and spool retirement needs no
                // new spool. Re-seal the terminal transcript before receipt.
                return kuvo_store::files::seal_file(&self.0.home.join("groups").join(chat).join("messages.json"));
            }
            if group.record.status != super::store::Status::Active || group.record.restore_review {
                return Err(io::Error::other("Group work is held here"));
            }
        }
        match kuvo_store::files::write_new(&path, &bytes) {
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                if kuvo_store::files::read(&path)?.as_deref() != Some(bytes.as_slice()) {
                    return Err(io::Error::other("Conflicting group work report"));
                }
                kuvo_store::files::seal_file(&path)
            }
            result => result,
        }
    }

    pub(super) fn retire_report(&self, key: ComputerKey, chat: &str, task: &str) -> io::Result<()> {
        let _guard = self.0.work_journal.lock().map_err(|_| io::Error::other("Group work unavailable"))?;
        kuvo_store::files::remove_file_synced(&self.report_file(key, chat, task))
    }

    async fn saved_report(&self, key: ComputerKey, work: &WorkGiven) -> io::Result<Option<Answer>> {
        let network = self.clone();
        let work = work.clone();
        tokio::task::spawn_blocking(move || network.read_report(key, &work))
            .await.map_err(io::Error::other)
            .and_then(|result| result)
            .map_err(|error| io::Error::other(ReportStorageError(error)))
    }

    fn read_report(&self, key: ComputerKey, work: &WorkGiven) -> io::Result<Option<Answer>> {
        let _guard = self.0.work_journal.lock().map_err(|_| io::Error::other("Group work unavailable"))?;
        let path = self.report_file(key, &work.chat, &work.task);
        let Some(bytes) = kuvo_store::files::read(&path)? else {
            return Ok(None);
        };
        kuvo_store::files::seal_file(&path)?;
        match serde_json::from_slice(&bytes)? {
            Mail::Report { chat, wrap_up, task, result } if chat == work.chat && wrap_up == work.wrap_up && task == work.task => Ok(Some(result)),
            _ => Err(io::Error::other("Invalid saved group work report")),
        }
    }

    pub async fn work(
        &self,
        key: ComputerKey,
        work: WorkGiven,
        cancel: &CancellationToken,
        held: impl Fn(bool),
    ) -> io::Result<Said> {
        let id = work.task.clone();
        let (answer, mut replies) = mpsc::channel(16);
        self.0
            .outgoing
            .lock()
            .map_err(|_| io::Error::other("Group work unavailable"))?
            .insert(id.clone(), Outbound { host: key, answer: answer.clone() });
        let result=async{
            if let Some(result) = self.saved_report(key, &work).await? { return result.said(); }
            self.durable(key,Mail::Work{work:work.clone()}).map_err(|error| io::Error::other(ReportStorageError(error)))?;
            let mut retry=tokio::time::interval(Duration::from_secs(60));retry.tick().await;
            loop {
                if let Some(result) = self.saved_report(key, &work).await? { return result.said(); }
                tokio::select!{
                _=cancel.cancelled()=>return Err(io::ErrorKind::Interrupted.into()),
                _=retry.tick()=>{self.send(key,Mail::Work{work:work.clone()}).await;},
                reply=replies.recv()=>match reply{
                    Some(Mail::Held{chat,wrap_up,stopped,..}) if chat==work.chat&&wrap_up==work.wrap_up=>held(stopped),
                    Some(Mail::Report{chat,wrap_up,result,..}) if chat==work.chat&&wrap_up==work.wrap_up=>return result.said(),
                    None=>return Err(io::Error::other(ReportStorageError(io::ErrorKind::BrokenPipe.into()))),_=>(),
                }
            }}
        }.await;
        if let Ok(mut outgoing) = self.0.outgoing.lock()
            && outgoing.get(&id).is_some_and(|out| out.answer.same_channel(&answer))
        {
            outgoing.remove(&id);
        }
        result
    }
    fn change_work<T>(
        &self,
        change: impl FnOnce(&mut BTreeMap<String, KeptWork>) -> T,
    ) -> io::Result<T> {
        let _lock = self
            .0
            .work_journal
            .lock()
            .map_err(|_| io::Error::other("Group work unavailable"))?;
        let file = self.0.home.join("groups/peer-work.json");
        let mut all: BTreeMap<String, KeptWork> = match kuvo_store::files::read(&file)? {
            Some(bytes) => serde_json::from_slice(&bytes)?,
            None => BTreeMap::new(),
        };
        let result = change(&mut all);
        kuvo_store::files::write_secret(&file, &serde_json::to_vec_pretty(&all)?)?;
        Ok(result)
    }
    /// Already admitted work is an obligation even if the group host is
    /// offline. There is no idle worker: only saved unfinished parts spawn.
    fn resume_kept_work(&self) {
        let file = self.0.home.join("groups/peer-work.json");
        let Ok(Some(bytes)) = kuvo_store::files::read(&file) else {
            return;
        };
        let Ok(all) = serde_json::from_slice::<BTreeMap<String, KeptWork>>(&bytes) else {
            return;
        };
        for (task, work) in all {
            if work.done == Some(true) {
                continue;
            }
            let Some(key) = kuvo_wire::keys::decode_exact(&work.host) else {
                continue;
            };
            self.take_work(
                key,
                WorkGiven {
                    user_started: false,
                    task,
                    chat: work.chat,
                    wrap_up: work.wrap_up,
                    bot: work.bot,
                    started: work.started,
                    text: String::new(),
                    name: None,
                },
                None,
                true,
            );
        }
    }
    fn take_work(
        &self,
        key: ComputerKey,
        work: WorkGiven,
        letter: Option<String>,
        recovering: bool,
    ) {
        if !group_id(&work.chat) || !bot_id(&work.bot) || !valid_letter(&work.task) {
            return;
        }
        let network = self.clone();
        tokio::spawn(async move {
            let id = work.task.clone();
            let from = work.from();
            let host = kuvo_wire::keys::encode(&key);
            let known = network.change_work(|all| all.get(&id).cloned());
            let Ok(known) = known else {
                network.receipt(key, letter, false).await;
                return;
            };
            if recovering && known.is_none() {
                return;
            }
            if known.as_ref().is_some_and(|kept| {
                kept.host != host || kept.chat != work.chat || kept.bot != work.bot
            }) {
                return;
            }
            if let Some(result) = known.as_ref().and_then(|kept| kept.result.clone()) {
                let ok = network.durable(
                    key,
                    Mail::Report {
                        task: id,
                        wrap_up: work.wrap_up,
                        chat: work.chat,
                        result,
                    },
                ).is_ok();
                network.receipt(key, letter, ok).await;
                return;
            }
            let Some(true) = network
                .0
                .work
                .lock()
                .ok()
                .map(|mut active| active.insert(id.clone()))
            else {
                network.receipt(key, letter, false).await;
                return;
            };
            let mut kept = known.unwrap_or(KeptWork {
                host,
                chat: work.chat.clone(),
                wrap_up: work.wrap_up.clone(),
                bot: work.bot.clone(),
                started: work.started,
                prompt: None,
                sent: Some(false),
                done: None,
                result: None,
                finished: None,
            });
            let result = async {
                let mut send = kept.prompt.is_none() || kept.sent == Some(false);
                if recovering && send {
                    // The resident may have died between durable prompt
                    // admission and recording that the prompt was sent.
                    // Follow it if it is present; never invent a new prompt.
                    if let Some(prompt) = kept.prompt.as_deref()
                        && network.0.voices.has_prompt(&work.bot, prompt).await?
                    {
                        kept.sent = Some(true);
                        send = false;
                    } else {
                        return Err(io::Error::other(
                            "Kuvo Code stopped before it reached the bot",
                        ));
                    }
                }
                let prompt = match kept.prompt.clone() {
                    Some(prompt) => prompt,
                    None => network.0.voices.message_id()?,
                };
                kept.prompt = Some(prompt.clone());
                network.change_work(|all| all.insert(id.clone(), kept.clone()))?;
                network.receipt(key, letter, true).await;
                if send {
                    if !work.user_started {
                        return Err(io::Error::other("Start this work from the group chat first."));
                    }
                    let told = Told {
                        from,
                        text: work.text,
                        card: None,
                        // (Its part is the group's work: what it asks you doing it shows in the group.)
                        group: Some(work.chat.clone()),
                        handout_members: None,
                    };
                    network.0.voices.tell(&work.bot, &prompt, told).await?;
                    kept.sent = Some(true);
                    network.change_work(|all| all.insert(id.clone(), kept.clone()))?;
                }
                let sender = network.clone();
                let (task, wrap_up, chat) = (id.clone(), work.wrap_up.clone(), work.chat.clone());
                let held = Watch::new(move |progress| {
                    if let Progress::Stopped(stopped) = progress {
                        let held = Mail::Held {
                            task: task.clone(),
                            wrap_up: wrap_up.clone(),
                            chat: chat.clone(),
                            stopped,
                        };
                        sender.say(key, held);
                    }
                });
                network
                    .0
                    .voices
                    .follow(&work.bot, &prompt, &CancellationToken::new(), Some(held))
                    .await
            }
            .await;
            let answer = match result {
                Ok(said) => Answer::success(Said {
                    text: cut(said.text, REPORT_LIMIT),
                    error: said.error,
                    passed: said.passed,
                    ..Said::default()
                }),
                Err(error) => Answer::failed(cut(error.to_string(), 2000)),
            };
            kept.done = Some(true);
            kept.result = Some(answer.clone());
            // Keep the full timestamp string in the record.
            kept.finished = Some(jiff::Timestamp::now().to_string());
            if network
                .change_work(|all| all.insert(id.clone(), kept))
                .is_ok()
            {
                let _ = network.durable(
                    key,
                    Mail::Report {
                        task: id.clone(),
                        wrap_up: work.wrap_up,
                        chat: work.chat,
                        result: answer,
                    },
                );
            }
            if let Ok(mut active) = network.0.work.lock() {
                active.remove(&id);
            }
        });
    }
    pub fn forget_memory(&self, key: ComputerKey, bot: &str, chat: &str) -> io::Result<()> {
        self.remember(
            key,
            MemoryGiven {
                chat: chat.into(),
                bot: bot.into(),
                at: None,
                forget: Some(true),
                name: None,
                others: None,
                recap: None,
                transcript: None,
                time: None,
            },
        )
    }
    pub fn remember(&self, key: ComputerKey, mut memory: MemoryGiven) -> io::Result<()> {
        let identity = (key, memory.bot.clone(), memory.chat.clone());
        use sha2::{Digest, Sha256};
        let value: [u8; 32] = Sha256::digest(serde_json::to_vec(&memory)?).into();
        let mut remembered = self
            .0
            .remembered
            .lock()
            .map_err(|_| io::Error::other("Group memory unavailable"))?;
        if remembered.get(&identity) == Some(&value) {
            return Ok(());
        }
        use std::sync::atomic::Ordering;
        let clock = &self.0.last_memory;
        let mut at = clock.load(Ordering::Relaxed);
        loop {
            let next = now().max(at.saturating_add(1));
            match clock.compare_exchange_weak(at, next, Ordering::Relaxed, Ordering::Relaxed) {
                Ok(_) => {
                    memory.at = Some(next);
                    break;
                }
                Err(previous) => at = previous,
            }
        }

        if let Some(text) = memory.transcript.take() {
            memory.transcript = Some(cut(text, 400_000));
        }
        self.durable(key, Mail::Memory { memory })?;
        remembered.insert(identity, value);
        Ok(())
    }
    async fn take_memory(&self, key: ComputerKey, memory: MemoryGiven) -> io::Result<()> {
        use crate::bots::here::BotHere;
        if !group_id(&memory.chat) || !bot_id(&memory.bot) {
            return Ok(());
        }
        let Some(bot) = BotHere::read(&self.0.home.join("bots"), &memory.bot) else {
            return Ok(());
        };
        let from = kuvo_wire::keys::encode(&key);
        let entry = format!("{from}/{}", memory.chat);
        let file = bot
            .folder
            .join("groups")
            .join(format!("{}-{}.md", &from[..8], memory.chat));
        {
            let _lock = self
                .0
                .memory
                .lock()
                .map_err(|_| io::Error::other("Group memory unavailable"))?;
            let record = self.0.home.join("groups/peer-memory.json");
            let mut all: BTreeMap<String, BTreeMap<String, Value>> =
                match kuvo_store::files::read(&record)? {
                    Some(bytes) => serde_json::from_slice(&bytes)?,
                    None => BTreeMap::new(),
                };
            let entries = all.entry(memory.bot.clone()).or_default();
            if memory.at.is_some_and(|at| {
                entries
                    .get(&entry)
                    .and_then(|e| e["at"].as_i64())
                    .is_some_and(|prior| at <= prior)
            }) {
                return Ok(());
            }
            if memory.forget == Some(true) {
                match std::fs::remove_file(&file) {
                    Ok(()) => (),
                    Err(error) if error.kind() == io::ErrorKind::NotFound => (),
                    Err(error) => return Err(error),
                }
                // Keep the full timestamp string for the memory record.
                entries.insert(entry,json!({"forgotten":true,"at":memory.at,"time":jiff::Timestamp::now().to_string()}));
            } else {
                kuvo_store::files::write_secret(
                    &file,
                    memory.transcript.unwrap_or_default().as_bytes(),
                )?;
                // Use the full timestamp string when the sender has not provided one.
                entries.insert(entry,json!({"name":memory.name.unwrap_or_default(),"with":memory.others.unwrap_or_default(),"recap":memory.recap.unwrap_or_default(),"file":file,"time":memory.time.unwrap_or_else(||jiff::Timestamp::now().to_string()),"at":memory.at}));
            }
            kuvo_store::files::write_secret(&record, &serde_json::to_vec_pretty(&all)?)?;
        }
        let store = super::store::Store::new(&self.0.home);
        let kept = store
            .ids()
            .into_iter()
            .filter_map(|id| store.read(&id).ok().flatten())
            .collect::<Vec<_>>();
        let refs = kept.iter().collect::<Vec<_>>();
        let names = super::view::members(&self.0.home, Some(self))
            .into_iter()
            .map(|m| (m.id, m.name))
            .collect();
        let settings = super::settings::Settings::read(&self.0.home).unwrap_or_default();
        let zone = settings.zone(None);
        let clock = super::memory::Clock::new(&zone, settings.locale.as_deref());
        let text = super::memory::remember(&bot, &refs, &names, &clock)?;
        self.0.voices.remember(&memory.bot, text).await
    }
    fn letter_file(&self, id: &str) -> PathBuf {
        self.0
            .home
            .join("run/outbox/sending")
            .join(format!("{id}.json"))
    }
    fn durable(&self, key: ComputerKey, mail: Mail) -> io::Result<()> {
        self.durable_letter(key, mail, turn_id()?)
    }

    fn durable_letter(&self, key: ComputerKey, mail: Mail, id: String) -> io::Result<()> {
        if !valid_letter(&id) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let letter = Letter {
            peer: kuvo_wire::keys::encode(&key),
            mail,
            at: now(),
            aged: 0,
        };
        if wire_size(&letter.mail) > MAIL_LIMIT {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        {
            let _guard = self
                .0
                .letters_disk
                .lock()
                .map_err(|_| io::Error::other("Group mail unavailable"))?;
            let file = self.letter_file(&id);
            if let Some(bytes) = kuvo_store::files::read(&file)? {
                let existing: Letter = serde_json::from_slice(&bytes)?;
                if existing.peer != letter.peer
                    || serde_json::to_value(&existing.mail)? != serde_json::to_value(&letter.mail)?
                {
                    return Err(io::Error::other("That group mail ID already names another letter."));
                }
                kuvo_store::files::seal_file(&file)?;
            } else {
                kuvo_store::files::write_secret(&file, &serde_json::to_vec(&letter)?)?;
            }
            if let Mail::Memory { memory } = &letter.mail {
                for (prior, old) in self.pending_letters() {
                    if prior != id
                        && old.peer == letter.peer
                        && matches!(old.mail,Mail::Memory{memory:other} if other.bot==memory.bot&&other.chat==memory.chat)
                    {
                        let _ = std::fs::remove_file(self.letter_file(&prior));
                    }
                }
            }
        }
        let network = self.clone();
        tokio::spawn(async move {
            network.send_letter(key, letter.mail, Some(&id)).await;
        });
        self.follow_letters();
        Ok(())
    }
    fn pending_letters(&self) -> Vec<(String, Letter)> {
        std::fs::read_dir(self.0.home.join("run/outbox/sending"))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| {
                let file = entry.path();
                let id = file.file_stem()?.to_str()?;
                if !valid_letter(id) {
                    return None;
                }
                Some((id.into(), read_letter(&file)?))
            })
            .collect()
    }
    pub fn follow_letters(&self) {
        let Ok(mut slot) = self.0.letters.lock() else {
            return;
        };
        if slot.as_ref().is_some_and(|task| !task.is_finished()) {
            return;
        }
        let weak = Arc::downgrade(&self.0);
        *slot = Some(tokio::spawn(async move {
            let mut last = tokio::time::Instant::now();
            loop {
                let Some(inner) = weak.upgrade() else {
                    break;
                };
                let network = Network(inner);
                let mut pending = false;
                let mut pending_stop = false;
                let step = last.elapsed().min(Duration::from_secs(300)).as_millis() as i64;
                last = tokio::time::Instant::now();
                let view = network.0.peers.view();
                let ready = {
                    let Ok(_guard) = network.0.letters_disk.lock() else {
                        break;
                    };
                    let mut ready = vec![];
                    for (id, mut letter) in network.pending_letters() {
                        let Some(key) = kuvo_wire::keys::decode_exact::<32>(&letter.peer) else {
                            continue;
                        };
                        if view.roster.member(&key).is_none() {
                            continue;
                        }
                        pending_stop |= matches!(&letter.mail, Mail::Stop { .. } | Mail::Settled { .. });
                        if view.relay_connected {
                            letter.aged += step;
                            // A report or work part still remembered by the group remains
                            // an obligation; a fresh retry period starts instead of losing it.
                            if letter.aged >= 2 * TURN_KEPT {
                                letter.aged = 0;
                            }
                            if let Ok(bytes) = serde_json::to_vec(&letter) {
                                let _ = kuvo_store::files::write_secret(
                                    &network.letter_file(&id),
                                    &bytes,
                                );
                            }
                            ready.push((id, key, letter.mail));
                        }
                        pending = true;
                    }
                    ready
                };
                for (id, key, mail) in ready {
                    network.send_letter(key, mail, Some(&id)).await;
                }
                if !pending {
                    if let Ok(mut slot) = network.0.letters.lock() {
                        if network.pending_letters().iter().all(|(_, letter)| {
                            kuvo_wire::keys::decode_exact::<32>(&letter.peer)
                                .is_none_or(|key| view.roster.member(&key).is_none())
                        }) {
                            *slot = None;
                            break;
                        }
                    }
                }
                drop(network);
                tokio::time::sleep(if pending_stop { RETRY } else { Duration::from_secs(60) }).await;
            }
        }));
    }
    async fn receipt(&self, key: ComputerKey, id: Option<String>, ok: bool) {
        let Some(id) = id else {
            return;
        };
        let Some(host) = self
            .0
            .peers
            .view()
            .roster
            .member(&key)
            .and_then(|member| member.host())
        else {
            return;
        };
        let envelope = kuvo_wire::mail::Envelope(
            [
                ("delivered".into(), json!({"id":id,"ok":ok,"retry":!ok})),
                ("at".into(), now().into()),
            ]
            .into_iter()
            .collect(),
        );
        let _ = self.0.relay.sender.mail(host, envelope).await;
    }

    fn kept(&self, id: &str) -> io::Result<Option<KeptTurn>> {
        self.with_journal(|all| all.get(id).cloned(), false)
    }
    fn keep<T>(
        &self,
        id: &str,
        host: ComputerKey,
        change: impl FnOnce(&mut KeptTurn) -> T,
    ) -> io::Result<T> {
        self.with_journal(
            |all| {
                let record = all.entry(id.into()).or_insert_with(|| KeptTurn {
                    host: kuvo_wire::keys::encode(&host),
                    at: now(),
                    bot: None,
                    session: None,
                    prompt: None,
                    sent: None,
                    result: None,
                    ended: None,
                    rows: Vec::new(),
                    recoverable: false,
                    settled: false,
                    stop_requested: false,
                });
                if record.host != kuvo_wire::keys::encode(&host) {
                    return Err(io::ErrorKind::PermissionDenied.into());
                }
                Ok(change(record))
            },
            true,
        )?
    }
    fn with_journal<T>(
        &self,
        change: impl FnOnce(&mut BTreeMap<String, KeptTurn>) -> T,
        save: bool,
    ) -> io::Result<T> {
        let file = self.0.home.join("groups/peer-turns.json");
        let mut journal = self
            .0
            .journal
            .lock()
            .map_err(|_| io::Error::other("Group turn records unavailable"))?;
        if journal.is_none() {
            *journal = Some(match kuvo_store::files::read(&file)? {
                Some(bytes) => {
                    let all = serde_json::from_slice(&bytes)?;
                    kuvo_store::files::seal_file(&file)?;
                    all
                },
                None => BTreeMap::new(),
            });
        }
        let mut all = journal
            .as_ref()
            .ok_or_else(|| io::Error::other("Group turn records unavailable"))?.clone();
        let at = now();
        // Stop tombstones are tiny and also cover a Turn delivered after its
        // cancellation; never erase one and mistake that old ID for new work.
        all.retain(|_, record| record.stop_requested || (record.recoverable && !record.settled)
            || at.saturating_sub(record.ended.unwrap_or(record.at)) <= TURN_KEPT);
        for record in all.values_mut() {
            if (!record.stop_requested || record.settled) && (!record.recoverable || record.settled) && record
                .ended
                .is_some_and(|ended| at.saturating_sub(ended) > RESULT_KEPT)
            {
                record.result = None;
                record.bot = None;
                record.session = None;
                record.prompt = None;
                record.sent = None;
                record.rows.clear();
            }
        }
        let result = change(&mut all);
        if save {
            if let Err(error) = kuvo_store::files::write_secret(&file, &serde_json::to_vec_pretty(&all)?) {
                *journal = None;
                return Err(error);
            }
            *journal = Some(all);
        }
        Ok(result)
    }

    fn take_turn(&self, host: ComputerKey, turn: Turn) {
        if !valid_turn_id(&turn.id)
            || !group_id(&turn.chat.id)
            || !bot_id(&turn.bot)
            || turn.chat.members.len() > 64
            || wire_size(&Mail::Turn { turn: turn.clone() }) > MAIL_LIMIT
        {
            return;
        }
        let id = turn.id.clone();
        // Reserve the turn before launching any task, so a retransmission
        // cannot start a second model call.
        let cancel = CancellationToken::new();
        {
            let Ok(mut incoming) = self.0.incoming.lock() else {
                return;
            };
            if let Some(prior) = incoming.get(&id) {
                if prior.host == host {
                    for state in &prior.states {
                        self.say(
                            host,
                            Mail::State {
                                id: id.clone(),
                                state: state.clone(),
                            },
                        );
                    }
                }
                return;
            }
            incoming.insert(
                id.clone(),
                Inbound {
                    host,
                    cancel: cancel.clone(),
                    states: vec![State::Taken],
                    done: watch::channel(false).0,
                },
            );
        }
        let network = self.clone();
        tokio::spawn(async move {
            let prior = match network.kept(&id) {
                Ok(prior) => prior,
                Err(error) => {
                    eprintln!("Kuvo could not read a peer group turn: {error}");
                    network.finish_inbound(&id);
                    return;
                }
            };
            if let Some(prior) = &prior {
                if prior.host != kuvo_wire::keys::encode(&host) {
                    network.finish_inbound(&id);
                    return;
                }
                if prior.stop_requested {
                    network.send(host, Mail::Result {
                        id: id.clone(), result: Answer::failed("it was stopped.".into()),
                    }).await;
                    network.finish_inbound(&id);
                    return;
                }
                if prior.ended.is_some() {
                    if let Some(result) = prior.result.clone() {
                        network
                            .send(
                                host,
                                Mail::Result {
                                    id: id.clone(),
                                    result,
                                },
                            )
                            .await;
                    }
                    network.finish_inbound(&id);
                    return;
                }
            }
            network.state(host, &id, State::Taken);
            let result = network
                .run_inbound(host, &turn, prior, cancel.clone())
                .await;
            match result {
                Ok(mut said) => {
                    let rows = std::mem::take(&mut said.rows);
                    let result = fit_result(&id, Answer::success(said));
                    let mut stored = result.clone();
                    if stored.ok && !turn.recoverable {
                        stored.steps = Some(vec![]);
                    }
                    let kept = network.keep(&id, host, |record| {
                        if record.stop_requested { return false; }
                        record.ended = Some(now());
                        record.recoverable |= turn.recoverable;
                        record.result = Some(stored);
                        record.rows = rows;
                        true
                    });
                    if let Err(error) = kept.as_ref() {
                        eprintln!("Kuvo could not keep a peer group answer: {error}");
                    } else if matches!(kept, Ok(true)) && !cancel.is_cancelled() {
                        network
                            .send(
                                host,
                                Mail::Result {
                                    id: id.clone(),
                                    result,
                                },
                            )
                            .await;
                    }
                }
                Err(error) if error.get_ref().is_some_and(|error| error.is::<TurnStorageError>()) => {
                    eprintln!("Kuvo could not keep a peer group turn: {error}");
                }
                Err(error) => {
                    let result = Answer::failed(error.to_string());
                    let kept = network.keep(&id, host, |record| {
                        if record.stop_requested { return false; }
                        record.ended = Some(now());
                        record.recoverable |= turn.recoverable;
                        record.result = Some(result.clone());
                        true
                    });
                    if let Err(error) = kept.as_ref() {
                        eprintln!("Kuvo could not keep a peer group answer: {error}");
                    } else if matches!(kept, Ok(true)) && !cancel.is_cancelled() {
                        network
                            .send(
                                host,
                                Mail::Result {
                                    id: id.clone(),
                                    result,
                                },
                            )
                            .await;
                    }
                }
            }
            network.finish_inbound(&id);
        });
    }
    fn finish_inbound(&self, id: &str) {
        if let Ok(mut all) = self.0.incoming.lock()
            && let Some(inbound) = all.remove(id)
        {
            inbound.done.send_replace(true);
        }
    }
    fn state(&self, key: ComputerKey, id: &str, state: State) {
        if let Ok(mut all) = self.0.incoming.lock()
            && let Some(run) = all.get_mut(id)
        {
            if matches!(state, State::Activity { .. }) {
                run.states
                    .retain(|state| !matches!(state, State::Activity { .. }));
            }
            if !matches!(state, State::Working) {
                run.states.push(state.clone());
            }
        }
        self.say(
            key,
            Mail::State {
                id: id.into(),
                state,
            },
        );
    }

    /// The turn told to the bot's own conversation here, once, and its answer followed: a
    /// retried turn, or one asked again after a restart, follows the message already sent.
    async fn run_inbound(
        &self,
        host: ComputerKey,
        turn: &Turn,
        prior: Option<KeptTurn>,
        cancel: CancellationToken,
    ) -> io::Result<Said> {
        if cancel.is_cancelled() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let voices = &self.0.voices;
        let session = voices.session_of(&turn.bot)?;
        let resume = if let Some(prior) = prior {
            if prior.bot.as_deref().is_some_and(|bot| bot != turn.bot)
                || prior.session.as_deref().is_some_and(|previous| previous != session)
            {
                return Err(io::Error::other("Its conversation changed before this group turn could be recovered."));
            }
            if prior.session.is_none()
                && let Some(prompt) = prior.prompt.as_deref()
                && !voices.has_prompt_in(&turn.bot, Some(&session), prompt).await?
            {
                // Earlier journals didn't identify the conversation. A known
                // prompt proves the current one is the right one; absence
                // doesn't authorize sending it into a potentially reset bot.
                return Err(io::Error::other("The earlier group turn could not be found in its conversation."));
            }
            prior.prompt
        } else {
            None
        };
        let prompt = resume.clone().map_or_else(|| voices.message_id(), Ok)?;
        let reserved = self.keep(&turn.id, host, |record| {
            if record.stop_requested { return false; }
            record.bot = Some(turn.bot.clone());
            record.session = Some(session.clone());
            record.prompt = Some(prompt.clone());
            record.sent = Some(now());
            record.recoverable |= turn.recoverable;
            true
        }).map_err(|error| io::Error::other(TurnStorageError(error)))?;
        if !reserved || cancel.is_cancelled() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        if resume.is_none() || !voices.has_prompt_in(&turn.bot, Some(&session), &prompt).await? {
            // (An older owner sends the whole chat each turn, in a seat's budget: its end is told.
            // Goes with the releases that made seats.)
            let (text, card) = match &turn.card {
                Some(card) => (turn.text.clone(), card.clone()),
                None => (
                    super::rules::tail(&turn.text, super::rules::TOLD_BUDGET),
                    super::rules::tail(&turn.text, super::rules::CARD_MOST),
                ),
            };
            let told = Told {
                from: turn.chat.name.clone(),
                // COMPAT(2027-03-11): An older owner still asks its own separate split turn.
                // Its words suffice; don't offer the replacement hand-out in that turn.
                text: if turn.kind == Kind::Split {
                    text
                } else {
                    super::rules::told(&turn.bot, &turn.chat, &text)
                },
                card: Some(card),
                group: Some(turn.chat.id.clone()),
                handout_members: (matches!(turn.kind, Kind::Turn | Kind::WrapUp) && turn.chat.is_lead(&turn.bot))
                    .then(|| turn.chat.members.iter().map(|member| member.name.clone()).collect()),
            };
            voices.tell_in(&turn.bot, Some(&session), &prompt, told).await?;
        } else {
            voices.grouped_in(&turn.bot, Some(&session), &prompt, &turn.chat.id).await;
        }
        let events = self.clone();
        let id = turn.id.clone();
        let pace = Arc::new(Mutex::new(ActivityPace::default()));
        let wake = Arc::new(tokio::sync::Notify::new());
        let (pending, changed) = (pace.clone(), wake.clone());
        let watch = Watch::new(move |progress| match progress {
            Progress::Busy(busy) => {
                // (It has the message: what it was told is heard, an older owner hears too.)
                if !busy {
                    events.state(host, &id, State::Started);
                }
                events.state(host, &id, State::Busy { busy });
            }
            Progress::Stopped(stopped) => events.state(host, &id, State::Stopped { stopped }),
            Progress::Activity(activity) => {
                let ready = pending
                    .lock()
                    .ok()
                    .and_then(|mut pace| pace.offer(activity, tokio::time::Instant::now()));
                if let Some(activity) = ready {
                    events.state(host, &id, State::Activity { by_kind: true, activity });
                } else {
                    changed.notify_one();
                }
            }
        })
        .with_activity();
        let follow = voices.follow_in(&turn.bot, Some(&session), &prompt, &cancel, Some(watch));
        tokio::pin!(follow);
        let mut heartbeat = tokio::time::interval(HEARTBEAT);
        let said = loop {
            let due = pace.lock().ok().and_then(|pace| pace.due());
            tokio::select! {
                result = &mut follow => break result,
                _ = heartbeat.tick() => self.state(host, &turn.id, State::Working),
                _ = wake.notified() => (),
                _ = async {
                    if let Some(due) = due { tokio::time::sleep_until(due).await; }
                    else { std::future::pending::<()>().await; }
                } => {
                    let ready = pace.lock().ok().and_then(|mut pace| pace.take(tokio::time::Instant::now()));
                    if let Some(activity) = ready {
                        self.state(host, &turn.id, State::Activity { by_kind: true, activity });
                    }
                }
            }
        };
        if resume.is_some() {
            voices.grouped_in(&turn.bot, Some(&session), &prompt, &turn.chat.id).await;
        }
        said
    }
    fn take_stop(&self, host: ComputerKey, id: String, letter: Option<String>) {
        if !valid_turn_id(&id) {
            return;
        }
        let identity = (host, id.clone());
        let Ok(mut stopping) = self.0.stopping.lock() else { return };
        if !stopping.insert(identity.clone()) {
            return;
        }
        drop(stopping);
        let network = self.clone();
        tokio::spawn(async move {
            let result = network.stop_inbound(host, &id).await;
            if let Err(error) = &result {
                eprintln!("Kuvo could not stop a peer group turn: {error}");
            }
            network.receipt(host, letter, result.is_ok()).await;
            if let Ok(mut stopping) = network.0.stopping.lock() {
                stopping.remove(&identity);
            }
        });
    }

    async fn stop_inbound(&self, host: ComputerKey, id: &str) -> io::Result<()> {
        // Publish even when Turn hasn't arrived yet. A delayed or duplicate
        // Turn cannot reserve a prompt after this tombstone.
        let record = self.keep(id, host, |record| {
            record.stop_requested = true;
            record.clone()
        })?;
        if record.settled && record.ended.is_some() {
            return Ok(());
        }
        // Let any dispatch already in flight finish before withdrawing its
        // prompt. A retry after a crash repeats the same withdrawal by ID.
        let done = {
            let all = self.0.incoming.lock().map_err(|_| io::Error::other("Group turns unavailable"))?;
            all.get(id).filter(|run| run.host == host).map(|run| {
                run.cancel.cancel();
                run.done.subscribe()
            })
        };
        if let Some(mut done) = done {
            let _ = done.wait_for(|done| *done).await;
        }
        if record.ended.is_none()
            && let (Some(bot), Some(prompt)) = (&record.bot, &record.prompt)
        {
            let session = record.session.as_deref()
                .ok_or_else(|| io::Error::other("The earlier group turn has no recorded conversation."))?;
            self.0.voices.stop_in(bot, Some(session), prompt).await?;
        }
        self.keep(id, host, |record| {
            record.ended.get_or_insert_with(now);
            record.result = Some(Answer::failed("it was stopped.".into()));
            record.rows.clear();
            record.bot = None;
            record.session = None;
            record.prompt = None;
            record.settled = true;
        })
    }

}

#[cfg(test)]
mod activity_tests {
    use super::*;

    #[test]
    fn a_busy_bot_sends_the_latest_activity_at_most_every_1500_ms() {
        let mut pace = ActivityPace::default();
        let now = tokio::time::Instant::now();
        let one = vec![json!({"kind":"thinking","text":"one"})];
        let two = vec![json!({"kind":"thinking","text":"two"})];
        let writing = vec![json!({"kind":"writing"})];
        assert_eq!(pace.offer(one.clone(), now), Some(one));
        assert_eq!(pace.offer(two, now + Duration::from_millis(10)), None);
        assert_eq!(
            pace.offer(writing.clone(), now + Duration::from_millis(20)),
            None
        );
        assert_eq!(pace.due(), Some(now + ACTIVITY_EVERY));
        assert_eq!(pace.take(now + Duration::from_millis(1499)), None);
        assert_eq!(pace.take(now + ACTIVITY_EVERY), Some(writing));
        assert_eq!(pace.due(), None);
    }
}

#[cfg(test)]
mod letter_tests {
    use super::*;

    /// Group mail is named for what it is here, but a letter kept by an earlier release (or for
    /// one) keeps its name on disk and on the wire: `seat`, which the outbox leaves to groups.
    #[test]
    fn a_kept_letter_keeps_the_name_earlier_releases_read() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("letter.json");
        let earlier = json!({"peer":"peer_a","seat":{"kind":"stop","id":"trn_a"},"at":42});
        std::fs::write(&file, serde_json::to_vec(&earlier).unwrap()).unwrap();
        let letter = read_letter(&file).expect("an earlier release's letter");
        assert!(matches!(&letter.mail, Mail::Stop { id } if id == "trn_a"));
        let written = serde_json::to_value(&letter).unwrap();
        assert_eq!(written, json!({"peer":"peer_a","seat":{"kind":"stop","id":"trn_a"},"at":42,"aged":0}));
        assert!(written.get(kuvo_peers::parts::PEER_MAIL).is_some());
        let frames = kuvo_peers::peer_mails(written["seat"].clone(), 42, Some("letter_a")).unwrap();
        assert_eq!(frames[0].0["seat"], earlier["seat"]);
        assert_eq!(frames[0].0["seatID"], "letter_a");
    }

    /// Work from a host that names its group is from that name; from an earlier host, which
    /// doesn't, it's from "Group chat", never the group's id. (An earlier receiver ignores the
    /// name: no group mail refuses a field it doesn't know.)
    #[test]
    fn work_is_from_its_group_by_name_and_an_earlier_hosts_from_group_chat() {
        let earlier = json!({"kind":"work","work":{"task":"gt_a","wrapUp":"gm_a","chat":"grp_a",
            "bot":"bot_a","text":"[Work from Team · Ada]","started":"2026-12-05T10:00:00Z"}});
        let Mail::Work { work } = serde_json::from_value(earlier.clone()).unwrap() else { panic!("work") };
        assert_eq!(work.from(), "Group chat");
        assert_eq!(serde_json::to_value(Mail::Work { work: work.clone() }).unwrap(), earlier);
        assert!(!work.user_started);
        let started = WorkGiven { user_started: true, ..work.clone() };
        let sent = serde_json::to_value(Mail::Work { work: started }).unwrap();
        assert_eq!(sent["work"]["userStarted"], true);
        let Mail::Work { work: received } = serde_json::from_value(sent).unwrap() else { panic!() };
        assert!(received.user_started);
        let named = WorkGiven { name: Some("Team".into()), ..work.clone() };
        assert_eq!(named.from(), "Team");
        assert_eq!(serde_json::to_value(Mail::Work { work: named }).unwrap()["work"]["name"], "Team");
        assert_eq!(WorkGiven { name: Some("  ".into()), ..work }.from(), "Group chat");
    }
}
