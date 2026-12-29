//! Your boxes as one list (`kuvo_box::boxes`): a stand-in for the box on this computer, and
//! stand-in boxes of your other computers on a stand-in relay. What's asserted is what a client
//! shows and may do: which computers it reaches, how each stands, and how it pairs.

use std::io::Read;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use kuvo_box::boxes::{Boxes, Options, Pairing, Reach, Timing};
use kuvo_box::link::stand_in::{Host, RELAY_URL, Relay};
use kuvo_box::link::{Keeper, Kept, MemoryKeeper, keys};
use kuvo_box::transport::{Closer, Request, Response, Stream, Transport};
use kuvo_box::{BoxClient, Error, gate};
use serde_json::{Value, json};

/// What a stand-in box does when it's asked to pair a device: its status and answer.
type Pairs = Box<dyn Fn(&Value) -> (u16, Value) + Send>;

/// A stand-in box: `kuvo/info`, a list of computers, and whatever else a test gives it to answer.
#[derive(Default)]
struct StandInBox {
    name: String,
    here: bool,
    features: Mutex<Option<Vec<String>>>,
    /// What its `kuvo/info` says of this client (`compatibility`), where a test says.
    compatibility: Mutex<Option<Value>>,
    computers: Mutex<Value>,
    seen: Mutex<Vec<Request>>,
    /// What `POST kuvo/devices/pair` does with the key it's shown, and answers.
    pair: Mutex<Option<Pairs>>,
    /// The followed list's lines, written by the test.
    lines: Mutex<Option<Receiver<String>>>,
    /// Whether its `kuvo/info` fails now (a slow or busy box), while its line goes on.
    info_fails: std::sync::atomic::AtomicBool,
    blocked_read: Mutex<Option<(Sender<()>, Receiver<()>)>>,
    /// The next wake asked of it: says it was asked, then answers what the test sends.
    wake: Mutex<Option<(Sender<()>, Receiver<(u16, Value)>)>>,
}

struct Lines(Receiver<String>, Vec<u8>);

impl Read for Lines {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        if self.1.is_empty() {
            match self.0.recv() {
                Ok(line) => self.1 = line.into_bytes(),
                Err(_) => return Ok(0),
            }
        }
        let count = buffer.len().min(self.1.len());
        buffer[..count].copy_from_slice(&self.1[..count]);
        self.1.drain(..count);
        Ok(count)
    }
}

impl Transport for StandInBox {
    fn send(&self, request: &Request) -> kuvo_box::Result<Response> {
        if let Some(answer) = kuvo_box::line::by_routes::send(request) {
            return answer;
        }
        self.seen.lock().unwrap().push(request.clone());
        let json = |status: u16, value: Value| Ok(Response { status, content_type: Some("application/json".into()), body: value.to_string().into_bytes() });
        match (request.method.as_str(), request.route()) {
            ("GET", "kuvo/info") if self.info_fails.load(std::sync::atomic::Ordering::SeqCst) => json(504, json!({ "message": "It didn’t answer in time." })),
            ("GET", "kuvo/info") => {
                let features = self.features.lock().unwrap().clone().unwrap_or_else(|| gate::REQUIRED.iter().copied().chain(["update.fleet"]).map(str::to_owned).collect());
                let mut info = json!({ "kind": "machine", "name": self.name, "features": features });
                if let Some(compatibility) = self.compatibility.lock().unwrap().clone() {
                    info["compatibility"] = compatibility;
                }
                json(200, info)
            }
            ("GET", "kuvo/computers") => json(200, self.computers.lock().unwrap().clone()),
            ("POST", "kuvo/devices/pair") => match &*self.pair.lock().unwrap() {
                Some(pair) => {
                    let (status, value) = pair(request.body.as_ref().unwrap_or(&Value::Null));
                    json(status, value)
                }
                None => json(404, json!({})),
            },
            ("POST", route) if route.starts_with("kuvo/computers/") && route.ends_with("/connect") => match self.wake.lock().unwrap().take() {
                Some((asked, answer)) => {
                    asked.send(()).unwrap();
                    let (status, value) = answer.recv().unwrap();
                    json(status, value)
                }
                None => json(202, json!({})),
            },
            ("POST", "work") => json(200, json!({ "name": self.name })),
            ("GET", "whoami") => json(200, json!({ "name": self.name })),
            ("GET", "blocked-read") => {
                let blocked = self.blocked_read.lock().unwrap().take();
                if let Some((started, release)) = blocked {
                    started.send(()).unwrap();
                    let _ = release.recv();
                }
                json(200, json!({ "name": self.name }))
            },
            _ => json(404, json!({})),
        }
    }

    fn open(&self, request: &Request, hold: &dyn Fn(Closer) -> bool) -> kuvo_box::Result<Stream> {
        self.seen.lock().unwrap().push(request.clone());
        // The one line, carrying the followed list as a box's does.
        if request.route() == "kuvo/line" {
            let lines = Mutex::new(self.lines.lock().unwrap().take());
            let open: kuvo_box::line::by_routes::Open = Arc::new(move |_: &Request, hold: &dyn Fn(Closer) -> bool| {
                hold(Closer::nothing());
                let lines = lines.lock().unwrap().take().expect("followed once");
                Ok(Stream { status: 200, content_type: Some("application/x-ndjson".into()), reader: Box::new(std::io::BufReader::new(Lines(lines, Vec::new()))), closer: Closer::nothing() })
            });
            return kuvo_box::line::by_routes::open(request, hold, open).expect("the line");
        }
        hold(Closer::nothing());
        let lines = self.lines.lock().unwrap().take().expect("followed once");
        Ok(Stream { status: 200, content_type: Some("application/x-ndjson".into()), reader: Box::new(std::io::BufReader::new(Lines(lines, Vec::new()))), closer: Closer::nothing() })
    }

    fn streams(&self) -> bool {
        true
    }

    fn here(&self) -> bool {
        self.here
    }

    fn describe(&self) -> String {
        self.name.clone()
    }
}

/// A setup: this computer (a MacBook, a member), the main computer (a Mac mini) and a Linux
/// machine, the last two on the relay.
struct Setup {
    relay: Relay,
    macbook: Arc<StandInBox>,
    mini: (Arc<StandInBox>, Host),
    devbox: (Arc<StandInBox>, Host),
    keeper: Arc<MemoryKeeper>,
    kept: tempfile::TempDir,
    lines: Sender<String>,
}

const MACBOOK_KEY: &str = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8";

impl Setup {
    fn new() -> Setup {
        let relay = Relay::new();
        let remote = |name: &str| {
            let served = Arc::new(StandInBox { name: name.into(), ..StandInBox::default() });
            let host = Host::start(&relay, served.clone(), name);
            (served, host)
        };
        let (mini, devbox) = (remote("Mac mini"), remote("devbox"));
        let (lines, receiver) = channel();
        let macbook = Arc::new(StandInBox { name: "MacBook".into(), here: true, lines: Mutex::new(Some(receiver)), ..StandInBox::default() });
        let setup = Setup { relay, macbook, mini, devbox, keeper: Arc::new(MemoryKeeper::default()), kept: tempfile::tempdir().unwrap(), lines };
        *setup.macbook.computers.lock().unwrap() = setup.list();
        // The nearest box vouches for the app to the main computer, and every box of the setup
        // takes the device from the main computer's phones document.
        let (mini, devbox) = (setup.mini.1.clone(), setup.devbox.1.clone());
        setup.pairs(move |asked| {
            let key: [u8; 32] = keys::decode_exact(asked["key"].as_str().unwrap()).expect("a key");
            mini.pair(key);
            devbox.pair(key);
            (200, json!({ "paired": true, "pairing": "pair_1" }))
        });
        setup
    }

    fn pairs(&self, pair: impl Fn(&Value) -> (u16, Value) + Send + 'static) {
        *self.macbook.pair.lock().unwrap() = Some(Box::new(pair));
    }

    /// `kuvo/computers` as the MacBook's box says it.
    fn list(&self) -> Value {
        let row = |name: &str, kind: &str, host: &Host| json!({ "key": host.key_text(), "name": name, "kind": kind, "reach": "connected", "via": "relay", "address": host.address_text(), "relay": RELAY_URL });
        json!({ "computers": [
            { "key": MACBOOK_KEY, "name": "MacBook", "kind": "mac", "here": true, "reach": "connected", "via": "here", "address": "AAECAwQFBgcICQoLDA0ODw", "relay": RELAY_URL },
            row("Mac mini", "mac", &self.mini.1),
            row("devbox", "machine", &self.devbox.1),
        ] })
    }

    fn timing() -> Timing {
        let mut timing = Timing { away_after: Duration::ZERO, pair_again: Duration::ZERO, look_again: Duration::ZERO, ..Timing::default() };
        timing.link.retry_first = Duration::ZERO;
        timing.link.retry_most = Duration::ZERO;
        timing
    }

    fn boxes_with(&self, nearest: bool, timing: Timing) -> Boxes {
        Boxes::new(Options {
            nearest: nearest.then(|| self.macbook.clone() as Arc<dyn Transport>),
            keeper: self.keeper.clone(),
            dial: self.relay.dial(),
            name: "MacBook".into(),
            app: "0.8.0".into(),
            kept: Some(self.kept.path().join("desktop/boxes.json")),
            timing,
        })
    }

    fn boxes(&self) -> Boxes {
        self.boxes_with(true, Setup::timing())
    }

    fn pair_asks(&self) -> Vec<Value> {
        self.macbook.seen.lock().unwrap().iter().filter(|request| request.route() == "kuvo/devices/pair").filter_map(|request| request.body.clone()).collect()
    }
}

fn reach(boxes: &Boxes) -> Vec<(String, Reach)> {
    boxes.rows().into_iter().map(|row| (row.computer.name.clone(), row.reach)).collect()
}

fn named(boxes: &Boxes, name: &str) -> String {
    boxes.rows().into_iter().find(|row| row.computer.name == name).expect("listed").computer.key
}

fn whoami(boxes: &Boxes, name: &str) -> kuvo_box::Result<Value> {
    boxes.client(&named(boxes, name)).expect("a client").get("whoami")
}

/// The setup's devbox as a rented computer, and `boxes` on it. `asleep`: how its row says it.
fn rented(setup: &Setup) -> (Boxes, String, impl Fn(bool)) {
    let key = setup.devbox.1.key_text();
    *setup.macbook.features.lock().unwrap() = Some(gate::REQUIRED.iter().copied().chain(["update.fleet", "sandbox.work"]).map(str::to_owned).collect());
    let mut list = setup.list();
    list["computers"][2]["sandbox"] = json!({"id":"sbx_fixture","state":"ready","plan":"starter"});
    *setup.macbook.computers.lock().unwrap() = list.clone();
    let boxes = setup.boxes();
    boxes.read_list().unwrap();
    boxes.settle();
    let (macbook, on) = (setup.macbook.clone(), boxes.clone());
    let asleep = move |asleep: bool| {
        let mut list = list.clone();
        list["computers"][2]["reach"] = json!(if asleep { "away" } else { "connected" });
        *macbook.computers.lock().unwrap() = list;
        on.read_list().unwrap();
    };
    (boxes, key, asleep)
}

impl Setup {
    /// Every wake asked of the nearest box for the computer `key`.
    fn wakes(&self, key: &str) -> Vec<Request> {
        let route = format!("kuvo/computers/{key}/connect");
        self.macbook.seen.lock().unwrap().iter().filter(|request| request.route() == route).cloned().collect()
    }

    fn worked(&self) -> usize {
        self.devbox.0.seen.lock().unwrap().iter().filter(|request| request.route() == "work").count()
    }

    /// Holds the next wake: told once it's asked, it's answered with what's sent.
    fn hold_wake(&self) -> (Receiver<()>, Sender<(u16, Value)>) {
        let ((asked, was_asked), (answer, answered)) = (channel(), channel());
        *self.macbook.wake.lock().unwrap() = Some((asked, answered));
        (was_asked, answer)
    }
}

const SOON: Duration = Duration::from_secs(20);

fn work(client: &BoxClient) -> kuvo_box::Result<Value> {
    client.value(&Request::post("work", json!({})))
}

#[test]
fn looking_at_a_sleeping_rented_computer_never_wakes_it() {
    let setup = Setup::new();
    let (boxes, key, asleep) = rented(&setup);
    let peer = boxes.client(&key).unwrap();
    let owner = boxes.nearest().unwrap().peer_for_owner(&key, "devbox");
    assert!(Arc::ptr_eq(&peer.transport(), &owner.transport()), "owner view shares the stable transport");
    assert!(!owner.asleep());
    work(&peer).unwrap();
    assert!(setup.wakes(&key).is_empty(), "one that's awake is just asked");

    asleep(true);
    assert!(owner.asleep() && !owner.waking());
    let _ = owner.get::<Value>("whoami");
    let _ = boxes.check(&key);
    boxes.settle();
    boxes.read_list().unwrap();
    assert!(setup.wakes(&key).is_empty(), "a read, a check, a reconnect and the list wake nothing");
}

#[test]
fn everything_asked_of_a_sleeping_computer_waits_on_one_wake_and_goes_once() {
    let setup = Setup::new();
    let (boxes, key, asleep) = rented(&setup);
    let owner = boxes.nearest().unwrap().peer_for_owner(&key, "devbox");
    asleep(true);
    let (asked, answer) = setup.hold_wake();
    let ask = || {
        let owner = owner.clone();
        std::thread::spawn(move || work(&owner))
    };
    let first = ask();
    asked.recv_timeout(SOON).expect("its wake is asked");
    assert!(owner.waking());
    let second = ask();
    assert_eq!(setup.worked(), 0, "nothing goes before it's up");
    answer.send((202, json!({}))).unwrap();
    assert_eq!(first.join().unwrap().unwrap()["name"], "devbox");
    assert_eq!(second.join().unwrap().unwrap()["name"], "devbox");
    assert_eq!(setup.worked(), 2, "each once");
    let wakes = setup.wakes(&key);
    assert_eq!(wakes.len(), 1);
    assert_eq!((wakes[0].method.as_str(), wakes[0].path.ends_with("/connect?wait=work"), wakes[0].body.clone()), ("POST", true, Some(json!({}))));
    asleep(false);
    assert!(!owner.asleep() && !owner.waking());
}

#[test]
fn a_wake_that_failed_sends_nothing_and_only_asking_again_wakes_again() {
    let setup = Setup::new();
    let (boxes, key, asleep) = rented(&setup);
    let owner = boxes.nearest().unwrap().peer_for_owner(&key, "devbox");
    asleep(true);
    let (_asked, answer) = setup.hold_wake();
    answer.send((503, json!({"reason":"wakeFailed","message":"Couldn’t wake devbox."}))).unwrap();
    let error = work(&owner).unwrap_err();
    assert!(kuvo_box::boxes::wake_failed(&error));
    assert_eq!(error.to_string(), "Couldn’t wake devbox.");
    assert_eq!(setup.worked(), 0);
    boxes.settle();
    boxes.read_list().unwrap();
    let _ = owner.get::<Value>("whoami");
    assert_eq!(setup.wakes(&key).len(), 1, "never again by itself");

    work(&owner).unwrap();
    assert_eq!((setup.wakes(&key).len(), setup.worked()), (2, 1));
}

#[test]
fn from_a_member_computer_the_app_pairs_through_its_own_box_and_reaches_the_others() {
    let setup = Setup::new();
    let boxes = setup.boxes();
    boxes.read_list().unwrap();
    // Before it's paired, nothing's asked of another computer.
    assert_eq!(reach(&boxes), [("MacBook".into(), Reach::Nearest), ("Mac mini".into(), Reach::Connecting), ("devbox".into(), Reach::Connecting)]);
    assert!(setup.mini.1.hellos().is_empty());

    boxes.settle();
    assert_eq!(boxes.pairing(), Pairing::Paired);
    assert_eq!(reach(&boxes), [("MacBook".into(), Reach::Nearest), ("Mac mini".into(), Reach::Connected), ("devbox".into(), Reach::Connected)]);
    // It asked its own box, once, with its public key, as a desktop.
    let asks = setup.pair_asks();
    assert_eq!(asks.len(), 1);
    assert_eq!((asks[0]["kind"].as_str(), asks[0]["name"].as_str()), (Some("desktop"), Some("MacBook")));
    assert_eq!(keys::decode(asks[0]["key"].as_str().unwrap()).map(|key| key.len()), Some(32));

    // A session on the main computer is asked of the main computer's own box, directly.
    assert_eq!(whoami(&boxes, "Mac mini").unwrap()["name"], "Mac mini");
    assert_eq!(whoami(&boxes, "devbox").unwrap()["name"], "devbox");
    assert_eq!(setup.mini.1.hellos()[0]["client"], "desktop");
    // This computer's own box is the nearest: asked locally, though the list says where it is on
    // the relay too.
    assert_eq!(whoami(&boxes, "MacBook").unwrap()["name"], "MacBook");
    assert!(boxes.client(MACBOOK_KEY).unwrap().here());
    // One box's client finds another's, as a settings picker does.
    let mini = boxes.rows().into_iter().find(|row| row.computer.name == "Mac mini").unwrap().computer;
    assert_eq!(boxes.nearest().unwrap().computer(&mini).unwrap().get::<Value>("whoami").unwrap()["name"], "Mac mini");
}

#[test]
fn a_computer_confirming_its_list_shows_waiting_for_an_already_paired_app() {
    let setup = Setup::new();
    let waiting = "Checking this app with your other computers…";
    setup.mini.1.set_pairing_wait(Some(waiting));
    let boxes = setup.boxes();
    boxes.read_list().unwrap();
    boxes.settle();
    let host = setup.mini.1.key_text();
    assert_eq!(boxes.check(&host), Some(Reach::Waiting(waiting.into())));
    assert_eq!(boxes.pairing(), Pairing::Paired);
    setup.mini.1.set_pairing_wait(None);
    assert_eq!(boxes.check(&host), Some(Reach::Connected));
}

#[test]
fn a_device_thats_removed_stays_out_until_you_pair_it_again_yourself() {
    let setup = Setup::new();
    let boxes = setup.boxes();
    boxes.read_list().unwrap();
    boxes.settle();
    let first = setup.pair_asks()[0]["key"].as_str().unwrap().to_owned();
    assert_eq!(whoami(&boxes, "Mac mini").unwrap()["name"], "Mac mini");

    // Removed from another device: every computer turns it away, and its own box won't vouch
    // for that key again.
    let key: [u8; 32] = keys::decode_exact(&first).unwrap();
    setup.mini.1.remove(&key);
    setup.devbox.1.remove(&key);
    setup.pairs(|_| (409, json!({ "message": "This app was removed from your devices.", "reason": "removed" })));
    assert!(kuvo_box::link::is_unpaired(&whoami(&boxes, "Mac mini").unwrap_err()));
    boxes.settle();
    boxes.settle();
    assert_eq!(boxes.pairing(), Pairing::Removed("This app was removed from your devices.".into()));
    assert_eq!(reach(&boxes)[1], ("Mac mini".to_owned(), Reach::NotPaired));
    // It never makes itself a new key to get back in.
    assert!(setup.pair_asks().iter().all(|ask| ask["key"] == first.as_str()));
    boxes.settle();
    assert!(setup.pair_asks().len() <= 2, "it doesn't keep asking once it's told it was removed");

    // On your word: a new key, paired anew.
    let (mini, devbox) = (setup.mini.1.clone(), setup.devbox.1.clone());
    setup.pairs(move |asked| {
        let key: [u8; 32] = keys::decode_exact(asked["key"].as_str().unwrap()).unwrap();
        mini.pair(key);
        devbox.pair(key);
        (200, json!({ "paired": true, "pairing": "pair_2" }))
    });
    assert_eq!(boxes.pair_again(), Pairing::Paired);
    boxes.settle();
    assert_ne!(setup.pair_asks().last().unwrap()["key"], first.as_str());
    assert_eq!(whoami(&boxes, "Mac mini").unwrap()["name"], "Mac mini");
}

/// One computer turns it away while its own can't ask the main one: the others are looked at as
/// before, and the one that turned it away is once it takes it again.
#[test]
fn an_app_waiting_to_be_paired_again_still_reaches_computers_that_take_it() {
    let setup = Setup::new();
    let boxes = setup.boxes();
    boxes.read_list().unwrap();
    boxes.settle();
    let key: [u8; 32] = keys::decode_exact(setup.pair_asks()[0]["key"].as_str().unwrap()).unwrap();
    setup.devbox.1.remove(&key);
    let away = "Mac mini isn’t answering. This app reaches your other computers once it does.";
    setup.pairs(move |_| (503, json!({ "message": away })));
    assert!(kuvo_box::link::is_unpaired(&whoami(&boxes, "devbox").unwrap_err()));
    boxes.settle();
    boxes.settle();
    assert_eq!(boxes.pairing(), Pairing::Waiting(away.into()));
    assert_eq!(reach(&boxes)[1..], [("Mac mini".to_owned(), Reach::Connected), ("devbox".to_owned(), Reach::NotPaired)]);

    setup.devbox.1.pair(key);
    boxes.settle();
    assert_eq!(boxes.pairing(), Pairing::Waiting(away.into()));
    assert_eq!(reach(&boxes)[2], ("devbox".to_owned(), Reach::Connected));
    assert_eq!(whoami(&boxes, "devbox").unwrap()["name"], "devbox");
}

#[test]
fn a_cached_pairing_checks_again_but_a_readd_requires_the_users_action() {
    let setup = Setup::new();
    let checking = "Checking this app with your other computers…";
    setup.pairs(move |_| (503, json!({"reason":"pairing-wait", "message":checking})));
    let boxes = setup.boxes();
    boxes.read_list().unwrap();
    boxes.settle();
    assert_eq!(boxes.pairing(), Pairing::Checking(checking.into()));
    let first_key = setup.pair_asks()[0]["key"].clone();

    setup.pairs(|_| (409, json!({"reason":"pairing-readd", "title":"This app needs to be paired again",
        "message":"The computer that added this app was removed. Pair this app again from one of your computers.",
        "action":{"label":"Pair Again…", "route":"kuvo/devices/pair"}})));
    boxes.settle();
    let Pairing::Readd(refusal) = boxes.pairing() else { panic!("the box asked for Pair Again") };
    assert_eq!(refusal.title.as_deref(), Some("This app needs to be paired again"));
    assert_eq!(refusal.pair_again_label(), Some("Pair Again…"));
    assert_eq!(setup.pair_asks().len(), 2);
    boxes.settle();
    assert_eq!(setup.pair_asks().len(), 2);

    setup.pairs(|_| (200, json!({"paired":true})));
    assert_eq!(boxes.pair_again(), Pairing::Paired);
    assert_ne!(setup.pair_asks().last().unwrap()["key"], first_key);
}

#[test]
fn while_the_main_computer_isnt_answering_the_app_waits_and_says_so_in_the_boxs_words() {
    let setup = Setup::new();
    setup.pairs(|_| (503, json!({ "message": "Mac mini isn’t answering. This app reaches your other computers once it does." })));
    let boxes = setup.boxes();
    boxes.read_list().unwrap();
    boxes.settle();
    assert_eq!(boxes.pairing(), Pairing::Waiting("Mac mini isn’t answering. This app reaches your other computers once it does.".into()));
    assert!(setup.mini.1.hellos().is_empty() && setup.devbox.1.hellos().is_empty(), "nothing's asked over the link before it's paired");

    // A box that refuses says why (the switch is off there).
    setup.pairs(|_| (409, json!({ "message": "“Let my devices connect” is off on Mac mini." })));
    boxes.settle();
    assert_eq!(boxes.pairing(), Pairing::Refused("“Let my devices connect” is off on Mac mini.".into()));
}

#[test]
fn a_computer_thats_off_is_away_and_back_once_it_answers_again() {
    let setup = Setup::new();
    let boxes = setup.boxes();
    boxes.read_list().unwrap();
    boxes.settle();
    setup.devbox.1.stop();
    assert_eq!(whoami(&boxes, "devbox"), Err(Error::Unreachable("Couldn't reach devbox.".into())));
    boxes.settle();
    assert_eq!(reach(&boxes)[2], ("devbox".to_owned(), Reach::Away("Couldn't reach devbox.".into())));
    // The others are as they were.
    assert_eq!(reach(&boxes)[1], ("Mac mini".to_owned(), Reach::Connected));
    setup.devbox.1.connect();
    boxes.settle();
    assert_eq!(reach(&boxes)[2], ("devbox".to_owned(), Reach::Connected));
}

#[test]
fn a_computer_that_just_stopped_answering_isnt_called_away_at_once() {
    let setup = Setup::new();
    let mut patient = Setup::timing();
    patient.away_after = Duration::from_secs(3600);
    let boxes = setup.boxes_with(true, patient);
    boxes.read_list().unwrap();
    boxes.settle();
    setup.devbox.1.stop();
    let _ = whoami(&boxes, "devbox");
    boxes.settle();
    assert_eq!(reach(&boxes)[2], ("devbox".to_owned(), Reach::Connecting));
}

/// A computer whose line still says it's there isn't called away because one request failed
/// (PROTOCOL.md, "The line"): only its line's silence says that.
#[test]
fn a_computer_whose_line_still_beats_isnt_away_when_one_request_fails() {
    let setup = Setup::new();
    let boxes = setup.boxes();
    boxes.read_list().unwrap();
    boxes.settle();
    let key = named(&boxes, "devbox");
    let client = boxes.client(&key).expect("its client");
    // Something followed there: its line is open, and the box has said hello on it.
    let (_lines, list) = channel();
    *setup.devbox.0.lines.lock().unwrap() = Some(list);
    let _followed = client.follow_notices();
    while !client.line().heard_within(Duration::from_secs(3600)) {
        std::thread::yield_now();
    }
    // Its `kuvo/info` fails now (a busy box): it's still connected, not away.
    setup.devbox.0.info_fails.store(true, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(boxes.check(&key), Some(Reach::Connected));
    assert_eq!(reach(&boxes)[2], ("devbox".to_owned(), Reach::Connected));
}

/// An older box on another computer that says it's held for this client is drawn held, as it
/// says; what it's asked still goes to it, and it answers.
#[test]
fn an_older_box_on_another_computer_is_held_as_it_says_and_still_asked() {
    let setup = Setup::new();
    *setup.devbox.0.features.lock().unwrap() = Some(vec!["sessions.list".into()]);
    *setup.devbox.0.compatibility.lock().unwrap() = Some(json!({ "state": "held", "missing": ["messages.send"] }));
    let boxes = setup.boxes();
    boxes.read_list().unwrap();
    boxes.settle();
    assert_eq!(reach(&boxes)[2].1, Reach::Held { missing: vec!["messages.send".into()] });
    assert!(whoami(&boxes, "devbox").is_ok(), "sent, and the box answers");
    assert!(setup.devbox.0.seen.lock().unwrap().iter().any(|request| request.route() == "whoami"));
    // Updated, it's let go at the next look.
    *setup.devbox.0.features.lock().unwrap() = None;
    *setup.devbox.0.compatibility.lock().unwrap() = None;
    let mut soon = Setup::timing();
    soon.follow.held_again = Duration::ZERO;
    let again = setup.boxes_with(true, soon);
    again.read_list().unwrap();
    again.settle();
    assert_eq!(reach(&again)[2], ("devbox".to_owned(), Reach::Connected));
}

#[test]
fn a_beta35_member_accepts_new_desktop_work_while_behind_the_accepted_pack() {
    let setup = Setup::new();
    let beta35 = gate::REQUIRED.iter().copied().map(str::to_owned).collect();
    *setup.devbox.0.features.lock().unwrap() = Some(beta35);
    let mut list = setup.list();
    list["computers"][2]["fleetUpdate"] = json!({
        "current": "0.8.0-beta.35", "target": "0.8.0-beta.36", "state": "behind", "canRetry": false, "requiresUpdate": true, "line": { "tone": "working", "words": "Getting ready…", "phase": "getting-ready", "brief": "Getting ready…" }
    });
    *setup.macbook.computers.lock().unwrap() = list.clone();
    let boxes = setup.boxes();
    boxes.read_list().unwrap();
    boxes.settle();
    let row = boxes.rows().into_iter().find(|row| row.key() == setup.devbox.1.key_text()).unwrap();
    let member = boxes.nearest().unwrap().computer(&row.computer).unwrap();
    let write = Request::post("api/session/ses_live/message", json!({}));
    assert!(member.send(&write).is_ok());
    assert!(setup.devbox.0.seen.lock().unwrap().iter().any(|request| request.path == write.path));
    let approval = Request::post("api/session/ses_live/permission/ask_one", json!({}));
    assert!(member.send(&approval).is_ok());
    assert!(setup.devbox.0.seen.lock().unwrap().iter().any(|request| request.path == approval.path));

    let stop = Request::post("kuvo/sessions/ses_live/stop", json!({}));
    assert!(member.send(&stop).is_ok());
    assert!(setup.devbox.0.seen.lock().unwrap().iter().any(|request| request.path == stop.path));

    list["computers"][2]["fleetUpdate"]["current"] = json!("0.8.0-beta.37");
    list["computers"][2]["fleetUpdate"]["requiresUpdate"] = json!(false);
    *setup.macbook.computers.lock().unwrap() = list;
    boxes.read_list().unwrap();
    assert!(member.send(&write).is_ok());
    assert!(setup.devbox.0.seen.lock().unwrap().iter().any(|request| request.path == write.path));
}

#[test]
fn a_saved_hold_does_not_prevent_work_before_the_first_list_arrives() {
    let setup = Setup::new();
    let boxes = setup.boxes();
    boxes.read_list().unwrap();
    boxes.settle();
    drop(boxes);
    let request = Request::post("kuvo/sessions/start", json!({}));
    let sends_work = |boxes: &Boxes| boxes.nearest().unwrap().send(&request).is_ok();
    let path = setup.kept.path().join("desktop/boxes.json");
    let mut kept: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    kept["nearest_key"] = json!(MACBOOK_KEY);
    kept["fleet_holds"] = json!({ (MACBOOK_KEY): "0.8.0-beta.36" });
    std::fs::write(&path, serde_json::to_vec(&kept).unwrap()).unwrap();
    let restarted = setup.boxes();
    assert!(sends_work(&restarted), "an old saved hold is ignored before the first roster response");
    restarted.read_list().unwrap();
    assert!(sends_work(&restarted));
}

#[test]
fn the_setup_update_stays_drawn_while_a_box_restarts_and_says_it_again() {
    // This computer's box follows the setup's update to beta.42: lokum (the Mac mini here) is
    // switching to it.
    let setup = Setup::new();
    let mut list = setup.list();
    list["computers"][1]["fleetUpdate"] = json!({
        "current": "0.8.0-beta.41", "target": "0.8.0-beta.42", "state": "updating", "stage": "switching", "canRetry": false, "line": { "words": "Switching to beta.42…", "phase": "switching", "brief": "Switching…", "tone": "working" }
    });
    list["fleetUpdate"] = json!({
        "target": "0.8.0-beta.42", "stage": "switching", "phase": "switching", "done": 2, "behind": 0, "updating": 0, "failed": 0, "dismissed": false, "failures": [],
        "shown": true, "title": "Updating to beta.42 · 2 of 3 ready"
    });
    *setup.macbook.computers.lock().unwrap() = list.clone();
    let boxes = setup.boxes();
    boxes.read_list().unwrap();
    let title = |boxes: &Boxes| boxes.fleet_update().and_then(|summary| summary.title);
    let line = |boxes: &Boxes| boxes.rows().into_iter().find(|row| row.computer.name == "Mac mini").and_then(|row| row.computer.fleet_update).map(|update| update.line.words);
    assert_eq!(title(&boxes).as_deref(), Some("Updating to beta.42 · 2 of 3 ready"));

    // Just restarted, the box doesn't know its target yet: its list says no update at all. The
    // notifier and the computer's line stay as last received; they don't blink out.
    *setup.macbook.computers.lock().unwrap() = setup.list();
    boxes.read_list().unwrap();
    assert_eq!(title(&boxes).as_deref(), Some("Updating to beta.42 · 2 of 3 ready"));
    assert_eq!(line(&boxes).as_deref(), Some("Switching to beta.42…"));

    // Then it says it again, done: that's what's drawn.
    list["computers"][1]["fleetUpdate"] = json!({
        "current": "0.8.0-beta.42", "target": "0.8.0-beta.42", "state": "up-to-date", "canRetry": false, "line": { "words": "beta.42 · Up to date", "phase": "done", "brief": "Up to date", "tone": "done" }
    });
    list["fleetUpdate"]["shown"] = json!(false);
    list["fleetUpdate"]["stage"] = json!("finished");
    list["fleetUpdate"]["phase"] = json!("done");
    *setup.macbook.computers.lock().unwrap() = list;
    boxes.read_list().unwrap();
    assert_eq!(boxes.fleet_update().and_then(|summary| summary.shown), Some(false));
    assert_eq!(line(&boxes).as_deref(), Some("beta.42 · Up to date"));
}

#[test]
fn the_kept_list_opens_the_app_with_your_computers_and_holds_nothing_secret() {
    let setup = Setup::new();
    let boxes = setup.boxes();
    boxes.read_list().unwrap();
    boxes.settle();
    let path = setup.kept.path().join("desktop/boxes.json");
    let kept = std::fs::read_to_string(&path).expect("kept");
    // Public facts only: never this device's key or secret.
    let Kept::Found(secret) = setup.keeper.read() else { panic!("its key is in the keeper") };
    for part in secret.split('.') {
        assert!(!kept.contains(part));
    }
    assert!(kept.contains("Mac mini"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    }

    // With no box on this computer answering, the app still opens with your computers, reaches
    // them directly, and reads the list from one of them.
    *setup.mini.0.computers.lock().unwrap() = setup.list();
    let alone = setup.boxes_with(false, Setup::timing());
    assert_eq!(reach(&alone).iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>(), ["MacBook", "Mac mini", "devbox"]);
    alone.settle();
    assert_eq!(whoami(&alone, "Mac mini").unwrap()["name"], "Mac mini");
    assert!(setup.pair_asks().len() == 1, "it doesn't pair again: it's the same device");
}

#[test]
fn old_ssh_preferences_are_ignored_when_restoring_the_computers() {
    let setup = Setup::new();
    let boxes = setup.boxes();
    boxes.read_list().unwrap();
    boxes.settle();
    let devbox = named(&boxes, "devbox");
    let path = setup.kept.path().join("desktop/boxes.json");
    let mut old: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    old["connections"] = json!({(devbox.clone()): {"method":"ssh","destination":"unused.invalid"}});
    // An old saved SSH destination must not become a connection candidate.
    for computer in old["computers"].as_array_mut().unwrap() {
        if computer["key"] == devbox {
            computer["ssh"] = json!(["unused.invalid"]);
        }
    }
    std::fs::write(&path, serde_json::to_vec(&old).unwrap()).unwrap();
    *setup.mini.0.computers.lock().unwrap() = setup.list();
    let restored = setup.boxes_with(false, Setup::timing());
    assert!(restored.rows().iter().any(|row| row.key() == devbox));
    restored.settle();
    assert_eq!(whoami(&restored, "devbox").unwrap()["name"], "devbox");
    let migrated: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert!(migrated.get("connections").is_none());
    assert!(migrated["computers"].as_array().unwrap().iter().all(|row| row.get("ssh").is_none()));
}

#[test]
fn started_it_follows_the_list_and_reaches_a_computer_added_later() {
    let setup = Setup::new();
    // At first only this computer; then the main computer joins.
    let only = json!({ "computers": [setup.list()["computers"][0].clone()] });
    setup.lines.send(format!("{only}\n")).unwrap();
    let boxes = setup.boxes();
    let changed = boxes.changed();
    boxes.start();
    while reach(&boxes) != [("MacBook".to_owned(), Reach::Nearest)] {
        changed.recv_blocking().unwrap();
    }
    assert_eq!(boxes.pairing(), Pairing::NotAsked, "alone, there's nothing to pair for");
    assert!(setup.pair_asks().is_empty());
    setup.lines.send(format!("{}\n", setup.list())).unwrap();
    while reach(&boxes).get(1) != Some(&("Mac mini".to_owned(), Reach::Connected)) {
        changed.recv_blocking().unwrap();
    }
    assert_eq!(whoami(&boxes, "Mac mini").unwrap()["name"], "Mac mini");
    boxes.stop();
}

/// A keeper whose key can't be read now (a locked keychain), though one is kept.
struct Locked(MemoryKeeper, std::sync::atomic::AtomicBool);

impl Keeper for Locked {
    fn read(&self) -> Kept {
        if self.1.load(std::sync::atomic::Ordering::SeqCst) { Kept::Unreadable } else { self.0.read() }
    }

    fn write(&self, kept: &str) -> bool {
        self.0.write(kept)
    }

    fn forget(&self) {
        self.0.forget()
    }
}

#[test]
fn a_key_that_cant_be_read_now_is_never_replaced_by_a_new_one() {
    let setup = Setup::new();
    let keeper = Arc::new(Locked(MemoryKeeper::default(), std::sync::atomic::AtomicBool::new(false)));
    let boxes_with = |keeper: Arc<Locked>| Boxes::new(Options { nearest: Some(setup.macbook.clone() as Arc<dyn Transport>), keeper, dial: setup.relay.dial(), name: "MacBook".into(), app: "0.8.0".into(), kept: None, timing: Setup::timing() });
    let first = boxes_with(keeper.clone());
    first.read_list().unwrap();
    first.settle();
    let kept = keeper.0.read();
    assert_eq!(setup.pair_asks().len(), 1);

    // The next start, the keychain is locked: nothing's paired, and the key kept isn't written over.
    keeper.1.store(true, std::sync::atomic::Ordering::SeqCst);
    let locked = boxes_with(keeper.clone());
    locked.read_list().unwrap();
    locked.settle();
    assert_eq!(setup.pair_asks().len(), 1, "no new key was paired");
    assert_eq!(keeper.0.read(), kept, "the key kept is as it was");
    assert!(matches!(locked.pairing(), Pairing::Refused(_)));
    assert!(locked.client(&setup.mini.1.key_text()).is_none());
}

#[test]
fn a_computer_dropped_later_is_let_go_and_its_session_ended() {
    let setup = Setup::new();
    let boxes = setup.boxes();
    boxes.read_list().unwrap();
    boxes.settle();
    let devbox = named(&boxes, "devbox");
    let held = boxes.client(&devbox).unwrap();
    held.get::<Value>("whoami").unwrap();
    let before = boxes.client_made(&devbox);
    assert!(before.is_some());

    // The list drops it.
    let mut list = setup.list();
    list["computers"].as_array_mut().unwrap().remove(2);
    *setup.macbook.computers.lock().unwrap() = list;
    boxes.read_list().unwrap();
    assert!(boxes.client(&devbox).is_none() && boxes.client_made(&devbox).is_none());
    assert!(!reach(&boxes).iter().any(|(name, _)| name == "devbox"));
    // Its session was ended and a held view must not dial the removed computer again.
    let hellos = setup.devbox.1.hellos().len();
    assert!(held.get::<Value>("whoami").is_err());
    assert_eq!(setup.devbox.1.hellos().len(), hellos, "the removed computer was not dialed");
    // Adding it back starts a new membership; a removed view cannot regain its route.
    *setup.macbook.computers.lock().unwrap() = setup.list();
    boxes.read_list().unwrap();
    boxes.settle();
    let added = boxes.client(&devbox).unwrap();
    assert_ne!(boxes.client_made(&devbox), before);
    assert!(!held.same_connection(&added));
    assert!(held.get::<Value>("whoami").is_err());
    assert_eq!(added.get::<Value>("whoami").unwrap()["name"], "devbox");
}

#[test]
fn a_computer_that_keeps_turning_the_app_away_doesnt_make_it_ask_to_pair_over_and_over() {
    let setup = Setup::new();
    let boxes = setup.boxes();
    boxes.read_list().unwrap();
    boxes.settle();
    // devbox stops taking the device (its switch is off), while the nearest box still says "paired".
    setup.devbox.1.remove(&keys::decode_exact(setup.pair_asks()[0]["key"].as_str().unwrap()).unwrap());
    setup.pairs(|_| (200, json!({ "paired": true, "pairing": "pair_1" })));
    let _ = whoami(&boxes, "devbox");
    for _ in 0..5 {
        boxes.settle();
    }
    assert_eq!(reach(&boxes)[2], ("devbox".to_owned(), Reach::NotPaired));
    assert_eq!(setup.pair_asks().len(), 2, "asked once more, to learn whether it was removed, then no more");
}

#[test]
fn paired_again_every_computer_gets_a_new_client() {
    let setup = Setup::new();
    let boxes = setup.boxes();
    boxes.read_list().unwrap();
    boxes.settle();
    let mini = named(&boxes, "Mac mini");
    let before = boxes.client_made(&mini);
    assert_eq!(boxes.pair_again(), Pairing::Paired);
    assert_ne!(boxes.client_made(&mini), before, "what held the old key's client sees it's been replaced");
    boxes.settle();
    assert_eq!(whoami(&boxes, "Mac mini").unwrap()["name"], "Mac mini");
}

#[cfg(unix)]
#[test]
fn what_it_keeps_is_yours_alone_even_where_a_wider_file_was_there_already() {
    use std::os::unix::fs::PermissionsExt;
    let made = tempfile::tempdir().unwrap();
    let folder = made.path().join("desktop");
    let path = folder.join("identity");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(&path, "something longer that was there before").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    kuvo_box::boxes::write_private(&path, b"kept").unwrap();
    let mode = |path: &std::path::Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!((mode(&path), mode(&folder)), (0o600, 0o700));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "kept");
}

#[test]
fn the_list_taken_again_while_a_message_goes_keeps_the_computers_client_and_session() {
    // The list's follow brings it every few seconds, each computer's other facts changed (whether
    // it's connected, its version, what's at work): a send on its way there is never cut off.
    let setup = Setup::new();
    let boxes = setup.boxes();
    boxes.read_list().unwrap();
    boxes.settle();
    let devbox = named(&boxes, "devbox");
    let held = boxes.client(&devbox).unwrap();
    held.get::<Value>("whoami").unwrap();
    let (before, hellos) = (boxes.client_made(&devbox), setup.devbox.1.hellos().len());
    let mut list = setup.list();
    list["computers"][2]["reach"] = json!("connecting");
    list["computers"][2]["version"] = json!("0.8.9");
    list["computers"][2]["working"] = json!(2);
    *setup.macbook.computers.lock().unwrap() = list;
    boxes.read_list().unwrap();
    held.get::<Value>("whoami").unwrap();
    assert_eq!(boxes.client_made(&devbox), before, "the same client");
    assert_eq!(setup.devbox.1.hellos().len(), hellos, "on the same session");
}

#[test]
fn bot_and_direct_views_share_one_event_line_even_before_the_peer_is_listed() {
    let setup = Setup::new();
    let boxes = setup.boxes();
    let key = setup.mini.1.key_text();
    let bot = boxes.nearest().unwrap().peer_for_owner(&key, "Mac mini");
    let line = bot.line();
    boxes.read_list().unwrap();
    boxes.settle();
    let direct = boxes.client(&key).unwrap();
    assert_eq!(bot.get::<Value>("whoami").unwrap()["name"], "Mac mini");
    assert!(Arc::ptr_eq(&line, &direct.line()), "both watches must use the same event line");
    assert!(Arc::ptr_eq(&line, &direct.peer_for_owner(&key, "Mac mini").line()));
}

#[test]
fn a_view_keeps_its_transport_when_a_list_temporarily_has_no_peer_address() {
    let setup = Setup::new();
    let boxes = setup.boxes();
    boxes.read_list().unwrap();
    boxes.settle();
    let key = named(&boxes, "Mac mini");
    let direct = boxes.client(&key).unwrap();
    let made = boxes.client_made(&key);
    let line = direct.line();
    assert_eq!(direct.get::<Value>("whoami").unwrap()["name"], "Mac mini");
    let mut list = setup.list();
    list["computers"][1].as_object_mut().unwrap().remove("address");
    *setup.macbook.computers.lock().unwrap() = list;
    boxes.read_list().unwrap();
    assert!(direct.get::<Value>("whoami").is_err(), "the old route must not be used");
    assert_eq!(boxes.client_made(&key), made, "the workspace must not be discarded");
    *setup.macbook.computers.lock().unwrap() = setup.list();
    boxes.read_list().unwrap();
    boxes.settle();
    assert_eq!(direct.get::<Value>("whoami").unwrap()["name"], "Mac mini");
    assert_eq!(boxes.client_made(&key), made);
    assert!(Arc::ptr_eq(&line, &boxes.client(&key).unwrap().line()));
}

#[test]
fn removing_a_computer_ends_an_outstanding_read_without_redialing_it() {
    let setup = Setup::new();
    let boxes = setup.boxes();
    boxes.read_list().unwrap();
    boxes.settle();
    let key = named(&boxes, "devbox");
    let view = boxes.client(&key).unwrap();
    let (started, on_started) = channel();
    let (release, on_release) = channel();
    *setup.devbox.0.blocked_read.lock().unwrap() = Some((started, on_release));
    let reading = std::thread::spawn(move || view.get::<Value>("blocked-read"));
    on_started.recv_timeout(Duration::from_secs(5)).expect("the view asked the peer");
    let hellos = setup.devbox.1.hellos().len();
    let mut list = setup.list();
    list["computers"].as_array_mut().unwrap().remove(2);
    *setup.macbook.computers.lock().unwrap() = list;
    boxes.read_list().unwrap();
    release.send(()).unwrap();
    assert!(reading.join().unwrap().is_err(), "the old route must not retry after removal");
    assert_eq!(setup.devbox.1.hellos().len(), hellos);
}

#[test]
fn an_owner_view_can_still_read_setup_facts_when_its_peer_is_unlinked_and_no_box_is_local() {
    let setup = Setup::new();
    let keeper = Arc::new(MemoryKeeper::default());
    let identity = keys::identity(&*keeper).unwrap();
    setup.mini.1.pair(identity.public());
    setup.devbox.1.pair(identity.public());
    let boxes = Boxes::new(Options {
        nearest: None, keeper, dial: setup.relay.dial(), name: "Client".into(),
        app: "test".into(), kept: None, timing: Setup::timing(),
    });
    let mut list = setup.list();
    list["computers"].as_array_mut().unwrap().remove(0);
    let computers: kuvo_box::areas::Computers = serde_json::from_value(list).unwrap();
    boxes.take(&computers.computers, false);
    boxes.settle();
    let origin = boxes.client(&setup.mini.1.key_text()).unwrap();
    let owner = origin.peer_for_owner(&setup.devbox.1.key_text(), "devbox");
    let mut without_route = computers.computers;
    without_route[1].address = None;
    boxes.take(&without_route, false);
    assert!(owner.get::<Value>("whoami").is_err());
    let reader = owner.transport().setup_client().expect("a setup reader");
    assert_eq!(reader.get::<Value>("whoami").unwrap()["name"], "Mac mini");
}
