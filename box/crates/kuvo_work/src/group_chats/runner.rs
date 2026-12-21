//! One mailbox and one writer per group chat. Effects run independently after
//! the compare-and-save. Losing a caller does not cancel an accepted write.
use super::*;
use futures_util::{
    StreamExt,
    future::{AbortHandle, abortable},
    stream::FuturesUnordered,
};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    sync::{mpsc, oneshot, watch},
    time::Instant,
};

/// Local, already verified facts. The service resolves directory picks
/// (including root aliases), reserves fresh identities by operation and
/// supplies pending admissions for anything requiring a round trip.
/// No side effects here. A missing permission or event fails closed.
pub trait Host: Send + Sync {
    fn member(&self, group_chat: &GroupChatRef, spec: &MemberSpec, operation: &str) -> Reply<Member>;
    fn item(&self, _caller: &ToolCall, _number: u64) -> Reply<ItemLink> {
        Err(GroupChatError::Missing)
    }
    fn running(&self, _group_chat: &GroupChat, _wait: &Wait) -> bool {
        false
    }
    /// Check the exact saved assignment. For bots require takesWorkFrom
    /// on the destination. For automatic session work verify the leader's
    /// existing task and session lineage independently of the group chat.
    fn allows(&self, _group_chat: &GroupChat, _task: &Task, _mode: work::Start) -> bool {
        false
    }
}

type Snapshot = watch::Sender<Arc<GroupChat>>;
struct Request {
    command: Command,
    now: u64,
    answer: oneshot::Sender<Reply<Outcome>>,
}
#[derive(Clone)]
struct Mailbox {
    tx: mpsc::Sender<Request>,
    snapshot: Arc<Mutex<Option<Snapshot>>>,
}

pub struct Runner {
    store: Arc<dyn GroupChatStore>,
    dispatch: Arc<dyn Dispatch>,
    host: Arc<dyn Host>,
    group_chats: Mutex<HashMap<GroupChatRef, Mailbox>>,
}

impl Runner {
    pub fn new(
        store: Arc<dyn GroupChatStore>,
        dispatch: Arc<dyn Dispatch>,
        host: Arc<dyn Host>,
    ) -> Self {
        Self {
            store,
            dispatch,
            host,
            group_chats: Mutex::default(),
        }
    }

    fn mailbox(&self, key: &GroupChatRef) -> Reply<Mailbox> {
        let mut group_chats = self.group_chats.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(mail) = group_chats.get(key) {
            return Ok(mail.clone());
        }
        let snapshot = match self.store.load(&key.id) {
            Ok(group_chat) if group_chat.group_chat == *key => Some(watch::channel(Arc::new(group_chat)).0),
            Err(GroupChatError::Missing) => None,
            Ok(_) => return Err(GroupChatError::Conflict),
            Err(e) => return Err(e),
        };
        let (tx, rx) = mpsc::channel(64);
        let mailbox = Mailbox {
            tx,
            snapshot: Arc::new(Mutex::new(snapshot)),
        };
        let actor = Actor {
            key: key.clone(),
            snapshot: mailbox.snapshot.clone(),
            host: self.host.clone(),
            store: self.store.clone(),
            dispatch: self.dispatch.clone(),
        };
        tokio::spawn(actor.run(rx));
        group_chats.insert(key.clone(), mailbox.clone());
        Ok(mailbox)
    }
}

impl GroupChatActor for Runner {
    fn submit(&self, group_chat: GroupChatRef, command: Command, now: u64) -> Pending<'_, Outcome> {
        Box::pin(async move {
            let mailbox = self.mailbox(&group_chat)?;
            let (answer, rx) = oneshot::channel();
            mailbox
                .tx
                .send(Request {
                    command,
                    now,
                    answer,
                })
                .await
                .map_err(|_| GroupChatError::Missing)?;
            rx.await.map_err(|_| GroupChatError::Missing)?
        })
    }
    fn watch(&self, group_chat: &GroupChatRef) -> Reply<watch::Receiver<Arc<GroupChat>>> {
        let mailbox = self.mailbox(group_chat)?;
        mailbox
            .snapshot
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(Snapshot::subscribe)
            .ok_or(GroupChatError::Missing)
    }
}

struct Actor {
    key: GroupChatRef,
    snapshot: Arc<Mutex<Option<Snapshot>>>,
    host: Arc<dyn Host>,
    store: Arc<dyn GroupChatStore>,
    dispatch: Arc<dyn Dispatch>,
}

fn identity(command: &Command) -> Reply<Option<(String, String, String)>> {
    let (origin, op, bytes) = match command {
        Command::Client { origin, command } => (
            format!("client/{origin}"),
            discussion::client_operation(command),
            serde_json::to_vec(command)?,
        ),
        Command::Tool(c) => (
            serde_json::to_string(&(&c.computer, &c.conversation, &c.member))?,
            c.operation.as_str(),
            serde_json::to_vec(c)?,
        ),
        _ => return Ok(None),
    };
    rules::require(!op.is_empty(), "Give this action an operation ID.")?;
    Ok(Some((
        origin,
        op.to_owned(),
        hex::encode(Sha256::digest(bytes)),
    )))
}

impl Actor {
    fn current(&self) -> Option<Arc<GroupChat>> {
        self.snapshot
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|tx| tx.borrow().clone())
    }
    fn save(&self, group_chat: GroupChat, previous: Option<u64>) -> Reply<()> {
        self.store.save(&group_chat, previous)?;
        news::committed(self.current().as_deref(), &group_chat);
        let mut snapshot = self.snapshot.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(tx) = snapshot.as_ref() {
            tx.send_replace(Arc::new(group_chat));
        } else {
            *snapshot = Some(watch::channel(Arc::new(group_chat)).0)
        }
        Ok(())
    }

    fn process(&self, c: Command, now: u64) -> Reply<Outcome> {
        let current = self.current();
        let mut group_chat = match &current {
            Some(r) => (**r).clone(),
            None => discussion::new(self.key.clone(), &c, now)?,
        };
        let mut previous = current.as_ref().map(|r| r.revision);
        // Expiration is durable even if a stale tool call is rejected.
        if group_chat.due().is_some_and(|d| d <= now)
            && !matches!(
                c,
                Command::Client {
                    command: ClientCommand::Stop(_),
                    ..
                }
            )
        {
            group_chat.revision += 1;
            group_chat.updated_at = now;
            group_chat.expire(self.host.as_ref())?;
            self.save(group_chat.clone(), previous)?;
            previous = Some(group_chat.revision);
        }
        let identity = identity(&c)?;
        if let Some((origin, operation, digest)) = &identity
            && let Some(saved) = group_chat
                .receipts
                .iter()
                .find(|r| &r.origin == origin && &r.operation == operation)
        {
            if &saved.digest != digest {
                return Err(GroupChatError::Conflict);
            }
            return Ok(Outcome::Receipt(saved.response.clone()));
        }
        let last = group_chat.updated_at;
        group_chat.revision += 1;
        group_chat.updated_at = now.max(last);
        let outcome = group_chat.apply(self.host.as_ref(), c)?;
        if let (Some((origin, operation, digest)), Outcome::Receipt(response)) =
            (identity, &outcome)
        {
            group_chat.receipts.push(Receipt {
                origin,
                operation,
                digest,
                response: response.clone(),
            });
        }
        if let Some(old) = self.current() {
            group_chat.revision = old.revision;
            group_chat.updated_at = old.updated_at;
            if *old == group_chat {
                return Ok(outcome);
            }
            group_chat.revision += 1;
            group_chat.updated_at = now.max(last);
        }
        self.save(group_chat, previous)?;
        Ok(outcome)
    }

    async fn run(self, mut rx: mpsc::Receiver<Request>) {
        let mut jobs = FuturesUnordered::<
            futures_util::future::BoxFuture<
                'static,
                Result<(Delivery, Option<GroupChatError>), futures_util::future::Aborted>,
            >,
        >::new();
        let mut active = HashMap::<String, AbortHandle>::new();
        let mut alarm = None;
        let mut retry = Duration::from_secs(1);
        let mut reload = false;
        let mut clock = (Instant::now(), 0u64);
        loop {
            let elapsed = || clock.1.saturating_add(clock.0.elapsed().as_millis() as u64);
            let (c, now, answer) = tokio::select! {
                biased;
                request=rx.recv()=>{
                    let Some(r)=request else{break};
                    (r.command,r.now.max(elapsed()),Some(r.answer))
                }
                _=async {if let Some(at)=alarm{tokio::time::sleep_until(at).await}else{std::future::pending().await}}=>(Command::Resume,elapsed(),None),
                done=jobs.next(), if !jobs.is_empty()=>{
                    let Some(Ok((mut delivery,error)))=done else {continue};
                    if let Some(handle)=active.get(&delivery.id){handle.abort()}
                    let Some(error)=error else {continue};
                    if matches!(error,GroupChatError::Unavailable(_)) && matches!(delivery.effect,Effect::Note(_)|Effect::Card(_)|Effect::Cancel(_)){continue}
                    delivery.status=DeliveryStatus::Failed;
                    delivery.reason=Some(error.to_string());
                    (Command::Delivery(delivery),elapsed(),None)
                }
            };
            clock = (Instant::now(), now);
            let resume = matches!(c, Command::Resume);
            // A failed seal may have already replaced the file. Read and
            // seal the published revision before replaying its deadlines.
            let changed = (|| {
                if reload {
                    let saved = self.store.load(&self.key.id)?;
                    if saved.group_chat != self.key {
                        return Err(GroupChatError::Conflict);
                    }
                    if let Some(tx) = self.snapshot.lock().unwrap().as_ref() {
                        tx.send_replace(Arc::new(saved));
                    }
                    reload = false;
                }
                self.process(c, now)
            })();
            let blocked = matches!(
                changed,
                Err(GroupChatError::Io(_)
                    | GroupChatError::Held
                    | GroupChatError::Version(_)
                    | GroupChatError::Json(_))
            );
            let current = self.current();
            let due = current.as_ref().and_then(|group_chat| group_chat.due());
            let overdue = due.is_some_and(|d| d <= now);
            if blocked || (overdue && changed.is_err()) {
                reload = current.is_some();
            }
            if let Some(answer) = answer {
                let _ = answer.send(changed);
            } else if let Err(e) = changed {
                eprintln!("Couldn’t update the group chat. {e}")
            }
            if blocked || reload {
                jobs.clear();
                active.clear();
            }
            // Never re-arm an elapsed deadline immediately, even if the
            // reducer could not advance it. Storage failures also need a
            // wake-up when they interrupted the last outstanding effect.
            if reload || overdue {
                alarm = Some(Instant::now() + retry);
                retry = (retry * 2).min(Duration::from_secs(60));
                continue;
            }
            retry = Duration::from_secs(1);
            alarm = due.map(|d| {
                clock
                    .0
                    .checked_add(Duration::from_millis(d.saturating_sub(now)))
                    .unwrap_or_else(|| Instant::now() + Duration::from_secs(86400))
            });
            let Some(group_chat) = current else { continue };
            let pending = |d: &Delivery| match &d.effect {
                Effect::Prompt(g) => group_chat.grant.as_ref().is_some_and(|live| live.key == g.key),
                Effect::Observe(w) => {
                    d.status == DeliveryStatus::Pending
                        && group_chat
                            .checks
                            .iter()
                            .any(|c| c.wait == *w && c.outcome.is_none())
                }
                _ => d.status == DeliveryStatus::Pending,
            };
            active.retain(|id, handle| {
                if group_chat.outbox.iter().any(|d| d.id == *id && pending(d)) {
                    true
                } else {
                    handle.abort();
                    false
                }
            });
            for d in group_chat.outbox.iter().filter(|d| pending(d)) {
                if active.contains_key(&d.id) && !(resume && active[&d.id].is_aborted()) {
                    continue;
                }
                let (dispatch, host, snapshot, delivery) = (
                    self.dispatch.clone(),
                    self.host.clone(),
                    group_chat.clone(),
                    d.clone(),
                );
                let (job, handle) = abortable(async move {
                    let error = if matches!(delivery.effect, Effect::Task(_))
                        && !work::dispatch_allowed(&snapshot, host.as_ref(), &delivery)
                    {
                        Some(GroupChatError::Refused(
                            "Permission to start this work changed.".into(),
                        ))
                    } else {
                        dispatch.deliver(snapshot, delivery.clone()).await.err()
                    };
                    (delivery, error)
                });
                active.insert(d.id.clone(), handle);
                jobs.push(Box::pin(job));
            }
        }
    }
}

/// A Dispatch adapter for voices on this computer. Prompt acceptance and
/// finishing are separate facts. After restart only reattach to a confirmed
/// prompt. A send with an unknown outcome uses the original prompt ID.
pub async fn voice_delivery(
    actor: &dyn GroupChatActor,
    voice: &dyn Voice,
    group_chat: &GroupChat,
    d: &Delivery,
    now: impl Fn() -> u64 + Send + Sync,
) -> Reply<()> {
    let command = match &d.effect {
        Effect::Admit(invitation) => {
            let fresh = group_chat.member(&invitation.member).and_then(|m| match &m.spec {
                MemberSpec::Fresh(f) => Some(f.clone()),
                _ => None,
            });
            Command::Admitted(voice.admit(invitation.clone(), fresh).await?)
        }
        Effect::Prompt(g) => {
            if group_chat.grant.as_ref() != Some(g) {
                return Err(GroupChatError::Conflict);
            }
            if d.status == DeliveryStatus::Pending {
                let page = discussion::prompt_page(group_chat, g);
                let through = page.through;
                voice.prompt(g.clone(), page).await?;
                actor
                    .submit(
                        group_chat.group_chat.clone(),
                        Command::Delivered {
                            key: g.key.clone(),
                            through,
                        },
                        now(),
                    )
                    .await?;
            }
            let outcome = voice
                .follow(g.key.clone())
                .await
                .unwrap_or(Settlement::Unavailable);
            Command::Settled {
                key: g.key.clone(),
                outcome,
            }
        }
        Effect::Cancel(key) => {
            voice.cancel(key.clone()).await?;
            Command::Delivery(Delivery {
                status: DeliveryStatus::Accepted,
                ..d.clone()
            })
        }
        Effect::Card(id) => {
            voice
                .inform(group_chat.group_chat.clone(), id.clone(), group_chat.result.clone())
                .await?;
            Command::Delivery(Delivery {
                status: DeliveryStatus::Accepted,
                ..d.clone()
            })
        }
        _ => return Err(GroupChatError::Unsupported),
    };
    actor.submit(group_chat.group_chat.clone(), command, now()).await?;
    Ok(())
}

// Exercise the actor and sealed store together. Restart drops the actor
// and opens a new store in the same scratch home. The directory, agents,
// event owner and clock are scripted.
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::sync::atomic::{AtomicBool, Ordering};

    #[derive(Default)]
    struct Directory {
        moved: AtomicBool,
    }
    impl Host for Directory {
        fn member(&self, _: &GroupChatRef, spec: &MemberSpec, op: &str) -> Reply<Member> {
            let (id, name) = match spec {
                MemberSpec::Bot(id) => (MemberId::Bot(id.clone()), id),
                MemberSpec::Session(id) => (MemberId::Session(id.clone()), id),
                MemberSpec::Fresh(f) => (MemberId::Session(f.title.clone()), &f.title),
            };
            let computer =
                if name == "review" || name == "builder" && self.moved.load(Ordering::SeqCst) {
                    "B"
                } else {
                    "A"
                };
            let pending = matches!(spec, MemberSpec::Fresh(_));
            Ok(Member {
                spec: spec.clone(),
                name: name.clone(),
                computer_name: Some(computer.into()),
                model: Some(format!("model-{name}")),
                admission: AdmissionReceipt {
                    operation: op.into(),
                    member: Some(id),
                    computer: Some(computer.into()),
                    conversation: Some(format!("ses_{name}")),
                    status: if pending {
                        Admission::Starting
                    } else {
                        Admission::Joined
                    },
                    reason: None,
                },
                answer_by: None,
                unavailable: None,
                read_through: 0,
            })
        }
        fn item(&self, _: &ToolCall, number: u64) -> Reply<ItemLink> {
            Ok(ItemLink {
                id: "stable".into(),
                number,
            })
        }
        fn running(&self, _: &GroupChat, w: &Wait) -> bool {
            w.operation.computer == "B" && w.operation.event == "feed"
        }
        fn allows(&self, _: &GroupChat, task: &Task, mode: work::Start) -> bool {
            matches!(&task.assignment.member,MemberId::Session(id) if id=="builder" || mode==work::Start::User)
        }
    }
    struct Mail(mpsc::UnboundedSender<(Arc<GroupChat>, Delivery)>);
    impl Dispatch for Mail {
        fn deliver(&self, group_chat: Arc<GroupChat>, d: Delivery) -> Pending<'_, ()> {
            Box::pin(async move {
                let _ = self.0.send((group_chat, d));
                Ok(())
            })
        }
    }
    struct Script {
        key: GroupChatRef,
        home: tempfile::TempDir,
        directory: Arc<Directory>,
        actor: Runner,
        mail: mpsc::UnboundedReceiver<(Arc<GroupChat>, Delivery)>,
        now: u64,
    }
    impl Script {
        fn new() -> Self {
            let home = tempfile::tempdir().unwrap();
            let store = Arc::new(store::Store::new(home.path()));
            let directory = Arc::new(Directory::default());
            let (tx, mail) = mpsc::unbounded_channel();
            let actor = Runner::new(store, Arc::new(Mail(tx)), directory.clone());
            Self {
                home,
                directory,
                actor,
                mail,
                key: GroupChatRef {
                    host: "A".into(),
                    id: "group_chat_test".parse().unwrap(),
                },
                now: 1000,
            }
        }
        async fn restart(&mut self) {
            let (tx, mail) = mpsc::unbounded_channel();
            let store = Arc::new(store::Store::new(self.home.path()));
            assert_eq!(store.list().unwrap(), [self.key.id.clone()]);
            self.actor = Runner::new(store, Arc::new(Mail(tx)), self.directory.clone());
            self.mail = mail;
            self.send(Command::Resume).await;
        }
        async fn send(&self, c: Command) -> Outcome {
            self.actor
                .submit(self.key.clone(), c, self.now)
                .await
                .unwrap()
        }
        fn group_chat(&self) -> GroupChat {
            store::Store::new(self.home.path())
                .load(&self.key.id)
                .unwrap()
        }
        fn grant(&self) -> Grant {
            self.group_chat().grant.unwrap()
        }
        fn call(&self, name: &str, args: Value) -> Command {
            let key = self.grant().key;
            Command::Tool(ToolCall {
                operation: format!("op_{}", key.grant),
                member: key.member.clone(),
                conversation: key.conversation.clone(),
                computer: key.computer.clone(),
                prompt: key.prompt.clone(),
                grant: Some(key),
                work_source: None,
                tool: serde_json::from_value(json!({"name":name,"arguments":args})).unwrap(),
            })
        }
        async fn act(&self, name: &str, args: Value) -> ToolOutcome {
            let Outcome::Receipt(Response::Tool(r)) = self.send(self.call(name, args)).await else {
                panic!()
            };
            r.outcome
        }
        fn client(&self, action: &str, mut body: Value) -> Command {
            if action != "create" {
                body["groupChat"] = json!(self.key);
            }
            Command::Client {
                origin: "user".into(),
                command: serde_json::from_value(json!({"action":action,"body":body})).unwrap(),
            }
        }
        async fn open(&self, members: Value) {
            self.send(Command::Tool(ToolCall {
                operation: "open".into(),
                member: MemberId::Bot("lead".into()),
                computer: "A".into(),
                conversation: "ses_lead".into(),
                prompt: "home".into(),
                grant: None,
                work_source: None,
                tool: GroupChatTool::GroupChatOpen(Open {
                    name: "Review".into(),
                    purpose: "Ready?".into(),
                    item: Some(418),
                    members: serde_json::from_value(members).unwrap(),
                }),
            }))
            .await;
        }
        async fn plan(&self, sources: Value) {
            assert!(matches!(
                self.act(
                    "group_chat_plan",
                    json!({"points":[{"id":"p","question":"Ready?","sources":sources}]})
                )
                .await,
                ToolOutcome::Planned { .. }
            ));
        }
        async fn ask(&self, id: &str, n: &Need) {
            let outcome=self.act("group_chat_floor",json!({"point":"p","member":{"session":id},"question":"What changed?","needs":[n]})).await;
            assert!(matches!(outcome, ToolOutcome::Floor { .. }), "{outcome:?}");
        }
        async fn finish(&self) {
            let result=self.act("group_chat_finish",json!({"summary":"Hold.","decided":[{"point":"p","text":"Hold.","why":"More evidence needed.","recommendation":true,"cites":{}}],"open":[]})).await;
            assert!(matches!(result, ToolOutcome::Finished { .. }), "{result:?}");
            self.closed(EndKind::Decided);
        }
        fn closed(&self, end: EndKind) {
            let r = self.group_chat();
            assert_eq!(r.state, GroupChatState::Closed);
            assert_eq!(r.result.unwrap().end, end);
            assert_eq!(
                r.messages
                    .iter()
                    .filter(|m| m.kind == MessageKind::Result)
                    .count(),
                1
            );
            assert!(r.grant.is_none());
        }
        async fn next(&mut self) -> (Arc<GroupChat>, Delivery) {
            tokio::time::timeout(Duration::from_secs(1), self.mail.recv())
                .await
                .unwrap()
                .unwrap()
        }
    }
    fn need(id: &str) -> Need {
        Need {
            point: "p".into(),
            source: id.into(),
            stage: Stage::Gather,
            objection: None,
            rebuttal: false,
        }
    }
    fn sources() -> Value {
        json!([{"id":"a","role":"implementation"},{"id":"b","role":"critique"}])
    }

    #[tokio::test(start_paused = true)]
    async fn leader_alone_finishes_and_retries_the_same_note_after_restart() {
        let mut s = Script::new();
        s.open(json!([])).await;
        assert_eq!(s.grant().kind, GrantKind::Plan);
        s.finish().await;
        let saved = s.group_chat().result;
        let note = s
            .group_chat()
            .outbox
            .into_iter()
            .find(|d| matches!(d.effect, Effect::Note(_)))
            .unwrap();
        s.restart().await;
        let mut got = vec![];
        for _ in 0..2 {
            got.push(s.next().await.1)
        }
        assert!(got.contains(&note));
        let ack = Command::Delivery(Delivery {
            status: DeliveryStatus::Accepted,
            ..note
        });
        s.send(ack.clone()).await;
        let revision = s.group_chat().revision;
        s.send(ack).await;
        s.restart().await;
        assert_eq!(s.group_chat().revision, revision);
        assert_eq!(s.group_chat().result, saved);
        assert!(matches!(s.next().await.1.effect, Effect::Card(_)));
        assert_eq!(
            s.group_chat()
                .outbox
                .iter()
                .filter(|d| matches!(d.effect, Effect::Note(_)))
                .count(),
            1
        );
        let text = result::note(&s.group_chat()).unwrap();
        assert!(text.contains("group_chat_test") && text.contains("More evidence needed."));
    }

    #[tokio::test(start_paused = true)]
    async fn brainstorm_reaches_two_computers_and_never_wakes_the_unused_voice() {
        let mut s = Script::new();
        s.open(json!([{"session":"builder"},{"session":"review"},{"bot":"extra"}]))
            .await;
        assert!(matches!(s.next().await.1.effect, Effect::Prompt(_)));
        s.plan(sources()).await;
        s.ask("builder", &need("a")).await;
        assert_eq!(s.grant().key.computer, "A");
        s.act("group_chat_say", json!({"text":"Index titles. @extra"}))
            .await;
        s.ask("review", &need("b")).await;
        assert_eq!(s.grant().key.computer, "B");
        let page = discussion::prompt_page(&s.group_chat(), &s.grant());
        assert_eq!(page.messages[1].text, "Index titles. @extra");
        s.act("group_chat_pass", json!({})).await;
        assert!(!s.grant().needs.contains(&need("b")));
        s.finish().await;
        assert!(s.group_chat().outbox.iter().all(|d|!matches!(&d.effect,Effect::Prompt(g) if g.key.member==MemberId::Bot("extra".into()))));
    }

    #[tokio::test(start_paused = true)]
    async fn reviewer_gets_one_rebuttal_and_neither_reply_can_create_an_objection() {
        let s = Script::new();
        s.open(json!([{"session":"builder"},{"session":"review"}]))
            .await;
        s.plan(sources()).await;
        s.ask("review", &need("b")).await;
        s.act("group_chat_say",json!({"text":"Please check.","objections":["Does it survive restart?","Check the feed."]})).await;
        let answer = s
            .grant()
            .needs
            .into_iter()
            .find(|n| n.stage == Stage::Resolve)
            .unwrap();
        s.ask("builder", &answer).await;
        assert!(s.grant().question.contains("Does it survive restart?"));
        s.act(
            "group_chat_say",
            json!({"text":"The fix passed.","objections":["Again?"]}),
        )
        .await;
        let choices = s.grant().needs;
        assert_eq!(
            choices,
            vec![Need {
                rebuttal: true,
                ..answer
            }]
        );
        s.ask("review", &choices[0]).await;
        assert!(s.grant().question.contains("The fix passed."));
        s.act(
            "group_chat_say",
            json!({"text":"Still missing on phone.","objections":["Keep talking"]}),
        )
        .await;
        assert_eq!(s.grant().kind, GrantKind::Record);
        s.act("group_chat_finish",json!({"summary":"Still open","decided":[],"open":[{"point":"p","question":"Include phones?","positions":["Local fix passed","Phone missing"],"cites":{"messages":[4,6]}}]})).await;
        s.closed(EndKind::Open);
        assert_eq!(s.group_chat().result.unwrap().open[0].positions.len(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn an_expert_moves_and_only_the_new_owner_can_answer_the_next_grant() {
        let mut s = Script::new();
        s.open(json!([{"session":"builder"}])).await;
        s.plan(sources()).await;
        s.ask("builder", &need("a")).await;
        let key = s.grant().key;
        s.directory.moved.store(true, Ordering::SeqCst);
        s.restart().await;
        assert_eq!(s.grant().key, key);
        s.act("group_chat_say", json!({"text":"We keep titles."})).await;
        s.ask("builder", &need("b")).await;
        assert_eq!(s.grant().key.computer, "B");
        let command = s.call("group_chat_say", json!({"text":"Tags too."}));
        let mut wrong = command.clone();
        if let Command::Tool(c) = &mut wrong {
            c.computer = "A".into()
        }
        assert!(s.actor.submit(s.key.clone(), wrong, s.now).await.is_err());
        s.send(command.clone()).await;
        s.send(command).await;
        assert_eq!(
            s.group_chat()
                .messages
                .iter()
                .filter(|m| m.text == "Tags too.")
                .count(),
            1
        );
        s.finish().await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_rephrased_request_after_a_pass_goes_to_the_result_then_falls_back() {
        let s = Script::new();
        s.open(json!([{"session":"review"}])).await;
        s.plan(json!([{"id":"b","role":"Reviewer","essential":true}]))
            .await;
        s.ask("review", &need("b")).await;
        s.act("group_chat_pass", json!({})).await;
        assert!(matches!(s.act("group_chat_floor",json!({"point":"p","member":{"session":"review"},"question":"Anything else?","needs":[need("b")]})).await,ToolOutcome::Refused{..}));
        assert_eq!(s.grant().kind, GrantKind::Record);
        s.send(Command::Settled {
            key: s.grant().key,
            outcome: Settlement::NoReply,
        })
        .await;
        s.closed(EndKind::Incomplete);
        assert_eq!(
            s.group_chat().result.unwrap().open[0].missing.as_deref(),
            Some("Reviewer")
        );
    }

    #[tokio::test(start_paused = true)]
    async fn first_send_hands_off_once_and_user_mentions_interrupt_a_pending_close_in_order() {
        let mut s = Script::new();
        s.send(s.client("create",json!({"operation":"new","host":"A","leader":"lead","members":[{"session":"review"},{"session":"builder"}]}))).await;
        s.restart().await;
        assert!(s.group_chat().grant.is_none() && s.group_chat().outbox.is_empty());
        let first = s.client(
            "send",
            json!({"operation":"first","text":"Decide.","mentions":[{"session":"builder"}]}),
        );
        s.send(first.clone()).await;
        s.send(first).await;
        assert_eq!(s.grant().kind, GrantKind::Plan);
        assert_eq!(s.group_chat().messages.len(), 1);
        let stale = s.call(
            "group_chat_finish",
            json!({"summary":"old","open":[],"decided":[]}),
        );
        let input=s.client("send",json!({"operation":"interrupt","text":"Wait.","mentions":[{"session":"review"},{"session":"review"},{"session":"builder"}]}));
        s.send(input).await;
        assert!(s.actor.submit(s.key.clone(), stale, s.now).await.is_err());
        assert_eq!(s.grant().key.member, MemberId::Session("review".into()));
        s.act("group_chat_pass", json!({})).await;
        assert_eq!(s.grant().key.member, MemberId::Session("builder".into()));
        s.act("group_chat_say", json!({"text":"Wait until next week."}))
            .await;
        assert_eq!(s.grant().key.member, s.group_chat().leader_id());
        s.finish().await;
        let changed = s.client("send", json!({"operation":"first","text":"Changed."}));
        assert!(matches!(
            s.actor.submit(s.key, changed, s.now).await,
            Err(GroupChatError::Conflict)
        ));
    }

    async fn release() -> Script {
        let s = Script::new();
        s.open(json!([])).await;
        s.plan(json!([{"id":"a","role":"Feed","essential":true}]))
            .await;
        s.act("group_chat_wait",json!({"need":need("a"),"operation":{"computer":"B","event":"feed"},"neededBy":7000000})).await;
        assert_eq!(s.group_chat().state, GroupChatState::WaitingForEvidence);
        assert!(s.group_chat().grant.is_none());
        s
    }
    fn completion() -> Command {
        Command::Evidence {
            operation: Evidence {
                computer: "B".into(),
                event: "feed".into(),
            },
            outcome: CheckOutcome::Completed("Passed".into()),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_progress_question_keeps_the_running_check_as_evidence() {
        let s = release().await;
        s.send(s.client(
            "send",
            json!({"operation":"progress","text":"How’s it going?"}),
        ))
        .await;
        assert!(
            s.group_chat()
                .outbox
                .iter()
                .any(|d| matches!(d.effect, Effect::Observe(_))
                    && d.status == DeliveryStatus::Pending)
        );
        s.send(completion()).await;
        s.act("group_chat_finish",json!({"summary":"Ready","decided":[{"point":"p","text":"Proceed","why":"Feed passed","cites":{"evidence":["feed"]}}],"open":[]})).await;
        s.closed(EndKind::Decided);
        let result = s.group_chat().result.unwrap();
        assert_eq!(result.decided[0].cites.evidence, ["feed"]);
        assert!(result.open.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn a_failed_deadline_write_recovers_without_another_command() {
        let s = Script::new();
        s.open(json!([])).await;
        let mut updates = s.actor.watch(&s.key).unwrap();
        let file = s.home.path().join("group_chats/group_chat_test/group_chat.json");
        let saved = file.with_extension("saved");
        std::fs::rename(&file, &saved).unwrap();
        std::fs::create_dir(&file).unwrap();
        tokio::time::advance(Duration::from_secs(601)).await;
        tokio::task::yield_now().await;
        tokio::task::yield_now().await;
        assert_eq!(updates.borrow().state, GroupChatState::Planning);
        std::fs::remove_dir(&file).unwrap();
        std::fs::rename(saved, file).unwrap();
        let _closed = tokio::time::timeout(
            Duration::from_secs(30),
            updates.wait_for(|r| r.state == GroupChatState::Closed),
        )
        .await
        .unwrap()
        .unwrap();
        s.closed(EndKind::Incomplete);
    }

    #[tokio::test(start_paused = true)]
    async fn a_deadline_conflict_reloads_the_published_revision_after_backoff() {
        let s = Script::new();
        s.open(json!([])).await;
        let mut updates = s.actor.watch(&s.key).unwrap();
        let mut newer = s.group_chat();
        let previous = newer.revision;
        newer.name = "Renamed".into();
        newer.revision += 1;
        store::Store::new(s.home.path())
            .save(&newer, Some(previous))
            .unwrap();
        let deadline = newer.grant.unwrap().answer_by;
        assert!(matches!(
            s.actor
                .submit(s.key.clone(), Command::Resume, deadline)
                .await,
            Err(GroupChatError::Conflict)
        ));
        tokio::time::advance(Duration::from_millis(500)).await;
        assert!(!updates.has_changed().unwrap());
        let closed = tokio::time::timeout(
            Duration::from_secs(5),
            updates.wait_for(|r| r.state == GroupChatState::Closed),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(closed.name, "Renamed");
        assert_eq!(closed.revision, previous + 2);
    }

    #[tokio::test(start_paused = true)]
    async fn evidence_after_a_progress_question_cannot_reopen_a_finished_group_chat() {
        let s = release().await;
        s.send(s.client(
            "send",
            json!({"operation":"progress","text":"How’s it going?"}),
        ))
        .await;
        s.act(
            "group_chat_finish",
            json!({"summary":"Hold","decided":[],"open":[]}),
        )
        .await;
        s.closed(EndKind::Open);
        let closed = s.group_chat();
        s.send(completion()).await;
        assert_eq!(s.group_chat(), closed);
    }

    #[tokio::test(start_paused = true)]
    async fn release_sleeps_past_an_ordinary_prompt_then_wakes_once_even_after_restart() {
        let mut s = release().await;
        s.now += 1_000_000;
        s.restart().await;
        assert!(matches!(s.next().await.1.effect, Effect::Observe(_)));
        s.send(completion()).await;
        let g = s.grant();
        assert_eq!(g.kind, GrantKind::Choose);
        s.send(completion()).await;
        assert_eq!(s.grant(), g);
        assert_eq!(
            s.group_chat()
                .messages
                .iter()
                .filter(|m| m.text.contains("Passed"))
                .count(),
            1
        );
        s.act("group_chat_finish",json!({"summary":"Ready","decided":[{"point":"p","text":"Proceed","why":"Feed passed","cites":{"evidence":["feed"]}}],"open":[]})).await;
        s.closed(EndKind::Decided);
        s.send(completion()).await;
        assert!(s.group_chat().tasks.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn a_missed_check_in_and_a_lost_leader_preserve_the_missing_evidence() {
        let mut s = release().await;
        s.now = 7_000_001;
        s.restart().await;
        s.send(completion()).await;
        assert_eq!(s.group_chat().checks[0].outcome, Some(CheckOutcome::Overdue));
        s.now = s.grant().answer_by;
        s.restart().await;
        s.closed(EndKind::Incomplete);
        assert!(
            s.group_chat().result.unwrap().open[0]
                .missing
                .as_ref()
                .unwrap()
                .contains("feed")
        );
    }

    #[tokio::test(start_paused = true)]
    async fn stop_cancels_a_wait_and_late_evidence_cannot_restart_it() {
        let mut s = release().await;
        let stop = s.client("stop", json!({"operation":"stop"}));
        s.send(stop.clone()).await;
        s.send(stop).await;
        s.send(completion()).await;
        s.restart().await;
        s.closed(EndKind::Stopped);
        assert!(
            s.group_chat()
                .outbox
                .iter()
                .all(|d| d.status != DeliveryStatus::Pending
                    || matches!(d.effect, Effect::Note(_) | Effect::Card(_)))
        );
    }

    #[tokio::test(start_paused = true)]
    async fn an_unlisted_bot_keeps_the_whole_split_proposed_even_after_user_start() {
        let s = Script::new();
        s.open(json!([{"session":"builder"},{"bot":"ops"}])).await;
        s.act("group_chat_finish",json!({"summary":"Review","decided":[],"open":[],"go":true,"assignments":[
            {"member":{"session":"builder"},"task":"Build"},{"member":{"bot":"ops"},"task":"Deploy"}]})).await;
        let r = s.group_chat();
        assert_eq!(r.tasks.len(), 2);
        let start = s.client(
            "start-work",
            json!({"operation":"start","resultId":r.result.unwrap().id,"revision":r.revision}),
        );
        assert!(s.actor.submit(s.key.clone(), start, s.now).await.is_err());
        assert!(
            s.group_chat()
                .tasks
                .iter()
                .all(|t| t.status == TaskStatus::Proposed)
        );
        assert!(
            !s.group_chat()
                .outbox
                .iter()
                .any(|d| matches!(d.effect, Effect::Task(_)))
        );
    }

    #[tokio::test(start_paused = true)]
    async fn explicit_start_applies_to_one_saved_split_and_releases_each_dependency_once() {
        let mut s = Script::new();
        s.open(json!([{"session":"builder"},{"session":"review"}]))
            .await;
        s.act("group_chat_finish",json!({"summary":"Build then review","decided":[],"open":[],"go":true,"assignments":[
            {"member":{"session":"builder"},"task":"Build"},{"member":{"session":"review"},"task":"Review","dependsOn":[{"session":"builder"}]}]})).await;
        let r = s.group_chat();
        assert_eq!(r.tasks.len(), 2);
        assert!(r.tasks.iter().all(|t| t.status == TaskStatus::Proposed));
        let start = s.client(
            "start-work",
            json!({"operation":"start","resultId":r.result.unwrap().id,"revision":r.revision}),
        );
        s.send(start.clone()).await;
        s.restart().await;
        s.send(start).await;
        let deliveries = || {
            s.group_chat()
                .outbox
                .into_iter()
                .filter(|d| matches!(d.effect, Effect::Task(_)))
                .collect::<Vec<_>>()
        };
        assert_eq!(deliveries().len(), 1);
        let report = Command::Task(Task {
            status: TaskStatus::Completed,
            report: Some("Built".into()),
            ..r.tasks[0].clone()
        });
        s.send(report.clone()).await;
        s.send(report).await;
        assert_eq!(deliveries().len(), 2);
        assert_eq!(deliveries()[1].effect, Effect::Task(r.tasks[1].id.clone()));
        s.closed(EndKind::Decided);
    }
    #[tokio::test(start_paused = true)]
    async fn no_check_in_from_a_silent_member_or_leader_closes_without_any_client() {
        let s = Script::new();
        s.open(json!([{"session":"review"}])).await;
        s.plan(json!([{"id":"b","role":"Remote reviewer","essential":true}]))
            .await;
        s.ask("review", &need("b")).await;
        let mut snapshots = s.actor.watch(&s.key).unwrap();
        let closed = tokio::time::timeout(
            Duration::from_secs(1300),
            snapshots.wait_for(|r| r.state == GroupChatState::Closed),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(closed.result.as_ref().unwrap().end, EndKind::Incomplete);
        assert_eq!(
            closed.result.as_ref().unwrap().open[0].missing.as_deref(),
            Some("Remote reviewer")
        );
        assert!(
            closed
                .outbox
                .iter()
                .any(|d| matches!(&d.effect,Effect::Cancel(key) if key.computer=="B"))
        );
    }

    #[tokio::test(start_paused = true)]
    async fn adding_an_expert_reserves_one_role_across_restart_and_replies_once() {
        let mut s = Script::new();
        s.open(json!([])).await;
        s.plan(json!([{"id":"a","role":"Archive expert"}])).await;
        let added=s.act("group_chat_add",json!({"additions":[{"member":{"fresh":{"title":"expert","computer":"A","chat":true,"model":"small"}},"need":need("a")}],
            "floor":{"point":"p","question":"Which year?","needs":[need("a")]}})).await;
        let ToolOutcome::Added { admissions, .. } = added else {
            panic!("{added:?}")
        };
        assert!(s.group_chat().grant.is_none());
        s.restart().await;
        let mut admission = admissions[0].clone();
        admission.status = Admission::Joined;
        s.send(Command::Admitted(admission.clone())).await;
        let grant = s.grant();
        s.send(Command::Admitted(admission)).await;
        assert_eq!(grant, s.grant());
        assert_eq!(grant.key.member, MemberId::Session("expert".into()));
        assert_eq!(grant.question, "Which year?");
        s.act("group_chat_say", json!({"text":"2024."})).await;
        s.finish().await;
    }

    #[tokio::test(start_paused = true)]
    async fn the_authorized_builder_can_continue_but_circular_proposals_never_start() {
        let s = Script::new();
        s.open(json!([{"session":"builder"}])).await;
        s.act(
            "group_chat_finish",
            json!({"summary":"Continue","decided":[],"open":[],"go":true,
            "assignments":[{"member":{"session":"builder"},"task":"Finish the authorized fix."}]}),
        )
        .await;
        let r = s.group_chat();
        assert_eq!(r.tasks[0].status, TaskStatus::Pending);
        let task = &r.tasks[0];
        let sent = r
            .outbox
            .iter()
            .find(|d| d.effect == Effect::Task(task.id.clone()))
            .unwrap();
        assert_eq!(work::start_mode(sent), work::Start::Automatic);
        let s = Script::new();
        s.open(json!([{"session":"builder"},{"session":"review"}]))
            .await;
        let outcome=s.act("group_chat_finish",json!({"summary":"Build","decided":[],"open":[],"go":true,
            "assignments":[{"member":{"session":"builder"},"task":"Build","dependsOn":[{"session":"review"}]},
                           {"member":{"session":"review"},"task":"Review","dependsOn":[{"session":"builder"}]}]})).await;
        assert!(matches!(outcome, ToolOutcome::Refused { .. }));
        assert_eq!(s.grant().kind, GrantKind::Record);
        assert!(s.group_chat().tasks.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn an_unverified_check_cannot_put_the_group_chat_to_sleep() {
        let s = Script::new();
        s.open(json!([])).await;
        s.plan(sources()).await;
        s.act("group_chat_wait",json!({"need":need("a"),"operation":{"computer":"B","event":"invented"},"neededBy":7000000})).await;
        assert_eq!(s.grant().kind, GrantKind::Record);
        assert!(s.group_chat().checks.is_empty());
    }
    #[tokio::test(start_paused = true)]
    async fn a_bot_raises_its_hand_once_then_answers_from_memory() {
        let s = Script::new();
        s.open(json!([{"bot":"archive"}])).await;
        s.plan(json!([{"id":"a","role":"Past decisions","member":{"bot":"archive"}}]))
            .await;
        let original = s.grant();
        for reason in ["I remember", "I still remember"] {
            let request = ToolCall {
                operation: reason.into(),
                member: MemberId::Bot("archive".into()),
                computer: "A".into(),
                conversation: "ses_archive".into(),
                prompt: "independent".into(),
                grant: None,
                work_source: None,
                tool: GroupChatTool::GroupChatRequestFloor(RequestFloor {
                    group_chat: s.key.clone(),
                    point: "p".into(),
                    need: need("a"),
                    reason: reason.into(),
                }),
            };
            s.send(Command::Tool(request)).await;
        }
        assert_eq!(s.grant(), original);
        let leader_page = discussion::page(&s.group_chat(), &s.group_chat().leader_id(), 0);
        assert_eq!(leader_page.requests.len(), 1);
        assert_eq!(leader_page.messages.len(), 1);
        s.act("group_chat_floor",json!({"point":"p","member":{"bot":"archive"},"question":"What did we decide?","needs":[need("a")]})).await;
        s.act("group_chat_say", json!({"text":"The pilot covered titles only."}))
            .await;
        s.act("group_chat_finish",json!({"summary":"Keep titles","decided":[{"point":"p","text":"Keep titles","why":"Covered by the pilot","cites":{"messages":[3]}}],"open":[]})).await;
        s.closed(EndKind::Decided);
        assert_eq!(s.group_chat().result.unwrap().decided[0].cites.messages, vec![3]);
    }

    #[tokio::test(start_paused = true)]
    async fn stopping_a_draft_or_recording_suppresses_the_unsent_prompt() {
        let s = Script::new();
        s.send(s.client(
            "create",
            json!({"operation":"new","host":"A","leader":"lead"}),
        ))
        .await;
        s.send(s.client("stop", json!({"operation":"stop"}))).await;
        assert_eq!(s.group_chat().state, GroupChatState::Closed);
        assert!(
            s.group_chat().messages.is_empty() && s.group_chat().outbox.is_empty() && s.group_chat().result.is_none()
        );
        let s = Script::new();
        s.open(json!([])).await;
        s.act("group_chat_pass", json!({})).await;
        assert_eq!(s.grant().kind, GrantKind::Record);
        let late = s.call(
            "group_chat_finish",
            json!({"summary":"Ready","open":[],"decided":[]}),
        );
        s.send(s.client("stop", json!({"operation":"end"}))).await;
        assert!(s.actor.submit(s.key.clone(), late, s.now).await.is_err());
        s.closed(EndKind::Stopped);
        assert!(
            !s.group_chat()
                .outbox
                .iter()
                .any(|d| matches!(d.effect, Effect::Prompt(_))
                    && d.status == DeliveryStatus::Pending)
        );
    }
    #[tokio::test(start_paused = true)]
    async fn restart_reattaches_to_the_delivered_prompt_and_only_acknowledged_context_is_skipped() {
        let mut s = Script::new();
        s.open(json!([{"session":"builder"}])).await;
        s.plan(sources()).await;
        s.ask("builder", &need("a")).await;
        let grant = s.grant();
        let page = discussion::prompt_page(&s.group_chat(), &grant);
        assert_eq!(page.through, 1);
        s.send(Command::Delivered {
            key: grant.key.clone(),
            through: page.through,
        })
        .await;
        s.restart().await;
        let (_, resumed) = s.next().await;
        assert_eq!(resumed.status, DeliveryStatus::Accepted);
        assert_eq!(resumed.effect, Effect::Prompt(grant.clone()));
        s.act("group_chat_say", json!({"text":"Added tags."})).await;
        s.ask("builder", &need("b")).await;
        s.send(Command::Settled {
            key: grant.key,
            outcome: Settlement::Failed,
        })
        .await;
        let page = discussion::prompt_page(&s.group_chat(), &s.grant());
        assert_eq!(
            page.messages.iter().map(|m| m.sequence).collect::<Vec<_>>(),
            [2, 3]
        );
        s.act("group_chat_pass", json!({})).await;
        s.finish().await;
    }
}
