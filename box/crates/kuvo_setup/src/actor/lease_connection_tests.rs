//! The main renews its lease on its open connection, and asks the relay with a signed request
//! whenever that isn't certain: never holding it longer than the relay does.
use super::{marketplace_replication_tests::pair, *};
use crate::storage::Files;
use futures_util::{SinkExt, StreamExt};
use kuvo_peers::relay::Relay;
use std::sync::{Arc, Mutex};
use tokio::{io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader}, net::{TcpListener, TcpStream}};
use tokio_tungstenite::tungstenite::Message as Ws;

/// What the relay does with a renewal on the connection.
#[derive(Clone, Copy, PartialEq)]
enum Answers { Renews, Refuses, Nothing, RenewsLate, RenewsAfterSleep(i64) }

struct Said {
    /// By signed request, and on the connection (the pass, and the time it named).
    requests: Vec<Value>,
    renewals: Vec<([u8; 16], u64)>,
    connections: usize,
    documents: Vec<usize>,
    /// None: an earlier relay, which gives no passes and closes on a renewal.
    pass: Option<[u8; 16]>,
    answers: Answers,
    expires: u64,
    clock: Files,
    drop: Arc<tokio::sync::Notify>,
    /// Answers kept back, and the word to send them.
    late: Vec<Vec<u8>>,
    /// Signed requests get no answer.
    unreachable: bool,
    deliver: Arc<tokio::sync::Notify>,
}

type Shared = Arc<Mutex<Said>>;

async fn request(stream: TcpStream, said: Shared) {
    let mut stream = BufReader::new(stream);
    let mut length = 0;
    loop {
        let mut line = String::new();
        assert_ne!(stream.read_line(&mut line).await.unwrap(), 0);
        if line == "\r\n" { break; }
        if let Some(n) = line.to_lowercase().strip_prefix("content-length:") { length = n.trim().parse().unwrap(); }
    }
    let mut body = vec![0; length];
    stream.read_exact(&mut body).await.unwrap();
    let body: Value = serde_json::from_slice(&body).unwrap();
    if said.lock().unwrap().unreachable { return; }
    let asked: Value = serde_json::from_slice(&kuvo_wire::keys::decode(body["data"].as_str().unwrap()).unwrap()).unwrap();
    let reply = {
        let mut said = said.lock().unwrap();
        said.expires += 1;
        let term = asked["term"].as_u64().unwrap_or(0).max(1);
        let mut reply = json!({"lease":{"holder":asked["computer"],"sign":asked["sign"],"term":term,"expires":said.expires,"high":asked["high"].as_u64().unwrap_or(0)},
            "remaining":60000,"startsIn":0,"takeoverIn":60000,"relayHost":false});
        if let Some(floor) = asked["termFloor"].as_u64() {
            reply["lease"]["term"] = json!(floor);
            reply["raised"] = json!(true);
        }
        if asked["action"] == "renew" && asked["connection"].is_string() && let Some(pass) = &mut said.pass {
            pass[0] += 1;
            reply["pass"] = json!(encode(pass));
        }
        said.requests.push(asked);
        reply.to_string()
    };
    stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}", reply.len()).as_bytes()).await.unwrap();
}

async fn connection(stream: TcpStream, said: Shared) {
    let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
    let Some(Ok(Ws::Binary(hello))) = socket.next().await else { panic!("no hello") };
    let address = kuvo_wire::keys::address_of(&hello[1..].try_into().unwrap());
    let (drop, deliver) = { let mut said = said.lock().unwrap(); said.connections += 1; (said.drop.clone(), said.deliver.clone()) };
    socket.send(Ws::Binary([&[1][..], &address].concat().into())).await.unwrap();
    loop {
        let bytes = tokio::select! {
            () = drop.notified() => return,
            () = deliver.notified() => {
                let late = std::mem::take(&mut said.lock().unwrap().late);
                for answer in late { socket.send(Ws::Binary(answer.into())).await.unwrap(); }
                continue;
            }
            next = socket.next() => match next { Some(Ok(Ws::Binary(bytes))) => bytes, Some(Ok(_)) => continue, _ => return },
        };
        if bytes[0] != 8 {
            if bytes.len() > 400 { said.lock().unwrap().documents.push(bytes.len()); }
            continue;
        }
        let at = &bytes[17..];
        let answer = {
            let mut said = said.lock().unwrap();
            if said.pass.is_none() { return; }
            said.renewals.push((bytes[1..17].try_into().unwrap(), u64::from_be_bytes(at.try_into().unwrap())));
            if let Answers::RenewsAfterSleep(offset) = said.answers {
                said.clock.write("run/test-setup-clock.json", &json!({"offset":offset})).unwrap();
            }
            match said.answers {
                Answers::Nothing => None,
                Answers::Refuses => Some([&[8][..], at].concat()),
                Answers::RenewsLate => {
                    said.expires += 1;
                    let answer = [&[8][..], at, &said.expires.to_be_bytes(), &60_000u32.to_be_bytes()].concat();
                    said.late.push(answer);
                    None
                }
                Answers::Renews | Answers::RenewsAfterSleep(_) => {
                    said.expires += 1;
                    Some([&[8][..], at, &said.expires.to_be_bytes(), &60_000u32.to_be_bytes()].concat())
                }
            }
        };
        if let Some(answer) = answer {
            // One to something said earlier comes first: it's not the answer.
            socket.send(Ws::Binary([&[8][..], &1u64.to_be_bytes(), &[0xff; 12]].concat().into())).await.unwrap();
            socket.send(Ws::Binary(answer.into())).await.unwrap();
        }
    }
}

async fn relay(said: Shared) -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            let mut first = [0];
            stream.peek(&mut first).await.unwrap();
            if first == *b"G" { tokio::spawn(connection(stream, said.clone())); } else { tokio::spawn(request(stream, said.clone())); }
        }
    });
    (url, task)
}

struct Main {
    owner: Owner,
    relay: Relay,
    said: Shared,
    task: tokio::task::JoinHandle<()>,
    activity: tokio::task::JoinHandle<()>,
    _root: tempfile::TempDir,
}

impl Drop for Main {
    fn drop(&mut self) { self.task.abort(); self.activity.abort(); }
}

impl Main {
    async fn start(pass: Option<[u8; 16]>) -> Self {
        let root = tempfile::tempdir().unwrap();
        let (mut main, _) = pair(root.path()).await;
        let said = Arc::new(Mutex::new(Said { requests: vec![], renewals: vec![], connections: 0, documents: vec![], pass, answers: Answers::Renews,
            expires: 1_000_000, clock: main.files.clone(), drop: Arc::default(), late: vec![], unreachable: false, deliver: Arc::default() }));
        let (url, task) = relay(said.clone()).await;
        main.link.relay = Some(url);
        main.lease = lease::Client::new(&main.files, &main.link, true).unwrap();
        let relay = Relay::start_resident(main.relay_config().unwrap().unwrap(), None);
        let (owner, activity) = main.owner(Some(relay.handle())).unwrap();
        let mut main = Self { owner, relay, said, task, activity, _root: root };
        main.connected().await;
        main
    }

    async fn connected(&mut self) {
        tokio::time::timeout(Duration::from_secs(20), async {
            while !matches!(self.relay.events.recv().await.unwrap(), kuvo_peers::relay::Event::Connected(_)) {}
        }).await.expect("it connects");
    }

    /// One renewal: how many signed requests and how many renewals on the connection it took.
    async fn renew(&mut self) -> (usize, usize) {
        let before = { let said = self.said.lock().unwrap(); (said.requests.len(), said.renewals.len()) };
        self.owner.tick().await.unwrap();
        let said = self.said.lock().unwrap();
        (said.requests.len() - before.0, said.renewals.len() - before.1)
    }

    fn at(&self, offset: i64) { self.owner.files.write("run/test-setup-clock.json", &json!({"offset":offset})).unwrap(); }
    /// Asleep for so long, its wall clock set back by as much when it wakes: the worst a sleep can be.
    fn slept(&self, slept: i64) { self.owner.files.write("run/test-setup-clock.json", &json!({"offset":0,"slept":slept})).unwrap(); }
    fn answers(&self, answers: Answers) { self.said.lock().unwrap().answers = answers; }
    fn holds(&self) -> bool { self.owner.lease.holds(&self.owner.link) }
    fn next(&self) -> Duration { self.owner.next.unwrap().duration_since(Instant::now()) }
}

#[tokio::test]
async fn raising_the_term_needs_no_second_signed_renewal() {
    let mut main = Main::start(Some([0; 16])).await;
    assert_eq!(main.renew().await, (2, 0));
    let owner = &mut main.owner;
    let own = owner.identity.as_ref().unwrap();
    owner.lease.renew_past(&owner.files, &owner.link, own, 4).await.unwrap();
    main.at(40_000);
    assert_eq!(main.renew().await, (0, 1));
    let said = main.said.lock().unwrap();
    assert_eq!(said.requests[2]["termFloor"], 5);
    assert_eq!(said.renewals[0].0[0], 2, "use the pass for the raised term");
}

#[tokio::test]
async fn competing_inventories_need_only_one_certificate() {
    let mut main = Main::start(Some([0; 16])).await;
    let owner = &mut main.owner;
    let ours = owner.link.setup().unwrap();
    let peer = owner.roster().unwrap().boxes.into_iter().find(|b| b.key != ours.position.primary).unwrap();
    let have = [document::DigestEntry(peer.sign.unwrap(), Kind::Leadership, ours.position.epoch, encode(&[7; 8]))];
    assert!(owner.can_write().is_err());
    // Both computers asked for an inventory as they connected.
    owner.receive_digest(&peer.key, &have, false).await.unwrap();
    owner.receive_digest(&peer.key, &have, true).await.unwrap();
    // The second renewal uses the same socket, after all the mail above.
    let own = owner.identity.as_ref().unwrap();
    owner.lease.request(&owner.files, &owner.link, own, Action::Read, 0, None).await.unwrap();
    for _ in 0..2 {
        owner.lease.request(&owner.files, &owner.link, own, Action::Renew, 1, None).await.unwrap();
    }
    let said = main.said.lock().unwrap();
    assert_eq!(said.renewals.len(), 1);
    assert_eq!(said.documents.len(), 1, "frames over 400 bytes: {:?}", said.documents);
    assert!(said.documents[0] < 800);
}

#[tokio::test]
async fn a_turn_offered_and_then_asked_for_is_retried_only_after_the_inventory_interval() {
    let mut main = Main::start(Some([0; 16])).await;
    let owner = &mut main.owner;
    let setup = owner.link.setup().unwrap();
    let other = owner.roster().unwrap().boxes.into_iter().find(|b| b.key != setup.position.primary).unwrap();
    let peer = owner.host(&other.key).unwrap();
    assert!(owner.send_tip(&peer, Tip::Offered).await.unwrap());
    assert!(!owner.send_tip(&peer, Tip::Offered).await.unwrap());
    // It couldn't accept the offer until it read the lease itself.
    assert!(owner.send_tip(&peer, Tip::Requested).await.unwrap());
    assert!(!owner.send_tip(&peer, Tip::Offered).await.unwrap());
    assert!(!owner.send_tip(&peer, Tip::Requested).await.unwrap());
    // A write to the relay is no assurance it was received.
    owner.tips_told.get_mut(&peer.key).unwrap().sent -= INVENTORY_INTERVAL;
    assert!(owner.send_tip(&peer, Tip::Requested).await.unwrap());
}

#[tokio::test]
async fn the_first_lease_does_not_repeat_the_documents_just_sent_to_a_starting_member() {
    let mut main = Main::start(Some([0; 16])).await;
    assert_eq!(main.renew().await, (2, 0));
    // A renewal on the same socket tells us that all previous writes arrived.
    main.at(40_000);
    assert_eq!(main.renew().await, (0, 1));
    let first = main.said.lock().unwrap().documents.clone();
    assert!(first.len() >= 2, "the initial documents: {first:?}");
    main.at(80_000);
    assert_eq!(main.renew().await, (0, 1));
    assert_eq!(main.said.lock().unwrap().documents, first);

    // A successful write isn't confirmation. A member reporting that it
    // has only the leadership document must get its missing copies now.
    let key = *main.owner.member_documents.keys().next().unwrap();
    let mut have = crate::document::header(&main.owner.link, &main.owner.exports);
    have.retain(|entry| entry.1 == kuvo_wire::documents::Kind::Leadership);
    main.owner.receive_digest(&kuvo_wire::keys::encode(&key), &have, true).await.unwrap();
    main.at(120_000);
    assert_eq!(main.renew().await, (0, 1));
    assert!(main.said.lock().unwrap().documents.len() > first.len());
}

#[tokio::test]
async fn the_main_renews_on_its_connection_and_signs_a_request_when_what_it_says_changes() {
    let mut main = Main::start(Some([0; 16])).await;
    // Read, then renewed with a signature, which brings the first pass.
    assert_eq!(main.renew().await, (2, 0));
    for n in 1..=5 {
        main.at(n * 40_000);
        assert_eq!(main.renew().await, (0, 1), "round {n}");
        assert!(main.holds());
        assert!((Duration::from_secs(38)..=Duration::from_secs(40)).contains(&main.next()), "{:?}", main.next());
    }
    {
        let said = main.said.lock().unwrap();
        assert!(said.renewals.iter().all(|(pass, _)| pass[0] == 1), "the pass it was given");
        assert!(said.renewals.windows(2).all(|two| two[0].1 < two[1].1));
        assert_eq!(main.owner.lease.seen.as_ref().unwrap().expires, said.expires);
    }
    // It holds it for a minute from when it said so, and no longer.
    main.at(5 * 40_000 + 59_000);
    assert!(main.holds());
    main.at(5 * 40_000 + 60_000);
    assert!(!main.holds());

    // Another computer in the setup is something the relay has to be told, signed.
    assert_eq!(main.renew().await, (0, 1));
    let roster = SharedKind::MembershipAndAccess;
    let mut third = main.owner.link.shared[&roster].value["boxes"][1].clone();
    third["key"] = json!(encode(&[3; 32]));
    third["sign"] = json!(encode(&[4; 32]));
    third["address"] = json!(encode(&[5; 16]));
    third["name"] = json!("Third");
    main.owner.link.shared.get_mut(&roster).unwrap().value["boxes"].as_array_mut().unwrap().push(third);
    {
        let _lock = main.owner.files.lock_link().unwrap();
        kuvo_store::link::write(&main.owner.files.path(kuvo_store::link::PATH), &main.owner.link).unwrap();
    }
    assert_eq!(main.renew().await, (1, 0));
    assert_eq!(main.said.lock().unwrap().requests.last().unwrap()["roster"].as_object().unwrap().len(), 3);
    assert_eq!(main.renew().await, (0, 1));
}

#[tokio::test]
async fn a_renewal_that_isnt_answered_is_asked_for_in_the_same_moment() {
    let mut main = Main::start(Some([0; 16])).await;
    main.renew().await;
    assert_eq!(main.renew().await, (0, 1));
    for answers in [Answers::Refuses, Answers::Nothing] {
        main.answers(answers);
        assert_eq!(main.renew().await, (1, 1));
        assert!(main.holds());
        main.answers(Answers::Renews);
        assert_eq!(main.renew().await, (0, 1), "with the pass it just got");
    }
    let passes: Vec<_> = main.said.lock().unwrap().renewals.iter().map(|(pass, _)| pass[0]).collect();
    assert_eq!(passes, [1, 1, 2, 2, 3]);

    // Cut off: on its next connection it asks first, as the relay may be another version now.
    main.said.lock().unwrap().drop.notify_one();
    main.connected().await;
    assert_eq!(main.said.lock().unwrap().connections, 2);
    assert_eq!(main.renew().await, (1, 0));
    assert_eq!(main.renew().await, (0, 1));
    assert!(main.holds());
}

#[tokio::test]
async fn an_answer_heard_after_a_sleep_gives_no_time_it_slept_through() {
    let mut main = Main::start(Some([0; 16])).await;
    main.renew().await;
    main.answers(Answers::RenewsAfterSleep(61_000));
    assert_eq!(main.renew().await, (0, 1));
    assert!(!main.holds(), "it slept longer than the lease");
    // Nor does a clock set back make it longer.
    main.answers(Answers::Renews);
    assert_eq!(main.renew().await, (0, 1));
    assert!(main.holds());
    main.at(0);
    assert!(!main.holds());
}

#[tokio::test]
async fn an_earlier_relay_hears_nothing_new_on_the_connection() {
    let mut main = Main::start(None).await;
    assert_eq!(main.renew().await, (2, 0));
    for _ in 0..3 { assert_eq!(main.renew().await, (1, 0)); }
    assert_eq!(main.said.lock().unwrap().connections, 1);
    assert!(main.holds());
}

#[tokio::test]
async fn a_late_answer_brings_no_lease_back() {
    let mut main = Main::start(Some([0; 16])).await;
    main.renew().await;
    // Not answered in time, and nor is the request after it: the relay is out of reach.
    main.answers(Answers::RenewsLate);
    main.said.lock().unwrap().unreachable = true;
    let asked = main.said.lock().unwrap().renewals.len();
    assert!(main.owner.tick().await.is_err());
    assert_eq!(main.said.lock().unwrap().renewals.len(), asked + 1);
    main.at(60_000);
    assert!(!main.holds());
    let ends = main.owner.lease.seen.as_ref().unwrap().expires;
    // The answer to what it said a minute ago comes now, after it gave up.
    main.said.lock().unwrap().deliver.notify_one();
    let heard = main.relay.sender.trust_applied(Default::default(), vec![]);
    heard.await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(main.said.lock().unwrap().late.is_empty());
    assert!(!main.holds());
    assert_eq!(main.owner.lease.seen.as_ref().unwrap().expires, ends);
    assert!(main.owner.can_write().is_err());
}

#[tokio::test]
async fn asleep_for_three_minutes_the_main_does_nothing_until_the_relay_confirms_it() {
    let mut main = Main::start(Some([0; 16])).await;
    main.renew().await;
    assert!(main.owner.can_write().is_ok());
    let files = main.owner.files.clone();
    let file = || files.link::<Value>().unwrap().unwrap();
    let change = |main: &Main, name: &str| {
        let mut next = main.owner.link.clone();
        next.put(main.owner.own().unwrap(), SharedKind::SetupNames, json!({"note": name}), None, None).unwrap();
        next
    };
    // A change it began just before it slept: signed, not saved yet.
    let begun = change(&main, "before");
    let before = file();
    main.slept(180_000);
    assert!(!main.holds() && main.owner.can_write().is_err());
    assert!(matches!(main.owner.commit(begun.clone()).await, Err(Error::Fenced)));
    assert_eq!(file(), before);

    // Awake: confirmed by the relay, it goes on, and the same change can be made.
    main.owner.tick().await.unwrap();
    assert!(main.holds());
    // (Not under another computer's lease, however new.)
    let own = main.owner.lease.seen.clone().unwrap();
    main.owner.lease.seen.as_mut().unwrap().holder = encode(&[9; 32]);
    assert!(matches!(main.owner.commit(begun.clone()).await, Err(Error::Fenced)));
    assert_eq!(file(), before);
    main.owner.lease.seen = Some(own);
    main.owner.commit(begun).await.unwrap();
    assert_ne!(file(), before);
}
