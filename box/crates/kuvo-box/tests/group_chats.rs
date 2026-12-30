//! Two real resident directories, relay sockets, encrypted mail, Group chats services
//! and route dispatchers. The relay forwards sealed frames. Both services
//! use their own on-disk Store. The actor and voices are scripted.
#[path = "group_chats/native.rs"]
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
use kuvo_work::group_chats::{service::GroupChats, store::Store, *};
use relay::{TestRelay, public};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::{mpsc, oneshot, watch};

const NOW: i64 = 1_800_000_000_000;
/// How many of the features of Group chats today's Kuvo has, and one from before it said when a chat
/// was made (`connect_as`).
const NEWEST: usize = 7;
const BEFORE_CREATED: usize = 3;
const STUDIO: [u8; 32] = [11; 32];
const ATLAS: [u8; 32] = [12; 32];

struct Side {
    home: tempfile::TempDir,
    resident: ResidentPeers,
    script: Arc<Script>,
    group_chats: GroupChats,
    prompts: mpsc::UnboundedReceiver<(Grant, ReadPage)>,
}
impl Side {
    async fn start(key: [u8; 32], other: [u8; 32], enabled: bool) -> (Self, TestRelay) {
        Self::start_as(key, other, enabled, NEWEST).await
    }

    async fn start_as(key: [u8; 32], other: [u8; 32], enabled: bool, served: usize) -> (Self, TestRelay) {
        let home = tempfile::tempdir().unwrap();
        let (resident, wire) = connect_as(home.path(), key, other, enabled, served, Arc::new(|| NOW)).await;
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
            waiting: watch::channel(0).0,
            limit: watch::channel(None).0,
        });
        let group_chats = GroupChats::open(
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
            group_chats,
            prompts,
        }
    }

    // Keep the authenticated connection, discard every group chat object, and
    // resume only from the files left in this computer's temporary home.
    async fn reopen(self) -> Self {
        let Self {
            home,
            resident,
            group_chats,
            script,
            prompts,
        } = self;
        drop((group_chats, script, prompts));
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
            Arc::new(self.group_chats.clone()),
            self.group_chats.here(),
            path,
            body,
            status,
        )
        .await
    }
}

async fn request(
    service: Arc<dyn GroupChatService>,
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
    let bytes = if path.starts_with("kuvo/group_chats/stream") || path.contains("/events?") {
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

/// `served`: how many of the features of Group chats it has. An older Kuvo has the first ones alone.
async fn connect_as(
    home: &std::path::Path,
    key: [u8; 32],
    other: [u8; 32],
    enabled: bool,
    served: usize,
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
        if enabled { &[kuvo_peers::project_link::FEATURE, FEATURE, WISHES_FEATURE, FILES_FEATURE, CREATED_FEATURE, FROM_FEATURE, MANAGE_FEATURE, CALL_OFF_FEATURE][..=served] } else { &[] },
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
    /// Prompts it still waits to see in a conversation.
    waiting: watch::Sender<usize>,
    limit: watch::Sender<Option<Limit>>,
    saved: Mutex<HashMap<GroupChatId, watch::Sender<Arc<GroupChat>>>>,
    store: Arc<Store>,
    dispatch: Mutex<Option<Arc<dyn Dispatch>>>,
    prompts: mpsc::UnboundedSender<(Grant, ReadPage)>,
}
impl Script {
    fn commit(&self, group_chat: &GroupChat) -> Reply<()> {
        let previous = (group_chat.revision > 1).then(|| group_chat.revision - 1);
        self.store.save(group_chat, previous)?;
        self.publish(group_chat.clone());
        Ok(())
    }

    fn publish(&self, group_chat: GroupChat) {
        let mut saved = self.saved.lock().unwrap();
        let id = group_chat.group_chat.id.clone();
        let group_chat = Arc::new(group_chat);
        saved.entry(id).or_insert_with(|| watch::channel(group_chat.clone()).0).send_replace(group_chat);
    }
}
struct OtherEffects;
impl Dispatch for OtherEffects {
    fn deliver(&self, _: Arc<GroupChat>, _: Delivery) -> Pending<'_, ()> {
        Box::pin(async { Err(GroupChatError::Unsupported) })
    }
}
impl Voice for Script {
    fn admit(&self, _: Invitation, _: Option<FreshSession>, _: Option<StartLead>) -> Pending<'_, AdmissionReceipt> {
        Box::pin(async { Err(GroupChatError::Unsupported) })
    }
    fn prompt(&self, g: Grant, p: ReadPage) -> Pending<'_, ()> {
        Box::pin(async move {
            struct Waits<'a>(&'a watch::Sender<usize>);
            impl Drop for Waits<'_> {
                fn drop(&mut self) {
                    self.0.send_modify(|n| *n -= 1);
                }
            }
            self.waiting.send_modify(|n| *n += 1);
            let _waits = Waits(&self.waiting);
            let mut busy = self.busy.subscribe();
            self.prompts.send((g, p)).unwrap();
            let _ready = busy.wait_for(|held| !held).await.unwrap();
            Ok(())
        })
    }
    fn follow(&self, _: GrantKey) -> Pending<'_, TurnEnd> {
        Box::pin(std::future::pending())
    }
    fn limited(&self, _: GrantKey, was: Option<Limit>) -> Pending<'_, Option<Limit>> {
        Box::pin(async move { Ok(self.limit.subscribe().wait_for(|now| *now != was).await.unwrap().clone()) })
    }
    fn cancel(&self, _: GrantKey) -> Pending<'_, ()> {
        Box::pin(async { Ok(()) })
    }
    fn inform(&self, _: GroupChatRef, _: MemberId, _: Option<Tell>) -> Pending<'_, ()> {
        Box::pin(async { Ok(()) })
    }
}

impl GroupChatActor for Script {
    fn watch(&self, r: &GroupChatRef) -> Reply<watch::Receiver<Arc<GroupChat>>> {
        self.saved
            .lock()
            .unwrap()
            .get(&r.id)
            .filter(|s| s.borrow().group_chat == *r)
            .map(|s| s.subscribe())
            .ok_or(GroupChatError::Missing)
    }
    fn submit(&self, r: GroupChatRef, c: Command, _: u64) -> Pending<'_, Outcome> {
        Box::pin(async move {
            let client = |operation: String| -> Reply<Outcome> {
                Ok(Outcome::Receipt(Response::Client(serde_json::from_value(
                    json!({"operation":operation,"groupChat":r,"revision":self.store.load(&r.id)?.revision,"status":"accepted"}),
                )?)))
            };
            match c {
                Command::Client {
                    command: ClientCommand::Create(body),
                    ..
                } => {
                    let group_chat: GroupChat = serde_json::from_value(json!({
                        "kuvo":2,"groupChat":r,"creator":"user","leader":body.leader,"name":"New Group Chat","createdAt":NOW,"updatedAt":NOW,"revision":1,
                        "state":"awaitingPurpose","members":[],"agenda":[],"messages":[],"viewedThrough":0,"asked":[],"scopes":[],"reserved":[],"leaderDue":false,"requests":[],"checks":[],"results":[],"outbox":[],"receipts":[]
                    }))?;
                    self.commit(&group_chat)?;
                    client(body.operation)
                }
                Command::Client {
                    command: ClientCommand::Send(body),
                    ..
                } => {
                    let mut group_chat = self.store.load(&r.id)?;
                    group_chat.state = GroupChatState::Planning;
                    group_chat.purpose = Some(body.text.clone());
                    post(&mut group_chat, None, body.text);
                    self.commit(&group_chat)?;
                    client(body.operation)
                }
                Command::Client {
                    command: ClientCommand::Viewed(body),
                    ..
                } => {
                    let mut group_chat = self.store.load(&r.id)?;
                    group_chat.viewed_through = body.through.as_u64().unwrap();
                    group_chat.revision += 1;
                    self.commit(&group_chat)?;
                    client(body.operation)
                }
                Command::Client {
                    command: ClientCommand::Stop(body),
                    ..
                } => {
                    let mut group_chat = self.store.load(&r.id)?;
                    group_chat.state = GroupChatState::Resting;
                    group_chat.revision += 1;
                    self.commit(&group_chat)?;
                    client(body.operation)
                }
                Command::Tool(call)
                    if call.grant == self.store.load(&r.id)?.grant.map(|g| g.key) =>
                {
                    let GroupChatTool::GroupChatSay(say) = call.tool else {
                        return Err(GroupChatError::Conflict);
                    };
                    let mut group_chat = self.store.load(&r.id)?;
                    post(&mut group_chat, Some(call.member), say.text);
                    group_chat.grant = None;
                    self.commit(&group_chat)?;
                    Ok(Outcome::Receipt(Response::Tool(ToolReceipt {
                        operation: call.operation,
                        group_chat: r,
                        revision: group_chat.revision,
                        outcome: ToolOutcome::Said {
                            sequence: group_chat.messages.len() as u64,
                        },
                    })))
                }
                Command::Delivered { .. } => Ok(Outcome::Applied),
                Command::Settled { key, .. } => {
                    let mut group_chat = self.store.load(&r.id)?;
                    if group_chat.grant.as_ref().is_some_and(|g| g.key == key) {
                        group_chat.grant = None;
                        group_chat.revision += 1;
                        self.commit(&group_chat)?;
                    }
                    Ok(Outcome::Applied)
                }
                Command::Resume => {
                    self.publish(self.store.load(&r.id)?);
                    Ok(Outcome::Applied)
                }
                _ => Err(GroupChatError::Conflict),
            }
        })
    }
}
fn post(group_chat: &mut GroupChat, author: Option<MemberId>, text: String) {
    group_chat.revision += 1;
    group_chat.messages.push(Message {
        sequence: group_chat.messages.len() as u64 + 1,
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
        files: vec![],
        result_id: None,
        answers: None,
        turn: None,
    });
}

#[tokio::test]
async fn a_released_peer_is_named_but_never_offered_a_group_chat() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let (a, _b, relay) = pair(false).await;
        let picker = a.route("kuvo/group_chats/candidates", None, 200).await;
        assert_eq!(
            picker["computers"][1]["notice"],
            "Update Atlas to join group chats."
        );
        let group_chat = json!({"host":encode(&public(ATLAS)),"id":"group_chat_beta"});
        let err = a
            .route(
                "kuvo/group_chats/group_chat_beta/stop",
                Some(json!({"operation":"end","groupChat":group_chat})),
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
async fn headless_residents_forward_one_public_turn_and_merge_its_group_chat_without_the_main() {
    tokio::time::timeout(Duration::from_secs(20), async {
        let (a, mut b, relay) = pair(true).await;
        let host = a.group_chats.here();
        let remote = b.group_chats.here();
        let mut rows = b.group_chats.list().await.unwrap();
        let create = json!({"operation":"create","host":host,"leader":"bot_ivy"});
        let receipt = b.route("kuvo/group_chats", Some(create.clone()), 200).await;
        assert_eq!(receipt["status"], "accepted");
        let r: GroupChatRef = serde_json::from_value(receipt["groupChat"].clone()).unwrap();
        assert_eq!(r.host, host);
        assert_eq!(b.route("kuvo/group_chats", Some(create), 200).await, receipt);
        let path = format!("kuvo/group_chats/{}", r.id);
        let first = json!({"operation":"first","groupChat":r,"text":"Which index?"});
        b.route("kuvo/group_chats/group_chat_wrong/send", Some(first.clone()), 409)
            .await;
        b.route(&format!("{path}/send"), Some(first.clone()), 200)
            .await;
        let mut changed = first.clone();
        changed["text"] = "Other".into();
        b.route(&format!("{path}/send"), Some(changed), 409).await;
        b.route(&format!("{path}/send"), Some(first), 200).await;
        let mut detail = b.group_chats.detail(r.clone(), 0.into()).await.unwrap();
        assert_eq!(detail.borrow().page.as_ref().unwrap().messages.len(), 1);
        let mut group_chat = a.script.store.load(&r.id).unwrap();
        let key = GrantKey {
            group_chat: r.clone(),
            revision: group_chat.revision,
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
            since: NOW as u64,
            through: 1,
            work: false,
        };
        group_chat.members.push(Member {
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
            invited_at: None,
            unavailable: None,
            read_through: 0,
        });
        group_chat.grant = Some(grant.clone());
        group_chat.revision += 1;
        a.script.commit(&group_chat).unwrap();
        let dispatch = a.script.dispatch.lock().unwrap().clone().unwrap();
        let delivery = Delivery {
            id: key.grant.clone(),
            effect: Effect::Prompt(grant.clone()),
            title: None,
            status: DeliveryStatus::Pending,
            reason: None,
        };
        dispatch
            .deliver(Arc::new(group_chat.clone()), delivery.clone())
            .await
            .unwrap();
        let (got, page) = b.prompts.recv().await.unwrap();
        assert_eq!(got, grant);
        assert_eq!(page.messages, group_chat.messages);
        dispatch.deliver(Arc::new(group_chat), delivery).await.unwrap();
        let call = ToolCall {
            operation: "say".into(),
            computer: remote,
            conversation: key.conversation.clone(),
            member: key.member.clone(),
            prompt: key.prompt.clone(),
            grant: Some(key),
            work_source: None, whole: None,
            tool: GroupChatTool::GroupChatSay(Say {
                group_chat: None,
                text: "Titles and tags.".into(),
                reply_to: Some(1),
                objections: vec![],
            }),
        };
        let said = b.group_chats.tool(call.clone()).await.unwrap();
        assert_eq!(said.outcome, ToolOutcome::Said { sequence: 2 });
        assert_eq!(b.group_chats.tool(call).await.unwrap(), said);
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
            .wait_for(|l| l.group_chats.iter().any(|s| s.activity.ends_with(": Titles and tags.")))
            .await
            .unwrap()
            .clone();
        assert_eq!(merged.group_chats.len(), 1);
        assert_eq!(merged.group_chats[0].group_chat.host, host);
        let next = b
            .route(&format!("{path}?host={host}&after=1"), None, 200)
            .await;
        assert_eq!(next["page"]["messages"].as_array().unwrap().len(), 1);
        assert_eq!(next["page"]["messages"][0]["sequence"], 2);
        assert!(b.prompts.try_recv().is_err());
        let list = b.route("kuvo/group_chats", None, 200).await;
        assert_eq!(list["groupChats"][0]["groupChat"], json!(r));
        let stream = b.route("kuvo/group_chats/stream", None, 200).await;
        assert_eq!(stream["groupChats"][0]["groupChat"], json!(r));
        let events = b
            .route(&format!("{path}/events?host={host}&after=0"), None, 200)
            .await;
        assert_eq!(events["page"]["through"], 2);
        let viewed = b
            .route(
                &format!("{path}/viewed"),
                Some(json!({"groupChat":r,"operation":"view","through":2})),
                200,
            )
            .await;
        assert_eq!(viewed["status"], "accepted");
        detail.wait_for(|d| !d.summary.unread).await.unwrap();
        let stopped = b
            .route(
                &format!("{path}/stop"),
                Some(json!({"groupChat":r,"operation":"stop"})),
                200,
            )
            .await;
        assert_eq!(stopped["status"], "accepted");
        let rested = detail
            .wait_for(|d| d.summary.state == GroupChatState::Resting)
            .await
            .unwrap()
            .clone();
        assert!(rested.actions.send && !rested.actions.stop && rested.asks.is_none());
        assert_eq!(rested.page.as_ref().unwrap().messages.len(), 2);
        let refused = b
            .route(
                &format!("{path}/answer"),
                Some(json!({"groupChat":r,"operation":"work","ask":"split:old","yes":true})),
                200,
            )
            .await;
        assert_eq!(refused["status"], "failed");
        relay.abort();
    })
    .await
    .unwrap()
}

fn group_chat_frames(peers: &ResidentPeers) -> mpsc::UnboundedReceiver<Value> {
    let mut events = peers.relay_handle().unwrap().subscribe().unwrap();
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        let mut parts = kuvo_peers::PeerMailParts::default();
        while let Ok(event) = events.recv().await {
            let kuvo_peers::relay::RelayEvent::Mail { envelope, key, .. } = &*event else {
                continue;
            };
            let mail = envelope.0.get("groupChats").cloned().or_else(|| {
                parts
                    .take_part(&encode(key), envelope.0.get("groupChatsPart")?)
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
        let mut sent = group_chat_frames(&b.resident);
        let mut replies = group_chat_frames(&a.resident);
        let receipt = a
            .route(
                "kuvo/group_chats",
                Some(json!({"operation":"new","host":a.group_chats.here(),"leader":"bot_ivy"})),
                200,
            )
            .await;
        let r: GroupChatRef = serde_json::from_value(receipt["groupChat"].clone()).unwrap();
        let mut group_chat = a.script.store.load(&r.id).unwrap();
        post(&mut group_chat, None, "A page of history. ".repeat(6000));
        group_chat.state = GroupChatState::Discussing;
        let grant = Grant {
            key: GrantKey {
                group_chat: r.clone(),
                revision: group_chat.revision,
                grant: "busy".into(),
                member: MemberId::Session("ses_neon".into()),
                computer: b.group_chats.here(),
                conversation: "ses_neon".into(),
                prompt: "later".into(),
            },
            kind: GrantKind::Speak,
            question: "Ready?".into(),
            needs: vec![],
            since: NOW as u64,
            through: 1,
            work: false,
        };
        group_chat.grant = Some(grant.clone());
        a.script.commit(&group_chat).unwrap();
        let dispatch = a.script.dispatch.lock().unwrap().clone().unwrap();
        dispatch
            .deliver(
                Arc::new(group_chat),
                Delivery {
                    id: "busy".into(),
                    effect: Effect::Prompt(grant.clone()),
                    title: None,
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
        drop(b.group_chats.detail(r.clone(), 1.into()).await.unwrap());
        // Four old retry intervals, with a real round trip as a barrier each time.
        for _ in 0..4 {
            tokio::time::pause();
            tokio::time::advance(Duration::from_secs(16)).await;
            tokio::time::resume();
            let snapshot = b.group_chats.detail(r.clone(), 1.into()).await.unwrap();
            assert_eq!(snapshot.borrow().summary.state, GroupChatState::Discussing);
        }
        let mut grants = 1;
        while let Ok(mail) = sent.try_recv() {
            if mail["body"]["kind"] == "grant" {
                grants += 1;
            }
        }
        assert_eq!(grants, 1);
        let duplicate: GroupChatMail = serde_json::from_value(original.clone()).unwrap();
        b.group_chats
            .receive(a.group_chats.here(), duplicate.clone())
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
        b.group_chats.receive(a.group_chats.here(), duplicate).await.unwrap();
        assert_eq!(replies.recv().await.unwrap(), done);
        assert!(b.prompts.try_recv().is_err());
        relay.abort();
    })
    .await
    .unwrap();
}

/// What a newer computer asks for in a way this one can't read isn't answered, so it's kept there and
/// sent again. Once this one can read it, the same delivery is done as if it came for the first time.
#[tokio::test]
async fn mail_this_version_cant_read_is_taken_once_it_can() {
    tokio::time::timeout(Duration::from_secs(20), async {
        let (a, b, relay) = pair(true).await;
        let mut replies = group_chat_frames(&b.resident);
        let host = a.group_chats.here();
        let create = json!({"operation":"create","host":host,"leader":"bot_ivy"});
        let group_chat = b.route("kuvo/group_chats", Some(create), 200).await["groupChat"].clone();
        assert_eq!(replies.recv().await.unwrap()["body"]["kind"], "clientReceipt");
        let members = b.resident.reader().view().roster.members.clone();
        let to = members.iter().find(|m| encode(&m.key) == host).and_then(|m| m.host()).unwrap();
        let relay_handle = b.resident.relay_handle().unwrap();
        let send = async |delivery: &str, body: Value| {
            let mail = json!({"at": NOW, "groupChats": {"kuvo": 1, "delivery": delivery, "body": body}});
            relay_handle.sender.mail(to.clone(), kuvo_wire::mail::Envelope(mail.as_object().unwrap().clone())).await.unwrap();
        };
        let said = json!({"operation":"first","groupChat":group_chat,"text":"Which index?"});
        let mut later = said.clone();
        later["tone"] = "calm".into();
        let client = |body: &Value| json!({"kind": "client", "command": {"action": "send", "body": body}});
        send("first", client(&later)).await;
        // (Answered after it on the same stream: by then the one before was read.)
        send("barrier", json!({"kind": "client", "command": {"action": "send", "body":
            {"operation":"barrier","groupChat":{"host":host,"id":"group_chat_missing"},"text":"There?"}}})).await;
        assert_eq!(replies.recv().await.unwrap()["delivery"], "reply_barrier");
        let id: GroupChatId = serde_json::from_value(group_chat["id"].clone()).unwrap();
        assert!(a.script.store.load(&id).unwrap().messages.is_empty());
        send("first", client(&said)).await;
        let reply = replies.recv().await.unwrap();
        assert_eq!((&reply["delivery"], &reply["body"]["receipt"]["status"]), (&json!("reply_first"), &json!("accepted")));
        assert_eq!(a.script.store.load(&id).unwrap().messages.len(), 1);
        relay.abort();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn an_unconfirmed_final_reply_survives_restart_and_backs_off() {
    tokio::time::timeout(Duration::from_secs(75), async {
        let (a, b, relay) = pair(true).await;
        let mut replies = group_chat_frames(&a.resident);
        // Simulate a missing original sender. There is no outgoing request
        // on Studio, so it cannot confirm Atlas's refusal.
        let report = GroupChatMail {
            kuvo: 1,
            delivery: "q_report".into(),
            body: MailKind::TaskReport {
                group_chat: GroupChatRef {
                    host: b.group_chats.here(),
                    id: "group_chat_missing".parse().unwrap(),
                },
                task: "absent".into(),
                status: TaskStatus::Completed,
                reason: None,
            },
        };
        b.group_chats.receive(a.group_chats.here(), report).await.unwrap();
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
            b.group_chats
                .receive(
                    a.group_chats.here(),
                    GroupChatMail {
                        kuvo: 1,
                        delivery: id.clone(),
                        body: MailKind::Read {
                            group_chat: GroupChatRef {
                                host: b.group_chats.here(),
                                id: "group_chat_missing".parse().unwrap(),
                            },
                            after: 0,
                            newest: false,
                            before: None,
                            changes: false,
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
        let mut frames = group_chat_frames(&b.resident);
        let mut rows = b.group_chats.list().await.unwrap();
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
                "kuvo/group_chats",
                Some(json!({"operation":"new","host":a.group_chats.here(),"leader":"bot_ivy"})),
                200,
            )
            .await;
        let r: GroupChatRef = serde_json::from_value(receipt["groupChat"].clone()).unwrap();
        let mut group_chat = a.script.store.load(&r.id).unwrap();
        for text in ["First", "Second"] {
            post(&mut group_chat, None, text.into());
            a.script.commit(&group_chat).unwrap();
            tokio::task::yield_now().await;
        }
        let _ = rows
            .wait_for(|l| l.group_chats.iter().any(|r| r.activity == "You: Second"))
            .await
            .unwrap();
        group_chat.revision += 1;
        group_chat.updated_at += 1000;
        a.script.commit(&group_chat).unwrap();
        // Detail subscriptions still see the internal revision immediately.
        let detail = b.group_chats.detail(r.clone(), 0.into()).await.unwrap();
        assert_eq!(
            detail.borrow().summary.revision.as_u64(),
            Some(group_chat.revision)
        );
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(3)).await;
        tokio::time::resume();
        post(&mut group_chat, None, "Third".into());
        a.script.commit(&group_chat).unwrap();
        let _ = rows
            .wait_for(|l| l.group_chats.iter().any(|r| r.activity == "You: Third"))
            .await
            .unwrap();
        let mut activity = vec![];
        while let Ok(mail) = frames.try_recv() {
            if mail["body"]["kind"] == "directory" {
                activity.push(mail["body"]["list"]["groupChats"][0]["activity"].clone());
            }
        }
        assert_eq!(activity, ["You: Second", "You: Third"]);
        relay.abort();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn the_group_chats_of_every_computer_are_in_one_order_that_nothing_said_changes() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let (a, b, relay) = pair(true).await;
        b.holds(RecordScope::Bot, "bot_onyx").await;
        let mut group_chats = vec![];
        for (side, name, leader) in [(&a, "Release", "bot_ivy"), (&b, "launch", "bot_onyx"), (&a, "Design", "bot_ivy")] {
            let receipt = side.route("kuvo/group_chats", Some(json!({"operation":name,"host":side.group_chats.here(),"leader":leader})), 200).await;
            let r: GroupChatRef = serde_json::from_value(receipt["groupChat"].clone()).unwrap();
            let mut group_chat = side.script.store.load(&r.id).unwrap();
            group_chat.revision += 1;
            group_chat.name = name.into();
            side.script.commit(&group_chat).unwrap();
            group_chats.push((side, group_chat));
        }
        let names = |list: &GroupChatList| list.group_chats.iter().map(|row| row.name.clone()).collect::<Vec<_>>();
        let mut lists = [a.group_chats.list().await.unwrap(), b.group_chats.list().await.unwrap()];
        for list in &mut lists {
            let said = list.wait_for(|list| ["Design", "launch", "Release"].iter().all(|name| list.group_chats.iter().any(|row| row.name == *name))).await.unwrap().clone();
            assert_eq!(names(&said), ["Design", "launch", "Release"]);
        }
        // Each speaks, one after another: every one of them would be the latest once.
        for (nth, (side, group_chat)) in group_chats.iter_mut().enumerate() {
            post(group_chat, None, format!("Said {nth}"));
            group_chat.messages.last_mut().unwrap().at += 1000 * (nth as u64 + 1);
            side.script.commit(group_chat).unwrap();
            for list in &mut lists {
                let said = list.wait_for(|list| list.group_chats.iter().any(|row| row.activity == format!("You: Said {nth}"))).await.unwrap().clone();
                assert_eq!(names(&said), ["Design", "launch", "Release"], "after {nth}");
            }
        }
        relay.abort();
    })
    .await
    .unwrap();
}

/// When a chat was made goes with its row, and only to a computer that reads it: one from before
/// refuses a list with a word it doesn't know.
#[tokio::test]
async fn when_a_chat_was_made_goes_only_to_a_computer_that_reads_it() {
    for served in [NEWEST, BEFORE_CREATED] {
        tokio::time::timeout(Duration::from_secs(15), async {
            let (a, one) = Side::start(STUDIO, ATLAS, true).await;
            let (b, two) = Side::start_as(ATLAS, STUDIO, true, served).await;
            let relay = forward(one, two);
            tokio::join!(a.ready(), b.ready());
            let mut frames = group_chat_frames(&b.resident);
            let receipt = a.route("kuvo/group_chats", Some(json!({"operation":"new","host":a.group_chats.here(),"leader":"bot_ivy"})), 200).await;
            let id = receipt["groupChat"]["id"].as_str().unwrap().to_owned();
            let made = |list: &GroupChatList| list.group_chats.iter().find(|row| row.group_chat.id == id).map(|row| row.created_at.as_ref().and_then(|at| at.as_u64()));
            let expected = (served == NEWEST).then_some(NOW as u64);
            let mut there = b.group_chats.list().await.unwrap();
            let said = there.wait_for(|list| made(list).is_some()).await.unwrap().clone();
            assert_eq!(made(&said), Some(expected));
            assert_eq!(made(&a.group_chats.list().await.unwrap().borrow()), Some(Some(NOW as u64)), "its own computer always knows");
            // An app from before refuses a list that says it, on either computer: only one that asks gets it.
            for list in ["kuvo/group_chats", "kuvo/group_chats/stream"] {
                let plain = a.route(list, None, 200).await;
                assert!(plain["groupChats"][0].get("createdAt").is_none() && plain["groupChats"][0]["groupChat"]["id"] == id, "{plain}");
                assert_eq!(a.route(&format!("{list}?created=1"), None, 200).await["groupChats"][0]["createdAt"], NOW);
            }
            // Its page never says it.
            let r: GroupChatRef = serde_json::from_value(receipt["groupChat"].clone()).unwrap();
            assert_eq!(b.group_chats.detail(r, 0.into()).await.unwrap().borrow().summary.created_at, None);
            let mut rows = 0;
            while let Ok(mail) = frames.try_recv() {
                if mail["body"]["kind"] == "detail" {
                    assert!(mail["body"]["detail"]["summary"].get("createdAt").is_none());
                }
                for row in mail["body"]["list"]["groupChats"].as_array().into_iter().flatten() {
                    rows += 1;
                    assert_eq!(row.get("createdAt").and_then(Value::as_u64), expected);
                    let mut without = row.clone();
                    without.as_object_mut().unwrap().remove("createdAt");
                    assert_eq!(row.to_string().len() - without.to_string().len(), if expected.is_some() { 26 } else { 0 });
                }
            }
            assert_eq!(rows, 1, "sent once");
            relay.abort();
        })
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn the_remote_directory_limits_resting_group_chats_and_serves_the_rest_on_request() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let (a, b, relay) = pair(true).await;
        let host = a.group_chats.here();
        let receipt = a
            .route(
                "kuvo/group_chats",
                Some(json!({"operation":"new","host":host,"leader":"bot_ivy"})),
                200,
            )
            .await;
        let r: GroupChatRef = serde_json::from_value(receipt["groupChat"].clone()).unwrap();
        let mut resting = a.script.store.load(&r.id).unwrap();
        resting.state = GroupChatState::Resting;
        for i in 0..35 {
            resting.group_chat.id = format!("group_chat_saved_{i:02}").parse().unwrap();
            a.script.store.save(&resting, None).unwrap();
        }
        let _a = a.reopen().await;
        let mut list = b.group_chats.list().await.unwrap();
        let initial = list
            .wait_for(|l| l.group_chats.iter().any(|s| s.group_chat.id == r.id.as_str()))
            .await
            .unwrap()
            .clone();
        assert_eq!(initial.group_chats.len(), 33);
        let cursor = &initial.group_chats.last().unwrap().group_chat.id;
        let older = b
            .route(
                &format!("kuvo/group_chats?host={host}&before={cursor}"),
                None,
                200,
            )
            .await;
        let ids = older["groupChats"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["groupChat"]["id"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(ids, ["group_chat_saved_32", "group_chat_saved_33", "group_chat_saved_34"]);
        relay.abort();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn a_cancel_arriving_before_the_grant_still_fences_it_after_reopening_the_service() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let (a, mut b, relay) = pair(true).await;
        let sender = a.group_chats.here();
        let group_chat = GroupChatRef {
            host: sender.clone(),
            id: "group_chat_restart".parse().unwrap(),
        };
        let key = GrantKey {
            group_chat: group_chat.clone(),
            revision: 7,
            grant: "g".into(),
            member: MemberId::Session("ses_neon".into()),
            computer: b.group_chats.here(),
            conversation: "ses_neon".into(),
            prompt: "prompt_one".into(),
        };
        b.group_chats
            .receive(
                sender.clone(),
                GroupChatMail {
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
            group_chat,
            name: None,
            revision: 7,
            state: GroupChatState::Discussing,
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
            since: NOW as u64,
            through: 0,
            work: false,
        };
        let mail = GroupChatMail {
            kuvo: 1,
            delivery: "late".into(),
            body: MailKind::Grant {
                grant: grant.clone(),
                page: page.clone(),
            },
        };
        b.group_chats.receive(sender.clone(), mail.clone()).await.unwrap();
        b.group_chats.receive(sender.clone(), mail).await.unwrap();
        assert!(b.prompts.try_recv().is_err());
        // A different live prompt remains usable. An exact retry cannot
        // prompt twice, and changing a request under the same ID conflicts.
        let mut live = grant;
        live.key.grant = "next".into();
        live.key.prompt = "prompt_two".into();
        let mut mail = GroupChatMail {
            kuvo: 1,
            delivery: "live".into(),
            body: MailKind::Grant {
                grant: live.clone(),
                page,
            },
        };
        b.group_chats.receive(sender.clone(), mail.clone()).await.unwrap();
        b.group_chats.receive(sender.clone(), mail.clone()).await.unwrap();
        assert_eq!(b.prompts.try_recv().unwrap().0, live);
        assert!(b.prompts.try_recv().is_err());
        if let MailKind::Grant { grant, .. } = &mut mail.body {
            grant.question = "New question".into()
        }
        assert!(matches!(
            b.group_chats.receive(sender, mail).await,
            Err(GroupChatError::Conflict)
        ));
        relay.abort();
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn the_next_grant_follows_a_moved_leader_but_the_group_chat_stays_on_studio() {
    tokio::time::timeout(Duration::from_secs(20),async{
        let (a,mut b,relay)=pair(true).await;
        let host=a.group_chats.here();
        let remote=b.group_chats.here();
        let receipt=a.route("kuvo/group_chats",Some(json!({"operation":"lead","leader":"bot_ivy","host":host})),200).await;
        let r:GroupChatRef=serde_json::from_value(receipt["groupChat"].clone()).unwrap();
        let mut group_chat=a.script.store.load(&r.id).unwrap();
        let leader=MemberId::Bot("bot_ivy".into());
        let spec=MemberSpec::Bot("bot_ivy".into());
        group_chat.members.push(Member{spec:spec.clone(),name:"Ivy".into(),computer_name:Some("Studio".into()),model:None,
            admission:AdmissionReceipt{operation:"admit".into(),member:Some(leader.clone()),status:Admission::Joined,computer:Some(host.clone()),conversation:Some("ses_ivy".into()),reason:None},
            invited_at:None,unavailable:None,read_through:0});
        group_chat.state=GroupChatState::Planning;
        group_chat.revision+=1;
        a.script.commit(&group_chat).unwrap();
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
        let key=GrantKey{group_chat:r.clone(),revision:group_chat.revision+1,grant:"lead_next".into(),member:leader,computer:remote,conversation:member.admission.conversation.unwrap(),prompt:"prompt_next".into()};
        let grant=Grant{key,kind:GrantKind::Choose,question:"What did you decide?".into(),needs:vec![],since:NOW as u64,through:0,work:false};
        group_chat.revision+=1;
        group_chat.grant=Some(grant.clone());
        a.script.commit(&group_chat).unwrap();
        let dispatch=a.script.dispatch.lock().unwrap().clone().unwrap();
        dispatch.deliver(Arc::new(group_chat),Delivery{id:grant.key.grant.clone(),effect:Effect::Prompt(grant.clone()),title:None,status:DeliveryStatus::Pending,reason:None}).await.unwrap();
        assert_eq!(b.prompts.recv().await.unwrap().0,grant);
        let detail=b.group_chats.detail(r, 0.into()).await.unwrap();
        assert_eq!(detail.borrow().summary.group_chat.host,host);
        assert_eq!(detail.borrow().members[0].person.computer.name,"Atlas");
        relay.abort();
    }).await.unwrap()
}

impl Side {
    /// A group chat kept here, where `member` on `computer` has the turn.
    async fn asks(&self, member: MemberId, computer: String) -> Grant {
        let body = json!({"operation":format!("{member:?}"),"leader":"bot_ivy","host":self.group_chats.here()});
        let receipt = self.route("kuvo/group_chats", Some(body), 200).await;
        let group_chat: GroupChatRef = serde_json::from_value(receipt["groupChat"].clone()).unwrap();
        let mut chat = self.script.store.load(&group_chat.id).unwrap();
        post(&mut chat, None, "Ready?".into());
        chat.state = GroupChatState::Discussing;
        let conversation = match &member {
            MemberId::Bot(_) => "ses_ivy",
            MemberId::Session(id) => id,
        }
        .to_owned();
        let key = GrantKey { group_chat, revision: chat.revision, grant: "turn".into(), member, computer, conversation, prompt: "prompt_turn".into() };
        let grant = Grant { key, kind: GrantKind::Speak, question: "Ready?".into(), needs: vec![], since: NOW as u64, through: 1, work: false };
        chat.grant = Some(grant.clone());
        self.script.commit(&chat).unwrap();
        grant
    }

    async fn holds(&self, scope: RecordScope, id: &str) {
        let mut local = (*self.resident.reader().view().local).clone();
        local.ownership.held.clear();
        local.ownership.held.insert((scope, id.into()));
        self.resident.local(local).await;
    }
}

// Each is the last to know how a turn ended that was given to it: the member lives on the other
// computer by then.
#[tokio::test]
async fn a_turn_ends_even_when_its_member_moved_to_another_computer_meanwhile() {
    tokio::time::timeout(Duration::from_secs(20), async {
        let (a, b, relay) = pair(true).await;
        let (studio, atlas) = (a.group_chats.here(), b.group_chats.here());
        let ivy = a.asks(MemberId::Bot("bot_ivy".into()), studio.clone()).await;
        a.script.saved.lock().unwrap().clear();
        let neon = a.asks(MemberId::Session("ses_neon".into()), atlas.clone()).await;
        let still = async |grant: &Grant| a.script.store.load(&grant.key.group_chat.id).unwrap().grant.is_some();
        a.holds(RecordScope::Session, "ses_neon").await;
        b.holds(RecordScope::Bot, "bot_ivy").await;
        let mut reader = a.resident.reader();
        loop {
            let view = reader.view();
            let of = |scope, id: &str| view.owner_of(scope, id, reader.now()).and_then(|owner| if owner.local { Some(studio.clone()) } else { owner.key.as_ref().map(|key| encode(key)) });
            if of(RecordScope::Session, "ses_neon").as_ref() == Some(&studio) && of(RecordScope::Bot, "bot_ivy").as_ref() == Some(&atlas) {
                break;
            }
            reader.changed().await.unwrap();
        }
        // Atlas says how the turn ended that it had.
        let settle = GroupChatMail { kuvo: 1, delivery: "ended".into(), body: MailKind::Settle { key: neon.key.clone(), outcome: Settlement::NoReply, cut: false, unposted: None } };
        assert!(still(&neon).await);
        let mut chat = a.script.watch(&neon.key.group_chat).unwrap();
        a.group_chats.receive(atlas, settle).await.unwrap();
        chat.wait_for(|chat| chat.grant.is_none()).await.unwrap();
        // Studio's own bot left during its turn, and Studio started again since.
        assert!(still(&ivy).await);
        let snapshot = Arc::new(a.script.store.load(&ivy.key.group_chat.id).unwrap());
        a.script.saved.lock().unwrap().clear();
        a.script.publish((*snapshot).clone());
        let dispatch = a.script.dispatch.lock().unwrap().clone().unwrap();
        let begun = Delivery { id: "turn".into(), effect: Effect::Prompt(ivy.clone()), title: None, status: DeliveryStatus::Accepted, reason: None };
        dispatch.deliver(snapshot, begun).await.unwrap();
        assert!(!still(&ivy).await);
        relay.abort();
    })
    .await
    .unwrap();
}

// Atlas was cut off as its member answered and ended its turn, and the member has moved since.
#[tokio::test]
async fn an_answer_kept_while_its_host_was_away_arrives_before_the_end_of_its_turn() {
    tokio::time::timeout(Duration::from_secs(20), async {
        let (a, b, relay) = pair(true).await;
        let (studio, atlas) = (a.group_chats.here(), b.group_chats.here());
        let neon = MemberId::Session("ses_neon".into());
        let grant = a.asks(neon.clone(), atlas.clone()).await;
        let mut chat = a.script.store.load(&grant.key.group_chat.id).unwrap();
        chat.members.push(Member {
            spec: MemberSpec::Session("ses_neon".into()), name: "Neon".into(), computer_name: Some("Atlas".into()), model: None,
            admission: AdmissionReceipt { operation: "admit".into(), member: Some(neon.clone()), status: Admission::Joined, computer: Some(atlas.clone()), conversation: Some("ses_neon".into()), reason: None },
            invited_at: None, unavailable: None, read_through: 0,
        });
        chat.revision += 1;
        a.script.commit(&chat).unwrap();
        // The word that it ended is the first to be sent again.
        let call = ToolCall {
            operation: "say".into(), member: neon, computer: atlas, conversation: "ses_neon".into(), prompt: grant.key.prompt.clone(), grant: Some(grant.key.clone()),
            work_source: None, whole: None, tool: serde_json::from_value(json!({"name":"group_chat_say","arguments":{"text":"It’s ready."}})).unwrap(),
        };
        for (delivery, body) in [("1_end", MailKind::Settle { key: grant.key.clone(), outcome: Settlement::NoReply, cut: false, unposted: None }), ("2_say", MailKind::Action { call })] {
            let mail = GroupChatMail { kuvo: 1, delivery: delivery.into(), body };
            b.script.store.save_journal(&PeerJournal { kuvo: 2, peer: studio.clone(), direction: Direction::Outgoing, mail, digest: delivery.into(), acknowledged: false, unsent: false }).unwrap();
        }
        a.holds(RecordScope::Session, "ses_neon").await;
        b.holds(RecordScope::Bot, "bot_gone").await;
        let mut reader = a.resident.reader();
        while !reader.view().owner_of(RecordScope::Session, "ses_neon", reader.now()).is_some_and(|owner| owner.local) {
            reader.changed().await.unwrap();
        }
        // Studio starts again before Atlas is back: it doesn't end the turn by itself.
        let snapshot = Arc::new(a.script.store.load(&grant.key.group_chat.id).unwrap());
        let dispatch = a.script.dispatch.lock().unwrap().clone().unwrap();
        let begun = Delivery { id: "turn".into(), effect: Effect::Prompt(grant.clone()), title: None, status: DeliveryStatus::Accepted, reason: None };
        dispatch.deliver(snapshot, begun).await.unwrap();
        let mut saved = a.script.watch(&grant.key.group_chat).unwrap();
        assert!(saved.borrow().grant.is_some());
        let _b = b.reopen().await;
        let chat = saved.wait_for(|chat| chat.grant.is_none()).await.unwrap().clone();
        assert_eq!(chat.messages.last().unwrap().text, "It’s ready.");
        relay.abort();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn a_turn_taken_back_before_it_began_leaves_nothing_watching_its_conversation() {
    tokio::time::timeout(Duration::from_secs(20), async {
        let (a, mut b, relay) = pair(true).await;
        b.script.busy.send_replace(true);
        let grant = a.asks(MemberId::Session("ses_neon".into()), b.group_chats.here()).await;
        let chat = Arc::new(a.script.store.load(&grant.key.group_chat.id).unwrap());
        let dispatch = a.script.dispatch.lock().unwrap().clone().unwrap();
        let delivery = |id: &str, effect| Delivery { id: id.into(), effect, title: None, status: DeliveryStatus::Pending, reason: None };
        dispatch.deliver(chat.clone(), delivery("turn", Effect::Prompt(grant.clone()))).await.unwrap();
        assert_eq!(b.prompts.recv().await.unwrap().0, grant);
        assert_eq!(*b.script.waiting.borrow(), 1);
        let _ = tokio::time::timeout(Duration::from_secs(2), dispatch.deliver(chat, delivery("cancel_turn", Effect::Cancel(grant.key.clone())))).await;
        let mut waiting = b.script.waiting.subscribe();
        let gone = tokio::time::timeout(Duration::from_secs(5), waiting.wait_for(|n| *n == 0)).await;
        assert!(gone.is_ok(), "it still waits for a prompt that was withdrawn");
        b.script.limit.send_replace(Some(Limit { until: None }));
        drop(b.group_chats.detail(grant.key.group_chat.clone(), 0.into()).await.unwrap());
        let said = b.script.store.journals().unwrap().into_iter().any(|j| matches!(j.mail.body, MailKind::Limited { .. }));
        assert!(!said, "a stopped chat was told of a limit");
        relay.abort();
    })
    .await
    .unwrap();
}

// The member moved to Studio before Atlas heard of the turn it was given.
#[tokio::test]
async fn a_turn_its_computer_never_got_ends_when_its_member_moves() {
    tokio::time::timeout(Duration::from_secs(20), async {
        let (a, b, relay) = pair(true).await;
        let (studio, atlas) = (a.group_chats.here(), b.group_chats.here());
        let grant = a.asks(MemberId::Session("ses_neon".into()), atlas.clone()).await;
        let page = ReadPage {
            name: None, group_chat: grant.key.group_chat.clone(), revision: grant.key.revision, state: GroupChatState::Discussing,
            purpose: None, members: vec![], points: vec![], question: None, eligible: vec![], requests: vec![],
            messages: vec![], through: 1, more: false, result: None,
        };
        a.script.store.save_journal(&PeerJournal {
            kuvo: 2, peer: atlas, direction: Direction::Outgoing, digest: "turn".into(), acknowledged: false, unsent: false,
            mail: GroupChatMail { kuvo: 1, delivery: "q_turn".into(), body: MailKind::Grant { grant: grant.clone(), page } },
        }).unwrap();
        a.holds(RecordScope::Session, "ses_neon").await;
        b.holds(RecordScope::Bot, "bot_gone").await;
        let mut reader = a.resident.reader();
        while !reader.view().owner_of(RecordScope::Session, "ses_neon", reader.now()).is_some_and(|owner| owner.local) {
            reader.changed().await.unwrap();
        }
        assert_eq!(a.group_chats.here(), studio);
        let a = a.reopen().await;
        let mut chat = a.script.watch(&grant.key.group_chat).unwrap();
        chat.wait_for(|chat| chat.grant.is_none()).await.unwrap();
        relay.abort();
    })
    .await
    .unwrap();
}

// Atlas had taken the turn in, then it was removed from the setup.
#[tokio::test]
async fn a_turn_ends_when_the_computer_that_has_it_leaves() {
    tokio::time::timeout(Duration::from_secs(20), async {
        let (a, mut b, relay) = pair(true).await;
        b.script.busy.send_replace(true);
        let grant = a.asks(MemberId::Session("ses_neon".into()), b.group_chats.here()).await;
        let chat = Arc::new(a.script.store.load(&grant.key.group_chat.id).unwrap());
        let dispatch = a.script.dispatch.lock().unwrap().clone().unwrap();
        let turn = Delivery { id: "turn".into(), effect: Effect::Prompt(grant.clone()), title: None, status: DeliveryStatus::Pending, reason: None };
        dispatch.deliver(chat, turn).await.unwrap();
        b.prompts.recv().await.unwrap();
        let sent = || a.script.store.journals().unwrap().into_iter().any(|j| matches!(j.mail.body, MailKind::Grant { .. }) && j.acknowledged);
        while !sent() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let mut watched = a.script.watch(&grant.key.group_chat).unwrap();
        assert!(watched.borrow().grant.is_some());
        let alone = Roster { members: vec![], ..(*a.resident.reader().view().roster).clone() };
        let rosters = tokio::sync::watch::channel(Some(Arc::new(alone))).0;
        a.resident.follow_setup_roster(rosters.subscribe()).await;
        watched.wait_for(|chat| chat.grant.is_none()).await.unwrap();
        relay.abort();
    })
    .await
    .unwrap();
}

// The version before kept no start and no last message with a turn it had yet to send.
#[tokio::test]
async fn a_turn_still_on_its_way_at_the_update_is_sent_all_the_same() {
    tokio::time::timeout(Duration::from_secs(20), async {
        let (a, mut b, relay) = pair(true).await;
        let grant = a.asks(MemberId::Session("ses_neon".into()), b.group_chats.here()).await;
        let page = ReadPage {
            name: Some("Ready?".into()), group_chat: grant.key.group_chat.clone(), revision: grant.key.revision, state: GroupChatState::Discussing,
            purpose: None, members: vec![], points: vec![], question: None, eligible: vec![], requests: vec![],
            messages: vec![], through: 1, more: false, result: None,
        };
        a.script.store.save_journal(&PeerJournal {
            kuvo: 2,
            peer: b.group_chats.here(),
            direction: Direction::Outgoing,
            mail: GroupChatMail { kuvo: 1, delivery: "turn".into(), body: MailKind::Grant { grant: Grant { since: 0, through: 0, ..grant.clone() }, page } },
            digest: "earlier".into(),
            acknowledged: false, unsent: false,
        }).unwrap();
        let _a = a.reopen().await;
        assert_eq!(b.prompts.recv().await.unwrap().0.key, grant.key);
        relay.abort();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn reopening_both_stores_recovers_the_question_and_the_original_send_receipt() {
    tokio::time::timeout(Duration::from_secs(20), async {
        let (a, b, relay) = pair(true).await;
        let host = a.group_chats.here();
        let create = json!({"operation":"create","host":host,"leader":"bot_ivy"});
        let receipt = b.route("kuvo/group_chats", Some(create), 200).await;
        let group_chat: GroupChatRef = serde_json::from_value(receipt["groupChat"].clone()).unwrap();
        let path = format!("kuvo/group_chats/{}/send", group_chat.id);
        let command = json!({"groupChat":group_chat,"operation":"first","text":"What should we index?"});
        let original = b.route(&path, Some(command.clone()), 200).await;
        assert_eq!(original["status"], "accepted");
        let snapshot = a.script.store.load(&group_chat.id).unwrap();
        assert_eq!(snapshot.messages.len(), 1);
        assert_eq!(original["revision"], snapshot.revision);
        let a = a.reopen().await;
        let b = b.reopen().await;
        let list = a.route("kuvo/group_chats", None, 200).await;
        assert_eq!(list["groupChats"][0]["groupChat"], json!(group_chat));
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
                            command: ClientCommand::Send(_),
                            ..
                        }
                    )
            })
            .unwrap();
        a.group_chats.receive(b.group_chats.here(), late.mail).await.unwrap();
        assert_eq!(b.route(&path, Some(command), 200).await, original);
        let detail = b.group_chats.detail(group_chat.clone(), 0.into()).await.unwrap();
        let detail = detail.borrow();
        assert_eq!(detail.purpose.as_deref(), Some("What should we index?"));
        assert_eq!(detail.page.as_ref().unwrap().messages.len(), 1);
        assert_eq!(a.script.store.load(&group_chat.id).unwrap(), snapshot);
        relay.abort();
    })
    .await
    .unwrap();
}

fn forward(one: TestRelay, two: TestRelay) -> tokio::task::JoinHandle<()> {
    forward_while(one, two, watch::channel(true).1)
}

thread_local! {
    /// The relays forwarding in this test (it runs on one thread), each asked to say once its
    /// computers have heard it.
    static RELAYS: std::cell::RefCell<Vec<mpsc::UnboundedSender<oneshot::Sender<()>>>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn asked_if_heard() -> mpsc::UnboundedReceiver<oneshot::Sender<()>> {
    let (ask, asked) = mpsc::unbounded_channel();
    RELAYS.with_borrow_mut(|relays| relays.push(ask));
    asked
}

/// Every computer here has heard its relay: a clock moved on now takes none for gone.
async fn relays_heard() {
    let asks: Vec<_> = RELAYS.with_borrow_mut(|relays| {
        relays.retain(|relay| !relay.is_closed());
        relays.iter().filter_map(|relay| {
            let (say, said) = oneshot::channel();
            relay.send(say).ok().map(|()| said)
        }).collect()
    });
    for heard in asks {
        let _ = heard.await;
    }
}

/// What's sent while `connected` is false is lost, and the relay says that computer isn't there.
fn forward_while(mut one: TestRelay, mut two: TestRelay, connected: watch::Receiver<bool>) -> tokio::task::JoinHandle<()> {
    let mut asked = asked_if_heard();
    let task = tokio::spawn(async move {
        loop {
            let (frame, from) = tokio::select! {
                Some(say)=asked.recv()=>{ one.heard().await; two.heard().await; let _=say.send(()); continue; }
                frame=one.binary()=>(frame,STUDIO),
                frame=two.binary()=>(frame,ATLAS),
            };
            let (back, to) = if from == STUDIO { (&mut one, &mut two) } else { (&mut two, &mut one) };
            // A computer that doesn't hear itself through its relay for long gives that connection up.
            if frame.get(1..17) == Some(&address_of(&from)[..]) {
                back.send(frame).await;
                continue;
            }
            if frame.first() == Some(&2) && *connected.borrow() {
                to.send(frames::relay_send(&address_of(&from), &frame[17..]))
                    .await;
            } else if frame.first() == Some(&2) {
                let mut gone = vec![3];
                gone.extend_from_slice(&frame[1..17]);
                back.send(gone).await;
            }
        }
    });
    task
}
