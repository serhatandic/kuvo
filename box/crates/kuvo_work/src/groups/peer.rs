//! A group lives on its owner, but another computer runs its own bot's seat.
//! Only the turn's words and result cross the authenticated relay.
use super::{
    rules::Said,
    seat::{Activity, Seats},
    store::{Group, group_id},
};
use crate::bots::here::bot_id;
use kuvo_peers::{
    SeatParts,
    directory::{AgentKind, ComputerKey},
    relay::RelayHandle,
    seat_mails,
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
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

const SEAT_LIMIT: usize = 512 * 1024;
const REPORT_LIMIT: usize = 64_000;
const RETRY: Duration = Duration::from_secs(15);
const AWAY: Duration = Duration::from_secs(45);
const HEARTBEAT: Duration = Duration::from_secs(5);
const ACTIVITY_EVERY: Duration = Duration::from_millis(1500);

/// A busy seat can change its activity more often than the host needs it.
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
const TOTAL: Duration = Duration::from_secs(660);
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
    pub takes_seats: bool,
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
}

impl Context {
    fn group(&self) -> Group {
        Group {
            id: self.id.clone(),
            name: self.name.clone(),
            purpose: self.purpose.clone(),
            members: self
                .members
                .iter()
                .map(|member| member.id.clone())
                .collect(),
            seats: BTreeMap::new(),
            seat_boxes: None,
            heard: BTreeMap::new(),
            agent_seats: None,
            created: String::new(),
            viewed: None,
            retracted: None,
            meeting: None,
            other: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    Turn,
    WrapUp,
    Guest,
    Split,
}
impl Kind {
    fn scratch(self) -> bool {
        matches!(self, Self::Guest | Self::Split)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Turn {
    pub id: String,
    pub chat: Context,
    pub bot: String,
    pub kind: Kind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seat: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agents_seat: Option<bool>,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fresh: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chat_size: Option<usize>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "phase", rename_all = "camelCase")]
pub enum State {
    Taken,
    Started,
    Working,
    Anew,
    Seated {
        seat: String,
        agents: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        replaced: Option<String>,
    },
    Activity {
        activity: Vec<Value>,
    },
    Steered {
        message: String,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seat: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agents: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replaced: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outgrown: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub away: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub moving: Option<bool>,
}

impl Answer {
    fn failed(why: String) -> Self {
        Self {
            ok: false,
            text: None,
            why: Some(why),
            steps: None,
            seat: None,
            agents: None,
            replaced: None,
            outgrown: None,
            away: None,
            moving: None,
        }
    }
    fn success(said: Said, seat: Option<String>, replaced: Option<String>) -> Self {
        if said.text.is_empty()
            && let Some(error) = said.error
        {
            return Self::failed(error);
        }
        Self {
            ok: true,
            text: Some(said.text),
            why: None,
            steps: Some(said.steps),
            seat,
            agents: Some(true),
            replaced,
            outgrown: None,
            away: None,
            moving: None,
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
            error: None,
            size: None,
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
    Steer {
        id: String,
        text: String,
        message: String,
    },
    Stop {
        id: String,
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
    pub task: String,
    pub wrap_up: String,
    pub chat: String,
    pub bot: String,
    pub text: String,
    pub started: String,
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

fn now() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}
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
    }) > SEAT_LIMIT
    {
        result.steps = Some(vec![]);
        if wire_size(&Mail::Result {
            id: id.into(),
            result: result.clone(),
        }) > SEAT_LIMIT
        {
            result.text = result.text.map(|text| cut(text, REPORT_LIMIT));
        }
    }
    result
}
fn fit_turn(mut turn: Turn) -> Option<Turn> {
    if wire_size(&Mail::Turn { turn: turn.clone() }) <= SEAT_LIMIT {
        return Some(turn);
    }
    turn.fresh = None;
    if wire_size(&Mail::Turn { turn: turn.clone() }) <= SEAT_LIMIT {
        return Some(turn);
    }
    None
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
    #[serde(skip_serializing_if = "Option::is_none")]
    seat: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    agents: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    prompt: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sent: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<Answer>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ended: Option<i64>,
}

#[derive(Serialize, Deserialize)]
struct Letter {
    peer: String,
    seat: Mail,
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
    seat: Option<String>,
    started: bool,
    steered: HashSet<String>,
    delayed: Vec<(String, String)>,
}
struct Outbound {
    host: ComputerKey,
    answer: mpsc::Sender<Mail>,
}
struct Inner {
    home: PathBuf,
    seats: Arc<Seats>,
    peers: Reader,
    relay: RelayHandle,
    parts: Mutex<SeatParts>,
    incoming: Mutex<HashMap<String, Inbound>>,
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
}

#[derive(Clone)]
pub struct Network(Arc<Inner>);

impl Network {
    pub fn new(home: PathBuf, seats: Arc<Seats>, peers: Reader, relay: RelayHandle) -> Self {
        let network = Self(Arc::new(Inner {
            home,
            seats,
            peers,
            relay: relay.clone(),
            parts: Mutex::new(SeatParts::default()),
            incoming: Mutex::new(HashMap::new()),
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
        }));
        let weak = Arc::downgrade(&network.0);
        // No peer task is started until an authenticated group mail arrives.
        relay.receive_seats(Arc::new(move |key, envelope| {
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
                let takes = view.advertises(&computer.key, "groups.seats");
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
                            takes_seats: takes,
                        })
                    })
            })
            .collect()
    }
    pub fn bot(&self, id: &str) -> Option<PeerBot> {
        self.bots().into_iter().find(|bot| bot.id == id)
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
        let Some(frames) = seat_mails(value, now(), id) else {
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
                    let _ = std::fs::remove_file(file);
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
            Mail::Stop { id } => self.take_stop(key, &id),
            Mail::Steer { id, text, message } => self.take_steer(key, &id, text, message),
            Mail::Work { work } => self.take_work(key, work, letter, false),
            Mail::Held { ref task, .. } | Mail::Report { ref task, .. } => {
                let send = self.0.outgoing.lock().ok().and_then(|out| {
                    out.get(task)
                        .filter(|out| out.host == key)
                        .map(|out| out.answer.clone())
                });
                if let Some(send) = send {
                    let _ = send.try_send(mail);
                }
                let network = self.clone();
                tokio::spawn(async move {
                    network.receipt(key, letter, true).await;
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
                        let ok = network.0.seats.discard(&seat, &chat, &bot).await.is_ok();
                        network.receipt(key, letter, ok).await;
                    });
                }
            }
        }
    }

    /// The host's one outstanding turn. The same turn id is retried; a reply
    /// from a different authenticated computer is never taken.
    pub async fn turn(
        &self,
        host: ComputerKey,
        turn: Turn,
        cancel: &CancellationToken,
        state: impl Fn(State),
    ) -> io::Result<Answer> {
        if self
            .0
            .away
            .lock()
            .ok()
            .is_some_and(|away| away.get(&host).is_some_and(|at| now() - at < 5 * 60_000))
        {
            return Err(io::Error::other("Its computer can’t be reached now."));
        }
        let id = turn.id.clone();
        let first = fit_turn(turn.clone())
            .ok_or_else(|| io::Error::other("The chat is too long to send to its computer."))?;
        let (answer, mut replies) = mpsc::channel(32);
        self.0
            .outgoing
            .lock()
            .map_err(|_| io::Error::other("Group turns unavailable"))?
            .insert(id.clone(), Outbound { host, answer });
        let result=async{
            let mut sent=first;
            self.send(host,Mail::Turn{turn:sent.clone()}).await;
            let total=tokio::time::sleep(TOTAL);tokio::pin!(total);
            let mut heard=tokio::time::Instant::now();
            let mut retry=tokio::time::interval(RETRY);retry.tick().await;
            loop{
                tokio::select!{
                    _=cancel.cancelled()=>{self.say(host,Mail::Stop{id:id.clone()});return Err(io::ErrorKind::Interrupted.into());}
                    _=&mut total=>{self.say(host,Mail::Stop{id:id.clone()});return Err(io::Error::other("Its computer took too long to answer."));}
                    _=retry.tick()=>{
                        if heard.elapsed()>=AWAY{
                            if let Ok(mut away)=self.0.away.lock(){away.insert(host,now());}
                            self.say(host,Mail::Stop{id:id.clone()});return Err(io::Error::other("Its computer can’t be reached now."));
                        }
                        self.send(host,Mail::Turn{turn:sent.clone()}).await;
                    }
                    reply=replies.recv()=>{
                        let Some(reply)=reply else{return Err(io::ErrorKind::BrokenPipe.into());};
                        heard=tokio::time::Instant::now();
                        match reply{
                            Mail::State{state:State::Anew,..}=>{
                                sent=fit_turn(turn.clone()).ok_or_else(||io::Error::other("The chat is too long to send to its computer."))?;
                                self.send(host,Mail::Turn{turn:sent.clone()}).await;
                            }
                            Mail::State{state:next,..}=>{
                                if matches!(next,State::Started){sent.fresh=None;}
                                state(next);
                            }
                            Mail::Result{result,..}=>return Ok(result),
                            _=>(),
                        }
                    }
                }
            }
        }.await;
        if let Ok(mut outgoing) = self.0.outgoing.lock() {
            outgoing.remove(&id);
        }
        result
    }

    pub fn steer(&self, key: ComputerKey, id: &str, text: String, message: String) {
        self.say(
            key,
            Mail::Steer {
                id: id.into(),
                text,
                message,
            },
        );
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
            .insert(id.clone(), Outbound { host: key, answer });
        let result=async{
            self.durable(key,Mail::Work{work:work.clone()})?;
            let mut retry=tokio::time::interval(Duration::from_secs(60));retry.tick().await;
            loop{tokio::select!{
                _=cancel.cancelled()=>return Err(io::ErrorKind::Interrupted.into()),
                _=retry.tick()=>{self.send(key,Mail::Work{work:work.clone()}).await;},
                reply=replies.recv()=>match reply{
                    Some(Mail::Held{chat,wrap_up,stopped,..}) if chat==work.chat&&wrap_up==work.wrap_up=>held(stopped),
                    Some(Mail::Report{chat,wrap_up,result,..}) if chat==work.chat&&wrap_up==work.wrap_up=>return result.said(),
                    None=>return Err(io::ErrorKind::BrokenPipe.into()),_=>(),
                }
            }}
        }.await;
        if let Ok(mut outgoing) = self.0.outgoing.lock() {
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
                    task,
                    chat: work.chat,
                    wrap_up: work.wrap_up,
                    bot: work.bot,
                    started: work.started,
                    text: String::new(),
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
                let _ = network.durable(
                    key,
                    Mail::Report {
                        task: id,
                        wrap_up: work.wrap_up,
                        chat: work.chat,
                        result,
                    },
                );
                network.receipt(key, letter, true).await;
                return;
            }
            let Some(true) = network
                .0
                .work
                .lock()
                .ok()
                .map(|mut active| active.insert(id.clone()))
            else {
                network.receipt(key, letter, true).await;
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
                        && network.0.seats.has_work_prompt(&work.bot, prompt).await?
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
                    None => network.0.seats.message_id()?,
                };
                kept.prompt = Some(prompt.clone());
                network.change_work(|all| all.insert(id.clone(), kept.clone()))?;
                network.receipt(key, letter, true).await;
                if send {
                    network
                        .0
                        .seats
                        .give_work(&work.bot, &prompt, work.text, &work.chat)
                        .await?;
                    kept.sent = Some(true);
                    network.change_work(|all| all.insert(id.clone(), kept.clone()))?;
                }
                let sender = network.clone();
                let task = id.clone();
                let wrap_up = work.wrap_up.clone();
                let chat = work.chat.clone();
                let held: super::seat::Held = Arc::new(move |stopped| {
                    sender.say(
                        key,
                        Mail::Held {
                            task: task.clone(),
                            wrap_up: wrap_up.clone(),
                            chat: chat.clone(),
                            stopped,
                        },
                    )
                });
                network
                    .0
                    .seats
                    .follow_work(&work.bot, &prompt, &CancellationToken::new(), Some(held))
                    .await
            }
            .await;
            let answer = match result {
                Ok(said) => Answer::success(
                    Said {
                        text: cut(said.text, REPORT_LIMIT),
                        steps: vec![],
                        error: said.error,
                        size: None,
                    },
                    None,
                    None,
                ),
                Err(error) => Answer::failed(cut(error.to_string(), 2000)),
            };
            kept.done = Some(true);
            kept.result = Some(answer.clone());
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
                entries.insert(entry,json!({"forgotten":true,"at":memory.at,"time":jiff::Timestamp::now().to_string()}));
            } else {
                kuvo_store::files::write_secret(
                    &file,
                    memory.transcript.unwrap_or_default().as_bytes(),
                )?;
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
        self.0.seats.remember(&memory.bot, text).await
    }
    fn letter_file(&self, id: &str) -> PathBuf {
        self.0
            .home
            .join("run/outbox/sending")
            .join(format!("{id}.json"))
    }
    fn durable(&self, key: ComputerKey, mail: Mail) -> io::Result<()> {
        let id = turn_id()?;
        let letter = Letter {
            peer: kuvo_wire::keys::encode(&key),
            seat: mail,
            at: now(),
            aged: 0,
        };
        if wire_size(&letter.seat) > SEAT_LIMIT {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        {
            let _guard = self
                .0
                .letters_disk
                .lock()
                .map_err(|_| io::Error::other("Group mail unavailable"))?;
            kuvo_store::files::write_secret(&self.letter_file(&id), &serde_json::to_vec(&letter)?)?;
            if let Mail::Memory { memory } = &letter.seat {
                for (prior, old) in self.pending_letters() {
                    if prior != id
                        && old.peer == letter.peer
                        && matches!(old.seat,Mail::Memory{memory:other} if other.bot==memory.bot&&other.chat==memory.chat)
                    {
                        let _ = std::fs::remove_file(self.letter_file(&prior));
                    }
                }
            }
        }
        let network = self.clone();
        tokio::spawn(async move {
            network.send_letter(key, letter.seat, Some(&id)).await;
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
                            ready.push((id, key, letter.seat));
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
                tokio::time::sleep(Duration::from_secs(60)).await;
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

    fn kept(&self, id: &str) -> Option<KeptTurn> {
        self.with_journal(|all| all.get(id).cloned(), false)
            .ok()
            .flatten()
    }
    fn keep(
        &self,
        id: &str,
        host: ComputerKey,
        change: impl FnOnce(&mut KeptTurn),
    ) -> io::Result<()> {
        self.with_journal(
            |all| {
                let record = all.entry(id.into()).or_insert_with(|| KeptTurn {
                    host: kuvo_wire::keys::encode(&host),
                    at: now(),
                    seat: None,
                    agents: None,
                    prompt: None,
                    sent: None,
                    result: None,
                    ended: None,
                });
                change(record);
            },
            true,
        )
    }
    fn forget(&self, id: &str) {
        let _ = self.with_journal(
            |all| {
                all.remove(id);
            },
            true,
        );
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
                Some(bytes) => serde_json::from_slice(&bytes)?,
                None => BTreeMap::new(),
            });
        }
        let all = journal
            .as_mut()
            .ok_or_else(|| io::Error::other("Group turn records unavailable"))?;
        let at = now();
        all.retain(|_, record| at.saturating_sub(record.at) <= TURN_KEPT);
        for record in all.values_mut() {
            if record
                .ended
                .is_some_and(|ended| at.saturating_sub(ended) > RESULT_KEPT)
            {
                record.result = None;
                record.seat = None;
                record.prompt = None;
                record.sent = None;
            }
        }
        let result = change(all);
        if save {
            kuvo_store::files::write_secret(&file, &serde_json::to_vec_pretty(all)?)?;
        }
        Ok(result)
    }

    fn take_turn(&self, host: ComputerKey, turn: Turn) {
        if !valid_turn_id(&turn.id)
            || !group_id(&turn.chat.id)
            || !bot_id(&turn.bot)
            || turn.chat.members.len() > 64
            || wire_size(&Mail::Turn { turn: turn.clone() }) > SEAT_LIMIT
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
                    seat: None,
                    started: false,
                    steered: HashSet::new(),
                    delayed: vec![],
                },
            );
        }
        let network = self.clone();
        tokio::spawn(async move {
            let prior = network.kept(&id);
            if let Some(prior) = &prior {
                if prior.host != kuvo_wire::keys::encode(&host) {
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
                Ok(Some(answer)) => {
                    let result = fit_result(&id, answer);
                    let mut stored = result.clone();
                    if stored.ok {
                        stored.steps = Some(vec![]);
                    }
                    let _ = network.keep(&id, host, |record| {
                        record.ended = Some(now());
                        record.result = Some(stored);
                    });
                    if !cancel.is_cancelled() {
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
                Ok(None) => (),
                Err(error) => {
                    let result = Answer::failed(error.to_string());
                    let _ = network.keep(&id, host, |record| {
                        record.ended = Some(now());
                        record.result = Some(result.clone());
                    });
                    if !cancel.is_cancelled() {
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
        if let Ok(mut all) = self.0.incoming.lock() {
            all.remove(id);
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

    async fn run_inbound(
        &self,
        host: ComputerKey,
        turn: &Turn,
        prior: Option<KeptTurn>,
        cancel: CancellationToken,
    ) -> io::Result<Option<Answer>> {
        if cancel.is_cancelled() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        self.keep(&turn.id, host, |_| {})?;
        let group = turn.chat.group();
        let previous = prior
            .as_ref()
            .and_then(|record| record.seat.as_deref())
            .or(turn.seat.as_deref());
        let prepared = self
            .0
            .seats
            .prepare_remote(
                &group,
                &turn.bot,
                previous,
                turn.kind.scratch(),
                &turn.chat.members,
            )
            .await?;
        let seat = prepared.id.clone();
        if cancel.is_cancelled() {
            if prepared.fresh || turn.kind.scratch() {
                let _ = self.0.seats.discard(&seat, &group.id, &turn.bot).await;
            }
            return Err(io::ErrorKind::Interrupted.into());
        }
        let text = if prepared.fresh && turn.seat.is_some() {
            let Some(text) = turn.fresh.clone() else {
                self.0.seats.discard(&seat, &group.id, &turn.bot).await?;
                self.forget(&turn.id);
                self.state(host, &turn.id, State::Anew);
                return Ok(None);
            };
            text
        } else {
            turn.text.clone()
        };
        let resume = prior
            .as_ref()
            .filter(|record| record.seat.as_deref() == Some(seat.as_str()))
            .and_then(|record| record.prompt.clone());
        let prompt = resume
            .clone()
            .map_or_else(|| self.0.seats.message_id(), Ok)?;
        let replaced = turn.seat.as_ref().filter(|old| *old != &seat).cloned();
        self.keep(&turn.id, host, |record| {
            record.seat = Some(seat.clone());
            record.agents = Some(true);
            record.prompt = Some(prompt.clone());
            record.sent = Some(now());
        })?;
        self.state(
            host,
            &turn.id,
            State::Seated {
                seat: seat.clone(),
                agents: true,
                replaced: replaced.clone(),
            },
        );
        if resume.is_none() || !self.0.seats.has_prompt(&seat, &prompt).await? {
            self.0.seats.prompt(&seat, &prompt, text).await?;
        }
        let delayed = {
            let mut all = self
                .0
                .incoming
                .lock()
                .map_err(|_| io::Error::other("Group turn unavailable"))?;
            let Some(run) = all.get_mut(&turn.id) else {
                return Err(io::ErrorKind::Interrupted.into());
            };
            run.seat = Some(seat.clone());
            run.started = true;
            std::mem::take(&mut run.delayed)
        };
        self.state(host, &turn.id, State::Started);
        for (text, message) in delayed {
            self.steer_inbound(host, &turn.id, &seat, text, message)
                .await;
        }
        let events = self.clone();
        let id = turn.id.clone();
        let pace = Arc::new(Mutex::new(ActivityPace::default()));
        let wake = Arc::new(tokio::sync::Notify::new());
        let (pending, changed) = (pace.clone(), wake.clone());
        let activity: Activity = Arc::new(move |activity| {
            let ready = pending
                .lock()
                .ok()
                .and_then(|mut pace| pace.offer(activity, tokio::time::Instant::now()));
            if let Some(activity) = ready {
                events.state(host, &id, State::Activity { activity });
            } else {
                changed.notify_one();
            }
        });
        let follow = self.0.seats.answer(&seat, &prompt, &cancel, Some(activity));
        tokio::pin!(follow);
        let mut heartbeat = tokio::time::interval(HEARTBEAT);
        let said = loop {
            let due = pace.lock().ok().and_then(|pace| pace.due());
            tokio::select! {
                result=&mut follow=>break result,
                _=heartbeat.tick()=>self.state(host,&turn.id,State::Working),
                _=wake.notified()=>(),
                _=async {
                    if let Some(due)=due { tokio::time::sleep_until(due).await; }
                    else { std::future::pending::<()>().await; }
                }=>{
                    let ready=pace.lock().ok().and_then(|mut pace|pace.take(tokio::time::Instant::now()));
                    if let Some(activity)=ready {
                        self.state(host,&turn.id,State::Activity { activity });
                    }
                }
            }
        };
        if turn.kind.scratch() {
            let _ = self.0.seats.discard(&seat, &group.id, &turn.bot).await;
        }
        let said = said?;
        let outgrown = !turn.kind.scratch()
            && said.size.is_some_and(|size| {
                self.0
                    .seats
                    .outgrown(&seat, size, turn.chat_size.unwrap_or(0))
            });
        if outgrown {
            let _ = self.0.seats.discard(&seat, &group.id, &turn.bot).await;
        }
        let mut answer = Answer::success(
            said,
            (!turn.kind.scratch() && !outgrown).then_some(seat.clone()),
            replaced,
        );
        if outgrown {
            answer.outgrown = Some(true);
        }
        Ok(Some(answer))
    }
    fn take_stop(&self, host: ComputerKey, id: &str) {
        if !valid_turn_id(id) {
            return;
        }
        if let Ok(all) = self.0.incoming.lock()
            && let Some(run) = all.get(id)
        {
            if run.host == host {
                run.cancel.cancel();
            }
            return;
        }
        let network = self.clone();
        let id = id.to_owned();
        tokio::spawn(async move {
            if let Some(record) = network.kept(&id).filter(|record| {
                record.host == kuvo_wire::keys::encode(&host) && record.ended.is_none()
            }) {
                if let Some(seat) = record.seat {
                    let _ = network.0.seats.stop(&seat).await;
                }
                let _ = network.keep(&id, host, |record| {
                    record.ended = Some(now());
                    record.result = Some(Answer::failed("it was stopped.".into()));
                });
            }
        });
    }
    fn take_steer(&self, host: ComputerKey, id: &str, text: String, message: String) {
        let seat = {
            let Ok(mut all) = self.0.incoming.lock() else {
                return;
            };
            let Some(run) = all.get_mut(id) else {
                return;
            };
            if run.host != host || run.cancel.is_cancelled() || !run.steered.insert(message.clone())
            {
                return;
            }
            if !run.started {
                run.delayed.push((text, message));
                return;
            }
            run.seat.clone()
        };
        if let Some(seat) = seat {
            let network = self.clone();
            let id = id.to_owned();
            tokio::spawn(async move {
                network.steer_inbound(host, &id, &seat, text, message).await;
            });
        }
    }
    async fn steer_inbound(
        &self,
        host: ComputerKey,
        id: &str,
        seat: &str,
        text: String,
        message: String,
    ) {
        if let Ok(prompt) = self.0.seats.message_id()
            && self.0.seats.prompt(seat, &prompt, text).await.is_ok()
        {
            self.state(host, id, State::Steered { message });
        }
    }
}

#[cfg(test)]
mod activity_tests {
    use super::*;

    #[test]
    fn a_busy_seat_sends_the_latest_activity_at_most_every_1500_ms() {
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
