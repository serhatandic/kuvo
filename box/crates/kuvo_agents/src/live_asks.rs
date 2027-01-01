//! Ask ownership lives with the resident; vendors keep waiting asynchronously.

use crate::session::{Answer, Decision, PermissionAsk, PermissionReply, QuestionAsk};
mod posted;
mod replies;
use std::{
    collections::BTreeMap,
    io::{self, ErrorKind},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::sync::{broadcast, mpsc, oneshot, watch};

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct AskKey {
    pub session: String,
    pub turn: String,
    pub id: String,
}

impl AskKey {
    /// The ID shown to clients includes the Kuvo turn. A delayed answer for
    /// one turn cannot approve an identically named native request in another.
    pub fn client_id(&self, question: bool) -> String {
        let prefix = if question { "frm" } else { "per" };
        format!(
            "{prefix}_{}_{}",
            hex::encode(&self.turn),
            hex::encode(&self.id)
        )
    }
    /// Legacy Codex cards were already answered through the message line.
    pub fn answer_message(&self) -> Option<String> {
        self.id.starts_with("codex-question-").then(|| self.posted_message())
    }

    /// Reuse one message ID for a posted question, including on rollback.
    pub fn posted_message(&self) -> String {
        use sha2::{Digest, Sha256};
        let bytes = serde_json::to_vec(&(&self.session, &self.turn, &self.id)).expect("string tuple");
        format!("msg_ask_{}", hex::encode(Sha256::digest(bytes)))
    }
}

#[derive(Clone, Debug)]
pub enum Ask {
    Permission(PermissionAsk),
    Question(QuestionAsk),
}

/// When this resident first heard an ask (or an earlier resident did).
#[derive(Clone, Debug)]
pub struct PendingAsk {
    pub ask: Ask,
    pub(crate) posted: bool,
    route: AskRoute,
    settlement: Option<Settlement>,
    pub at: u64,
}

impl PendingAsk {
    pub(crate) fn reply_child(&self) -> Option<String> {
        self.route.child.clone()
    }

    pub fn is_posted(&self) -> bool {
        self.posted
    }
}

/// The no-selection acknowledgement sent only once the card is safely posted.
pub(crate) const QUESTION_POSTED: &str = "Kuvo showed your question. The user’s answer will arrive as a new message. Continue with other work meanwhile.";

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Reply {
    Permission(PermissionReply),
    Question(Answer),
}

type ResultSender<T> = oneshot::Sender<io::Result<T>>;

/// Compete with a withdrawal only where the caller can cancel without
/// making a choice. A native check requiring a yes or a no has no gate.
type Settlement = Arc<tokio::sync::Mutex<()>>;

/// The parent keeps the card. Only some providers route the answer
/// directly to the child that asked it.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
struct AskRoute {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    child: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    caller: Option<String>,
}

impl AskRoute {
    fn owns(&self, key: &AskKey, session: &str) -> bool {
        session == key.session || self.child.as_ref().or(self.caller.as_ref()).is_some_and(|id| id == session)
    }
}

enum Command {
    Restored(ResultSender<()>),
    Post(AskKey, QuestionAsk, AskRoute, ResultSender<Option<Reply>>),
    Ask(
        AskKey,
        Ask,
        AskRoute,
        Option<Settlement>,
        Arc<AtomicBool>,
        Option<Arc<dyn crate::turn_sink::TurnPolicy>>,
        /// Told once this ask is among those waiting.
        Option<oneshot::Sender<()>>,
        ResultSender<Reply>,
    ),
    Policy(AskKey, ResultSender<Arc<dyn crate::turn_sink::TurnPolicy>>),
    Replay(AskKey, Ask, ResultSender<Option<Reply>>),
    Answer(AskKey, Reply, ResultSender<()>),
    Cancel(AskKey, Withdrawal, ResultSender<()>),
    End(String, String, ResultSender<()>),
    Keep(ResultSender<()>),
}

enum Withdrawal {
    Explicit,
    NativeClosed,
    Agent(String),
}

struct Pending {
    ask: Ask,
    route: AskRoute,
    settlement: Option<Settlement>,
    at: u64,
    policy: Option<Arc<dyn crate::turn_sink::TurnPolicy>>,
    // Posted questions outlive the native request and its turn.
    answer: Option<ResultSender<Reply>>,
}

impl Pending {
    fn cancel(self) {
        let answer = match self.ask {
            Ask::Permission(_) => Reply::Permission(PermissionReply::denied(None)),
            Ask::Question(_) => Reply::Question(Answer::Dismissed { reason: None }),
        };
        if let Some(send) = self.answer {
            let _ = send.send(Ok(answer));
        }
    }
}

/// An ask no longer waiting: answered (with what), or gone unanswered (`None`: cancelled, its
/// turn ended, or its agent stopped waiting).
#[derive(Clone, Debug)]
pub struct Ended {
    pub key: AskKey,
    pub ask: Ask,
    pub reply: Option<Reply>,
}

type Allowances = watch::Sender<Vec<crate::permissions::Allowance>>;
type MoreAsks = dyn Fn(&str, bool, &mut Vec<&'static str>) + Send + Sync;

#[derive(Clone)]
pub struct LiveAsks {
    commands: mpsc::Sender<Command>,
    pending: watch::Receiver<Arc<BTreeMap<AskKey, PendingAsk>>>,
    ended: broadcast::Sender<Ended>,
    remembered: Arc<Mutex<BTreeMap<String, Allowances>>>,
    more: Arc<std::sync::OnceLock<Box<MoreAsks>>>,
}

impl LiveAsks {
    pub fn start() -> Self {
        Self::start_with(None)
    }

    /// Use the conversations folder to keep answers across resident replacement.
    /// Without it, asks belong only to this resident (for ephemeral callers).
    pub fn start_with(sessions: Option<PathBuf>) -> Self {
        let (commands, requests) = mpsc::channel(32);
        let (published, pending) = watch::channel(Arc::new(BTreeMap::new()));
        let ended = broadcast::channel(64).0;
        tokio::spawn(run(requests, published, ended.clone(), sessions));
        Self {
            commands,
            pending,
            ended,
            remembered: Default::default(),
            more: Default::default(),
        }
    }

    /// One conversation's remembered approvals, shared by its parent and every native child.
    pub(crate) fn remembered(&self, session: &str) -> Allowances {
        self.remembered
            .lock()
            .expect("remembered approvals")
            .entry(session.into())
            .or_insert_with(|| watch::channel(vec![]).0)
            .clone()
    }
    pub(crate) fn saved_allowances(&self, session: &str) -> Vec<crate::permissions::Allowance> {
        self.remembered
            .lock()
            .expect("remembered approvals")
            .get(session)
            .map(|each| each.borrow().clone())
            .unwrap_or_default()
    }
    pub(crate) fn forget_allowances(&self, session: &str) {
        self.remembered
            .lock()
            .expect("remembered approvals")
            .remove(session);
    }

    /// Each ask as it stops waiting.
    pub fn ended(&self) -> broadcast::Receiver<Ended> {
        self.ended.subscribe()
    }

    pub fn pending(&self) -> watch::Receiver<Arc<BTreeMap<AskKey, PendingAsk>>> {
        let mut changes = self.pending.clone();
        changes.mark_unchanged();
        changes
    }

    /// Runs after the initial scan has published all open questions, even
    /// for idle sessions without a holder to reattach.
    pub async fn restored(&self) -> io::Result<()> {
        self.call(Command::Restored).await
    }

    /// Add the resident services' in-memory view. No card contents enter prompts.
    pub fn set_more(&self, more: impl Fn(&str, bool, &mut Vec<&'static str>) + Send + Sync + 'static) {
        let _ = self.more.set(Box::new(more));
    }

    pub(crate) fn remind(&self, session: &str, wrote: bool, prompt: &mut crate::session::Prompt) {
        let mut kinds = Vec::new();
        for (key, entry) in self.pending.borrow().iter() {
            if entry.settlement.is_some() && entry.route.owns(key, session)
                && key.posted_message() != prompt.id
            {
                kinds.push(match entry.ask {
                    Ask::Question(_) => "question",
                    Ask::Permission(_) => "permission",
                });
            }
        }
        if let Some(more) = self.more.get() {
            more(session, wrote, &mut kinds);
        }
        if !kinds.is_empty() {
            kinds.sort_unstable();
            kinds.dedup();
            prompt.text.push_str(&format!("\n\n[Still open: {}. my_asks lists or withdraws them.]", kinds.join(", ")));
        }
    }

    /// The native request number alone can be reused, even by the same agent.
    pub fn open_for(&self, session: &str) -> Vec<(String, String)> {
        self.pending.borrow().iter().filter_map(|(key, entry)| {
            if entry.settlement.is_none() || !entry.route.owns(key, session) {
                return None;
            }
            let title = match &entry.ask {
                Ask::Question(ask) => ask.fields.first().map_or(ask.title.as_str(), |f| f.asks(&ask.title)),
                Ask::Permission(ask) => ask.message.as_deref().unwrap_or(&ask.action),
            };
            Some((key.posted_message(), title.to_owned()))
        }).collect()
    }

    // A posted answer enters the message line before Command::Answer. Protect both
    // steps together, without blocking other asks or the actor that admits the message.
    pub(crate) async fn settling(&self, key: &AskKey) -> io::Result<tokio::sync::OwnedMutexGuard<()>> {
        let gate = self.pending.borrow().get(key).and_then(|ask| ask.settlement.clone()).ok_or_else(gone)?;
        Ok(gate.lock_owned().await)
    }

    pub async fn withdraw(&self, session: &str, id: &str) -> io::Result<()> {
        let key = self.pending.borrow().iter().find(|(key, entry)| {
            entry.route.owns(key, session) && key.posted_message() == id
        }).map(|(key, _)| key.clone()).ok_or_else(gone)?;
        let _guard = self.settling(&key).await?;
        self.call(|result| Command::Cancel(key, Withdrawal::Agent(session.into()), result)).await
    }

    pub fn for_turn(&self, session: String, turn: String) -> TurnAsks {
        TurnAsks {
            book: self.clone(),
            route: AskRoute::default(),
            session,
            turn,
            ended: Arc::new(AtomicBool::new(false)),
        }
    }

    pub(crate) async fn policy(
        &self,
        key: AskKey,
    ) -> io::Result<Arc<dyn crate::turn_sink::TurnPolicy>> {
        self.call(|reply| Command::Policy(key, reply)).await
    }
    pub(crate) async fn saved_reply(&self, key: AskKey, ask: Ask) -> io::Result<Option<Reply>> {
        self.call(|result| Command::Replay(key, ask, result)).await
    }

    pub async fn reply(&self, key: AskKey, answer: Reply) -> io::Result<()> {
        self.call(|reply| Command::Answer(key, answer, reply)).await
    }

    /// The resident makes way for the next, which asks again: from now on
    /// nothing waiting is answered here, not even turned down as the
    /// resident goes, so the agent hears only the next resident's answer.
    pub(crate) async fn keep_unanswered(&self) -> io::Result<()> {
        self.call(Command::Keep).await
    }

    async fn call<T>(&self, command: impl FnOnce(ResultSender<T>) -> Command) -> io::Result<T> {
        let (answer, receive) = oneshot::channel();
        self.commands
            .send(command(answer))
            .await
            .map_err(|_| stopped())?;
        receive.await.map_err(|_| stopped())?
    }
}

/// One adapter's ask handle for an active turn. The resident explicitly
/// retires this handle before releasing session ownership.
#[derive(Clone)]
pub struct TurnAsks {
    book: LiveAsks,
    route: AskRoute,
    session: String,
    turn: String,
    ended: Arc<AtomicBool>,
}

impl TurnAsks {
    pub(crate) fn session(&self) -> &str {
        &self.session
    }

    pub(crate) fn turn(&self) -> &str {
        &self.turn
    }

    pub(crate) fn is_ended(&self) -> bool {
        self.ended.load(Ordering::Acquire)
    }

    fn key(&self, id: &str) -> AskKey {
        AskKey {
            session: self.session.clone(),
            turn: self.turn.clone(),
            id: id.to_owned(),
        }
    }

    pub(crate) fn any_pending(&self) -> bool {
        let pending = self.book.pending();
        let pending = pending.borrow();
        pending.keys().any(|key| key.session == self.session && key.turn == self.turn)
    }

    pub(crate) async fn wait_for_pending(&self, id: &str) -> io::Result<()> {
        let key = self.key(id);
        let mut pending = self.book.pending();
        pending
            .wait_for(|asks| asks.contains_key(&key))
            .await
            .map_err(|_| stopped())?;
        Ok(())
    }

    pub async fn permission(&self, ask: PermissionAsk) -> io::Result<PermissionReply> {
        self.permission_with(ask, None, None, true).await
    }
    pub(crate) fn child(&self, turn: String, id: String) -> Self {
        self.book.for_turn(self.session.clone(), turn).with_caller(id)
    }
    pub(crate) fn with_caller(mut self, id: String) -> Self {
        self.route.caller = Some(id);
        self
    }
    pub(crate) fn with_child_replies(mut self, child: String) -> Self {
        self.route = AskRoute { child: Some(child), caller: None };
        self
    }
    /// Explicit answers precede a new automatic permission decision. The
    /// caller still checks current blocks before replaying an approval.
    pub(crate) async fn replay_permission(
        &self,
        ask: &PermissionAsk,
    ) -> io::Result<Option<PermissionReply>> {
        match self
            .book
            .call(|reply| Command::Replay(self.key(&ask.id), Ask::Permission(ask.clone()), reply))
            .await?
        {
            Some(Reply::Permission(reply)) => Ok(Some(reply)),
            None => Ok(None),
            Some(Reply::Question(_)) => Err(io::Error::other("Expected a permission decision.")),
        }
    }

    pub(crate) fn watch_approvals(&self) -> watch::Receiver<Vec<crate::permissions::Allowance>> {
        self.book.remembered(&self.session).subscribe()
    }

    /// `waiting` is told once the ask is among those waiting, and dropped if it never is.
    pub(crate) async fn permission_with_policy(
        &self,
        ask: PermissionAsk,
        policy: Arc<dyn crate::turn_sink::TurnPolicy>,
        waiting: oneshot::Sender<()>,
        cancellable: bool,
    ) -> io::Result<PermissionReply> {
        self.permission_with(ask, Some(policy), Some(waiting), cancellable).await
    }
    /// Let this turn's waiting ask go ahead once, unless it has its answer already.
    pub(crate) async fn allow_once(&self, id: &str) -> io::Result<()> {
        self.book
            .reply(self.key(id), Reply::Permission(PermissionReply::new(Decision::Once)))
            .await
    }
    async fn permission_with(
        &self,
        ask: PermissionAsk,
        policy: Option<Arc<dyn crate::turn_sink::TurnPolicy>>,
        waiting: Option<oneshot::Sender<()>>,
        cancellable: bool,
    ) -> io::Result<PermissionReply> {
        let key = self.key(&ask.id);
        match self
            .book
            .call(|answer| {
                Command::Ask(
                    key,
                    Ask::Permission(ask),
                    self.route.clone(),
                    cancellable.then(Settlement::default),
                    self.ended.clone(),
                    policy,
                    waiting,
                    answer,
                )
            })
            .await?
        {
            Reply::Permission(reply) => Ok(reply),
            Reply::Question(_) => Err(io::Error::other("Expected a permission decision.")),
        }
    }

    pub async fn post_question(&self, ask: QuestionAsk) -> io::Result<Answer> {
        if ask.fields.iter().any(|field| {
            matches!(&field.kind,
            crate::session::FieldKind::String { format: Some(format), .. } if format == "password")
        }) {
            return self.question(ask).await;
        }
        let key = self.key(&ask.id);
        // A native response sealed by an older resident still belongs to its RPC.
        if let Some(Reply::Question(answer)) = self
            .book
            .call(|result| Command::Post(key, ask, self.route.clone(), result))
            .await?
            && !matches!(answer, Answer::Queued { .. })
        {
            return Ok(answer);
        }
        // Release the provider through its no-selection response, with a status in
        // place of a choice. No user answer is invented or saved here.
        Ok(Answer::Dismissed {
            reason: Some(QUESTION_POSTED.into()),
        })
    }

    pub async fn question(&self, ask: QuestionAsk) -> io::Result<Answer> {
        let key = self.key(&ask.id);
        match self
            .book
            .call(|answer| {
                Command::Ask(
                    key,
                    Ask::Question(ask),
                    self.route.clone(),
                    Some(Settlement::default()),
                    self.ended.clone(),
                    None,
                    None,
                    answer,
                )
            })
            .await?
        {
            Reply::Question(answer) => Ok(answer),
            Reply::Permission(_) => Err(io::Error::other("Expected a question answer.")),
        }
    }

    pub(crate) async fn native_closed(&self, id: &str) -> io::Result<()> {
        self.book
            .call(|answer| Command::Cancel(self.key(id), Withdrawal::NativeClosed, answer))
            .await
    }

    pub async fn cancel(&self, id: &str) -> io::Result<()> {
        self.book
            .call(|answer| Command::Cancel(self.key(id), Withdrawal::Explicit, answer))
            .await
    }

    /// Withdraw every ask of the turn still waiting (it's stopping), keeping the turn open for
    /// what its agent says as it stops.
    pub(crate) async fn cancel_all(&self) -> io::Result<()> {
        self.book
            .call(|reply| Command::End(self.session.clone(), self.turn.clone(), reply))
            .await
    }

    pub async fn end(&self) -> io::Result<()> {
        self.ended.store(true, Ordering::Release);
        self.book
            .call(|reply| Command::End(self.session.clone(), self.turn.clone(), reply))
            .await
    }
}

async fn run(
    mut commands: mpsc::Receiver<Command>,
    published: watch::Sender<Arc<BTreeMap<AskKey, PendingAsk>>>,
    ended: broadcast::Sender<Ended>,
    sessions: Option<PathBuf>,
) {
    let mut pending = BTreeMap::<AskKey, Pending>::new();
    if let Some(root) = &sessions {
        posted::restore(root, &mut pending).await;
        if !pending.is_empty() {
            publish(&published, &pending);
        }
    }
    let mut kept = false;
    while let Some(command) = commands.recv().await {
        let command = match command {
            Command::Restored(result) => {
                let _ = result.send(Ok(()));
                continue;
            }
            Command::Keep(result) => {
                kept = true;
                let _ = result.send(Ok(()));
                continue;
            }
            Command::Answer(_, _, result) | Command::Cancel(_, Withdrawal::Agent(_), result) if kept => {
                let _ = result.send(Err(stopped()));
                continue;
            }
            Command::Cancel(_, _, result) | Command::End(_, _, result) if kept => {
                let _ = result.send(Ok(()));
                continue;
            }
            command => command,
        };
        let mut answered = None;
        let mut joined = None;
        let reply = match command {
            Command::Post(key, question, route, result) => {
                // Keep freezes user replies, but the holder can still send a new
                // question until detach. Persist it before releasing the RPC so
                // the next resident can restore it even without a holder replay.
                let ask = Ask::Question(question.clone());
                let target = route.child.as_deref().unwrap_or(&key.session);
                let outcome = match replies::read(sessions.as_deref(), &key, &ask, Some(target)).await {
                    Ok(None) => {
                        let saved = posted::post(
                            sessions.as_deref(), &mut pending, key, question, route,
                        ).await;
                        if saved.is_ok() {
                            publish(&published, &pending);
                        }
                        saved.map(|()| None)
                    }
                    Ok(Some(reply)) => {
                        let _ = ended.send(Ended { key, ask, reply: Some(reply.clone()) });
                        Ok(Some(reply))
                    }
                    Err(error) => Err(error),
                };
                let _ = result.send(outcome);
                continue;
            }
            Command::Replay(key, ask, result) => {
                let replay = if kept {
                    Err(stopped())
                } else {
                    let target = pending.get(&key)
                        .and_then(|entry| entry.route.child.as_deref())
                        .unwrap_or(&key.session);
                    replies::read(sessions.as_deref(), &key, &ask, Some(target)).await
                };
                if let Ok(Some(reply)) = &replay {
                    let _ = ended.send(Ended {
                        key,
                        ask,
                        reply: Some(reply.clone()),
                    });
                }
                let _ = result.send(replay);
                continue;
            }
            Command::Policy(key, reply) => {
                let _ = reply.send(
                    pending
                        .get(&key)
                        .and_then(|entry| entry.policy.clone())
                        .ok_or_else(gone),
                );
                continue;
            }
            Command::Ask(key, ask, route, settlement, retired, policy, waiting, answer) => {
                if answer.is_closed() {
                    continue;
                }
                if retired.load(Ordering::Acquire) {
                    Pending {
                        route,
                        settlement,
                        ask,
                        at: 0,
                        policy,
                        answer: Some(answer),
                    }
                    .cancel();
                    continue;
                }
                if pending.get(&key).is_some_and(|entry| {
                    entry.answer.as_ref().is_none_or(|reply| !reply.is_closed())
                }) {
                    let _ = answer.send(Err(io::Error::new(
                        ErrorKind::AlreadyExists,
                        "This agent is already waiting for that answer.",
                    )));
                    continue;
                }
                if !kept {
                    match replies::read(sessions.as_deref(), &key, &ask, None).await {
                        Ok(Some(reply)) => {
                            let _ = answer.send(Ok(reply.clone()));
                            let _ = ended.send(Ended {
                                key,
                                ask,
                                reply: Some(reply),
                            });
                            continue;
                        }
                        Ok(None) => {}
                        Err(error) if error.kind() == ErrorKind::Interrupted => {
                            let _ = answer.send(Err(error));
                            continue;
                        }
                        Err(error) => {
                            eprintln!("Kuvo could not restore an answered ask: {error}");
                            // Keep the native request waiting. An older reader may not
                            // understand a newer answer, but must not settle it with an
                            // error or replace it with a different answer.
                        }
                    }
                }
                let at = match pending.get(&key) {
                    Some(existing) => existing.at,
                    None => {
                        ask_time(sessions.as_deref(), &key, matches!(&ask, Ask::Question(_))).await
                    }
                };
                pending.insert(
                    key,
                    Pending {
                        route,
                        settlement,
                        ask,
                        at,
                        policy,
                        answer: Some(answer),
                    },
                );
                joined = waiting;
                None
            }
            Command::Answer(key, mut reply, result) => {
                let outcome = match pending.get(&key) {
                    Some(entry)
                        if matches!(
                            (&entry.ask, &reply),
                            (Ask::Permission(_), Reply::Permission(_))
                                | (Ask::Question(_), Reply::Question(_))
                        ) =>
                    {
                        match replies::prepare(sessions.as_deref(), &key, &entry.ask, &mut reply)
                            .await
                        {
                            Ok(durable) => {
                                if entry.answer.is_none()
                                    && let Some(root) = &sessions
                                {
                                    posted::forget(root, &key).await;
                                }
                                answered = Some((key.clone(), reply.clone()));
                                let delivered = deliver(pending.remove(&key), reply);
                                // A durable answer belongs to the native ask even if the
                                // adapter detached while the file was being sealed.
                                if durable { Ok(()) } else { delivered }
                            }
                            Err(error) => Err(error),
                        }
                    }
                    Some(_) => Err(io::Error::new(
                        ErrorKind::InvalidInput,
                        "Answer the kind of question the agent asked.",
                    )),
                    None => Err(gone()),
                };
                Some((result, outcome))
            }
            Command::Cancel(key, Withdrawal::Agent(session), result) => {
                let Some(entry) = pending.get(&key).filter(|entry| {
                    entry.settlement.is_some() && entry.route.owns(&key, &session)
                }) else {
                    let _ = result.send(Err(gone()));
                    continue;
                };
                // A cancelled reply future can still have left its answer in the line.
                // Use the existing no-selection marker so even a holder replay or
                // rollback cannot post the question again.
                if matches!(entry.ask, Ask::Question(_)) {
                    let closed = async {
                        let target = entry.route.child.as_deref().unwrap_or(&key.session);
                        if replies::read(sessions.as_deref(), &key, &entry.ask, Some(target)).await?.is_some() {
                            return Err(gone());
                        }
                        let mut marker = Reply::Question(Answer::Dismissed { reason: None });
                        replies::prepare(sessions.as_deref(), &key, &entry.ask, &mut marker).await?;
                        if entry.answer.is_none() && let Some(root) = &sessions {
                            posted::forget(root, &key).await;
                        }
                        Ok(())
                    }.await;
                    if let Err(error) = closed {
                        let _ = result.send(Err(error));
                        continue;
                    }
                } else if let Err(error) = replies::withdraw_permission(sessions.as_deref(), &key).await {
                    let _ = result.send(Err(error));
                    continue;
                }
                // Interrupt the waiting operation. No user decision or allowance.
                if let Some(send) = pending.remove(&key).and_then(|entry| entry.answer) {
                    let _ = send.send(Err(io::Error::new(ErrorKind::Interrupted, "Request withdrawn.")));
                }
                Some((result, Ok(())))
            }
            Command::Cancel(key, withdrawal, result) => {
                if pending.get(&key).is_some_and(|entry| entry.answer.is_none()) {
                    if matches!(withdrawal, Withdrawal::NativeClosed) {
                        let _ = result.send(Ok(()));
                        continue;
                    }
                    if let Some(root) = &sessions
                        && let Err(error) = posted::remove(root, &key).await
                    {
                        let _ = result.send(Err(error));
                        continue;
                    }
                }
                if let Some(ask) = pending.remove(&key) {
                    ask.cancel();
                }
                Some((result, Ok(())))
            }
            Command::Restored(_) | Command::Keep(_) => unreachable!("handled above"),
            Command::End(session, turn, result) => {
                pending = pending
                    .into_iter()
                    .filter_map(|(key, ask)| {
                        if key.session != session || key.turn != turn || ask.answer.is_none() {
                            return Some((key, ask));
                        }
                        ask.cancel();
                        None
                    })
                    .collect();
                Some((result, Ok(())))
            }
        };
        pending.retain(|_, entry| entry.answer.as_ref().is_none_or(|reply| !reply.is_closed()));
        let before = publish(&published, &pending);
        if let Some(waiting) = joined {
            let _ = waiting.send(());
        }
        for (key, ask) in before.iter().filter(|(key, _)| !pending.contains_key(*key)) {
            let reply = answered
                .as_ref()
                .filter(|(answered, _)| answered == key)
                .map(|(_, reply)| reply.clone());
            let _ = ended.send(Ended {
                key: key.clone(),
                ask: ask.ask.clone(),
                reply,
            });
        }
        if let Some((sender, reply)) = reply {
            let _ = sender.send(reply);
        }
    }
    if kept {
        // (Never answered: the process ends with them waiting.)
        std::mem::forget(pending);
        return;
    }
    for (_, ask) in pending {
        ask.cancel();
    }
}

/// The first appearance belongs to the ask, not to the resident or one of its observers.
async fn ask_time(sessions: Option<&Path>, key: &AskKey, question: bool) -> u64 {
    let now = crate::turn_projection::now();
    let Some(sessions) = sessions else {
        return now;
    };
    match crate::session_store::SessionStore::remember_ask_time(
        sessions.to_owned(),
        key.session.clone(),
        key.client_id(question),
        now,
    )
    .await
    {
        Ok(at) => at,
        Err(error) => {
            eprintln!("Kuvo could not keep the time of an ask: {error}");
            now
        }
    }
}

type Snapshot = Arc<BTreeMap<AskKey, PendingAsk>>;

fn publish(published: &watch::Sender<Snapshot>, pending: &BTreeMap<AskKey, Pending>) -> Snapshot {
    published.send_replace(Arc::new(
        pending
            .iter()
            .map(|(key, entry)| {
                (
                    key.clone(),
                    PendingAsk {
                        settlement: entry.settlement.clone(),
                        posted: entry.answer.is_none(),
                        route: entry.route.clone(),
                        ask: entry.ask.clone(),
                        at: entry.at,
                    },
                )
            })
            .collect(),
    ))
}

fn deliver(pending: Option<Pending>, reply: Reply) -> io::Result<()> {
    match pending.ok_or_else(gone)?.answer {
        Some(answer) => answer.send(Ok(reply)).map_err(|_| gone()),
        None => Ok(()),
    }
}

fn gone() -> io::Error {
    io::Error::new(
        ErrorKind::NotFound,
        "The agent is no longer waiting for that answer.",
    )
}

fn stopped() -> io::Error {
    io::Error::new(ErrorKind::BrokenPipe, "The coding agents are stopping.")
}

#[tokio::test]
async fn my_asks_keeps_the_asking_child_and_parent_without_changing_the_reply_target() {
    for direct in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("ses_parent");
        std::fs::create_dir(&folder).unwrap();
        kuvo_store::files::write_atomic(&folder.join("session.json"), b"{}").unwrap();
        let start = || LiveAsks::start_with(Some(temp.path().into()));
        let first = start();
        let mut child = first.for_turn("ses_parent".into(), "turn_a".into())
            .child("turn_child".into(), "ses_child".into());
        if direct { child = child.with_child_replies("ses_child".into()); }
        child.post_question(QuestionAsk {
            id: "q".into(), title: "Where?".into(), fields: vec![],
            tool_call_id: None, metadata: Default::default(),
        }).await.unwrap();
        let next = start();
        next.restored().await.unwrap();
        let opened = next.open_for("ses_parent");
        assert_eq!(opened.len(), 1);
        assert_eq!(opened, next.open_for("ses_child"));
        let target = next.pending().borrow().values().next().unwrap().reply_child();
        assert_eq!(target.as_deref(), direct.then_some("ses_child"));
        assert!(next.open_for("ses_sibling").is_empty());
        assert!(next.withdraw("ses_sibling", &opened[0].0).await.is_err());
        next.withdraw(if direct { "ses_parent" } else { "ses_child" }, &opened[0].0).await.unwrap();
        assert!(next.pending().borrow().is_empty());
    }
}
