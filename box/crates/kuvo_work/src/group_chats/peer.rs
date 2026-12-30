//! Durable effects are retried until the authenticated destination answers.
//! Reads are ephemeral. They never enter the delivery journal.
use super::{
    service::{GroupChats, digest},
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
    retrying: HashSet<Key>,
    /// Parts taken back before their start left, until the chat itself says so.
    withdrawn: HashSet<(GroupChatRef, String)>,
    /// Parts being given to a conversation here right now.
    starting: HashSet<(GroupChatRef, String)>,
    /// Deleted ones, whose mail is emptied as it's done with.
    deleted: HashSet<GroupChatRef>,
}
/// A part whose conversation here has it, before the chat says so.
pub(super) struct Starting(std::sync::Weak<service::Inner>, (GroupChatRef, String));
impl Drop for Starting {
    fn drop(&mut self) {
        if let Some(inner) = self.0.upgrade() {
            inner.network.book.lock().unwrap().starting.remove(&self.1);
        }
    }
}

/// An agent reading a chat of another computer, until it has its page or no longer waits for it.
pub(super) struct Asking(std::sync::Weak<service::Inner>, Key);
impl Drop for Asking {
    fn drop(&mut self) {
        if let Some(inner) = self.0.upgrade() {
            let (peer, id) = &self.1;
            let mut b = inner.network.book.lock().unwrap();
            b.sent.remove(&self.1);
            b.received.remove(&(peer.clone(), format!("reply_{id}")));
            drop(b);
            inner.network.changed.send_replace(());
        }
    }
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

fn frames(mail: &GroupChatMail, now: i64) -> Reply<Vec<Envelope>> {
    // Share bounded splitting and assembly with other mail, but give GroupChats
    // its own envelope field. A legacy group receiver cannot consume it.
    let value = serde_json::to_value(mail)?;
    let mut frames = kuvo_peers::peer_mails(value, now, None)
        .ok_or_else(|| GroupChatError::Refused("This group chat message is too large.".into()))?;
    for frame in &mut frames {
        for (old, new) in [
            (kuvo_peers::parts::PEER_MAIL, "groupChats"),
            (kuvo_peers::parts::PEER_MAIL_PART, "groupChatsPart"),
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
    mail: GroupChatMail,
    direction: Direction,
    acknowledged: bool,
) -> Reply<PeerJournal> {
    Ok(PeerJournal {
        kuvo: 2,
        peer: peer.to_owned(),
        direction,
        digest: digest(&mail)?,
        unsent: direction == Direction::Outgoing && matches!(mail.body, MailKind::StartTask { .. } | MailKind::Start { .. }),
        mail,
        acknowledged,
    })
}

fn same_delivery(old: &PeerJournal, new: &PeerJournal) -> Reply<bool> {
    if old.digest == new.digest {
        return Ok(true);
    }
    // An older receiver dropped the optional names before recording this
    // delivery. Its acknowledgement may have been lost as it updated.
    if let MailKind::Forget { group_chat, member, title: Some(_) } = &new.mail.body {
        let legacy = GroupChatMail {
            body: MailKind::Forget { group_chat: group_chat.clone(), member: member.clone(), title: None },
            ..new.mail.clone()
        };
        return Ok(old.digest == digest(&legacy)?);
    }
    Ok(false)
}

#[test]
fn a_forget_recorded_before_updating_accepts_its_retry_with_names() {
    let recorded = |id: &str, chat: &str| journal("A", GroupChatMail {
        kuvo: 1, delivery: "forget".into(),
        body: MailKind::Forget {
            group_chat: GroupChatRef { host: "A".into(), id: "group_chat_review".parse().unwrap() },
            member: Some(MemberId::Session(id.into())),
            title: PartingTitle::new("Neon", chat),
        },
    }, Direction::Incoming, false).unwrap();
    let retry = recorded("ses_a", "Review");
    assert!(same_delivery(&recorded("ses_a", ""), &retry).unwrap());
    assert!(!same_delivery(&recorded("ses_b", ""), &retry).unwrap());
    assert!(!same_delivery(&recorded("ses_a", "Another"), &retry).unwrap());
}

/// Whether that asks for a page to read. It does nothing twice, so neither it nor its answer is kept.
fn reads(body: &MailKind) -> bool {
    matches!(body, MailKind::Action { call } if matches!(call.tool, GroupChatTool::GroupChatRead(_)))
}

/// What a turn was given to read, once it's there: nothing asks for that again.
fn shortened(journal: &PeerJournal) -> Option<PeerJournal> {
    match &journal.mail.body {
        MailKind::Grant { grant, page } if !page.messages.is_empty() => {
            let page = ReadPage { messages: vec![], ..page.clone() };
            let body = MailKind::Grant { grant: grant.clone(), page };
            Some(PeerJournal { mail: GroupChatMail { body, ..journal.mail.clone() }, ..journal.clone() })
        }
        _ => None,
    }
}

impl GroupChats {
    /// What's asked under that ID goes once this is dropped.
    pub(super) fn asking(&self, peer: &str, id: &str) -> Asking {
        Asking(Arc::downgrade(&self.0), (peer.to_owned(), id.to_owned()))
    }

    pub(super) fn computer(
        &self,
        key: &str,
    ) -> Reply<kuvo_protocol::routes::types::GetKuvoGroupChatsStatus200ComputersItem> {
        if !self.0.reader.view().group_chats_enabled() {
            return Err(GroupChatError::Unsupported);
        }
        let computer = view::computers(&self.0.reader)
            .into_iter()
            .find(|c| c.key == key)
            .ok_or(GroupChatError::Missing)?;
        if computer.freshness == Freshness::Unsupported {
            return Err(GroupChatError::Unavailable(computer.notice.unwrap_or_default()));
        }
        Ok(computer)
    }

    pub(super) fn listen(&self) {
        if !self.0.reader.view().group_chats_enabled() {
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
                let group_chats = GroupChats(inner);
                let event = match event {
                    Ok(e) => e,
                    Err(RecvError::Closed) => break,
                    Err(RecvError::Lagged(_)) => {
                        group_chats.reset_streams(None);
                        continue;
                    }
                };
                let (key, envelope) = match &*event {
                    RelayEvent::Mail { key, envelope, .. } => (key, envelope),
                    RelayEvent::Disconnected(_) => {
                        group_chats.reset_streams(None);
                        continue;
                    }
                    RelayEvent::Gone { address, .. } => {
                        if let Some(m) = group_chats
                            .0
                            .reader
                            .view()
                            .roster
                            .members
                            .iter()
                            .find(|m| m.address == Some(*address))
                        {
                            group_chats.reset_streams(Some(&encode(&m.key)));
                        }
                        continue;
                    }
                    _ => continue,
                };
                if !envelope.0.contains_key("groupChats") && !envelope.0.contains_key("groupChatsPart") {
                    continue;
                }
                let sender = encode(key);
                if !group_chats
                    .computer(&sender)
                    .is_ok_and(|c| c.freshness == Freshness::Fresh)
                {
                    continue;
                }
                let Some(value) = envelope.0.get("groupChats").cloned().or_else(|| {
                    parts
                        .take_part(&sender, envelope.0.get("groupChatsPart")?)
                        .map(|p| p.0)
                }) else {
                    continue;
                };
                if let Some(mail) = kuvo_protocol::later::mail("group chat mail", value) {
                    tokio::spawn(async move {
                        let _ = group_chats.receive(sender, mail).await;
                    });
                }
            }
        });
    }

    fn route(&self, peer: &str) -> Reply<(&RelayHandle, kuvo_wire::keys::Host)> {
        let relay = self
            .0
            .network
            .relay
            .as_ref()
            .ok_or(GroupChatError::Unsupported)?;
        if self.computer(peer)?.freshness != Freshness::Fresh {
            return Err(GroupChatError::Unavailable(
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
            .ok_or(GroupChatError::Missing)?;
        Ok((relay, host))
    }

    pub(super) async fn send(&self, peer: &str, mail: &GroupChatMail) -> Reply<()> {
        let (relay, host) = self.route(peer)?;
        for frame in frames(mail, self.now() as i64)? {
            relay
                .sender
                .mail(host.clone(), frame)
                .await
                .map_err(|_| GroupChatError::Unavailable("Couldn’t reach the other computer.".into()))?;
        }
        Ok(())
    }

    pub(super) fn recover(&self) -> Reply<()> {
        // (This computer can have stopped between the leader's word and telling the other one.)
        let handing: HashSet<_> = {
            let b = self.0.network.book.lock().unwrap();
            b.sent.values().filter_map(|j| match &j.mail.body {
                MailKind::StartTask { part } => Some(part.group_chat.clone()),
                _ => None,
            }).collect()
        };
        for group_chat in &handing {
            self.call_off_parts(group_chat);
        }
        let (mut pending, grants) = {
            let b = self.0.network.book.lock().unwrap();
            let pending = b
                .sent
                .values()
                .filter(|j| !j.acknowledged || matches!(j.mail.body, MailKind::Grant { .. }))
                .map(|j| (j.peer.clone(), j.mail.clone()))
                .collect::<Vec<_>>();
            let grants = b
                .received
                .values()
                .filter_map(|j| {
                    if let MailKind::Grant { grant, .. } = &j.mail.body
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
        pending.retain(|(peer, mail)| !self.acknowledged(peer, mail) || self.gives_live_turn(mail));
        // The sealed request is the inbox. A missing final reply means the
        // receiving computer still owes work, even after sending Queued.
        let inbox = {
            let mut b = self.0.network.book.lock().unwrap();
            let pending = b
                .received
                .iter()
                .filter(|((peer, id), j)| {
                    deferred(&j.mail)
                        && !b.sent.contains_key(&(peer.clone(), format!("reply_{id}")))
                })
                .map(|(key, j)| (key.clone(), j.mail.clone()))
                .collect::<Vec<_>>();
            pending
                .into_iter()
                .filter(|(key, _)| b.processing.insert(key.clone()))
                .collect::<Vec<_>>()
        };
        for ((peer, _), mail) in inbox {
            self.process_inbox(peer, mail);
        }
        for part in self.given_parts() {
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

    // The delivery prefix opts into a separate queue receipt and retried
    // final reply. Keep any pre-upgrade ID, including its original receipt.
    pub(super) fn deferred_id(&self, peer: &str, id: String) -> String {
        if self.queued(peer, &id) {
            id
        } else {
            format!("q_{id}")
        }
    }

    pub(super) fn enqueue(&self, peer: String, id: String, body: MailKind) -> Reply<()> {
        self.computer(&peer)?;
        let mail = GroupChatMail {
            kuvo: 1,
            delivery: id.clone(),
            body,
        };
        frames(&mail, self.now() as i64)?;
        let entry = journal(&peer, mail.clone(), Direction::Outgoing, false)?;
        let mut b = self.0.network.book.lock().unwrap();
        if let MailKind::StartTask { part } = &mail.body
            && b.withdrawn.contains(&(part.group_chat.clone(), part.task.clone()))
        {
            return Err(GroupChatError::Conflict);
        }
        let key = (peer.clone(), id);
        if let Some(old) = b.sent.get(&key) {
            return if old.digest == entry.digest {
                Ok(())
            } else {
                Err(GroupChatError::Conflict)
            };
        }
        if !reads(&mail.body) {
            self.0.store.save_journal(&entry)?;
        }
        b.sent.insert(key, entry);
        drop(b);
        self.0.network.changed.send_replace(());
        self.retry(peer, mail);
        Ok(())
    }

    /// Whether that part is still handed out as it is here, to this one and not started.
    fn hands_out(&self, part: &GroupChatAssignment) -> bool {
        self.hands_out_task(&part.group_chat, &part.task)
    }

    /// Whether the chat still says that it hasn't begun.
    fn hands_out_task(&self, group_chat: &GroupChatRef, task: &str) -> bool {
        self.0.actor.watch(group_chat).is_ok_and(|chat| {
            chat.borrow().task(task).is_some_and(|(_, t)| t.attempt() == task && t.status == TaskStatus::Pending)
        })
    }

    /// Whether the start of a part can leave now, if it hasn't yet. `Err`: the person took the work
    /// back, and the chat says so.
    async fn may_leave(&self, key: &Key, part: &GroupChatAssignment) -> Result<bool, ()> {
        if self.0.network.book.lock().unwrap().sent.get(key).is_none_or(|j| !j.unsent) {
            return Ok(true);
        }
        let Ok(chat) = self.0.actor.watch(&part.group_chat).map(|chat| chat.borrow().clone()) else { return Ok(false) };
        let Some((_, task)) = chat.task(&part.task) else { return Ok(false) };
        if self.unheard(&chat, &part.task).await {
            return Ok(false);
        }
        match self.authorized(&chat, task).await {
            Err(GroupChatError::Refused(reason)) if self.withdraw(&part.group_chat, &part.task) => {
                let task = Task { status: TaskStatus::Refused, report: Some(reason), stuck: None, ..task.clone() };
                self.submit(part.group_chat.clone(), Command::Task(task)).await.map(|_| ()).map_err(|_| ())?;
                Err(())
            }
            answer => Ok(answer.is_ok()),
        }
    }

    /// Notes that the start of a part leaves this computer now, before it does, and whether that's
    /// for the first time. None once it was taken back, or where it can't be noted.
    fn leaves(&self, key: &Key, part: &GroupChatAssignment) -> Option<bool> {
        let mut b = self.0.network.book.lock().unwrap();
        // (Taken back a moment ago, or the chat says already that someone else has it.)
        if b.withdrawn.contains(&(part.group_chat.clone(), part.task.clone())) || !self.hands_out(part) {
            return None;
        }
        let sent = b.sent.get_mut(key)?;
        let first = sent.unsent;
        if first {
            let mut updated = sent.clone();
            updated.unsent = false;
            self.0.store.save_journal(&updated).ok()?;
            *sent = updated;
        }
        Some(first)
    }

    /// `mail`, as it leaves. A new session's start carries what its leader may do at that moment:
    /// it can have waited for its computer for days. Once it left, it stays as it was sent.
    async fn with_lead(&self, key: &Key, mail: &GroupChatMail) -> Reply<GroupChatMail> {
        let MailKind::Start { invitation, fresh, .. } = &mail.body else { return Ok(mail.clone()) };
        let kept = self.0.network.book.lock().unwrap().sent.get(key).cloned().ok_or(GroupChatError::Missing)?;
        if !kept.unsent {
            return Ok(kept.mail);
        }
        let lead = match &self.0.native {
            Some(native) => native.work.group_chat_start_lead(invitation).await?,
            None => None,
        };
        let body = MailKind::Start { invitation: invitation.clone(), fresh: fresh.clone(), lead };
        let left = journal(&key.0, GroupChatMail { body, ..mail.clone() }, Direction::Outgoing, false)?;
        let left = PeerJournal { unsent: false, ..left };
        let mut b = self.0.network.book.lock().unwrap();
        let sent = b.sent.get_mut(key).filter(|j| j.unsent).ok_or(GroupChatError::Conflict)?;
        self.0.store.save_journal(&left)?;
        *sent = left;
        Ok(sent.mail.clone())
    }

    /// The start that left didn't get anywhere, and none did before it.
    fn stayed(&self, key: &Key) {
        let mut b = self.0.network.book.lock().unwrap();
        if let Some(sent) = b.sent.get_mut(key).filter(|j| !j.acknowledged) {
            let mut updated = sent.clone();
            updated.unsent = true;
            if self.0.store.save_journal(&updated).is_ok() {
                *sent = updated;
            }
        }
    }

    /// Sends the start of a part. Whether the relay said it certainly didn't arrive: its computer
    /// isn't there, though it was thought to be.
    async fn send_start(&self, peer: &str, mail: &GroupChatMail) -> bool {
        let Ok((relay, host)) = self.route(peer) else { return true };
        let Ok(frames) = frames(mail, self.now() as i64) else { return true };
        let whole = frames.len() == 1;
        let (failed, failure) = tokio::sync::oneshot::channel();
        match relay.sender.owner_mail(host, frames, failed).await {
            Err(kuvo_peers::relay::Error::Offline) => true,
            Err(_) => false,
            Ok(()) => tokio::time::timeout(INITIAL_RETRY, failure).await.is_ok_and(|lost| lost.is_ok()) && whole,
        }
    }

    /// Takes a part back, if its start hasn't left or whoever got it doesn't take it. From then on
    /// it can't leave. `settle_withdrawn` follows, once the chat says so too or didn't get to. Both
    /// only while the chat takes one command, so no other is under way.
    pub(super) fn withdraw(&self, group_chat: &GroupChatRef, part: &str) -> bool {
        let mut b = self.0.network.book.lock().unwrap();
        let of = (group_chat.clone(), part.to_owned());
        let free = !b.starting.contains(&of) && b.sent.iter()
            .filter(|(_, j)| matches!(&j.mail.body, MailKind::StartTask { part } if part.group_chat == of.0 && part.task == of.1))
            .all(|((peer, id), j)| j.unsent || matches!(
                b.received.get(&(peer.clone(), format!("reply_{id}"))).map(|r| &r.mail.body), Some(MailKind::Refused { .. })
            ));
        if free {
            b.withdrawn.insert(of);
        }
        free
    }

    pub(super) fn settle_withdrawn(&self, group_chat: &GroupChatRef) {
        let mut b = self.0.network.book.lock().unwrap();
        let before = b.withdrawn.len();
        b.withdrawn.retain(|(of, _)| of != group_chat);
        if b.withdrawn.len() != before {
            drop(b);
            self.0.network.changed.send_replace(());
        }
    }

    /// Whether that part's start may have reached its computer by now.
    pub(super) fn left(&self, group_chat: &GroupChatRef, part: &str) -> bool {
        self.0.network.book.lock().unwrap().sent.values().any(|j| {
            !j.unsent && matches!(&j.mail.body, MailKind::StartTask { part: p } if p.group_chat == *group_chat && p.task == part)
        })
    }

    /// Gives a part to a conversation here, unless it was taken back. It can't be until the chat
    /// says that it began, so what this answers with is kept until then.
    pub(super) async fn begin_here(&self, part: &GroupChatAssignment, start: Pending<'_, ()>) -> Reply<Starting> {
        let of = (part.group_chat.clone(), part.task.clone());
        {
            let mut b = self.0.network.book.lock().unwrap();
            if b.withdrawn.contains(&of) {
                return Err(GroupChatError::Conflict);
            }
            b.starting.insert(of.clone());
        }
        let starting = Starting(Arc::downgrade(&self.0), of);
        rules::require(self.hands_out(part), "This part was given to someone else.")?;
        start.await?;
        Ok(starting)
    }

    fn acknowledged(&self, peer: &str, mail: &GroupChatMail) -> bool {
        let key = (peer.to_owned(), mail.delivery.clone());
        self.0.network.book.lock().unwrap().sent.get(&key).is_some_and(|j| j.acknowledged)
    }

    /// Whether this mail gives a turn that the chat still waits for.
    fn gives_live_turn(&self, mail: &GroupChatMail) -> bool {
        let MailKind::Grant { grant, .. } = &mail.body else { return false };
        self.0
            .actor
            .watch(&grant.key.group_chat)
            .is_ok_and(|rx| rx.borrow().grant.as_ref().is_some_and(|g| g.key == grant.key))
    }

    /// Whether that's from a chat here that can't be opened now: nothing says yet whether it's still due.
    fn cant_open(&self, mail: &GroupChatMail) -> bool {
        let chat = match &mail.body {
            MailKind::Grant { grant, .. } => &grant.key.group_chat,
            MailKind::StartTask { part } | MailKind::CheckTask { part } => &part.group_chat,
            MailKind::Invite { invitation } | MailKind::Start { invitation, .. } => &invitation.group_chat,
            _ => return false,
        };
        chat.host == self.here() && self.0.actor.watch(chat).is_err_and(|error| !matches!(error, GroupChatError::Missing))
    }

    fn retry(&self, peer: String, mail: GroupChatMail) {
        let key = (peer.clone(), mail.delivery.clone());
        if !self
            .0
            .network
            .book
            .lock()
            .unwrap()
            .retrying
            .insert(key.clone())
        {
            return;
        }
        let weak = Arc::downgrade(&self.0);
        let mut changed = self.0.network.changed.subscribe();
        let mut reader = self.0.reader.clone();
        tokio::spawn(async move {
            let mut delay = INITIAL_RETRY;
            let mut next = None;
            loop {
                let Some(inner) = weak.upgrade() else { break };
                let group_chats = GroupChats(inner);
                // Its computer keeps a turn until it says how that turn went.
                let live = group_chats.gives_live_turn(&mail);
                let (done, blocked) = {
                    let b = group_chats.0.network.book.lock().unwrap();
                    let done = b.sent.get(&key).is_none_or(|j| j.acknowledged);
                    let blocked = !priority(&mail.body)
                        && b.sent.values().any(|j| {
                            !j.acknowledged && j.peer == peer
                                && (priority(&j.mail.body) || goes_before(&j.mail.body, &mail.body))
                        });
                    (done, blocked)
                };
                if done && !live {
                    break;
                }
                if group_chats.cant_open(&mail) {
                    drop(group_chats);
                    tokio::time::sleep(Duration::from_secs(60)).await;
                    continue;
                }
                let computer = group_chats.computer(&peer);
                if live
                    && let MailKind::Grant { grant, .. } = &mail.body
                    && matches!(computer, Err(GroupChatError::Missing))
                {
                    // It left, so it never says how that turn went.
                    let settled = Command::Settled { key: grant.key.clone(), end: Settlement::Unavailable.into(), unposted: None };
                    if group_chats.submit(grant.key.group_chat.clone(), settled).await.is_ok() {
                        let _ = group_chats.mark_sent(&key);
                        break;
                    }
                }
                let connected = computer.is_ok_and(|c| c.freshness == Freshness::Fresh);
                if !connected {
                    next = None;
                    delay = INITIAL_RETRY;
                }
                if connected && !blocked && !done && next.is_none() {
                    if let MailKind::Invite { invitation } | MailKind::Start { invitation, .. } =
                        &mail.body
                        && group_chats.0.actor.watch(&invitation.group_chat).is_ok_and(|rx| {
                            !rx.borrow().members.iter().any(|m| {
                                m.admission.operation == invitation.operation
                                    && m.invited_at.is_some()
                            })
                        })
                    {
                        let _ = group_chats.mark_sent(&key);
                        break;
                    }
                    if matches!(mail.body, MailKind::Grant { .. }) && !live {
                        let _ = group_chats.mark_sent(&key);
                        break;
                    }
                    if let MailKind::StartTask { part } = &mail.body {
                        if !group_chats.hands_out(part) {
                            let _ = group_chats.mark_sent(&key);
                            break;
                        }
                        // It may have waited for days: whether the person still wants it is asked now.
                        let first = match group_chats.may_leave(&key, part).await {
                            Ok(true) => group_chats.leaves(&key, part),
                            Ok(false) => None,
                            Err(()) => {
                                let _ = group_chats.mark_sent(&key);
                                break;
                            }
                        };
                        let Some(first) = first else {
                            drop(group_chats);
                            tokio::select! {
                                r=changed.changed()=>if r.is_err(){break},
                                _=tokio::time::sleep(INITIAL_RETRY)=>{},
                            }
                            continue;
                        };
                        // (An earlier try may have arrived without an answer.)
                        if group_chats.send_start(&peer, &mail).await && first {
                            group_chats.stayed(&key);
                        }
                        next = Some(tokio::time::Instant::now() + delay);
                        delay = (delay * 2).min(MAX_RETRY);
                        continue;
                    }
                    let allowed = match &mail.body {
                        // The computer it was given to ends it, also when its member has moved.
                        MailKind::Grant { grant, .. } => {
                            view::owner(&reader, &grant.key.member).map(drop)
                        }
                        MailKind::Invite { invitation } => {
                            group_chats.require_owner(&invitation.member, &peer)
                        }
                        MailKind::Result { member, .. } => group_chats.require_owner(member, &peer),
                        // (One that's older gets it once it's updated.)
                        MailKind::Forget { .. } if !group_chats.manages(&peer) => Err(GroupChatError::Unsupported),
                        _ => Ok(()),
                    };
                    if allowed.is_ok()
                        && let Ok(mail) = group_chats.with_lead(&key, &mail).await
                    {
                        let _ = group_chats.send(&peer, &mail).await;
                    }
                    next = Some(tokio::time::Instant::now() + delay);
                    delay = (delay * 2).min(MAX_RETRY);
                }
                drop(group_chats);
                tokio::select! {
                    r=reader.changed()=>if r.is_err(){break},
                    r=changed.changed()=>if r.is_err(){break},
                    _=async{if let Some(time)=next{tokio::time::sleep_until(time).await}else{std::future::pending().await}}=>next=None,
                }
            }
            if let Some(inner) = weak.upgrade() {
                inner.network.book.lock().unwrap().retrying.remove(&key);
            }
        });
    }

    /// The chat that mail asks something of or tells of.
    fn about(&self, mail: &PeerJournal) -> Option<GroupChatRef> {
        use MailKind::*;
        let (here, peer) = (self.here(), &mail.peer);
        Some(match &mail.mail.body {
            Client { command: ClientCommand::Create(c), .. } => {
                let (host, origin) = if mail.direction == Direction::Incoming { (&here, peer) } else { (peer, &here) };
                service::opened(host, "client", origin, &c.operation).ok()?
            }
            // (It says that the chat was deleted, and nothing else.)
            Client { command: ClientCommand::Delete(_), .. } => return None,
            Client { command, .. } => service::target(command).ok()?.2?,
            Action { call } => self.tool_group_chat(call).ok().or_else(|| Some(call.grant.as_ref()?.group_chat.clone()))?,
            Grant { grant, .. } => grant.key.group_chat.clone(),
            Settle { key, .. } | Limited { key, .. } => key.group_chat.clone(),
            Invite { invitation } | Start { invitation, .. } => invitation.group_chat.clone(),
            Forget { group_chat, title: Some(_), .. } => group_chat.clone(),
            CheckTask { part } | StartTask { part } => part.group_chat.clone(),
            Files { group_chat, .. } | Result { group_chat, .. } | TaskReport { group_chat, .. }
                | CallOff { group_chat, .. } | StillMine { group_chat, .. } => group_chat.clone(),
            _ => return None,
        })
    }

    /// Whether that mail goes with its chat. Work handed out goes on, and is held against the result it
    /// comes from. What its computer was told of it still counts after a restart.
    fn goes_with(&self, mail: &PeerJournal, chats: &HashSet<GroupChatRef>) -> bool {
        self.about(mail).is_some_and(|chat| chats.contains(&chat) && (chat.host == self.here() || !matches!(mail.mail.body,
            MailKind::Result { .. } | MailKind::CheckTask { .. } | MailKind::StartTask { .. } | MailKind::CallOff { .. } | MailKind::StillMine { .. })))
    }

    /// The chats of other computers that were deleted, as those said or answered.
    pub(super) fn deleted_elsewhere(&self) -> Vec<GroupChatRef> {
        let b = self.0.network.book.lock().unwrap();
        let told = b.received.values().filter_map(|j| match &j.mail.body {
            MailKind::Forget { group_chat, .. } => Some(group_chat.clone()),
            _ => None,
        });
        let asked = b.sent.iter().filter_map(|((peer, id), j)| match &j.mail.body {
            MailKind::Client { command: command @ ClientCommand::Delete(_), .. } => {
                let answer = b.received.get(&(peer.clone(), format!("reply_{id}")))?;
                matches!(&answer.mail.body, MailKind::ClientReceipt { receipt, .. } if receipt.status == DeliveryStatus::Accepted)
                    .then(|| service::target(command).ok()?.2)?
            }
            _ => None,
        });
        told.chain(asked).collect()
    }

    fn forgot(&self, group_chat: &GroupChatRef) -> bool {
        self.0.network.book.lock().unwrap().received.values()
            .any(|j| matches!(&j.mail.body, MailKind::Forget { group_chat: gone, .. } if gone == group_chat))
    }

    /// Takes the words out of the mail of chats that were deleted, once that mail is done with. Its ID
    /// and digest stay, so one that comes again is still known. The other computers that have mail of one
    /// kept here hear of it, to do the same.
    pub(super) fn empty_mail(&self, chats: HashSet<GroupChatRef>) {
        let group_chats = self.clone();
        tokio::task::spawn_blocking(move || {
            let here = group_chats.here();
            let (mail, others) = {
                let mut b = group_chats.0.network.book.lock().unwrap();
                b.deleted.extend(chats.iter().cloned());
                let mail: Vec<_> = b.sent.values().chain(b.received.values())
                    .filter(|j| group_chats.goes_with(j, &chats))
                    .map(|j| (j.direction, (j.peer.clone(), j.mail.delivery.clone())))
                    .collect();
                let others: HashSet<_> = b.sent.values().chain(b.received.values())
                    .filter(|j| !matches!(j.mail.body, MailKind::Forget { .. }))
                    .filter_map(|j| Some((j.peer.clone(), group_chats.about(j)?)))
                    .filter(|(_, chat)| chat.host == here && chats.contains(chat))
                    .collect();
                (mail, others)
            };
            // (First: once it's empty, nothing says who else had it.)
            for (peer, group_chat) in others {
                if let Err(error) = group_chats.tell_deleted(peer, group_chat) {
                    eprintln!("Kuvo could not tell another computer of a deleted group chat: {error}");
                    return;
                }
            }
            for (direction, key) in mail {
                group_chats.empty_done(direction, &key);
            }
            group_chats.0.network.changed.send_replace(());
        });
    }

    fn tell_deleted(&self, peer: String, group_chat: GroupChatRef) -> Reply<()> {
        let id = digest(&("forget", &group_chat))?;
        match self.enqueue(peer, id, MailKind::Forget { group_chat, member: None, title: None }) {
            // (Or it left, or has no group chats.)
            Err(GroupChatError::Missing | GroupChatError::Unavailable(_)) => Ok(()),
            told => told,
        }
    }

    /// For mail that may just have been done with: takes out what nothing needs any more, and all its
    /// words where its chat was deleted.
    fn finished(&self, direction: Direction, key: &Key) {
        self.shorten(direction, key);
        let chat = {
            let b = self.0.network.book.lock().unwrap();
            let of = match direction { Direction::Outgoing => &b.sent, Direction::Incoming => &b.received };
            if b.deleted.is_empty() {
                return;
            }
            of.get(key).filter(|j| self.goes_with(j, &b.deleted)).and_then(|j| self.about(j))
        };
        let Some(chat) = chat else { return };
        // (It may be the first that came from there.)
        if direction == Direction::Incoming && chat.host == self.here()
            && let Err(error) = self.tell_deleted(key.0.clone(), chat)
        {
            eprintln!("Kuvo could not tell another computer of a deleted group chat: {error}");
            return;
        }
        self.empty_done(direction, key);
    }

    fn shorten(&self, direction: Direction, key: &Key) {
        let mut b = self.0.network.book.lock().unwrap();
        let of = match direction { Direction::Outgoing => &mut b.sent, Direction::Incoming => &mut b.received };
        let Some(kept) = of.get_mut(key) else { return };
        if let Some(short) = shortened(kept) {
            match self.0.store.shorten_journal(&short) {
                Ok(()) => *kept = short,
                Err(error) => eprintln!("Kuvo could not shorten the mail {} of a group chat: {error}", key.1),
            }
        }
    }

    fn empty_done(&self, direction: Direction, key: &Key) {
        if let Err(error) = self.empty(direction, key) {
            eprintln!("Kuvo could not empty the mail {} of a deleted group chat: {error}", key.1);
        }
    }

    fn empty(&self, direction: Direction, key: &Key) -> Reply<()> {
        let mut b = self.0.network.book.lock().unwrap();
        let Book { sent, received, .. } = &mut *b;
        let (asked, answers) = match direction {
            Direction::Outgoing => (sent, received),
            Direction::Incoming => (received, sent),
        };
        let answer = answers.get_mut(&(key.0.clone(), format!("reply_{}", key.1)));
        let Some(asked) = asked.get_mut(key) else { return Ok(()) };
        let done = match direction {
            Direction::Outgoing => asked.acknowledged || asked.unsent,
            Direction::Incoming => answer.is_some(),
        };
        if !done {
            return Ok(());
        }
        let empty = |of: &mut PeerJournal, body: MailKind| {
            let emptied = PeerJournal { acknowledged: of.acknowledged || of.direction == Direction::Outgoing, unsent: false,
                mail: GroupChatMail { body, ..of.mail.clone() }, ..of.clone() };
            self.0.store.empty_journal(&emptied)?;
            *of = emptied;
            Reply::Ok(())
        };
        // (The answer first: it's found by what was asked.)
        if let Some(answer) = answer.filter(|answer| matches!(answer.mail.body, MailKind::Receipt { .. })) {
            let gone = MailKind::Refused { delivery: key.1.clone(), reason: GroupChatError::Missing.to_string() };
            empty(answer, gone)?;
        }
        // Keep the deletion itself so a late invitation can't restore its instruction.
        let body = match &asked.mail.body {
            MailKind::Forget { group_chat, member, .. } => MailKind::Forget {
                group_chat: group_chat.clone(), member: member.clone(), title: None,
            },
            _ => MailKind::Ack { delivery: key.1.clone() },
        };
        empty(asked, body)
    }

    fn mark_sent(&self, key: &Key) -> Reply<()> {
        let mut book = self.0.network.book.lock().unwrap();
        let sent = book.sent.get_mut(key).ok_or(GroupChatError::Conflict)?;
        if !sent.acknowledged {
            let mut updated = sent.clone();
            updated.acknowledged = true;
            match shortened(&updated) {
                Some(short) => {
                    self.0.store.shorten_journal(&short)?;
                    updated = short;
                }
                None if reads(&updated.mail.body) => {}
                None => self.0.store.save_journal(&updated)?,
            }
            *sent = updated;
            self.0.network.changed.send_replace(());
        }
        drop(book);
        self.finished(Direction::Outgoing, key);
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
            changed.changed().await.map_err(|_| GroupChatError::Missing)?;
        }
    }

    pub(super) fn deliveries(&self, group_chat: &GroupChatRef) -> Vec<ClientReceipt> {
        let b = self.0.network.book.lock().unwrap();
        b.sent
            .iter()
            .filter_map(|((peer, id), j)| {
                let MailKind::Client { command, .. } = &j.mail.body else {
                    return None;
                };
                let (_, op, target) = service::target(command).ok()?;
                if target.as_ref() != Some(group_chat) {
                    return None;
                }
                let make = |status, words| ClientReceipt {
                    group_chat: Some(view::link(group_chat)),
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
    /// What the person did in that chat from here and its computer hasn't answered, as they press
    /// Stop. The same stop sent again names the same.
    pub(super) fn unanswered(&self, host: &str, stop: &str, group_chat: &GroupChatRef) -> Vec<String> {
        let b = self.0.network.book.lock().unwrap();
        if let Some(MailKind::Client { before, .. }) = b.sent.get(&(host.into(), stop.into())).map(|j| &j.mail.body) {
            return before.clone();
        }
        let mut before: Vec<_> = b.sent.values()
            .filter(|j| !j.acknowledged && j.peer == host && matches!(&j.mail.body, MailKind::Client { command, .. }
                if !matches!(command, ClientCommand::Stop(_) | ClientCommand::Viewed(_))
                    && service::target(command).is_ok_and(|(_, _, chat)| chat.as_ref() == Some(group_chat))))
            .map(|j| j.mail.delivery.clone())
            .collect();
        before.sort();
        before
    }

    /// Whether the person stopped the chat after `delivery`, which only arrives now.
    fn stopped_since(&self, sender: &str, delivery: &String) -> bool {
        self.0.network.book.lock().unwrap().received.values().any(|j| {
            j.peer == sender && matches!(&j.mail.body, MailKind::Client { before, .. } if before.contains(delivery))
        })
    }

    /// Whatever of `deliveries` already arrived is applied first.
    async fn done_with(&self, sender: &str, deliveries: &[String]) -> Reply<()> {
        let mut changed = self.0.network.changed.subscribe();
        while {
            let b = self.0.network.book.lock().unwrap();
            deliveries.iter().any(|d| b.processing.contains(&(sender.to_owned(), d.clone())))
        } {
            changed.changed().await.map_err(|_| GroupChatError::Missing)?;
        }
        Ok(())
    }

    pub(super) fn delivery_changes(&self) -> watch::Receiver<()> {
        self.0.network.changed.subscribe()
    }

    pub(super) fn follow(&self, key: GrantKey) -> Reply<()> {
        let id = digest(&("settle", &key))?;
        {
            let mut b = self.0.network.book.lock().unwrap();
            if b.sent.contains_key(&(key.group_chat.host.clone(), id.clone()))
                || cancelled(&b, &key)
                || !b.following.insert(id.clone())
            {
                return Ok(());
            }
        }
        let weak = Arc::downgrade(&self.0);
        let voice = self.0.voice.clone();
        tokio::spawn(async move {
            let ended = tokio::select! {
                ended = noting_limits(&weak, &voice, &key, voice.follow(key.clone())) => Some(ended.unwrap_or(Settlement::Failed.into())),
                _ = taken_back(&weak, &key) => None,
            };
            let Some(inner) = weak.upgrade() else { return };
            let group_chats = GroupChats(inner);
            let Some(end) = ended else {
                group_chats.0.network.book.lock().unwrap().following.remove(&id);
                return;
            };
            // (That it can't be read any more changes nothing about how the turn ended.)
            let unposted = match end.outcome {
                Settlement::NoReply | Settlement::Failed => voice.unposted(key.clone()).await.ok().flatten(),
                _ => None,
            };
            if key.group_chat.host == group_chats.here() {
                let _ = group_chats
                    .submit(key.group_chat.clone(), Command::Settled { key, end, unposted })
                    .await;
            } else {
                let _ = group_chats.enqueue(
                    key.group_chat.host.clone(),
                    id.clone(),
                    MailKind::Settle { key, outcome: end.outcome, cut: end.cut, unposted },
                );
            }
            group_chats.0.network.book.lock().unwrap().following.remove(&id);
        });
        Ok(())
    }

    /// Whether the computer of `grant` has it, to be answered when that conversation gets to it.
    pub(super) fn arrived(&self, grant: &Grant) -> bool {
        let key = &grant.key;
        key.computer == self.here() || self.0.network.book.lock().unwrap().sent.values().any(|j| {
            j.acknowledged && j.peer == key.computer && matches!(&j.mail.body, MailKind::Grant { grant, .. } if &grant.key == key)
        })
    }

    /// The start of that task sent to another computer, and which one that is.
    pub(super) fn handed(&self, group_chat: &GroupChatRef, task: &str) -> Option<(String, String)> {
        self.0.network.book.lock().unwrap().sent.iter()
            .find(|(_, j)| matches!(&j.mail.body, MailKind::StartTask { part } if part.group_chat == *group_chat && part.task == task))
            .map(|(key, _)| key.clone())
    }

    /// The part of that name which that computer gave a conversation here.
    pub(super) fn given_here(&self, peer: &str, group_chat: &GroupChatRef, task: &str) -> Option<GroupChatAssignment> {
        let b = self.0.network.book.lock().unwrap();
        b.received.iter().find_map(|((from, id), j)| match &j.mail.body {
            MailKind::StartTask { part } if from == peer && part.group_chat == *group_chat && part.task == task
                && b.sent.get(&(from.clone(), format!("reply_{id}"))).is_some_and(|a| matches!(a.mail.body, MailKind::Ack { .. })) => Some(part.clone()),
            _ => None,
        })
    }

    /// Every part a conversation here was given.
    fn given_parts(&self) -> Vec<GroupChatAssignment> {
        let b = self.0.network.book.lock().unwrap();
        b.received.values().filter_map(|j| match &j.mail.body {
            MailKind::StartTask { part } if b.sent.get(&(j.peer.clone(), format!("reply_{}", j.mail.delivery)))
                .is_some_and(|answer| matches!(answer.mail.body, MailKind::Ack { .. })) => Some(part.clone()),
            _ => None,
        }).collect()
    }

    /// Those that aren't over, or someone else's.
    pub(super) fn parts_here(&self) -> Vec<GroupChatAssignment> {
        let given = self.given_parts();
        if given.is_empty() {
            return given;
        }
        let b = self.0.network.book.lock().unwrap();
        let over: HashSet<_> = b.sent.values().chain(b.received.values()).filter_map(|j| match &j.mail.body {
            MailKind::TaskReport { group_chat, task, .. } | MailKind::CallOff { group_chat, task } => Some((group_chat, task)),
            MailKind::StillMine { group_chat, task, .. } if b.received.get(&(j.peer.clone(), format!("reply_{}", j.mail.delivery)))
                .is_some_and(|answer| matches!(answer.mail.body, MailKind::Refused { .. })) => Some((group_chat, task)),
            _ => None,
        }).collect();
        given.into_iter().filter(|part| !over.contains(&(&part.group_chat, &part.task))).collect()
    }

    fn reported(&self, peer: &str, group_chat: &GroupChatRef, task: &str) -> bool {
        self.0.network.book.lock().unwrap().sent.iter().any(|((to, _), j)| {
            to == peer && matches!(&j.mail.body, MailKind::TaskReport { group_chat: of, task: t, .. } if of == group_chat && t == task)
        })
    }

    /// Whether the leader's computer took back a part this one had begun.
    pub(super) fn was_called_off(&self, group_chat: &GroupChatRef, task: &str) -> bool {
        self.0.network.book.lock().unwrap().received.iter().any(|((from, _), j)| {
            *from == group_chat.host && matches!(&j.mail.body, MailKind::CallOff { group_chat: of, task: t } if of == group_chat && t == task)
        })
    }

    /// What the leader's computer was asked about `part` and hasn't answered, and whether it ever
    /// said that it isn't this one's any more.
    pub(super) fn asked_of(&self, part: &GroupChatAssignment) -> (Option<String>, bool) {
        let b = self.0.network.book.lock().unwrap();
        let (mut open, mut no) = (None, false);
        for ((peer, id), _) in b.sent.iter().filter(|(_, j)| matches!(&j.mail.body, MailKind::StillMine { group_chat, task, .. }
            if *group_chat == part.group_chat && *task == part.task))
        {
            match b.received.get(&(peer.clone(), format!("reply_{id}"))) {
                Some(answer) => no |= matches!(answer.mail.body, MailKind::Refused { .. }),
                None => open = Some(id.clone()),
            }
        }
        (open, no)
    }

    /// Asks the leader's computer whether `part` is still this one's after it was away `since` then.
    /// That question's id. None: that computer can't take a part back.
    pub(super) fn asks_about(&self, part: &GroupChatAssignment, cut: u32, since: u64) -> Reply<Option<String>> {
        let host = &part.group_chat.host;
        if !self.calls_off(host) {
            return Ok(None);
        }
        let id = digest(&("still-mine", part, cut, since, self.now()))?;
        self.enqueue(host.clone(), id.clone(), MailKind::StillMine { group_chat: part.group_chat.clone(), task: part.task.clone(), cut })?;
        Ok(Some(id))
    }

    /// Tells the computers that began a part of this chat which isn't theirs any more, once each.
    pub(super) fn call_off_parts(&self, group_chat: &GroupChatRef) {
        let Ok(chat) = self.0.actor.watch(group_chat).map(|chat| chat.borrow().clone()) else { return };
        let begun: Vec<_> = {
            let b = self.0.network.book.lock().unwrap();
            let reported = |peer: &str, task: &str| b.received.iter().any(|((from, _), j)| {
                from == peer && matches!(&j.mail.body, MailKind::TaskReport { group_chat: of, task: t, .. } if of == group_chat && t == task)
            });
            b.sent.iter().filter_map(|((peer, id), j)| match &j.mail.body {
                MailKind::StartTask { part } if part.group_chat == *group_chat
                    && b.received.get(&(peer.clone(), format!("reply_{id}"))).is_some_and(|a| matches!(a.mail.body, MailKind::Ack { .. }))
                    && !reported(peer, &part.task) => Some((peer.clone(), part.task.clone())),
                _ => None,
            }).collect()
        };
        for (peer, task) in begun.into_iter().filter(|(peer, task)| chat.called_off(task) && self.calls_off(peer)) {
            let off = MailKind::CallOff { group_chat: group_chat.clone(), task: task.clone() };
            if let Err(error) = digest(&("call-off", group_chat, &task)).and_then(|id| self.enqueue(peer, id, off)) {
                eprintln!("Kuvo could not call off a part of a group chat: {error}");
            }
        }
    }

    pub(super) async fn noting_limits<T>(&self, key: &GrantKey, work: Pending<'_, T>) -> Reply<T> {
        noting_limits(&Arc::downgrade(&self.0), &self.0.voice, key, work).await
    }

    /// What this computer last said of that turn's limit, and how often.
    fn last_limit(&self, key: &GrantKey) -> (u64, Option<Limit>) {
        if key.group_chat.host == self.here() {
            return self.0.actor.watch(&key.group_chat).ok()
                .and_then(|chat| chat.borrow().limited.clone())
                .filter(|l| l.grant == key.grant)
                .map_or((0, None), |l| (l.n, l.limit));
        }
        let book = self.0.network.book.lock().unwrap();
        book.sent.values()
            .filter_map(|j| match &j.mail.body {
                MailKind::Limited { key: of, n, limit } if of == key => Some((*n, limit.clone())),
                _ => None,
            })
            .max_by_key(|(n, _)| *n)
            .unwrap_or_default()
    }

    async fn say_limit(&self, key: &GrantKey, n: u64, limit: Option<Limit>) -> Reply<()> {
        let (host, key) = (key.group_chat.host.clone(), key.clone());
        if host == self.here() {
            self.submit(key.group_chat.clone(), Command::Limited { key, n, limit }).await.map(drop)
        } else {
            self.enqueue(host, digest(&("limited", &key, n))?, MailKind::Limited { key, n, limit })
        }
    }

    pub(super) async fn incoming(&self, sender: String, mail: GroupChatMail) -> Reply<()> {
        if mail.kuvo != 1
            || sender == self.here()
            || self.computer(&sender)?.freshness != Freshness::Fresh
            || mail.delivery.is_empty()
            || mail.delivery.len() > 160
        {
            return Err(GroupChatError::Conflict);
        }
        if self.stream_mail(&sender, &mail).await? {
            return Ok(());
        }
        if let MailKind::Queued { delivery } = &mail.body {
            let key = (sender, delivery.clone());
            if mail.delivery != format!("queued_{delivery}")
                || !self
                    .0
                    .network
                    .book
                    .lock()
                    .unwrap()
                    .sent
                    .get(&key)
                    .is_some_and(|j| deferred(&j.mail))
            {
                return Err(GroupChatError::Conflict);
            }
            return self.mark_sent(&key);
        }
        if let Some(id) = mail.delivery.strip_prefix("reply_") {
            // The final reply is itself durable mail. Confirm it only after
            // applying and sealing it, including on replay after a lost ack.
            if id.starts_with("reply_q_")
                && matches!(&mail.body, MailKind::Ack { delivery } if delivery == id)
            {
                return self.mark_sent(&(sender, id.into()));
            }
            self.answer(&sender, id, &mail).await?;
            if id.starts_with("q_") {
                self.send(
                    &sender,
                    &GroupChatMail {
                        kuvo: 1,
                        delivery: format!("reply_{}", mail.delivery),
                        body: MailKind::Ack {
                            delivery: mail.delivery,
                        },
                    },
                )
                .await?;
            }
            return Ok(());
        }
        let key = (sender.clone(), mail.delivery.clone());
        let response = (sender.clone(), format!("reply_{}", mail.delivery));
        let entry = journal(&sender, mail.clone(), Direction::Incoming, false)?;
        let (saved, first) = {
            let mut b = self.0.network.book.lock().unwrap();
            if let Some(old) = b.received.get(&key) {
                if !same_delivery(old, &entry)? {
                    return Err(GroupChatError::Conflict);
                }
            } else {
                if !reads(&mail.body) {
                    self.0.store.save_journal(&entry)?;
                }
                b.received.insert(key.clone(), entry);
                if matches!(mail.body, MailKind::Result { .. } | MailKind::Cancel { .. } | MailKind::CallOff { .. }) {
                    self.0.network.changed.send_replace(());
                }
            }
            let saved = b.sent.get(&response).map(|j| j.mail.clone());
            let first = saved.is_none() && b.processing.insert(key.clone());
            (saved, first)
        };
        if let Some(answer) = saved {
            return self.send(&sender, &answer).await;
        }
        if deferred(&mail) {
            let queued = GroupChatMail {
                kuvo: 1,
                delivery: format!("queued_{}", mail.delivery),
                body: MailKind::Queued {
                    delivery: mail.delivery.clone(),
                },
            };
            if first {
                self.process_inbox(sender.clone(), mail);
            }
            return self.send(&sender, &queued).await;
        }
        if !first {
            return Ok(());
        }
        let outcome = self.apply(&sender, &mail).await;
        let answer = match outcome {
            Ok(body) => Ok(body),
            Err(e @ (GroupChatError::Io(_) | GroupChatError::Unavailable(_))) => Err(e),
            Err(e) => Ok(MailKind::Refused {
                delivery: mail.delivery.clone(),
                reason: e.to_string(),
            }),
        };
        let reply = {
            let mut b = self.0.network.book.lock().unwrap();
            b.processing.remove(&key);
            self.0.network.changed.send_replace(());
            let reply = GroupChatMail {
                kuvo: 1,
                delivery: response.1.clone(),
                body: answer?,
            };
            if reads(&mail.body) {
                b.received.remove(&key);
            } else {
                let answer = journal(&sender, reply.clone(), Direction::Outgoing, true)?;
                self.0.store.save_journal(&answer)?;
                b.sent.insert(response, answer);
            }
            reply
        };
        if let MailKind::StartTask { part } = &mail.body
            && matches!(reply.body, MailKind::Ack { .. })
        {
            self.follow_task(part.clone())?;
        }
        let sent = self.send(&sender, &reply).await;
        self.finished(Direction::Incoming, &key);
        if let MailKind::Delivered { key, .. } = reply.body {
            self.follow(key)?
        }
        sent
    }

    fn process_inbox(&self, peer: String, mail: GroupChatMail) {
        let weak = Arc::downgrade(&self.0);
        let mut reader = self.0.reader.clone();
        let mut changes = self.0.network.changed.subscribe();
        tokio::spawn(async move {
            let id = format!("reply_{}", mail.delivery);
            let mut delay = INITIAL_RETRY;
            loop {
                let Some(inner) = weak.upgrade() else { return };
                let group_chats = GroupChats(inner);
                // On restart the directory can still be catching up. The
                // saved sender must still belong to this setup.
                if !group_chats
                    .computer(&peer)
                    .is_ok_and(|c| c.freshness == Freshness::Fresh)
                {
                    drop(group_chats);
                    if reader.changed().await.is_err() {
                        return;
                    }
                    continue;
                }
                let result = group_chats.apply(&peer, &mail).await;
                let answer = match result {
                    Ok(body) => Some(body),
                    Err(GroupChatError::Io(_) | GroupChatError::Unavailable(_)) => None,
                    Err(error) => Some(MailKind::Refused {
                        delivery: mail.delivery.clone(),
                        reason: error.to_string(),
                    }),
                };
                if let Some(body) = answer
                    && group_chats
                        .enqueue(peer.clone(), id.clone(), body.clone())
                        .is_ok()
                {
                    group_chats
                        .0
                        .network
                        .book
                        .lock()
                        .unwrap()
                        .processing
                        .remove(&(peer.clone(), mail.delivery.clone()));
                    group_chats.finished(Direction::Incoming, &(peer, mail.delivery.clone()));
                    match (&mail.body, body) {
                        (_, MailKind::Delivered { key, .. }) => {
                            let _ = group_chats.follow(key);
                        }
                        (MailKind::StartTask { part }, MailKind::Ack { .. }) => {
                            let _ = group_chats.follow_task(part.clone());
                        }
                        _ => {}
                    }
                    return;
                }
                drop(group_chats);
                // Wait locally for the missing result or owner. Backoff also
                // covers a transient write failure with no directory change.
                tokio::select! {
                    r = reader.changed(), if matches!(mail.body, MailKind::TaskReport { .. }) => if r.is_err(){return},
                    r = changes.changed(), if matches!(mail.body, MailKind::CheckTask { .. } | MailKind::StartTask { .. }) => if r.is_err(){return},
                    _ = tokio::time::sleep(delay) => delay = (delay * 2).min(MAX_RETRY),
                }
            }
        });
    }

    async fn answer(&self, sender: &str, id: &str, reply: &GroupChatMail) -> Reply<()> {
        let key = (sender.to_owned(), id.to_owned());
        let request = {
            let b = self.0.network.book.lock().unwrap();
            let request = b.sent.get(&key).ok_or(GroupChatError::Conflict)?;
            // (Its first answer counts, also where the chat was deleted since and it's another one now.)
            if b.received.contains_key(&(sender.into(), reply.delivery.clone())) {
                drop(b);
                return self.mark_sent(&key);
            }
            if request.acknowledged && !deferred(&request.mail) {
                return Ok(());
            }
            request.mail.body.clone()
        };
        use MailKind::*;
        match (&request, &reply.body) {
            (Client { command, .. }, ClientReceipt { request, receipt })
                if request == id
                    && receipt.operation == service::target(command)?.1
                    && receipt.group_chat.as_ref().is_none_or(|r| {
                        r.host == sender
                            && service::target(command).is_ok_and(|t| {
                                t.2.is_none_or(|expected| view::link(&expected) == *r)
                            })
                    }) => {}
            (Action { call }, Receipt { request, receipt })
                if request == id
                    && call.operation == receipt.operation
                    && receipt.group_chat == self.tool_group_chat(call)? => {}
            (Invite { invitation } | Start { invitation, .. }, Admitted { group_chat, receipt })
                if group_chat == &invitation.group_chat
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
                    key.group_chat.clone(),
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
                | Limited { .. }
                | Files { .. }
                | CheckTask { .. }
                | StartTask { .. }
                | TaskReport { .. }
                | CallOff { .. }
                | StillMine { .. }
                | Forget { .. },
                Ack { delivery },
            ) if delivery == id => {}
            (_, Refused { delivery, .. }) if delivery == id => {
                if let Invite { invitation } | Start { invitation, .. } = &request {
                    let Refused { reason, .. } = &reply.body else {
                        unreachable!()
                    };
                    self.submit(
                        invitation.group_chat.clone(),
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
                        grant.key.group_chat.clone(),
                        Command::Settled {
                            key: grant.key.clone(),
                            end: Settlement::Unavailable.into(),
                            unposted: None,
                        },
                    )
                    .await?;
                }
            }
            _ => return Err(GroupChatError::Conflict),
        }
        let entry = journal(sender, reply.clone(), Direction::Incoming, true)?;
        if !reads(&request) {
            self.0.store.save_journal(&entry)?;
        }
        self.0
            .network
            .book
            .lock()
            .unwrap()
            .received
            .insert((sender.into(), reply.delivery.clone()), entry);
        // Queued may already have stopped the request retries. Wake callers
        // waiting for the final receipt even when that bit did not change.
        self.0.network.changed.send_replace(());
        self.mark_sent(&key)?;
        if let (StartTask { part }, Ack { .. }) = (&request, &reply.body) {
            // (It can have been taken back before this came.)
            self.call_off_parts(&part.group_chat);
        }
        if let (Client { command: command @ ClientCommand::Delete(_), .. }, ClientReceipt { receipt, .. }) = (&request, &reply.body)
            && receipt.status == DeliveryStatus::Accepted
            && let Some(group_chat) = service::target(command)?.2
        {
            self.empty_mail([group_chat].into());
        }
        Ok(())
    }

    /// Lets a member know its chat, unless that was deleted: what was sent before may arrive after.
    async fn inform(&self, group_chat: &GroupChatRef, member: &MemberId, tell: Option<Tell>) -> Reply<()> {
        if self.forgot(group_chat) {
            return Ok(());
        }
        self.0.voice.inform(group_chat.clone(), member.clone(), tell).await?;
        if self.forgot(group_chat) {
            self.0.voice.forget(group_chat.clone(), member.clone(), Parting::InstructionOnly).await?;
        }
        Ok(())
    }

    async fn apply(&self, sender: &str, mail: &GroupChatMail) -> Reply<MailKind> {
        use MailKind::*;
        let request = mail.delivery.clone();
        let ack = Ack {
            delivery: request.clone(),
        };
        match &mail.body {
            Client { command, before, files } => {
                rules::require(!self.stopped_since(sender, &request), "You stopped the chat before this was sent.")?;
                if files.iter().any(|file| file.computer != sender) {
                    return Err(GroupChatError::Conflict);
                }
                self.done_with(sender, before).await?;
                Ok(ClientReceipt {
                    request,
                    receipt: self.hosted_client(sender.into(), command.clone(), files.clone()).await?,
                })
            }
            Action { call } => {
                let mut receipt = self.hosted_tool(sender, call.clone()).await?;
                if let ToolOutcome::Read { page } = &mut receipt.outcome {
                    self.leave_files(page, &call.member, sender).await?;
                }
                Ok(Receipt { request, receipt })
            }
            Files { group_chat, member, files } if group_chat.host == self.here() => {
                let chat = self.0.actor.watch(group_chat)?.borrow().clone();
                if chat.member(member).is_none_or(|m| m.admission.computer.as_deref() != Some(sender)) {
                    self.require_owner(member, sender)?;
                }
                let got = Command::Files { member: member.clone(), files: files.clone() };
                self.submit(group_chat.clone(), got).await?;
                Ok(ack)
            }
            Invite { invitation } | Start { invitation, .. }
                if invitation.group_chat.host == sender
                    && invitation.computer == self.here() =>
            {
                let (fresh, lead) = if let Start { fresh, lead, .. } = &mail.body {
                    (Some(fresh.clone()), lead.clone())
                } else {
                    self.require_owner(&invitation.member, &self.here())?;
                    (None, None)
                };
                let receipt = self.0.voice.admit(invitation.clone(), fresh, lead).await?;
                if receipt.status == Admission::Joined {
                    self.inform(&invitation.group_chat, &invitation.member, None).await?;
                }
                Ok(Admitted {
                    group_chat: invitation.group_chat.clone(),
                    receipt,
                })
            }
            Grant { grant, page }
                if grant.key.group_chat.host == sender
                    && grant.key.computer == self.here()
                    && grant.key.group_chat == page.group_chat =>
            {
                let key = &grant.key;
                self.require_owner(&key.member, &self.here())?;
                if cancelled(&self.0.network.book.lock().unwrap(), key) {
                    return Err(GroupChatError::Conflict);
                }
                let chats = Arc::downgrade(&self.0);
                let begin = async {
                    let mut page = page.clone();
                    self.bring_files(&mut page, &key.member, &key.conversation).await;
                    self.noting_limits(key, self.0.voice.prompt(grant.clone(), page)).await
                };
                let begun = tokio::select! {
                    begun = begin => Some(begun?),
                    _ = taken_back(&chats, key) => None,
                };
                if begun.is_none() || cancelled(&self.0.network.book.lock().unwrap(), key) {
                    self.0.voice.cancel(key.clone()).await?;
                    return Err(GroupChatError::Conflict);
                }
                Ok(Delivered {
                    key: key.clone(),
                    through: page.through,
                })
            }
            Cancel { key } if key.group_chat.host == sender && key.computer == self.here() => {
                self.0.voice.cancel(key.clone()).await?;
                Ok(ack)
            }
            // (The turn was given to that computer, even if the member has moved since.)
            Settle { key, outcome, cut, unposted } if key.computer == sender && key.group_chat.host == self.here() => {
                self.submit(
                    key.group_chat.clone(),
                    Command::Settled {
                        key: key.clone(),
                        end: TurnEnd { outcome: *outcome, cut: *cut },
                        unposted: unposted.clone(),
                    },
                )
                .await?;
                Ok(ack)
            }
            Limited { key, n, limit } if key.computer == sender && key.group_chat.host == self.here() => {
                let limited = Command::Limited { key: key.clone(), n: *n, limit: limit.clone() };
                self.submit(key.group_chat.clone(), limited).await?;
                Ok(ack)
            }
            CheckTask { part } | StartTask { part } => {
                // Work must refer to the exact immutable result already
                // committed by this host and delivered to this member. That
                // says all there is to know of the chat: who leads it, and
                // who was invited where, can have changed since it joined.
                if part.group_chat.host != sender {
                    return Err(GroupChatError::Conflict);
                }
                let known = self.0.network.book.lock().unwrap().received.values().any(|j| {
                    j.peer == sender && matches!(&j.mail.body, Result { group_chat, member, result, .. }
                        if group_chat == &part.group_chat
                            && member == &part.assignment.member
                            && result.id == part.result
                            && !result.fallback
                            && result.assignments.iter().enumerate().any(|(i, a)| {
                                a == &part.assignment
                                    && part.task == format!("{}_task_{i}", result.id)
                            }))
                });
                if !known {
                    return Err(GroupChatError::Unavailable(
                        "Waiting for the saved result.".into(),
                    ));
                }
                self.receive_task(sender, part, matches!(mail.body, StartTask { .. }))
                    .await?;
                Ok(ack)
            }
            TaskReport { group_chat, task, status, reason } => {
                self.report_task(sender, group_chat, task, *status, reason.clone()).await?;
                Ok(ack)
            }
            // (Only a part that chat gave this computer. Anything else changes nothing.)
            CallOff { group_chat, task } if group_chat.host == sender => {
                let part = self.given_here(sender, group_chat, task).ok_or(GroupChatError::Conflict)?;
                if !self.reported(sender, group_chat, task) {
                    self.native()?.call_off(&part).await?;
                }
                Ok(ack)
            }
            StillMine { group_chat, task, .. } if group_chat.host == self.here() => {
                match self.0.actor.watch(group_chat) {
                    Ok(_) => {}
                    Err(GroupChatError::Missing) => return Err(GroupChatError::Missing),
                    // (Its chat can't be read now, which is no answer.)
                    Err(error) => return Err(GroupChatError::Unavailable(error.to_string())),
                }
                rules::require(
                    self.handed(group_chat, task).is_some_and(|(peer, _)| peer == sender),
                    "This part isn’t yours.",
                )?;
                let news = self.hands_out_task(group_chat, task);
                self.submit(group_chat.clone(), Command::Back { part: task.clone() }).await?;
                if news {
                    self.watch_far(group_chat.clone(), task.clone(), sender.to_owned());
                }
                Ok(ack)
            }
            Forget { group_chat, member, title } if group_chat.host == sender => {
                self.empty_mail([group_chat.clone()].into());
                if let Some(member) = member {
                    self.require_owner(member, &self.here())?;
                    self.0.voice.forget(group_chat.clone(), member.clone(), Parting::Deleted(title.clone())).await?;
                }
                Ok(ack)
            }
            Result {
                group_chat,
                member,
                result,
                tell,
                ended,
            } if group_chat.host == sender => {
                self.require_owner(member, &self.here())?;
                let tell = tell.clone().map(|name| Tell { name, result: result.clone(), ended: ended.clone() });
                self.inform(group_chat, member, tell).await?;
                Ok(ack)
            }
            _ => Err(GroupChatError::Conflict),
        }
    }
}
/// Does `work` for that turn, and says meanwhile when its conversation stops at a usage limit it
/// goes on after by itself.
async fn noting_limits<T>(
    chats: &std::sync::Weak<service::Inner>,
    voice: &Arc<dyn Voice>,
    key: &GrantKey,
    mut work: Pending<'_, T>,
) -> Reply<T> {
    let (mut n, mut was) = match chats.upgrade() {
        Some(inner) => GroupChats(inner).last_limit(key),
        None => return Err(GroupChatError::Unsupported),
    };
    let mut readable = true;
    loop {
        let limit = tokio::select! {
            done = &mut work => return done,
            limit = voice.limited(key.clone(), was.clone()), if readable => limit,
        };
        let (Ok(limit), Some(inner)) = (limit, chats.upgrade()) else {
            readable = false;
            continue;
        };
        n += 1;
        readable = GroupChats(inner).say_limit(key, n, limit.clone()).await.is_ok();
        was = limit;
    }
}
/// Ends once the chat no longer waits for that turn: whatever happens in its conversation then is
/// no longer the chat's to watch.
async fn taken_back(chats: &std::sync::Weak<service::Inner>, key: &GrantKey) {
    let Some(chats) = chats.upgrade().map(GroupChats) else { return };
    if key.group_chat.host == chats.here() {
        let Ok(mut chat) = chats.0.actor.watch(&key.group_chat) else { return };
        drop(chats);
        let _ = chat.wait_for(|chat| chat.grant.as_ref().is_none_or(|g| g.key != *key)).await;
        return;
    }
    let mut changed = chats.0.network.changed.subscribe();
    let weak = Arc::downgrade(&chats.0);
    drop(chats);
    while weak.upgrade().is_some_and(|inner| !cancelled(&inner.network.book.lock().unwrap(), key))
        && changed.changed().await.is_ok()
    {}
}
const INITIAL_RETRY: Duration = Duration::from_secs(15);
const MAX_RETRY: Duration = Duration::from_secs(300);

fn deferred(mail: &GroupChatMail) -> bool {
    mail.delivery.starts_with("q_")
        && matches!(
            mail.body,
            MailKind::Grant { .. }
                | MailKind::CheckTask { .. }
                | MailKind::StartTask { .. }
                | MailKind::TaskReport { .. }
        )
}

fn cancelled(b: &Book, key: &GrantKey) -> bool {
    b.received
        .values()
        .any(|j| matches!(&j.mail.body,MailKind::Cancel{key:k} if k==key && j.peer==key.group_chat.host))
}
/// What a turn posted arrives before the word that it ended, which would close it to the post.
fn goes_before(post: &MailKind, end: &MailKind) -> bool {
    matches!((post, end), (MailKind::Action { call }, MailKind::Settle { key, .. }) if call.grant.as_ref() == Some(key))
}
fn priority(body: &MailKind) -> bool {
    matches!(
        body,
        MailKind::Cancel { .. }
            | MailKind::Client {
                command: ClientCommand::Stop(_),
                ..
            }
    )
}
