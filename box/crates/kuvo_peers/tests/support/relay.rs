//! Stand-in relay shared by the peer and resident move scenarios.
#![allow(dead_code)]
use std::{
    collections::{HashMap, VecDeque},
    time::Duration,
};

use futures_util::{SinkExt, StreamExt};
use kuvo_peers::{
    relay::{Config, Event, Relay},
    session::{BoxHello, ClientHello, ComputerKind},
};
use kuvo_wire::{
    frames::{self, Kind},
    keys::{self, Address, Host, Identity},
    mail::Envelope,
    noise,
};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::{WebSocketStream, accept_async, tungstenite::Message as Ws};

pub(crate) const RUST_KEY: [u8; 32] = [11; 32];
pub(crate) const RUST_SECRET: [u8; 32] = [21; 32];
pub(crate) const PEER_KEY: [u8; 32] = [12; 32];
pub(crate) const PEER_ADDRESS: Address = [42; 16];

pub(crate) fn public(key: [u8; 32]) -> [u8; 32] {
    Identity::from_bytes(key, [0; 32]).public()
}

pub(crate) fn hello() -> ClientHello {
    ClientHello {
        v: 1,
        name: "Paired desktop".into(),
        app: "1".into(),
        client: "desktop".into(),
        pair: None,
    }
}

pub(crate) fn config(url: String) -> Config {
    Config {
        url,
        secret: RUST_SECRET,
        key: RUST_KEY,
        hello: BoxHello {
            v: 1,
            kind: ComputerKind::Machine,
            name: "Rust".into(),
            app: "1".into(),
            engine: None,
        },
        grants: HashMap::from([(public(PEER_KEY), "first".into())]),
        legacy_enrollers: vec![],
        peers: vec![Host {
            key: public(PEER_KEY),
            address: PEER_ADDRESS,
        }],
    }
}

pub(crate) struct TestRelay(
    pub(crate) WebSocketStream<TcpStream>,
    pub(crate) VecDeque<Vec<u8>>,
);

impl TestRelay {
    pub(crate) async fn connect() -> (Relay, Self) {
        Self::connect_with(|_| {}).await
    }

    pub(crate) async fn connect_with(change: impl FnOnce(&mut Config)) -> (Relay, Self) {
        let (mut relay, test, address) = Self::welcome(change).await;
        assert!(matches!(relay.events.recv().await, Some(Event::Connected(got)) if got == address));
        (relay, test)
    }

    pub(crate) async fn welcome(change: impl FnOnce(&mut Config)) -> (Relay, Self, Address) {
        let (relay, test, address, _) = Self::reconnecting(change).await;
        (relay, test, address)
    }

    pub(crate) async fn reconnecting(
        change: impl FnOnce(&mut Config),
    ) -> (Relay, Self, Address, TcpListener) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut config = config(format!("ws://{}", listener.local_addr().unwrap()));
        change(&mut config);
        let secret = config.secret;
        let relay = Relay::start(config);
        let test = Self::accept(&listener, secret).await;
        (relay, test, keys::address_of(&secret), listener)
    }

    pub(crate) async fn accept(listener: &TcpListener, secret: [u8; 32]) -> Self {
        // (A computer whose clock was moved gives up a connection it was just opening, and opens the next.)
        let mut test = loop {
            let Ok(mut connection) = accept_async(listener.accept().await.unwrap().0).await else { continue };
            if let Some(Ok(hello)) = connection.next().await {
                assert_eq!(hello.into_data().to_vec(), frames::relay_hello(&secret));
                break Self(connection, VecDeque::new());
            }
        };
        let address = keys::address_of(&secret);
        test.send([&[1], &address[..]].concat()).await;
        test
    }

    pub(crate) async fn send(&mut self, bytes: Vec<u8>) {
        self.0.send(Ws::Binary(bytes.into())).await.unwrap();
    }

    pub(crate) async fn receive(&mut self, address: Address, kind: Kind, number: u32, body: &[u8]) {
        self.send(frames::relay_send(
            &address,
            &frames::frame(kind, number, body),
        ))
        .await;
    }

    pub(crate) async fn binary(&mut self) -> Vec<u8> {
        if let Some(bytes) = self.1.pop_front() {
            return bytes;
        }
        self.0.next().await.unwrap().unwrap().into_data().to_vec()
    }

    /// The computer has heard its relay, however slow this machine is. A pong fences the
    /// preceding binary heartbeat: the socket owner has read it. Preserve any intervening mail.
    pub(crate) async fn heard(&mut self) {
        self.send(vec![0]).await;
        let marker = b"fixture-heartbeat".to_vec();
        self.0.send(Ws::Ping(marker.clone().into())).await.unwrap();
        loop {
            match self.0.next().await.unwrap().unwrap() {
                Ws::Pong(got) if got.as_ref() == marker.as_slice() => break,
                Ws::Binary(bytes) => self.1.push_back(bytes.to_vec()),
                other => panic!("unexpected relay heartbeat response: {other:?}"),
            }
        }
    }

    /// Move a paused clock without confusing a quiet computer with a dead
    /// relay: it's heard before the next clock step.
    pub(crate) async fn advance_alive(&mut self, mut elapsed: Duration) {
        while !elapsed.is_zero() {
            // A real socket can leave the runtime idle. A paused clock would jump to
            // the next timer while waiting for the pong, adding time to every step.
            tokio::time::resume();
            self.heard().await;
            tokio::time::pause();
            let step = elapsed.min(Duration::from_secs(45));
            tokio::time::advance(step).await;
            elapsed -= step;
        }
    }

    /// The same, with the clock going by itself again after it: a paused one leaps to the next
    /// timer whenever all wait for a socket or a disk, past what the connection stands.
    pub(crate) async fn pass_alive(&mut self, elapsed: Duration) {
        tokio::time::pause();
        self.advance_alive(elapsed).await;
        tokio::time::resume();
    }

    pub(crate) async fn frame(&mut self) -> (Kind, u32, Vec<u8>) {
        let sent = self.said().await;
        assert_eq!(sent[0], 2);
        assert_eq!(sent[1..17], PEER_ADDRESS);
        let (kind, number, body) = frames::read_frame(&sent[17..]).unwrap();
        (kind, number, body.to_vec())
    }

    pub(crate) async fn moving(&mut self) -> serde_json::Value {
        self.mailed("moving").await["moves"].clone()
    }

    pub(crate) async fn move_step(&mut self, op: &str) -> serde_json::Value {
        loop {
            let movement = self.next_move().await;
            if movement["op"] == op {
                return movement;
            }
        }
    }

    pub(crate) async fn next_move(&mut self) -> serde_json::Value {
        self.mailed("move").await
    }

    /// What it says next to somebody. A computer that heard nothing for a while asks whether the
    /// relay is there, and leaves it without an answer: as the real one, this hands it its own
    /// message back.
    async fn said(&mut self) -> Vec<u8> {
        loop {
            let sent = self.binary().await;
            if sent.first() != Some(&2) || sent.len() != 17 {
                return sent;
            }
            self.send(sent).await;
        }
    }

    pub(crate) async fn mailed(&mut self, field: &str) -> serde_json::Value {
        loop {
            let sent = self.said().await;
            if sent.get(1..17) != Some(PEER_ADDRESS.as_slice()) {
                continue;
            }
            if let Some((Kind::Mail, _, bytes)) = frames::read_frame(&sent[17..]) {
                let mail = Envelope::open(bytes, &PEER_KEY, &public(RUST_KEY)).unwrap();
                if let Some(value) = mail.0.get(field) {
                    return value.clone();
                }
            }
        }
    }

    /// Return the next owner request after echoing its two self-addressed fences,
    /// as the real relay does. Inject a failure before the first echo for an
    /// earlier packet, or between the echoes for the request itself.
    pub(crate) async fn owner_request(
        &mut self,
        stale: bool,
        unreachable: bool,
    ) -> serde_json::Value {
        let own = keys::address_of(&RUST_SECRET);
        let mut started = false;
        let mut request = None;
        loop {
            let sent = self.binary().await;
            if sent.first() != Some(&2) {
                continue;
            }
            let Some(to) = sent.get(1..17) else {
                continue;
            };
            if to == own && sent[17..].starts_with(b"kuvo-fence:") {
                if started {
                    let packet = request.expect("the request must be sent between its fences");
                    self.send(sent).await;
                    return packet;
                }
                if stale {
                    self.send([&[3][..], &PEER_ADDRESS].concat()).await;
                }
                self.send(sent).await;
                started = true;
            } else if to == PEER_ADDRESS
                && let Some((Kind::Mail, _, body)) = frames::read_frame(&sent[17..])
            {
                let mail = Envelope::open(body, &PEER_KEY, &public(RUST_KEY)).unwrap();
                if let Some(packet) = mail
                    .0
                    .get("workQueue")
                    .and_then(|queue| queue.get("ownerRequest"))
                {
                    if !started {
                        // A previously unfenced sender receives the same stale
                        // or correlated failure, with no way to tell them apart.
                        if stale || unreachable {
                            self.send([&[3][..], &PEER_ADDRESS].concat()).await;
                        }
                        return packet.clone();
                    }
                    assert!(request.replace(packet.clone()).is_none());
                    if unreachable {
                        self.send([&[3][..], &PEER_ADDRESS].concat()).await;
                    }
                }
            }
        }
    }

    pub(crate) async fn paired(&mut self, number: u32) -> noise::Transport {
        let mut ik = noise::Initiator::new(PEER_KEY, public(RUST_KEY), noise::PROLOGUE);
        let payload = serde_json::to_vec(&hello()).unwrap();
        let first = ik.write_message_1(&payload).unwrap();
        self.receive(PEER_ADDRESS, Kind::Handshake1, number, &first)
            .await;
        let (kind, reply, body) = self.frame().await;
        assert_eq!((kind, reply), (Kind::Handshake2, number));
        let (reply, transport) = ik.read_message_2(&body).unwrap();
        assert_eq!(
            serde_json::from_slice::<BoxHello>(&reply).unwrap().name,
            "Rust"
        );
        transport
    }
}
