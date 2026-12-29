//! The Rust socket and session owner over loopback WebSockets. The stand-in emits the relay's
//! responses so disconnection, grants, and malformed frames can be tested deterministically.

use std::{collections::{HashMap, VecDeque}, time::Duration};

use futures_util::{SinkExt, StreamExt};
use kuvo_peers::{
    relay::{Error, Event, Relay, RelayEvent},
    session::{self, ComputerKind, Message},
};
use kuvo_wire::{
    frames::{self, Kind},
    keys::{self, Host},
    mail::Envelope,
    noise,
};
use serde_json::json;
use tokio::net::TcpListener;
use tokio_tungstenite::{accept_async, tungstenite::Message as Ws};

#[path = "support/relay.rs"]
mod support;
use support::*;

/// How long a whole test, or anything it waits for, may take: far more than a busy computer needs.
const WHOLE_TEST: Duration = Duration::from_secs(120);

#[tokio::test]
async fn held_send_survives_temporary_ownership_conflict() {
    use kuvo_peers::{
        devices::Devices,
        directory::{ComputerKey, Member, Roster},
        ownership::{Action, Custody, CustodyFuture, CustodyStatus, Handle, Reply, Request, SetupState, Submitter},
        setup_lists::ResidentPeers,
    };
    use kuvo_wire::keys::encode;
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct Held(Mutex<Option<(ComputerKey, Request)>>, std::sync::atomic::AtomicUsize);
    impl Custody for Held {
        fn hold<'a>(&'a self, _: ComputerKey, _: &'a Request, _: bool) -> CustodyFuture<'a, (CustodyStatus, kuvo_peers::ownership::HoldWake)> {
            Box::pin(async { (CustodyStatus::Refused, kuvo_peers::ownership::HoldWake::Unavailable) })
        }
        fn take(&self) -> CustodyFuture<'_, Result<Option<(ComputerKey, Request)>, kuvo_peers::ownership::Error>> {
            self.1.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Box::pin(async { Ok(self.0.lock().unwrap().clone()) })
        }
        fn ack<'a>(&'a self, peer: ComputerKey, operation: &'a str) -> CustodyFuture<'a, ()> {
            Box::pin(async move {
                let mut held = self.0.lock().unwrap();
                if held.as_ref().is_some_and(|(key, request)| *key == peer && request.operation == operation) {
                    *held = None;
                }
            })
        }
    }
    let home = tempfile::tempdir().unwrap();
    let here = public(RUST_KEY);
    let peer = public(PEER_KEY);
    let (relay, mut wire, _) = TestRelay::welcome(|_| {}).await;
    let resident = ResidentPeers::start(home.path(), Roster {
        here: Some(here), main: Some(here), name: "Owner".into(),
        members: vec![Member { id: None, key: peer, address: Some(PEER_ADDRESS), name: "Peer".into(), kind: ComputerKind::Machine }],
    }, Some(relay), None, Arc::new(|| 12)).await.unwrap();
    let devices = Devices::load(home.path(), "Owner".into(), ComputerKind::Machine).await.unwrap().devices;
    let setup = format!("set_{}", encode(&[1; 16]));
    let request = Request { setup: setup.clone(), session: "ses_rented".into(),
        operation: encode(&[2; 32]), submitter: Submitter::Computer,
        action: Action::Submit { draft: json!({"id":"msg_held"}) } };
    let custody = Arc::new(Held(Mutex::new(Some((peer, request.clone()))), Default::default()));
    let handle = Handle::new(resident.reader(), resident.relay_handle(), devices, move || SetupState {
        id: Some(setup.clone()), replacements: Default::default(), grants_current: true, grants_disabled: false,
    }).with_custody(Some(custody.clone()), true, |_, _| true);
    let mut incoming = handle.incoming().unwrap();
    let first = tokio::time::timeout(Duration::from_secs(8), incoming.recv()).await.unwrap().unwrap();
    assert_eq!(first.request(), &request);
    handle.reply(&first, Reply { status: 409, body: json!({}) }).await.unwrap();
    assert!(custody.0.lock().unwrap().is_some());
    let again = tokio::time::timeout(Duration::from_secs(8), incoming.recv()).await.unwrap().unwrap();
    assert_eq!(again.request(), &request);
    handle.reply(&again, Reply { status: 200, body: json!({}) }).await.unwrap();
    assert!(custody.0.lock().unwrap().is_none());

    // Nothing is held, and the other computer tells of what it leaves there: it's asked for as it's
    // told, and hardly otherwise. (One on an earlier release never tells: asked as often as ever.)
    let says = |mail: serde_json::Value| {
        let sealed = Envelope(mail.as_object().unwrap().clone()).seal(&PEER_KEY, &here).unwrap();
        frames::relay_send(&PEER_ADDRESS, &sealed)
    };
    let asked = || custody.1.swap(0, std::sync::atomic::Ordering::SeqCst);
    let mut waiting = Box::pin(incoming.recv());
    async fn minutes<T>(waiting: &mut (impl Future<Output = T> + Unpin), wire: &mut TestRelay) {
        for _ in 0..24 {
            // (The relay is there, so the connection stands.)
            wire.send(vec![0]).await;
            pass(5).await;
            assert!(tokio::time::timeout(Duration::from_millis(20), &mut *waiting).await.is_err());
        }
    }
    minutes(&mut waiting, &mut wire).await;
    assert!(asked() >= 20, "an earlier release");
    wire.send(says(json!({"at": 12, "agents": {"at": 12, "list": [], "features": ["line.custody-told"]}}))).await;
    let mut reader = resident.reader();
    tokio::time::timeout(Duration::from_secs(5), async {
        while !reader.view().advertises(&peer, "line.custody-told") { reader.changed().await.unwrap(); }
    }).await.expect("what the other computer tells is heard");
    minutes(&mut waiting, &mut wire).await;
    let few = asked();
    assert!((1..=4).contains(&few), "{few}");
    *custody.0.lock().unwrap() = Some((peer, request.clone()));
    wire.send(says(json!({"at": 12, "custodyHeld": true}))).await;
    let told = tokio::time::timeout(Duration::from_secs(2), waiting).await.expect("asked for at once").unwrap();
    assert_eq!(told.request(), &request);

    // A permanent refusal is the owner's decision. It is recovered by id,
    // without echoing the draft, and only for the matching intent.
    handle.reply(&told, Reply { status: 403, body: json!({
        "message":"access ended", "restore":{"text":"private draft"},
    }) }).await.unwrap();
    assert!(custody.0.lock().unwrap().is_none());
    let nonce = encode(&[4; 16]);
    for (digest, token) in [
        (encode(&[0; 32]), encode(&[3; 16])),
        (encode(&kuvo_wire::json::digest(&json!(request))), nonce.clone()),
    ] {
        wire.send(says(json!({"at":12, "workQueue":{"custodyCheck":{
            "setup":request.setup, "operation":request.operation, "digest":digest, "nonce":token,
        }}}))).await;
    }
    let reply = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            tokio::select! {
                _ = incoming.recv() => panic!("a question was mistaken for a submission"),
                mail = wire.mailed("workQueue") => if let Some(reply) = mail.get("ownerReply") {
                    return reply.clone();
                },
            }
        }
    }).await.expect("the owner returned the refusal");
    assert_eq!(reply, json!({"to":encode(&peer),"setup":request.setup,
        "nonce":nonce, "operation":request.operation,
        "reply":{"status":403, "body":{"message":"access ended"}}}));
}

#[tokio::test]
async fn only_paired_keys_open_and_the_first_transport_message_confirms_the_device() {
    tokio::time::timeout(WHOLE_TEST, async {
        let (mut relay, mut test) = TestRelay::connect().await;
        let mut stranger = noise::Initiator::new([23; 32], public(RUST_KEY), noise::PROLOGUE);
        let bytes = stranger.write_message_1(&serde_json::to_vec(&hello()).unwrap()).unwrap();
        test.receive(PEER_ADDRESS, Kind::Handshake1, 1, &bytes).await;
        assert_eq!(test.frame().await, (Kind::Close, 1, vec![]));

        let mut transport = test.paired(2).await;
        let Some(Event::Session(session::Event::Accepted(id, device))) = relay.events.recv().await else { panic!("paired device") };
        assert_eq!(device.key, public(PEER_KEY));
        assert_eq!(device.grant, "first");
        let plain = frames::encode_message(&json!({"t":"ping"}), &[]);
        test.receive(PEER_ADDRESS, Kind::Transport, 2, &transport.seal(&plain)).await;
        let (kind, number, pong) = test.frame().await;
        assert_eq!((kind, number), (Kind::Transport, 2));
        let pong = transport.open(&pong).unwrap();
        assert_eq!(frames::decode_message(&pong).unwrap().0, json!({"t":"pong"}));
        assert!(matches!(relay.events.recv().await, Some(Event::Session(session::Event::Confirmed(got))) if got == id));

        let request = frames::encode_message(&json!({"t":"req","id":1,"p":"kuvo/info","end":true}), b"payload");
        test.receive(PEER_ADDRESS, Kind::Transport, 2, &transport.seal(&request)).await;
        let Some(Event::Session(session::Event::Message(got, message))) = relay.events.recv().await else { panic!("request") };
        assert_eq!(got, id);
        assert_eq!(message.head["p"], "kuvo/info");
        assert_eq!(message.body, b"payload");

        relay.sender.trust(HashMap::from([(device.key, "replacement".into())]), vec![]).await.unwrap();
        assert_eq!(test.frame().await, (Kind::Close, 2, vec![]));
        assert!(matches!(relay.events.recv().await, Some(Event::Session(session::Event::Ended(got))) if got == id));
    }).await.unwrap();
}

#[tokio::test]
async fn stale_and_tampered_transport_frames_are_closed() {
    tokio::time::timeout(WHOLE_TEST, async {
        let (mut relay, mut test) = TestRelay::connect().await;
        test.receive(PEER_ADDRESS, Kind::Transport, 6, b"old").await;
        assert_eq!(test.frame().await, (Kind::Close, 6, vec![]));

        let mut transport = test.paired(7).await;
        let Some(Event::Session(session::Event::Accepted(id, _))) = relay.events.recv().await else { panic!("paired device") };
        let mut sealed = transport.seal(&frames::encode_message(&json!({ "t":"ping" }), &[]));
        sealed[0] ^= 1;
        test.receive(PEER_ADDRESS, Kind::Transport, 7, &sealed).await;
        assert_eq!(test.frame().await, (Kind::Close, 7, vec![]));
        assert!(matches!(relay.events.recv().await, Some(Event::Session(session::Event::Ended(got))) if got == id));
    }).await.unwrap();
}

#[tokio::test]
async fn only_authenticated_mail_from_the_roster_is_delivered() {
    tokio::time::timeout(WHOLE_TEST, async {
        let (mut relay, mut test) = TestRelay::connect().await;
        let handle = relay.handle();
        let mut observer = handle.subscribe().expect("active relay subscription");
        let value = json!({"at":42,"agents":{"list":[]}});
        let mail = Envelope(value.as_object().unwrap().clone());
        for (key, address) in [([51; 32], [0; 16]), (PEER_KEY, PEER_ADDRESS)] {
            let bytes = mail.seal(&key, &public(RUST_KEY)).unwrap();
            test.send(frames::relay_send(&address, &bytes)).await;
        }
        let Some(Event::Mail {
            from,
            key,
            envelope,
        }) = relay.events.recv().await
        else {
            panic!("known sender's mail")
        };
        assert_eq!((from, key, &envelope), (PEER_ADDRESS, public(PEER_KEY), &mail));
        let observed = observer.recv().await.expect("same authenticated event");
        let RelayEvent::Mail {
            from,
            key,
            envelope,
            ..
        } = observed.as_ref()
        else {
            panic!("observer must receive the authenticated peer's mail first");
        };
        assert_eq!((*from, *key, envelope), (PEER_ADDRESS, public(PEER_KEY), &mail));
        handle
            .sender
            .mail(
                Host {
                    key: public(PEER_KEY),
                    address: PEER_ADDRESS,
                },
                mail.clone(),
            )
            .await
            .unwrap();
        let (kind, number, body) = test.frame().await;
        assert_eq!((kind, number), (Kind::Mail, 0));
        let mut opened = Envelope::open(&body, &PEER_KEY, &public(RUST_KEY)).unwrap();
        assert!(opened.0.remove("n").unwrap().is_u64());
        assert_eq!(opened, mail);
        drop(relay);
        assert!(matches!(
            observer.recv().await,
            Err(tokio::sync::broadcast::error::RecvError::Closed)
        ));
        assert!(handle.subscribe().is_none());
    })
    .await
    .unwrap();
}

// A flood from addresses not on the roster cannot enter the ordinary mail path,
// even if a packet was originally sealed by a roster member. The known sender
// following the flood still delivers normally.
#[tokio::test]
async fn unknown_sender_mail_is_dropped_before_roster_authentication() {
    tokio::time::timeout(WHOLE_TEST, async {
        let (mut relay, mut test) = TestRelay::connect_with(|config| {
            for marker in 80..144 {
                config.peers.push(Host { key: public([marker; 32]), address: [marker; 16] });
            }
        }).await;
        let mail = Envelope(json!({"at":42,"agents":{"list":[]}}).as_object().unwrap().clone());
        let sealed = mail.seal(&PEER_KEY, &public(RUST_KEY)).unwrap();
        for marker in 1..32 {
            test.receive([marker; 16], Kind::Mail, 0, &[marker; 64]).await;
            test.send(frames::relay_send(&[marker; 16], &sealed)).await;
        }
        test.send(frames::relay_send(&PEER_ADDRESS, &sealed)).await;
        let Some(Event::Mail { from, key, envelope }) = relay.events.recv().await else {
            panic!("known sender's mail")
        };
        assert_eq!((from, key, envelope), (PEER_ADDRESS, public(PEER_KEY), mail));
    }).await.unwrap();
}

#[tokio::test]
async fn a_legacy_mac_can_enroll_before_its_address_is_known_and_its_mail_stops_after_unlink() {
    tokio::time::timeout(WHOLE_TEST, async {
        let (mut relay, mut test) = TestRelay::connect_with(|config| {
            config.peers.clear();
            config.legacy_enrollers.push(public(PEER_KEY));
        }).await;
        let mail = Envelope(json!({"at":42,"agents":{"list":[]}}).as_object().unwrap().clone());
        let sealed = mail.seal(&PEER_KEY, &public(RUST_KEY)).unwrap();
        for _ in 0..2 {
            test.send(frames::relay_send(&PEER_ADDRESS, &sealed)).await;
            let Some(Event::Mail { from, key, envelope }) = relay.events.recv().await else {
                panic!("legacy enroller's mail")
            };
            assert_eq!((from, key, envelope), (PEER_ADDRESS, public(PEER_KEY), mail.clone()));
        }

        // Replacing the direct enrollment with the accepted roster removes the old key.
        let next_key = [53; 32];
        let next_address = [53; 16];
        relay.sender.trust_legacy(HashMap::new(), vec![Host {
            key: public(next_key),
            address: next_address,
        }], vec![]).await.unwrap();
        test.send(frames::relay_send(&PEER_ADDRESS, &sealed)).await;
        test.send(frames::relay_send(&next_address, &mail.seal(&next_key, &public(RUST_KEY)).unwrap())).await;
        let Some(Event::Mail { from, key, envelope }) = relay.events.recv().await else {
            panic!("new roster's mail")
        };
        assert_eq!((from, key, envelope), (next_address, public(next_key), mail));
    }).await.unwrap();
}

#[tokio::test]
async fn relay_replacement_retries_an_opening_handshake_and_ends_a_live_session() {
    tokio::time::timeout(WHOLE_TEST, async {
        let (mut relay, mut test) = TestRelay::connect().await;
        let outgoing = relay.sender.start(Host { key: public(PEER_KEY), address: PEER_ADDRESS }, hello()).await.unwrap();
        let (kind, number, initial) = test.frame().await;
        assert_eq!((kind, number), (Kind::Handshake1, outgoing.number));
        test.send([&[7][..], &PEER_ADDRESS, &[0]].concat()).await;
        let (kind, number, restarted) = test.frame().await;
        assert_eq!(kind, Kind::Handshake1);
        assert_ne!(outgoing.number, number);
        assert_ne!(initial, restarted);
        let Some(Event::Session(session::Event::Reopening { before, after })) = relay.events.recv().await else { panic!("opening restarted") };
        assert_eq!(before, outgoing);
        assert_eq!(after.number, number);
        assert!(matches!(relay.events.recv().await, Some(Event::Gone { replaced: true, .. })));

        let mut respond = noise::Responder::new(PEER_KEY, noise::PROLOGUE);
        respond.read_message_1(&restarted).unwrap();
        let (second, _) = respond.write_message_2(&serde_json::to_vec(&config(String::new()).hello).unwrap()).unwrap();
        test.receive(PEER_ADDRESS, Kind::Handshake2, number, &second).await;
        assert!(matches!(relay.events.recv().await, Some(Event::Session(session::Event::Opened(id, _))) if id == after));

        test.send([&[7][..], &PEER_ADDRESS, &[1]].concat()).await;
        assert!(matches!(relay.events.recv().await, Some(Event::Session(session::Event::Ended(id))) if id == after));
        assert!(matches!(relay.events.recv().await, Some(Event::Gone { replaced: false, .. })));
        assert!(relay.sender.send(after, Message { head: json!({"t":"ping"}), body: vec![] }).await.is_err());
    }).await.unwrap();
}

#[tokio::test]
async fn the_relay_disappearing_is_reported_and_the_client_reconnects() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    let mut relay = Relay::start(config(url));
    tokio::time::timeout(Duration::from_secs(8), async {
        let mut test = TestRelay(
            accept_async(listener.accept().await.unwrap().0)
                .await
                .unwrap(),
            VecDeque::new(),
        );
        test.binary().await;
        test.0.close(None).await.unwrap();
        assert!(matches!(
            relay.events.recv().await,
            Some(Event::Disconnected(_))
        ));

        let mut test = TestRelay(
            accept_async(listener.accept().await.unwrap().0)
                .await
                .unwrap(),
            VecDeque::new(),
        );
        assert_eq!(test.binary().await, frames::relay_hello(&RUST_SECRET));
        let address = keys::address_of(&RUST_SECRET);
        test.send([&[1], &address[..]].concat()).await;
        assert!(matches!(relay.events.recv().await, Some(Event::Connected(got)) if got == address));
    })
    .await
    .unwrap();
}

/// Moves the clock without waiting in real time: only the loopback's own reads and writes take any.
async fn pass(seconds: u64) {
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(seconds)).await;
    tokio::time::resume();
}

#[tokio::test]
async fn a_computer_the_relay_pings_only_answers() {
    let (mut relay, mut wire) = TestRelay::connect().await;
    pinged(&mut wire, 20).await;
    assert!(relay.events.try_recv().is_err(), "it stays connected");
}

#[tokio::test]
async fn a_computer_that_hears_nothing_checks_its_connection_and_leaves_a_dead_one() {
    let (mut relay, mut wire) = TestRelay::connect().await;
    // Pings that don't get through on the way: it asks for itself, well within the 100 seconds
    // after which a proxy ends a quiet connection.
    let check = frames::relay_send(&keys::address_of(&RUST_SECRET), &[]);
    for _ in 0..3 {
        pass(46).await;
        let said = tokio::time::timeout(Duration::from_secs(3), wire.binary()).await.expect("it checks");
        assert_eq!(said, check);
        wire.send(said).await;
        // (Heard, before the clock moves on.)
        wire.heard().await;
    }
    // Nothing comes back: over within 90 seconds of the last thing heard.
    pass(46).await;
    assert_eq!(tokio::time::timeout(Duration::from_secs(3), wire.binary()).await.unwrap(), check);
    pass(42).await;
    assert!(relay.events.try_recv().is_err(), "a slow answer has its time");
    pass(3).await;
    let over = tokio::time::timeout(Duration::from_secs(3), relay.events.recv()).await.expect("a dead connection is left");
    assert!(matches!(over, Some(Event::Disconnected(Error::HeartbeatTimeout))), "{over:?}");
}

/// Nobody dials within ten minutes, with the clock moved on in steps a timer can't slip through.
async fn stays_away(listener: &TcpListener) {
    for _ in 0..20 {
        pass(30).await;
        let dialed = tokio::time::timeout(Duration::from_millis(30), listener.accept()).await;
        assert!(dialed.is_err(), "a computer alone reached for the relay");
    }
}

async fn dials(listener: &TcpListener) -> TestRelay {
    tokio::time::timeout(Duration::from_secs(3), TestRelay::accept(listener, RUST_SECRET)).await.expect("it connects")
}

/// The relay pings, `times` 30 seconds apart, and gets only its answers.
async fn pinged(wire: &mut TestRelay, times: u8) {
    for time in 0..times {
        pass(30).await;
        wire.0.send(Ws::Ping(vec![time].into())).await.unwrap();
        let answer = tokio::time::timeout(Duration::from_secs(3), wire.0.next()).await.unwrap();
        assert!(matches!(&answer, Some(Ok(Ws::Pong(told))) if told[..] == [time]), "said by itself: {answer:?}");
    }
}

#[tokio::test]
async fn a_computer_alone_sends_nothing_and_connects_once_there_is_somebody() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut alone = config(format!("ws://{}", listener.local_addr().unwrap()));
    let peers = std::mem::take(&mut alone.peers);
    let grants = std::mem::take(&mut alone.grants);
    let mut relay = Relay::start_resident(alone, None);
    stays_away(&listener).await;
    assert!(relay.events.try_recv().is_err(), "nothing was lost");

    // A code is given out: whoever uses it writes here.
    relay.handle().stay(true, vec![]);
    let mut wire = dials(&listener).await;
    assert!(matches!(relay.events.recv().await, Some(Event::Connected(_))));
    // It joined, and the code is over.
    relay.sender.trust(HashMap::new(), peers).await.unwrap();
    relay.handle().stay(false, vec![]);
    pinged(&mut wire, 10).await;

    // Removed again, and it has heard: a little later the connection goes, and nothing follows.
    relay.handle().stay(true, vec![PEER_ADDRESS]);
    relay.sender.trust(HashMap::new(), vec![]).await.unwrap();
    let mut back = relay.handle().subscribe().unwrap();
    wire.send([&[2][..], &PEER_ADDRESS, b"anything"].concat()).await;
    let heard = tokio::time::timeout(Duration::from_secs(3), back.recv()).await.unwrap().unwrap();
    assert!(matches!(&*heard, RelayEvent::Back(from) if *from == PEER_ADDRESS), "{heard:?}");
    relay.handle().stay(false, vec![]);
    // (Heard, before the clock moves on.)
    wire.heard().await;
    pinged(&mut wire, 3).await;
    assert!(relay.events.try_recv().is_err(), "the last word can still come again");
    pass(35).await;
    let over = tokio::time::timeout(Duration::from_secs(3), relay.events.recv()).await.unwrap();
    assert!(matches!(over, Some(Event::Disconnected(Error::Alone))), "{over:?}");
    drop(wire);
    stays_away(&listener).await;

    // An older paired computer has access: that is somebody.
    relay.sender.trust(grants, vec![]).await.unwrap();
    dials(&listener).await;
}

#[tokio::test]
async fn a_full_relay_event_queue_pauses_input_without_stopping_the_connection() {
    tokio::time::timeout(Duration::from_secs(200), async {
        let (mut relay, mut wire) = TestRelay::connect().await;
        let mut observed = relay.handle().subscribe().unwrap();
        // Leave the durable consumer parked while the relay fills its 128 slots.
        // The next authenticated event must wait for capacity, not end the socket.
        for sequence in 0..129 {
            let value = json!({"pressureSequence": sequence});
            let sealed = Envelope(value.as_object().unwrap().clone())
                .seal(&PEER_KEY, &public(RUST_KEY)).unwrap();
            wire.send(frames::relay_send(&PEER_ADDRESS, &sealed)).await;
            let event = observed.recv().await.expect("relay stopped under backpressure");
            assert!(matches!(&*event, RelayEvent::Mail { envelope, .. }
                if envelope.0["pressureSequence"] == sequence));
        }

        // A lease renewal's answer wouldn't be read either: it isn't said, and that's known at once.
        let connection = relay.handle().connection().expect("connected");
        let asked = std::time::Instant::now();
        assert!(matches!(relay.handle().renew_lease(connection, [7; 16], 1).await, Err(kuvo_peers::relay::Error::Offline)));
        assert!(asked.elapsed() < Duration::from_secs(2), "{:?}", asked.elapsed());

        // What it sends isn't read meanwhile, its pings too: it still hears from this computer in time.
        for _ in 0..3 {
            pass(46).await;
            let said = tokio::time::timeout(Duration::from_secs(1), wire.binary()).await.expect("the relay would take it to be gone");
            assert_eq!(said, frames::relay_send(&keys::address_of(&RUST_SECRET), &[]));
        }

        // The durable consumer can be awaiting a trust or mail command while
        // the queue is full. Blocking the socket owner on send would deadlock it.
        relay.sender.trust_applied(config(String::new()).grants, config(String::new()).peers)
            .await.expect("trust command while the event consumer is busy");
        let host = Host { key: public(PEER_KEY), address: PEER_ADDRESS };
        assert!(matches!(
            relay.sender.start(host.clone(), hello()).await,
            Err(kuvo_peers::relay::Error::EventBackpressure)
        ));

        let value = json!({"pressureSequence": 129});
        let sealed = Envelope(value.as_object().unwrap().clone())
            .seal(&PEER_KEY, &public(RUST_KEY)).unwrap();
        wire.send(frames::relay_send(&PEER_ADDRESS, &sealed)).await;
        for sequence in 0..130 {
            let event = relay.events.recv().await.expect("relay event stream closed");
            assert!(matches!(event, Event::Mail { envelope, .. }
                if envelope.0["pressureSequence"] == sequence));
        }

        // Once the consumer drains, both directions still use the same socket.
        let answer = json!({"pressureDone": true});
        relay.sender.mail(Host { key: public(PEER_KEY), address: PEER_ADDRESS },
            Envelope(answer.as_object().unwrap().clone())).await.unwrap();
        assert_eq!(wire.mailed("pressureDone").await, true);
        let opened = relay.sender.start(host, hello()).await.unwrap();
        let (kind, number, _) = wire.frame().await;
        assert_eq!((kind, number), (Kind::Handshake1, opened.number));
    }).await.unwrap();
}

#[tokio::test]
async fn a_file_goes_as_bytes_only_to_a_computer_that_reads_them() {
    let other = Host { key: public([23; 32]), address: [7; 16] };
    let (mut relay, mut wire) = TestRelay::connect_with(|config| config.peers.push(other.clone())).await;
    let peer = Host { key: public(PEER_KEY), address: PEER_ADDRESS };
    relay.handle().takes_bytes(peer.key, Some(kuvo_peers::relay::Reads::Bytes));
    let file: Vec<u8> = (0..30_000u32).map(|n| (n.wrapping_mul(n) >> 5) as u8).collect();
    let mail = Envelope(json!({"at": 5, "move": {"op": "part", "i": 0, "d": keys::encode(&file)}}).as_object().unwrap().clone());
    for (to, key, bytes) in [(peer, PEER_KEY, 30_000..30_400), (other, [23; 32], 40_000..40_400)] {
        relay.sender.mail(to, mail.clone()).await.unwrap();
        let sent = wire.binary().await;
        let (kind, _, body) = frames::read_frame(&sent[17..]).unwrap();
        assert_eq!(kind, Kind::Mail);
        assert!(bytes.contains(&body.len()), "{}", body.len());
        let mut opened = Envelope::open(body, &key, &public(RUST_KEY)).unwrap();
        assert!(opened.0.remove("n").unwrap().is_u64());
        assert_eq!(opened, mail);
    }
    // Gone, it may come back as an earlier version.
    wire.send([&[7][..], &PEER_ADDRESS, &[1]].concat()).await;
    while !matches!(relay.events.recv().await, Some(Event::Gone { .. })) {}
    relay.sender.mail(Host { key: public(PEER_KEY), address: PEER_ADDRESS }, mail.clone()).await.unwrap();
    assert!((40_000..40_400).contains(&frames::read_frame(&wire.binary().await[17..]).unwrap().2.len()));
}

#[tokio::test]
async fn activity_from_other_addresses_does_not_evict_a_live_session() {
    tokio::time::timeout(WHOLE_TEST, async {
        let (mut relay, mut test) = TestRelay::connect().await;
        let mut transport = test.paired(3).await;
        let Some(Event::Session(session::Event::Accepted(id, _))) = relay.events.recv().await else {
            panic!("paired device");
        };
        let other = [25; 16];
        test.send([&[7][..], &other, &[0]].concat()).await;
        assert!(matches!(relay.events.recv().await, Some(Event::Gone { address, .. }) if address == other));
        let request = frames::encode_message(&json!({"t":"req","id":6,"m":"GET","p":"kuvo/info"}), &[]);
        test.receive(PEER_ADDRESS, Kind::Transport, 3, &transport.seal(&request)).await;
        assert!(matches!(relay.events.recv().await, Some(Event::Session(session::Event::Confirmed(got))) if got == id));
        assert!(matches!(relay.events.recv().await, Some(Event::Session(session::Event::Message(got, _))) if got == id));

        test.send([&[3][..], &PEER_ADDRESS].concat()).await;
        assert!(matches!(relay.events.recv().await, Some(Event::Session(session::Event::Ended(got))) if got == id));
        assert!(matches!(relay.events.recv().await, Some(Event::Unreachable(address)) if address == PEER_ADDRESS));
        // An unknown frame gets a close. No close got there when the relay said unreachable.
        test.receive(PEER_ADDRESS, Kind::Transport, 99, b"old").await;
        assert_eq!(test.frame().await, (Kind::Close, 99, vec![]));
    }).await.unwrap();
}

/// This computer's own lists, handed to the resident, are in what its readers read once it's back
/// (#5296): its bots' states, read from that view right after, are never a turn behind, so what
/// it tells your other computers a bot is doing is what it's doing now.
#[tokio::test]
async fn this_computers_own_lists_are_read_from_the_view_as_soon_as_theyre_handed_over() {
    use kuvo_peers::{
        directory::{Member, Roster},
        lists::Local,
        setup_lists::ResidentPeers,
    };
    use std::sync::Arc;

    tokio::time::timeout(Duration::from_secs(8), async {
        let home = tempfile::tempdir().unwrap();
        let roster = Roster {
            here: Some(public(RUST_KEY)),
            main: Some(public(RUST_KEY)),
            name: "Here".into(),
            members: vec![Member {
                id: None,
                key: public(PEER_KEY), address: Some(PEER_ADDRESS), name: "Other".into(),
                kind: ComputerKind::Machine,
            }],
        };
        let resident = ResidentPeers::start(home.path(), roster, None, None, Arc::new(|| 12)).await.unwrap();
        let reader = resident.reader();
        for pending in [true, false] {
            let local = Local { from_last_run: pending, ..Local::default() };
            resident.local(local).await;
            assert_eq!(reader.view().local.from_last_run, pending, "read as soon as it's handed over");
        }
    }).await.unwrap();
}

#[tokio::test]
async fn a_destination_replays_only_the_committed_bundles_receipt() {
    use kuvo_peers::{
        directory::{Member, Roster},
        moves::receipt::{Bundle, Decided, Decision, Payloads, Receipts},
        setup_lists::ResidentPeers,
    };
    use kuvo_wire::keys::encode;
    use std::sync::Arc;

    tokio::time::timeout(Duration::from_secs(8), async {
        let home = tempfile::tempdir().unwrap();
        let receipt = Decision {
            accepted: Some("mov_committed".into()),
            decided: Decided::Switched,
            at: 10,
            bundle: Bundle { generation: Some(2), hash: Some("P".repeat(43)) },
            peer: Some(encode(&public(PEER_KEY))),
            payloads: Some(Payloads::new(vec![])),
            last: None,
        };
        Receipts::open(&home.path().join("run"))
            .record("mov_committed", &receipt, &["ses_committed".into()]).unwrap();
        let (relay, mut wire) = TestRelay::connect().await;
        let _resident = ResidentPeers::start(
            home.path(), Roster {
                here: Some(public(RUST_KEY)),
                main: Some(public(RUST_KEY)),
                name: "Destination".into(),
                members: vec![Member {
                    id: None,
                    key: public(PEER_KEY), address: Some(PEER_ADDRESS), name: "Source".into(),
                    kind: ComputerKind::Machine,
                }],
            }, Some(relay), None, Arc::new(|| 12),
        ).await.unwrap();

        // The accepted sender tries a different generation and a move for which there is
        // no decision. The following valid retry is the first reply that can prove ownership.
        for (id, generation, hash) in [
            ("mov_committed", 1, "P".repeat(43)),
            ("mov_committed", 2, "Q".repeat(43)),
            ("mov_missing", 2, "P".repeat(43)),
            ("mov_committed", 2, "P".repeat(43)),
        ] {
            let value = json!({"at": 12, "move": {"op": "switch", "safeSwitch": true, "id": id, "generation": generation, "hash": hash}});
            let bytes = Envelope(value.as_object().unwrap().clone()).seal(&PEER_KEY, &public(RUST_KEY)).unwrap();
            wire.send(frames::relay_send(&PEER_ADDRESS, &bytes)).await;
        }
        loop {
            let (kind, _, body) = wire.frame().await;
            if kind != Kind::Mail {
                continue;
            }
            let opened = Envelope::open(&body, &PEER_KEY, &public(RUST_KEY)).unwrap();
            if let Some(proof) = opened.0.get("move") {
                assert_eq!(*proof, json!({
                    "op": "switched", "id": "mov_committed", "generation": 2,
                    "accepted": "mov_committed",
                    "hash": "P".repeat(43), "verifiedPayloads": true,
                }));
                break;
            }
        }
    }).await.unwrap();
}

#[tokio::test]
async fn staged_move_parts_survive_a_restart_and_only_acknowledge_the_bound_bundle() {
    use kuvo_peers::{
        directory::{Member, Roster},
        moves::transfer::{BundleSize, IncomingBundle, PART_BYTES},
        setup_lists::ResidentPeers,
    };
    use kuvo_store::files;
    use kuvo_wire::keys::encode;
    use sha2::{Digest, Sha256};
    use std::sync::Arc;

    tokio::time::timeout(Duration::from_secs(8), async {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("run/moves/mov_copy.json");
        let staged = home.path().join("run/moves/mov_copy");
        let mut data = vec![b'a'; PART_BYTES as usize];
        data.push(b'b');
        let hash = encode(&Sha256::digest(&data));
        let source = encode(&public(PEER_KEY));
        let dest = encode(&public(RUST_KEY));
        let journal = json!({
            "formatVersion":1, "id":"mov_copy", "thing":"ses_copy", "kind":"chat", "name":"Copy",
            "role":"to", "stage":"copying", "peer":source, "from":source, "to":dest,
            "sessions":[], "started":1, "size":data.len(), "sent":0, "generation":2, "hash":hash,
            "safeSwitch":true, "createdSessions":[],
        });
        files::write_atomic(&path, &serde_json::to_vec(&journal).unwrap()).unwrap();
        let roster = || Roster {
            here: Some(public(RUST_KEY)), main: Some(public(RUST_KEY)), name: "Destination".into(),
            members: vec![Member {
                id: None,
                key: public(PEER_KEY), address: Some(PEER_ADDRESS), name: "Source".into(),
                kind: ComputerKind::Machine,
            }],
        };
        for (index, part) in data.chunks(PART_BYTES as usize).enumerate() {
            let (relay, mut wire) = TestRelay::connect().await;
            let resident = ResidentPeers::start(home.path(), roster(), Some(relay), None, Arc::new(|| 12))
                .await.unwrap();
            // The same sender may still have an old generation in flight.
            for generation in [1, 2] {
                let packet = json!({"at":12, "move": {
                    "id":"mov_copy", "op":"part", "generation":generation, "hash":hash,
                    "i":index, "of":2, "d":encode(part),
                }});
                let bytes = Envelope(packet.as_object().unwrap().clone())
                    .seal(&PEER_KEY, &public(RUST_KEY)).unwrap();
                wire.send(frames::relay_send(&PEER_ADDRESS, &bytes)).await;
            }
            loop {
                let (kind, _, body) = wire.frame().await;
                if kind == Kind::Mail {
                    let opened = Envelope::open(&body, &PEER_KEY, &public(RUST_KEY)).unwrap();
                    if let Some(reply) = opened.0.get("move") {
                        assert_eq!(*reply, json!({"id":"mov_copy", "op":"got", "generation":2, "hash":hash, "i":index}));
                        break;
                    }
                }
            }
            assert_eq!(files::read(&staged.join("got")).unwrap().unwrap(), if index == 0 { &b"0\n"[..] } else { &b"0\n1\n"[..] });
            drop(resident);
        }
        let complete = IncomingBundle::open(&staged, BundleSize::new(data.len() as u64, &hash).unwrap()).unwrap();
        assert_eq!(files::read(complete.verify().unwrap()).unwrap().unwrap(), data);
        let saved: serde_json::Value = serde_json::from_slice(&files::read(&path).unwrap().unwrap()).unwrap();
        assert_eq!(saved["sent"], data.len());
        assert_eq!(saved["createdSessions"], json!([]));
        assert!(saved.get("activation").is_none());
    }).await.unwrap();
}

#[tokio::test]
async fn temporary_reads_leave_saved_reach_alone_but_conversation_replies_clear_it() {
    use kuvo_peers::{
        directory::{Member, Roster},
        moves::receipt::{Bundle, Decided, Decision, Receipts},
        setup_lists::ResidentPeers,
    };
    use kuvo_store::files;
    use kuvo_wire::keys::encode;
    use std::sync::Arc;

    tokio::time::timeout(Duration::from_secs(8), async {
        let home = tempfile::tempdir().unwrap();
        let run = home.path().join("run");
        let second_key = [15; 32];
        let second = Host {
            key: public(second_key),
            address: [43; 16],
        };
        let original = encode(&public(PEER_KEY));
        let returning = encode(&second.key);
        let paths = ["peer-reach.json", "peer-reach-checked.json"].map(|name| run.join(name));
        let before = json!({(&original): 10, (&returning): 11});
        for path in &paths {
            files::write_atomic(path, &serde_json::to_vec(&before).unwrap()).unwrap();
        }
        files::write_atomic(
            &run.join("peer-agents.json"),
            &serde_json::to_vec(&json!({
                (&original): {"at": 1, "list": [], "features": ["line.peer-conversation"]}
            }))
            .unwrap(),
        )
        .unwrap();
        Receipts::open(&run)
            .record(
                "mov_confirmed",
                &Decision {
                    accepted: None,
                    decided: Decided::Switched,
                    at: 11,
                    bundle: Bundle::default(),
                    peer: Some(returning),
                    payloads: None,
                    last: None,
                },
                &[],
            )
            .unwrap();
        let (relay, mut wire) = TestRelay::connect_with(|config| {
            config.peers.push(second.clone());
        })
        .await;
        let resident = ResidentPeers::start(
            home.path(),
            Roster {
                here: Some(public(RUST_KEY)),
                main: Some(public(RUST_KEY)),
                name: "Home".into(),
                members: [
                    (public(PEER_KEY), PEER_ADDRESS),
                    (second.key, second.address),
                ]
                .into_iter()
                .map(|(key, address)| Member {
                    id: None,
                    key,
                    address: Some(address),
                    name: encode(&key),
                    kind: ComputerKind::Machine,
                })
                .collect(),
            },
            Some(relay),
            None,
            Arc::new(|| 12),
        )
        .await
        .unwrap();

        for (key, address, packet) in [
            (
                PEER_KEY,
                PEER_ADDRESS,
                json!({"workQueue": {"memory": true}}),
            ),
            (
                second_key,
                second.address,
                json!({"move": {"op": "decision?", "id": "mov_confirmed"}}),
            ),
        ] {
            let bytes = Envelope(packet.as_object().unwrap().clone())
                .seal(&key, &public(RUST_KEY))
                .unwrap();
            wire.send(frames::relay_send(&address, &bytes)).await;
        }

        // The second peer's receipt confirms the temporary read has passed
        // through the resident. Only this ordinary mail clears its reach entry.
        loop {
            let bytes = wire.binary().await;
            if bytes.get(1..17) != Some(&second.address) {
                continue;
            }
            let Some((Kind::Mail, _, body)) = frames::read_frame(&bytes[17..]) else {
                continue;
            };
            let mail = Envelope::open(body, &second_key, &public(RUST_KEY)).unwrap();
            if mail.0.get("move").is_some() {
                break;
            }
        }
        for path in &paths {
            let saved: serde_json::Value =
                serde_json::from_slice(&files::read(path).unwrap().unwrap()).unwrap();
            assert_eq!(saved, json!({(&original): 10}));
        }
        // A conversation reply from this same, previously unreachable peer
        // proves it is answering, even before any ordinary publication.
        let packet = json!({"sessionFollow": {
            "id": "00000000-0000-4000-8000-000000000000",
            "part": {"sequence": 0, "status": 200, "type": "application/json"}
        }});
        let bytes = Envelope(packet.as_object().unwrap().clone())
            .seal(&PEER_KEY, &public(RUST_KEY))
            .unwrap();
        let mut view = resident.reader();
        wire.send(frames::relay_send(&PEER_ADDRESS, &bytes)).await;
        while view.view().announcement(&original).unwrap().heard != Some(12) {
            view.changed().await.unwrap();
        }
        for path in &paths {
            let saved: serde_json::Value =
                serde_json::from_slice(&files::read(path).unwrap().unwrap()).unwrap();
            assert_eq!(saved, json!({}));
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn owner_forwarding_binds_the_peer_to_the_accepted_setup_and_operation() {
    use kuvo_peers::{
        devices::Devices,
        directory::{Member, Roster},
        ownership::{Action, Admission, Error, Failed, Handle, Reply, Request, SetupState, Submitter},
        setup_lists::ResidentPeers,
    };
    use kuvo_store::files;
    use kuvo_wire::keys::encode;
    use std::{collections::BTreeMap, sync::Arc};

    tokio::time::timeout(Duration::from_secs(8), async {
        let home = tempfile::tempdir().unwrap();
        let run = home.path().join("run");
        let here = public(RUST_KEY);
        let peer = public(PEER_KEY);
        let former = public([14; 32]);
        let setup = format!("set_{}", encode(&[1; 16]));
        let operation = encode(&[2; 32]);
        let session = "ses_forwarded";
        let (relay, mut test) = TestRelay::connect().await;
        let resident = ResidentPeers::start(home.path(), Roster {
            here: Some(here), main: Some(here), name: "Owner".into(),
            members: vec![Member { id: None, key: peer, address: Some(PEER_ADDRESS), name: "Peer".into(), kind: ComputerKind::Machine }],
        }, Some(relay), None, Arc::new(|| 12)).await.unwrap();
        let devices = Devices::load(home.path(), "Owner".into(), ComputerKind::Machine).await.unwrap().devices;
        let accepted = SetupState {
            id: Some(setup.clone()), replacements: BTreeMap::from([(former, here)]),
            grants_current: true, grants_disabled: false,
        };
        let owner = Handle::new(resident.reader(), resident.relay_handle(), devices, move || accepted.clone());
        let mut incoming = owner.incoming().unwrap();
        // The move arrived after the peer reader took its initial snapshot.
        let moved = json!([{"session":session,"key":encode(&here),"at":10,"arrived":true,"formatVersion":1}]);
        files::write_atomic(&run.join("moves/moved.json"), &serde_json::to_vec(&moved).unwrap()).unwrap();
        let scope = owner.scope(session, Some(former)).unwrap();
        assert_eq!(scope.here, Some(here));
        assert_eq!(scope.receipt_issuer, Some(here));
        assert!(scope.owner.unwrap().local);

        let request = Request {
            setup: setup.clone(), session: session.into(), operation: operation.clone(), submitter: Submitter::Computer,
            action: Action::Submit { draft: json!({"id":"msg_forwarded"}) },
        };
        let nonce = encode(&[9; 16]);
        for (target, membership) in [(peer, setup.clone()), (here, format!("set_{}", encode(&[3; 16]))), (here, setup.clone())] {
            let packet = json!({"at":12,"ownerRequest":{"to":encode(&target),"nonce":nonce,"request":{
                "setup":membership,"session":session,"operation":operation,"submitter":{"kind":"computer"},
                "action":{"kind":"submit","draft":{"id":"msg_forwarded"}},
            }}});
            let bytes = Envelope(packet.as_object().unwrap().clone()).seal(&PEER_KEY, &here).unwrap();
            test.send(frames::relay_send(&PEER_ADDRESS, &bytes)).await;
        }
        let accepted = incoming.recv().await.unwrap();
        assert_eq!(accepted.peer(), peer);
        assert_eq!(*accepted.request(), request);
        assert_eq!(owner.admit(&accepted).unwrap(), Admission::Allowed);
        let reply = Reply { status: 200, body: json!({"confirmed":true}) };
        owner.reply(&accepted, reply.clone()).await.unwrap();
        loop {
            let (kind, _, body) = test.frame().await;
            if kind != Kind::Mail { continue; }
            let mail = Envelope::open(&body, &PEER_KEY, &here).unwrap();
            if let Some(packet) = mail.0.get("workQueue").and_then(|queue| queue.get("ownerReply")) {
                assert_eq!(packet, &json!({"to":encode(&peer),"nonce":nonce,"setup":setup,"operation":operation,"reply":reply}));
                break;
            }
        }

        // A switch fences a queued effect immediately, while the old receipt
        // can still be queried at its accepted replacement issuer.
        let move_record = json!({"id":"mov_forwarded","thing":session,"role":"from","stage":"switching",
            "peer":encode(&peer),"sessions":[session],"started":12,"formatVersion":1});
        files::write_atomic(&run.join("moves/mov_forwarded.json"), &serde_json::to_vec(&move_record).unwrap()).unwrap();
        assert_eq!(owner.admit(&accepted).unwrap(), Admission::OwnerChanged);
        assert_eq!(owner.scope(session, Some(former)).unwrap().owner.unwrap().key, Some(peer));

        let mut outcome = request;
        outcome.action = Action::Outcome { issuer: former, query: json!({"handle":"issued"}) };
        let client = owner.clone();
        let asking = tokio::spawn(async move { client.request(peer, outcome, Duration::from_secs(2)).await });
        // A delayed failure for an earlier packet must not classify this
        // request as unsent, even if both packets had the same destination.
        let packet = test.owner_request(true, false).await;
        assert_eq!(packet["to"], encode(&peer));
        for (key, body) in [(encode(&[6; 32]), json!({"forged":true})), (operation, reply.body.clone())] {
            let answer = json!({"at":12,"ownerReply":{"to":encode(&here),"nonce":packet["nonce"],"setup":setup,
                "operation":key,"reply":{"status":200,"body":body}}});
            let bytes = Envelope(answer.as_object().unwrap().clone()).seal(&PEER_KEY, &here).unwrap();
            test.send(frames::relay_send(&PEER_ADDRESS,&bytes)).await;
        }
        assert_eq!(asking.await.unwrap().unwrap(), reply);

        // Stopped here (a setup this computer isn't in): none of it left.
        let elsewhere = Request { setup: format!("set_{}", encode(&[3; 16])), ..outcome_request(&setup, session, former) };
        assert!(matches!(
            owner.request(peer, elsewhere, Duration::from_secs(2)).await,
            Err(Failed::Unsent(Error::SetupChanged))
        ));
        // What the relay says once it went pins each branch: "unreachable" (it couldn't hand it on)
        // is not sent; "gone" (that computer left, maybe after taking it) and no answer in time
        // may be there.
        // Without a reply, an unrelated earlier unreachable leaves delivery
        // uncertain. Only a failure between this request's fences is unsent.
        for (stale, said, wait) in [
            (true, None, 300),
            (false, Some(3), 2_000),
            (false, Some(7), 2_000),
            (false, None, 300),
        ] {
            let client = owner.clone();
            let asked = outcome_request(&setup, session, former);
            let asking = tokio::spawn(async move { client.request(peer, asked, Duration::from_millis(wait)).await });
            test.owner_request(stale, said == Some(3)).await;
            if said == Some(7) {
                test.send([&[7][..], &PEER_ADDRESS, &[1]].concat()).await;
            }
            let failed = asking.await.unwrap();
            match said {
                Some(3) => assert!(matches!(failed, Err(Failed::Unsent(Error::Unreachable))), "{failed:?}"),
                Some(7) => assert!(matches!(failed, Err(Failed::Unanswered(Error::Gone))), "{failed:?}"),
                _ => assert!(matches!(failed, Err(Failed::Unanswered(Error::Timeout))), "{failed:?}"),
            }
        }
    }).await.unwrap();

    fn outcome_request(setup: &str, session: &str, issuer: [u8; 32]) -> kuvo_peers::ownership::Request {
        kuvo_peers::ownership::Request {
            setup: setup.into(), session: session.into(), operation: encode(&[2; 32]),
            submitter: kuvo_peers::ownership::Submitter::Computer,
            action: kuvo_peers::ownership::Action::Outcome { issuer, query: json!({"handle":"issued"}) },
        }
    }
}

/// (#5343) A computer started again first knows its conversations from the list it kept, which may
/// be older than its newest one (it's kept every few seconds at most, and it was switched off
/// before the next). A message for that one, held on your other computer while this one was off,
/// isn't refused as having moved (for good: it would be dropped) but is asked for again, until
/// this computer has read its conversations as they are now. Then it's taken, and one that really
/// isn't here is still refused.
#[tokio::test]
async fn a_computer_just_started_asks_again_for_a_message_its_kept_list_is_too_old_to_place() {
    use kuvo_peers::{
        devices::Devices,
        directory::{Member, Roster},
        lists::Local,
        ownership::{Admission, Handle, SetupState},
        setup_lists::ResidentPeers,
    };
    use kuvo_store::files;
    use kuvo_wire::keys::encode;
    use std::{collections::BTreeMap, sync::Arc};

    tokio::time::timeout(Duration::from_secs(8), async {
        let home = tempfile::tempdir().unwrap();
        let run = home.path().join("run");
        let here = public(RUST_KEY);
        let peer = public(PEER_KEY);
        let setup = format!("set_{}", encode(&[1; 16]));
        let session = "ses_cameSince";
        let list = |sessions: serde_json::Value| json!({"epoch":"e","seq":2,"sessions":sessions,"projects":{},"gone":{},"needsYou":[]});
        // Kept before the conversation came.
        files::write_atomic(&run.join("lists/sessions.json"), &serde_json::to_vec(&list(json!({}))).unwrap()).unwrap();
        let (relay, mut test) = TestRelay::connect().await;
        let resident = ResidentPeers::start(home.path(), Roster {
            here: Some(here), main: Some(here), name: "B".into(),
            members: vec![Member { id: None, key: peer, address: Some(PEER_ADDRESS), name: "A".into(), kind: ComputerKind::Machine }],
        }, Some(relay), None, Arc::new(|| 12)).await.unwrap();
        let devices = Devices::load(home.path(), "B".into(), ComputerKind::Machine).await.unwrap().devices;
        let accepted = SetupState { id: Some(setup.clone()), replacements: BTreeMap::new(), grants_current: true, grants_disabled: false };
        let owner = Handle::new(resident.reader(), resident.relay_handle(), devices, move || accepted.clone());
        let mut incoming = owner.incoming().unwrap();
        // A's owner request for a message held for `record`, as it reaches this computer.
        macro_rules! from_a {
            ($record:expr, $n:expr) => {{
                let packet = json!({"at":12,"ownerRequest":{"to":encode(&here),"nonce":encode(&[$n; 16]),"request":{
                    "setup":setup,"session":$record,"operation":encode(&[$n; 32]),"submitter":{"kind":"computer"},
                    "action":{"kind":"submit","draft":{"id":"msg_heldOnA"}},
                }}});
                let bytes = Envelope(packet.as_object().unwrap().clone()).seal(&PEER_KEY, &here).unwrap();
                test.send(frames::relay_send(&PEER_ADDRESS, &bytes)).await;
                incoming.recv().await.unwrap()
            }};
        }

        assert_eq!(owner.admit(&from_a!(session, 1)).unwrap(), Admission::Listing, "asked again, not refused as moved");
        // Its sessions' list hands the kept one over first, its coding agents' conversations still
        // to be read: the same.
        let mut kept = list(json!({}));
        kept["pending"] = json!(["bridge"]);
        resident.local(Local::load_with_list(&run, Some(serde_json::from_value(kept).unwrap()))).await;
        assert_eq!(owner.admit(&from_a!(session, 2)).unwrap(), Admission::Listing, "asked again while its agents' conversations are read");

        // Its conversations read as they are now.
        let now = list(json!({ (session): { "facts": { "kind":"chat","directory":"/scratch","title":"Came since","created":1,"updated":1 }, "place":"bridge" } }));
        resident.local(Local::load_with_list(&run, Some(serde_json::from_value(now).unwrap()))).await;
        assert_eq!(owner.admit(&from_a!(session, 3)).unwrap(), Admission::Allowed);
        assert_eq!(owner.admit(&from_a!("ses_notHere", 4)).unwrap(), Admission::OwnerChanged, "one that isn't here is refused for good");
    }).await.unwrap();
}

/// (#5352) The same for an agent's letter: one for a conversation that came after this computer's
/// list was last kept, arriving while it's still reading its conversations after starting, is
/// answered "send it again" (its sender keeps it and does), never refused for good as a
/// conversation this computer doesn't list. Once the list is read, it goes past that check; one to
/// a conversation the list really doesn't name is still refused for good.
#[tokio::test]
async fn a_letter_to_a_conversation_newer_than_a_just_started_computers_kept_list_is_sent_again() {
    use kuvo_engine::{AgentCall, AgentPrompt, AgentSessionRead, AgentSessionSource, Engine};
    use kuvo_peers::{
        devices::Devices,
        directory::{Member, Roster},
        lists::Local,
        ownership::{Handle, SetupState},
        setup_lists::ResidentPeers,
    };
    use kuvo_store::files;
    use serde_json::{Map, Value};
    use std::sync::Arc;

    /// Its coding agents: they keep every conversation asked for (the list is what's checked).
    struct Agents;
    impl AgentSessionSource for Agents {
        fn inventory(&self) -> AgentSessionRead<'_> {
            Box::pin(async { Ok(Vec::new()) })
        }
        fn session<'a>(&'a self, id: &'a str) -> AgentCall<'a, Option<Map<String, Value>>> {
            Box::pin(async move {
                Ok(json!({"id":id,"title":"A conversation","directory":"/scratch","time":{"created":1,"updated":1}}).as_object().cloned())
            })
        }
        fn prompt<'a>(&'a self, _id: &'a str, _prompt: AgentPrompt) -> AgentCall<'a, ()> {
            Box::pin(async { Ok(()) })
        }
    }

    tokio::time::timeout(Duration::from_secs(20), async {
        let home = tempfile::tempdir().unwrap();
        let run = home.path().join("run");
        let here = public(RUST_KEY);
        let peer = public(PEER_KEY);
        const NOW: i64 = 1_000_000;
        let session = "ses_cameSince";
        let row = |title: &str| json!({ "facts": { "kind":"chat","directory":"/scratch","title":title,"created":1,"updated":1 }, "place":"bridge" });
        let list = |sessions: Value| json!({"epoch":"e","seq":2,"sessions":sessions,"projects":{},"gone":{},"needsYou":[]});
        // Kept before the conversation came: it has the ones from before.
        files::write_atomic(&run.join("lists/sessions.json"), &serde_json::to_vec(&list(json!({ "ses_older": row("Older") }))).unwrap()).unwrap();
        let (relay, mut wire, _) = TestRelay::welcome(|_| {}).await;
        let mut resident = ResidentPeers::start(home.path(), Roster {
            here: Some(here), main: Some(here), name: "B".into(),
            members: vec![Member { id: None, key: peer, address: Some(PEER_ADDRESS), name: "A".into(), kind: ComputerKind::Machine }],
        }, Some(relay), None, Arc::new(|| NOW)).await.unwrap();
        let devices = Devices::load(home.path(), "B".into(), ComputerKind::Machine).await.unwrap().devices;
        let ownership = Handle::new(resident.reader(), resident.relay_handle(), devices, SetupState::default);
        let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(Arc::new(Agents));
        resident.attach_moves(engine, ownership).await.unwrap();
        // A letter from an agent on A, and what this computer answers of it.
        macro_rules! from_a {
            ($id:expr, $to:expr) => {{
                let letter = json!({"at":NOW,"letter":{"id":$id,"to":$to,"text":"Can you look at this?","at":NOW}});
                let bytes = Envelope(letter.as_object().unwrap().clone()).seal(&PEER_KEY, &here).unwrap();
                wire.send(frames::relay_send(&PEER_ADDRESS, &bytes)).await;
                loop {
                    let said = wire.mailed("delivered").await;
                    if said["id"] == $id {
                        eprintln!("{} answered {said}", $id);
                        break said;
                    }
                }
            }};
        }

        let early = from_a!("ltr_cameSince", session);
        assert_eq!(early, json!({"id":"ltr_cameSince","ok":false,"why":"This computer is still reading its conversations.","retry":true}), "sent again, not refused for good");

        // Its conversations read as they are now: sent again, it goes past the list.
        resident.local(Local::load_with_list(&run, Some(serde_json::from_value(list(json!({ "ses_older": row("Older"), (session): row("Came since") }))).unwrap()))).await;
        let again = from_a!("ltr_cameSince", session);
        // (Handed to its engine, which this computer runs none of here: still sent again.)
        assert_eq!(again, json!({"id":"ltr_cameSince","ok":false,"why":"It couldn't be given to that conversation yet.","retry":true}));
        let unlisted = from_a!("ltr_unlisted", "ses_notListed");
        assert_eq!(unlisted["retry"], Value::Null, "{unlisted}");
        assert!(unlisted["why"].as_str().unwrap().starts_with("That conversation isn't one this computer lists"), "{unlisted}");
    }).await.unwrap();
}

/// A message far longer than one mail, between two computers that both put letters together from
/// parts: it reaches the conversation whole, every character, once even when its parts come again;
/// and one this computer sends back goes in parts that come together whole.
#[tokio::test]
async fn a_long_letter_between_computers_arrives_whole_and_once() {
    use kuvo_engine::{AgentCall, AgentLinePrompt, AgentPrompt, AgentSessionRead, AgentSessionSource, Engine};
    use kuvo_peers::{
        PeerMailParts,
        devices::Devices,
        directory::{Member, Roster},
        lists::Local,
        outbox::LETTER_PART,
        ownership::{Handle, SetupState},
        setup_lists::ResidentPeers,
    };
    use kuvo_store::files;
    use serde_json::{Map, Value};
    use std::sync::{Arc, Mutex};

    /// Its coding agents: every message they're handed, as handed.
    #[derive(Default)]
    struct Agents(Mutex<Vec<(String, String)>>);
    impl AgentSessionSource for Agents {
        fn inventory(&self) -> AgentSessionRead<'_> {
            Box::pin(async { Ok(Vec::new()) })
        }
        fn session<'a>(&'a self, id: &'a str) -> AgentCall<'a, Option<Map<String, Value>>> {
            Box::pin(async move {
                Ok(json!({"id":id,"title":"A conversation","directory":"/scratch","time":{"created":1,"updated":1},"model":{"providerID":"stand-in","id":"one"}}).as_object().cloned())
            })
        }
        fn prompt<'a>(&'a self, _id: &'a str, prompt: AgentPrompt) -> AgentCall<'a, ()> {
            Box::pin(async move {
                self.0.lock().unwrap().push((prompt.id, prompt.text));
                Ok(())
            })
        }
        fn line<'a>(&'a self, _: &'a str) -> AgentCall<'a, Option<Vec<Value>>> {
            Box::pin(async { Ok(Some(vec![])) })
        }
        fn put_in_line<'a>(&'a self, _: &'a str, prompt: AgentLinePrompt) -> AgentCall<'a, ()> {
            Box::pin(async move {
                self.0.lock().unwrap().push((prompt.id, prompt.text));
                Ok(())
            })
        }
        fn has_message<'a>(&'a self, _: &'a str, id: &'a str) -> AgentCall<'a, bool> {
            Box::pin(async move { Ok(self.0.lock().unwrap().iter().any(|(each, _)| each == id)) })
        }
    }

    tokio::time::timeout(Duration::from_secs(30), async {
        let home = tempfile::tempdir().unwrap();
        let run = home.path().join("run");
        let here = public(RUST_KEY);
        let peer = public(PEER_KEY);
        const NOW: i64 = 1_000_000;
        let session = "ses_longLetter";
        let row = json!({ "facts": { "kind":"chat","directory":"/scratch","title":"Long","created":1,"updated":1 }, "place":"bridge" });
        let list = json!({"epoch":"e","seq":2,"sessions":{ (session): row },"projects":{},"gone":{},"needsYou":[]});
        files::write_atomic(&run.join("lists/sessions.json"), &serde_json::to_vec(&list).unwrap()).unwrap();
        let (relay, mut wire, _) = TestRelay::welcome(|_| {}).await;
        let mut resident = ResidentPeers::start(home.path(), Roster {
            here: Some(here), main: Some(here), name: "B".into(),
            members: vec![Member { id: None, key: peer, address: Some(PEER_ADDRESS), name: "A".into(), kind: ComputerKind::Machine }],
        }, Some(relay), None, Arc::new(|| NOW)).await.unwrap();
        resident.local(Local::load_with_list(&run, Some(serde_json::from_value(list).unwrap()))).await;
        let devices = Devices::load(home.path(), "B".into(), ComputerKind::Machine).await.unwrap().devices;
        let ownership = Handle::new(resident.reader(), resident.relay_handle(), devices, SetupState::default);
        let agents = Arc::new(Agents::default());
        let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(agents.clone());
        resident.attach_moves(engine, ownership).await.unwrap();
        let from_a = |fields: Value| {
            let bytes = Envelope(fields.as_object().unwrap().clone()).seal(&PEER_KEY, &here).unwrap();
            frames::relay_send(&PEER_ADDRESS, &bytes)
        };
        // A says it puts letters together from parts.
        wire.send(from_a(json!({"at":NOW,"agents":{"at":NOW,"list":[],"features":[kuvo_peers::outbox::LETTER_PARTS]}}))).await;

        // Many bytes to a character, five mails' worth, sent as A's box sends it.
        let text: String = (0..60_000).map(|i| ["ğ", "😀", "中", "a", "\n"][i % 5]).collect();
        let letter = json!({"id":"ltr_longFromA","to":session,"text":text,"wait":false,"delivery":"queue","at":NOW});
        let json = kuvo_wire::json::ordinary(&letter);
        let parts: Vec<Value> = {
            // (The parts' spelling: the seats' own, marked with the letter's id.)
            let mails = kuvo_peers::peer_mails(serde_json::from_str(&json).unwrap(), NOW, Some("ltr_longFromA")).unwrap();
            mails.iter().map(|mail| mail.0["seatPart"].clone()).collect()
        };
        assert!(parts.len() > 2);
        for _ in 0..2 {
            for part in &parts {
                wire.send(from_a(json!({"at":NOW,(LETTER_PART):part}))).await;
            }
            let said = wire.mailed("delivered").await;
            assert_eq!(said, json!({"id":"ltr_longFromA","ok":true}));
        }
        let handed = agents.0.lock().unwrap().clone();
        assert_eq!(handed.len(), 1, "delivered once");
        assert!(handed[0].1.ends_with(&format!("\n\n{text}")), "every character, in order");

        // One back to A, as long: in parts, whole once put together.
        let back = "word ".repeat(30_000);
        files::write_atomic(
            &run.join("outbox/sending/ltr_longToA.json"),
            &serde_json::to_vec(&json!({"to":"ses_onA","peer":keys::encode(&peer),"text":back,"at":NOW})).unwrap(),
        ).unwrap();
        let mut received = PeerMailParts::default();
        let whole = loop {
            let part = wire.mailed(LETTER_PART).await;
            if let Some((whole, id)) = received.take_part("B", &part) {
                assert_eq!(id.as_deref(), Some("ltr_longToA"));
                break whole;
            }
        };
        assert_eq!(whole["text"], back);
        assert_eq!(whole["to"], "ses_onA");
    }).await.unwrap();
}

/// A long message accepted while its destination took parts, then cut by a move to an older
/// computer or by a rollback of its own sender, tells the agent that sent it it went only in
/// part — once, on either computer's code.
#[tokio::test]
async fn a_cut_long_letter_tells_its_sender_it_went_only_in_part() {
    use kuvo_engine::{AgentCall, AgentLinePrompt, AgentPrompt, AgentSessionRead, AgentSessionSource, Engine};
    use kuvo_peers::{
        devices::Devices,
        directory::{Member, Roster},
        lists::Local,
        ownership::{Handle, SetupState},
        setup_lists::ResidentPeers,
    };
    use kuvo_store::files;
    use serde_json::{Map, Value};
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicI64, Ordering},
    };

    #[derive(Default)]
    struct Agents(Mutex<Vec<(String, String)>>);
    impl AgentSessionSource for Agents {
        fn inventory(&self) -> AgentSessionRead<'_> {
            Box::pin(async { Ok(Vec::new()) })
        }
        fn session<'a>(&'a self, id: &'a str) -> AgentCall<'a, Option<Map<String, Value>>> {
            Box::pin(async move {
                Ok(json!({"id":id,"title":"A conversation","directory":"/scratch","time":{"created":1,"updated":1},"model":{"providerID":"stand-in","id":"one"}}).as_object().cloned())
            })
        }
        fn prompt<'a>(&'a self, _id: &'a str, prompt: AgentPrompt) -> AgentCall<'a, ()> {
            Box::pin(async move {
                self.0.lock().unwrap().push((prompt.id, prompt.text));
                Ok(())
            })
        }
        fn line<'a>(&'a self, _: &'a str) -> AgentCall<'a, Option<Vec<Value>>> {
            Box::pin(async { Ok(Some(vec![])) })
        }
        fn put_in_line<'a>(&'a self, _: &'a str, prompt: AgentLinePrompt) -> AgentCall<'a, ()> {
            Box::pin(async move {
                self.0.lock().unwrap().push((prompt.id, prompt.text));
                Ok(())
            })
        }
        fn has_message<'a>(&'a self, _: &'a str, id: &'a str) -> AgentCall<'a, bool> {
            Box::pin(async move { Ok(self.0.lock().unwrap().iter().any(|(each, _)| each == id)) })
        }
    }

    tokio::time::timeout(Duration::from_secs(30), async {
        let home = tempfile::tempdir().unwrap();
        let run = home.path().join("run");
        let here = public(RUST_KEY);
        let peer = public(PEER_KEY);
        let clock = Arc::new(AtomicI64::new(1_000_000));
        let row = |title: &str| {
            json!({"facts":{"kind":"chat","directory":"/scratch","title":title,"created":1,"updated":1},"place":"bridge"})
        };
        let list = {
            let sender = row("Sender");
            let target = row("Local target");
            json!({
                "epoch":"e","seq":2,
                "sessions":{"ses_sender":sender,"ses_localTarget":target},
                "projects":{},"gone":{},"needsYou":[]
            })
        };
        files::write_atomic(&run.join("lists/sessions.json"), &serde_json::to_vec(&list).unwrap()).unwrap();
        let (relay, mut wire, _) = TestRelay::welcome(|_| {}).await;
        let mut resident = ResidentPeers::start(home.path(), Roster {
            here: Some(here), main: Some(here), name: "B".into(),
            members: vec![Member { id: None, key: peer, address: Some(PEER_ADDRESS), name: "A".into(), kind: ComputerKind::Machine }],
        }, Some(relay), None, { let clock = clock.clone(); Arc::new(move || clock.load(Ordering::Relaxed)) }).await.unwrap();
        resident.local(Local::load_with_list(&run, Some(serde_json::from_value(list).unwrap()))).await;
        let devices = Devices::load(home.path(), "B".into(), ComputerKind::Machine).await.unwrap().devices;
        let ownership = Handle::new(resident.reader(), resident.relay_handle(), devices, SetupState::default);
        let agents = Arc::new(Agents::default());
        let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(agents.clone());
        resident.attach_moves(engine, ownership).await.unwrap();
        let from_a = |fields: Value| {
            let bytes = Envelope(fields.as_object().unwrap().clone()).seal(&PEER_KEY, &here).unwrap();
            frames::relay_send(&PEER_ADDRESS, &bytes)
        };
        // A no longer advertises letters.parts: the conversation moved to an older computer.
        wire.send(from_a(json!({"at":1_000_000,"agents":{"at":1_000_000,"list":[],"features":[]}}))).await;

        let text = "word ".repeat(7_000);
        files::write_atomic(
            &run.join("outbox/sending/ltr_cutAtMove.json"),
            &serde_json::to_vec(&json!({"to":"ses_remoteTarget","from":"ses_sender","peer":keys::encode(&peer),"text":text,"wait":false,"at":1_000_000})).unwrap(),
        ).unwrap();
        let cut = tokio::time::timeout(Duration::from_secs(10), wire.mailed("letter")).await.unwrap();
        assert_eq!(cut["id"], "ltr_cutAtMove");
        assert!(cut["text"].as_str().unwrap().contains("[Cut short here: "), "{cut}");
        let notice = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Some(found) = agents.0.lock().unwrap().iter()
                    .find(|(_, text)| text.contains("[Sent in part]") && text.contains("Your message to"))
                    .cloned()
                {
                    break found;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }).await.expect("the sender was not told its message was cut");
        assert!(notice.1.contains("on A was sent only in part"), "{}", notice.1);
        // Reading the notice doesn't make it look like a delivery receipt to anyone.
        assert_ne!(notice.0, "ltr_cutAtMove");

        // A sender still on an older release cuts before sending: this computer sees the marker
        // in the text it received and tells that sender too.
        let cut_text = format!(
            "{}\n\n[Cut short here: 10 more characters didn't fit in a message to this computer. Ask its sender for the rest.]",
            "word ".repeat(100)
        );
        wire.send(from_a(json!({"at":1_000_000,"letter":{"id":"ltr_rollbackCut","to":"ses_localTarget","from":"ses_onA","text":cut_text,"wait":false,"at":1_000_000}}))).await;
        let returned = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let value = wire.mailed("letter").await;
                if value["to"] == "ses_onA" && value["text"].as_str().is_some_and(|text| text.contains("[Sent in part]")) {
                    break value;
                }
            }
        }).await.expect("the older sender was not told its message was cut");
        assert!(returned["text"].as_str().unwrap().contains("on B was sent only in part"), "{returned}");
    }).await.unwrap();
}

/// The sender sees a starting computer, not an authoritative list missing a new conversation.
#[tokio::test]
async fn a_starting_computer_does_not_announce_its_kept_conversations() {
    use kuvo_peers::{
        directory::{Member, Roster},
        lists::Local,
        setup_lists::ResidentPeers,
    };
    use std::sync::Arc;

    tokio::time::timeout(Duration::from_secs(10), async {
        let home = tempfile::tempdir().unwrap();
        let run = home.path().join("run");
        let row = |title: &str| json!({"facts":{"kind":"chat","directory":"/scratch","title":title,"created":1,"updated":1},"place":"bridge"});
        let list = |sessions| json!({"epoch":"e","seq":2,"sessions":sessions,"projects":{},"gone":{},"needsYou":[]});
        kuvo_store::files::write_atomic(&run.join("lists/sessions.json"), &serde_json::to_vec(&list(json!({"ses_older":row("Older")}))).unwrap()).unwrap();
        let (relay, mut wire, _) = TestRelay::welcome(|_| {}).await;
        let resident = ResidentPeers::start(home.path(), Roster {
            here: Some(public(RUST_KEY)), main: Some(public(RUST_KEY)), name: "B".into(),
            members: vec![Member { id: None, key: public(PEER_KEY), address: Some(PEER_ADDRESS), name: "A".into(), kind: ComputerKind::Machine }],
        }, Some(relay), None, Arc::new(|| 1_000_000)).await.unwrap();

        // Another real peer resident receives B's actual publications through the stand-in
        // relay (the fixture uses the same key pair for each independent connection).
        let a_home = tempfile::tempdir().unwrap();
        let (a_relay, mut a_wire, _) = TestRelay::welcome(|_| {}).await;
        let a = ResidentPeers::start(a_home.path(), Roster {
            here: Some(public(RUST_KEY)), main: Some(public(RUST_KEY)), name: "A".into(),
            members: vec![Member { id: None, key: public(PEER_KEY), address: Some(PEER_ADDRESS), name: "B".into(), kind: ComputerKind::Machine }],
        }, Some(a_relay), None, Arc::new(|| 1_000_000)).await.unwrap();
        let mut reader = a.reader();
        let early = wire.mailed("agents").await;
        assert!(early.get("list").is_none(), "the kept list isn't a new announcement");
        assert!(early.get("owns").is_none(), "no stale session ownership");
        assert!(early["features"].as_array().unwrap().contains(&json!("sessions.starting")), "{early}");

        let deliver = |announcement| {
            let mail = json!({"at":1_000_000,"agents":announcement});
            let bytes = Envelope(mail.as_object().unwrap().clone()).seal(&PEER_KEY, &public(RUST_KEY)).unwrap();
            frames::relay_send(&PEER_ADDRESS, &bytes)
        };
        use kuvo_peers::directory::{RecordScope, owned_digest};
        // Before B restarted, A knew this conversation. Its last good ownership and
        // agent names must survive the startup announcement.
        a_wire.send(deliver(json!({"at":999_999,"list":[{"session":"ses_older","name":"Older","kind":"session"}],"owns":owned_digest("ses_older"),"features":[]}))).await;
        while reader.view().announcing(RecordScope::Session, "ses_older").is_empty() {
            reader.changed().await.unwrap();
        }
        a_wire.send(deliver(early)).await;
        while !reader.view().sessions_starting(reader.now()) {
            reader.changed().await.unwrap();
        }
        assert_eq!(reader.view().announcing(RecordScope::Session, "ses_older"), vec![public(PEER_KEY)]);
        assert_eq!(reader.view().told_agents(&public(PEER_KEY))[0].session, "ses_older");
        assert!(reader.view().announcing(RecordScope::Session, "ses_cameSince").is_empty());
        assert_eq!(reader.view().unconfirmed_session_location(reader.now()), "Another computer is still starting and reading its conversations. Try again shortly.");

        resident.local(Local::load_with_list(&run, Some(serde_json::from_value(list(json!({"ses_older":row("Older"),"ses_cameSince":row("Came since")}))).unwrap()))).await;
        let ready = loop {
            let announcement = wire.mailed("agents").await;
            if announcement["list"].as_array().is_some_and(|rows| rows.iter().any(|row| row["session"] == "ses_cameSince")) {
                break announcement;
            }
        };
        assert!(!ready["features"].as_array().unwrap().contains(&json!("sessions.starting")), "{ready}");
        assert_eq!(ready["list"].as_array().unwrap().len(), 2);
        a_wire.send(deliver(ready)).await;
        while reader.view().announcing(RecordScope::Session, "ses_cameSince").is_empty() {
            reader.changed().await.unwrap();
        }
        assert_eq!(reader.view().announcing(RecordScope::Session, "ses_cameSince"), vec![public(PEER_KEY)]);
        assert!(reader.view().announcing(RecordScope::Session, "ses_notHere").is_empty());
        assert_eq!(reader.view().unconfirmed_session_location(reader.now()), "No computer has confirmed where this conversation is. Check its address with list_agents.");
    }).await.unwrap();
}

// A member can hear ordinary mail from its main without hearing a newer
// directory. The real resident independently asks for its stale version facts.
#[tokio::test]
async fn ordinary_mail_does_not_make_stale_release_announcements_fresh() {
    use kuvo_peers::{directory::{Member, Roster}, setup_lists::ResidentPeers};
    use kuvo_wire::keys::encode;
    use std::sync::Arc;

    tokio::time::timeout(Duration::from_secs(10), async {
        let home = tempfile::tempdir().unwrap();
        let here = public(RUST_KEY);
        let peer = public(PEER_KEY);
        let id = encode(&peer);
        let kept = home.path().join("run/peer-agents.json");
        let old = 1_000_000;
        let now = 1_700_000;
        kuvo_store::files::write_atomic(&kept, &serde_json::to_vec(&json!({
            (&id): {"at":old,"heard":old,"receivedAt":old,"list":[],"computer":{"kuvo":"0.8.0-beta.57"}}
        })).unwrap()).unwrap();
        let (relay, mut wire, _) = TestRelay::welcome(|_| {}).await;
        let resident = ResidentPeers::start(home.path(), Roster {
            here: Some(here), main: Some(peer), name: "Member".into(),
            members: vec![Member { id: None, key: peer, address: Some(PEER_ADDRESS), name: "Main".into(), kind: ComputerKind::Machine }],
        }, Some(relay), None, Arc::new(move || now)).await.unwrap();
        let mut reader = resident.reader();
        let deliver = |mail: serde_json::Value| frames::relay_send(&PEER_ADDRESS,
            &Envelope(mail.as_object().unwrap().clone()).seal(&PEER_KEY, &here).unwrap());
        wire.send(deliver(json!({"at":now,"activity":{"at":now,"part":0,"total":1,"rows":[]}}))).await;
        loop {
            let view = reader.view();
            if view.announcement(&id).is_some_and(|said| said.heard == Some(now)) {
                let said = view.announcement(&id).unwrap();
                assert_eq!(said.at, old);
                assert_eq!(view.peer_updates(&peer, now).1.kuvo.as_deref(), Some("0.8.0-beta.57"));
                break;
            }
            reader.changed().await.unwrap();
        }
        loop {
            let (kind, _, body) = wire.frame().await;
            if kind != Kind::Mail { continue; }
            let mail = Envelope::open(&body, &PEER_KEY, &here).unwrap();
            if mail.0.get("ask") == Some(&json!("agents")) && !mail.0.contains_key("agents") {
                break;
            }
        }
        wire.send(deliver(json!({"at":now,"agents":{"at":now,"list":[],"computer":{"kuvo":"0.8.0-beta.58"}}}))).await;
        loop {
            if reader.view().peer_updates(&peer, now).1.kuvo.as_deref() == Some("0.8.0-beta.58") {
                let saved = kuvo_peers::setup_lists::kept_announcements(&home.path().join("run"));
                assert_eq!(saved[&id].received_at, Some(now));
                break;
            }
            reader.changed().await.unwrap();
        }
    }).await.expect("stale release facts must be requested even while reach is healthy");
}

#[tokio::test]
async fn rental_wake_refreshes_release_facts_without_waiting_for_heartbeat() {
    use kuvo_peers::{directory::{Member, Roster}, setup_lists::ResidentPeers};
    use std::sync::Arc;
    tokio::time::timeout(Duration::from_secs(10), async {
        let home = tempfile::tempdir().unwrap();
        let here = public(RUST_KEY);
        let peer = public(PEER_KEY);
        let (relay, mut wire, _) = TestRelay::welcome(|_| {}).await;
        let resident = ResidentPeers::start(home.path(), Roster {
            here: Some(here), main: Some(peer), name: "Rental".into(),
            members: vec![Member { id: None, key: peer, address: Some(PEER_ADDRESS), name: "Main".into(), kind: ComputerKind::Machine }],
        }, Some(relay), None, Arc::new(|| 1_700_000)).await.unwrap();
        async fn ask(wire: &mut TestRelay, here: [u8;32]) {
            loop {
                let (kind, _, body) = wire.frame().await;
                if kind != Kind::Mail { continue; }
                let mail = Envelope::open(&body, &PEER_KEY, &here).unwrap();
                if mail.0.get("ask") == Some(&json!("agents")) && mail.0.contains_key("agents") { break; }
            }
        }
        ask(&mut wire, here).await; // ordinary startup announcement
        resident.refresh_after_wake().await;
        ask(&mut wire, here).await; // warm resume while the same relay socket remains alive
    }).await.unwrap();
}

// The real directory publisher sends a signed release's facts even when the
// conversation directory would not fit in an authenticated relay message.
#[tokio::test]
async fn a_large_directory_does_not_hide_the_release_announcement() {
    use kuvo_peers::{
        directory::{Member, Roster, UpdateFacts},
        lists::Local,
        setup_lists::{ResidentPeers, UpdatePublication},
    };
    use std::sync::Arc;

    tokio::time::timeout(Duration::from_secs(10), async {
        let home = tempfile::tempdir().unwrap();
        let run = home.path().join("run");
        let (relay, mut wire, _) = TestRelay::welcome(|_| {}).await;
        let resident = ResidentPeers::start(home.path(), Roster {
            here: Some(public(RUST_KEY)), main: Some(public(RUST_KEY)), name: "Main".into(),
            members: vec![Member { id: None, key: public(PEER_KEY), address: Some(PEER_ADDRESS), name: "Member".into(), kind: ComputerKind::Machine }],
        }, Some(relay), None, Arc::new(|| 1_000_000)).await.unwrap();
        let row = |title: &str, at| json!({"facts":{"kind":"chat","directory":"/scratch","title":title,"created":1,"updated":at},"place":"bridge"});
        let mut list = json!({"epoch":"e","seq":2,"sessions":{
            "ses_short":row("Short title", 2),
            "ses_large":row(&"long".repeat(25_000), 1)
        },"projects":{},"gone":{},"needsYou":[]});
        resident.local(Local::load_with_list(&run, Some(serde_json::from_value(list.clone()).unwrap()))).await;
        // The update worker has already verified this envelope. This test is
        // for the publisher's lossless delivery of those opaque signed facts.
        let manifest = "signed release envelope".repeat(300);
        resident.announce_update(Arc::new(UpdatePublication {
            facts: UpdateFacts {
                kuvo: Some("0.8.0".into()), installed_sha256: Some("1".repeat(64)),
                release_target: Some("aarch64-apple-darwin".into()),
                running_manifest: Some(manifest.clone()), ..Default::default()
            }, ..Default::default()
        })).await;
        loop {
            let said = wire.mailed("agents").await;
            if said["computer"]["kuvo"] != "0.8.0" { continue; }
            assert_eq!(said["computer"]["runningManifest"], manifest);
            assert_eq!(said["computer"]["installedSha256"], "1".repeat(64));
            let sessions = said["list"].as_array().unwrap().iter()
                .map(|row| row["session"].as_str().unwrap()).collect::<Vec<_>>();
            assert_eq!(sessions, ["ses_short"]);
            assert_eq!(said["owns"].as_str().unwrap().len(), 12);
            break;
        }
        list["sessions"]["ses_short"]["facts"]["asked"] = json!(3);
        list["needsYou"] = json!([{"session":"ses_short","asks":{"kind":"question","summary":"long".repeat(25_000)}}]);
        resident.local(Local::load_with_list(&run, Some(serde_json::from_value(list).unwrap()))).await;
        loop {
            let said = wire.mailed("agents").await;
            if said["computer"]["waiting"] != 1 { continue; }
            assert_eq!(said["computer"]["runningManifest"], manifest);
            assert_eq!(said["computer"]["asking"][0]["id"], "ses_short");
            assert!(said["computer"]["asking"][0]["asks"].is_null());
            break;
        }
    }).await.expect("a large directory must not suppress the release");
}

// The others hear when an updater starts and stops. A look that finds the same as the last changes
// only its time, every few minutes: it goes with the next announcement and sends none by itself.
#[tokio::test]
async fn an_updater_is_announced_when_it_changes_and_not_when_it_only_looked_again() {
    use kuvo_peers::{
        directory::{Member, Roster, UpdateFacts, UpdaterFacts},
        lists::Local,
        setup_lists::{ResidentPeers, UpdatePublication},
    };
    use std::sync::Arc;

    tokio::time::timeout(Duration::from_secs(10), async {
        let home = tempfile::tempdir().unwrap();
        let run = home.path().join("run");
        let (relay, mut wire, _) = TestRelay::welcome(|_| {}).await;
        let resident = ResidentPeers::start(home.path(), Roster {
            here: Some(public(RUST_KEY)), main: Some(public(RUST_KEY)), name: "Main".into(),
            members: vec![Member { id: None, key: public(PEER_KEY), address: Some(PEER_ADDRESS), name: "Member".into(), kind: ComputerKind::Machine }],
        }, Some(relay), None, Arc::new(|| 1_000_000)).await.unwrap();
        let list = json!({"epoch":"e","seq":2,"sessions":{},"projects":{},"gone":{},"needsYou":[]});
        resident.local(Local::load_with_list(&run, Some(serde_json::from_value(list).unwrap()))).await;
        let says = |doing: Option<&str>, checked_at| Arc::new(UpdatePublication {
            facts: UpdateFacts {
                kuvo: Some("0.8.0".into()),
                updater: Some(UpdaterFacts {
                    doing: doing.map(str::to_owned), check: Some("nothing-newer".into()), checked_at: Some(checked_at), ..Default::default()
                }),
                ..Default::default()
            }, ..Default::default()
        });
        resident.announce_update(says(None, 1)).await;
        while wire.mailed("agents").await["computer"]["updater"]["checkedAt"] != 1 {}
        let mut heard = async |checked_at: i64| while wire.mailed("agents").await["computer"]["updater"]["checkedAt"] != checked_at {};
        resident.announce_update(says(None, 2)).await;
        assert!(tokio::time::timeout(Duration::from_millis(500), heard(2)).await.is_err(), "a look by itself was sent");
        resident.announce_update(says(Some(UpdaterFacts::PREPARING), 3)).await;
        heard(3).await;
        resident.announce_update(says(None, 5)).await;
        let stopped = wire.mailed("agents").await;
        assert_eq!(stopped["computer"]["updater"], json!({ "check": "nothing-newer", "checkedAt": 5 }));
    }).await.expect("an updater that starts or stops is announced at once");
}

#[tokio::test]
async fn owner_submission_recovery_is_advertised_when_attached() {
    use kuvo_peers::{
        directory::{Member, Roster},
        setup_lists::ResidentPeers,
    };
    use std::sync::{
        Arc,
        atomic::{AtomicI64, Ordering},
    };

    async fn features(test: &mut TestRelay) -> serde_json::Value {
        loop {
            let (kind, _, body) = test.frame().await;
            if kind == Kind::Mail {
                let mail = Envelope::open(&body, &PEER_KEY, &public(RUST_KEY)).unwrap();
                if let Some(features) = mail
                    .0
                    .get("agents")
                    .and_then(|agents| agents.get("features"))
                {
                    return features.clone();
                }
            }
        }
    }

    tokio::time::timeout(Duration::from_secs(8), async {
        let home = tempfile::tempdir().unwrap();
        // Serving consumes the welcome itself before publishing.
        let (relay, mut test, _) = TestRelay::welcome(|_| {}).await;
        let clock = Arc::new(AtomicI64::new(12));
        let resident = ResidentPeers::start(
            home.path(),
            Roster {
                here: Some(public(RUST_KEY)),
                main: Some(public(RUST_KEY)),
                name: "Owner".into(),
                members: vec![Member {
                    id: None,
                    key: public(PEER_KEY),
                    address: Some(PEER_ADDRESS),
                    name: "Peer".into(),
                    kind: ComputerKind::Machine,
                }],
            },
            Some(relay),
            None,
            {
                let clock = clock.clone();
                Arc::new(move || clock.load(Ordering::Relaxed))
            },
        )
        .await
        .unwrap();
        let recovery = json!("typed.submission-recovery");
        assert!(
            !features(&mut test)
                .await
                .as_array()
                .unwrap()
                .contains(&recovery)
        );
        clock.store(13, Ordering::Relaxed);
        resident.advertise_engine_submissions().await.unwrap();
        while !features(&mut test)
            .await
            .as_array()
            .unwrap()
            .contains(&recovery)
        {}
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn owner_forwarding_carries_the_full_draft_in_each_direction() {
    use kuvo_peers::{
        devices::Devices,
        directory::{Member, Roster},
        ownership::{Action, Admission, Error, Failed, Handle, Reply, Request, SetupState, Submitter},
        setup_lists::ResidentPeers,
    };
    use kuvo_wire::keys::encode;
    use std::sync::Arc;

    const OTHER_SECRET: [u8; 32] = [29; 32];
    let here = public(RUST_KEY);
    let peer = public(PEER_KEY);
    let here_address = keys::address_of(&RUST_SECRET);
    let peer_address = keys::address_of(&OTHER_SECRET);
    let (left_relay, mut left_wire) = TestRelay::connect_with(|config| {
        config.peers[0].address = peer_address;
    })
    .await;
    let (right_relay, mut right_wire) = TestRelay::connect_with(|config| {
        config.secret = OTHER_SECRET;
        config.key = PEER_KEY;
        config.peers = vec![Host {
            key: here,
            address: here_address,
        }];
    })
    .await;
    let capture = std::env::var_os("KUVO_OWNER_PARTS_TS");
    let (recorded, mut frames_seen) = tokio::sync::mpsc::unbounded_channel();
    let relay = tokio::spawn(async move {
        loop {
            let (mut frame, from, to) = tokio::select! {
                frame = left_wire.binary() => (frame, here_address, peer_address),
                frame = right_wire.binary() => (frame, peer_address, here_address),
            };
            if frame.first() != Some(&2) {
                continue;
            }
            // The real relay also reflects self-addressed frames. Owner mail
            // now brackets a request with those delivery fences.
            let addressed: keys::Address = frame[1..17].try_into().unwrap();
            assert!(addressed == to || addressed == from);
            // The optional reference reads encrypted mail, not the address-only probe.
            if capture.is_some() && addressed == to && frame.len() > 17 {
                let origin = u8::from(from == peer_address);
                recorded.send((origin, encode(&frame))).unwrap();
            }
            frame[1..17].copy_from_slice(&from);
            let wire = if addressed == here_address { &mut left_wire } else { &mut right_wire };
            wire.send(frame).await;
        }
    });

    let setup = format!("set_{}", encode(&[3; 16]));
    async fn resident(
        key: [u8; 32],
        remote: Host,
        relay: Relay,
        setup: &str,
    ) -> (tempfile::TempDir, ResidentPeers, Handle) {
        let home = tempfile::tempdir().unwrap();
        let roster = Roster {
            here: Some(key),
            main: Some(key),
            name: "This computer".into(),
            members: vec![Member {
                id: None,
                key: remote.key,
                address: Some(remote.address),
                name: "Other computer".into(),
                kind: ComputerKind::Machine,
            }],
        };
        let resident = ResidentPeers::start(
            home.path(),
            roster,
            Some(relay),
            None,
            Arc::new(|| 123),
        )
        .await
        .unwrap();
        let devices = Devices::load(home.path(), "This computer".into(), ComputerKind::Machine)
            .await
            .unwrap()
            .devices;
        let accepted = SetupState {
            id: Some(setup.into()),
            ..SetupState::default()
        };
        let handle = Handle::new(
            resident.reader(),
            resident.relay_handle(),
            devices,
            move || accepted.clone(),
        );
        (home, resident, handle)
    }
    let (left_home, _left_resident, left) = resident(
        here,
        Host {
            key: peer,
            address: peer_address,
        },
        left_relay,
        &setup,
    )
    .await;
    let (right_home, _right_resident, right) = resident(
        peer,
        Host {
            key: here,
            address: here_address,
        },
        right_relay,
        &setup,
    )
    .await;
    let mut right_incoming = right.incoming().unwrap();
    let mut left_incoming = left.incoming().unwrap();
    assert_eq!(left.members()[0].key, Some(peer));
    assert_eq!(left.members()[0].name, "Other computer");

    for (session, home, key) in [
        ("ses_addressed_draft", right_home.path(), peer),
        ("ses_scoped_draft", left_home.path(), here),
    ] {
        let moved = json!([{"session":session,"key":encode(&key),"at":123,"arrived":true,"formatVersion":1}]);
        kuvo_store::files::write_atomic(
            &home.join("run/moves/moved.json"),
            &serde_json::to_vec(&moved).unwrap(),
        )
        .unwrap();
    }

    for (session, size, addressed, source, destination, from, to, inbox) in [
        (
            "ses_addressed_draft",
            5 * 1024 * 1024,
            true,
            &left,
            &right,
            here,
            peer,
            &mut right_incoming,
        ),
        (
            "ses_scoped_draft",
            128 * 1024,
            false,
            &right,
            &left,
            peer,
            here,
            &mut left_incoming,
        ),
    ] {
        let action = |extra| {
            let prefix = "data:application/octet-stream;base64,";
            let mut draft = json!({"id":"msg_draft","text":"","message":{
                "files":[{"name":"example.bin","uri":prefix}]
            }});
            let room = size - kuvo_wire::json::ordinary(&draft).len();
            draft["message"]["files"][0]["uri"] =
                format!("{prefix}{}", "AAAA".repeat(room / 4)).into();
            draft["text"] = "x".repeat(room % 4 + extra).into();
            assert_eq!(kuvo_wire::json::ordinary(&draft).len(), size + extra);
            if addressed {
                Action::Deliver {
                    message: json!({"draft":draft,"deliveryMode":"addressed"}),
                }
            } else {
                Action::Submit { draft }
            }
        };
        let request = Request {
            setup: setup.clone(),
            session: session.into(),
            operation: encode(&[5; 32]),
            submitter: Submitter::Computer,
            action: action(1),
        };
        let wait = WHOLE_TEST;
        assert!(matches!(
            source.request(to, request.clone(), wait).await,
            Err(Failed::Unsent(Error::TooLarge))
        ));
        let request = Request {
            action: action(0),
            ..request
        };
        let response = Reply {
            status: 202,
            body: json!({"receipt": "r".repeat(128 * 1024)}),
        };
        let receiving = async {
            let incoming = inbox.recv().await.unwrap();
            assert_eq!(incoming.peer(), from);
            assert_eq!(incoming.request(), &request);
            assert_eq!(destination.admit(&incoming).unwrap(), Admission::Allowed);
            destination
                .reply(&incoming, response.clone())
                .await
                .unwrap();
        };
        let asking = source.request(to, request.clone(), wait);
        let (reply, ()) = tokio::time::timeout(wait, async { tokio::join!(asking, receiving) })
            .await
            .unwrap();
        assert_eq!(reply.unwrap(), response);
    }
    relay.abort();
    assert!(relay.await.unwrap_err().is_cancelled());
    if let Some(bundle) = std::env::var_os("KUVO_OWNER_PARTS_TS") {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("frames.json");
        let captured = std::iter::from_fn(|| frames_seen.try_recv().ok()).collect::<Vec<_>>();
        kuvo_store::files::write_atomic(&file, &serde_json::to_vec(&captured).unwrap()).unwrap();
        let mut reference = std::process::Command::new("node");
        reference.env_clear();
        for name in ["PATH", "SYSTEMROOT", "WINDIR", "PATHEXT"] {
            if let Some(value) = std::env::var_os(name) {
                reference.env(name, value);
            }
        }
        reference
            .env("HOME", directory.path())
            .env("USERPROFILE", directory.path())
            .env("KUVO_HOME", directory.path().join("box"));
        let result = reference
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/owner_parts.mjs"
            ))
            .arg(bundle)
            .arg(file)
            .status()
            .unwrap();
        assert!(result.success());
    }
}

#[tokio::test]
async fn forwarded_pairing_waits_for_current_grants_after_restart() {
    use kuvo_peers::{
        devices::{DeviceChange, DeviceFuture, DeviceRoster, Devices, ManagedDevices, Revocation},
        directory::Roster,
        ownership::{Handle, PairingState, SetupState},
        setup_lists::ResidentPeers,
    };
    use kuvo_server::{
        Caller,
        ssh::{Grant, IdentityRefusal, Pairings},
    };
    use kuvo_wire::keys::encode;
    use std::sync::Arc;

    struct Accepted(Arc<DeviceRoster>);
    impl Pairings for Accepted {
        fn identity(&self, _: &str) -> Result<[u8; 32], IdentityRefusal> {
            Err(IdentityRefusal::Unavailable)
        }
        fn paired(&self, _: &[u8; 32]) -> Option<Grant> {
            None
        }
    }
    impl ManagedDevices for Accepted {
        fn device_roster(&self) -> Arc<DeviceRoster> {
            self.0.clone()
        }
        fn permits_pairing(&self) -> bool {
            false
        }
        fn change<'a>(&'a self, _: &'a Caller, _: DeviceChange) -> DeviceFuture<'a> {
            Box::pin(async { Err(kuvo_peers::devices::Error::Disabled) })
        }
    }

    let folder = tempfile::tempdir().unwrap();
    let home = folder.path();
    let key = public([32; 32]);
    let here = public(RUST_KEY);
    let restart = || async {
        ResidentPeers::start(
            home,
            Roster {
                here: Some(here),
                main: Some(public(PEER_KEY)),
                name: "Member".into(),
                members: vec![],
            },
            None,
            None,
            Arc::new(|| 12),
        )
        .await
        .unwrap()
    };
    let grant = |token: &str| {
        serde_json::from_value(json!({"key":encode(&key),"kind":"desktop","pairing":token}))
            .unwrap()
    };
    let open = |grants: DeviceRoster, ready: bool| async move {
        let resident = restart().await;
        let devices = Devices::load(home, "Member".into(), ComputerKind::Machine)
            .await
            .unwrap()
            .devices
            .with_managed(Arc::new(Accepted(Arc::new(grants))));
        let handle = Handle::new(resident.reader(), None, devices, move || SetupState {
            id: Some(format!("set_{}", encode(&[1; 16]))),
            grants_current: ready,
            ..SetupState::default()
        });
        (resident, handle)
    };
    let (previous, before) = open(
        DeviceRoster {
            devices: vec![grant("old")],
            removed: vec![],
        },
        true,
    )
    .await;
    assert_eq!(before.current_pairing(&key, "old"), PairingState::Allowed);
    drop(previous);
    let (_stale, after) = open(
        DeviceRoster {
            devices: vec![grant("old")],
            removed: vec![],
        },
        false,
    )
    .await;
    assert_eq!(after.current_pairing(&key, "old"), PairingState::Checking);
    let current = DeviceRoster {
        devices: vec![grant("new")],
        removed: vec![Revocation {
            key: encode(&key),
            pairing: "old".into(),
        }],
    };
    let (_restarted, fresh) = open(current, true).await;
    assert_eq!(fresh.current_pairing(&key, "old"), PairingState::Revoked);
    assert_eq!(fresh.current_pairing(&key, "new"), PairingState::Allowed);
}

#[tokio::test]
async fn a_quiet_peers_move_disappears_from_a_followed_list() {
    use http::{HeaderMap, Method, StatusCode};
    use http_body_util::BodyExt;
    use kuvo_peers::{
        devices::Devices,
        directory::{Member, Roster},
        setup_lists::ResidentPeers,
    };
    use kuvo_server::{Caller, DispatchRequest, LineTiming, LocalOrigin, Registry, Transport};
    use kuvo_wire::keys::encode;
    use serde_json::Value;
    use std::sync::{
        Arc,
        atomic::{AtomicI64, Ordering},
    };
    use tokio_util::sync::CancellationToken;

    async fn next(body: &mut kuvo_server::Body) -> Value {
        let data = body.frame().await.unwrap().unwrap().into_data().unwrap();
        serde_json::from_slice(&data).unwrap()
    }

    // (Its three minutes of quiet pass in it too, on the runtime's clock.)
    tokio::time::timeout(Duration::from_secs(12 + 180), async {
        let home = tempfile::tempdir().unwrap();
        let stranger = [31; 32];
        let stranger_address = [32; 16];
        let (relay, mut wire) = TestRelay::connect_with(|config| {
            config.peers.push(Host {
                key: public(stranger),
                address: stranger_address,
            });
        })
        .await;
        let here = public(RUST_KEY);
        let peer = public(PEER_KEY);
        let other = public([23; 32]);
        let clock = Arc::new(AtomicI64::new(1_000_000));
        let resident = ResidentPeers::start(
            home.path(),
            Roster {
                here: Some(here),
                main: Some(here),
                name: "Observer".into(),
                members: vec![
                    Member {
                        id: None,
                        key: peer,
                        address: Some(PEER_ADDRESS),
                        name: "Source".into(),
                        kind: ComputerKind::Machine,
                    },
                    Member {
                        id: None,
                        key: other,
                        address: None,
                        name: "Destination".into(),
                        kind: ComputerKind::Machine,
                    },
                ],
            },
            Some(relay),
            None,
            {
                let clock = clock.clone();
                Arc::new(move || clock.load(Ordering::Relaxed))
            },
        )
        .await
        .unwrap();
        let devices = Devices::load(home.path(), "Observer".into(), ComputerKind::Machine)
            .await
            .unwrap()
            .devices;
        let mut routes = Registry::new();
        let follows = kuvo_peers::session_follow::Follows::new(resident.reader(), resident.relay_handle(), resident.reach_again());
        kuvo_peers::routes::register(&mut routes, resident.reader(), devices, follows, Default::default, || {}, None, None, None);
        let dispatcher = routes.build(LineTiming::default());
        let line = dispatcher
            .dispatch(
                DispatchRequest {
                    method: Method::GET,
                    path: "kuvo/moves/events".into(),
                    headers: HeaderMap::new(),
                    body: Default::default(),
                    caller: Caller::Local(Transport::Http {
                        origin: LocalOrigin::App,
                        internal: false,
                    }),
                },
                CancellationToken::new(),
            )
            .await;
        assert_eq!(line.status, StatusCode::OK);
        let mut body = line.body;
        assert!(next(&mut body).await.get("elsewhere").is_none());
        let move_notice = json!({
            "id": "mov_quiet", "kind": "chat", "thing": "ses_quiet", "name": "Notes",
            "from": encode(&peer), "to": encode(&other), "role": "from", "stage": "copying",
            "sessions": ["ses_quiet", 42], "sent": "unfinished",
        });
        let mut changed = move_notice.clone();
        changed["stage"] = "switching".into();
        let mut invalid = move_notice.clone();
        invalid["stage"] = "flying".into();
        let mut own_move = move_notice.clone();
        own_move["from"] = encode(&here).into();
        let unknown = json!({"at":10_000, "moving":{"moves":[move_notice.clone()]}});
        let unknown = Envelope(unknown.as_object().unwrap().clone())
            .seal(&stranger, &here)
            .unwrap();
        wire.send(frames::relay_send(&stranger_address, &unknown))
            .await;
        for (index, moves) in [
            json!([move_notice]),
            json!("all of them"),
            json!([invalid, own_move, changed]),
        ]
        .into_iter()
        .enumerate()
        {
            // The sender's clock changes, while the observing computer keeps receiving mail.
            let at = if index == 0 {
                10_000
            } else {
                -3_600_000 + index as i64
            };
            let given = json!({"at": at, "moving": {"moves": moves}});
            let bytes = Envelope(given.as_object().unwrap().clone())
                .seal(&PEER_KEY, &here)
                .unwrap();
            wire.send(frames::relay_send(&PEER_ADDRESS, &bytes)).await;
            if index != 1 {
                let list = next(&mut body).await;
                assert_eq!(list["elsewhere"].as_array().unwrap().len(), 1);
                let row = &list["elsewhere"][0];
                assert_eq!(row["box"], encode(&peer));
                assert_eq!(row["moves"].as_array().unwrap().len(), 1);
                let shown = &row["moves"][0];
                assert_eq!(shown["id"], "mov_quiet");
                assert_eq!(
                    shown["stage"],
                    if index == 0 { "copying" } else { "switching" }
                );
                assert_eq!(shown["sessions"], json!(["ses_quiet"]));
                assert!(shown.get("sent").is_none());
            }
        }
        // Nothing more comes from it: only the time passing ends its move here. (The timers go
        // along with the clock: one was set for three minutes on by the clock as it was.)
        clock.store(1_180_000, Ordering::Relaxed);
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(180)).await;
        let expired = next(&mut body).await;
        assert!(expired.get("elsewhere").is_none());
        assert_eq!(expired["moves"], json!([]));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn move_snapshots_refresh_on_a_minute_and_on_request() {
    use kuvo_peers::{
        directory::{Member, Roster},
        setup_lists::ResidentPeers,
    };
    use kuvo_store::files;
    use kuvo_wire::keys::encode;
    use serde_json::Value;
    use std::sync::{
        Arc,
        atomic::{AtomicI64, Ordering},
    };

    tokio::time::timeout(Duration::from_secs(180), async {
        let home = tempfile::tempdir().unwrap();
        let (relay, mut wire, _, listener) = TestRelay::reconnecting(|_| {}).await;
        let here = public(RUST_KEY);
        let peer = public(PEER_KEY);
        let clock = Arc::new(AtomicI64::new(1_000_000));
        let resident = ResidentPeers::start(
            home.path(),
            Roster {
                here: Some(here),
                main: Some(here),
                name: "Receiver".into(),
                members: vec![Member {
                    id: None,
                    key: peer,
                    address: Some(PEER_ADDRESS),
                    name: "Sender".into(),
                    kind: ComputerKind::Machine,
                }],
            },
            Some(relay),
            None,
            {
                let clock = clock.clone();
                Arc::new(move || clock.load(Ordering::Relaxed))
            },
        )
        .await
        .unwrap();
        assert_eq!(wire.moving().await, json!([]));

        // The older computer on the wire observes a move between the other two.
        let source = public([23; 32]);
        let path = home.path().join("run/moves/mov_report.json");
        let mut record = json!({
            "formatVersion":1, "id":"mov_report", "thing":"ses_report", "kind":"chat",
            "name":"Notes", "from":encode(&source), "to":encode(&here), "peer":encode(&source),
            "role":"to", "stage":"copying", "sessions":["ses_report"], "started":1_000_000,
            "size":100, "sent":10,
        });
        let save = |record: &Value| {
            files::write_atomic(&path, &serde_json::to_vec(record).unwrap()).unwrap()
        };
        save(&record);
        assert_eq!(wire.moving().await[0]["sent"], 10);

        record["sent"] = 50.into();
        save(&record);
        clock.store(1_059_999, Ordering::Relaxed);
        let check = Duration::from_millis(3500);
        assert!(
            tokio::time::timeout(check, wire.moving()).await.is_err(),
            "More bytes alone do not publish a move"
        );
        clock.store(1_060_000, Ordering::Relaxed);
        // The active publication is now a real elapsed-time deadline, not a
        // periodic round that notices a manually changed wall clock.
        wire.pass_alive(Duration::from_secs(60)).await;
        assert_eq!(wire.moving().await[0]["sent"], 50);

        let ask = json!({"at":1_060_001, "ask":"agents"});
        let bytes = Envelope(ask.as_object().unwrap().clone())
            .seal(&PEER_KEY, &here)
            .unwrap();
        wire.send(frames::relay_send(&PEER_ADDRESS, &bytes)).await;
        assert_eq!(wire.moving().await[0]["id"], "mov_report");

        record["stage"] = "switching".into();
        save(&record);
        assert_eq!(wire.moving().await[0]["stage"], "switching");
        files::remove_file_synced(&path).unwrap();
        assert_eq!(wire.moving().await, json!([]));
        clock.store(1_120_000, Ordering::Relaxed);
        assert!(
            tokio::time::timeout(check, wire.moving()).await.is_err(),
            "The clear is published once"
        );

        // A disconnected relay rejects the publication. Keeping the wall
        // clock steady distinguishes retrying it from a minute's refresh.
        let mut reader = resident.reader();
        drop(wire);
        while reader.view().relay_connected {
            reader.changed().await.unwrap();
        }
        record["stage"] = "copying".into();
        save(&record);
        tokio::time::sleep(check).await;
        let mut wire = TestRelay::accept(&listener, RUST_SECRET).await;
        assert_eq!(wire.moving().await[0]["stage"], "copying");

        drop(wire);
        while reader.view().relay_connected {
            reader.changed().await.unwrap();
        }
        files::remove_file_synced(&path).unwrap();
        tokio::time::sleep(check).await;
        let mut wire = TestRelay::accept(&listener, RUST_SECRET).await;
        assert_eq!(wire.moving().await, json!([]));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn a_saved_letter_retries_each_minute_until_its_recipient_replies() {
    use kuvo_engine::Engine;
    use kuvo_peers::{
        devices::Devices,
        directory::{Member, Roster},
        ownership::{Handle, SetupState},
        setup_lists::ResidentPeers,
    };
    use kuvo_store::files;
    use kuvo_wire::keys::{Host, encode};
    use serde_json::Value;
    use std::sync::{
        Arc,
        atomic::{AtomicI64, Ordering},
    };

    let home = tempfile::tempdir().unwrap();
    let run = home.path().join("run");
    let here = public(RUST_KEY);
    let peer = public(PEER_KEY);
    let other = public([23; 32]);
    let other_address = [7; 16];
    let clock = Arc::new(AtomicI64::new(1_000_000));
    let id = "ltr_waitingAgain";
    let pending = run.join(format!("outbox/sending/{id}.json"));
    let waiting = run.join(format!("replies/{id}.wait"));
    let reply = run.join(format!("replies/{id}.json"));
    let text = "😀".repeat(30_000);
    let letter =
        json!({"to":"ses_destination","peer":encode(&peer),"text":text,"at":1_000_000,"wait":true});
    files::write_atomic(&pending, &serde_json::to_vec(&letter).unwrap()).unwrap();
    files::write_atomic(&run.join(format!("replies/{id}.alive")), b"").unwrap();

    let (relay, mut wire, _) = TestRelay::welcome(|config| {
        config.peers.push(Host {
            key: other,
            address: other_address,
        })
    })
    .await;
    let mut resident = ResidentPeers::start(
        home.path(),
        Roster {
            here: Some(here),
            main: Some(here),
            name: "Source".into(),
            members: vec![
                Member {
                    id: None,
                    key: peer,
                    address: Some(PEER_ADDRESS),
                    name: "Recipient".into(),
                    kind: ComputerKind::Machine,
                },
                Member {
                    id: None,
                    key: other,
                    address: Some(other_address),
                    name: "Another computer".into(),
                    kind: ComputerKind::Machine,
                },
            ],
        },
        Some(relay),
        None,
        {
            let clock = clock.clone();
            Arc::new(move || clock.load(Ordering::Relaxed))
        },
    )
    .await
    .unwrap();
    let devices = Devices::load(home.path(), "Source".into(), ComputerKind::Machine)
        .await
        .unwrap()
        .devices;
    let ownership = Handle::new(
        resident.reader(),
        resident.relay_handle(),
        devices,
        SetupState::default,
    );
    let engine = Engine::new(
        home.path().to_owned(),
        Default::default())
    .unwrap();
    resident.attach_moves(engine, ownership).await.unwrap();
    let sealed = |fields: Value, key, address| {
        let bytes = Envelope(fields.as_object().unwrap().clone())
            .seal(&key, &here)
            .unwrap();
        frames::relay_send(&address, &bytes)
    };

    let first = tokio::time::timeout(Duration::from_secs(10), wire.mailed("letter"))
        .await
        .unwrap();
    assert_eq!(first["id"], id);
    assert_eq!(first["wait"], true);
    // (Its recipient hasn't said it puts letters together from parts: cut, and the cut said.)
    let (prefix, said) = first["text"].as_str().unwrap().split_once("\n\n[Cut short here: ").unwrap();
    assert!(text.starts_with(prefix) && !prefix.is_empty() && prefix.len() <= 24_000);
    assert!(said.ends_with("Ask its sender for the rest.]"));
    clock.store(1_059_000, Ordering::Relaxed);
    assert!(
        tokio::time::timeout(Duration::from_secs(4), wire.mailed("letter"))
            .await
            .is_err()
    );
    wire.send(sealed(json!({"at":1_059_000,"delivered":{"id":id,"ok":false,"why":"The engine is restarting.","retry":true}}), PEER_KEY, PEER_ADDRESS)).await;
    wire.send(sealed(
        json!({"at":1_059_000,"delivered":{"id":id,"ok":true}}),
        [23; 32],
        other_address,
    ))
    .await;
    clock.store(1_061_000, Ordering::Relaxed);
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(58)).await;
    tokio::time::resume();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(6), wire.mailed("letter"))
            .await
            .unwrap(),
        first
    );
    assert!(pending.exists());
    assert!(!waiting.exists());

    wire.send(vec![0]).await;
    clock.store(1_122_000, Ordering::Relaxed);
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(61)).await;
    tokio::time::resume();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(6), wire.mailed("letter"))
            .await
            .unwrap(),
        first
    );
    wire.send(sealed(
        json!({"at":1_122_000,"delivered":{"id":id,"ok":true}}),
        PEER_KEY,
        PEER_ADDRESS,
    ))
    .await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while !waiting.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(!pending.exists());
    assert!(!reply.exists());
    wire.send(sealed(json!({"at":1_122_000,"letter":{"id":"ltr_answerAfterRetries","from":"ses_destination","to":"ses_source","text":"Done.","answers":id,"at":1_122_000}}), PEER_KEY, PEER_ADDRESS)).await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while !reply.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let answer: Value = serde_json::from_slice(&std::fs::read(reply).unwrap()).unwrap();
    assert_eq!(answer["text"], "Done.");
    assert!(!waiting.exists());

    let unheard = "ltr_beforeReceipt";
    let pending = run.join(format!("outbox/sending/{unheard}.json"));
    let reply = run.join(format!("replies/{unheard}.json"));
    let waiting = run.join(format!("replies/{unheard}.wait"));
    files::write_atomic(&pending, &serde_json::to_vec(&letter).unwrap()).unwrap();
    files::write_atomic(&run.join(format!("replies/{unheard}.alive")), b"").unwrap();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(6), wire.mailed("letter"))
            .await
            .unwrap()["id"],
        unheard
    );
    wire.send(sealed(json!({"at":1_122_000,"letter":{"id":"ltr_answerWithoutReceipt","from":"ses_destination","to":"ses_source","text":"Done without a receipt.","answers":unheard,"at":1_122_000}}), PEER_KEY, PEER_ADDRESS)).await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while !reply.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let answer: Value = serde_json::from_slice(&std::fs::read(reply).unwrap()).unwrap();
    assert_eq!(answer["text"], "Done without a receipt.");
    assert!(!pending.exists());
    assert!(!waiting.exists());
}

#[tokio::test]
async fn incomplete_and_complete_copies_wait_on_different_deadlines() {
    use kuvo_engine::Engine;
    use kuvo_peers::{
        devices::Devices,
        directory::{Member, Roster},
        ownership::{Handle, SetupState},
        setup_lists::ResidentPeers,
    };
    use kuvo_store::files;
    use kuvo_wire::keys::encode;
    use serde_json::Value;
    use std::sync::{
        Arc,
        atomic::{AtomicI64, Ordering},
    };

    fn waiting(moves: &Value, id: &str) -> bool {
        moves
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == id)
            .unwrap()["waiting"]
            == true
    }

    tokio::time::timeout(Duration::from_secs(300), async {
        let home = tempfile::tempdir().unwrap();
        // Leave Connected in the queue for the resident: a connected peer's
        // real announcement now starts from that event, not a periodic scan.
        // Keep observing notices on PEER_ADDRESS while the participant
        // on a different connection falls silent and comes back.
        let source = [23; 32];
        let address = [37; 16];
        let (relay, mut wire, _) = TestRelay::welcome(|config| {
            config.peers.push(Host { key: public(source), address });
        }).await;
        let here = public(RUST_KEY);
        let peer = public(source);
        let clock = Arc::new(AtomicI64::new(1_000_000));
        let folder = home.path().join("run/moves");
        let hash = encode(&[9; 32]);
        for (id, complete) in [("mov_partial", false), ("mov_complete", true)] {
            let kept = json!({
                "formatVersion": 1, "id": id, "kind": "chat", "thing": "ses_notice", "name": id,
                "from": encode(&peer), "to": encode(&here), "peer": encode(&peer),
                "role": "to", "stage": "copying", "sessions": ["ses_notice"], "started": 1_000_000,
                "complete": complete, "setUpAt": complete.then_some(1_000_000), "generation": 1, "hash": hash,
            });
            files::write_atomic(&folder.join(format!("{id}.json")), &serde_json::to_vec(&kept).unwrap())
                .unwrap();
        }
        let mut resident = ResidentPeers::start(
            home.path(),
            Roster {
                here: Some(here),
                main: Some(here),
                name: "Receiver".into(),
                members: vec![Member {
                    id: None,
                    key: public(PEER_KEY),
                    address: Some(PEER_ADDRESS),
                    name: "Observer".into(),
                    kind: ComputerKind::Machine,
                }, Member {
                    id: None,
                    key: peer,
                    address: Some(address),
                    name: "Sender".into(),
                    kind: ComputerKind::Machine,
                }],
            },
            Some(relay),
            None,
            {
                let clock = clock.clone();
                Arc::new(move || clock.load(Ordering::Relaxed))
            },
        )
        .await
        .unwrap();
        let devices = Devices::load(home.path(), "Receiver".into(), ComputerKind::Machine)
            .await
            .unwrap()
            .devices;
        let owner = Handle::new(resident.reader(), resident.relay_handle(), devices, SetupState::default);
        let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap();
        resident.attach_moves(engine, owner).await.unwrap();

        let initial = tokio::time::timeout(Duration::from_secs(8), wire.moving())
            .await
            .unwrap();
        assert!(!waiting(&initial, "mov_partial"));
        assert!(!waiting(&initial, "mov_complete"));
        // Keep the relay connection alive. Only this move's peer is quiet.
        clock.store(1_060_000, Ordering::Relaxed);
       
        wire.pass_alive(Duration::from_secs(60)).await;
        assert!(!waiting(&wire.moving().await, "mov_partial"));

        clock.store(1_120_000, Ordering::Relaxed);
       
        wire.pass_alive(Duration::from_secs(60)).await;
        let partial_waiting = loop {
            let seen = wire.moving().await;
            if waiting(&seen, "mov_partial") {
                break seen;
            }
        };
        assert!(!waiting(&partial_waiting, "mov_complete"));

        clock.store(1_180_000, Ordering::Relaxed);
       
        wire.pass_alive(Duration::from_secs(60)).await;
        let both = loop {
            let seen = wire.moving().await;
            if waiting(&seen, "mov_complete") {
                break seen;
            }
        };
        assert!(waiting(&both, "mov_partial"));
        let heard = json!({"at": 1_180_000, "move": {
            "id":"mov_partial", "op":"working", "generation":1, "hash":hash,
        }});
        let bytes = Envelope(heard.as_object().unwrap().clone())
            .seal(&source, &here).unwrap();
        wire.send(frames::relay_send(&address, &bytes)).await;
        let heard_again = loop {
            let seen = wire.moving().await;
            if !waiting(&seen, "mov_partial") {
                break seen;
            }
        };
        assert!(waiting(&heard_again, "mov_complete"));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn switch_retry_survives_wall_clock_changes() {
    use kuvo_engine::Engine;
    use kuvo_peers::{
        devices::Devices,
        directory::{Member, Roster},
        ownership::{Handle, SetupState},
        setup_lists::ResidentPeers,
    };
    use kuvo_store::files;
    use kuvo_wire::keys::encode;
    use serde_json::Value;
    use std::sync::{
        Arc,
        atomic::{AtomicI64, Ordering},
    };

    tokio::time::timeout(Duration::from_secs(20 * 60), async {
        let home = tempfile::tempdir().unwrap();
        // The resident reads the relay's welcome itself, as when serving starts.
        let (relay, mut wire, _) = TestRelay::welcome(|_| {}).await;
        let here = public(RUST_KEY);
        let peer = public(PEER_KEY);
        let clock = Arc::new(AtomicI64::new(1_000_000));
        let id = "mov_clockSwitch";
        let session = "ses_clockSwitch";
        let hash = encode(&[13; 32]);
        let journal = home.path().join(format!("run/moves/{id}.json"));
        let wake = home.path().join("wakes").join(session);
        let database = kuvo_store::wakes::Database::of(home.path());
        let taken = kuvo_store::wakes::from_files::take_in(home.path(), 1).unwrap();
        kuvo_store::wakes::from_files::settle(home.path(), 1, &taken).unwrap();
        database.write(|tables| tables.put_place(&kuvo_store::wakes::Place {
            id: session.into(), session: Some(session.into()), hold: Some(format!("moving:{id}")), ..Default::default()
        })).unwrap();
        let held = || database.read(|tables| tables.place(session)).unwrap().unwrap().hold.is_some();
        let saved = json!({
            "formatVersion": 1, "id": id, "kind": "chat", "thing": session,
            "name": "Clock switch", "from": encode(&here), "to": encode(&peer), "peer": encode(&peer),
            "role": "from", "stage": "switching", "step": "switch", "sessions": [session],
            "started": 920_000, "switchSince": 950_000, "sentAt": 1_050_000, "generation": 1, "hash": hash,
            "folder":wake,
        });
        files::write_atomic(&journal, &serde_json::to_vec(&saved).unwrap()).unwrap();
        let mut resident = ResidentPeers::start(
            home.path(),
            Roster {
                here: Some(here),
                main: Some(here),
                name: "Source".into(),
                members: vec![Member {
                    id: None,
                    key: peer,
                    address: Some(PEER_ADDRESS),
                    name: "Destination".into(),
                    kind: ComputerKind::Machine,
                }],
            },
            Some(relay),
            None,
            {
                let clock = clock.clone();
                Arc::new(move || clock.load(Ordering::Relaxed))
            },
        )
        .await
        .unwrap();
        let devices = Devices::load(home.path(), "Source".into(), ComputerKind::Machine)
            .await
            .unwrap()
            .devices;
        let owner = Handle::new(resident.reader(), resident.relay_handle(), devices, SetupState::default);
        let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap();
        resident.attach_moves(engine, owner).await.unwrap();

        let first = wire.move_step("switch").await;
        assert_eq!(first["id"], id);
        assert_eq!(first["hash"], hash);
        assert_eq!(first["generation"], 1);
        let sent_at = || serde_json::from_slice::<Value>(&std::fs::read(&journal).unwrap()).unwrap()["sentAt"].clone();
        assert_eq!(sent_at(), 1_000_000);

        clock.store(1_000_001, Ordering::Relaxed);
        assert!(tokio::time::timeout(Duration::from_secs(10), wire.move_step("switch")).await.is_err());
        assert_eq!(sent_at(), 1_000_000);
        wire.pass_alive(Duration::from_secs(52)).await;
        assert_eq!(wire.move_step("switch").await, first);
        assert_eq!(sent_at(), 1_000_001);
        assert!(tokio::time::timeout(Duration::from_secs(1), wire.move_step("switch")).await.is_err());

        clock.store(990_000, Ordering::Relaxed);
        // The injected clock changed; wake the actual driver watch rather
        // than expecting a periodic move scan to discover the change.
        std::fs::write(home.path().join("run/test-setup-clock.json"), br#"{"offset":-10001}"#).unwrap();
        wire.send(vec![0]).await;
        assert_eq!(tokio::time::timeout(Duration::from_secs(6), wire.move_step("switch")).await.unwrap(), first);
        assert_eq!(sent_at(), 990_000);

        let proof = |generation, never_switched| {
            let envelope = json!({"at": clock.load(Ordering::Relaxed), "move": {
                "id":id, "op":"dropped", "generation":generation, "hash":hash, "neverSwitched":never_switched,
            }});
            let bytes = Envelope(envelope.as_object().unwrap().clone()).seal(&PEER_KEY, &here).unwrap();
            frames::relay_send(&PEER_ADDRESS, &bytes)
        };
        for minute in 1..=11 {
            clock.store(990_000 + minute * 61_000, Ordering::Relaxed);
            wire.pass_alive(Duration::from_secs(61)).await;
            assert_eq!(tokio::time::timeout(WHOLE_TEST, wire.next_move()).await.unwrap(), first);
            assert!(journal.exists());
            assert!(held());
        }
        wire.send(proof(2, true)).await;
        wire.send(proof(1, false)).await;
        wire.pass_alive(Duration::from_secs(61)).await;
        assert_eq!(tokio::time::timeout(WHOLE_TEST, wire.next_move()).await.unwrap(), first);
        assert!(held());
        wire.send(proof(1, true)).await;
        tokio::time::timeout(WHOLE_TEST, async {
            while journal.exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }).await.unwrap();
        assert!(!held());
        let failed: Value = serde_json::from_slice(&std::fs::read(home.path().join(format!("run/moves/{id}.outcome.json"))).unwrap()).unwrap();
        assert_eq!(failed["status"], 409);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn polling_marketplace_connections_does_not_exhaust_the_sign_in_lane() {
    use kuvo_peers::{
        directory::{Member, Roster},
        memory_read::{Answer, Handle},
        setup_lists::ResidentPeers,
    };
    use std::sync::Arc;
    let home = tempfile::tempdir().unwrap();
    let here = public(RUST_KEY);
    let peer = public(PEER_KEY);
    let (relay, mut wire, _) = TestRelay::welcome(|_| {}).await;
    let resident = ResidentPeers::start(home.path(), Roster {
        here: Some(here), main: Some(here), name: "Desk".into(),
        members: vec![Member { id: None, key: peer, address: Some(PEER_ADDRESS), name: "Studio".into(), kind: ComputerKind::Machine }],
    }, Some(relay), None, Arc::new(|| 12)).await.unwrap();
    let handle = Handle::new(resident.reader(), resident.relay_handle(), || Some("fixture-setup".into()));
    let task = handle.serve(|_, read| async move {
        Answer { status: 200, value: json!({"item":read.item}) }
    }).unwrap();
    // A computer polls during the away grace of another computer. At least
    // two thousand distinct reads must not displace the subsequent sign-in.
    // Move the clock between batches rather than waiting a real minute.
    async fn acted(wire: &mut TestRelay) -> serde_json::Value {
        loop {
            let frame = wire.binary().await;
            if frame.get(1..17) == Some(keys::address_of(&RUST_SECRET).as_slice()) {
                // The real relay echoes the enclosing delivery fences.
                if frame[17..].starts_with(b"kuvo-fence:") {
                    wire.send(frame).await;
                }
                continue;
            }
            if frame.get(1..17) != Some(PEER_ADDRESS.as_slice()) { continue; }
            if let Some((Kind::Mail, _, sealed)) = frames::read_frame(&frame[17..]) {
                let mail = Envelope::open(sealed, &PEER_KEY, &public(RUST_KEY)).unwrap();
                if let Some(reply) = mail.0.get("workQueue").and_then(|queue| queue.get("acted")) {
                    return reply.clone();
                }
            }
        }
    }
    for batch in 0..5 {
        for i in 0..400 {
            let id = format!("wqa_{:016x}", batch * 400 + i);
            let item = "app-connection/remote-connection/example";
            let packet = json!({"workQueue":{"memory":true,"act":{"id":id,"at":12,"method":"POST","area":"marketplace","item":item}},"at":12});
            let mail = Envelope(packet.as_object().unwrap().clone()).seal(&PEER_KEY, &here).unwrap();
            wire.send(frames::relay_send(&PEER_ADDRESS, &mail)).await;
            let reply = tokio::time::timeout(Duration::from_secs(5), acted(&mut wire)).await.unwrap();
            assert_eq!(reply, json!({"id":id,"status":200,"value":{"item":item}}));
        }
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(5)).await;
        tokio::time::resume();
    }
    let id = "wqa_ffffffffffffffff";
    let item = "app-connection/remote-start/example";
    let packet = json!({"workQueue":{"memory":true,"act":{"id":id,"at":12,"method":"POST","area":"marketplace","item":item}},"at":12});
    let mail = Envelope(packet.as_object().unwrap().clone()).seal(&PEER_KEY, &here).unwrap();
    wire.send(frames::relay_send(&PEER_ADDRESS, &mail)).await;
    let reply = tokio::time::timeout(Duration::from_secs(5), acted(&mut wire)).await.expect("Desk must still answer the sign-in");
    assert_eq!(reply, json!({"id":id,"status":200,"value":{"item":item}}));
    task.abort();
    let _ = task.await;
}

#[tokio::test]
async fn away_computers_skip_list_retries_and_exchange_edits_on_return() {
    use kuvo_peers::{directory::{Member, Roster}, lists::Local, setup_lists::ResidentPeers};
    use std::sync::{Arc, atomic::{AtomicI64, Ordering}};

    let now = Arc::new(AtomicI64::new(1_000_000));
    let start = |name: &'static str, other: &'static str| {
        let now = now.clone();
        async move {
            let home = tempfile::tempdir().unwrap();
            let (relay, wire, _) = TestRelay::welcome(|_| {}).await;
            let resident = ResidentPeers::start(home.path(), Roster {
                here: Some(public(RUST_KEY)), main: Some(public(RUST_KEY)), name: name.into(),
                members: vec![Member { id: None, key: public(PEER_KEY), address: Some(PEER_ADDRESS), name: other.into(), kind: ComputerKind::Machine }],
            }, Some(relay), None, Arc::new(move || now.load(Ordering::SeqCst))).await.unwrap();
            (home, resident, wire)
        }
    };
    let edit = |id: &str| Local {
        list: Some(serde_json::from_value(json!({
            "epoch":"e","seq":2,"projects":{},"gone":{},"needsYou":[],
            "sessions":{(id):{"facts":{"kind":"chat","directory":"/scratch","created":1,"updated":1},"place":"bridge"}}
        })).unwrap()),
        bots: Some(Default::default()),
        ..Local::default()
    };
    // Each fixture uses the same independent key pair. Re-seal the other resident's mail.
    let deliver = |fields: serde_json::Value| frames::relay_send(&PEER_ADDRESS,
        &Envelope(fields.as_object().unwrap().clone()).seal(&PEER_KEY, &public(RUST_KEY)).unwrap());
    async fn until_probe(wire: &mut TestRelay) -> usize {
        let mut copies = 0;
        loop {
            let (_, _, body) = wire.frame().await;
            let mail = Envelope::open(&body, &PEER_KEY, &public(RUST_KEY)).unwrap();
            if mail.0.contains_key("ask") { return copies; }
            if mail.0.contains_key("setupLists") || mail.0.contains_key("setupListsDelta") {
                copies += 1;
            }
        }
    }
    tokio::time::timeout(Duration::from_secs(10), async {
        let (_ha, a, mut wa) = start("A", "B").await;
        let (_hb, b, mut wb) = start("B", "A").await;
        let first_a = wa.mailed("agents").await;
        let first_b = wb.mailed("agents").await;
        for (resident, wire, other, old) in [
            (&a, &mut wa, first_b, "ses_a"), (&b, &mut wb, first_a, "ses_b")
        ] {
            let mut reader = resident.reader();
            wire.send(deliver(json!({"agents":other,"ask":"agents","at":1000000}))).await;
            wire.mailed("agents").await;
            resident.local(edit(old)).await;
            wire.mailed("setupListsCheck").await;
            // The relay couldn't deliver this. Its answer will never arrive.
            wire.send([&[3][..], &PEER_ADDRESS].concat()).await;
            while !reader.view().away(&public(PEER_KEY)) { reader.changed().await.unwrap(); }
        }
        for minute in 1..=3 {
            now.fetch_add(60_001, Ordering::SeqCst);
            for (resident, wire, id) in [(&a, &mut wa, "ses_left"), (&b, &mut wb, "ses_right")] {
                resident.local(edit(id)).await;
                resident.refresh_after_wake().await;
                assert_eq!(until_probe(wire).await, 0, "minute {minute}");
            }
        }
        for wire in [&mut wa, &mut wb] {
            wire.send(deliver(json!({"at":1200000,"ask":"agents"}))).await;
        }
        let left = wa.mailed("setupLists").await;
        let right = wb.mailed("setupLists").await;
        for (wire, resident, copy, expected) in [
            (&mut wa, &a, right, "ses_right"), (&mut wb, &b, left, "ses_left")
        ] {
            let mut reader = resident.reader();
            wire.send(deliver(json!({"at":1200000,"setupLists":copy}))).await;
            assert_eq!(wire.mailed("setupListsAck").await, copy["at"]);
            while reader.view().peer_sessions(&public(PEER_KEY)).is_none() { reader.changed().await.unwrap(); }
            let view = reader.view();
            let rows = view.peer_sessions(&public(PEER_KEY)).unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].id, expected);
        }
    }).await.unwrap();
}

#[tokio::test]
async fn reconnect_reuses_acknowledged_lists_and_checks_the_directory_revision() {
    use kuvo_peers::{directory::{Member, Roster}, lists::Local, setup_lists::ResidentPeers};
    use std::sync::Arc;

    let home = tempfile::tempdir().unwrap();
    let (relay, mut wire, _) = TestRelay::welcome(|_| {}).await;
    let resident = ResidentPeers::start(home.path(), Roster {
        here: Some(public(RUST_KEY)), main: Some(public(RUST_KEY)), name: "Studio".into(),
        members: vec![Member { id: None, key: public(PEER_KEY), address: Some(PEER_ADDRESS), name: "Lab".into(), kind: ComputerKind::Machine }],
    }, Some(relay), None, Arc::new(|| 1_000_000)).await.unwrap();
    let deliver = |fields: serde_json::Value| frames::relay_send(&PEER_ADDRESS,
        &Envelope(fields.as_object().unwrap().clone()).seal(&PEER_KEY, &public(RUST_KEY)).unwrap());
    let edit = |seq| Local {
        list: Some(serde_json::from_value(json!({
            "epoch":"e","seq":seq,"projects":{},"gone":{},"needsYou":[],
            "sessions": {
                "ses_a":{"facts":{"kind":"chat","directory":"/scratch","created":1,"updated":seq},"place":"bridge"},
                "ses_b":{"facts":{"kind":"chat","directory":"/scratch","created":1,"updated":1},"place":"bridge"}
            }
        })).unwrap()),
        bots: Some(Default::default()),
        ..Default::default()
    };
    tokio::time::timeout(Duration::from_secs(10), async {
        wire.mailed("agents").await;
        resident.local(edit(1)).await;
        wire.send(deliver(json!({"at":1,"ask":"agents","agents":{"at":1,"list":[],
            "features":["line.setup-lists","bots.peer-activity","line.setup-list-deltas","line.agents-revision"]}}))).await;
        let full = wire.mailed("setupLists").await;
        assert_eq!(full["sessions"].as_array().unwrap().len(), 2);
        wire.send(deliver(json!({"setupListsAck":full["at"]}))).await;
        let mut reader = resident.reader();
        wire.send([&[3][..], &PEER_ADDRESS].concat()).await;
        while !reader.view().away(&public(PEER_KEY)) { reader.changed().await.unwrap(); }
        resident.local(edit(2)).await;
        wire.send(deliver(json!({"at":2,"ask":"agents"}))).await;
        let patch = loop {
            let (_, _, body) = wire.frame().await;
            let mail = Envelope::open(&body, &PEER_KEY, &public(RUST_KEY)).unwrap();
            assert!(!mail.0.contains_key("setupLists"));
            if let Some(delta) = mail.0.get("setupListsDelta") { break delta.clone(); }
        };
        assert_eq!(patch["base"], full["at"]);
        assert_eq!(patch["sessions"].as_array().unwrap().len(), 1);
        assert_eq!(patch["sessions"][0]["id"], "ses_a");
        wire.send(deliver(json!({"at":3,"setupListsAck":patch["at"],"ask":"agents"}))).await;
        let mut checks = 0;
        loop {
            let (_, _, body) = wire.frame().await;
            let mail = Envelope::open(&body, &PEER_KEY, &public(RUST_KEY)).unwrap();
            assert!(!mail.0.contains_key("agents"));
            checks += usize::from(mail.0.contains_key("agentsAt"));
            if let Some(delta) = mail.0.get("setupListsDelta") {
                assert_eq!(delta["base"], patch["at"]);
                assert!(delta.get("sessions").is_none());
                break;
            }
        }
        assert_eq!(checks, 1);
        wire.send(deliver(json!({"at":4,"setupListsAck":0,"ask":"agentsFull"}))).await;
        wire.mailed("agents").await;
        assert_eq!(wire.mailed("setupLists").await["sessions"].as_array().unwrap().len(), 2);
        // A rollback advertises only whole lists.
        wire.send(deliver(json!({"at":5,"ask":"agents","agents":{"at":5,"list":[],"features":["line.setup-lists"]}}))).await;
        wire.mailed("agents").await;
        let old = wire.mailed("setupLists").await;
        assert_eq!(old["sessions"].as_array().unwrap().len(), 2);
        assert_eq!(old["sessions"][0]["facts"]["updated"], 2);
    }).await.unwrap();
}

mod reconnect {
    use super::*;
    use kuvo_peers::{directory::{Member, Roster}, lists::Local, setup_lists::ResidentPeers};
    use serde_json::Value;
    use std::{path::Path, sync::{Arc, atomic::{AtomicI64, Ordering}}};

    // Forward the publisher's actual encrypted messages through a test relay,
    // re-sealed as the other computer. Only forward the replies selected by each test.
    async fn start(home: &Path, now: Arc<AtomicI64>) -> (ResidentPeers, TestRelay) {
        let (relay, mut wire, _) = TestRelay::welcome(|_| {}).await;
        let resident = ResidentPeers::start(home, Roster {
            here: Some(public(RUST_KEY)), main: Some(public(RUST_KEY)), name: "Studio".into(),
            members: vec![Member { id: None, key: public(PEER_KEY), address: Some(PEER_ADDRESS),
                name: "Lab".into(), kind: ComputerKind::Machine }],
        }, Some(relay), None, Arc::new(move || now.load(Ordering::SeqCst))).await.unwrap();
        wire.mailed("agents").await;
        (resident, wire)
    }

    /// Mail of a computer whose version doesn't number it yet, also when it sends back what it got.
    fn mail(mut fields: Value) -> Vec<u8> {
        fields.as_object_mut().unwrap().remove("n");
        frames::relay_send(&PEER_ADDRESS, &Envelope(fields.as_object().unwrap().clone())
            .seal(&PEER_KEY, &public(RUST_KEY)).unwrap())
    }

    fn edit(id: &str, seq: usize) -> Local {
        Local {
            list: Some(serde_json::from_value(json!({
                "epoch":"e","seq":seq,"projects":{},"gone":{},"needsYou":[],
                "sessions":{(id):{"facts":{"kind":"chat","directory":"/scratch","created":1,"updated":seq},"place":"bridge"}}
            })).unwrap()),
            bots: Some(Default::default()),
            ..Local::default()
        }
    }

    /// Taken in before anything else comes: what's on its way from the relay could be read first.
    async fn no_archives(resident: &ResidentPeers) {
        resident.archives(kuvo_peers::setup_lists::Archives { groups: vec![] }).await;
        resident.local(Local::default()).await;
    }

    async fn seed(resident: &ResidentPeers, wire: &mut TestRelay) -> Value {
        resident.local(edit("ses_initial", 1)).await;
        wire.send(mail(json!({"at":1,"ask":"agents","agents":{"at":1,"list":[],
            "features":["line.setup-lists","bots.peer-activity","line.setup-list-deltas","line.agents-revision"]}}))).await;
        wire.mailed("setupLists").await
    }

    async fn expect(resident: &ResidentPeers, id: &str) {
        let mut reader = resident.reader();
        while reader.view().peer_sessions(&public(PEER_KEY)).is_none_or(|rows| !rows.iter().any(|r| r.id == id)) {
            reader.changed().await.unwrap();
        }
        assert_eq!(reader.view().peer_sessions(&public(PEER_KEY)).unwrap().len(), 1);
    }

    async fn next_list(wire: &mut TestRelay) -> Value {
        loop {
            let (_, _, body) = wire.frame().await;
            let mail = Envelope::open(&body, &PEER_KEY, &public(RUST_KEY)).unwrap();
            for field in ["setupLists", "setupListsDelta"] {
                if let Some(value) = mail.0.get(field) { return json!({(field):value}); }
            }
        }
    }

    async fn minute(wire: &mut TestRelay, clock: &AtomicI64) {
        clock.fetch_add(60_001, Ordering::SeqCst);
        wire.pass_alive(Duration::from_secs(60)).await;
    }

    #[tokio::test]
    async fn older_delta_reader_receives_an_empty_delta_every_minute() {
        tokio::time::timeout(Duration::from_secs(200), async {
            let home = tempfile::tempdir().unwrap();
            let clock = Arc::new(AtomicI64::new(1_000_000));
            let (resident, mut wire) = start(home.path(), clock.clone()).await;
            let mut base = seed(&resident, &mut wire).await;
            for _ in 0..3 {
                // Echo each revision. Its ACK fences processing our ACK before advancing time.
                let field = if base.get("base").is_some() { "setupListsDelta" } else { "setupLists" };
                wire.send(mail(json!({(field):base,"setupListsAck":base["at"]}))).await;
                assert_eq!(wire.mailed("setupListsAck").await, base["at"]);
                minute(&mut wire, &clock).await;
                let delta = wire.mailed("setupListsDelta").await;
                assert_eq!(delta, json!({"base":base["at"],"at":clock.load(Ordering::SeqCst)}));
                base = delta;
            }
        }).await.unwrap();
    }

    #[tokio::test]
    async fn oversized_activity_cannot_block_the_document_check() {
        tokio::time::timeout(Duration::from_secs(80), async {
            let home = tempfile::tempdir().unwrap();
            let clock = Arc::new(AtomicI64::new(1_000_000));
            let (resident, mut wire) = start(home.path(), clock.clone()).await;
            resident.local(Local {
                list: Some(serde_json::from_value(json!({
                    "epoch":"e","seq":1,"projects":{},"gone":{},"needsYou":[],
                    "sessions":{"ses_large":{"place":"bridge","facts":{
                        "kind":"chat","directory":"/scratch","created":1,"updated":1,
                        "running":true,"title":"x".repeat(kuvo_wire::mail::MAX_PLAINTEXT)
                    }}}
                })).unwrap()),
                ..Local::default()
            }).await;
            wire.send(mail(json!({"ask":"agents","agents":{"at":1,"list":[],
                "features":["notices.retained","line.activity-revisions"]}}))).await;
            wire.mailed("noticeMarks").await;
            resident.reader().confirm_documents(Some("revision".into()));
            minute(&mut wire, &clock).await;
            assert_eq!(wire.mailed("docs").await, json!({"same":"revision"}));
        }).await.unwrap();
    }

    // The copy protocol is shared by Library, archives and signed replicas.
    // Exercise disjoint edits, removal, reorder and the missing-base path.
    #[test]
    fn three_edits_to_a_large_copy_require_only_the_changed_rows() {
        use kuvo_peers::copy_delta;
        let mut rows: Vec<_> = (0..600).map(|i| json!({
            "id":i, "title":format!("File {i} }} 📖"), "menu":{"name":"open","details":"A".repeat(300)}
        })).collect();
        let before = serde_json::to_vec(&rows).unwrap();
        rows[100]["title"] = json!("Revised title");
        rows.remove(300);
        rows.swap(15, 500);
        let after = serde_json::to_vec(&rows).unwrap();
        let patch = copy_delta::between(&before, &after).unwrap();
        assert!(serde_json::to_vec(&patch).unwrap().len() < 2000);
        assert_eq!(copy_delta::apply(&before, patch.clone()).unwrap(), after);
        assert!(copy_delta::apply(&after, patch.clone()).is_none());
        let mut damaged = patch;
        damaged["pieces"][0] = json!([0, 1]);
        assert!(copy_delta::apply(&before, damaged).is_none());
    }

    /// What's at work stands beside thousands of bytes of features, and one more conversation
    /// moves every digest after its own.
    #[test]
    fn a_field_that_changed_goes_without_what_stands_beside_it() {
        use kuvo_peers::copy_delta;
        let features: Vec<_> = (0..400).map(|n| format!("feature.number-{n}")).collect();
        let owns: Vec<_> = (0..3000).map(|n| format!("{:08x}", n * 2_654_435_761_u64 % 4_294_967_291)).collect();
        let copy = |working: usize, owns: &[String], title: &str| serde_json::to_vec(&json!({
            "list": [{"session":"ses_a","name":title}], "owns": owns.concat(), "features": features,
            "computer": {"working": working, "atWork": vec![json!({"id":"ses_a","title":title}); working], "waiting": 0},
        })).unwrap();
        let size = |before: &[u8], after: &[u8]| {
            let patch = copy_delta::between(before, after).unwrap();
            assert_eq!(copy_delta::apply(before, patch.clone()).unwrap(), after);
            serde_json::to_vec(&patch).unwrap().len()
        };
        let before = copy(0, &owns, "Booking 📖 page");
        assert!(size(&before, &copy(1, &owns, "Booking 📖 page")) < 300);
        assert!(size(&copy(1, &owns, "Booking 📖 page"), &before) < 300);
        let mut more = owns.clone();
        more.insert(1200, "0badcafe".into());
        assert!(size(&before, &copy(0, &more, "Booking 📖 page")) < 300);
        more.remove(2400);
        assert!(size(&before, &copy(2, &more, "Booking 📕 page")) < 25_000);
        // (Two characters whose bytes begin alike.)
        assert!(size(&before, &copy(0, &owns, "Booking 📕 page")) < 300);
    }

    #[tokio::test]
    async fn a_returning_peer_checks_its_copies_and_recovers_only_the_missing_archive() {
        tokio::time::timeout(WHOLE_TEST, async {
            let home = tempfile::tempdir().unwrap();
            let clock = Arc::new(AtomicI64::new(1_000_000));
            let (resident, mut wire) = start(home.path(), clock.clone()).await;
            no_archives(&resident).await;
            wire.send(mail(json!({"ask":"agents","agents":{"at":1,"list":[],
                "features":["line.merged-archives","line.merged-notices",
                            "notices.retained","line.activity-revisions"]}}))).await;
            let archive = wire.mailed("archiveCopy").await;
            let notices = wire.mailed("noticeCopy").await;
            let marks = wire.mailed("noticeMarks").await;
            wire.mailed("activity").await;
            let mut reader = resident.reader();
            wire.send([&[3][..], &PEER_ADDRESS].concat()).await;
            while !reader.view().away(&public(PEER_KEY)) { reader.changed().await.unwrap(); }
            clock.fetch_add(1000, Ordering::SeqCst);
            for ask in ["agents", "archive"] {
                wire.send(mail(json!({"ask":ask}))).await;
                let mut received = json!({});
                while received["activity"].is_null() {
                    let (_, _, body) = wire.frame().await;
                    received.as_object_mut().unwrap().extend(
                        Envelope::open(&body, &PEER_KEY, &public(RUST_KEY)).unwrap().0);
                }
                if ask == "agents" {
                    assert!(received["archiveCopy"].is_null(), "{received}");
                    assert_eq!(received["archiveAt"], archive["at"]);
                } else {
                    assert_eq!(received["archiveCopy"]["groups"], json!([]));
                }
                assert!(received["noticeCopy"].is_null() && received["noticeMarks"].is_null());
                assert_eq!(received["noticeAt"], notices["at"]);
                assert_eq!(received["noticeMarksAt"], marks["at"]);
            }
        }).await.unwrap();
    }

    #[tokio::test]
    async fn idle_activity_confirms_copies_and_a_missing_revision_recovers() {
        tokio::time::timeout(Duration::from_secs(200), async {
            let home = tempfile::tempdir().unwrap();
            let clock = Arc::new(AtomicI64::new(1_000_000));
            let (resident, mut wire) = start(home.path(), clock.clone()).await;
            no_archives(&resident).await;
            wire.send(mail(json!({"ask":"agents","agents":{"at":1,"list":[],
                "features":["line.merged-archives","line.archive-revision","line.merged-notices",
                            "notices.retained","line.activity-revisions"]}}))).await;
            wire.mailed("agents").await;
            let mut copies = json!({});
            while ["activity","archiveCopy","noticeCopy","noticeMarks"].iter().any(|key| copies[*key].is_null()) {
                let (_, _, body) = wire.frame().await;
                copies.as_object_mut().unwrap().extend(Envelope::open(&body, &PEER_KEY, &public(RUST_KEY)).unwrap().0);
            }
            wire.send(mail(copies.clone())).await;
            resident.reader().confirm_documents(Some("revision".into()));
            resident.reader().confirm_queue(Some(kuvo_peers::setup_lists::QueueRevision {
                check: "checked".into(), members: [public(PEER_KEY)].into(),
            }));
            for _ in 0..2 {
                minute(&mut wire, &clock).await;
                loop {
                    let sent = tokio::time::timeout(Duration::from_secs(5), wire.binary()).await.unwrap();
                    if sent.get(1..17) != Some(PEER_ADDRESS.as_slice()) { continue; }
                    let Some((Kind::Mail, _, body)) = frames::read_frame(&sent[17..]) else { continue };
                    let fields = Value::Object(Envelope::open(body, &PEER_KEY, &public(RUST_KEY)).unwrap().0);
                    if fields.get("moving").is_some() { continue; }
                    assert!(fields.get("archiveCopy").is_none() && fields.get("noticeMarks").is_none()
                        && fields.get("noticeCopy").is_none() && fields.get("ask").is_none(), "{fields}");
                    assert_eq!(fields["activity"], json!({"same":copies["activity"]["at"]}), "{fields}");
                    assert_eq!(fields["docs"], json!({"same":"revision"}));
                    assert_eq!(fields["workQueue"], json!({"check":"checked"}));
                    assert_eq!(fields["archiveAt"], copies["archiveCopy"]["at"]);
                    assert_eq!(fields["noticeAt"], copies["noticeCopy"]["at"]);
                    assert_eq!(fields["noticeMarksAt"], copies["noticeMarks"]["at"]);
                    wire.send(mail(fields)).await;
                    break;
                }
            }
            for missing in [json!({"activity":{"same":42}}), json!({"noticeAt":42}), json!({"noticeMarksAt":42})] {
                wire.send(mail(missing)).await;
                assert_eq!(wire.mailed("ask").await, "copies");
            }
            wire.send(mail(json!({"ask":"copies"}))).await;
            assert!(wire.mailed("noticeMarks").await["at"].as_i64().unwrap() > 1_000_000);
        }).await.unwrap();
    }

    #[tokio::test]
    async fn idle_lists_stay_live_on_activity_alone_and_the_next_edit_uses_the_same_base() {
        tokio::time::timeout(Duration::from_secs(320), async {
            let home = tempfile::tempdir().unwrap();
            let clock = Arc::new(AtomicI64::new(1_000_000));
            let (resident, mut wire) = start(home.path(), clock.clone()).await;
            resident.local(edit("ses_initial", 1)).await;
            wire.send(mail(json!({"ask":"agents","agents":{"at":1,"list":[],
                "features":["line.setup-lists","bots.peer-activity","bots.primary","line.setup-list-deltas",
                            "line.setup-lists-revision","line.merged-notices"]}}))).await;
            let full = wire.mailed("setupLists").await;
            wire.mailed("noticeCopy").await;
            // Mirror the acknowledged copy and its heartbeats back as the other computer.
            wire.send(mail(json!({"setupLists":full,"setupListsAck":full["at"]}))).await;
            assert_eq!(wire.mailed("setupListsAck").await, full["at"]);
            expect(&resident, "ses_initial").await;
            for minute in 1..=5 {
                let now = 1_000_000 + minute * 60_001;
                clock.store(now, Ordering::SeqCst);
                wire.pass_alive(Duration::from_secs(60)).await;
                let mut confirmations = 0;
                loop {
                    let sent = tokio::time::timeout(Duration::from_secs(5), wire.binary()).await.unwrap();
                    if sent.get(1..17) != Some(PEER_ADDRESS.as_slice()) { continue; }
                    let Some((Kind::Mail, _, body)) = frames::read_frame(&sent[17..]) else { continue };
                    let fields = Envelope::open(body, &PEER_KEY, &public(RUST_KEY)).unwrap().0;
                    assert!(!fields.contains_key("setupLists") && !fields.contains_key("setupListsDelta")
                        && !fields.contains_key("setupListsAck"), "minute {minute}: {fields:?}");
                    if fields.contains_key("activity") {
                        if fields.get("setupListsAt") == Some(&full["at"]) { confirmations += 1; }
                        wire.send(mail(Value::Object(fields))).await;
                    } else if fields.contains_key("noticeCopy") {
                        break; // last mail in this heartbeat
                    }
                }
                assert_eq!(confirmations, 1);
                assert!(!resident.reader().view().standing(public(PEER_KEY), now).away());
            }
            resident.local(edit("ses_initial", 2)).await;
            let change = next_list(&mut wire).await;
            assert_eq!(change["setupListsDelta"]["base"], full["at"]);
            assert_eq!(change["setupListsDelta"]["sessions"][0]["facts"]["updated"], 2);
            // A receiver without that exact revision asks for a full copy.
            wire.send(mail(json!({"setupListsAt":change["setupListsDelta"]["at"]}))).await;
            assert_eq!(wire.mailed("setupListsAck").await, 0);
        }).await.unwrap();
    }

    fn with_models(names: &[&str]) -> Local {
        let models: Vec<_> = names.iter().map(|name| json!({"providerID":"codex-cli","id":name,"name":name,"side":"agents","aliases":[],"efforts":["low"]})).collect();
        let catalog = serde_json::from_value(json!({"agents":[],"offered":{"known":{"engine":true,"agents":true},"models":models}})).unwrap();
        Local { models: Some(Arc::new(kuvo_peers::lists::ToldModels::new(catalog))), ..edit("ses_initial", 1) }
    }

    /// The mail to the other computer up to the first that `last` picks, that one with it.
    async fn until(wire: &mut TestRelay, last: impl Fn(&serde_json::Map<String, Value>) -> bool) -> Vec<serde_json::Map<String, Value>> {
        let mut all = Vec::new();
        loop {
            let sent = tokio::time::timeout(Duration::from_secs(5), wire.binary()).await.unwrap_or_else(|_| panic!("only {all:?}"));
            if sent.get(1..17) != Some(PEER_ADDRESS.as_slice()) { continue; }
            let Some((Kind::Mail, _, body)) = frames::read_frame(&sent[17..]) else { continue };
            all.push(Envelope::open(body, &PEER_KEY, &public(RUST_KEY)).unwrap().0);
            if last(all.last().unwrap()) { return all; }
        }
    }

    fn lists_of(mail: &[serde_json::Map<String, Value>]) -> usize {
        mail.iter().filter(|fields| fields.contains_key("models")).count()
    }

    #[tokio::test]
    async fn the_same_models_never_go_twice_however_often_a_computer_connects() {
        tokio::time::timeout(Duration::from_secs(30), async {
            let home = tempfile::tempdir().unwrap();
            let clock = Arc::new(AtomicI64::new(1_000_000));
            let hello = json!({"ask":"agents","agents":{"at":1,"list":[],
                "features":["line.setup-lists","bots.peer-activity","bots.primary","line.setup-list-deltas","line.activity-revisions","models.told"]}});
            let named = |fields: &serde_json::Map<String, Value>| fields.contains_key("modelsAre");
            let (resident, mut wire) = start(home.path(), clock.clone()).await;
            let told = with_models(&["sol"]);
            let fingerprint = json!(told.models.as_ref().unwrap().fingerprint);
            resident.local(told).await;
            // Its first connection: what the models are, not the models.
            wire.send(mail(hello.clone())).await;
            let first = until(&mut wire, named).await;
            assert_eq!((lists_of(&first), &first.last().unwrap()["modelsAre"]), (0, &fingerprint));
            // It has none, or others.
            wire.send(mail(json!({"ask":"copies","missing":["models"]}))).await;
            let list = until(&mut wire, |fields| fields.contains_key("models")).await.pop().unwrap()["models"].clone();
            assert_eq!(list["fingerprint"], fingerprint);
            assert_eq!(list["catalog"]["offered"]["models"][0]["id"], "sol");
            // A laptop that comes and goes, and a list of conversations that changes meanwhile.
            let mut reader = resident.reader();
            for time in 1..=20 {
                clock.fetch_add(30_000, Ordering::SeqCst);
                wire.send([&[3][..], &PEER_ADDRESS].concat()).await;
                while !reader.view().away(&public(PEER_KEY)) { reader.changed().await.unwrap(); }
                resident.local(Local { list: edit("ses_initial", 1 + time).list, ..with_models(&["sol"]) }).await;
                wire.send(mail(hello.clone())).await;
                let mail = until(&mut wire, named).await;
                assert_eq!((lists_of(&mail), &mail.last().unwrap()["modelsAre"]), (0, &fingerprint), "connection {time}");
                assert!(mail.iter().all(|fields| !fields.values().any(|value| value.to_string().contains("codex-cli"))), "{mail:?}");
            }
            // Kuvo starting again here changes nothing of them either.
            drop(resident);
            let (resident, mut wire) = start(home.path(), clock.clone()).await;
            resident.local(with_models(&["sol"])).await;
            wire.send(mail(hello)).await;
            let again = until(&mut wire, named).await;
            assert_eq!((lists_of(&again), &again.last().unwrap()["modelsAre"]), (0, &fingerprint));
            // A new model goes at once, without being asked for.
            resident.local(with_models(&["astra", "sol"])).await;
            let new = until(&mut wire, |fields| fields.contains_key("models")).await;
            assert_eq!(new.last().unwrap()["models"]["catalog"]["offered"]["models"].as_array().unwrap().len(), 2);
        }).await.unwrap();
    }

    #[tokio::test]
    async fn unchanged_models_never_send_a_mail_of_their_own() {
        tokio::time::timeout(Duration::from_secs(2000), async {
            let home = tempfile::tempdir().unwrap();
            let clock = Arc::new(AtomicI64::new(1_000_000));
            let (resident, mut wire) = start(home.path(), clock.clone()).await;
            let told = |updated| Local { models: with_models(&["sol"]).models, ..edit("ses_initial", updated) };
            resident.local(told(1)).await;
            wire.send(mail(json!({"ask":"agents","agents":{"at":1,"list":[],
                "features":["line.setup-lists","bots.peer-activity","bots.primary","line.setup-list-deltas",
                            "line.setup-lists-revision","line.merged-notices","line.activity-revisions","models.told"]}}))).await;
            let full = until(&mut wire, |fields| fields.contains_key("setupLists")).await.pop().unwrap()["setupLists"].clone();
            wire.send(mail(json!({"setupListsAck":full["at"]}))).await;
            until(&mut wire, |fields| fields.contains_key("modelsAre")).await;
            let (mut named, mut updated) = (0, 1);
            for minute in 1..=25 {
                clock.fetch_add(60_001, Ordering::SeqCst);
                // Something else changed: that alone goes, long after the models were last named too.
                if minute % 4 == 0 {
                    updated += 1;
                    resident.local(told(updated)).await;
                    let list = |fields: &serde_json::Map<String, Value>| fields.get("setupListsDelta").or(fields.get("setupLists")).cloned();
                    let change = until(&mut wire, |fields| list(fields).is_some()).await;
                    wire.send(mail(json!({"setupListsAck":list(change.last().unwrap()).unwrap()["at"]}))).await;
                }
                wire.pass_alive(Duration::from_secs(60)).await;
                let mut sent = until(&mut wire, |fields| fields.contains_key("activity")).await;
                // (Its answer to this comes after what else it had to send.)
                wire.send(mail(json!({"noticeAt":42}))).await;
                sent.extend(until(&mut wire, |fields| fields.get("missing").is_some_and(|missing| missing.to_string().contains("noticeCopy"))).await);
                assert_eq!(lists_of(&sent), 0, "minute {minute}");
                let checks = sent.iter().filter(|fields| fields.contains_key("activity")).count();
                assert_eq!(checks, 1, "minute {minute}: {sent:?}");
                assert!(sent.iter().all(|fields| !fields.contains_key("modelsAre") || fields.contains_key("activity")), "minute {minute}");
                named += sent.iter().filter(|fields| fields.contains_key("modelsAre")).count();
            }
            assert_eq!(named, 2, "with a heartbeat, every ten minutes");
        }).await.unwrap();
    }

    #[tokio::test]
    async fn a_computers_models_are_kept_and_asked_for_only_when_they_differ() {
        tokio::time::timeout(WHOLE_TEST, async {
            let home = tempfile::tempdir().unwrap();
            let clock = Arc::new(AtomicI64::new(1_000_000));
            let hello = json!({"agents":{"at":1,"list":[],"features":["line.setup-lists","models.told"]},
                "setupLists":{"at":1,"sessions":[],"projects":[],"waiting":[],"queues":[],"catalog":kuvo_peers::lists::Catalog::default()}});
            let told = |names: &[&str]| {
                let mut told = serde_json::to_value(with_models(names).models.unwrap().as_ref()).unwrap();
                told["at"] = json!(1);
                told
            };
            let theirs = |resident: &ResidentPeers| {
                let runs = serde_json::to_value(resident.reader().view().runs_on(1_000_000)).unwrap();
                runs["computers"][1]["offered"]["models"].as_array().into_iter().flatten().map(|model| model["id"].as_str().unwrap().to_owned()).collect::<Vec<_>>()
            };
            let asks = |mail: &[serde_json::Map<String, Value>]| mail.iter().filter(|fields| fields.get("missing").is_some_and(|missing| missing.to_string().contains("models"))).count();
            // (Its answer to what's after them all. One of each in a minute: what was asked for isn't
            // asked for again while it's on its way.)
            let (end, other_end) = (json!({"noticeAt":42}), json!({"noticeMarksAt":42}));
            let ended = |fields: &serde_json::Map<String, Value>| fields.get("missing").is_some_and(|missing| missing.to_string().contains("notice"));
            let (resident, mut wire) = start(home.path(), clock.clone()).await;
            let sol = told(&["sol"]);
            for fields in [hello.clone(), json!({"modelsAre":sol["fingerprint"]}), json!({"modelsAre":sol["fingerprint"]}), end.clone()] { wire.send(mail(fields)).await; }
            assert_eq!(asks(&until(&mut wire, ended).await), 1, "once, while it's on its way");
            for fields in [json!({"models":sol}), other_end.clone()] { wire.send(mail(fields)).await; }
            until(&mut wire, ended).await;
            assert_eq!(theirs(&resident), ["sol"]);
            // Kept through a start of Kuvo here, and not asked for again.
            drop(resident);
            let (resident, mut wire) = start(home.path(), clock.clone()).await;
            assert_eq!(theirs(&resident), ["sol"]);
            for fields in [json!({"modelsAre":sol["fingerprint"]}), end.clone()] { wire.send(mail(fields)).await; }
            assert_eq!(asks(&until(&mut wire, ended).await), 0);
            // One whose list never came is asked again, a minute later.
            let more = told(&["astra", "sol"]);
            for (later, end) in [(0, &other_end), (60_000, &end)] {
                clock.fetch_add(later, Ordering::SeqCst);
                for fields in [json!({"modelsAre":more["fingerprint"]}), end.clone()] { wire.send(mail(fields)).await; }
                assert_eq!(asks(&until(&mut wire, ended).await), 1);
            }
            assert_eq!(theirs(&resident), ["sol"], "what it last told, until then");
        }).await.unwrap();
    }

    #[tokio::test]
    async fn lost_delta_and_lost_ack_replay_then_a_restored_receiver_recovers() {
        tokio::time::timeout(WHOLE_TEST, async {
            let home = tempfile::tempdir().unwrap();
            let clock = Arc::new(AtomicI64::new(1_000_000));
            let (a, mut wa) = start(home.path(), clock.clone()).await;
            let saved = tempfile::tempdir().unwrap();
            let (b, mut wb) = start(saved.path(), clock.clone()).await;
            let full = seed(&a, &mut wa).await;
            wb.send(mail(json!({"agents":{"at":1,"list":[],"features":["line.setup-list-deltas"]},"setupLists":full}))).await;
            let ack = wb.mailed("setupListsAck").await;
            expect(&b, "ses_initial").await;
            wa.send(mail(json!({"setupListsAck":ack}))).await;
            a.local(edit("ses_second", 2)).await;
            let lost = next_list(&mut wa).await;
            assert_eq!(lost["setupListsDelta"]["base"], ack);
            wa.send(mail(json!({"ask":"agents"}))).await;
            let retry = next_list(&mut wa).await;
            assert_eq!(retry, lost);
            wb.send(mail(retry)).await;
            let lost_ack = wb.mailed("setupListsAck").await;
            drop(b);
            let (b, mut wb) = start(saved.path(), clock.clone()).await;
            expect(&b, "ses_second").await;
            // An unrelated full copy colliding with the journal tip must
            // neither be acknowledged nor retire the persisted journal.
            let mut conflict = full.clone();
            conflict["at"] = lost_ack.clone();
            wb.send(mail(json!({"setupLists":conflict}))).await;
            assert_eq!(wb.mailed("setupListsAck").await, 0);
            drop(b);
            let (b, mut wb) = start(saved.path(), clock.clone()).await;
            expect(&b, "ses_second").await;
            a.local(edit("ses_third", 3)).await;
            wa.send(mail(json!({"ask":"agents"}))).await;
            wb.send(mail(next_list(&mut wa).await)).await;
            let ack = wb.mailed("setupListsAck").await;
            assert_eq!(ack, lost_ack);
            wa.send(mail(json!({"setupListsAck":ack}))).await;
            let next = next_list(&mut wa).await;
            // Restore only the original checkpoint, without the journal.
            drop(b);
            let restored = tempfile::tempdir().unwrap();
            let (b, mut wb) = start(restored.path(), clock).await;
            wb.send(mail(json!({"agents":{"at":1,"list":[],"features":["line.setup-list-deltas"]},"setupLists":full}))).await;
            assert_eq!(wb.mailed("setupListsAck").await, full["at"]);
            wb.send(mail(next)).await;
            let missing = wb.mailed("setupListsAck").await;
            assert_eq!(missing, 0);
            wa.send(mail(json!({"setupListsAck":missing}))).await;
            let recovery = next_list(&mut wa).await;
            assert!(recovery.get("setupLists").is_some());
            wb.send(mail(recovery)).await;
            expect(&b, "ses_third").await;
        }).await.unwrap();
    }

    #[tokio::test]
    async fn a_restarted_sender_reusing_a_timestamp_cannot_confirm_different_rows() {
        tokio::time::timeout(WHOLE_TEST, async {
            let home = tempfile::tempdir().unwrap();
            let (resident, mut wire) = start(home.path(), Arc::new(AtomicI64::new(1_000_000))).await;
            let current = seed(&resident, &mut wire).await;
            // Before a clock correction and restart the same key published a different list.
            let mut previous = current.clone();
            previous["sessions"][0]["id"] = json!("ses_previous");
            wire.send(mail(json!({"setupLists":previous}))).await;
            assert_eq!(wire.mailed("setupListsAck").await, previous["at"]);
            expect(&resident, "ses_previous").await;
            wire.send(mail(json!({"setupLists":current}))).await;
            let reply = wire.mailed("setupListsAck").await;
            wire.send(mail(json!({"setupListsAck":reply,"ask":"agents"}))).await;
            let repair = next_list(&mut wire).await;
            assert_eq!(repair["setupLists"]["sessions"][0]["id"], "ses_initial", "{repair}");
            wire.send(mail(repair)).await;
            expect(&resident, "ses_initial").await;
        }).await.unwrap();
    }

    #[tokio::test]
    async fn an_unacknowledged_delta_cannot_block_later_edits_forever() {
        tokio::time::timeout(WHOLE_TEST, async {
            let home = tempfile::tempdir().unwrap();
            let clock = Arc::new(AtomicI64::new(1_000_000));
            let (resident, mut wire) = start(home.path(), clock.clone()).await;
            let full = seed(&resident, &mut wire).await;
            wire.send(mail(json!({"setupLists":full}))).await;
            let ack = wire.mailed("setupListsAck").await;
            wire.send(mail(json!({"setupListsAck":ack}))).await;
            resident.local(edit("ses_transient", 2)).await;
            let lost = next_list(&mut wire).await;
            assert_eq!(lost["setupListsDelta"]["base"], ack);
            // A recipient cannot decode this transient revision. Even its ACK
            // timeout must eventually allow a readable, newer snapshot through.
            clock.fetch_add(180_000, Ordering::SeqCst);
            resident.local(edit("ses_final", 3)).await;
            let latest = next_list(&mut wire).await;
            assert_eq!(latest["setupLists"]["sessions"][0]["id"], "ses_final", "{latest}");
            wire.send(mail(latest)).await;
            expect(&resident, "ses_final").await;
        }).await.unwrap();
    }

    #[tokio::test]
    async fn legacy_whole_copies_travel_both_ways_and_a_missing_directory_is_requested() {
        tokio::time::timeout(WHOLE_TEST, async {
            let home = tempfile::tempdir().unwrap();
            let (resident, mut wire) = start(home.path(), Arc::new(AtomicI64::new(1_000_000))).await;
            resident.local(edit("ses_studio", 1)).await;
            wire.send(mail(json!({"agents":{"at":1,"list":[],"features":["line.setup-lists"]},"ask":"agents"}))).await;
            let mut whole = wire.mailed("setupLists").await;
            assert_eq!(whole["sessions"].as_array().unwrap().len(), 1);
            assert_eq!(whole["sessions"][0]["id"], "ses_studio");
            whole["sessions"][0]["id"] = json!("ses_lab");
            wire.send(mail(json!({"setupLists":whole}))).await;
            expect(&resident, "ses_lab").await;
            resident.local(edit("ses_updated", 2)).await;
            let sent = next_list(&mut wire).await;
            assert_eq!(sent["setupLists"]["sessions"][0]["id"], "ses_updated");
            wire.send(mail(json!({"agentsAt":2}))).await;
            assert_eq!(wire.mailed("ask").await, "agentsFull");
            wire.send(mail(json!({"agents":{"at":3,"list":[
                {"kind":"bot","name":"Lab","id":"bot_lab","session":"ses_lab"}
            ]}}))).await;
            let mut reader = resident.reader();
            while reader.view().told_agents(&public(PEER_KEY)).is_empty() { reader.changed().await.unwrap(); }
            let agents = reader.view().told_agents(&public(PEER_KEY));
            assert_eq!(agents.len(), 1);
            assert_eq!(agents[0].id.as_deref(), Some("bot_lab"));
            assert_eq!(agents[0].session, "ses_lab");
        }).await.unwrap();
    }
}

#[tokio::test]
async fn a_resident_holds_its_announcement_until_its_routes_are_dispatched() {
    use kuvo_peers::{directory::{Member, Roster}, setup_lists::ResidentPeers};
    use kuvo_server::{LineTiming, Registry};
    use std::sync::Arc;
    let home = tempfile::tempdir().unwrap();
    let here = public(RUST_KEY);
    let peer = public(PEER_KEY);
    let (relay, mut wire, _) = TestRelay::welcome(|_| {}).await;
    let resident = ResidentPeers::start_with_bridge(
        home.path(),
        Roster {
            here: Some(here),
            main: Some(here),
            name: "Main".into(),
            members: vec![Member {
                id: None,
                key: peer,
                address: Some(PEER_ADDRESS),
                name: "Peer".into(),
                kind: ComputerKind::Machine,
            }],
        },
        Some(relay),
        None,
        Arc::new(|| 12),
        None,
        &["account.plans"],
        false,
        true,
    ).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if resident.reader().view().relay_connected { break; }
            tokio::task::yield_now().await;
        }
    }).await.unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(250), wire.frame()).await.is_err(),
        "the resident announced itself before its routes were ready"
    );
    let dispatcher = Registry::new().build(LineTiming::default());
    resident.dispatch_with(dispatcher).await;
    let announced = tokio::time::timeout(Duration::from_secs(5), wire.mailed("agents")).await.unwrap();
    let features = announced["features"].as_array().unwrap();
    assert!(features.contains(&json!("account.plans")), "{announced}");
}

/// The relay can't read or make mail, but it could deliver what it carried once more.
#[tokio::test]
async fn mail_delivered_again_counts_once_also_after_a_reconnect() {
    let (mut relay, mut test, address, listener) = TestRelay::reconnecting(|_| {}).await;
    let sealed = |n: u64| {
        let mail = Envelope(json!({"at": n / 1000, "n": n, "vaultCopies": {"change": n}}).as_object().unwrap().clone());
        frames::read_frame(&mail.seal(&PEER_KEY, &public(RUST_KEY)).unwrap()).unwrap().2.to_vec()
    };
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_micros() as u64;
    let (first, second, third) = (sealed(now), sealed(now + 1), sealed(now + 2));
    tokio::time::timeout(Duration::from_secs(20), async {
        for body in [&first, &second, &first, &second] { test.receive(PEER_ADDRESS, Kind::Mail, 0, body).await; }
        test.heard().await;
        test.0.close(None).await.unwrap();
        let mut test = TestRelay::accept(&listener, RUST_SECRET).await;
        for body in [&first, &third, &second] { test.receive(PEER_ADDRESS, Kind::Mail, 0, body).await; }
        test.heard().await;
        let mut came = Vec::new();
        while came.last() != Some(&(now + 2)) {
            match relay.events.recv().await.unwrap() {
                Event::Mail { envelope, .. } => {
                    assert!(!envelope.0.contains_key("n"));
                    came.push(envelope.0["vaultCopies"]["change"].as_u64().unwrap());
                }
                Event::Connected(at) => assert_eq!(at, address),
                _ => {}
            }
        }
        assert_eq!(came, [now, now + 1, now + 2]);
        // And its own goes with a number that rises, big or small.
        let to = kuvo_wire::keys::Host { key: public(PEER_KEY), address: PEER_ADDRESS };
        for text in ["x".repeat(60_000), "y".into()] {
            relay.sender.mail(to.clone(), Envelope(json!({"docs": text}).as_object().unwrap().clone())).await.unwrap();
        }
        // (The peer was told of the refused on the first connection, and not again so soon.)
        let (big, small) = (test.mailed("n").await.as_u64().unwrap(), test.mailed("n").await.as_u64().unwrap());
        assert!(now <= big && big < small);
    }).await.unwrap();
}

/// The same after Kuvo stopped and started, and after it crashed some seconds after the mail came.
#[tokio::test]
async fn mail_delivered_again_after_a_restart_doesnt_count() {
    let home = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    let start = || async {
        let relay = Relay::start_resident(config(url.clone()), Some(kuvo_store::messages::Messages::of(home.path())));
        let test = TestRelay::accept(&listener, RUST_SECRET).await;
        (relay, test)
    };
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_micros() as u64;
    let sealed = |n: u64| {
        let mail = Envelope(json!({"at": n / 1000, "n": n, "vaultCopies": {"change": n}}).as_object().unwrap().clone());
        frames::read_frame(&mail.seal(&PEER_KEY, &public(RUST_KEY)).unwrap()).unwrap().2.to_vec()
    };
    async fn change(relay: &mut Relay) -> u64 {
        loop {
            if let Event::Mail { envelope, .. } = relay.events.recv().await.unwrap() { return envelope.0["vaultCopies"]["change"].as_u64().unwrap(); }
        }
    }
    tokio::time::timeout(WHOLE_TEST, async {
        let (mut relay, mut test) = start().await;
        test.receive(PEER_ADDRESS, Kind::Mail, 0, &sealed(now)).await;
        assert_eq!(change(&mut relay).await, now);
        relay.handle().keep_numbers().await;
        drop(relay);
        // Stopped cleanly.
        let (mut relay, mut test) = start().await;
        for n in [now, now + 1] { test.receive(PEER_ADDRESS, Kind::Mail, 0, &sealed(n)).await; }
        assert_eq!(change(&mut relay).await, now + 1);
        tokio::time::sleep(Duration::from_secs(12)).await;
        drop(relay);
        // Crashed.
        let (mut relay, mut test) = start().await;
        for n in [now + 1, now, now + 2] { test.receive(PEER_ADDRESS, Kind::Mail, 0, &sealed(n)).await; }
        assert_eq!(change(&mut relay).await, now + 2);
    }).await.unwrap();
}
