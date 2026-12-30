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
    /// Before work is handed out, check the exact saved assignment. For automatic session work verify the leader's
    /// existing task and session lineage independently of the group chat.
    fn allows(&self, _group_chat: &GroupChat, _task: &Task, _mode: work::Start) -> bool {
        false
    }
    /// Takes back a part that was handed out, so it can't start there any more. False: its start has
    /// left already.
    fn withdraw(&self, _group_chat: &GroupChatRef, _part: &str) -> bool {
        true
    }
    /// The chat now says what became of the parts taken back, or that nothing did.
    fn settled(&self, _group_chat: &GroupChatRef) {}
    /// Whether its start may have reached another computer, which hasn't answered.
    fn left(&self, _group_chat: &GroupChatRef, _part: &str) -> bool {
        false
    }
    /// Whether the computer that has this part stops it once it's called off, even after it began.
    fn calls_off(&self, _group_chat: &GroupChatRef, _part: &str) -> bool {
        false
    }
    /// What the person said or gave in the turn that opened or planned this chat, or what the parts
    /// of the result being written come from.
    fn wishes(&self, _group_chat: &GroupChatRef) -> Vec<Wish> {
        vec![]
    }
    /// What of that the person has taken back since: the item closed, the job changed.
    fn gone(&self, _group_chat: &GroupChatRef) -> Vec<Wish> {
        vec![]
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
            // (It's asked again each time, and opens once it can.)
            _ => return Err(store::unopened()),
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
            .filter(|saved| !saved.borrow().deleted)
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
        Command::Client { origin, command, files } => (
            format!("client/{origin}"),
            discussion::client_operation(command),
            // (Without files, the same bytes as before they could be sent.)
            if files.is_empty() { serde_json::to_vec(command)? } else { serde_json::to_vec(&(command, files))? },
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
        let current = self.current();
        match current.as_deref().filter(|saved| Some(saved.revision) == previous) {
            Some(saved) => self.store.save_since(&group_chat, saved)?,
            None => self.store.save(&group_chat, previous)?,
        }
        news::committed(current.as_deref(), &group_chat);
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
        // (Reading does nothing twice, and what was read isn't worth a copy of its own.)
        let reads = matches!(&c, Command::Tool(call) if matches!(call.tool, GroupChatTool::GroupChatRead(_)));
        let outcome = group_chat.apply(self.host.as_ref(), c)?;
        if let (Some((origin, operation, digest)), Outcome::Receipt(response)) =
            (identity.filter(|_| !reads), &outcome)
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
        // When to try again to tell the bot the person asked, to hand out work or to reach the leader.
        let mut again = None;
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
                    // Only its recipient's own no declines work. Anything else says nothing of
                    // it, so it stays handed out and is tried again.
                    let waits=match &delivery.effect{
                        Effect::Task(_)=>!matches!(error,GroupChatError::Refused(_)),
                        Effect::Note{..}|Effect::Card{..}|Effect::Cancel(_)=>matches!(error,GroupChatError::Unavailable(_)),
                        // (A conversation that isn't there has nothing to forget.)
                        Effect::Forget(_)=>!matches!(error,GroupChatError::Missing|GroupChatError::Refused(_)|GroupChatError::Conflict),
                        _=>false,
                    };
                    if waits{
                        if matches!(delivery.effect,Effect::Card{tell:true,..}|Effect::Task(_)|Effect::Forget(_)){
                            let at=Instant::now()+Duration::from_secs(60);
                            again=Some(at);
                            alarm=Some(alarm.map_or(at,|old:Instant|old.min(at)));
                        }
                        continue
                    }
                    delivery.status=DeliveryStatus::Failed;
                    delivery.reason=Some(error.to_string());
                    (Command::Delivery(delivery),elapsed(),None)
                }
            };
            clock = (Instant::now(), now);
            let resume = matches!(c, Command::Resume);
            again = again.filter(|at| *at > Instant::now());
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
            // (Read again first: which of them it says isn't known.)
            if !blocked {
                self.host.settled(&self.key);
            }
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
            if again.is_none() && current.as_ref().is_some_and(|group_chat| group_chat.work_waits() || group_chat.unanswered()) {
                again = Some(Instant::now() + Duration::from_secs(60));
            }
            alarm = due.map(|d| {
                clock
                    .0
                    .checked_add(Duration::from_millis(d.saturating_sub(now)))
                    .unwrap_or_else(|| Instant::now() + Duration::from_secs(86400))
            });
            alarm = alarm.into_iter().chain(again).min();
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
                if group_chat.deliveries().any(|d| d.id == *id && pending(d)) {
                    true
                } else {
                    handle.abort();
                    false
                }
            });
            for d in group_chat.deliveries().filter(|d| pending(d)) {
                if active.contains_key(&d.id) && !(resume && active[&d.id].is_aborted()) {
                    continue;
                }
                let (dispatch, snapshot, delivery) =
                    (self.dispatch.clone(), group_chat.clone(), d.clone());
                let (job, handle) = abortable(async move {
                    let error = dispatch.deliver(snapshot, delivery.clone()).await.err();
                    (delivery, error)
                });
                active.insert(d.id.clone(), handle);
                jobs.push(Box::pin(job));
            }
        }
    }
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
        /// `far`, on another computer, has joined.
        joined: AtomicBool,
        /// It isn't known where anyone is.
        unknown: AtomicBool,
    }
    impl Host for Directory {
        fn member(&self, _: &GroupChatRef, spec: &MemberSpec, op: &str) -> Reply<Member> {
            let (id, name) = match spec {
                MemberSpec::Bot(id) => (MemberId::Bot(id.clone()), id),
                MemberSpec::Session(id) => (MemberId::Session(id.clone()), id),
                // Every invitation reserves an identity of its own, as the real directory does.
                MemberSpec::Fresh(f) => (MemberId::Session(format!("{}_{op}", f.title)), &f.title),
            };
            let computer =
                if name == "review" || name == "builder" && self.moved.load(Ordering::SeqCst) {
                    "B"
                } else {
                    "A"
                };
            let pending = matches!(spec, MemberSpec::Fresh(_)) || name == "far" && !self.joined.load(Ordering::SeqCst);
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
                invited_at: None,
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
            !self.unknown.load(Ordering::SeqCst) && matches!(&task.assignment.member,MemberId::Session(id) if id=="builder" || mode==work::Start::User)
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
                work_source: None, whole: None,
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
                files: vec![],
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
                work_source: None, whole: None,
                tool: GroupChatTool::GroupChatOpen(Open {
                    name: "Review".into(),
                    purpose: "Ready?".into(),
                    item: Some(418),
                    asked: false,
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
        /// A result was written, and nothing more is due.
        fn closed(&self, end: EndKind) {
            let r = self.group_chat();
            assert_eq!(r.result().unwrap().end, end);
            assert_eq!(
                r.messages
                    .iter()
                    .filter(|m| m.kind == MessageKind::Result)
                    .count(),
                r.results.len()
            );
            self.rests(RestReason::Result);
        }
        fn rests(&self, reason: RestReason) {
            let r = self.group_chat();
            assert_eq!(r.state, GroupChatState::Resting);
            assert_eq!(r.rest.unwrap().reason, reason);
            assert!(r.grant.is_none() && !r.leader_due && r.asked.is_empty() && r.reserved.is_empty());
        }
        /// The call does nothing, and says why.
        async fn refused(&self, name: &str, args: Value) -> String {
            let before = self.group_chat();
            let mut call = self.call(name, args);
            if let Command::Tool(call) = &mut call {
                call.operation.push_str("_again");
            }
            let Err(error) = self.actor.submit(self.key.clone(), call, self.now).await else {
                panic!("{name} was accepted")
            };
            assert_eq!(self.group_chat(), before);
            error.to_string()
        }
        async fn say_as_user(&self, operation: &str, text: &str, mentions: Value) {
            self.send(self.client("send", json!({"operation":operation,"text":text,"mentions":mentions}))).await;
        }
        async fn settle(&self, end: impl Into<TurnEnd>) {
            self.send(Command::Settled { key: self.grant().key, end: end.into(), unposted: None }).await;
        }
        fn prompts(&self) -> usize {
            self.group_chat().outbox.iter().filter(|d| matches!(d.effect, Effect::Prompt(_))).count()
        }
        /// Who it waits for, as its page says it at `now`, with `away` out of reach.
        fn waiting(&self, away: &str, arrived: bool) -> Option<view::WaitingFor> {
            let place = |id: &str, _: Option<&String>| {
                let state = if id == away { "unavailable" } else { "fresh" };
                serde_json::from_value(json!({"key":id,"name":id,"freshness":state})).unwrap()
            };
            let facts = view::Facts { now: self.now, zone: jiff::tz::TimeZone::UTC, arrived };
            view::waiting_for(&self.group_chat(), place, &facts)
        }
        fn why(&self, away: &str, arrived: bool) -> String {
            self.waiting(away, arrived).unwrap().why_words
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
        let saved = s.group_chat().results;
        let note = s
            .group_chat()
            .outbox
            .into_iter()
            .find(|d| matches!(d.effect, Effect::Note { .. }))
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
        assert_eq!(s.group_chat().results, saved);
        assert!(matches!(s.next().await.1.effect, Effect::Card { .. }));
        assert_eq!(
            s.group_chat()
                .outbox
                .iter()
                .filter(|d| matches!(d.effect, Effect::Note { .. }))
                .count(),
            1
        );
        let text = result::note(&s.group_chat(), &saved[0].result.id).unwrap();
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
        assert_eq!(s.group_chat().result().unwrap().clone().open[0].positions.len(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn a_result_reads_as_the_leaders_message() {
        let said = |chat: &GroupChat| result::words(chat, chat.result().unwrap());
        let s = Script::new();
        s.open(json!([{"session":"builder"}])).await;
        s.act("group_chat_finish",json!({"summary":"**No database.** The faults have small fixes.","next":"I fix the first one today. ",
            "decided":[{"point":"p","text":"No database before the release.","why":"Nothing needs one.","cites":{}}],
            "open":[{"point":"q","question":"Should I time saving first? I'd say yes.","forYou":true,"cites":{}}]})).await;
        assert_eq!(said(&s.group_chat()), "**No database.** The faults have small fixes.\n\n**What happens now:** I fix the first one today.\n\n**Your call:** Should I time saving first? I'd say yes.");

        // A leader that left out what happens now still says who does what, and what's open.
        let s = Script::new();
        s.open(json!([{"session":"builder"}])).await;
        let builder = s.group_chat().members.iter().find(|m| matches!(&m.admission.member, Some(MemberId::Session(_)))).unwrap().name.clone();
        s.act("group_chat_finish",json!({"summary":"Titles first.","decided":[],
            "open":[{"point":"p","question":"Is it fast?","missing":"a measurement","cites":{}},{"point":"q","question":"Phones too?","cites":{}}],
            "assignments":[{"member":{"session":"builder"},"task":"Build it."}]})).await;
        assert_eq!(said(&s.group_chat()), format!("Titles first.\n\n**What happens now:** {builder}: Build it.\n\n**Still open:**\n\n- Is it fast? Missing: a measurement.\n- Phones too?"));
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
    async fn a_refused_choice_leaves_the_turn_and_a_silent_leader_leaves_one_reason() {
        let s = Script::new();
        s.open(json!([{"session":"review"}])).await;
        s.plan(json!([{"id":"b","role":"Reviewer","essential":true}]))
            .await;
        s.ask("review", &need("b")).await;
        s.act("group_chat_pass", json!({})).await;
        s.refused("group_chat_floor",json!({"point":"p","member":{"session":"review"},"question":"Anything else?","needs":[need("b")]})).await;
        let asked = s.prompts();
        // It gets one more turn by itself.
        s.settle(Settlement::NoReply).await;
        s.settle(Settlement::NoReply).await;
        s.rests(RestReason::NoAnswer);
        assert!(s.group_chat().results.is_empty());
        assert_eq!(s.prompts(), asked + 1);
        // The person takes it up again. The gap is in the result.
        s.say_as_user("on", "Write it up.", json!([])).await;
        s.act("group_chat_finish", json!({"summary":"No review","decided":[],"open":[]})).await;
        s.closed(EndKind::Open);
        assert_eq!(s.group_chat().result().unwrap().open[0].missing.as_deref(), Some("Reviewer"));
    }

    const CUT: TurnEnd = TurnEnd { outcome: Settlement::Cancelled, cut: true };

    #[tokio::test(start_paused = true)]
    async fn a_leader_whose_turns_keep_being_cut_off_isnt_asked_forever() {
        let mut s = Script::new();
        s.open(json!([{"session":"builder"}])).await;
        s.plan(sources()).await;
        s.say_as_user("more", "And tags?", json!([])).await;
        let mut turns = 0;
        while s.group_chat().grant.is_some() {
            turns += 1;
            assert!(turns < 20, "it goes on by itself");
            s.settle(CUT).await;
            s.restart().await;
            if turns == 1 {
                // What you wrote wasn't answered yet.
                assert!(s.grant().question.contains("And tags?"), "{}", s.grant().question);
            }
        }
        // (Your message began the count.)
        assert_eq!(turns, discussion::ALONE + 1);
        s.rests(RestReason::NoAnswer);
        // Your own word starts it anew.
        s.say_as_user("on", "Go on.", json!([])).await;
        s.finish().await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_leader_that_only_says_something_has_the_open_points_once_more() {
        let s = Script::new();
        s.open(json!([{"session":"builder"}])).await;
        s.plan(sources()).await;
        // (It came while the leader had a turn already, so there's one for it anyway.)
        s.say_as_user("how", "How’s it going?", json!([])).await;
        s.settle(Settlement::NoReply).await;
        assert!(s.grant().question.contains("How’s it going?") && !s.grant().question.contains("group_chat_pass"));
        s.act("group_chat_say", json!({"text":"Builder is next."})).await;
        s.settle(Settlement::NoReply).await;
        let again = s.grant().question;
        assert!(!again.contains("How’s it going?") && again.contains("group_chat_pass"), "{again}");
        // It waits for you: that's a decision, and nothing seems wrong.
        s.act("group_chat_pass", json!({})).await;
        s.rests(RestReason::Answered);
        // With nothing left to discuss, what it says is all there's to do.
        s.say_as_user("on", "Write it up.", json!([])).await;
        s.finish().await;
        s.say_as_user("thanks", "Thanks!", json!([])).await;
        s.act("group_chat_say", json!({"text":"Gladly."})).await;
        s.settle(Settlement::NoReply).await;
        s.rests(RestReason::Answered);
    }

    #[tokio::test(start_paused = true)]
    async fn a_silent_leader_isnt_asked_again_while_a_check_runs_or_someone_joins() {
        let s = release().await;
        s.say_as_user("progress", "How’s it going?", json!([])).await;
        let turns = s.prompts();
        s.settle(Settlement::NoReply).await;
        assert_eq!((s.prompts(), s.group_chat().state), (turns, GroupChatState::WaitingForEvidence));

        let s = Script::new();
        s.open(json!([])).await;
        s.plan(json!([{"id":"a","role":"Builder"},{"id":"b","role":"Reviewer"}])).await;
        s.act("group_chat_add", invites("late", "a")).await;
        let turns = s.prompts();
        s.settle(Settlement::NoReply).await;
        assert_eq!((s.prompts(), s.group_chat().state), (turns, GroupChatState::Discussing));
    }

    #[tokio::test(start_paused = true)]
    async fn an_answer_that_couldnt_be_posted_says_why_and_reaches_the_leader() {
        let lost = |text: Option<&str>, why: &str| Some(Unposted { why: why.into(), text: text.map(str::to_owned) });
        for (text, why) in [(Some("Ready, but for the icon."), unposted::WHOSE), (None, "Its permissions don’t allow it.")] {
            let mut s = Script::new();
            s.open(json!([{"session":"review"}])).await;
            s.plan(json!([{"id":"b","role":"Reviewer","essential":true}])).await;
            s.ask("review", &need("b")).await;
            s.send(Command::Settled { key: s.grant().key, end: Settlement::NoReply.into(), unposted: lost(text, why) }).await;
            let said = s.group_chat().messages.last().unwrap().text.clone();
            assert!(said.ends_with(&format!("’s answer couldn’t be posted: {why}")), "{said}");
            // The leader's next turn has the answer, also after a restart, and only that turn.
            s.restart().await;
            let leader = s.grant();
            assert_eq!(leader.key.member, MemberId::Bot("lead".into()));
            assert_eq!(leader.question.contains("Ready, but for the icon."), text.is_some(), "{}", leader.question);
            let again = json!({"point":"p","member":{"session":"review"},"question":"Once more?","needs":[need("b")]});
            if text.is_none() {
                // Refused for real: that member isn't asked the same again by itself.
                s.refused("group_chat_floor", again).await;
                continue;
            }
            s.act("group_chat_floor", again).await;
            assert_eq!(s.grant().key.member, MemberId::Session("review".into()));
            s.act("group_chat_say", json!({"text":"Ready."})).await;
            assert!(!s.grant().question.contains("Ready, but for the icon."));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn messages_sent_while_someone_answers_wait_their_turn_and_reach_everyone_mentioned() {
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
        assert_eq!(s.group_chat().messages.len(), 1);
        assert_eq!((s.grant().kind, s.grant().key.member), (GrantKind::Mention, MemberId::Session("builder".into())));
        s.act("group_chat_pass", json!({})).await;
        assert_eq!(s.grant().kind, GrantKind::Plan);
        s.plan(sources()).await;
        s.ask("builder", &need("a")).await;
        let speaking = s.grant();
        s.say_as_user("one", "Wait.", json!([{"session":"review"},{"session":"review"},{"session":"builder"}])).await;
        s.say_as_user("two", "And the date?", json!([{"session":"builder"}])).await;
        assert_eq!(s.grant(), speaking);
        s.act("group_chat_say", json!({"text":"Titles."})).await;
        for (member, question) in [("review", "Wait."), ("builder", "Wait."), ("builder", "And the date?")] {
            let grant = s.grant();
            assert_eq!(grant.key.member, MemberId::Session(member.into()));
            assert_eq!(grant.question, question);
            let old = s.call("group_chat_say", json!({"text":"Late."}));
            s.act("group_chat_pass", json!({})).await;
            // The same turn again finds out whose turn it is and what to do.
            let Command::Tool(mut old) = old else { panic!() };
            old.operation = "late".into();
            let why = s.actor.submit(s.key.clone(), Command::Tool(old), s.now).await.unwrap_err().to_string();
            assert!(why.contains("group_chat_read") && why.contains("group_chat_test"), "{why}");
        }
        assert_eq!(s.grant().key.member, s.group_chat().leader_id());
        // Something new while the leader decides is read before the result.
        s.say_as_user("three", "Only drafts, please.", json!([])).await;
        let why = s.refused("group_chat_finish", json!({"summary":"Hold.","decided":[],"open":[]})).await;
        assert!(why.contains("group_chat_read"), "{why}");
        let mut read = s.call("group_chat_read", json!({"groupChat":s.key,"after":0}));
        if let Command::Tool(call) = &mut read {
            call.operation = "read".into();
        }
        s.send(read).await;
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
        let result = s.group_chat().result().unwrap().clone();
        assert_eq!(result.decided[0].cites.evidence, ["feed"]);
        assert!(result.open.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn a_failed_check_in_write_recovers_without_another_command() {
        let s = release().await;
        let mut updates = s.actor.watch(&s.key).unwrap();
        let database = rusqlite::Connection::open(s.home.path().join("group_chats/group_chats-1.sqlite")).unwrap();
        database.execute_batch("ALTER TABLE rows RENAME TO away").unwrap();
        tokio::time::advance(Duration::from_secs(7001)).await;
        tokio::task::yield_now().await;
        tokio::task::yield_now().await;
        assert_eq!(updates.borrow().state, GroupChatState::WaitingForEvidence);
        database.execute_batch("ALTER TABLE away RENAME TO rows").unwrap();
        tokio::time::timeout(
            Duration::from_secs(30),
            updates.wait_for(|r| r.checks[0].outcome == Some(CheckOutcome::Overdue)),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(s.grant().key.member, s.group_chat().leader_id());
    }

    #[tokio::test(start_paused = true)]
    async fn a_check_in_conflict_reloads_the_published_revision_after_backoff() {
        let s = release().await;
        let mut updates = s.actor.watch(&s.key).unwrap();
        let mut newer = s.group_chat();
        let previous = newer.revision;
        newer.name = "Renamed".into();
        newer.revision += 1;
        store::Store::new(s.home.path())
            .save(&newer, Some(previous))
            .unwrap();
        assert!(matches!(
            s.actor
                .submit(s.key.clone(), Command::Resume, 7_000_000)
                .await,
            Err(GroupChatError::Conflict)
        ));
        tokio::time::advance(Duration::from_millis(500)).await;
        assert!(!updates.has_changed().unwrap());
        let woken = tokio::time::timeout(
            Duration::from_secs(5),
            updates.wait_for(|r| r.grant.is_some()),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(woken.name, "Renamed");
        assert_eq!(woken.revision, previous + 2);
    }

    #[tokio::test(start_paused = true)]
    async fn a_running_check_holds_the_result_and_survives_a_progress_question() {
        let mut s = release().await;
        s.say_as_user("progress", "How’s it going?", json!([])).await;
        s.refused("group_chat_finish", json!({"summary":"Hold","decided":[],"open":[]})).await;
        s.act("group_chat_say", json!({"text":"Still running."})).await;
        s.settle(Settlement::NoReply).await;
        assert_eq!(s.group_chat().state, GroupChatState::WaitingForEvidence);
        assert_eq!(s.group_chat().checks[0].wait.needed_by, 7_000_000);
        s.restart().await;
        let asked = s.prompts();
        s.send(completion()).await;
        assert_eq!(s.prompts(), asked + 1);
        s.finish().await;
        let rested = s.group_chat();
        s.send(completion()).await;
        assert_eq!(s.group_chat(), rested);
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
        assert!(s.group_chat().tasks().next().is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn a_missed_check_in_wakes_the_leader_and_stays_in_the_result() {
        let mut s = release().await;
        s.now = 7_000_001;
        s.restart().await;
        s.send(completion()).await;
        assert_eq!(s.group_chat().checks[0].outcome, Some(CheckOutcome::Overdue));
        s.act("group_chat_finish", json!({"summary":"Hold","decided":[],"open":[]})).await;
        s.closed(EndKind::Open);
        assert!(s.group_chat().result().unwrap().open[0].missing.as_ref().unwrap().contains("feed"));
    }

    #[tokio::test(start_paused = true)]
    async fn stop_cancels_a_wait_and_late_evidence_cannot_restart_it() {
        let mut s = release().await;
        let stop = s.client("stop", json!({"operation":"stop"}));
        s.send(stop.clone()).await;
        s.send(stop).await;
        s.send(completion()).await;
        s.restart().await;
        s.rests(RestReason::Stopped);
        let chat = s.group_chat();
        assert!(chat.results.is_empty());
        assert_eq!(chat.messages.iter().filter(|m| m.text.starts_with("You stopped")).count(), 1);
        assert!(chat.outbox.iter().all(|d| d.status != DeliveryStatus::Pending));
    }

    #[tokio::test(start_paused = true)]
    async fn a_bot_that_cant_take_its_part_keeps_the_whole_split_proposed_even_after_user_start() {
        let s = Script::new();
        s.open(json!([{"session":"builder"},{"bot":"ops"}])).await;
        s.act("group_chat_finish",json!({"summary":"Review","decided":[],"open":[],"go":true,"assignments":[
            {"member":{"session":"builder"},"task":"Build"},{"member":{"bot":"ops"},"task":"Deploy"}]})).await;
        let r = s.group_chat();
        assert_eq!(r.tasks().count(), 2);
        let start = s.client(
            "answer",
            json!({"operation":"start","ask":format!("split:{}", r.result().unwrap().id),"yes":true}),
        );
        assert!(s.actor.submit(s.key.clone(), start, s.now).await.is_err());
        assert!(
            s.group_chat()
                .tasks()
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
        assert_eq!(r.tasks().count(), 2);
        assert!(r.tasks().all(|t| t.status == TaskStatus::Proposed));
        let start = s.client(
            "answer",
            json!({"operation":"start","ask":format!("split:{}", r.result().unwrap().id),"yes":true}),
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
            ..r.results[0].tasks[0].clone()
        });
        s.send(report.clone()).await;
        s.send(report).await;
        assert_eq!(deliveries().len(), 2);
        assert_eq!(deliveries()[1].effect, Effect::Task(r.results[0].tasks[1].id.clone()));
        s.closed(EndKind::Decided);
    }
    /// What the group chat asks the person now, by title.
    fn asked(s: &Script) -> Vec<String> {
        asks::cards(&s.group_chat()).iter().map(|a| a["shown"]["title"].as_str().unwrap().to_owned()).collect()
    }

    fn split(before_work: bool) -> Value {
        json!({"summary":"Two ways","decided":[],"open":[{"point":"first","question":"Which clip first?","forYou":true,"beforeWork":before_work,
            "suggestions":[{"text":"Overnight","by":{"bot":"lead"}},{"text":"The switch","by":{"session":"builder"}}],"cites":{}},
            {"point":"date","question":"Can it be filmed?","missing":"builder checks it.","cites":{}}],
            "assignments":[{"member":{"session":"builder"},"task":"Record it"}]})
    }

    #[tokio::test(start_paused = true)]
    async fn a_question_for_the_person_is_asked_once_and_the_work_after_its_answer() {
        let mut s = Script::new();
        s.open(json!([{"session":"builder"}])).await;
        s.act("group_chat_finish", split(true)).await;
        s.closed(EndKind::Open);
        let card = asks::cards(&s.group_chat()).remove(0);
        assert_eq!(card["questions"][0]["options"], json!([
            {"value":"Overnight","label":"Overnight","description":"lead suggests it"},
            {"value":"The switch","label":"The switch","description":"builder suggests it"}]));
        assert_eq!(asked(&s), ["Which clip first?"]);
        let waits = s.prompts();
        s.now += 5_000_000;
        s.restart().await;
        assert_eq!((asked(&s).len(), s.prompts()), (1, waits));
        let answer = |op: &str, yes: bool, text: &str| s.client("answer", json!({"operation":op,"ask":card["id"],"yes":yes,"text":text}));
        assert!(s.actor.submit(s.key.clone(), answer("empty", true, " "), s.now).await.is_err());
        s.send(answer("mine", true, "The switch")).await;
        // The leader hears it with its question, and can still change who does what.
        let said = s.group_chat().messages.last().unwrap().clone();
        assert_eq!((said.kind, said.text.as_str(), said.answers.as_deref()), (MessageKind::User, "The switch", Some("Which clip first?")));
        assert!(s.grant().question.contains("“Which clip first?”: The switch"));
        assert!(asked(&s).is_empty());
        assert!(s.actor.submit(s.key.clone(), answer("other computer", true, "Overnight"), s.now).await.is_err());
        s.act("group_chat_say", json!({"text":"Then the switch."})).await;
        s.settle(Settlement::NoReply).await;
        assert_eq!(asked(&s), ["Hand out the work?"]);
        // It stays while you talk of something else, also once that's discussed.
        s.say_as_user("else", "Is it raining?", json!([])).await;
        assert_eq!(asked(&s), ["Hand out the work?"]);
        let said = s.group_chat().messages.last().unwrap().sequence;
        s.act("group_chat_plan", json!({"scopeMessage":said,"points":[{"id":"rain","question":"Is it raining?","sources":[]}]})).await;
        assert_eq!(asked(&s), ["Hand out the work?"]);
        s.act("group_chat_finish", json!({"summary":"It isn’t.","decided":[],"open":[]})).await;
        let id = asks::cards(&s.group_chat())[0]["id"].clone();
        s.send(s.client("answer", json!({"operation":"go","ask":id,"yes":true}))).await;
        assert!(asked(&s).is_empty());
        assert_eq!(s.group_chat().tasks().next().unwrap().status, TaskStatus::Pending);
        assert_eq!(s.group_chat().messages.last().unwrap().text, "You handed out the work.");
        s.rests(RestReason::Result);
    }

    #[tokio::test(start_paused = true)]
    async fn skipping_and_not_now_wake_nobody_and_a_later_result_settles_what_is_left() {
        let s = Script::new();
        s.open(json!([{"session":"builder"}])).await;
        s.act("group_chat_finish", split(true)).await;
        let prompts = s.prompts();
        for (op, title) in [("skip", "Which clip first?"), ("later", "Hand out the work?")] {
            assert_eq!(asked(&s), [title]);
            let id = asks::cards(&s.group_chat())[0]["id"].clone();
            s.send(s.client("answer", json!({"operation":op,"ask":id,"yes":false}))).await;
        }
        assert!(asked(&s).is_empty());
        assert_eq!(s.prompts(), prompts);
        assert_eq!(s.group_chat().tasks().next().unwrap().status, TaskStatus::Proposed);
        s.rests(RestReason::Result);

        let s = Script::new();
        s.open(json!([{"session":"builder"}])).await;
        s.act("group_chat_finish", split(false)).await;
        assert_eq!(asked(&s), ["Which clip first?", "Hand out the work?"]);
        s.say_as_user("write", "Take the switch first.", json!([])).await;
        assert_eq!(asked(&s).len(), 2);
        s.act("group_chat_finish", json!({"summary":"The switch","decided":[{"point":"first","text":"The switch","why":"You said so.","cites":{}}],"open":[]})).await;
        assert_eq!(asked(&s), ["Hand out the work?"]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_silent_member_is_waited_for_however_long_it_takes() {
        let mut s = Script::new();
        s.open(json!([{"session":"review"}])).await;
        s.plan(json!([{"id":"b","role":"Remote reviewer","essential":true}]))
            .await;
        s.ask("review", &need("b")).await;
        let asked = s.group_chat();
        tokio::time::advance(Duration::from_secs(9000)).await;
        s.now += 9_000_000;
        s.restart().await;
        assert_eq!(s.group_chat(), asked);
        assert_eq!(s.grant().since, 1000);
        s.act("group_chat_say", json!({"text":"It holds."})).await;
        s.finish().await;
    }

    // Mentioned at once: a member that's there, one still on its way into the chat, and the leader.
    #[tokio::test(start_paused = true)]
    async fn whoever_the_first_message_mentions_answers_before_the_leader_plans() {
        let begin = async || {
            let s = Script::new();
            s.send(s.client("create", json!({"operation":"new","host":"A","leader":"lead","members":[{"session":"far"},{"session":"review"}]}))).await;
            s.say_as_user("first", "Which index?", json!([{"session":"far"},{"bot":"lead"},{"session":"review"}])).await;
            let grant = s.grant();
            assert_eq!((grant.kind, grant.key.member, grant.question.as_str()), (GrantKind::Mention, MemberId::Session("review".into()), "Which index?"));
            s.act("group_chat_say", json!({"text":"Titles."})).await;
            // The leader waits for the other one, and so do you.
            let chat = s.group_chat();
            assert!(chat.grant.is_none() && chat.rest.is_none(), "{chat:?}");
            let waiting = s.waiting("", false).unwrap();
            assert!(waiting.go_on && waiting.kind == kuvo_protocol::routes::types::GetKuvoGroupChatsIdStatus200WaitingKind::Joining);
            (s, chat.members.iter().find(|m| m.name == "far").unwrap().admission.clone(), waiting.id)
        };
        let plans = |s: &Script, last: &str| {
            let (chat, grant) = (s.group_chat(), s.grant());
            assert_eq!((grant.kind, grant.key.member), (GrantKind::Plan, MemberId::Bot("lead".into())));
            assert_eq!(grant.question, "Which index?");
            assert_eq!(chat.messages.last().unwrap().text, last);
            assert!(chat.asked.is_empty());
        };
        let (mut s, invited, _) = begin().await;
        s.restart().await;
        s.directory.joined.store(true, Ordering::SeqCst);
        s.send(Command::Admitted(AdmissionReceipt { status: Admission::Joined, ..invited })).await;
        assert_eq!((s.grant().kind, s.grant().key.member), (GrantKind::Mention, MemberId::Session("far".into())));
        s.act("group_chat_say", json!({"text":"Tags too."})).await;
        plans(&s, "Tags too.");
        let (s, invited, _) = begin().await;
        s.send(Command::Admitted(AdmissionReceipt { status: Admission::Failed, reason: Some("It’s gone.".into()), ..invited })).await;
        plans(&s, "far couldn’t join. It’s gone.");
        let (s, _, waiting) = begin().await;
        s.send(s.client("go-on", json!({"operation":"on","waiting":waiting}))).await;
        plans(&s, "You went on without far.");
        let (s, ..) = begin().await;
        s.send(s.client("stop", json!({"operation":"stop"}))).await;
        s.rests(RestReason::Stopped);
        assert_eq!(s.group_chat().messages.last().unwrap().text, "You stopped the chat before far answered.");
    }

    #[tokio::test(start_paused = true)]
    async fn waiting_names_who_and_why_and_you_can_go_on_without_them() {
        let mut s = Script::new();
        let noon = 1_798_027_080_000; // 11:58 UTC
        s.now = noon;
        s.open(json!([{"session":"builder"},{"session":"review"}])).await;
        s.plan(json!([{"id":"b","role":"Reviewer","essential":true}])).await;
        s.ask("review", &need("b")).await;
        let asked = s.grant();
        s.now += 3 * 3_600_000;
        let waiting = s.waiting("", false).unwrap();
        assert_eq!((waiting.id.as_str(), waiting.leads, waiting.go_on), (asked.key.grant.as_str(), false, true));
        assert_eq!(waiting.since_words, "11:58");
        assert!(waiting.leaders.is_empty());
        assert_eq!(s.why("", false), "on its way to B");
        assert_eq!(s.why("", true), "it answers after its current task");
        assert_eq!(s.why("B", true), "B is offline");
        s.send(Command::Delivered { key: asked.key.clone(), through: 0 }).await;
        assert_eq!(s.why("", true), "no reply yet");
        // At a limit it goes on after by itself: a wait, and an older word about it is void.
        let limited = |n, until: Option<u64>| Command::Limited {
            key: asked.key.clone(), n, limit: until.map(|until| Limit { until: Some(until) }),
        };
        s.send(limited(1, Some(s.now + 3_600_000))).await;
        assert_eq!(s.why("", true), "at its limit until 15:58");
        s.send(limited(3, None)).await;
        s.send(limited(2, Some(s.now + 7_200_000))).await;
        assert_eq!(s.why("", true), "no reply yet");
        s.restart().await;
        assert_eq!(s.grant(), asked);

        let on = s.client("go-on", json!({"operation":"on","waiting":asked.key.grant}));
        let late = s.call("group_chat_say", json!({"text":"Here now."}));
        s.send(on).await;
        let went = s.group_chat();
        assert_eq!(went.messages.last().unwrap().text, "You went on without review.");
        let leader = went.grant.clone().unwrap();
        assert_eq!(leader.key.member, went.leader_id());
        assert_eq!(went.agenda[0].needs[0].settled, None, "the question stays open");
        // Pressed again, on another computer: it's settled, so nothing more happens.
        s.send(s.client("go-on", json!({"operation":"again","waiting":asked.key.grant}))).await;
        assert_eq!(s.grant(), leader);
        assert_eq!(s.group_chat().messages, went.messages);
        assert!(s.actor.submit(s.key.clone(), late, s.now).await.is_err());
        assert_eq!(s.group_chat().messages, went.messages);
    }

    #[tokio::test(start_paused = true)]
    async fn another_bot_leads_only_once_you_choose_it_and_the_old_leader_loses_its_turn() {
        let mut s = Script::new();
        s.open(json!([{"bot":"extra"},{"session":"builder"}])).await;
        let old = s.grant();
        let waiting = s.waiting("", true).unwrap();
        assert!(waiting.leads && !waiting.go_on);
        assert_eq!(json!(waiting.leaders), json!([{"bot":"extra"}]));
        s.now += 3 * 24 * 3_600_000;
        s.restart().await;
        assert_eq!(s.grant(), old, "no time that passes chooses for you");

        let late = s.call("group_chat_plan", json!({"points":[{"id":"p","question":"Ready?","sources":sources()}]}));
        s.send(s.client("lead", json!({"operation":"lead","leader":"extra","waiting":old.key.grant}))).await;
        assert!(s.actor.submit(s.key.clone(), late, s.now).await.is_err());
        s.restart().await;
        let led = s.group_chat();
        assert_eq!(led.leader, "extra");
        assert_eq!(led.messages.last().unwrap().text, "You made extra the leader.");
        assert_eq!((s.grant().kind, s.grant().key.member), (GrantKind::Plan, MemberId::Bot("extra".into())));
        // Its own computer was away and still said it: whoever leads now stays.
        s.send(Command::Settled { key: old.key.clone(), end: Settlement::Failed.into(), unposted: None }).await;
        s.send(s.client("lead", json!({"operation":"twice","leader":"lead","waiting":old.key.grant}))).await;
        assert_eq!(s.group_chat().leader, "extra");

        // A leader that ended without a word leaves a rest another one can take up.
        s.settle(Settlement::NoReply).await;
        s.settle(Settlement::NoReply).await;
        s.rests(RestReason::NoAnswer);
        s.send(s.client("lead", json!({"operation":"back","leader":"lead"}))).await;
        assert_eq!(s.grant().key.member, MemberId::Bot("lead".into()));
        s.plan(sources()).await;
        s.finish().await;
        let asked = s.prompts();
        s.send(s.client("lead", json!({"operation":"after","leader":"extra"}))).await;
        assert_eq!(s.prompts(), asked, "after a result, a new leader waits for a message");
        assert_eq!(s.group_chat().state, GroupChatState::Resting);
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
        assert_eq!(Some(&grant.key.member), admissions[0].member.as_ref());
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
        assert_eq!(r.results[0].tasks[0].status, TaskStatus::Pending);
        let task = &r.results[0].tasks[0];
        let sent = r
            .outbox
            .iter()
            .find(|d| d.effect == Effect::Task(task.id.clone()))
            .unwrap();
        assert_eq!(work::start_mode(sent), work::Start::Automatic);
        let s = Script::new();
        s.open(json!([{"session":"builder"},{"session":"review"}]))
            .await;
        let outcome=s.refused("group_chat_finish",json!({"summary":"Build","decided":[],"open":[],"go":true,
            "assignments":[{"member":{"session":"builder"},"task":"Build","dependsOn":[{"session":"review"}]},
                           {"member":{"session":"review"},"task":"Review","dependsOn":[{"session":"builder"}]}]})).await;
        assert!(outcome.contains("depend on each other"), "{outcome}");
        assert!(s.group_chat().tasks().next().is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn a_wrong_wait_can_be_corrected_in_the_same_turn() {
        let s = Script::new();
        s.open(json!([])).await;
        s.plan(sources()).await;
        let wait = |event: &str| json!({"need":need("a"),"operation":{"computer":"B","event":event},"neededBy":7000000});
        let turn = s.grant();
        s.refused("group_chat_wait", wait("invented")).await;
        assert_eq!(s.grant(), turn);
        s.act("group_chat_wait", wait("feed")).await;
        assert_eq!(s.group_chat().state, GroupChatState::WaitingForEvidence);
        assert_eq!(s.group_chat().checks.len(), 1);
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
                work_source: None, whole: None,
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
        assert_eq!(s.group_chat().result().unwrap().clone().decided[0].cites.messages, vec![3]);
    }

    #[tokio::test(start_paused = true)]
    async fn stopping_keeps_the_chat_and_only_a_message_takes_it_up_again() {
        let s = Script::new();
        s.send(s.client(
            "create",
            json!({"operation":"new","host":"A","leader":"lead"}),
        ))
        .await;
        s.send(s.client("stop", json!({"operation":"stop"}))).await;
        s.rests(RestReason::Stopped);
        assert!(s.group_chat().messages.is_empty() && s.group_chat().outbox.is_empty());
        s.say_as_user("first", "Decide.", json!([])).await;
        assert_eq!(s.grant().kind, GrantKind::Plan);
        let s = Script::new();
        s.open(json!([{"session":"review"}])).await;
        s.plan(sources()).await;
        s.ask("review", &need("b")).await;
        let late = s.call("group_chat_say", json!({"text":"Ready"}));
        s.send(s.client("stop", json!({"operation":"end"}))).await;
        assert!(s.actor.submit(s.key.clone(), late, s.now).await.is_err());
        s.rests(RestReason::Stopped);
        assert_eq!(s.group_chat().messages.last().unwrap().text, "You stopped the chat before review answered.");
        assert!(
            !s.group_chat()
                .outbox
                .iter()
                .any(|d| matches!(d.effect, Effect::Prompt(_))
                    && d.status == DeliveryStatus::Pending)
        );
        // Its questions are still there.
        s.say_as_user("on", "Go on.", json!([])).await;
        assert!(s.grant().needs.contains(&need("b")));
        s.ask("review", &need("b")).await;
        s.act("group_chat_say", json!({"text":"Ready"})).await;
        s.finish().await;
    }

    #[tokio::test(start_paused = true)]
    async fn an_expert_that_matters_cannot_be_skipped() {
        let s = Script::new();
        s.open(json!([{"session":"builder"},{"session":"review"},{"bot":"extra"}])).await;
        s.plan(json!([{"id":"a","role":"Builder"},{"id":"b","role":"Reviewer","essential":true}])).await;
        let turn = s.grant();
        for (tool, args) in [
            ("group_chat_finish", json!({"summary":"Hold.","decided":[],"open":[]})),
            ("group_chat_floor", json!({"point":"p","stage":"propose"})),
            ("group_chat_floor", json!({"point":"p","needs":[],"decision":{"point":"p","text":"Go","why":"Fine","cites":{}}})),
        ] {
            let why = s.refused(tool, args).await;
            assert!(why.contains("Reviewer hasn’t been asked"), "{why}");
        }
        assert_eq!(s.grant(), turn);
        s.ask("review", &need("b")).await;
        s.act("group_chat_say", json!({"text":"It holds."})).await;
        // One answer is enough. No second vote is needed before the result.
        s.finish().await;
        assert_eq!(s.prompts(), 4);
    }

    #[tokio::test(start_paused = true)]
    async fn a_result_waits_for_the_answer_to_an_objection_and_its_one_reply() {
        let s = Script::new();
        s.open(json!([{"session":"builder"},{"session":"review"}])).await;
        s.plan(sources()).await;
        s.ask("review", &need("b")).await;
        s.act("group_chat_say", json!({"text":"No.","objections":["It loses edits."]})).await;
        let decide = json!({"summary":"Ship","decided":[{"point":"p","text":"Ship","why":"Ready","recommendation":true,"cites":{}}],"open":[]});
        s.refused("group_chat_finish", decide.clone()).await;
        let answer = s.grant().needs.into_iter().find(|n| n.objection.is_some()).unwrap();
        s.ask("builder", &answer).await;
        s.act("group_chat_say", json!({"text":"Fixed."})).await;
        let why = s.refused("group_chat_finish", decide.clone()).await;
        assert!(why.contains("review"), "{why}");
        s.ask("review", &Need { rebuttal: true, ..answer }).await;
        s.act("group_chat_pass", json!({})).await;
        s.act("group_chat_finish", decide).await;
        s.closed(EndKind::Decided);
        // A recommendation starts nothing.
        assert!(s.group_chat().tasks().next().is_none());
    }

    fn own(s: &Script, member: MemberId, prompt: &str, name: &str, mut args: Value) -> Command {
        args["groupChat"] = json!(s.key);
        let id = match &member {
            MemberId::Bot(id) | MemberId::Session(id) => id,
        };
        Command::Tool(ToolCall {
            operation: format!("{prompt}_{name}"),
            conversation: format!("ses_{id}"),
            computer: if id == "review" { "B" } else { "A" }.into(),
            member,
            prompt: prompt.into(),
            grant: None,
            work_source: None, whole: None,
            tool: serde_json::from_value(json!({"name":name,"arguments":args})).unwrap(),
        })
    }

    #[tokio::test(start_paused = true)]
    async fn a_leader_plans_in_the_turn_that_opens_the_chat_or_is_asked_once_after_it() {
        for here in [true, false] {
            let mut s = Script::new();
            s.open(json!([{"session":"review"}])).await;
            let opening = s.grant();
            assert_eq!((opening.kind, opening.key.prompt.as_str()), (GrantKind::Plan, "home"));
            s.restart().await;
            assert_eq!(s.grant(), opening);
            let end = Command::Settled { key: opening.key, end: Settlement::NoReply.into(), unposted: None };
            let lead = MemberId::Bot("lead".into());
            let plan = json!({"points":[{"id":"p","question":"Ready?","sources":sources()}]});
            if here {
                s.send(own(&s, lead, "home", "group_chat_plan", plan)).await;
                let asked = s.group_chat();
                s.send(end.clone()).await;
                assert_eq!(s.group_chat().grant, asked.grant);
            } else {
                s.send(end.clone()).await;
                assert_eq!(s.grant().kind, GrantKind::Plan);
                assert_ne!(s.grant().key.prompt, "home");
                s.plan(sources()).await;
            }
            s.send(end).await;
            assert_eq!(s.grant().kind, GrantKind::Choose);
            let plans = s.group_chat().outbox.iter()
                .filter(|d| matches!(&d.effect, Effect::Prompt(g) if g.kind == GrantKind::Plan && !g.key.opens()))
                .count();
            assert_eq!(plans, usize::from(!here));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn stopping_the_turn_that_opened_the_chat_stops_the_chat_too() {
        let s = Script::new();
        s.open(json!([{"session":"review"}])).await;
        s.settle(Settlement::Cancelled).await;
        s.rests(RestReason::NoAnswer);
        assert!(s.group_chat().rest.unwrap().stopped);
        s.say_as_user("on", "Go on.", json!([])).await;
        s.plan(sources()).await;
        s.finish().await;
    }

    /// The leader names the point again from its own conversation.
    async fn names_again(s: &Script, turn: &str, sources: Value) {
        let points = if sources.is_null() { json!([]) } else { json!([{"id":"p","question":"Ready, then?","sources":sources}]) };
        s.send(own(s, MemberId::Bot("lead".into()), turn, "group_chat_plan", json!({"points":points}))).await;
        assert_eq!(s.grant().key.member, MemberId::Bot("lead".into()));
    }
    /// What can be asked now, as source and stage.
    fn open_now(s: &Script) -> Vec<(String, Stage)> {
        rules::eligible(&s.group_chat()).into_iter().map(|need| (need.source, need.stage)).collect()
    }

    #[tokio::test(start_paused = true)]
    async fn a_point_named_again_keeps_each_answer_with_whoever_gave_it() {
        let named = |a: &str, b: &str| json!([{"id":a,"role":"Builder","member":{"session":"builder"}},{"id":b,"role":"Reviewer","member":{"session":"review"}}]);
        let first = [("a", Stage::Propose), ("b", Stage::Gather), ("b", Stage::Propose)].map(|(id, stage)| (id.to_owned(), stage));
        // The leader left it open who answers, or not. Then the names stay, are swapped or are others.
        for bound in [true, false] {
            for (builder, review) in [("a", "b"), ("b", "a"), ("x", "y")] {
                let s = Script::new();
                s.open(json!([{"session":"builder"},{"session":"review"}])).await;
                s.plan(if bound { named("a", "b") } else { sources() }).await;
                s.ask("builder", &need("a")).await;
                s.act("group_chat_say", json!({"text":"Done."})).await;
                names_again(&s, "home2", named(builder, review)).await;
                let open = open_now(&s);
                assert_eq!(open.len(), 3, "{bound} {builder}: {open:?}");
                assert!(!open.contains(&("a".into(), Stage::Gather)));
                if bound {
                    assert!(first.iter().all(|need| open.contains(need)), "{builder}: {open:?}");
                }
                let review = &s.group_chat().agenda[0].plan.sources.iter().find(|source| source.role == "Reviewer").unwrap().id.clone();
                s.ask("review", &need(review)).await;
                s.act("group_chat_say", json!({"text":"It holds."})).await;
                s.finish().await;
            }
        }
        // Only someone else under the name of one who answered: both count.
        let s = Script::new();
        s.open(json!([{"session":"builder"},{"session":"review"}])).await;
        s.plan(json!([{"id":"a","role":"Builder","essential":true}])).await;
        s.ask("builder", &need("a")).await;
        s.act("group_chat_say", json!({"text":"Done."})).await;
        names_again(&s, "home2", json!([{"id":"a","role":"Reviewer","member":{"session":"review"},"essential":true}])).await;
        let why = s.refused("group_chat_finish", json!({"summary":"Hold.","decided":[],"open":[]})).await;
        assert!(why.contains("Reviewer hasn’t been asked"), "{why}");
        s.ask("review", &need("a_new")).await;
        s.act("group_chat_say", json!({"text":"It holds."})).await;
        s.finish().await;
    }

    #[tokio::test(start_paused = true)]
    async fn someone_new_in_a_point_named_again_is_asked_however_far_it_was() {
        let s = Script::new();
        s.open(json!([{"session":"builder"},{"session":"review"}])).await;
        s.plan(json!([{"id":"a","role":"Builder","member":{"session":"builder"}}])).await;
        s.ask("builder", &need("a")).await;
        s.act("group_chat_say", json!({"text":"Done."})).await;
        s.act("group_chat_floor", json!({"point":"p","needs":[],"decision":{"point":"p","text":"Go","why":"Fine","cites":{}}})).await;
        names_again(&s, "home2", json!([{"id":"a","role":"Builder"},{"id":"c","role":"Reviewer","member":{"session":"review"},"essential":true}])).await;
        s.ask("review", &need("c")).await;
        s.act("group_chat_say", json!({"text":"Not yet."})).await;
        s.finish().await;
    }

    #[tokio::test(start_paused = true)]
    async fn whoever_didnt_answer_can_be_asked_again_once_you_tell_the_leader() {
        let s = Script::new();
        s.open(json!([{"session":"builder"}])).await;
        s.plan(json!([{"id":"a","role":"Builder","member":{"session":"builder"}}])).await;
        s.ask("builder", &need("a")).await;
        s.settle(Settlement::Failed).await;
        let again = json!({"point":"p","member":{"session":"builder"},"question":"And now?","needs":[need("a")]});
        assert!(s.refused("group_chat_floor", again).await.contains("didn’t answer"));
        s.settle(Settlement::NoReply).await;
        s.settle(Settlement::NoReply).await;
        s.rests(RestReason::NoAnswer);
        names_again(&s, "home2", Value::Null).await;
        s.ask("builder", &need("a")).await;
        s.act("group_chat_say", json!({"text":"Done."})).await;
        s.finish().await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_reply_to_an_answer_that_was_cut_off_can_still_be_given() {
        for cut in [true, false] {
            let s = Script::new();
            s.open(json!([{"session":"builder"},{"session":"review"}])).await;
            s.plan(sources()).await;
            s.ask("review", &need("b")).await;
            s.act("group_chat_say", json!({"text":"No.","objections":["It loses edits."]})).await;
            let answer = s.grant().needs.into_iter().find(|n| n.objection.is_some()).unwrap();
            s.ask("builder", &answer).await;
            s.act("group_chat_say", json!({"text":"Fixed."})).await;
            let reply = Need { rebuttal: true, ..answer };
            s.ask("review", &reply).await;
            s.settle(if cut { CUT } else { Settlement::NoReply.into() }).await;
            assert_eq!(s.grant().needs.contains(&reply), cut);
            let notice = s.group_chat().messages.iter().rev().find(|m| m.kind == MessageKind::Notice).unwrap().text.clone();
            assert_eq!(notice.contains("cut off"), cut, "{notice}");
            if cut {
                s.ask("review", &reply).await;
                s.act("group_chat_pass", json!({})).await;
            }
            s.finish().await;
        }
    }

    #[tokio::test(start_paused = true)]
    async fn stop_ends_the_turn_that_opened_the_chat_even_while_it_still_runs() {
        for planned in [false, true] {
            let s = Script::new();
            s.open(json!([{"session":"review"}])).await;
            let lead = || MemberId::Bot("lead".into());
            let plan = json!({"points":[{"id":"p","question":"Ready?","sources":sources()}]});
            if planned {
                s.send(own(&s, lead(), "home", "group_chat_plan", plan.clone())).await;
            }
            s.send(s.client("stop", json!({"operation":"stop"}))).await;
            let mut late = own(&s, lead(), "home", "group_chat_plan", plan);
            if let Command::Tool(call) = &mut late {
                call.operation = "late".into();
            }
            let why = s.actor.submit(s.key.clone(), late, s.now).await.unwrap_err().to_string();
            assert!(why.contains("stopped"), "{why}");
            s.rests(RestReason::Stopped);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_leader_that_stops_by_itself_isnt_you_stopping_the_chat() {
        let s = Script::new();
        s.open(json!([{"session":"builder"},{"bot":"ops"}])).await;
        s.plan(sources()).await;
        s.settle(Settlement::Cancelled).await;
        s.rests(RestReason::NoAnswer);
        assert!(s.group_chat().rest.unwrap().stopped);
        s.send(s.client("lead", json!({"operation":"lead","leader":"ops"}))).await;
        assert_eq!(s.grant().key.member, MemberId::Bot("ops".into()));
    }

    #[tokio::test(start_paused = true)]
    async fn someone_who_couldnt_join_can_be_invited_again() {
        let s = Script::new();
        s.open(json!([{"session":"builder"}])).await;
        s.plan(json!([{"id":"a","role":"Builder"}])).await;
        let add = json!({"additions":[{"member":{"fresh":{"title":"late","computer":"A","chat":true,"model":"small"}},"need":need("a")}],
            "floor":{"point":"p","question":"What about a?","needs":[need("a")]}});
        let ToolOutcome::Added { admissions: first, .. } = s.act("group_chat_add", add.clone()).await else { panic!() };
        s.send(Command::Admitted(AdmissionReceipt { status: Admission::Failed, reason: Some("It’s offline.".into()), ..first[0].clone() })).await;
        // Nobody tries again by itself. Something new from you allows it.
        assert!(s.refused("group_chat_add", add.clone()).await.contains("didn’t answer"));
        s.say_as_user("retry", "It’s back.", json!([])).await;
        s.settle(Settlement::NoReply).await;
        let members = s.group_chat().members.len();
        let ToolOutcome::Added { admissions: again, .. } = s.act("group_chat_add", add).await else { panic!() };
        assert_ne!(again[0].operation, first[0].operation);
        assert_eq!(s.group_chat().members.len(), members);
        // A late answer to the first invitation is no answer to this one.
        let late = Command::Admitted(AdmissionReceipt { status: Admission::Joined, ..first[0].clone() });
        assert!(s.actor.submit(s.key.clone(), late, s.now).await.is_err());
        s.send(Command::Admitted(AdmissionReceipt { status: Admission::Joined, ..again[0].clone() })).await;
        assert_eq!(s.group_chat().messages.iter().filter(|m| m.text == "late joined the group chat.").count(), 1);
    }

    fn invites(title: &str, source: &str) -> Value {
        json!({"additions":[{"member":{"fresh":{"title":title,"computer":"A","chat":true,"model":"small"}},"need":need(source)}],
            "floor":{"point":"p","question":"What about it?","needs":[need(source)]}})
    }

    /// Nobody is there, and the leader invites one new session after another.
    #[tokio::test(start_paused = true)]
    async fn a_chat_where_nobody_answers_stops_asking_by_itself() {
        for joins in [false, true] {
            let s = Script::new();
            s.open(json!([])).await;
            s.plan(json!([{"id":"a","role":"Builder"}])).await;
            let before = s.prompts();
            let mut turns = 0;
            while s.group_chat().grant.is_some() {
                turns += 1;
                assert!(turns < 20, "it goes on by itself");
                let ToolOutcome::Added { admissions, .. } = s.act("group_chat_add", invites(&format!("try {turns}"), "a")).await else { panic!() };
                let status = if joins { Admission::Joined } else { Admission::Failed };
                s.send(Command::Admitted(AdmissionReceipt { status, reason: Some("No such model.".into()), ..admissions[0].clone() })).await;
                if joins {
                    s.settle(Settlement::NoReply).await;
                }
            }
            s.rests(RestReason::NoAnswer);
            let asked = s.prompts() - before;
            assert!(asked <= 2 * discussion::ALONE as usize, "{asked}");
            // You're back: it goes on, for as many turns again.
            s.say_as_user("back", "Try once more.", json!([])).await;
            s.finish().await;
        }
    }

    /// Everyone asked is still starting. That's no silence, however many they are.
    #[tokio::test(start_paused = true)]
    async fn questions_that_wait_for_people_still_joining_use_up_no_turns() {
        let s = Script::new();
        s.open(json!([])).await;
        let ids = ["a", "b", "c", "d", "e", "f", "g"];
        s.plan(json!(ids.map(|id| json!({"id":id,"role":"Builder"})))).await;
        let mut invited = vec![];
        for id in ids {
            let ToolOutcome::Added { admissions, .. } = s.act("group_chat_add", invites(id, id)).await else { panic!() };
            invited.push(admissions[0].clone());
        }
        let chat = s.group_chat();
        assert_eq!((chat.reserved.len(), chat.rest.is_some()), (ids.len(), false));
        // None of them could start. The leader still gets a turn to say what comes of it.
        for receipt in invited {
            s.send(Command::Admitted(AdmissionReceipt { status: Admission::Failed, reason: Some("No such model.".into()), ..receipt })).await;
        }
        s.finish().await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_question_nobody_got_to_before_the_result_is_said_to_be_unanswered() {
        let s = Script::new();
        s.open(json!([{"session":"builder"}])).await;
        s.plan(sources()).await;
        let ToolOutcome::Added { admissions, .. } = s.act("group_chat_add", invites("late", "a")).await else { panic!() };
        s.finish().await;
        let chat = s.group_chat();
        let question = chat.agenda[0].needs.iter().find(|o| o.need == need("a")).unwrap();
        assert_eq!(question.missed.iter().map(|m| (m.member.as_ref(), m.how)).collect::<Vec<_>>(), [(admissions[0].member.as_ref(), Settlement::Skipped)]);
        assert!(question.grant.is_none());
        let said = chat.messages.iter().rev().take(2).map(|m| m.text.as_str()).collect::<Vec<_>>();
        assert_eq!(said, ["Hold.", "The chat went on without late."]);
    }

    /// Its answers to a task it's given, one after another. Then it takes it.
    struct Answers(Mutex<std::collections::VecDeque<GroupChatError>>, mpsc::UnboundedSender<String>);
    impl Dispatch for Answers {
        fn deliver(&self, _: Arc<GroupChat>, d: Delivery) -> Pending<'_, ()> {
            Box::pin(async move {
                let Effect::Task(id) = d.effect else { return Ok(()) };
                let _ = self.1.send(id);
                self.0.lock().unwrap().pop_front().map_or(Ok(()), Err)
            })
        }
    }

    #[tokio::test(start_paused = true)]
    async fn handed_out_work_waits_for_a_computer_that_is_away_and_only_a_no_declines_it() {
        let mut s = Script::new();
        s.open(json!([{"session":"builder"},{"session":"review"}])).await;
        s.act("group_chat_finish",json!({"summary":"Build then review","decided":[],"open":[],"assignments":[
            {"member":{"session":"builder"},"task":"Build"},{"member":{"session":"review"},"task":"Review","dependsOn":[{"session":"builder"}]}]})).await;
        let ask = format!("split:{}", s.group_chat().result().unwrap().id);
        let (tx, mut tried) = mpsc::unbounded_channel();
        let away = || GroupChatError::Unavailable("Waiting for the recipient’s computer.".into());
        let answers = Arc::new(Answers(Mutex::new([away(), away()].into()), tx));
        s.actor = Runner::new(Arc::new(store::Store::new(s.home.path())), answers.clone(), s.directory.clone());
        s.send(s.client("answer", json!({"operation":"start","ask":ask,"yes":true}))).await;
        let statuses = |s: &Script| s.group_chat().tasks().map(|t| t.status).collect::<Vec<_>>();
        for _ in 0..3 {
            tokio::time::timeout(Duration::from_secs(600), tried.recv()).await.expect("it isn't tried again").unwrap();
            assert_eq!(statuses(&s), [TaskStatus::Pending, TaskStatus::Pending]);
        }
        // Where it is isn't known after a restart either. That's no refusal.
        s.directory.unknown.store(true, Ordering::SeqCst);
        answers.0.lock().unwrap().push_back(GroupChatError::Refused("This bot doesn’t take work.".into()));
        s.actor = Runner::new(Arc::new(store::Store::new(s.home.path())), answers, s.directory.clone());
        let mut chat = s.actor.watch(&s.key).unwrap();
        s.send(Command::Resume).await;
        chat.wait_for(|c| c.tasks().all(|t| t.status != TaskStatus::Pending)).await.unwrap();
        assert_eq!(statuses(&s), [TaskStatus::Refused, TaskStatus::Cancelled]);
        assert_eq!(s.group_chat().tasks().next().unwrap().report.as_deref(), Some("This bot doesn’t take work."));
    }

    #[tokio::test(start_paused = true)]
    async fn a_turn_sent_again_carries_only_what_there_was_when_it_was_given() {
        let s = Script::new();
        s.open(json!([])).await;
        let grant = s.grant();
        s.say_as_user("later", "And tags?", json!([])).await;
        let page = service::prompt_page(&s.group_chat(), &grant);
        assert!(page.messages.iter().all(|m| m.text != "And tags?") && !page.more);
        s.send(Command::Delivered { key: grant.key, through: page.through }).await;
        s.settle(Settlement::NoReply).await;
        assert!(s.grant().question.contains("And tags?"));
    }

    /// The bot's conversation can be out of reach just when the result is written.
    #[tokio::test(start_paused = true)]
    async fn telling_the_bot_you_asked_is_tried_again_by_itself() {
        struct Away(mpsc::UnboundedSender<bool>);
        impl Dispatch for Away {
            fn deliver(&self, _: Arc<GroupChat>, d: Delivery) -> Pending<'_, ()> {
                Box::pin(async move {
                    let Effect::Card { tell, .. } = d.effect else { return Ok(()) };
                    let _ = self.0.send(tell);
                    Err(GroupChatError::Unavailable("Its conversation is moving.".into()))
                })
            }
        }
        let mut s = Script::new();
        let (tx, mut told) = mpsc::unbounded_channel();
        s.actor = Runner::new(Arc::new(store::Store::new(s.home.path())), Arc::new(Away(tx)), s.directory.clone());
        s.send(Command::Tool(ToolCall {
            operation: "open".into(), member: MemberId::Bot("lead".into()), computer: "A".into(), conversation: "ses_lead".into(),
            prompt: "home".into(), grant: None, work_source: None, whole: None,
            tool: GroupChatTool::GroupChatOpen(Open { name: "Review".into(), purpose: "Ready?".into(), item: None, asked: true, members: vec![] }),
        })).await;
        s.finish().await;
        for _ in 0..3 {
            assert_eq!(told.recv().await, Some(true));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_members_own_message_takes_up_a_resting_chat_once_and_never_a_stopped_one() {
        let review = || MemberId::Session("review".into());
        let lead = || MemberId::Bot("lead".into());
        let s = Script::new();
        s.open(json!([{"session":"review"}])).await;
        s.plan(sources()).await;
        s.finish().await;
        let asked = s.prompts();
        let news = own(&s, review(), "later", "group_chat_say", json!({"text":"The feed is live."}));
        s.send(news.clone()).await;
        s.send(news).await;
        assert_eq!(s.prompts(), asked + 1);
        assert_eq!(s.grant().key.member, lead());
        assert!(s.grant().question.contains("The feed is live."));
        let said = s.group_chat().messages.last().cloned().unwrap();
        assert_eq!(said.turn.unwrap().prompt, "later");
        // It allows a new plan, and the leader's own words wake nobody.
        s.act("group_chat_plan", json!({"scopeMessage":said.sequence,"points":[{"id":"promo","question":"Announce it?","sources":[]}]})).await;
        s.settle(Settlement::NoReply).await;
        s.settle(Settlement::NoReply).await;
        s.rests(RestReason::NoAnswer);
        s.send(own(&s, lead(), "home2", "group_chat_say", json!({"text":"I’ll announce it."}))).await;
        s.rests(RestReason::NoAnswer);
        s.say_as_user("more", "Now.", json!([])).await;
        s.send(s.client("stop", json!({"operation":"stop"}))).await;
        let again = own(&s, review(), "after", "group_chat_say", json!({"text":"One more thing."}));
        assert!(s.actor.submit(s.key.clone(), again, s.now).await.unwrap_err().to_string().contains("stopped"));
        s.rests(RestReason::Stopped);
        // Only the leader, or you.
        let plan = json!({"points":[{"id":"next","question":"When?","sources":sources()}]});
        let refused = own(&s, review(), "after", "group_chat_plan", plan.clone());
        assert!(s.actor.submit(s.key.clone(), refused, s.now).await.is_err());
        s.send(own(&s, lead(), "home3", "group_chat_plan", plan)).await;
        assert_eq!(s.grant().kind, GrantKind::Choose);
    }

    #[tokio::test(start_paused = true)]
    async fn someone_still_joining_holds_up_only_their_own_question() {
        let s = Script::new();
        s.open(json!([{"session":"builder"}])).await;
        s.plan(sources()).await;
        let add = |title: &str, source: &str| json!({"additions":[{"member":{"fresh":{"title":title,"computer":"A","chat":true,"model":"small"}},"need":need(source)}],
            "floor":{"point":"p","question":format!("What about {source}?"),"needs":[need(source)]}});
        let ToolOutcome::Added { admissions: late, .. } = s.act("group_chat_add", add("late", "a")).await else { panic!() };
        // The other question goes on meanwhile.
        assert!(!s.grant().needs.contains(&need("a")));
        let ToolOutcome::Added { admissions: lost, .. } = s.act("group_chat_add", add("lost", "b")).await else { panic!() };
        assert!(s.group_chat().grant.is_none());
        assert_eq!(s.group_chat().state, GroupChatState::Discussing);
        s.send(Command::Admitted(AdmissionReceipt { status: Admission::Failed, reason: Some("No such model.".into()), ..lost[0].clone() })).await;
        assert!(s.grant().needs.contains(&need("b")));
        s.ask("builder", &need("b")).await;
        let joined = AdmissionReceipt { status: Admission::Joined, ..late[0].clone() };
        s.send(Command::Admitted(joined.clone())).await;
        s.act("group_chat_say", json!({"text":"Tags."})).await;
        assert_eq!(s.grant().question, "What about a?");
        s.send(Command::Admitted(joined)).await;
        s.act("group_chat_say", json!({"text":"Titles."})).await;
        assert_eq!(s.grant().key.member, s.group_chat().leader_id());
        s.finish().await;
        assert_eq!(s.group_chat().messages.iter().filter(|m| m.kind == MessageKind::Speech).count(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn an_unresolved_choice_rests_and_a_later_message_adds_a_second_result() {
        let mut s = Script::new();
        s.open(json!([{"session":"builder"}])).await;
        s.plan(sources()).await;
        s.act("group_chat_finish", json!({"summary":"Two ways","decided":[],"open":[{"point":"p","question":"Which one?","positions":["Titles","Tags"],"cites":{}}]})).await;
        s.closed(EndKind::Open);
        let (first, asked) = (s.group_chat().results, s.prompts());
        s.now += 5_000_000;
        s.restart().await;
        assert_eq!(s.prompts(), asked);
        s.say_as_user("answer", "Titles.", json!([])).await;
        assert_eq!(s.grant().kind, GrantKind::Plan);
        s.finish().await;
        let chat = s.group_chat();
        assert_eq!(chat.results[..1], first);
        assert_eq!(chat.results.len(), 2);
        assert_ne!(chat.results[0].result.id, chat.results[1].result.id);
        assert!(chat.results[1].result.open.is_empty());
        let notes: Vec<_> = chat.outbox.iter().filter_map(|d| match &d.effect {
            Effect::Note { result, .. } => Some(result::note(&chat, result).unwrap()),
            _ => None,
        }).collect();
        assert_eq!(notes.len(), 2);
        assert!(notes[0].contains("Which one?") && notes[1].contains("Hold."));
    }

    #[tokio::test(start_paused = true)]
    async fn a_silent_plan_choice_or_result_has_one_more_turn_and_rests_with_one_reason() {
        for step in ["plan", "choose", "record"] {
            let mut s = Script::new();
            s.open(json!([{"session":"builder"}])).await;
            if step != "plan" {
                s.plan(json!([{"id":"a","role":"Builder"}])).await;
            }
            if step == "record" {
                for stage in [Stage::Gather, Stage::Propose] {
                    s.ask("builder", &Need { stage, ..need("a") }).await;
                    s.act("group_chat_say", json!({"text":"Agreed."})).await;
                }
                assert_eq!(s.grant().kind, GrantKind::Record);
            }
            // (For a plan it's the one after the turn that opened the chat.)
            s.settle(Settlement::NoReply).await;
            let asked = s.prompts();
            s.settle(Settlement::NoReply).await;
            s.rests(RestReason::NoAnswer);
            let rested = s.group_chat();
            s.now += 5_000_000;
            s.restart().await;
            assert_eq!(s.group_chat(), rested, "{step}");
            assert_eq!(s.prompts(), asked);
            assert!(rested.results.is_empty());
        }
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
            end: Settlement::Failed.into(),
            unposted: None,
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

    // A chat from 0.7.2 whose leader is on another computer: nobody is invited before the person
    // writes, and what they wrote waits for the leader to join.
    #[tokio::test]
    async fn a_member_from_an_earlier_version_joins_with_the_next_message() {
        let mut s = Script::new();
        let bot = |id: &str, status| Member {
            spec: MemberSpec::Bot(id.into()),
            name: String::new(),
            computer_name: None,
            model: None,
            admission: AdmissionReceipt { operation: format!("old_{id}"), member: Some(MemberId::Bot(id.into())), status, computer: None, conversation: None, reason: None },
            invited_at: None,
            unavailable: None,
            read_through: 7,
        };
        let create = s.client("create", json!({"operation":"make","host":"A","leader":"far"}));
        let mut chat = discussion::new(s.key.clone(), &create, s.now).unwrap();
        chat.purpose = Some("Ship it".into());
        chat.state = GroupChatState::Resting;
        chat.rest = Some(Rest { reason: RestReason::Answered, at: 1, member: None, stopped: false });
        chat.members = vec![bot("far", Admission::Pending), bot("gone", Admission::Failed)];
        chat.revision = 1;
        store::Store::new(s.home.path()).save(&chat, None).unwrap();
        s.restart().await;
        assert_eq!(s.group_chat(), chat, "a start sends nothing");

        s.say_as_user("first", "Are we ready?", json!([])).await;
        let chat = s.group_chat();
        let invited: Vec<_> = chat.outbox.iter().filter(|d| matches!(d.effect, Effect::Admit(_))).collect();
        assert_eq!(invited.len(), 1);
        assert!(chat.grant.is_none() && chat.rest.is_none());
        assert_eq!((chat.members[0].name.as_str(), chat.members[0].read_through), ("far", 7));

        s.directory.joined.store(true, Ordering::SeqCst);
        let receipt = AdmissionReceipt { status: Admission::Joined, ..chat.members[0].admission.clone() };
        s.send(Command::Admitted(receipt)).await;
        let grant = s.grant();
        assert_eq!(grant.key.member, MemberId::Bot("far".into()));
        assert!(grant.question.contains("Are we ready?"));
    }

    #[tokio::test(start_paused = true)]
    async fn the_name_you_gave_stays_whatever_its_leader_plans() {
        let s = Script::new();
        s.open(json!([])).await;
        let points = json!([{"id":"p","question":"Ready?","sources":[{"id":"a","role":"lead"}]}]);
        s.act("group_chat_plan", json!({"name":"Its plan","points":points})).await;
        assert_eq!(s.group_chat().name, "Its plan");
        let before = s.group_chat();
        for name in ["", " \n "] {
            let empty = s.client("rename", json!({"operation":"empty","name":name}));
            let refused = s.actor.submit(s.key.clone(), empty, s.now).await.unwrap_err();
            assert_eq!(refused.to_string(), "Give the group chat a name.");
        }
        let name = s.client("rename", json!({"operation":"name","name":" Search\n offline "}));
        s.send(name.clone()).await;
        s.send(name).await;
        let named = s.group_chat();
        assert_eq!(named.name, "Search offline");
        // Its turn goes on, and nothing was said.
        assert_eq!((&named.grant, &named.messages), (&before.grant, &before.messages));
        s.act("group_chat_finish", json!({"summary":"Hold.","decided":[],"open":[]})).await;
        s.say_as_user("more", "And tags?", json!([])).await;
        s.act("group_chat_plan", json!({"name":"Another plan","scopeMessage":s.group_chat().messages.last().unwrap().sequence,"points":points})).await;
        assert_eq!(s.group_chat().name, "Search offline");
    }

    #[tokio::test(start_paused = true)]
    async fn a_deleted_one_leaves_nothing_and_what_is_still_said_to_it_finds_no_chat() {
        // Everyone rests; someone works here; someone works on another computer.
        for at_work in [None, Some("builder"), Some("review")] {
            let mut s = Script::new();
            s.open(json!([{"session":"builder"},{"session":"review"}])).await;
            s.plan(sources()).await;
            match at_work {
                Some(id) => s.ask(id, &need("a")).await,
                None => s.finish().await,
            }
            let turn = at_work.map(|_| s.grant().key);
            let late = turn.as_ref().map(|_| s.call("group_chat_say", json!({"text":"Titles."})));
            let mut open = s.actor.watch(&s.key).unwrap();
            let delete = s.client("delete", json!({"operation":"delete"}));
            s.send(delete.clone()).await;
            assert!(open.borrow_and_update().deleted, "whoever has it open is told");
            assert!(matches!(s.actor.watch(&s.key), Err(GroupChatError::Missing)));
            let saved = serde_json::to_string(&s.group_chat()).unwrap();
            for said in ["Ready?", "Review", "What changed?", "Hold."] {
                assert!(!saved.contains(said), "{said}: {saved}");
            }
            // Its turn ends and its members are told, also after a restart.
            s.restart().await;
            let cancelled = turn.iter().map(|key| Effect::Cancel(key.clone()));
            let told = [MemberId::Bot("lead".into()), MemberId::Session("builder".into()), MemberId::Session("review".into())].map(Effect::Forget);
            let due: Vec<_> = cancelled.chain(told).collect();
            assert_eq!(s.group_chat().deliveries().map(|d| d.effect.clone()).collect::<Vec<_>>(), due);
            for _ in 0..due.len() {
                let delivery = s.next().await.1;
                assert!(due.contains(&delivery.effect), "{delivery:?}");
                s.send(Command::Delivery(Delivery { status: DeliveryStatus::Accepted, ..delivery })).await;
            }
            assert!(s.group_chat().deliveries().all(|d| d.status == DeliveryStatus::Accepted));

            let write = s.client("send", json!({"operation":"late","text":"Are you there?"}));
            for call in late.into_iter().chain([write]) {
                assert!(matches!(s.actor.submit(s.key.clone(), call, s.now).await, Err(GroupChatError::Missing)));
            }
            let before = s.group_chat();
            if let Some(key) = turn {
                s.send(Command::Settled { key, end: Settlement::NoReply.into(), unposted: None }).await;
            }
            assert_eq!(s.group_chat(), before);
            // Deleted again, from here or another app.
            s.send(delete).await;
            s.send(s.client("delete", json!({"operation":"again"}))).await;
            assert!(s.group_chat().deleted);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn only_the_two_names_go_with_a_new_members_parting_until_it_arrives() {
        let mut s = Script::new();
        s.open(json!([{"fresh":{"title":"Astra","computer":"A","chat":true,"model":"small"}}])).await;
        let mut chat = s.group_chat();
        let admission = chat.members.last().unwrap().admission.clone();
        s.send(Command::Admitted(AdmissionReceipt { status: Admission::Joined, ..admission })).await;
        chat = s.group_chat();
        chat.revision += 1;
        for _ in 0..3000 {
            chat.post(MessageKind::User, None, "An earlier message".repeat(30));
        }
        store::Store::new(s.home.path()).save(&chat, Some(chat.revision - 1)).unwrap();
        s.restart().await;
        s.send(s.client("rename", json!({"operation":"rename","name":"Website launch"}))).await;
        s.send(s.client("delete", json!({"operation":"delete"}))).await;
        s.restart().await;
        let deleted = s.group_chat();
        let named: Vec<_> = deleted.partings.iter().filter(|d| d.title.is_some()).collect();
        let [delivery] = named.as_slice() else { panic!("{named:?}") };
        let Effect::Forget(member) = &delivery.effect else { panic!() };
        let mail = |title| GroupChatMail {
            kuvo: 1, delivery: service::digest(&("effect", &s.key, &delivery.id)).unwrap(),
            body: MailKind::Forget { group_chat: s.key.clone(), member: Some(member.clone()), title },
        };
        let old = serde_json::to_vec(&mail(None)).unwrap();
        assert_eq!(serde_json::from_slice::<GroupChatMail>(&old).unwrap(), mail(None));
        assert_eq!(delivery.title, PartingTitle::new("Astra", "Website launch"));
        let sent = serde_json::to_vec(&mail(delivery.title.clone())).unwrap();
        assert_eq!(sent.len(), old.len() + 51);
        assert!(sent.len() < 300);
        s.send(Command::Delivery(Delivery { status: DeliveryStatus::Accepted, ..(*delivery).clone() })).await;
        assert!(s.group_chat().partings.iter().all(|d| d.title.is_none()));
    }

    #[tokio::test(start_paused = true)]
    async fn one_who_joins_as_the_chat_goes_is_let_go() {
        let s = Script::new();
        s.open(json!([{"session":"far"},{"fresh":{"title":"Astra","computer":"A","chat":true,"model":"small"}}])).await;
        let invitation = |name: &str| s.group_chat().members.iter().find(|m| m.name == name).unwrap().admission.clone();
        let far = invitation("far");
        let fresh = invitation("Astra");
        s.send(s.client("delete", json!({"operation":"delete"}))).await;
        let forgets = |id: &str| s.group_chat().partings.iter().any(|d| d.effect == Effect::Forget(MemberId::Session(id.into())));
        assert!(!forgets("far"));
        s.send(Command::Admitted(AdmissionReceipt { status: Admission::Joined, ..far })).await;
        assert!(forgets("far"));
        s.send(Command::Admitted(AdmissionReceipt { status: Admission::Joined, ..fresh })).await;
        let chat = s.group_chat();
        assert!(chat.starting_titles.is_empty());
        assert!(chat.partings.iter().any(|d| d.title == PartingTitle::new("Astra", "Review")));
    }
}
