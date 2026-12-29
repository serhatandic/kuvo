//! Two computers' lists over one relay that can lose a message, a connection or a whole computer:
//! whatever happens, each ends up with what the other has, and what didn't change isn't sent again.
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex, atomic::{AtomicI64, Ordering}},
    time::Duration,
};

use futures_util::{SinkExt, StreamExt, stream::SplitSink};
use kuvo_peers::{
    directory::{Member, Roster},
    lists::Local,
    session::ComputerKind,
    setup_lists::ResidentPeers,
};
use kuvo_wire::{frames, keys::{Address, Host, address_of}, mail::Envelope};
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio_tungstenite::{WebSocketStream, tungstenite::Message as Ws};

#[path = "support/relay.rs"]
mod support;
use support::{PEER_KEY, RUST_KEY, TestRelay, public};

const KEYS: [[u8; 32]; 2] = [RUST_KEY, PEER_KEY];
const SECRETS: [[u8; 32]; 2] = [[21; 32], [22; 32]];
const NAMES: [&str; 2] = ["Studio", "Lab"];
type Sink = SplitSink<WebSocketStream<TcpStream>, Ws>;
type Lose = Box<dyn FnMut(usize, &Envelope) -> bool + Send>;

/// How long anything waited for may take: far more than a busy computer needs.
const LIMIT: Duration = Duration::from_secs(60);

struct Sent {
    from: usize,
    mail: Envelope,
    bytes: usize,
    /// Neither lost nor for a computer that's off.
    arrives: bool,
    at: std::time::Instant,
}

struct Link {
    sinks: [tokio::sync::Mutex<Option<Sink>>; 2],
    sent: Mutex<Vec<Sent>>,
    lose: Mutex<Lose>,
    /// When each last said what it says every minute.
    beats: Mutex<[i64; 2]>,
    /// The longest that lists took from when they were first told or asked about to the last answer.
    longest: Mutex<Duration>,
    /// How many pings each has answered.
    pongs: Mutex<[usize; 2]>,
}

struct Two {
    homes: [tempfile::TempDir; 2],
    residents: [Option<ResidentPeers>; 2],
    links: [Option<tokio::task::JoinHandle<()>>; 2],
    link: Arc<Link>,
    clock: Arc<AtomicI64>,
}

fn address(side: usize) -> Address {
    address_of(&SECRETS[side])
}

impl Two {
    async fn start() -> Self {
        let mut two = Self {
            homes: [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()],
            residents: [None, None],
            links: [None, None],
            link: Arc::new(Link { sinks: Default::default(), sent: Mutex::default(), lose: Mutex::new(Box::new(|_, _| false)), beats: Mutex::default(), longest: Mutex::default(), pongs: Mutex::default() }),
            clock: Arc::new(AtomicI64::new(1_000_000)),
        };
        two.starts(0).await;
        two.starts(1).await;
        two
    }

    async fn starts(&mut self, side: usize) {
        let other = 1 - side;
        let (relay, wire, _) = TestRelay::welcome(|config| {
            config.secret = SECRETS[side];
            config.key = KEYS[side];
            config.grants = HashMap::new();
            config.peers = vec![Host { key: public(KEYS[other]), address: address(other) }];
        }).await;
        let (sink, mut stream) = wire.0.split();
        *self.link.sinks[side].lock().await = Some(sink);
        let link = self.link.clone();
        self.links[side] = Some(tokio::spawn(async move {
            while let Some(Ok(message)) = stream.next().await {
                if let Ws::Pong(_) = message {
                    link.pongs.lock().unwrap()[side] += 1;
                }
                let Ws::Binary(bytes) = message else { continue };
                if bytes[0] == 0 {
                    say(&link, side, vec![0]).await;
                    continue;
                }
                if bytes[1..17] == address(side) {
                    say(&link, side, bytes.to_vec()).await;
                    continue;
                }
                assert_eq!(bytes[1..17], address(other));
                let (_, _, body) = frames::read_frame(&bytes[17..]).unwrap();
                let mail = Envelope::open(body, &KEYS[other], &public(KEYS[side])).unwrap();
                let lost = (link.lose.lock().unwrap())(side, &mail);
                if ["activity", "still", "ask"].iter().any(|field| mail.0.contains_key(*field)) {
                    link.beats.lock().unwrap()[side] = mail.0["at"].as_i64().unwrap();
                }
                link.sent.lock().unwrap().push(Sent { from: side, mail, bytes: bytes.len(), arrives: !lost, at: std::time::Instant::now() });
                if !lost && !say(&link, other, [&[2][..], &address(side), &bytes[17..]].concat()).await {
                    if let Some(sent) = link.sent.lock().unwrap().iter_mut().rfind(|sent| sent.from == side) {
                        sent.arrives = false;
                    }
                    say(&link, side, [&[3][..], &address(other)].concat()).await;
                }
            }
        }));
        let clock = self.clock.clone();
        let member = |side: usize| Member {
            id: None, key: public(KEYS[side]), address: Some(address(side)), name: NAMES[side].into(), kind: ComputerKind::Machine,
        };
        self.residents[side] = Some(ResidentPeers::start(self.homes[side].path(), Roster {
            here: Some(public(KEYS[side])), main: Some(public(KEYS[0])), name: NAMES[side].into(), members: vec![member(other)],
        }, Some(relay), None, Arc::new(move || clock.load(Ordering::SeqCst))).await.unwrap());
    }

    async fn stops(&mut self, side: usize) {
        self.residents[side] = None;
        self.link.sinks[side].lock().await.take();
        self.links[side].take().unwrap().abort();
        self.passes(5_000);
    }

    fn at(&self, side: usize) -> &ResidentPeers {
        self.residents[side].as_ref().unwrap()
    }

    fn lose(&self, lose: impl FnMut(usize, &Envelope) -> bool + Send + 'static) {
        *self.link.lose.lock().unwrap() = Box::new(lose);
    }

    /// Until `missing` has nothing more to say, or it fails with what that was.
    async fn until(&self, mut missing: impl FnMut() -> Result<(), String>) {
        let began = std::time::Instant::now();
        while let Err(missing) = missing() {
            assert!(began.elapsed() < LIMIT, "after {LIMIT:?}: {missing}");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// Until one that has any of `fields` was sent.
    async fn says(&self, fields: &[&str]) {
        self.until(|| match self.link.sent.lock().unwrap().iter().any(|sent| fields.iter().any(|field| sent.mail.0.contains_key(*field))) {
            true => Ok(()),
            false => Err(format!("nobody sent {fields:?}")),
        }).await;
    }

    /// Until the other computer has all of each of these, and both are done with it.
    async fn arrived(&self, told: &[(usize, &Local)]) -> Vec<(usize, String, usize)> {
        self.until(|| told.iter().try_for_each(|(side, local)| self.has(*side, local))).await;
        self.settled().await
    }

    /// What arrived and is to be answered, but isn't yet.
    fn unanswered(&self) -> Result<(), String> {
        let sent = self.link.sent.lock().unwrap();
        let follows = |sent: &Sent, what: &str| sent.mail.0.get("sessionFollows").is_some_and(|follows| follows.get(what).is_some());
        let lists = |sent: &Sent, kinds: &[&str]| kinds.iter().any(|kind| sent.mail.0.contains_key(*kind));
        for side in 0..2 {
            let open = |asks: &dyn Fn(&Sent) -> bool, answers: &dyn Fn(&Sent) -> bool| {
                let asked = sent.iter().rposition(|sent| sent.from == side && sent.arrives && asks(sent));
                asked.is_some_and(|at| !sent[at..].iter().any(|sent| sent.from != side && answers(sent)))
            };
            let needs_reply = |sent: &Sent| lists(sent, &["setupLists", "setupListsCheck"])
                || sent.mail.0.get("setupListsDelta").is_some_and(|delta| delta["chain"] != true);
            if open(&needs_reply, &|sent| lists(sent, &["setupListsAck", "setupListsHas"])) {
                return Err(format!("{} hasn't answered {}'s lists", NAMES[1 - side], NAMES[side]));
            }
            // (What it kept, where that isn't all: the rest is to come. One asked twice says it twice
            // and gets it once.)
            let lacks = |sent: &Sent| sent.mail.0.get("setupListsHas").filter(|has| has.get("parts").is_some() || has.get("groups").is_some()).map(|has| has["at"].clone());
            let last = sent.iter().rev().filter(|sent| sent.from == side && sent.arrives).find_map(lacks);
            let first = last.and_then(|last| sent.iter().position(|sent| sent.from == side && sent.arrives && lacks(sent).as_ref() == Some(&last)));
            if first.is_some_and(|at| !sent[at..].iter().any(|sent| sent.from != side && lists(sent, &["setupLists", "setupListsDelta"]))) {
                return Err(format!("{} hasn't sent {} what it lacks", NAMES[1 - side], NAMES[side]));
            }
            if open(&|sent| follows(sent, "keep"), &|sent| follows(sent, "serves")) {
                return Err(format!("{} hasn't said what it still serves", NAMES[1 - side]));
            }
        }
        Ok(())
    }

    /// Until all is answered and nothing more is said for a moment. What was: by whom, about what,
    /// and how large. What a test needs to have arrived it waits for itself (`arrived`): on a busy
    /// computer a moment without a message says nothing.
    async fn settled(&self) -> Vec<(usize, String, usize)> {
        loop {
            self.until(|| self.unanswered()).await;
            let before = self.link.sent.lock().unwrap().len();
            // (Longer than changes wait for the ones right after them.)
            tokio::time::sleep(Duration::from_millis(600)).await;
            if self.link.sent.lock().unwrap().len() == before {
                break;
            }
        }
        let mut sent = self.link.sent.lock().unwrap();
        let lists: Vec<_> = sent.iter().filter(|sent| sent.mail.0.keys().any(|kind| kind.starts_with("setupLists") && kind != "setupListsAt")).collect();
        if let (Some(first), Some(last)) = (lists.first(), lists.last()) {
            let mut longest = self.link.longest.lock().unwrap();
            *longest = longest.max(last.at - first.at);
        }
        sent.drain(..).flat_map(|sent| {
            let bytes = sent.bytes;
            sent.mail.0.keys().filter(|key| *key != "at").map(|key| (sent.from, key.clone(), bytes)).collect::<Vec<_>>()
        }).collect()
    }

    /// The clock goes on by half a minute, once each has read all that was sent to it: one that a
    /// busy computer held up would take the jump for a relay that's gone, and leave it.
    async fn half_a_minute(&self) {
        for side in (0..2).filter(|side| self.residents[*side].is_some()) {
            let before = self.link.pongs.lock().unwrap()[side];
            self.link.sinks[side].lock().await.as_mut().unwrap().send(Ws::Ping(Default::default())).await.unwrap();
            self.until(|| match self.link.pongs.lock().unwrap()[side] > before {
                true => Ok(()),
                false => Err(format!("{} doesn't read what it's sent", NAMES[side])),
            }).await;
        }
        self.clock.fetch_add(30_000, Ordering::SeqCst);
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(30)).await;
        tokio::time::resume();
    }

    /// Only a running pair exchanges a heartbeat each minute.
    async fn minutes(&self, minutes: usize) -> Vec<(usize, String, usize)> {
        let mut said = vec![];
        for _ in 0..minutes {
            let begins = self.clock.load(Ordering::SeqCst);
            for half in 0..2 {
                self.half_a_minute().await;
                if half == 1 && self.residents.iter().all(Option::is_some) {
                    self.until(|| {
                        let beats = *self.link.beats.lock().unwrap();
                        match beats.iter().position(|beat| *beat <= begins) {
                            Some(side) => Err(format!("{} said nothing this minute (connected: {})", NAMES[side], self.at(side).reader().view().relay_connected)),
                            None => Ok(()),
                        }
                    }).await;
                }
                said.extend(self.settled().await);
            }
        }
        said
    }

    fn passes(&self, ms: i64) {
        self.clock.fetch_add(ms, Ordering::SeqCst);
    }

    /// Whether the other computer has all this one last told, its sessions and its announcement.
    fn has(&self, side: usize, local: &Local) -> Result<(), String> {
        let told = local.publication().unwrap();
        let view = self.at(1 - side).reader().view();
        let has = view.peer_sessions(&public(KEYS[side])).map(<[_]>::to_vec).unwrap_or_default();
        if has != told.sessions {
            return Err(format!("{} has {} of {} sessions", NAMES[1 - side], has.iter().filter(|row| told.sessions.contains(row)).count(), told.sessions.len()));
        }
        let said = view.announcement(&kuvo_wire::keys::encode(&public(KEYS[side]))).ok_or("no announcement")?;
        let mut newest: Vec<_> = told.sessions.iter().map(|row| (row.facts.updated.as_i64().unwrap(), row.facts.title.clone())).collect();
        newest.sort_by_key(|row| std::cmp::Reverse(row.0));
        let first = json!(said.list.first());
        if first["name"] != json!(newest[0].1) {
            return Err(format!("it announces {first}, not {:?}", newest[0]));
        }
        Ok(())
    }

    fn whole_lists(&self, side: usize) -> PathBuf {
        self.homes[side].path().join("run/peers")
    }
}

async fn say(link: &Link, side: usize, bytes: Vec<u8>) -> bool {
    match link.sinks[side].lock().await.as_mut() {
        Some(sink) => sink.send(Ws::Binary(bytes.into())).await.is_ok(),
        None => false,
    }
}

fn session(n: usize, updated: usize, title: &str) -> Value {
    json!({"facts":{"kind":"project","directory":format!("/work/{}", n % 7),"created":1,"updated":updated,"title":title},"place":"bridge"})
}

/// 300 sessions of `name`, each change on top.
fn lists(name: &str, seq: usize, changes: &[(usize, Option<&str>)]) -> Local {
    let mut sessions: serde_json::Map<String, Value> = (0..300)
        .map(|n| (format!("ses_{name}{n:04}"), session(n, n + 1, &format!("Conversation {n} about the release"))))
        .collect();
    for (at, (n, title)) in changes.iter().enumerate() {
        let id = format!("ses_{name}{n:04}");
        match title {
            Some(title) => { sessions.insert(id, session(*n, 1_000 + at, title)); }
            None => { sessions.shift_remove(&id); }
        }
    }
    Local {
        list: Some(serde_json::from_value(json!({"epoch":"e","seq":seq,"projects":{},"gone":{},"needsYou":[],"sessions":sessions})).unwrap()),
        bots: Some(Default::default()),
        ..Default::default()
    }
}

fn kinds<'a>(said: &'a [(usize, String, usize)], from: usize, kind: &str) -> Vec<&'a (usize, String, usize)> {
    said.iter().filter(|(by, about, _)| *by == from && about == kind).collect()
}
fn whole(said: &[(usize, String, usize)]) -> usize {
    said.iter().filter(|(_, about, _)| about == "setupLists" || about == "agents").count()
}

async fn both() -> (Two, Local, Local) {
    let two = Two::start().await;
    let (studio, lab) = (lists("studio", 1, &[]), lists("lab", 1, &[]));
    two.at(0).local(studio.clone()).await;
    two.at(1).local(lab.clone()).await;
    two.settled().await;
    // (The first round can precede the other's announcement.)
    two.minutes(1).await;
    two.arrived(&[(0, &studio), (1, &lab)]).await;
    (two, studio, lab)
}

#[tokio::test]
async fn a_restart_sends_only_what_changed_meanwhile() {
    let (mut two, studio, lab) = both().await;
    // Nothing changed: neither the main's lists nor its announcement's sessions go again.
    two.stops(0).await;
    two.starts(0).await;
    two.at(0).local(studio.clone()).await;
    // (Both have everything from before: that it's checked shows it was told.)
    two.says(&["setupListsCheck"]).await;
    let said = two.arrived(&[(0, &studio), (1, &lab)]).await;
    assert_eq!(kinds(&said, 0, "setupLists").len() + kinds(&said, 0, "setupListsDelta").len(), 0, "{said:?}");
    assert!(!kinds(&said, 0, "setupListsCheck").is_empty(), "{said:?}");

    // While it was off: one renamed, one new, one gone.
    two.stops(0).await;
    let studio = lists("studio", 2, &[(5, Some("Renamed while it was off")), (17, None), (900, Some("Begun while it was off"))]);
    two.starts(0).await;
    two.at(0).local(studio.clone()).await;
    let said = two.arrived(&[(0, &studio)]).await;
    assert!(kinds(&said, 0, "setupLists").is_empty(), "{said:?}");
    let lists: usize = said.iter().filter(|(_, about, _)| about.starts_with("setupLists")).map(|(.., bytes)| bytes).sum();
    assert!(lists < 12_000, "{lists} bytes for three changes: {said:?}");

    // The other one starts again: it kept what it had.
    two.stops(1).await;
    two.starts(1).await;
    two.at(1).local(lab.clone()).await;
    let said = two.arrived(&[(0, &studio), (1, &lab)]).await;
    assert!(!said.iter().any(|(_, about, _)| about == "setupLists"), "{said:?}");

    // Both at once, with nothing kept of the main's on the other side: that comes whole.
    two.stops(0).await;
    two.stops(1).await;
    // (What it was still writing as it stopped can come in between.)
    two.until(|| std::fs::remove_dir_all(two.whole_lists(1)).map_err(|error| format!("Lab's copies are still there: {error}"))).await;
    two.starts(0).await;
    two.starts(1).await;
    two.at(0).local(studio.clone()).await;
    two.at(1).local(lab.clone()).await;
    two.settled().await;
    two.minutes(2).await;
    two.arrived(&[(0, &studio), (1, &lab)]).await;
}

#[tokio::test]
async fn a_restart_tells_what_changed_among_the_agents_not_all_of_them() {
    let (mut two, studio, lab) = both().await;
    let agents = |said: &[(usize, String, usize)], by: usize| kinds(said, by, "agents").len();
    // The one that starts again: while it still reads its own list, and once it has.
    two.stops(0).await;
    two.starts(0).await;
    let mut said = two.minutes(1).await;
    two.at(0).local(studio.clone()).await;
    said.extend(two.arrived(&[(0, &studio), (1, &lab)]).await);
    assert_eq!((agents(&said, 0), agents(&said, 1)), (0, 0), "{said:?}");

    // One conversation renamed while it was off goes by itself.
    two.stops(0).await;
    let studio = lists("studio", 2, &[(5, Some("Renamed while it was off"))]);
    two.starts(0).await;
    two.at(0).local(studio.clone()).await;
    let said = two.arrived(&[(0, &studio), (1, &lab)]).await;
    assert_eq!((agents(&said, 0), agents(&said, 1)), (0, 0), "{said:?}");
    assert!(!kinds(&said, 0, "agentsDelta").is_empty(), "{said:?}");

    // The one that hears it starts again, and knows what the change was made from.
    two.stops(1).await;
    two.starts(1).await;
    two.at(1).local(lab.clone()).await;
    two.arrived(&[(0, &studio), (1, &lab)]).await;
    let studio = lists("studio", 3, &[(5, Some("Renamed once more"))]);
    two.at(0).local(studio.clone()).await;
    let said = two.arrived(&[(0, &studio), (1, &lab)]).await;
    assert_eq!((agents(&said, 0), agents(&said, 1)), (0, 0), "{said:?}");
    assert!(!said.iter().any(|(_, about, _)| about == "agentsFull"), "{said:?}");

    // What it kept is gone: it gets all of them again.
    two.stops(1).await;
    two.until(|| std::fs::remove_dir_all(two.whole_lists(1)).map_err(|error| format!("Lab's copies are still there: {error}"))).await;
    two.starts(1).await;
    two.at(1).local(lab.clone()).await;
    let studio = lists("studio", 4, &[(5, Some("Renamed a last time"))]);
    two.at(0).local(studio.clone()).await;
    two.minutes(2).await;
    two.arrived(&[(0, &studio), (1, &lab)]).await;
}

/// `lists`, its first session at work, made of what a turn changes one after another.
fn at_work(name: &str, seq: usize, updated: usize) -> Local {
    let mut local = lists(name, seq, &[]);
    let mut row = session(0, updated, "Conversation 0 about the release");
    row["facts"]["running"] = json!(true);
    local.list.as_mut().unwrap().sessions.insert(format!("ses_{name}0000"), serde_json::from_value(row).unwrap());
    local
}

#[tokio::test]
async fn a_turn_that_begins_is_told_once_and_by_what_changed() {
    let (two, studio, _) = both().await;
    // (One right after the other, however slow this computer is.)
    tokio::time::pause();
    two.at(0).local(at_work("studio", 2, 1)).await;
    tokio::time::advance(Duration::from_millis(30)).await;
    let last = at_work("studio", 3, 9_000);
    two.at(0).local(last.clone()).await;
    tokio::time::resume();
    let said = two.arrived(&[(0, &last)]).await;
    assert_eq!(kinds(&said, 0, "setupListsDelta").len(), 1, "{said:?}");
    assert!(kinds(&said, 1, "setupListsAck").is_empty(), "a small edit needs no return trip: {said:?}");
    assert_eq!(kinds(&said, 0, "agentsDelta").len(), 1, "{said:?}");
    assert_eq!(kinds(&said, 0, "activity").len(), 1, "{said:?}");
    let bytes = |said: &[(usize, String, usize)], kind: &str| kinds(said, 0, kind)[0].2;
    assert!(bytes(&said, "setupListsDelta") < 700 && bytes(&said, "agentsDelta") < 1_600, "{said:?}");
    two.at(0).local(studio.clone()).await;
    let said = two.arrived(&[(0, &studio)]).await;
    assert!(bytes(&said, "agentsDelta") < 1_600, "{said:?}");
}

#[tokio::test]
async fn the_edit_after_a_lost_list_change_repairs_the_gap_without_a_whole_list() {
    let (two, ..) = both().await;
    let mut dropped = false;
    two.lose(move |side, mail| {
        if side == 0 && !dropped && mail.0.contains_key("setupListsDelta") {
            dropped = true;
            return true;
        }
        false
    });
    let mut edits = vec![(3, Some("Lost title"))];
    two.at(0).local(lists("studio", 2, &edits)).await;
    two.says(&["setupListsDelta"]).await;
    edits.push((4, Some("Next title")));
    let latest = lists("studio", 3, &edits);
    two.at(0).local(latest.clone()).await;
    let said = two.arrived(&[(0, &latest)]).await;
    assert!(kinds(&said, 0, "setupLists").is_empty(), "{said:?}");
    assert_eq!(kinds(&said, 1, "setupListsAck").len(), 2, "one gap and one confirmed repair: {said:?}");
}

#[tokio::test]
async fn a_rename_is_one_message_with_the_name() {
    let (two, ..) = both().await;
    // (The newest, so that the announcement names it too.)
    let last = lists("studio", 2, &[(299, Some("Another name"))]);
    two.at(0).local(last.clone()).await;
    let said = two.arrived(&[(0, &last)]).await;
    let (list, agents) = (kinds(&said, 0, "setupListsDelta"), kinds(&said, 0, "agentsDelta"));
    assert_eq!((list.len(), agents.len()), (1, 1), "{said:?}");
    assert_eq!(list[0].2, agents[0].2, "one message: {said:?}");
    assert!(list[0].2 < 700, "{said:?}");
}

#[tokio::test]
async fn a_lost_change_is_made_good_within_minutes_and_a_quiet_hour_sends_nothing_whole() {
    let (two, _, lab) = both().await;
    let began = tokio::time::Instant::now();
    let quiet = two.minutes(25).await;
    // (With what this computer took itself, which is more when it's busy.)
    let minutes = began.elapsed().as_secs() as usize / 60;
    assert_eq!(whole(&quiet), 0, "{quiet:?}");
    // Each says one thing a minute.
    let messages = quiet.iter().filter(|(by, about, _)| *by == 0 && (about == "activity" || about == "still")).count();
    assert!((minutes - 1..=minutes + 1).contains(&messages), "{messages} in {minutes} minutes");
    // It says that nothing changed, in as few words.
    let still = kinds(&quiet, 0, "still");
    assert!(still.len() >= messages - 3 && still.iter().all(|(.., bytes)| *bytes < 200), "{quiet:?}");

    // A change costs what changed.
    let studio = lists("studio", 2, &[(5, Some("At work"))]);
    two.at(0).local(studio.clone()).await;
    let said = two.arrived(&[(0, &studio)]).await;
    assert_eq!(whole(&said), 0, "{said:?}");
    let bytes: usize = kinds(&said, 0, "agentsDelta").iter().map(|(.., bytes)| bytes).sum();
    assert!(bytes > 0 && bytes < 4_000, "{said:?}");

    for lost in [&["setupListsDelta"][..], &["agentsDelta"], &["setupListsDelta", "agentsDelta"]] {
        let title = format!("Lost: {lost:?}");
        two.lose(move |_, mail| lost.iter().any(|field| mail.0.contains_key(*field)));
        let studio = lists("studio", 3, &[(5, Some(&title))]);
        two.at(0).local(studio.clone()).await;
        two.says(lost).await;
        two.settled().await;
        two.lose(|_, _| false);
        two.minutes(3).await;
        eprintln!("To be made good: {lost:?}");
        two.arrived(&[(0, &studio)]).await;
    }
    two.arrived(&[(1, &lab)]).await;
}

#[tokio::test]
async fn changes_on_both_at_once_and_during_the_check_after_a_restart_all_arrive() {
    let (mut two, ..) = both().await;
    for round in 0..4 {
        let title = format!("Round {round}");
        // The check is on its way, or its answer, or what it brought, as each changes again.
        two.stops(0).await;
        let lost = ["", "setupListsCheck", "setupListsHas", "setupListsDelta"][round];
        two.lose(move |_, mail| !lost.is_empty() && mail.0.contains_key(lost));
        two.starts(0).await;
        two.at(0).local(lists("studio", 5, &[(round, Some(&title))])).await;
        let studio = lists("studio", 6, &[(round, Some(&title)), (30 + round, Some("Changed again")), (60, None)]);
        let lab = lists("lab", 6, &[(round, Some(&title)), (90, None)]);
        tokio::join!(two.at(0).local(studio.clone()), two.at(1).local(lab.clone()));
        if !lost.is_empty() {
            two.says(&[lost]).await;
        }
        two.settled().await;
        two.lose(|_, _| false);
        two.minutes(4).await;
        eprintln!("To be made good: {lost:?}");
        two.arrived(&[(0, &studio), (1, &lab)]).await;
    }
}

#[tokio::test]
async fn a_computer_back_after_hours_gets_what_changed() {
    let (mut two, _, lab) = both().await;
    two.stops(1).await;
    let mut studio = None;
    for n in 0..5 {
        let title = format!("Changed while Lab was away, {n}");
        let lists = lists("studio", 10 + n, &[(n, Some(&title))]);
        two.at(0).local(lists.clone()).await;
        studio = Some(lists);
        if n == 0 {
            // This relay reports Lab missing only when Studio first tries to send.
            // Drain that attempt before counting the minutes Studio knows Lab is away.
            let reader = two.at(0).reader();
            let key = public(KEYS[1]);
            two.until(|| reader.view().away(&key).then_some(())
                .ok_or_else(|| "Studio hasn't learned that Lab is away".into())).await;
            two.settled().await;
        }
        let said = two.minutes(1).await;
        assert!(said.is_empty(), "Studio sent to an absent Lab: {said:?}");
    }
    two.passes(5 * 3_600_000);
    *two.link.longest.lock().unwrap() = Duration::ZERO;
    two.starts(1).await;
    two.at(1).local(lab.clone()).await;
    let mut said = two.settled().await;
    said.extend(two.minutes(2).await);
    said.extend(two.arrived(&[(0, studio.as_ref().unwrap()), (1, &lab)]).await);
    // (Lists that aren't confirmed within three seconds may go whole to one that asks again.)
    let longest = *two.link.longest.lock().unwrap();
    assert!(longest >= Duration::from_secs(3) || !said.iter().any(|(_, about, _)| about == "setupLists"), "{longest:?}: {said:?}");
}

/// A turn's events on one computer, and those of its conversation another follows.
struct Followed {
    says: tokio::sync::broadcast::Sender<Value>,
    from: kuvo_server::Dispatcher,
    _owner: kuvo_server::Dispatcher,
    _serves: Option<tokio::task::JoinHandle<()>>,
}

async fn followed(two: &Two) -> Followed {
    use kuvo_peers::{devices::Devices, ownership::{Handle, SetupState}, session_follow};
    let (says, _) = tokio::sync::broadcast::channel(4096);
    let mut built = vec![];
    let mut serves = None;
    for side in [1, 0] {
        let at = two.at(side);
        let devices = Devices::load(two.homes[side].path(), NAMES[side].into(), ComputerKind::Machine).await.unwrap().devices;
        let owners = Handle::new(at.reader(), at.relay_handle(), devices.clone(), SetupState::default);
        let mut routes = kuvo_server::Registry::new();
        let events = says.clone();
        routes.register::<kuvo_protocol::routes::get_kuvo_agents_api_event::Spec, _, _>(kuvo_server::Access::Any, move |_| {
            let connected = futures_util::stream::once(async { json!({"type":"server.connected","data":{}}) });
            let events = futures_util::stream::unfold(events.subscribe(), |mut events| async move { Some((events.recv().await.ok()?, events)) });
            let body = connected.chain(events).map(|event| Ok(bytes::Bytes::from(format!("data: {event}\n\n"))));
            async { Ok(kuvo_server::RouteReply::stream::<200>("text/event-stream", body)) }
        });
        let follows = session_follow::Follows::new(at.reader(), at.relay_handle(), at.reach_again());
        kuvo_peers::routes::register(&mut routes, at.reader(), devices, follows, Default::default, || {}, None, None, None);
        let dispatcher = routes.build(Default::default());
        if side == 1 {
            serves = session_follow::serve(at.reader(), at.relay_handle().unwrap(), dispatcher.downgrade(), owners);
        }
        built.push(dispatcher);
    }
    Followed { says, from: built.pop().unwrap(), _owner: built.pop().unwrap(), _serves: serves }
}

impl Followed {
    /// The events of Lab's conversation `n` as Studio hears them, until the follow is over.
    async fn follow(&self, n: usize) -> tokio::sync::mpsc::UnboundedReceiver<Value> {
        use kuvo_server::{Caller, DispatchRequest, LocalOrigin, Transport};
        let answer = self.from.dispatch(DispatchRequest {
            method: http::Method::GET,
            path: format!("kuvo/peer-session/{}/ses_lab{n:04}/events", kuvo_wire::keys::encode(&public(KEYS[1]))),
            headers: Default::default(),
            body: Default::default(),
            caller: Caller::Local(Transport::Http { origin: LocalOrigin::App, internal: false }),
        }, Default::default()).await;
        let status = answer.status;
        let mut body = http_body_util::BodyStream::new(answer.body);
        assert_eq!(status, http::StatusCode::OK, "{:?}", body.next().await);
        let (heard, hears) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Some(Ok(frame)) = body.next().await {
                for event in String::from_utf8(frame.into_data().unwrap().to_vec()).unwrap().lines().filter_map(|line| line.strip_prefix("data: ")) {
                    let _ = heard.send(serde_json::from_str(event).unwrap());
                }
            }
        });
        hears
    }

    fn says(&self, n: usize, kind: &str, delta: &str) {
        self.says.send(json!({"type":kind,"data":{"sessionID":format!("ses_lab{n:04}"),"delta":delta}})).unwrap();
    }
}

async fn hears(events: &mut tokio::sync::mpsc::UnboundedReceiver<Value>) -> Option<Value> {
    tokio::time::timeout(LIMIT, events.recv()).await.expect("nothing came")
}

#[tokio::test]
async fn an_agents_words_reach_another_computer_twice_a_second_each_in_its_place() {
    let (two, _, _) = both().await;
    let followed = followed(&two).await;
    let mut events = followed.follow(1).await;
    assert_eq!(hears(&mut events).await.unwrap()["type"], "server.connected");
    two.settled().await;
    let mut said = String::new();
    let began = std::time::Instant::now();
    for n in 0..100 {
        let word = format!("word {n} ");
        followed.says(1, "session.text.delta", &word);
        said += &word;
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // What isn't words goes at once, after the words before it.
    followed.says(1, "session.step.ended", "");
    let mut heard = String::new();
    loop {
        let event = hears(&mut events).await.unwrap();
        match event["type"].as_str().unwrap() {
            "session.text.delta" => heard += event["data"]["delta"].as_str().unwrap(),
            "session.step.ended" => break,
            _ => {}
        }
    }
    assert_eq!(heard, said);
    // (Two seconds of words, which a busy computer takes longer to say.)
    let took = began.elapsed();
    let mails = two.settled().await;
    let parts = kinds(&mails, 1, "sessionFollow").len();
    let most = took.as_millis() as usize / 500 + 4;
    assert!((4..=most).contains(&parts), "{parts} for {took:?} of words");
}

#[tokio::test]
async fn all_thats_followed_on_a_computer_is_kept_with_one_message_and_a_lost_one_shows() {
    let (two, _, _) = both().await;
    let followed = followed(&two).await;
    let mut one = followed.follow(1).await;
    let mut other = followed.follow(2).await;
    for events in [&mut one, &mut other] {
        assert_eq!(hears(events).await.unwrap()["type"], "server.connected");
    }
    two.settled().await;
    let quiet = two.minutes(5).await;
    assert_eq!(kinds(&quiet, 0, "sessionFollows").len(), 10, "{quiet:?}");
    assert_eq!(kinds(&quiet, 1, "sessionFollows").len(), 10);
    assert!(!quiet.iter().any(|(_, about, _)| about == "sessionFollow"), "{quiet:?}");
    for events in [&mut one, &mut other] {
        for _ in 0..10 {
            assert_eq!(hears(events).await.expect("still followed")["type"], "server.heartbeat");
        }
    }

    // A word is lost: it says so within half a minute, and what's opened again misses nothing more.
    let mut lost = false;
    two.lose(move |from, mail| from == 1 && mail.0.contains_key("sessionFollow") && !std::mem::replace(&mut lost, true));
    followed.says(1, "session.text.delta", "lost");
    two.settled().await;
    two.minutes(1).await;
    assert_eq!(hears(&mut one).await, None);
    followed.says(2, "session.text.delta", "still here");
    loop {
        let event = hears(&mut other).await.expect("the other goes on");
        if event["type"] == "session.text.delta" { break; }
    }
    let mut again = followed.follow(1).await;
    assert_eq!(hears(&mut again).await.unwrap()["type"], "server.connected");

    // Closed here, it isn't kept there; with nothing followed nothing is said.
    drop((again, other));
    drop(followed);
    two.settled().await;
    let after = two.minutes(3).await;
    assert!(kinds(&after, 0, "sessionFollows").len() <= 6, "{after:?}");
}

#[tokio::test]
async fn a_follow_ends_when_its_computer_stops_answering() {
    let (two, _, _) = both().await;
    let followed = followed(&two).await;
    let mut events = followed.follow(1).await;
    assert_eq!(hears(&mut events).await.unwrap()["type"], "server.connected");
    // Its connection stands and nothing comes: as from a computer that hangs.
    two.lose(|from, _| from == 1);
    two.minutes(2).await;
    assert_eq!(hears(&mut events).await, None);
}

#[tokio::test]
async fn a_busy_moves_list_sends_one_edit_and_survives_silent_minutes() {
    use kuvo_wire::keys::encode;
    let (mut two, ..) = both().await;
    let run = two.homes[0].path().join("run/moves");
    let from = encode(&public(KEYS[0]));
    let to = encode(&public([71; 32]));
    let file = |n: usize| run.join(format!("mov_case{n}.json"));
    let save = |n: usize, stage: &str| {
        let value = json!({
            "formatVersion":1, "id":format!("mov_case{n}"), "thing":format!("bot_case{n}"),
            "kind":"bot", "name":format!("{} project {n}", "A".repeat(199)), "from":from, "to":to,
            "peer":to, "role":"from", "stage":stage, "started":1_000_000+n,
            "sessions": (0..10).map(|s| format!("ses_{:016x}", n * 10 + s)).collect::<Vec<_>>(),
        });
        kuvo_store::files::write_atomic(&file(n), &serde_json::to_vec(&value).unwrap()).unwrap();
    };
    let visible = |n: usize| {
        let view = two.at(1).reader().view();
        kuvo_peers::moves::bot_moving_elsewhere(&view, &format!("bot_case{n}"), two.clock.load(Ordering::SeqCst)) == Some(to.clone())
    };
    std::fs::create_dir_all(&run).unwrap();
    for n in 0..20 { save(n, "copying"); }
    two.until(|| (0..20).all(visible).then_some(()).ok_or("incomplete move inventory".into())).await;
    two.settled().await;
    save(12, "switching");
    two.says(&["moving"]).await;
    let change = two.settled().await;
    let quiet = two.minutes(4).await;
    let cost = |said: &[(usize, String, usize)]| {
        let rows = kinds(said, 0, "moving");
        (rows.len(), rows.iter().map(|(.., bytes)| bytes).sum::<usize>())
    };
    eprintln!("one of twenty moves {:?}, four quiet minutes {:?}", cost(&change), cost(&quiet));
    assert!((0..20).all(visible), "An active move expired");
    assert_eq!(cost(&quiet), (0, 0));
    assert!(cost(&change).0 == 1 && cost(&change).1 < 600);
    // Miss the clear, then let the normal revision check repair it.
    two.lose(|side, mail| side == 0 && mail.0.contains_key("moving"));
    std::fs::remove_file(file(12)).unwrap();
    two.says(&["moving"]).await;
    two.settled().await;
    two.lose(|_, _| false);
    two.minutes(2).await;
    assert!(!visible(12) && visible(13), "a missed removal wasn't repaired");

    two.minutes(4).await;
    two.stops(0).await;
    two.stops(1).await;
    two.starts(1).await;
    let view = two.at(1).reader().view();
    assert_eq!(kuvo_peers::moves::bot_moving_elsewhere(&view, "bot_case13", two.clock.load(Ordering::SeqCst)),
        Some(to), "the guard against deleting a moving bot must survive a restart before reconnect");
}
