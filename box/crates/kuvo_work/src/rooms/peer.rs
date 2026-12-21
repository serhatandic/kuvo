//! Durable effects are retried until the authenticated destination answers.
//! Reads are ephemeral. They never enter the delivery journal.
use super::{
    service::{Rooms, digest},
    *,
};
use kuvo_peers::{PeerMailParts, relay::RelayHandle};
use kuvo_wire::{keys::encode, mail::Envelope};
use std::{
    collections::{HashMap, HashSet},
    sync::Mutex,
    time::Duration,
};
use view::Freshness;

type Key = (String, String);
type Journals = HashMap<Key, PeerJournal>;

#[derive(Default)]
struct Book {
    sent: Journals,
    received: Journals,
    processing: HashSet<Key>,
    following: HashSet<String>,
}
pub(super) struct Network {
    relay: Option<RelayHandle>,
    book: Mutex<Book>,
    changed: watch::Sender<()>,
}
impl Network {
    pub fn new(relay: Option<RelayHandle>, journals: Vec<PeerJournal>) -> Self {
        let mut book = Book::default();
        for j in journals {
            let map = match j.direction {
                Direction::Outgoing => &mut book.sent,
                Direction::Incoming => &mut book.received,
            };
            map.insert((j.peer.clone(), j.mail.delivery.clone()), j);
        }
        Self {
            relay,
            book: Mutex::new(book),
            changed: watch::channel(()).0,
        }
    }
}

fn frames(mail: &RoomMail, now: i64) -> Reply<Vec<Envelope>> {
    // Share bounded splitting and assembly with other mail, but give Rooms
    // its own envelope field. A legacy group receiver cannot consume it.
    let value = serde_json::to_value(mail)?;
    let mut frames = kuvo_peers::peer_mails(value, now, None)
        .ok_or_else(|| RoomError::Refused("This room message is too large.".into()))?;
    for frame in &mut frames {
        for (old, new) in [
            (kuvo_peers::parts::PEER_MAIL, "rooms"),
            (kuvo_peers::parts::PEER_MAIL_PART, "roomsPart"),
        ] {
            if let Some(value) = frame.0.shift_remove(old) {
                frame.0.insert(new.into(), value);
            }
        }
    }
    Ok(frames)
}

fn journal(
    peer: &str,
    mail: RoomMail,
    direction: Direction,
    acknowledged: bool,
) -> Reply<PeerJournal> {
    Ok(PeerJournal {
        kuvo: 1,
        peer: peer.to_owned(),
        direction,
        digest: digest(&mail)?,
        mail,
        acknowledged,
    })
}

impl Rooms {
    pub(super) fn computer(
        &self,
        key: &str,
    ) -> Reply<kuvo_protocol::routes::types::GetKuvoRoomsStatus200ComputersItem> {
        if !self.0.reader.view().rooms_enabled() {
            return Err(RoomError::Unsupported);
        }
        let computer = view::computers(&self.0.reader)
            .into_iter()
            .find(|c| c.key == key)
            .ok_or(RoomError::Missing)?;
        if computer.freshness == Freshness::Unsupported {
            return Err(RoomError::Unavailable(computer.notice.unwrap_or_default()));
        }
        Ok(computer)
    }

    pub(super) fn listen(&self) {
        if !self.0.reader.view().rooms_enabled() {
            return;
        }
        let Some(relay) = &self.0.network.relay else {
            return;
        };
        let weak = Arc::downgrade(&self.0);
        // Groups owns the legacy, single-receiver seat slot. Subscribe
        // independently to authenticated mail and reassemble by peer.
        let Some(mut events) = relay.subscribe() else {
            return;
        };
        let mut end = self.0.network.changed.subscribe();
        tokio::spawn(async move {
            use kuvo_peers::relay::RelayEvent;
            use tokio::sync::broadcast::error::RecvError;
            let mut parts = PeerMailParts::default();
            loop {
                let event = tokio::select! {
                    result=end.changed()=>{if result.is_err(){break} continue},
                    event=events.recv()=>event,
                };
                let Some(inner) = weak.upgrade() else { break };
                let rooms = Rooms(inner);
                let event = match event {
                    Ok(e) => e,
                    Err(RecvError::Closed) => break,
                    Err(RecvError::Lagged(_)) => {
                        rooms.reset_streams(None);
                        continue;
                    }
                };
                let (key, envelope) = match &*event {
                    RelayEvent::Mail { key, envelope, .. } => (key, envelope),
                    RelayEvent::Disconnected(_) => {
                        rooms.reset_streams(None);
                        continue;
                    }
                    RelayEvent::Gone { address, .. } => {
                        if let Some(m) = rooms
                            .0
                            .reader
                            .view()
                            .roster
                            .members
                            .iter()
                            .find(|m| m.address == Some(*address))
                        {
                            rooms.reset_streams(Some(&encode(&m.key)));
                        }
                        continue;
                    }
                    _ => continue,
                };
                if !envelope.0.contains_key("rooms") && !envelope.0.contains_key("roomsPart") {
                    continue;
                }
                let sender = encode(key);
                if !rooms
                    .computer(&sender)
                    .is_ok_and(|c| c.freshness == Freshness::Fresh)
                {
                    continue;
                }
                let Some(value) = envelope.0.get("rooms").cloned().or_else(|| {
                    parts
                        .take_part(&sender, envelope.0.get("roomsPart")?)
                        .map(|p| p.0)
                }) else {
                    continue;
                };
                if let Ok(mail) = serde_json::from_value(value) {
                    tokio::spawn(async move {
                        let _ = rooms.receive(sender, mail).await;
                    });
                }
            }
        });
    }

    pub(super) async fn send(&self, peer: &str, mail: &RoomMail) -> Reply<()> {
        let relay = self
            .0
            .network
            .relay
            .as_ref()
            .ok_or(RoomError::Unsupported)?;
        if self.computer(peer)?.freshness != Freshness::Fresh {
            return Err(RoomError::Unavailable(
                "Waiting for the other computer.".into(),
            ));
        }
        let host = self
            .0
            .reader
            .view()
            .roster
            .members
            .iter()
            .find(|m| encode(&m.key) == peer)
            .and_then(|m| m.host())
            .ok_or(RoomError::Missing)?;
        for frame in frames(mail, self.now() as i64)? {
            relay
                .sender
                .mail(host.clone(), frame)
                .await
                .map_err(|_| RoomError::Unavailable("Couldn’t reach the other computer.".into()))?;
        }
        Ok(())
    }

    pub(super) fn recover(&self) -> Reply<()> {
        let (mut pending, grants) = {
            let b = self.0.network.book.lock().unwrap();
            let pending = b
                .sent
                .values()
                .filter(|j| !j.acknowledged)
                .map(|j| (j.peer.clone(), j.mail.clone()))
                .collect::<Vec<_>>();
            let grants = b
                .received
                .values()
                .filter_map(|j| {
                    if let MailKind::Grant { grant, .. } = &j.mail.body
                        && grant.answer_by > self.now()
                        && b.sent
                            .get(&(j.peer.clone(), format!("reply_{}", j.mail.delivery)))
                            .is_some_and(|answer| {
                                matches!(answer.mail.body, MailKind::Delivered { .. })
                            })
                    {
                        return Some(grant.key.clone());
                    }
                    None
                })
                .collect::<Vec<_>>();
            (pending, grants)
        };
        let started = {
            let b = self.0.network.book.lock().unwrap();
            b.received
                .values()
                .filter_map(|j| {
                    if let MailKind::StartTask { part } = &j.mail.body
                        && b.sent
                            .get(&(j.peer.clone(), format!("reply_{}", j.mail.delivery)))
                            .is_some_and(|answer| matches!(answer.mail.body, MailKind::Ack { .. }))
                    {
                        return Some(part.clone());
                    }
                    None
                })
                .collect::<Vec<_>>()
        };
        for part in started {
            self.follow_task(part)?;
        }
        pending.sort_by_key(|(_, m)| !priority(&m.body));
        for (peer, mail) in pending {
            self.retry(peer, mail)
        }
        for key in grants {
            self.follow(key)?
        }
        Ok(())
    }

    pub(super) fn queued(&self, peer: &str, id: &str) -> bool {
        self.0
            .network
            .book
            .lock()
            .unwrap()
            .sent
            .contains_key(&(peer.into(), id.into()))
    }

    pub(super) fn enqueue(&self, peer: String, id: String, body: MailKind) -> Reply<()> {
        self.computer(&peer)?;
        let mail = RoomMail {
            kuvo: 1,
            delivery: id.clone(),
            body,
        };
        frames(&mail, self.now() as i64)?;
        let entry = journal(&peer, mail.clone(), Direction::Outgoing, false)?;
        let mut b = self.0.network.book.lock().unwrap();
        let key = (peer.clone(), id);
        if let Some(old) = b.sent.get(&key) {
            return if old.digest == entry.digest {
                Ok(())
            } else {
                Err(RoomError::Conflict)
            };
        }
        self.0.store.save_journal(&entry)?;
        b.sent.insert(key, entry);
        drop(b);
        self.0.network.changed.send_replace(());
        self.retry(peer, mail);
        Ok(())
    }

    fn retry(&self, peer: String, mail: RoomMail) {
        let weak = Arc::downgrade(&self.0);
        let mut changed = self.0.network.changed.subscribe();
        let mut reader = self.0.reader.clone();
        tokio::spawn(async move {
            let key = (peer.clone(), mail.delivery.clone());
            let mut next = None;
            loop {
                let Some(inner) = weak.upgrade() else { break };
                let rooms = Rooms(inner);
                let (done, blocked) = {
                    let b = rooms.0.network.book.lock().unwrap();
                    let done = b.sent.get(&key).is_none_or(|j| j.acknowledged);
                    let blocked = !priority(&mail.body)
                        && b.sent
                            .values()
                            .any(|j| !j.acknowledged && j.peer == peer && priority(&j.mail.body));
                    (done, blocked)
                };
                if done {
                    break;
                }
                let ready = rooms
                    .computer(&peer)
                    .is_ok_and(|c| c.freshness == Freshness::Fresh)
                    && !blocked;
                if !ready {
                    next = None
                }
                if ready && next.is_none() {
                    if let MailKind::Invite { invitation } | MailKind::Start { invitation, .. } =
                        &mail.body
                        && (invitation.answer_by <= rooms.now()
                            || rooms.0.actor.watch(&invitation.room).is_ok_and(|rx| {
                                !rx.borrow().members.iter().any(|m| {
                                    m.admission.operation == invitation.operation
                                        && m.answer_by.is_some()
                                })
                            }))
                    {
                        let _ = rooms.mark_sent(&key);
                        break;
                    }
                    if let MailKind::Grant { grant, .. } = &mail.body
                        && (grant.answer_by <= rooms.now()
                            || view::owner(&reader, &grant.key.member)
                                .is_ok_and(|owner| owner != peer)
                            || rooms
                                .0
                                .actor
                                .watch(&grant.key.room)
                                .is_ok_and(|rx| rx.borrow().grant.as_ref() != Some(grant)))
                    {
                        let _ = rooms.mark_sent(&key);
                        break;
                    }
                    let allowed = match &mail.body {
                        MailKind::Grant { grant, .. } => {
                            rooms.require_owner(&grant.key.member, &peer)
                        }
                        MailKind::Invite { invitation } => {
                            rooms.require_owner(&invitation.member, &peer)
                        }
                        MailKind::Result { member, .. } => rooms.require_owner(member, &peer),
                        _ => Ok(()),
                    };
                    if allowed.is_ok() {
                        let _ = rooms.send(&peer, &mail).await;
                    }
                    next = Some(tokio::time::Instant::now() + Duration::from_secs(15));
                }
                drop(rooms);
                tokio::select! {
                    r=reader.changed()=>if r.is_err(){break},
                    r=changed.changed()=>if r.is_err(){break},
                    _=async{if let Some(time)=next{tokio::time::sleep_until(time).await}else{std::future::pending().await}}=>next=None,
                }
            }
        });
    }

    fn mark_sent(&self, key: &Key) -> Reply<()> {
        let mut book = self.0.network.book.lock().unwrap();
        let sent = book.sent.get_mut(key).ok_or(RoomError::Conflict)?;
        if !sent.acknowledged {
            let mut updated = sent.clone();
            updated.acknowledged = true;
            self.0.store.save_journal(&updated)?;
            *sent = updated;
            self.0.network.changed.send_replace(());
        }
        Ok(())
    }

    pub(super) async fn response(
        &self,
        peer: &str,
        id: &str,
        wait: Duration,
    ) -> Reply<Option<MailKind>> {
        match tokio::time::timeout(wait, self.wait_for_reply(peer, id)).await {
            Ok(reply) => reply.map(Some),
            Err(_) => Ok(None),
        }
    }

    pub(super) async fn wait_for_reply(&self, peer: &str, id: &str) -> Reply<MailKind> {
        let mut changed = self.0.network.changed.subscribe();
        let key = (peer.to_owned(), format!("reply_{id}"));
        loop {
            if let Some(reply) = self.0.network.book.lock().unwrap().received.get(&key) {
                return Ok(reply.mail.body.clone());
            }
            changed.changed().await.map_err(|_| RoomError::Missing)?;
        }
    }

    pub(super) fn deliveries(&self, room: &RoomRef) -> Vec<ClientReceipt> {
        let b = self.0.network.book.lock().unwrap();
        b.sent
            .iter()
            .filter_map(|((peer, id), j)| {
                let MailKind::Client { command } = &j.mail.body else {
                    return None;
                };
                let (_, op, target) = service::target(command).ok()?;
                if target.as_ref() != Some(room) {
                    return None;
                }
                let make = |status, words| ClientReceipt {
                    room: Some(view::link(room)),
                    operation: op.into(),
                    revision: None,
                    sequence: None,
                    status,
                    words: Some(words),
                };
                match b
                    .received
                    .get(&(peer.clone(), format!("reply_{id}")))
                    .map(|r| &r.mail.body)
                {
                    Some(MailKind::ClientReceipt { receipt, .. }) => Some(receipt.clone()),
                    Some(MailKind::Refused { reason, .. }) => {
                        Some(make(DeliveryStatus::Failed, reason.clone()))
                    }
                    _ => Some(make(
                        DeliveryStatus::Pending,
                        if matches!(command, ClientCommand::Stop(_)) {
                            "Stop requested.".into()
                        } else {
                            "Waiting to send.".into()
                        },
                    )),
                }
            })
            .collect()
    }
    pub(super) fn delivery_changes(&self) -> watch::Receiver<()> {
        self.0.network.changed.subscribe()
    }

    pub(super) fn follow(&self, key: GrantKey) -> Reply<()> {
        let id = digest(&("settle", &key))?;
        {
            let mut b = self.0.network.book.lock().unwrap();
            if b.sent.contains_key(&(key.room.host.clone(), id.clone()))
                || cancelled(&b, &key)
                || !b.following.insert(id.clone())
            {
                return Ok(());
            }
        }
        let weak = Arc::downgrade(&self.0);
        let voice = self.0.voice.clone();
        tokio::spawn(async move {
            let outcome = voice
                .follow(key.clone())
                .await
                .unwrap_or(Settlement::Failed);
            let Some(inner) = weak.upgrade() else { return };
            let rooms = Rooms(inner);
            if key.room.host == rooms.here() {
                let _ = rooms
                    .submit(key.room.clone(), Command::Settled { key, outcome })
                    .await;
            } else {
                let _ = rooms.enqueue(
                    key.room.host.clone(),
                    id.clone(),
                    MailKind::Settle { key, outcome },
                );
            }
            rooms.0.network.book.lock().unwrap().following.remove(&id);
        });
        Ok(())
    }

    pub(super) async fn incoming(&self, sender: String, mail: RoomMail) -> Reply<()> {
        if mail.kuvo != 1
            || sender == self.here()
            || self.computer(&sender)?.freshness != Freshness::Fresh
            || mail.delivery.is_empty()
            || mail.delivery.len() > 160
        {
            return Err(RoomError::Conflict);
        }
        if self.stream_mail(&sender, &mail).await? {
            return Ok(());
        }
        if let Some(id) = mail.delivery.strip_prefix("reply_") {
            return self.answer(&sender, id, &mail).await;
        }
        let key = (sender.clone(), mail.delivery.clone());
        let response = (sender.clone(), format!("reply_{}", mail.delivery));
        let entry = journal(&sender, mail.clone(), Direction::Incoming, false)?;
        let saved = {
            let mut b = self.0.network.book.lock().unwrap();
            if let Some(old) = b.received.get(&key) {
                if old.digest != entry.digest {
                    return Err(RoomError::Conflict);
                }
            } else {
                self.0.store.save_journal(&entry)?;
                b.received.insert(key.clone(), entry);
            }
            let saved = b.sent.get(&response).map(|j| j.mail.clone());
            if saved.is_none() && !b.processing.insert(key.clone()) {
                return Ok(());
            }
            saved
        };
        if let Some(answer) = saved {
            return self.send(&sender, &answer).await;
        }
        let outcome = self.apply(&sender, &mail).await;
        let answer = match outcome {
            Ok(body) => Ok(body),
            Err(e @ (RoomError::Io(_) | RoomError::Unavailable(_))) => Err(e),
            Err(e) => Ok(MailKind::Refused {
                delivery: mail.delivery.clone(),
                reason: e.to_string(),
            }),
        };
        let reply = {
            let mut b = self.0.network.book.lock().unwrap();
            b.processing.remove(&key);
            let reply = RoomMail {
                kuvo: 1,
                delivery: response.1.clone(),
                body: answer?,
            };
            let answer = journal(&sender, reply.clone(), Direction::Outgoing, true)?;
            self.0.store.save_journal(&answer)?;
            b.sent.insert(response, answer);
            reply
        };
        if let MailKind::StartTask { part } = &mail.body
            && matches!(reply.body, MailKind::Ack { .. })
        {
            self.follow_task(part.clone())?;
        }
        let sent = self.send(&sender, &reply).await;
        if let MailKind::Delivered { key, .. } = reply.body {
            self.follow(key)?
        }
        sent
    }

    async fn answer(&self, sender: &str, id: &str, reply: &RoomMail) -> Reply<()> {
        let key = (sender.to_owned(), id.to_owned());
        let request = {
            let b = self.0.network.book.lock().unwrap();
            let request = b.sent.get(&key).ok_or(RoomError::Conflict)?;
            if request.acknowledged {
                return Ok(());
            }
            request.mail.body.clone()
        };
        use MailKind::*;
        match (&request, &reply.body) {
            (Client { command }, ClientReceipt { request, receipt })
                if request == id
                    && receipt.operation == service::target(command)?.1
                    && receipt.room.as_ref().is_none_or(|r| {
                        r.host == sender
                            && service::target(command).is_ok_and(|t| {
                                t.2.is_none_or(|expected| view::link(&expected) == *r)
                            })
                    }) => {}
            (Action { call }, Receipt { request, receipt })
                if request == id
                    && call.operation == receipt.operation
                    && receipt.room == self.tool_room(call)? => {}
            (Invite { invitation } | Start { invitation, .. }, Admitted { room, receipt })
                if room == &invitation.room
                    && receipt.operation == invitation.operation
                    && receipt.member.as_ref() == Some(&invitation.member)
                    && receipt.computer.as_deref() == Some(sender) =>
            {
                self.admitted(invitation, receipt.clone(), matches!(request, Start { .. }))
                    .await?;
            }
            (Grant { grant, page }, Delivered { key, through })
                if &grant.key == key && key.computer == sender && *through == page.through =>
            {
                self.submit(
                    key.room.clone(),
                    Command::Delivered {
                        key: key.clone(),
                        through: *through,
                    },
                )
                .await?;
            }
            (
                Cancel { .. }
                | Result { .. }
                | Settle { .. }
                | CheckTask { .. }
                | StartTask { .. }
                | TaskReport { .. },
                Ack { delivery },
            ) if delivery == id => {}
            (_, Refused { delivery, .. }) if delivery == id => {
                if let Invite { invitation } | Start { invitation, .. } = &request {
                    let Refused { reason, .. } = &reply.body else {
                        unreachable!()
                    };
                    self.submit(
                        invitation.room.clone(),
                        Command::Admitted(AdmissionReceipt {
                            operation: invitation.operation.clone(),
                            member: Some(invitation.member.clone()),
                            status: Admission::Failed,
                            computer: Some(sender.into()),
                            conversation: None,
                            reason: Some(reason.clone()),
                        }),
                    )
                    .await?;
                }
                if let Grant { grant, .. } = &request {
                    self.submit(
                        grant.key.room.clone(),
                        Command::Settled {
                            key: grant.key.clone(),
                            outcome: Settlement::Unavailable,
                        },
                    )
                    .await?;
                }
            }
            _ => return Err(RoomError::Conflict),
        }
        let entry = journal(sender, reply.clone(), Direction::Incoming, true)?;
        self.0.store.save_journal(&entry)?;
        self.0
            .network
            .book
            .lock()
            .unwrap()
            .received
            .insert((sender.into(), reply.delivery.clone()), entry);
        self.mark_sent(&key)
    }

    async fn apply(&self, sender: &str, mail: &RoomMail) -> Reply<MailKind> {
        use MailKind::*;
        let request = mail.delivery.clone();
        let ack = Ack {
            delivery: request.clone(),
        };
        match &mail.body {
            Client { command } => Ok(ClientReceipt {
                request,
                receipt: self.hosted_client(sender.into(), command.clone()).await?,
            }),
            Action { call } => Ok(Receipt {
                request,
                receipt: self.hosted_tool(sender, call.clone()).await?,
            }),
            Invite { invitation } | Start { invitation, .. }
                if invitation.room.host == sender
                    && invitation.computer == self.here()
                    && invitation.answer_by > self.now() =>
            {
                let fresh = if let Start { fresh, .. } = &mail.body {
                    Some(fresh.clone())
                } else {
                    self.require_owner(&invitation.member, &self.here())?;
                    None
                };
                let receipt = self.0.voice.admit(invitation.clone(), fresh).await?;
                if receipt.status == Admission::Joined {
                    self.0
                        .voice
                        .inform(invitation.room.clone(), invitation.member.clone(), None)
                        .await?;
                }
                Ok(Admitted {
                    room: invitation.room.clone(),
                    receipt,
                })
            }
            Grant { grant, page }
                if grant.key.room.host == sender
                    && grant.key.computer == self.here()
                    && grant.key.room == page.room
                    && grant.answer_by > self.now() =>
            {
                let key = &grant.key;
                self.require_owner(&key.member, &self.here())?;
                if cancelled(&self.0.network.book.lock().unwrap(), key) {
                    return Err(RoomError::Conflict);
                }
                self.0.voice.prompt(grant.clone(), page.clone()).await?;
                if cancelled(&self.0.network.book.lock().unwrap(), key) {
                    self.0.voice.cancel(key.clone()).await?;
                    return Err(RoomError::Conflict);
                }
                Ok(Delivered {
                    key: key.clone(),
                    through: page.through,
                })
            }
            Cancel { key } if key.room.host == sender && key.computer == self.here() => {
                self.0.voice.cancel(key.clone()).await?;
                Ok(ack)
            }
            Settle { key, outcome } if key.computer == sender && key.room.host == self.here() => {
                self.require_owner(&key.member, sender)?;
                self.submit(
                    key.room.clone(),
                    Command::Settled {
                        key: key.clone(),
                        outcome: *outcome,
                    },
                )
                .await?;
                Ok(ack)
            }
            CheckTask { part } | StartTask { part } => {
                // Work must refer to the exact immutable result already
                // committed by this host and delivered to this member.
                let known = {
                    let book = self.0.network.book.lock().unwrap();
                    let received = || book.received.values().filter(|j| j.peer == sender);
                    let invited = received().any(|j| match &j.mail.body {
                        Invite { invitation } | Start { invitation, .. } => {
                            invitation.room == part.room
                                && invitation.leader == part.leader
                                && invitation.member == part.assignment.member
                        }
                        _ => false,
                    });
                    if !invited {
                        return Err(RoomError::Conflict);
                    }
                    received().any(|j| {
                        let Result {
                            room,
                            member,
                            result,
                        } = &j.mail.body
                        else {
                            return false;
                        };
                        room == &part.room
                            && member == &part.assignment.member
                            && result.id == part.result
                            && !result.fallback
                            && result.assignments.iter().enumerate().any(|(i, a)| {
                                a == &part.assignment
                                    && part.task == format!("{}_task_{i}", result.id)
                            })
                    })
                };
                if !known {
                    return Err(RoomError::Unavailable(
                        "Waiting for the saved result.".into(),
                    ));
                }
                self.receive_task(sender, part, matches!(mail.body, StartTask { .. }))
                    .await?;
                Ok(ack)
            }
            TaskReport { room, task, status } => {
                self.report_task(sender, room, task, *status).await?;
                Ok(ack)
            }
            Result {
                room,
                member,
                result,
            } if room.host == sender => {
                self.require_owner(member, &self.here())?;
                self.0
                    .voice
                    .inform(room.clone(), member.clone(), Some(result.clone()))
                    .await?;
                Ok(ack)
            }
            _ => Err(RoomError::Conflict),
        }
    }
}
fn cancelled(b: &Book, key: &GrantKey) -> bool {
    b.received
        .values()
        .any(|j| matches!(&j.mail.body,MailKind::Cancel{key:k} if k==key && j.peer==key.room.host))
}
fn priority(body: &MailKind) -> bool {
    matches!(
        body,
        MailKind::Cancel { .. }
            | MailKind::Client {
                command: ClientCommand::Stop(_)
            }
    )
}
