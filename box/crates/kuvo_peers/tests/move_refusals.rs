//! A move as this computer refuses it, through its real move worker and routes over the
//! stand-in relay: offline, or a group chat whose conversation can't be read.

use std::time::Duration;

use kuvo_peers::session::ComputerKind;
use kuvo_wire::keys;
use serde_json::json;
use tokio::net::TcpListener;

#[path = "support/relay.rs"]
#[allow(dead_code)]
mod support;
use support::{PEER_ADDRESS, PEER_KEY, RUST_KEY, TestRelay, public};

/// A source computer with one other computer in its setup, moves attached and their routes
/// served. The relay stand-in is handed back so a test can take this computer offline.
struct MovesHere {
    _home: tempfile::TempDir,
    _listener: TcpListener,
    _resident: kuvo_peers::setup_lists::ResidentPeers,
    reader: kuvo_peers::setup_lists::Reader,
    dispatcher: kuvo_server::Dispatcher,
    peer: [u8; 32],
}

impl MovesHere {
    async fn start(
        groups: Option<std::sync::Arc<dyn kuvo_peers::moves::GroupMovePort>>,
    ) -> (Self, TestRelay) {
        use kuvo_peers::{
            devices::Devices,
            directory::{Member, Roster},
            ownership::{Handle, SetupState},
            setup_lists::ResidentPeers,
        };
        let home = tempfile::tempdir().unwrap();
        let (here, peer) = (public(RUST_KEY), public(PEER_KEY));
        let (relay, wire, _, listener) = TestRelay::reconnecting(|_| {}).await;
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
            false,
            std::sync::Arc::new(|| 1_000_000),
        )
        .await
        .unwrap();
        let devices = Devices::load(home.path(), "Source".into(), ComputerKind::Machine)
            .await
            .unwrap()
            .devices;
        let owner = Handle::new(
            resident.reader(),
            resident.relay_handle(),
            devices,
            SetupState::default,
        );
        let engine =
            kuvo_engine::Engine::new(home.path().to_owned(), Default::default()).unwrap();
        resident.attach_moves(engine.clone(), owner).await.unwrap();
        if let Some(groups) = groups {
            resident.bind_group_moves(groups);
        }
        let mut registry = kuvo_server::Registry::new();
        resident.register_moves(&mut registry, engine);
        let dispatcher = registry.build(kuvo_server::LineTiming::default());
        let mut reader = resident.reader();
        tokio::time::timeout(Duration::from_secs(5), async {
            while !reader.view().relay_connected {
                reader.changed().await.unwrap();
            }
        })
        .await
        .unwrap();
        let here = Self {
            _home: home,
            _listener: listener,
            _resident: resident,
            reader,
            dispatcher,
            peer,
        };
        (here, wire)
    }

    async fn ask(
        &self,
        method: http::Method,
        path: &str,
        body: serde_json::Value,
    ) -> (http::StatusCode, serde_json::Value) {
        use http_body_util::BodyExt;
        let reply = self
            .dispatcher
            .dispatch(
                kuvo_server::DispatchRequest {
                    method,
                    path: path.into(),
                    headers: http::HeaderMap::new(),
                    body: if body.is_null() {
                        Default::default()
                    } else {
                        body.to_string().into()
                    },
                    caller: kuvo_server::Caller::Local(kuvo_server::Transport::Http {
                        origin: kuvo_server::LocalOrigin::App,
                        internal: false,
                    }),
                },
                tokio_util::sync::CancellationToken::new(),
            )
            .await;
        let bytes = reply.body.collect().await.unwrap().to_bytes();
        (reply.status, serde_json::from_slice(&bytes).unwrap_or_default())
    }
}

#[tokio::test]
async fn a_move_asked_while_this_computer_is_offline_says_to_try_again_once_its_back() {
    let (here, wire) = MovesHere::start(None).await;
    drop(wire);
    let mut reader = here.reader.clone();
    tokio::time::timeout(Duration::from_secs(10), async {
        while reader.view().relay_connected {
            reader.changed().await.unwrap();
        }
    })
    .await
    .unwrap();
    let to = keys::encode(&here.peer);
    let (status, said) = here
        .ask(
            http::Method::POST,
            "kuvo/moves",
            json!({"kind":"chat","id":"ses_offlineChat","to":to}),
        )
        .await;
    assert_eq!(status, http::StatusCode::SERVICE_UNAVAILABLE, "{said}");
    assert_eq!(
        said["message"],
        "This computer is offline, and a move needs both computers online. Try again once it’s back online."
    );
}

/// Group chats whose conversations this computer can't read now.
struct UnreadableGroups;

impl kuvo_peers::moves::GroupMovePort for UnreadableGroups {
    fn inspect<'a>(
        &'a self,
        _: &'a str,
    ) -> kuvo_peers::moves::GroupCall<'a, Option<kuvo_peers::moves::GroupMove>> {
        Box::pin(async { Err(std::io::Error::other("the group's record is damaged")) })
    }
    fn hold<'a>(
        &'a self,
        _: &'a str,
    ) -> kuvo_peers::moves::GroupCall<'a, kuvo_peers::moves::manifest::Group> {
        Box::pin(async { Err(std::io::Error::other("not held in this test")) })
    }
    fn import<'a>(
        &'a self,
        _: &'a str,
        _: kuvo_peers::moves::manifest::Group,
        _: &'a str,
        _: &'a str,
        _: &'a str,
    ) -> kuvo_peers::moves::GroupCall<'a, ()> {
        Box::pin(async { Err(std::io::Error::other("not imported in this test")) })
    }
    fn activate<'a>(&'a self, _: &'a str) -> kuvo_peers::moves::GroupCall<'a, ()> {
        Box::pin(async { Ok(()) })
    }
    fn release<'a>(
        &'a self,
        _: &'a str,
        _: Option<&'a str>,
    ) -> kuvo_peers::moves::GroupCall<'a, bool> {
        Box::pin(async { Ok(false) })
    }
    fn has_bot(&self, _: &str) -> bool {
        false
    }
}

#[tokio::test]
async fn a_group_chat_that_cant_be_read_greys_every_computer_with_the_reason() {
    const UNREAD: &str =
        "This computer couldn’t read the group’s conversation. Restart Kuvo and try again.";
    let (here, _wire) = MovesHere::start(Some(std::sync::Arc::new(UnreadableGroups))).await;
    let (status, said) = here
        .ask(
            http::Method::GET,
            "kuvo/moves/places?kind=group&id=grp_unreadable",
            json!(null),
        )
        .await;
    assert_eq!(status, http::StatusCode::OK, "{said}");
    let places = said["places"].as_array().unwrap();
    assert_eq!(places.len(), 1, "{said}");
    assert_eq!(places[0]["key"], keys::encode(&here.peer));
    assert_eq!(places[0]["ok"], false);
    assert_eq!(places[0]["why"], UNREAD);
    assert!(places[0]["note"].as_str().is_some_and(|note| !note.is_empty()));
    let to = keys::encode(&here.peer);
    let (status, said) = here
        .ask(
            http::Method::POST,
            "kuvo/moves",
            json!({"kind":"group","id":"grp_unreadable","to":to}),
        )
        .await;
    assert_eq!(status, http::StatusCode::CONFLICT, "{said}");
    assert_eq!(said["message"], UNREAD);
}
