//! Two real resident directories, relay sockets, encrypted mail, Rooms services
//! and route dispatchers. The relay forwards sealed frames. Both services
//! use their own on-disk Store. The actor and voices are scripted.
#[path = "rooms/native.rs"]
mod native;
#[path = "../../kuvo_peers/tests/support/relay.rs"]
mod relay;

use http_body_util::BodyExt;
use kuvo_peers::{
    directory::{Member as Computer, RecordScope, Roster},
    lists::Local,
    session::ComputerKind,
    setup_lists::ResidentPeers,
};
use kuvo_server::{Caller, DispatchRequest, LocalOrigin, Registry, Transport};
use kuvo_wire::{
    frames,
    keys::{Host, address_of, encode},
};
use kuvo_work::rooms::{service::Rooms, store::Store, *};
use relay::{TestRelay, public};
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::{mpsc, watch};

const NOW: i64 = 1_800_000_000_000;
const STUDIO: [u8; 32] = [11; 32];
const ATLAS: [u8; 32] = [12; 32];

struct Side {
    home: tempfile::TempDir,
    resident: ResidentPeers,
    script: Arc<Script>,
    rooms: Rooms,
    prompts: mpsc::UnboundedReceiver<(Grant, ReadPage)>,
}
impl Side {
    async fn start(key: [u8; 32], other: [u8; 32], enabled: bool) -> (Self, TestRelay) {
        let home = tempfile::tempdir().unwrap();
        let (resident, wire) = connect(home.path(), key, other, enabled, Arc::new(|| NOW)).await;
        let mut local = Local {
            list: Some(Default::default()),
            bots: Some(Default::default()),
            ..Default::default()
        };
        if key == STUDIO {
            local
                .ownership
                .held
                .insert((RecordScope::Bot, "bot_ivy".into()));
        } else {
            local
                .ownership
                .held
                .insert((RecordScope::Session, "ses_neon".into()));
        }
        resident.local(local).await;
        (Self::open(home, resident).await, wire)
    }

    async fn open(home: tempfile::TempDir, resident: ResidentPeers) -> Self {
        let store = Arc::new(Store::new(home.path()));
        let (tx, prompts) = mpsc::unbounded_channel();
        let script = Arc::new(Script {
            store: store.clone(),
            saved: Mutex::default(),
            dispatch: Mutex::default(),
            prompts: tx,
            busy: watch::channel(false).0,
        });
        let rooms = Rooms::open(
            resident.reader(),
            resident.relay_handle(),
            store,
            script.clone(),
            Arc::new(OtherEffects),
            |dispatch| {
                *script.dispatch.lock().unwrap() = Some(dispatch);
                script.clone()
            },
        )
        .await
        .unwrap();
        Self {
            home,
            resident,
            script,
            rooms,
            prompts,
        }
    }

    // Keep the authenticated connection, discard every room object, and
    // resume only from the files left in this computer's temporary home.
    async fn reopen(self) -> Self {
        let Self {
            home,
            resident,
            rooms,
            script,
            prompts,
        } = self;
        drop((rooms, script, prompts));
        Self::open(home, resident).await
    }

    async fn ready(&self) {
        let mut reader = self.resident.reader();
        loop {
            let view = reader.view();
            if view
                .confirmed_announcement(&encode(&view.roster.members[0].key))
                .is_some()
            {
                return;
            }
            reader.changed().await.unwrap();
        }
    }

    async fn route(&self, path: &str, body: Option<Value>, status: u16) -> Value {
        request(
            Arc::new(self.rooms.clone()),
            self.rooms.here(),
            path,
            body,
            status,
        )
        .await
    }
}

async fn request(
    service: Arc<dyn RoomService>,
    here: String,
    path: &str,
    body: Option<Value>,
    status: u16,
) -> Value {
    let mut routes = Registry::new();
    routes::register(&mut routes, service, here);
    let method = if body.is_some() { "POST" } else { "GET" };
    let request = DispatchRequest {
        path: path.into(),
        method: method.parse().unwrap(),
        headers: Default::default(),
        body: body
            .map(|v| serde_json::to_vec(&v).unwrap())
            .unwrap_or_default()
            .into(),
        caller: Caller::Local(Transport::Http {
            origin: LocalOrigin::App,
            internal: false,
        }),
    };
    let reply = routes
        .build(Default::default())
        .dispatch(request, Default::default())
        .await;
    let actual = reply.status.as_u16();
    let bytes = if path == "kuvo/rooms/stream" || path.contains("/events?") {
        let mut stream = reply.body;
        stream.frame().await.unwrap().unwrap().into_data().unwrap()
    } else {
        reply.body.collect().await.unwrap().to_bytes()
    };
    assert_eq!(actual, status, "{path} {}", String::from_utf8_lossy(&bytes));
    if actual == 200 {
        kuvo_protocol::check_answer(method, path, actual, "application/json", &bytes).unwrap()
    }
    serde_json::from_slice(&bytes).unwrap()
}

async fn connect(
    home: &std::path::Path,
    key: [u8; 32],
    other: [u8; 32],
    enabled: bool,
    clock: Arc<dyn Fn() -> i64 + Send + Sync>,
) -> (ResidentPeers, TestRelay) {
    let here = public(key);
    let name = |k| if k == STUDIO { "Studio" } else { "Atlas" };
    let (relay, wire, _) = TestRelay::welcome(|c| {
        c.key = key;
        c.secret = key;
        c.grants.clear();
        c.peers = vec![Host {
            key: public(other),
            address: address_of(&other),
        }];
    })
    .await;
    // The main is away. Neither direction goes through it.
    let roster = Roster {
        here: Some(here),
        name: name(key).into(),
        main: Some(public([13; 32])),
        members: vec![Computer {
            id: None,
            key: public(other),
            name: name(other).into(),
            kind: ComputerKind::Machine,
            address: Some(address_of(&other)),
        }],
    };
    let resident = ResidentPeers::start_with_bridge(
        home,
        roster,
        Some(relay),
        None,
        clock,
        None,
        if enabled { &[FEATURE] } else { &[] },
        false,
        false,
    )
    .await
    .unwrap();
    (resident, wire)
}

async fn pair(enabled: bool) -> (Side, Side, tokio::task::JoinHandle<()>) {
    let (a, one) = Side::start(STUDIO, ATLAS, true).await;
    let (b, two) = Side::start(ATLAS, STUDIO, enabled).await;
    let task = forward(one, two);
    tokio::join!(a.ready(), b.ready());
    (a, b, task)
}

struct Script {
    busy: watch::Sender<bool>,
    saved: Mutex<Option<watch::Sender<Arc<Room>>>>,
    store: Arc<Store>,
    dispatch: Mutex<Option<Arc<dyn Dispatch>>>,
    prompts: mpsc::UnboundedSender<(Grant, ReadPage)>,
}
impl Script {
    fn commit(&self, room: &Room) -> Reply<()> {
        let previous = (room.revision > 1).then(|| room.revision - 1);
        self.store.save(room, previous)?;
        self.publish(room.clone());
        Ok(())
    }

    fn publish(&self, room: Room) {
        let mut saved = self.saved.lock().unwrap();
        if let Some(tx) = saved.as_ref() {
            tx.send_replace(Arc::new(room));
        } else {
            *saved = Some(watch::channel(Arc::new(room)).0)
        }
    }
}
struct OtherEffects;
impl Dispatch for OtherEffects {
    fn deliver(&self, _: Arc<Room>, _: Delivery) -> Pending<'_, ()> {
        Box::pin(async { Err(RoomError::Unsupported) })
    }
}
impl Voice for Script {
    fn admit(&self, _: Invitation, _: Option<FreshSession>) -> Pending<'_, AdmissionReceipt> {
        Box::pin(async { Err(RoomError::Unsupported) })
    }
    fn prompt(&self, g: Grant, p: ReadPage) -> Pending<'_, ()> {
        Box::pin(async move {
            let mut busy = self.busy.subscribe();
            self.prompts.send((g, p)).unwrap();
            let _ready = busy.wait_for(|held| !held).await.unwrap();
            Ok(())
        })
    }
    fn follow(&self, _: GrantKey) -> Pending<'_, Settlement> {
        Box::pin(std::future::pending())
    }
    fn cancel(&self, _: GrantKey) -> Pending<'_, ()> {
        Box::pin(async { Ok(()) })
    }
    fn inform(&self, _: RoomRef, _: MemberId, _: Option<RoomResult>) -> Pending<'_, ()> {
        Box::pin(async { Ok(()) })
    }
}

impl RoomActor for Script {
    fn watch(&self, r: &RoomRef) -> Reply<watch::Receiver<Arc<Room>>> {
        self.saved
            .lock()
            .unwrap()
            .as_ref()
            .filter(|s| s.borrow().room == *r)
            .map(|s| s.subscribe())
            .ok_or(RoomError::Missing)
    }
    fn submit(&self, r: RoomRef, c: Command, _: u64) -> Pending<'_, Outcome> {
        Box::pin(async move {
            let client = |operation: String| -> Reply<Outcome> {
                Ok(Outcome::Receipt(Response::Client(serde_json::from_value(
                    json!({"operation":operation,"room":r,"revision":self.store.load(&r.id)?.revision,"status":"accepted"}),
                )?)))
            };
            match c {
                Command::Client {
                    command: ClientCommand::Create(body),
                    ..
                } => {
                    let room: Room = serde_json::from_value(json!({
                        "kuvo":1,"room":r,"creator":"user","leader":body.leader,"name":"New Group Chat","createdAt":NOW,"updatedAt":NOW,"revision":1,
                        "state":"awaitingPurpose","members":[],"agenda":[],"messages":[],"viewedThrough":0,"mentions":[],"requests":[],"checks":[],"tasks":[],"outbox":[],"receipts":[]
                    }))?;
                    self.commit(&room)?;
                    client(body.operation)
                }
                Command::Client {
                    command: ClientCommand::Send(body),
                    ..
                } => {
                    let mut room = self.store.load(&r.id)?;
                    room.state = RoomState::Planning;
                    room.purpose = Some(body.text.clone());
                    post(&mut room, None, body.text);
                    self.commit(&room)?;
                    client(body.operation)
                }
                Command::Client {
                    command: ClientCommand::Viewed(body),
                    ..
                } => {
                    let mut room = self.store.load(&r.id)?;
                    room.viewed_through = body.through.as_u64().unwrap();
                    room.revision += 1;
                    self.commit(&room)?;
                    client(body.operation)
                }
                Command::Client {
                    command: ClientCommand::Stop(body),
                    ..
                } => {
                    let mut room = self.store.load(&r.id)?;
                    room.state = RoomState::Closed;
                    room.revision += 1;
                    self.commit(&room)?;
                    client(body.operation)
                }
                Command::Tool(call)
                    if call.grant == self.store.load(&r.id)?.grant.map(|g| g.key) =>
                {
                    let RoomTool::RoomSay(say) = call.tool else {
                        return Err(RoomError::Conflict);
                    };
                    let mut room = self.store.load(&r.id)?;
                    post(&mut room, Some(call.member), say.text);
                    room.grant = None;
                    self.commit(&room)?;
                    Ok(Outcome::Receipt(Response::Tool(ToolReceipt {
                        operation: call.operation,
                        room: r,
                        revision: room.revision,
                        outcome: ToolOutcome::Said {
                            sequence: room.messages.len() as u64,
                        },
                    })))
                }
                Command::Delivered { .. } => Ok(Outcome::Applied),
                Command::Resume => {
                    self.publish(self.store.load(&r.id)?);
                    Ok(Outcome::Applied)
                }
                _ => Err(RoomError::Conflict),
            }
        })
    }
}
fn post(room: &mut Room, author: Option<MemberId>, text: String) {
    room.revision += 1;
    room.messages.push(Message {
        sequence: room.messages.len() as u64 + 1,
        at: NOW as u64,
        kind: if author.is_some() {
            MessageKind::Speech
        } else {
            MessageKind::User
        },
        author,
        text,
        reply_to: None,
        mentions: vec![],
        attachments: vec![],
        result_id: None,
    });
}

#[tokio::test]
async fn a_released_peer_is_named_but_never_offered_a_room() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let (a, _b, relay) = pair(false).await;
        let picker = a.route("kuvo/rooms/candidates", None, 200).await;
        assert_eq!(
            picker["computers"][1]["notice"],
            "Update Atlas to join group chats."
        );
        let room = json!({"host":encode(&public(ATLAS)),"id":"room_beta"});
        let err = a
            .route(
                "kuvo/rooms/room_beta/stop",
                Some(json!({"operation":"end","room":room})),
                503,
            )
            .await;
        assert!(err.to_string().contains("Update Atlas to join group chats."));
        assert!(a.script.store.journals().unwrap().is_empty());
        relay.abort();
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn headless_residents_forward_one_public_turn_and_merge_its_room_without_the_main() {
    tokio::time::timeout(Duration::from_secs(20), async {
        let (a, mut b, relay) = pair(true).await;
        let host = a.rooms.here();
        let remote = b.rooms.here();
        let mut rows = b.rooms.list().await.unwrap();
        let create = json!({"operation":"create","host":host,"leader":"bot_ivy"});
        let receipt = b.route("kuvo/rooms", Some(create.clone()), 200).await;
        assert_eq!(receipt["status"], "accepted");
        let r: RoomRef = serde_json::from_value(receipt["room"].clone()).unwrap();
        assert_eq!(r.host, host);
        assert_eq!(b.route("kuvo/rooms", Some(create), 200).await, receipt);
        let path = format!("kuvo/rooms/{}", r.id);
        let first = json!({"operation":"first","room":r,"text":"Which index?"});
        b.route("kuvo/rooms/room_wrong/send", Some(first.clone()), 409)
            .await;
        b.route(&format!("{path}/send"), Some(first.clone()), 200)
            .await;
        let mut changed = first.clone();
        changed["text"] = "Other".into();
        b.route(&format!("{path}/send"), Some(changed), 409).await;
        b.route(&format!("{path}/send"), Some(first), 200).await;
        let mut detail = b.rooms.detail(r.clone(), 0).await.unwrap();
        assert_eq!(detail.borrow().page.as_ref().unwrap().messages.len(), 1);
        let mut room = a.script.store.load(&r.id).unwrap();
        let key = GrantKey {
            room: r.clone(),
            revision: room.revision,
            grant: "grant_a".into(),
            member: MemberId::Session("ses_neon".into()),
            computer: remote.clone(),
            conversation: "ses_neon".into(),
            prompt: "prompt_one".into(),
        };
        let grant = Grant {
            key: key.clone(),
            kind: GrantKind::Speak,
            question: "Which index?".into(),
            needs: vec![],
            answer_by: NOW as u64 + 60_000,
        };
        room.members.push(Member {
            spec: MemberSpec::Session("ses_neon".into()),
            name: "Neon".into(),
            computer_name: Some("Atlas".into()),
            model: None,
            admission: AdmissionReceipt {
                operation: "admit".into(),
                member: Some(key.member.clone()),
                status: Admission::Joined,
                computer: Some(remote.clone()),
                conversation: Some(key.conversation.clone()),
                reason: None,
            },
            answer_by: None,
            unavailable: None,
            read_through: 0,
        });
        room.grant = Some(grant.clone());
        room.revision += 1;
        a.script.commit(&room).unwrap();
        let dispatch = a.script.dispatch.lock().unwrap().clone().unwrap();
        let delivery = Delivery {
            id: key.grant.clone(),
            effect: Effect::Prompt(grant.clone()),
            status: DeliveryStatus::Pending,
            reason: None,
        };
        dispatch
            .deliver(Arc::new(room.clone()), delivery.clone())
            .await
            .unwrap();
        let (got, page) = b.prompts.recv().await.unwrap();
        assert_eq!(got, grant);
        assert_eq!(page.messages, room.messages);
        dispatch.deliver(Arc::new(room), delivery).await.unwrap();
        let call = ToolCall {
            operation: "say".into(),
            computer: remote,
            conversation: key.conversation.clone(),
            member: key.member.clone(),
            prompt: key.prompt.clone(),
            grant: Some(key),
            work_source: None,
            tool: RoomTool::RoomSay(Say {
                text: "Titles and tags.".into(),
                reply_to: Some(1),
                objections: vec![],
            }),
        };
        let said = b.rooms.tool(call.clone()).await.unwrap();
        assert_eq!(said.outcome, ToolOutcome::Said { sequence: 2 });
        assert_eq!(b.rooms.tool(call).await.unwrap(), said);
        let latest = detail
            .wait_for(|d| {
                d.page
                    .as_ref()
                    .is_some_and(|p| p.through.as_u64() == Some(2))
            })
            .await
            .unwrap()
            .clone();
        let messages = &latest.page.as_ref().unwrap().messages;
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0].text, "Which index?");
        assert_eq!(messages[1].text, "Titles and tags.");
        let merged = rows
            .wait_for(|l| l.rooms.iter().any(|s| s.activity == "Titles and tags."))
            .await
            .unwrap()
            .clone();
        assert_eq!(merged.rooms.len(), 1);
        assert_eq!(merged.rooms[0].room.host, host);
        let next = b
            .route(&format!("{path}?host={host}&after=1"), None, 200)
            .await;
        assert_eq!(next["page"]["messages"].as_array().unwrap().len(), 1);
        assert_eq!(next["page"]["messages"][0]["sequence"], 2);
        assert!(b.prompts.try_recv().is_err());
        let list = b.route("kuvo/rooms", None, 200).await;
        assert_eq!(list["rooms"][0]["room"], json!(r));
        let stream = b.route("kuvo/rooms/stream", None, 200).await;
        assert_eq!(stream["rooms"][0]["room"], json!(r));
        let events = b
            .route(&format!("{path}/events?host={host}&after=0"), None, 200)
            .await;
        assert_eq!(events["page"]["through"], 2);
        let viewed = b
            .route(
                &format!("{path}/viewed"),
                Some(json!({"room":r,"operation":"view","through":2})),
                200,
            )
            .await;
        assert_eq!(viewed["status"], "accepted");
        detail.wait_for(|d| !d.summary.unread).await.unwrap();
        let stopped = b
            .route(
                &format!("{path}/stop"),
                Some(json!({"room":r,"operation":"stop"})),
                200,
            )
            .await;
        assert_eq!(stopped["status"], "accepted");
        let closed = detail
            .wait_for(|d| d.summary.state == RoomState::Closed)
            .await
            .unwrap()
            .clone();
        assert!(!closed.actions.send && !closed.actions.stop && !closed.actions.start_work);
        assert_eq!(closed.page.as_ref().unwrap().messages.len(), 2);
        let refused = b
            .route(
                &format!("{path}/start-work"),
                Some(json!({"room":r,"operation":"work","revision":1,"resultId":"old"})),
                200,
            )
            .await;
        assert_eq!(refused["status"], "failed");
        relay.abort();
    })
    .await
    .unwrap()
}

fn room_frames(peers: &ResidentPeers) -> mpsc::UnboundedReceiver<Value> {
    let mut events = peers.relay_handle().unwrap().subscribe().unwrap();
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        let mut parts = kuvo_peers::PeerMailParts::default();
        while let Ok(event) = events.recv().await {
            let kuvo_peers::relay::RelayEvent::Mail { envelope, key, .. } = &*event else {
                continue;
            };
            let mail = envelope.0.get("rooms").cloned().or_else(|| {
                parts
                    .take_part(&encode(key), envelope.0.get("roomsPart")?)
                    .map(|p| p.0)
            });
            // Detail reads are round-trip barriers. Their subscribe and
            // close packets are unrelated to the delivery being measured.
            if let Some(mail) = mail
                && !mail["delivery"]
                    .as_str()
                    .is_some_and(|id| id.starts_with("watch_") || id.starts_with("close_watch_"))
                && tx.send(mail).is_err()
            {
                break;
            }
        }
    });
    rx
}

#[tokio::test]
async fn a_busy_remote_member_receives_one_prompt_until_it_reaches_the_conversation() {
    tokio::time::timeout(Duration::from_secs(84), async {
        let (a, mut b, relay) = pair(true).await;
        b.script.busy.send_replace(true);
        let mut sent = room_frames(&b.resident);
        let mut replies = room_frames(&a.resident);
        let receipt = a
            .route(
                "kuvo/rooms",
                Some(json!({"operation":"new","host":a.rooms.here(),"leader":"bot_ivy"})),
                200,
            )
            .await;
        let r: RoomRef = serde_json::from_value(receipt["room"].clone()).unwrap();
        let mut room = a.script.store.load(&r.id).unwrap();
        post(&mut room, None, "A page of history. ".repeat(6000));
        room.state = RoomState::Discussing;
        let grant = Grant {
            key: GrantKey {
                room: r.clone(),
                revision: room.revision,
                grant: "busy".into(),
                member: MemberId::Session("ses_neon".into()),
                computer: b.rooms.here(),
                conversation: "ses_neon".into(),
                prompt: "later".into(),
            },
            kind: GrantKind::Speak,
            question: "Ready?".into(),
            needs: vec![],
            answer_by: NOW as u64 + 600_000,
        };
        room.grant = Some(grant.clone());
        a.script.commit(&room).unwrap();
        let dispatch = a.script.dispatch.lock().unwrap().clone().unwrap();
        dispatch
            .deliver(
                Arc::new(room),
                Delivery {
                    id: "busy".into(),
                    effect: Effect::Prompt(grant.clone()),
                    status: DeliveryStatus::Pending,
                    reason: None,
                },
            )
            .await
            .unwrap();
        assert_eq!(b.prompts.recv().await.unwrap().0, grant);
        let original = sent.recv().await.unwrap();
        assert_eq!(original["body"]["kind"], "grant");
        // Complete the first round trip before advancing the relay clock.
        drop(b.rooms.detail(r.clone(), 1).await.unwrap());
        // Four old retry intervals, with a real round trip as a barrier each time.
        for _ in 0..4 {
            tokio::time::pause();
            tokio::time::advance(Duration::from_secs(16)).await;
            tokio::time::resume();
            let snapshot = b.rooms.detail(r.clone(), 1).await.unwrap();
            assert_eq!(snapshot.borrow().summary.state, RoomState::Discussing);
        }
        let mut grants = 1;
        while let Ok(mail) = sent.try_recv() {
            if mail["body"]["kind"] == "grant" {
                grants += 1;
            }
        }
        assert_eq!(grants, 1);
        let duplicate: RoomMail = serde_json::from_value(original.clone()).unwrap();
        b.rooms
            .receive(a.rooms.here(), duplicate.clone())
            .await
            .unwrap();
        for _ in 0..2 {
            let queued = loop {
                let mail = replies.recv().await.unwrap();
                if mail["body"]["delivery"] == original["delivery"] {
                    break mail;
                }
            };
            assert_eq!(queued["body"]["kind"], "queued");
            assert_eq!(queued["body"]["delivery"], original["delivery"]);
        }
        b.script.busy.send_replace(false);
        let done = replies.recv().await.unwrap();
        assert_eq!(done["body"]["kind"], "delivered");
        assert_eq!(done["body"]["through"], 1);
        b.rooms.receive(a.rooms.here(), duplicate).await.unwrap();
        assert_eq!(replies.recv().await.unwrap(), done);
        assert!(b.prompts.try_recv().is_err());
        relay.abort();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn an_unconfirmed_final_reply_survives_restart_and_backs_off() {
    tokio::time::timeout(Duration::from_secs(75), async {
        let (a, b, relay) = pair(true).await;
        let mut replies = room_frames(&a.resident);
        // Simulate a missing original sender. There is no outgoing request
        // on Studio, so it cannot confirm Atlas's refusal.
        let report = RoomMail {
            kuvo: 1,
            delivery: "q_report".into(),
            body: MailKind::TaskReport {
                room: RoomRef {
                    host: b.rooms.here(),
                    id: "room_missing".parse().unwrap(),
                },
                task: "absent".into(),
                status: TaskStatus::Completed,
            },
        };
        b.rooms.receive(a.rooms.here(), report).await.unwrap();
        assert_eq!(replies.recv().await.unwrap()["body"]["kind"], "queued");
        let refused = replies.recv().await.unwrap();
        assert_eq!(refused["body"]["kind"], "refused");
        let b = b.reopen().await;
        assert_eq!(replies.recv().await.unwrap(), refused);
        // A second refusal serves as a barrier on the same relay stream.
        for (step, expected) in [(1, 1), (2, 0), (3, 1)] {
            tokio::time::pause();
            tokio::time::advance(Duration::from_secs(16)).await;
            tokio::time::resume();
            if expected == 1 {
                assert_eq!(replies.recv().await.unwrap(), refused);
            }
            let id = format!("barrier_{step}");
            b.rooms
                .receive(
                    a.rooms.here(),
                    RoomMail {
                        kuvo: 1,
                        delivery: id.clone(),
                        body: MailKind::Read {
                            room: RoomRef {
                                host: b.rooms.here(),
                                id: "room_missing".parse().unwrap(),
                            },
                            after: 0,
                        },
                    },
                )
                .await
                .unwrap();
            assert_eq!(
                replies.recv().await.unwrap()["delivery"],
                format!("reply_{id}")
            );
        }
        relay.abort();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn the_remote_directory_batches_visible_changes_and_skips_internal_saves() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let (a, b, relay) = pair(true).await;
        let mut frames = room_frames(&b.resident);
        let mut rows = b.rooms.list().await.unwrap();
        let _ = rows
            .wait_for(|l| {
                l.computers
                    .iter()
                    .all(|c| serde_json::to_value(c).unwrap()["freshness"] == "fresh")
            })
            .await
            .unwrap();
        assert_eq!(frames.recv().await.unwrap()["body"]["kind"], "directory");
        let receipt = a
            .route(
                "kuvo/rooms",
                Some(json!({"operation":"new","host":a.rooms.here(),"leader":"bot_ivy"})),
                200,
            )
            .await;
        let r: RoomRef = serde_json::from_value(receipt["room"].clone()).unwrap();
        let mut room = a.script.store.load(&r.id).unwrap();
        for text in ["First", "Second"] {
            post(&mut room, None, text.into());
            a.script.commit(&room).unwrap();
            tokio::task::yield_now().await;
        }
        let _ = rows
            .wait_for(|l| l.rooms.iter().any(|r| r.activity == "Second"))
            .await
            .unwrap();
        room.revision += 1;
        room.updated_at += 1000;
        a.script.commit(&room).unwrap();
        // Detail subscriptions still see the internal revision immediately.
        let detail = b.rooms.detail(r.clone(), 0).await.unwrap();
        assert_eq!(
            detail.borrow().summary.revision.as_u64(),
            Some(room.revision)
        );
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(3)).await;
        tokio::time::resume();
        post(&mut room, None, "Third".into());
        a.script.commit(&room).unwrap();
        let _ = rows
            .wait_for(|l| l.rooms.iter().any(|r| r.activity == "Third"))
            .await
            .unwrap();
        let mut activity = vec![];
        while let Ok(mail) = frames.try_recv() {
            if mail["body"]["kind"] == "directory" {
                activity.push(mail["body"]["list"]["rooms"][0]["activity"].clone());
            }
        }
        assert_eq!(activity, ["Second", "Third"]);
        relay.abort();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn the_remote_directory_limits_closed_rooms_and_serves_the_rest_on_request() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let (a, b, relay) = pair(true).await;
        let host = a.rooms.here();
        let receipt = a
            .route(
                "kuvo/rooms",
                Some(json!({"operation":"new","host":host,"leader":"bot_ivy"})),
                200,
            )
            .await;
        let r: RoomRef = serde_json::from_value(receipt["room"].clone()).unwrap();
        let mut closed = a.script.store.load(&r.id).unwrap();
        closed.state = RoomState::Closed;
        for i in 0..35 {
            closed.room.id = format!("room_saved_{i:02}").parse().unwrap();
            a.script.store.save(&closed, None).unwrap();
        }
        let _a = a.reopen().await;
        let mut list = b.rooms.list().await.unwrap();
        let initial = list
            .wait_for(|l| l.rooms.iter().any(|s| s.room.id == r.id.as_str()))
            .await
            .unwrap()
            .clone();
        assert_eq!(initial.rooms.len(), 33);
        let cursor = &initial.rooms.last().unwrap().room.id;
        let older = b
            .route(
                &format!("kuvo/rooms?host={host}&before={cursor}"),
                None,
                200,
            )
            .await;
        let ids = older["rooms"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["room"]["id"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(ids, ["room_saved_32", "room_saved_33", "room_saved_34"]);
        relay.abort();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn a_cancel_arriving_before_the_grant_still_fences_it_after_reopening_the_service() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let (a, mut b, relay) = pair(true).await;
        let sender = a.rooms.here();
        let room = RoomRef {
            host: sender.clone(),
            id: "room_restart".parse().unwrap(),
        };
        let key = GrantKey {
            room: room.clone(),
            revision: 7,
            grant: "g".into(),
            member: MemberId::Session("ses_neon".into()),
            computer: b.rooms.here(),
            conversation: "ses_neon".into(),
            prompt: "prompt_one".into(),
        };
        b.rooms
            .receive(
                sender.clone(),
                RoomMail {
                    kuvo: 1,
                    delivery: "cancel".into(),
                    body: MailKind::Cancel { key: key.clone() },
                },
            )
            .await
            .unwrap();
        b = b.reopen().await;
        let member = ReaderMember {
            member: key.member.clone(),
            computer: key.computer.clone(),
            name: "Neon".into(),
            available: true,
        };
        let page = ReadPage {
            room,
            revision: 7,
            state: RoomState::Discussing,
            purpose: None,
            members: vec![member],
            points: vec![],
            question: None,
            eligible: vec![],
            requests: vec![],
            messages: vec![],
            through: 0,
            more: false,
            result: None,
        };
        let grant = Grant {
            key,
            kind: GrantKind::Speak,
            question: "Which index?".into(),
            needs: vec![],
            answer_by: NOW as u64 + 60_000,
        };
        let mail = RoomMail {
            kuvo: 1,
            delivery: "late".into(),
            body: MailKind::Grant {
                grant: grant.clone(),
                page: page.clone(),
            },
        };
        b.rooms.receive(sender.clone(), mail.clone()).await.unwrap();
        b.rooms.receive(sender.clone(), mail).await.unwrap();
        assert!(b.prompts.try_recv().is_err());
        // A different live prompt remains usable. An exact retry cannot
        // prompt twice, and changing a request under the same ID conflicts.
        let mut live = grant;
        live.key.grant = "next".into();
        live.key.prompt = "prompt_two".into();
        let mut mail = RoomMail {
            kuvo: 1,
            delivery: "live".into(),
            body: MailKind::Grant {
                grant: live.clone(),
                page,
            },
        };
        b.rooms.receive(sender.clone(), mail.clone()).await.unwrap();
        b.rooms.receive(sender.clone(), mail.clone()).await.unwrap();
        assert_eq!(b.prompts.try_recv().unwrap().0, live);
        assert!(b.prompts.try_recv().is_err());
        if let MailKind::Grant { grant, .. } = &mut mail.body {
            grant.question = "New question".into()
        }
        assert!(matches!(
            b.rooms.receive(sender, mail).await,
            Err(RoomError::Conflict)
        ));
        relay.abort();
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn the_next_grant_follows_a_moved_leader_but_the_room_stays_on_studio() {
    tokio::time::timeout(Duration::from_secs(20),async{
        let (a,mut b,relay)=pair(true).await;
        let host=a.rooms.here();
        let remote=b.rooms.here();
        let receipt=a.route("kuvo/rooms",Some(json!({"operation":"lead","leader":"bot_ivy","host":host})),200).await;
        let r:RoomRef=serde_json::from_value(receipt["room"].clone()).unwrap();
        let mut room=a.script.store.load(&r.id).unwrap();
        let leader=MemberId::Bot("bot_ivy".into());
        let spec=MemberSpec::Bot("bot_ivy".into());
        room.members.push(Member{spec:spec.clone(),name:"Ivy".into(),computer_name:Some("Studio".into()),model:None,
            admission:AdmissionReceipt{operation:"admit".into(),member:Some(leader.clone()),status:Admission::Joined,computer:Some(host.clone()),conversation:Some("ses_ivy".into()),reason:None},
            answer_by:None,unavailable:None,read_through:0});
        room.state=RoomState::Planning;
        room.revision+=1;
        a.script.commit(&room).unwrap();
        // Publish the actual directories after the transfer completes.
        let mut old=(*a.resident.reader().view().local).clone();
        old.ownership.held.clear();
        a.resident.local(old).await;
        let mut new=(*b.resident.reader().view().local).clone();
        new.ownership.held.insert((RecordScope::Bot,"bot_ivy".into()));
        new.list.as_mut().unwrap().sessions.insert("ses_ivy".into(),Arc::new(serde_json::from_value(json!({
            "facts":{"kind":"bot","title":"Ivy","created":1,"updated":2,"directory":"/scratch"},"place":"bridge"
        })).unwrap()));
        new.bots=Some(serde_json::from_value(json!({"bot_ivy":{"session":"ses_ivy","name":"Ivy","now":{"state":"idle","asking":0,"working":0,"since":1}}})).unwrap());
        b.resident.local(new).await;
        let mut reader=a.resident.reader();
        let member=loop{
            if let Ok(member)=service::member(&reader,&*a.script.store,&r,&spec,"admit")
                && member.admission.computer.as_ref()==Some(&remote){break member}
            reader.changed().await.unwrap();
        };
        assert_eq!(member.admission.status,Admission::Joined);
        let key=GrantKey{room:r.clone(),revision:room.revision+1,grant:"lead_next".into(),member:leader,computer:remote,conversation:member.admission.conversation.unwrap(),prompt:"prompt_next".into()};
        let grant=Grant{key,kind:GrantKind::Choose,question:"What did you decide?".into(),needs:vec![],answer_by:NOW as u64+60_000};
        room.revision+=1;
        room.grant=Some(grant.clone());
        a.script.commit(&room).unwrap();
        let dispatch=a.script.dispatch.lock().unwrap().clone().unwrap();
        dispatch.deliver(Arc::new(room),Delivery{id:grant.key.grant.clone(),effect:Effect::Prompt(grant.clone()),status:DeliveryStatus::Pending,reason:None}).await.unwrap();
        assert_eq!(b.prompts.recv().await.unwrap().0,grant);
        let detail=b.rooms.detail(r,0).await.unwrap();
        assert_eq!(detail.borrow().summary.room.host,host);
        assert_eq!(detail.borrow().members[0].person.computer.name,"Atlas");
        relay.abort();
    }).await.unwrap()
}

#[tokio::test]
async fn reopening_both_stores_recovers_the_question_and_the_original_send_receipt() {
    tokio::time::timeout(Duration::from_secs(20), async {
        let (a, b, relay) = pair(true).await;
        let host = a.rooms.here();
        let create = json!({"operation":"create","host":host,"leader":"bot_ivy"});
        let receipt = b.route("kuvo/rooms", Some(create), 200).await;
        let room: RoomRef = serde_json::from_value(receipt["room"].clone()).unwrap();
        let path = format!("kuvo/rooms/{}/send", room.id);
        let command = json!({"room":room,"operation":"first","text":"What should we index?"});
        let original = b.route(&path, Some(command.clone()), 200).await;
        assert_eq!(original["status"], "accepted");
        let snapshot = a.script.store.load(&room.id).unwrap();
        assert_eq!(snapshot.messages.len(), 1);
        assert_eq!(original["revision"], snapshot.revision);
        let a = a.reopen().await;
        let b = b.reopen().await;
        let list = a.route("kuvo/rooms", None, 200).await;
        assert_eq!(list["rooms"][0]["room"], json!(room));
        // Replay at both boundaries. The serving computer can return its
        // receipt locally, but the host must also handle a late relay copy.
        let late = b
            .script
            .store
            .journals()
            .unwrap()
            .into_iter()
            .find(|j| {
                j.direction == Direction::Outgoing
                    && matches!(
                        &j.mail.body,
                        MailKind::Client {
                            command: ClientCommand::Send(_)
                        }
                    )
            })
            .unwrap();
        a.rooms.receive(b.rooms.here(), late.mail).await.unwrap();
        assert_eq!(b.route(&path, Some(command), 200).await, original);
        let detail = b.rooms.detail(room.clone(), 0).await.unwrap();
        let detail = detail.borrow();
        assert_eq!(detail.purpose.as_deref(), Some("What should we index?"));
        assert_eq!(detail.page.as_ref().unwrap().messages.len(), 1);
        assert_eq!(a.script.store.load(&room.id).unwrap(), snapshot);
        relay.abort();
    })
    .await
    .unwrap();
}

fn forward(mut one: TestRelay, mut two: TestRelay) -> tokio::task::JoinHandle<()> {
    let task = tokio::spawn(async move {
        loop {
            let (frame, from, to) = tokio::select! {
                frame=one.binary()=>(frame,STUDIO,&mut two),
                frame=two.binary()=>(frame,ATLAS,&mut one),
            };
            if frame.first() == Some(&2) {
                to.send(frames::relay_send(&address_of(&from), &frame[17..]))
                    .await;
            }
        }
    });
    task
}
