//! One writer per host. Peer handlers and local routes enter the same actor.
use super::*;
use kuvo_peers::{relay::RelayHandle, setup_lists::Reader};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    sync::{Mutex, Weak},
};

#[derive(Clone)]
pub struct GroupChats(pub(super) Arc<Inner>);

pub(super) struct Inner {
    pub reader: Reader,
    pub store: Arc<dyn GroupChatStore>,
    pub actor: Arc<dyn GroupChatActor>,
    pub voice: Arc<dyn Voice>,
    pub native: Option<Arc<resident::Native>>,
    pub network: peer::Network,
    pub news: news::News,
    pub begins: begins::Begins,
    watching: Mutex<HashSet<GroupChatRef>>,
}

/// A weak return path lets the resident shut down while a group chat is asleep.
struct Effects(Weak<Inner>, Option<Arc<dyn Dispatch>>);
impl Dispatch for Effects {
    fn deliver(&self, group_chat: Arc<GroupChat>, delivery: Delivery) -> Pending<'_, ()> {
        Box::pin(async move {
            let group_chats = GroupChats(self.0.upgrade().ok_or(GroupChatError::Unsupported)?);
            match delivery.effect {
                Effect::Note { .. } | Effect::Observe(_) | Effect::Task(_) => {
                    if let Some(other) = &self.1 {
                        other.deliver(group_chat, delivery).await
                    } else {
                        group_chats.native_effect(group_chat, delivery).await
                    }
                }
                _ => group_chats.effect(group_chat, delivery).await,
            }
        })
    }
}

pub(super) fn digest(value: &impl serde::Serialize) -> Reply<String> {
    Ok(hex::encode(Sha256::digest(serde_json::to_vec(value)?)))
}

pub(super) fn target(command: &ClientCommand) -> Reply<(&str, &str, Option<GroupChatRef>)> {
    let (operation, link) = match command {
        ClientCommand::Create(c) => return Ok((&c.host, &c.operation, None)),
        ClientCommand::Send(c) => (&c.operation, &c.group_chat),
        ClientCommand::Stop(c) => (&c.operation, &c.group_chat),
        ClientCommand::Viewed(c) => (&c.operation, &c.group_chat),
        ClientCommand::Answer(c) => (&c.operation, &c.group_chat),
        ClientCommand::GoOn(c) => (&c.operation, &c.group_chat),
        ClientCommand::Lead(c) => (&c.operation, &c.group_chat),
        ClientCommand::Rename(c) => (&c.operation, &c.group_chat),
        ClientCommand::Delete(c) => (&c.operation, &c.group_chat),
    };
    Ok((&link.host, operation, Some(view::reference(link)?)))
}

/// The chat that `operation` opens on `host`.
pub(super) fn opened(host: &str, kind: &str, origin: &str, operation: &str) -> Reply<GroupChatRef> {
    let id = format!("group_chat_{}", digest(&(host, kind, origin, operation))?)
        .parse()
        .map_err(|_| GroupChatError::Conflict)?;
    Ok(GroupChatRef { host: host.to_owned(), id })
}

/// How long a fresh session may take to show up in the directory.
const LISTED: std::time::Duration = std::time::Duration::from_secs(10 * 60);

fn operation(id: &str) -> Reply<()> {
    if id.trim().is_empty() || id.len() > 256 {
        Err(GroupChatError::Refused("Send a valid operation ID.".into()))
    } else {
        Ok(())
    }
}

impl GroupChats {
    /// The actor factory receives the dispatch port before any group chat resumes.
    pub async fn open(
        reader: Reader,
        relay: Option<RelayHandle>,
        store: Arc<dyn GroupChatStore>,
        voice: Arc<dyn Voice>,
        other: Arc<dyn Dispatch>,
        build: impl FnOnce(Arc<dyn Dispatch>) -> Arc<dyn GroupChatActor>,
    ) -> Reply<Self> {
        let group_chats = Self::build(reader, relay, store, voice, None, Some(other), build)?;
        group_chats.resume().await?;
        Ok(group_chats)
    }

    pub(super) fn build(
        reader: Reader,
        relay: Option<RelayHandle>,
        store: Arc<dyn GroupChatStore>,
        voice: Arc<dyn Voice>,
        native: Option<Arc<resident::Native>>,
        other: Option<Arc<dyn Dispatch>>,
        build: impl FnOnce(Arc<dyn Dispatch>) -> Arc<dyn GroupChatActor>,
    ) -> Reply<Self> {
        let journals = store.journals()?;
        let group_chats = Self(Arc::new_cyclic(move |weak| {
            let actor = build(Arc::new(Effects(weak.clone(), other)));
            Inner {
                reader,
                store,
                voice,
                native,
                actor,
                network: peer::Network::new(relay, journals),
                news: news::News::default(),
                begins: Default::default(),
                watching: Mutex::default(),
            }
        }));
        Ok(group_chats)
    }

    /// How many chats couldn't be opened.
    pub(super) async fn resume(&self) -> Reply<usize> {
        let (group_chats, mut unopened) = (self, 0);
        let ids = group_chats.0.store.list()?;
        group_chats.listen();
        if let Some(native) = &group_chats.0.native {
            native.follow_link(group_chats).await;
        }
        let mut deleted = std::collections::HashSet::new();
        for id in ids {
            let group_chat = GroupChatRef {
                host: group_chats.here(),
                id,
            };
            // (One that can't be opened keeps none of the others from it.)
            if let Err(error) = group_chats.submit(group_chat.clone(), Command::Resume).await {
                let why = group_chats.0.store.load(&group_chat.id).err().unwrap_or(error);
                eprintln!("Kuvo could not open the group chat {}: {why}", group_chat.id);
                unopened += 1;
                continue;
            }
            if group_chats.0.native.is_some() {
                match group_chats.0.actor.watch(&group_chat) {
                    Ok(saved) => group_chats.resume_tasks(&saved.borrow())?,
                    // Deleted.
                    Err(GroupChatError::Missing) => {
                        if let Some(native) = group_chats.0.native.as_ref().filter(|native| native.remains(&group_chat.id)) {
                            native.clear(group_chat.id.clone()).await;
                        }
                        deleted.insert(group_chat);
                    }
                    Err(error) => return Err(error),
                }
            }
        }
        group_chats.recover()?;
        deleted.extend(group_chats.deleted_elsewhere());
        if !deleted.is_empty() {
            group_chats.empty_mail(deleted);
        }
        Ok(unopened)
    }
    pub fn here(&self) -> String {
        self.0.reader.view().roster.local().id
    }
    pub(super) fn now(&self) -> u64 {
        self.0.reader.now() as u64
    }
    fn opening(&self, kind: &str, origin: &str, operation: &str) -> Reply<GroupChatRef> {
        opened(&self.here(), kind, origin, operation)
    }

    pub(super) async fn submit(&self, group_chat: GroupChatRef, c: Command) -> Reply<Outcome> {
        if group_chat.host != self.here() {
            return Err(GroupChatError::Missing);
        }
        let _verified = self.prepare_work(&group_chat, &c).await?;
        let ends = matches!(&c, Command::Tool(ToolCall { tool: GroupChatTool::GroupChatPart(_), .. }) | Command::Client { command: ClientCommand::Stop(_), .. });
        let outcome = self.0.actor.submit(group_chat.clone(), c, self.now()).await?;
        if ends {
            self.call_off_parts(&group_chat);
        }
        let mut watching = self.0.watching.lock().unwrap();
        if !watching.contains(&group_chat) {
            match self.0.actor.watch(&group_chat) {
                Ok(rx) => {
                    watching.insert(group_chat);
                    self.observe(rx);
                }
                // Deleted.
                Err(GroupChatError::Missing) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(outcome)
    }

    pub(super) async fn hosted_client(
        &self,
        origin: String,
        command: ClientCommand,
        files: Vec<SharedFile>,
    ) -> Reply<ClientReceipt> {
        files::short_enough(&command)?;
        let (host, op, existing) = target(&command)?;
        operation(op)?;
        if host != self.here() {
            return Err(GroupChatError::Missing);
        }
        let group_chat = match existing {
            Some(group_chat) => group_chat,
            None => {
                let group_chat = self.opening("client", &origin, op)?;
                if let ClientCommand::Create(c) = &command
                    && self.0.actor.watch(&group_chat).is_err()
                {
                    self.require_owner(&MemberId::Bot(c.leader.clone()), host)?;
                }
                group_chat
            }
        };
        let deleted = matches!(command, ClientCommand::Delete(_)).then(|| group_chat.clone());
        match self
            .submit(group_chat, Command::Client { origin, command, files })
            .await?
        {
            Outcome::Receipt(Response::Client(receipt)) => {
                if let Some(group_chat) = deleted {
                    if let Some(native) = &self.0.native {
                        native.clear(group_chat.id.clone()).await;
                    }
                    self.empty_mail([group_chat].into());
                }
                Ok(receipt)
            }
            _ => Err(GroupChatError::Conflict),
        }
    }

    pub(super) fn tool_group_chat(&self, call: &ToolCall) -> Reply<GroupChatRef> {
        operation(&call.operation)?;
        match &call.tool {
            GroupChatTool::GroupChatOpen(_)
                if matches!(call.member, MemberId::Bot(_)) && call.computer == self.here() =>
            {
                self.opening("tool", &call.conversation, &call.operation)
            }
            GroupChatTool::GroupChatOpen(_) => Err(GroupChatError::Refused(
                "Only a bot can open a group chat here.".into(),
            )),
            GroupChatTool::GroupChatRead(read) => Ok(read.group_chat.clone()),
            GroupChatTool::GroupChatRequestFloor(request) => Ok(request.group_chat.clone()),
            tool => match (call.grant.as_ref().map(|g| &g.group_chat), tool.named()) {
                (Some(given), Some(named)) if given != named => Err(GroupChatError::Conflict),
                (Some(id), _) | (None, Some(id)) => Ok(id.clone()),
                (None, None) => Err(GroupChatError::Conflict),
            },
        }
    }

    pub(super) fn require_owner(&self, id: &MemberId, key: &str) -> Reply<()> {
        if view::owner(&self.0.reader, id)? == key {
            Ok(())
        } else {
            Err(GroupChatError::Conflict)
        }
    }

    pub(super) async fn hosted_tool(&self, sender: &str, mut call: ToolCall) -> Reply<ToolReceipt> {
        let group_chat = self.tool_group_chat(&call)?;
        if group_chat.host != self.here() || call.computer != sender {
            return Err(GroupChatError::Conflict);
        }
        // A turn is the computer's it was given to until it ends, wherever its member is by then.
        // The actor knows whether it's still that turn.
        if call.grant.as_ref().is_none_or(|key| key.computer != sender) {
            self.require_owner(&call.member, sender)?;
        }
        if !matches!(call.tool, GroupChatTool::GroupChatOpen(_)) {
            let snapshot = self.0.actor.watch(&group_chat)?.borrow().clone();
            if !snapshot.members.iter().any(|m| {
                m.admission.status == Admission::Joined
                    && m.admission.member.as_ref() == Some(&call.member)
                    && m.admission.conversation.as_ref() == Some(&call.conversation)
            }) {
                return Err(GroupChatError::Refused("Only members can use this group chat.".into()));
            }
            snapshot.pin_members(&mut call.tool);
            if !matches!(
                call.tool,
                GroupChatTool::GroupChatRead(_) | GroupChatTool::GroupChatRequestFloor(_)
            ) && let Some(key) = &call.grant
            {
                if key.computer != sender
                    || key.member != call.member
                    || key.prompt != call.prompt
                    || key.conversation != call.conversation
                {
                    return Err(GroupChatError::Conflict);
                }
                // The actor checks the current key *after* looking for an exact retry.
            }
        }
        self.fit(&mut call).await?;
        match self.submit(group_chat, Command::Tool(call)).await? {
            Outcome::Receipt(Response::Tool(receipt)) => Ok(receipt),
            _ => Err(GroupChatError::Conflict),
        }
    }

    /// A member's call, here or on the group chat's computer.
    async fn act(&self, call: ToolCall) -> Reply<ToolReceipt> {
        let here = self.here();
        if call.computer != here {
            return Err(GroupChatError::Conflict);
        }
        let group_chat = self.tool_group_chat(&call)?;
        if group_chat.host == here {
            return self.hosted_tool(&here, call).await;
        }
        self.require_owner(&call.member, &here)?;
        let mut call = call;
        if let GroupChatTool::GroupChatFinish(finish) = &mut call.tool
            && !self.reads_from(&group_chat.host)
        {
            finish.assignments.iter_mut().for_each(|part| part.from = None);
        }
        let reads = matches!(call.tool, GroupChatTool::GroupChatRead(_));
        let id = digest(&("action", &call.conversation, &call.operation))?;
        self.enqueue(group_chat.host.clone(), id.clone(), MailKind::Action { call })?;
        let _asking = reads.then(|| self.asking(&group_chat.host, &id));
        match self
            .response(&group_chat.host, &id, std::time::Duration::from_secs(30))
            .await?
        {
            Some(MailKind::Receipt { receipt, .. }) => Ok(receipt),
            Some(MailKind::Refused { reason, .. }) => Err(GroupChatError::Refused(reason)),
            _ if reads => Err(GroupChatError::Unavailable("The group chat’s computer can’t be reached now.".into())),
            // It stays in this computer's outbox, whatever the turn does next.
            _ => Err(GroupChatError::Unavailable(
                "The group chat’s computer can’t be reached now. This is kept and goes there once it’s back, so don’t send it again.".into(),
            )),
        }
    }

    // A resident can restart before the engine or the other computers
    // have republished ownership. The actor aborts this future on stop or
    // when that turn is no longer the one it waits for.
    async fn destination(&self, id: &MemberId) -> Reply<String> {
        let mut reader = self.0.reader.clone();
        loop {
            match view::owner(&reader, id) {
                Ok(key) => return Ok(key),
                Err(GroupChatError::Unavailable(_)) => {
                    reader.changed().await.map_err(|_| GroupChatError::Missing)?
                }
                Err(e) => return Err(e),
            }
        }
    }

    // Starting a session can finish before its owner publishes the new
    // directory row. Wait on directory changes, but never lose the admission.
    pub(super) async fn admitted(
        &self,
        invitation: &Invitation,
        receipt: AdmissionReceipt,
        fresh: bool,
    ) -> Reply<()> {
        if fresh && receipt.status == Admission::Joined {
            if receipt.computer.as_deref() != Some(&self.here())
                && let Some(native) = &self.0.native
            {
                native.work.group_chat_member_started(invitation).await;
            }
            let mut reader = self.0.reader.clone();
            let MemberId::Session(id) = &invitation.member else {
                return Err(GroupChatError::Conflict);
            };
            let spec = MemberSpec::Session(id.clone());
            let available = async {
                loop {
                    if let Ok(member) =
                        view::resolve(&reader, &invitation.group_chat, &spec, &invitation.operation)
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
            let _ = tokio::time::timeout(LISTED, available).await;
        }
        self.submit(invitation.group_chat.clone(), Command::Admitted(receipt))
            .await?;
        Ok(())
    }

    pub(super) async fn effect(&self, group_chat: Arc<GroupChat>, delivery: Delivery) -> Reply<()> {
        let body = match delivery.effect.clone() {
            Effect::Admit(invitation) => {
                let fresh = group_chat
                    .members
                    .iter()
                    .find(|m| m.admission.operation == invitation.operation)
                    .and_then(|m| match &m.spec {
                        MemberSpec::Fresh(f) => Some(f.clone()),
                        _ => None,
                    });
                if fresh.is_none() {
                    if self.destination(&invitation.member).await? != invitation.computer {
                        return Err(GroupChatError::Conflict);
                    }
                }
                let peer = invitation.computer.clone();
                if peer == self.here() {
                    let starting = fresh.is_some();
                    let receipt = self.0.voice.admit(invitation.clone(), fresh, None).await?;
                    return self.admitted(&invitation, receipt, starting).await;
                }
                let mail = match fresh {
                    None => MailKind::Invite { invitation },
                    Some(fresh) => {
                        if let Some(native) = &self.0.native
                            && !self.queued(&peer, &digest(&("effect", &group_chat.group_chat, &delivery.id))?)
                        {
                            native.work.reserve_remote_group_chat_start(&invitation).await?;
                        }
                        // (The leader's rights join it as it leaves: `with_lead`.)
                        MailKind::Start { invitation, fresh, lead: None }
                    }
                };
                (peer, mail)
            }
            Effect::Prompt(grant) => {
                if self.destination(&grant.key.member).await? != grant.key.computer {
                    if delivery.status == DeliveryStatus::Accepted {
                        // It moved after its turn began. The computer that had it says how that
                        // ended, after what it posted. From this one, or one that left, nobody does.
                        if grant.key.computer == self.here() || matches!(self.computer(&grant.key.computer), Err(GroupChatError::Missing)) {
                            let settled = Command::Settled { key: grant.key, end: Settlement::Unavailable.into(), unposted: None };
                            self.submit(group_chat.group_chat.clone(), settled).await?;
                        }
                        return Ok(());
                    }
                    return Err(GroupChatError::Conflict);
                }
                let snapshot = self.0.actor.watch(&group_chat.group_chat)?.borrow().clone();
                if snapshot.grant.as_ref() != Some(&grant) {
                    return Err(GroupChatError::Conflict);
                }
                let mut page = prompt_page(&snapshot, &grant);
                if grant.key.computer == self.here() {
                    let key = grant.key.clone();
                    if delivery.status == DeliveryStatus::Pending {
                        if grant.kind == GrantKind::Plan && key.member == group_chat.leader_id() {
                            // The silent opening card and the result share one stable ID.
                            self.0
                                .voice
                                .inform(group_chat.group_chat.clone(), key.member.clone(), None)
                                .await?;
                        }
                        let through = page.through;
                        self.bring_files(&mut page, &key.member, &key.conversation).await;
                        self.noting_limits(&key, self.0.voice.prompt(grant, page)).await?;
                        self.submit(
                            group_chat.group_chat.clone(),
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
                let peer = grant.key.computer.clone();
                self.leave_files(&mut page, &grant.key.member, &peer).await?;
                (peer, MailKind::Grant { grant, page })
            }
            Effect::Cancel(key) => {
                if key.computer == self.here() {
                    self.0.voice.cancel(key).await?;
                    return self.confirm(&group_chat.group_chat, delivery).await;
                }
                (key.computer.clone(), MailKind::Cancel { key })
            }
            Effect::Card { member, result, tell } => {
                let recorded = group_chat.recorded(&result);
                let ended = recorded.filter(|r| tell && r.closed.is_some()).map(|r| group_chat.endings(r)).unwrap_or_default();
                let result = recorded.map(|r| r.result.clone());
                let tell = tell.then(|| group_chat.name.clone());
                let peer = self.destination(&member).await?;
                if peer == self.here() {
                    self.0
                        .voice
                        .inform(group_chat.group_chat.clone(), member, tell.zip(result).map(|(name, result)| Tell { name, result, ended }))
                        .await?;
                    return self.confirm(&group_chat.group_chat, delivery).await;
                }
                // A remote admission lets its member know the chat.
                let Some(result) = result else {
                    return self.confirm(&group_chat.group_chat, delivery).await;
                };
                (
                    peer,
                    MailKind::Result {
                        group_chat: group_chat.group_chat.clone(),
                        member,
                        result,
                        tell,
                        ended,
                    },
                )
            }
            Effect::Forget(member) => {
                let peer = self.destination(&member).await?;
                if peer == self.here() {
                    self.0.voice.forget(group_chat.group_chat.clone(), member, Parting::Deleted(delivery.title.clone())).await?;
                    return self.confirm(&group_chat.group_chat, delivery).await;
                }
                (peer, MailKind::Forget { group_chat: group_chat.group_chat.clone(), member: Some(member), title: delivery.title.clone() })
            }
            _ => return Err(GroupChatError::Unsupported),
        };
        let id = digest(&("effect", &group_chat.group_chat, &delivery.id))?;
        let peer = body.0;
        let id = if matches!(body.1, MailKind::Grant { .. }) {
            self.deferred_id(&peer, id)
        } else {
            id
        };
        if !self.queued(&peer, &id) {
            self.enqueue(peer.clone(), id.clone(), body.1)?;
        }
        if matches!(delivery.effect, Effect::Cancel(_) | Effect::Card { .. } | Effect::Forget(_)) {
            let response = self
                .response(&peer, &id, std::time::Duration::from_secs(24 * 60 * 60))
                .await?;
            match response {
                Some(MailKind::Ack { .. }) => self.confirm(&group_chat.group_chat, delivery).await?,
                Some(MailKind::Refused { reason, .. }) => {
                    // (It moved while that waited: its new computer has to forget it.)
                    if let Effect::Forget(member) = &delivery.effect && self.destination(member).await? != peer {
                        return Err(GroupChatError::Unavailable("Its conversation has moved.".into()));
                    }
                    return Err(GroupChatError::Refused(reason));
                }
                _ => return Err(GroupChatError::Unavailable("Waiting for delivery.".into())),
            }
        }
        Ok(())
    }

    pub(super) async fn confirm(&self, group_chat: &GroupChatRef, mut delivery: Delivery) -> Reply<()> {
        delivery.status = DeliveryStatus::Accepted;
        self.submit(group_chat.clone(), Command::Delivery(delivery))
            .await?;
        Ok(())
    }
}

pub(super) fn prompt_page(group_chat: &GroupChat, grant: &Grant) -> ReadPage {
    let after = group_chat
        .members
        .iter()
        .find(|m| m.admission.member.as_ref() == Some(&grant.key.member))
        .map_or(0, |m| m.read_through);
    // Only what was there when the turn was given, however late or often it's sent: what came
    // later gets a turn of its own.
    let (rows, _) = view::page(group_chat, after);
    let rows = &rows[..rows.partition_point(|m| m.sequence <= grant.through)];
    let through = rows.last().map_or(after, |m| m.sequence);
    let leader = grant.key.member == MemberId::Bot(group_chat.leader.clone());
    ReadPage {
        name: Some(group_chat.name.clone()),
        group_chat: group_chat.group_chat.clone(),
        revision: group_chat.revision,
        state: group_chat.state,
        purpose: group_chat.purpose.clone(),
        members: group_chat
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
        points: group_chat.agenda.iter().map(|p| p.plan.clone()).collect(),
        question: Some(grant.question.clone()),
        eligible: grant.needs.clone(),
        requests: if leader {
            group_chat.requests.clone()
        } else {
            vec![]
        },
        messages: rows.iter().map(|m| Message { turn: None, text: files::words(&m.text), ..m.clone() }).collect(),
        through,
        more: through < grant.through,
        result: group_chat.result().cloned(),
    }
}

impl GroupChatService for GroupChats {
    fn client(&self, origin: String, mut command: ClientCommand) -> Pending<'_, ClientReceipt> {
        Box::pin(async move {
            if origin != self.here() {
                return Err(GroupChatError::Conflict);
            }
            let given: Vec<_> = match &mut command {
                ClientCommand::Send(send) => send.files.take().into_iter().flatten().map(files::Given::from).collect(),
                _ => vec![],
            };
            files::short_enough(&command)?;
            let (host, op, group_chat) = target(&command)?;
            operation(op)?;
            let (host, op) = (host.to_owned(), op.to_owned());
            if host == origin {
                // (Sent again after it arrived, its files may be gone by now.)
                if !given.is_empty()
                    && let Some(sent) = group_chat.as_ref().and_then(|chat| self.sent_before(chat, &origin, &op))
                {
                    return Ok(sent);
                }
                let files = self.share(given).await?;
                return self.hosted_client(origin, command, files).await;
            }
            let id = digest(&("client", &origin, &op))?;
            let computer = self.computer(&host)?;
            let stop = matches!(command, ClientCommand::Stop(_));
            if computer.freshness != view::Freshness::Fresh
                && !stop
                && !matches!(command, ClientCommand::Send(_))
            {
                return Err(GroupChatError::Unavailable(computer.notice.unwrap_or_default()));
            }
            if matches!(command, ClientCommand::Rename(_) | ClientCommand::Delete(_)) && !self.manages(&host) {
                return Err(GroupChatError::Unavailable(menu::needs_update(&computer.name)));
            }
            let before = group_chat.as_ref().filter(|_| stop).map(|chat| self.unanswered(&host, &id, chat)).unwrap_or_default();
            if given.is_empty() || !self.queued(&host, &id) {
                let mut files = vec![];
                if self.takes_files(&host) {
                    files = self.share(given).await?;
                } else if let ClientCommand::Send(send) = &mut command {
                    self.name_files(&mut send.text, &given);
                }
                self.enqueue(host.clone(), id.clone(), MailKind::Client { command, before, files })?;
            }
            let pending = || ClientReceipt {
                group_chat: group_chat.as_ref().map(view::link),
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
                _ => Err(GroupChatError::Conflict),
            }
        })
    }
    fn tool(&self, call: ToolCall) -> Pending<'_, ToolReceipt> {
        Box::pin(async move {
            let (member, conversation) = (call.member.clone(), call.conversation.clone());
            let mut receipt = self.act(call).await?;
            if let ToolOutcome::Read { page } = &mut receipt.outcome {
                self.bring_files(page, &member, &conversation).await;
                files::as_read(page);
            }
            Ok(receipt)
        })
    }
    fn receive(&self, sender: String, mail: GroupChatMail) -> Pending<'_, ()> {
        Box::pin(self.incoming(sender, mail))
    }
    fn decline(&self, part: GroupChatAssignment, reason: String) -> Pending<'_, ()> {
        Box::pin(self.say_no(part, reason))
    }
    fn candidates(&self) -> Pending<'_, Candidates> {
        Box::pin(async { Ok(view::candidates(&self.0.reader)) })
    }
    fn list(&self) -> Pending<'_, watch::Receiver<Arc<GroupChatList>>> {
        Box::pin(async { self.lists() })
    }
    fn older(&self, cursor: GroupChatRef) -> Pending<'_, GroupChatList> {
        Box::pin(async move {
            let mut list = self.older_group_chats(cursor).await?;
            for row in &mut list.group_chats {
                view::session_faces(row, &self.0.reader);
            }
            Ok(list)
        })
    }
    fn read_all(&self) -> Pending<'_, u64> {
        Box::pin(async {
            let mut read = 0;
            for id in self.0.store.list()? {
                let key = GroupChatRef { host: self.here(), id };
                let (viewed, last, revision) = {
                    let chat = match self.0.actor.watch(&key) {
                        Ok(chat) => chat,
                        // Deleted.
                        Err(GroupChatError::Missing) => continue,
                        Err(error) => return Err(error),
                    };
                    let chat = chat.borrow();
                    (chat.viewed_through, chat.messages.last().map_or(0, |m| m.sequence), chat.revision)
                };
                if last > viewed {
                    let mark = kuvo_protocol::routes::post_kuvo_group_chats_id_viewed::Request {
                        operation: format!("read_all_{revision}_{last}"),
                        group_chat: view::link(&key),
                        through: last.into(),
                    };
                    self.hosted_client(self.here(), ClientCommand::Viewed(mark), vec![]).await?;
                    read += 1;
                }
            }
            Ok(read)
        })
    }
    fn actions(&self, group_chat: GroupChatRef) -> Pending<'_, serde_json::Value> {
        Box::pin(async move { self.menu(&group_chat) })
    }
    fn detail(&self, group_chat: GroupChatRef, reading: Reading) -> Pending<'_, watch::Receiver<Arc<GroupChatDetail>>> {
        Box::pin(self.details(group_chat, reading, true))
    }
}

/// Directory half of the actor's host adapter. The service and picker use
/// the same ownership and mixed-release checks.
pub fn member(
    reader: &Reader,
    store: &dyn GroupChatStore,
    group_chat: &GroupChatRef,
    spec: &MemberSpec,
    operation: &str,
) -> Reply<Member> {
    let mut member = view::resolve(reader, group_chat, spec, operation)?;
    // A new remote pick needs an admission. At the next grant, the same
    // operation is an ownership refresh of an already admitted member.
    // When an admission and its reserved floor commit together, the
    // actor already checked Joined but disk still holds the invitation.
    if member.admission.status == Admission::Pending {
        match store.load(&group_chat.id) {
            Ok(saved)
                if saved.group_chat == *group_chat
                    && saved.members.iter().any(|m| {
                        m.admission.operation == operation
                            && (m.admission.status == Admission::Joined || m.invited_at.is_some())
                            && m.admission.member == member.admission.member
                    }) =>
            {
                member.admission.status = Admission::Joined;
            }
            Ok(_) | Err(GroupChatError::Missing) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(member)
}
