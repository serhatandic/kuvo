//! One writer per host. Peer handlers and local routes enter the same actor.
use super::*;
use kuvo_peers::{relay::RelayHandle, setup_lists::Reader};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    sync::{Mutex, Weak},
};

#[derive(Clone)]
pub struct Rooms(pub(super) Arc<Inner>);

pub(super) struct Inner {
    pub reader: Reader,
    pub store: Arc<dyn RoomStore>,
    pub actor: Arc<dyn RoomActor>,
    pub voice: Arc<dyn Voice>,
    pub native: Option<Arc<resident::Native>>,
    pub network: peer::Network,
    pub news: news::News,
    watching: Mutex<HashSet<RoomRef>>,
}

/// A weak return path lets the resident shut down while a room is asleep.
struct Effects(Weak<Inner>, Option<Arc<dyn Dispatch>>);
impl Dispatch for Effects {
    fn deliver(&self, room: Arc<Room>, delivery: Delivery) -> Pending<'_, ()> {
        Box::pin(async move {
            let rooms = Rooms(self.0.upgrade().ok_or(RoomError::Unsupported)?);
            match delivery.effect {
                Effect::Note(_) | Effect::Observe(_) | Effect::Task(_) => {
                    if let Some(other) = &self.1 {
                        other.deliver(room, delivery).await
                    } else {
                        rooms.native_effect(room, delivery).await
                    }
                }
                _ => rooms.effect(room, delivery).await,
            }
        })
    }
}

pub(super) fn digest(value: &impl serde::Serialize) -> Reply<String> {
    Ok(hex::encode(Sha256::digest(serde_json::to_vec(value)?)))
}

pub(super) fn target(command: &ClientCommand) -> Reply<(&str, &str, Option<RoomRef>)> {
    let (operation, link) = match command {
        ClientCommand::Create(c) => return Ok((&c.host, &c.operation, None)),
        ClientCommand::Send(c) => (&c.operation, &c.room),
        ClientCommand::Stop(c) => (&c.operation, &c.room),
        ClientCommand::Viewed(c) => (&c.operation, &c.room),
        ClientCommand::StartWork(c) => (&c.operation, &c.room),
    };
    Ok((&link.host, operation, Some(view::reference(link)?)))
}

fn operation(id: &str) -> Reply<()> {
    if id.trim().is_empty() || id.len() > 256 {
        Err(RoomError::Refused("Send a valid operation ID.".into()))
    } else {
        Ok(())
    }
}

impl Rooms {
    /// The actor factory receives the dispatch port before any room resumes.
    pub async fn open(
        reader: Reader,
        relay: Option<RelayHandle>,
        store: Arc<dyn RoomStore>,
        voice: Arc<dyn Voice>,
        other: Arc<dyn Dispatch>,
        build: impl FnOnce(Arc<dyn Dispatch>) -> Arc<dyn RoomActor>,
    ) -> Reply<Self> {
        let rooms = Self::build(reader, relay, store, voice, None, Some(other), build)?;
        rooms.resume().await?;
        Ok(rooms)
    }

    pub(super) fn build(
        reader: Reader,
        relay: Option<RelayHandle>,
        store: Arc<dyn RoomStore>,
        voice: Arc<dyn Voice>,
        native: Option<Arc<resident::Native>>,
        other: Option<Arc<dyn Dispatch>>,
        build: impl FnOnce(Arc<dyn Dispatch>) -> Arc<dyn RoomActor>,
    ) -> Reply<Self> {
        let journals = store.journals()?;
        let rooms = Self(Arc::new_cyclic(move |weak| {
            let actor = build(Arc::new(Effects(weak.clone(), other)));
            Inner {
                reader,
                store,
                voice,
                native,
                actor,
                network: peer::Network::new(relay, journals),
                news: news::News::default(),
                watching: Mutex::default(),
            }
        }));
        Ok(rooms)
    }

    pub(super) async fn resume(&self) -> Reply<()> {
        let rooms = self;
        let ids = rooms.0.store.list()?;
        rooms.listen();
        for id in ids {
            let room = RoomRef {
                host: rooms.here(),
                id,
            };
            rooms.submit(room.clone(), Command::Resume).await?;
            if rooms.0.native.is_some() {
                rooms.resume_tasks(&rooms.0.actor.watch(&room)?.borrow())?;
            }
        }
        rooms.recover()
    }
    pub fn here(&self) -> String {
        self.0.reader.view().roster.local().id
    }
    pub(super) fn now(&self) -> u64 {
        self.0.reader.now() as u64
    }
    fn opening(&self, kind: &str, origin: &str, operation: &str) -> Reply<RoomRef> {
        let host = self.here();
        let id = format!("room_{}", digest(&(&host, kind, origin, operation))?)
            .parse()
            .map_err(|_| RoomError::Conflict)?;
        Ok(RoomRef { host, id })
    }

    pub(super) async fn submit(&self, room: RoomRef, c: Command) -> Reply<Outcome> {
        if room.host != self.here() {
            return Err(RoomError::Missing);
        }
        let _verified = self.prepare_work(&room, &c).await?;
        let outcome = self.0.actor.submit(room.clone(), c, self.now()).await?;
        let mut watching = self.0.watching.lock().unwrap();
        if !watching.contains(&room) {
            let rx = self.0.actor.watch(&room)?;
            watching.insert(room);
            self.observe(rx);
        }
        Ok(outcome)
    }

    pub(super) async fn hosted_client(
        &self,
        origin: String,
        command: ClientCommand,
    ) -> Reply<ClientReceipt> {
        let (host, op, existing) = target(&command)?;
        operation(op)?;
        if host != self.here() {
            return Err(RoomError::Missing);
        }
        let room = match existing {
            Some(room) => room,
            None => {
                let room = self.opening("client", &origin, op)?;
                if let ClientCommand::Create(c) = &command
                    && self.0.actor.watch(&room).is_err()
                {
                    self.require_owner(&MemberId::Bot(c.leader.clone()), host)?;
                }
                room
            }
        };
        match self
            .submit(room, Command::Client { origin, command })
            .await?
        {
            Outcome::Receipt(Response::Client(receipt)) => Ok(receipt),
            _ => Err(RoomError::Conflict),
        }
    }

    pub(super) fn tool_room(&self, call: &ToolCall) -> Reply<RoomRef> {
        operation(&call.operation)?;
        match &call.tool {
            RoomTool::RoomOpen(_)
                if matches!(call.member, MemberId::Bot(_)) && call.computer == self.here() =>
            {
                self.opening("tool", &call.conversation, &call.operation)
            }
            RoomTool::RoomOpen(_) => Err(RoomError::Refused(
                "Only a bot can open a group chat here.".into(),
            )),
            RoomTool::RoomRead(read) => Ok(read.room.clone()),
            RoomTool::RoomRequestFloor(request) => Ok(request.room.clone()),
            _ => call
                .grant
                .as_ref()
                .map(|g| g.room.clone())
                .ok_or(RoomError::Conflict),
        }
    }

    pub(super) fn require_owner(&self, id: &MemberId, key: &str) -> Reply<()> {
        if view::owner(&self.0.reader, id)? == key {
            Ok(())
        } else {
            Err(RoomError::Conflict)
        }
    }

    pub(super) async fn hosted_tool(&self, sender: &str, call: ToolCall) -> Reply<ToolReceipt> {
        let room = self.tool_room(&call)?;
        if room.host != self.here() || call.computer != sender {
            return Err(RoomError::Conflict);
        }
        self.require_owner(&call.member, sender)?;
        if !matches!(call.tool, RoomTool::RoomOpen(_)) {
            let snapshot = self.0.actor.watch(&room)?.borrow().clone();
            if !snapshot.members.iter().any(|m| {
                m.admission.status == Admission::Joined
                    && m.admission.member.as_ref() == Some(&call.member)
                    && m.admission.conversation.as_ref() == Some(&call.conversation)
            }) {
                return Err(RoomError::Refused("Only members can use this group chat.".into()));
            }
            if !matches!(
                call.tool,
                RoomTool::RoomRead(_) | RoomTool::RoomRequestFloor(_)
            ) {
                let key = call.grant.as_ref().ok_or(RoomError::Conflict)?;
                if key.computer != sender
                    || key.member != call.member
                    || key.prompt != call.prompt
                    || key.conversation != call.conversation
                {
                    return Err(RoomError::Conflict);
                }
                // The actor checks the current key *after* looking for an exact retry.
            }
        }
        match self.submit(room, Command::Tool(call)).await? {
            Outcome::Receipt(Response::Tool(receipt)) => Ok(receipt),
            _ => Err(RoomError::Conflict),
        }
    }

    // A resident can restart before the engine or the other computers
    // have republished ownership. The actor already owns the deadline and
    // aborts this future on stop, expiry or supersession.
    async fn destination(&self, id: &MemberId) -> Reply<String> {
        let mut reader = self.0.reader.clone();
        loop {
            match view::owner(&reader, id) {
                Ok(key) => return Ok(key),
                Err(RoomError::Unavailable(_)) => {
                    reader.changed().await.map_err(|_| RoomError::Missing)?
                }
                Err(e) => return Err(e),
            }
        }
    }

    // Starting a session can finish before its owner publishes the new
    // directory row. Wait on directory changes, bounded by the admission.
    pub(super) async fn admitted(
        &self,
        invitation: &Invitation,
        receipt: AdmissionReceipt,
        fresh: bool,
    ) -> Reply<()> {
        if fresh && receipt.status == Admission::Joined {
            let mut reader = self.0.reader.clone();
            let MemberId::Session(id) = &invitation.member else {
                return Err(RoomError::Conflict);
            };
            let spec = MemberSpec::Session(id.clone());
            let available = async {
                loop {
                    if let Ok(member) =
                        view::resolve(&reader, &invitation.room, &spec, &invitation.operation)
                        && member.unavailable.is_none()
                        && member.admission.computer == receipt.computer
                        && member.admission.conversation == receipt.conversation
                    {
                        break;
                    }
                    if reader.changed().await.is_err() {
                        break;
                    }
                }
            };
            let remaining = invitation.answer_by.saturating_sub(self.now());
            let _ =
                tokio::time::timeout(std::time::Duration::from_millis(remaining), available).await;
        }
        self.submit(invitation.room.clone(), Command::Admitted(receipt))
            .await?;
        Ok(())
    }

    pub(super) async fn effect(&self, room: Arc<Room>, delivery: Delivery) -> Reply<()> {
        let body = match delivery.effect.clone() {
            Effect::Admit(invitation) => {
                let fresh = room
                    .members
                    .iter()
                    .find(|m| m.admission.operation == invitation.operation)
                    .and_then(|m| match &m.spec {
                        MemberSpec::Fresh(f) => Some(f.clone()),
                        _ => None,
                    });
                if fresh.is_none() {
                    if self.destination(&invitation.member).await? != invitation.computer {
                        return Err(RoomError::Conflict);
                    }
                }
                let peer = invitation.computer.clone();
                if peer == self.here() {
                    let starting = fresh.is_some();
                    let receipt = self.0.voice.admit(invitation.clone(), fresh).await?;
                    return self.admitted(&invitation, receipt, starting).await;
                }
                let mail = match fresh {
                    None => MailKind::Invite { invitation },
                    Some(fresh) => {
                        if let Some(native) = &self.0.native
                            && !self.queued(&peer, &digest(&("effect", &room.room, &delivery.id))?)
                        {
                            native.work.reserve_remote_room_start(&invitation).await?;
                        }
                        MailKind::Start { invitation, fresh }
                    }
                };
                (peer, mail)
            }
            Effect::Prompt(grant) => {
                if self.destination(&grant.key.member).await? != grant.key.computer {
                    return Err(RoomError::Conflict);
                }
                let snapshot = self.0.actor.watch(&room.room)?.borrow().clone();
                if snapshot.grant.as_ref() != Some(&grant) || grant.answer_by <= self.now() {
                    return Err(RoomError::Conflict);
                }
                let page = prompt_page(&snapshot, &grant);
                if grant.key.computer == self.here() {
                    let key = grant.key.clone();
                    if delivery.status == DeliveryStatus::Pending {
                        if grant.kind == GrantKind::Plan && key.member == room.leader_id() {
                            // The silent opening card and the result share one stable ID.
                            self.0
                                .voice
                                .inform(room.room.clone(), key.member.clone(), None)
                                .await?;
                        }
                        let through = page.through;
                        self.0.voice.prompt(grant, page).await?;
                        self.submit(
                            room.room.clone(),
                            Command::Delivered {
                                key: key.clone(),
                                through,
                            },
                        )
                        .await?;
                    }
                    self.follow(key)?;
                    return Ok(());
                }
                (grant.key.computer.clone(), MailKind::Grant { grant, page })
            }
            Effect::Cancel(key) => {
                if key.computer == self.here() {
                    self.0.voice.cancel(key).await?;
                    return self.confirm(&room.room, delivery).await;
                }
                (key.computer.clone(), MailKind::Cancel { key })
            }
            Effect::Card(member) => {
                let peer = self.destination(&member).await?;
                if peer == self.here() {
                    self.0
                        .voice
                        .inform(room.room.clone(), member, room.result.clone())
                        .await?;
                    return self.confirm(&room.room, delivery).await;
                }
                // A remote admission places the initial, silent room reference.
                let Some(result) = room.result.clone() else {
                    return self.confirm(&room.room, delivery).await;
                };
                (
                    peer,
                    MailKind::Result {
                        room: room.room.clone(),
                        member,
                        result,
                    },
                )
            }
            _ => return Err(RoomError::Unsupported),
        };
        let id = digest(&("effect", &room.room, &delivery.id))?;
        let peer = body.0;
        let id = if matches!(body.1, MailKind::Grant { .. }) {
            self.deferred_id(&peer, id)
        } else {
            id
        };
        if !self.queued(&peer, &id) {
            self.enqueue(peer.clone(), id.clone(), body.1)?;
        }
        if matches!(delivery.effect, Effect::Cancel(_) | Effect::Card(_)) {
            let response = self
                .response(&peer, &id, std::time::Duration::from_secs(24 * 60 * 60))
                .await?;
            match response {
                Some(MailKind::Ack { .. }) => self.confirm(&room.room, delivery).await?,
                Some(MailKind::Refused { reason, .. }) => return Err(RoomError::Refused(reason)),
                _ => return Err(RoomError::Unavailable("Waiting for delivery.".into())),
            }
        }
        Ok(())
    }

    pub(super) async fn confirm(&self, room: &RoomRef, mut delivery: Delivery) -> Reply<()> {
        delivery.status = DeliveryStatus::Accepted;
        self.submit(room.clone(), Command::Delivery(delivery))
            .await?;
        Ok(())
    }
}

fn prompt_page(room: &Room, grant: &Grant) -> ReadPage {
    let after = room
        .members
        .iter()
        .find(|m| m.admission.member.as_ref() == Some(&grant.key.member))
        .map_or(0, |m| m.read_through);
    let (rows, more) = view::page(room, after);
    let leader = grant.key.member == MemberId::Bot(room.leader.clone());
    ReadPage {
        room: room.room.clone(),
        revision: room.revision,
        state: room.state,
        purpose: room.purpose.clone(),
        members: room
            .members
            .iter()
            .filter_map(|m| {
                Some(ReaderMember {
                    member: m.admission.member.clone()?,
                    name: m.name.clone(),
                    computer: m
                        .computer_name
                        .clone()
                        .or_else(|| m.admission.computer.clone())
                        .unwrap_or_default(),
                    available: m.unavailable.is_none() && m.admission.status == Admission::Joined,
                })
            })
            .collect(),
        points: room.agenda.iter().map(|p| p.plan.clone()).collect(),
        question: Some(grant.question.clone()),
        eligible: grant.needs.clone(),
        requests: if leader {
            room.requests.clone()
        } else {
            vec![]
        },
        messages: rows.to_vec(),
        through: rows.last().map_or(after, |m| m.sequence),
        more,
        result: room.result.clone(),
    }
}

impl RoomService for Rooms {
    fn client(&self, origin: String, command: ClientCommand) -> Pending<'_, ClientReceipt> {
        Box::pin(async move {
            if origin != self.here() {
                return Err(RoomError::Conflict);
            }
            let (host, op, room) = target(&command)?;
            operation(op)?;
            if host == origin {
                return self.hosted_client(origin, command).await;
            }
            let (host, op) = (host.to_owned(), op.to_owned());
            let id = digest(&("client", &origin, &op))?;
            let computer = self.computer(&host)?;
            let stop = matches!(command, ClientCommand::Stop(_));
            if computer.freshness != view::Freshness::Fresh
                && !stop
                && !matches!(command, ClientCommand::Send(_))
            {
                return Err(RoomError::Unavailable(computer.notice.unwrap_or_default()));
            }
            self.enqueue(host.clone(), id.clone(), MailKind::Client { command })?;
            let pending = || ClientReceipt {
                room: room.as_ref().map(view::link),
                operation: op,
                status: DeliveryStatus::Pending,
                revision: None,
                sequence: None,
                words: Some(if stop {
                    format!("Stop requested. Waiting for {}.", computer.name)
                } else {
                    format!("Waiting for {}.", computer.name)
                }),
            };
            let wait = if computer.freshness == view::Freshness::Fresh {
                std::time::Duration::from_secs(4)
            } else {
                std::time::Duration::ZERO
            };
            match self.response(&host, &id, wait).await? {
                Some(MailKind::ClientReceipt { receipt, .. }) => Ok(receipt),
                Some(MailKind::Refused { reason, .. }) => Ok(ClientReceipt {
                    status: DeliveryStatus::Failed,
                    words: Some(reason),
                    ..pending()
                }),
                None => Ok(pending()),
                _ => Err(RoomError::Conflict),
            }
        })
    }
    fn tool(&self, call: ToolCall) -> Pending<'_, ToolReceipt> {
        Box::pin(async move {
            let here = self.here();
            if call.computer != here {
                return Err(RoomError::Conflict);
            }
            let room = self.tool_room(&call)?;
            if room.host == here {
                return self.hosted_tool(&here, call).await;
            }
            self.require_owner(&call.member, &here)?;
            let id = digest(&("action", &call.conversation, &call.operation))?;
            self.enqueue(room.host.clone(), id.clone(), MailKind::Action { call })?;
            match self
                .response(&room.host, &id, std::time::Duration::from_secs(30))
                .await?
            {
                Some(MailKind::Receipt { receipt, .. }) => Ok(receipt),
                Some(MailKind::Refused { reason, .. }) => Err(RoomError::Refused(reason)),
                _ => Err(RoomError::Unavailable(
                    "Waiting for the group chat’s computer.".into(),
                )),
            }
        })
    }
    fn receive(&self, sender: String, mail: RoomMail) -> Pending<'_, ()> {
        Box::pin(self.incoming(sender, mail))
    }
    fn candidates(&self) -> Pending<'_, Candidates> {
        Box::pin(async { Ok(view::candidates(&self.0.reader)) })
    }
    fn list(&self) -> Pending<'_, watch::Receiver<Arc<RoomList>>> {
        Box::pin(async { self.lists() })
    }
    fn older(&self, cursor: RoomRef) -> Pending<'_, RoomList> {
        Box::pin(self.older_rooms(cursor))
    }
    fn detail(&self, room: RoomRef, after: u64) -> Pending<'_, watch::Receiver<Arc<RoomDetail>>> {
        Box::pin(self.details(room, after))
    }
}

/// Directory half of the actor's host adapter. The service and picker use
/// the same ownership and mixed-release checks.
pub fn member(
    reader: &Reader,
    store: &dyn RoomStore,
    room: &RoomRef,
    spec: &MemberSpec,
    operation: &str,
) -> Reply<Member> {
    let mut member = view::resolve(reader, room, spec, operation)?;
    // A new remote pick needs an admission. At the next grant, the same
    // operation is an ownership refresh of an already admitted member.
    // When an admission and its reserved floor commit together, the
    // actor already checked Joined but disk still holds the invitation.
    if member.admission.status == Admission::Pending {
        match store.load(&room.id) {
            Ok(saved)
                if saved.room == *room
                    && saved.members.iter().any(|m| {
                        m.admission.operation == operation
                            && (m.admission.status == Admission::Joined || m.answer_by.is_some())
                            && m.admission.member == member.admission.member
                    }) =>
            {
                member.admission.status = Admission::Joined;
            }
            Ok(_) | Err(RoomError::Missing) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(member)
}
