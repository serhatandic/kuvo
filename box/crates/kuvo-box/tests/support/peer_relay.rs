//! Loopback relay and resident peer projections shared by the peer and Library scenarios.
use std::{collections::HashMap, io, path::Path, sync::Arc};

use futures_util::{SinkExt, StreamExt};
use kuvo_peers::{
    relay::{Config, Relay},
    session::{BoxHello, ComputerKind},
    setup_lists::{ResidentPeers, system_clock},
};
use kuvo_wire::{
    frames,
    keys::{Address, Host, Identity, address_of},
};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::{Mutex, mpsc},
    task::JoinSet,
};
use tokio_tungstenite::{accept_async, tungstenite::Message};

pub(crate) type Destinations =
    std::sync::Arc<Mutex<HashMap<Address, mpsc::UnboundedSender<Vec<u8>>>>>;

pub(crate) async fn relay(socket: TcpStream, peers: Destinations) -> Option<()> {
    let mut socket = accept_async(socket).await.ok()?;
    let hello = socket.next().await?.ok()?.into_data();
    let secret = hello.strip_prefix(&[1])?.try_into().ok()?;
    let sender = address_of(&secret);
    let (out, mut incoming) = mpsc::unbounded_channel();
    peers.lock().await.insert(sender, out.clone());
    socket
        .send(Message::Binary([&[1], &sender[..]].concat().into()))
        .await
        .ok()?;
    loop {
        tokio::select! {
            Some(bytes) = incoming.recv() => if socket.send(Message::Binary(bytes.into())).await.is_err() { break; },
            message = socket.next() => {
                let Some(Ok(Message::Binary(bytes))) = message else { break; };
                let Some((2, data)) = bytes.split_first() else { continue; };
                let Some((address, payload)) = data.split_at_checked(16) else { continue; };
                let address: Address = address.try_into().ok()?;
                let target = peers.lock().await.get(&address).cloned();
                if target.is_none_or(|target| target.send(frames::relay_send(&sender, payload)).is_err())
                    && socket.send(Message::Binary([&[3], &address[..]].concat().into())).await.is_err() { break; }
            }
        }
    }
    let mut peers = peers.lock().await;
    if peers
        .get(&sender)
        .is_some_and(|current| current.same_channel(&out))
    {
        peers.remove(&sender);
    }
    Some(())
}

pub(crate) async fn relay_socket() -> TcpListener {
    TcpListener::bind(("127.0.0.1", 0)).await.unwrap()
}

pub(crate) fn relay_url(listener: &TcpListener) -> String {
    format!("ws://{}", listener.local_addr().unwrap())
}

pub(crate) fn run_relay(listener: TcpListener) -> JoinSet<io::Result<()>> {
    run_relay_with(listener, Destinations::default())
}

pub(crate) fn run_relay_with(
    listener: TcpListener,
    peers: Destinations,
) -> JoinSet<io::Result<()>> {
    let mut task = JoinSet::new();
    task.spawn(async move {
        let mut connections = JoinSet::new();
        loop {
            tokio::select! {
                accepted = listener.accept() => {
                    let (socket, _) = accepted?;
                    connections.spawn(relay(socket, peers.clone()));
                }
                _ = connections.join_next(), if !connections.is_empty() => {}
            }
        }
    });
    task
}

pub(crate) async fn stand_in() -> (String, JoinSet<io::Result<()>>) {
    let listener = relay_socket().await;
    (relay_url(&listener), run_relay(listener))
}

pub(crate) fn public(key: u8) -> [u8; 32] {
    Identity::from_bytes([key; 32], [0; 32]).public()
}

pub(crate) fn host(key: u8) -> Host {
    Host {
        key: public(key),
        address: address_of(&[key + 50; 32]),
    }
}

pub(crate) async fn projection(home: &Path, url: &str, key: u8, others: &[u8]) -> ResidentPeers {
    use kuvo_peers::directory::{Member, Roster};
    let peers = others.iter().copied().map(host).collect::<Vec<_>>();
    let relay = Relay::start(Config {
        url: url.into(),
        grants: HashMap::new(),
        key: [key; 32],
        secret: [key + 50; 32],
        peers: peers.clone(),
        legacy_enrollers: vec![],
        hello: BoxHello {
            v: 1,
            name: format!("Computer {key}"),
            app: "test".into(),
            kind: ComputerKind::Machine,
            engine: None,
        },
    });
    let resident = ResidentPeers::start(
        home,
        Roster {
            here: Some(public(key)),
            main: Some(public(1)),
            name: format!("Computer {key}"),
            members: others
                .iter()
                .zip(&peers)
                .map(|(number, peer)| Member {
                    id: None,
                    key: peer.key,
                    address: Some(peer.address),
                    name: format!("Computer {number}"),
                    kind: ComputerKind::Machine,
                })
                .collect(),
        },
        Some(relay),
        None,
        Arc::new(system_clock),
    )
    .await
    .unwrap();
    // Modern peers wait for an authoritative bot projection before publishing
    // their session list; this fixture has no bots, rather than unread bots.
    let mut local = kuvo_peers::lists::Local::load(&home.join("run"));
    local.bots = Some(Default::default());
    resident.local(local).await;
    resident
}
