//! Connect an adapter's running turn to its resident-owned dispatcher.

use crate::{
    live_asks::TurnAsks,
    runtime::AdapterCall,
    session::{
        Answer, AskSink, Decision, EventEnvelope, PermissionAsk, PermissionReply, Preflight,
        QuestionAsk, TurnSink, VendorState,
    },
    session_store::SessionStore,
};
use std::{
    io,
    sync::{Arc, OnceLock, atomic::{AtomicBool, Ordering}},
};
use tokio::sync::{mpsc, oneshot};

#[cfg(test)]
mod tests;

pub trait TurnPolicy: Send + Sync {
    fn refuses_path(&self, _ask: &PermissionAsk) -> bool {
        false
    }

    fn preflight(&self, ask: PermissionAsk, native_plan: bool) -> AdapterCall<'_, Preflight>;

    /// Leave the decision to the person when the current policy calls for
    /// interaction. A caller can also apply a previous decision here.
    fn permission(&self, ask: &PermissionAsk) -> AdapterCall<'_, Option<Decision>>;

    /// Only a newly remembered approval may settle an already waiting ask.
    fn recheck(&self, _ask: &PermissionAsk, _previous: usize) -> AdapterCall<'_, bool> {
        Box::pin(async { Ok(false) })
    }

    /// Approval is decided against the current policy even if the parent has since ended.
    fn verify_reply<'a>(&'a self, ask: &'a PermissionAsk) -> AdapterCall<'a, ()> {
        Box::pin(async move {
            if self.permission(ask).await? == Some(Decision::Reject) {
                Err(io::ErrorKind::PermissionDenied.into())
            } else {
                Ok(())
            }
        })
    }
    fn remember(&self, _ask: &PermissionAsk) {}
    fn held(&self) -> AdapterCall<'_, Vec<crate::permissions::Rule>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn for_role(&self, _rules: Vec<crate::permissions::Rule>) -> Option<Arc<dyn TurnPolicy>> {
        None
    }
    /// See [`AskSink::said`].
    fn said(&self) -> AdapterCall<'_, bool> {
        Box::pin(async { Ok(false) })
    }
    /// See [`AskSink::by_what_you_said`].
    fn by_what_you_said(&self, ask: PermissionAsk) -> AdapterCall<'_, Preflight> {
        self.preflight(ask, true)
    }

    /// The card you're shown for an ask the policy leaves to you: the ask as
    /// it is, unless the policy asks it as something else.
    fn card(&self, ask: PermissionAsk) -> AdapterCall<'_, PermissionAsk> {
        Box::pin(async move { Ok(ask) })
    }
}

pub struct EventWrite {
    pub event: EventEnvelope,
    committed: oneshot::Sender<io::Result<()>>,
}

impl EventWrite {
    /// Acknowledge only after any durable transcript update is complete.
    pub fn finish(self, result: io::Result<()>) {
        let _ = self.committed.send(result);
    }
}

/// Shared with the projection for just this native attempt. Holding the
/// sink itself would prevent the event channel closing when the adapter dies.
#[derive(Default)]
pub(crate) struct Submission {
    pub sent: AtomicBool,
    pub carries: AtomicBool,
    thread: OnceLock<String>,
}

pub struct ResidentSink {
    session: String,
    /// The agent whose slot its checkpoints write.
    provider: String,
    store: SessionStore,
    roster: Option<Arc<crate::roster::Roster>>,
    port: Arc<AskPort>,
    feed: Option<crate::feed::Feed>,
    subagents: Option<crate::custom_subagents::Source>,
    events: mpsc::Sender<EventWrite>,
    pub(crate) startup: OnceLock<tokio_util::sync::CancellationToken>,
    pub(crate) submission: Arc<Submission>,
    // A retry's native message ID differs from the original transcript prompt.
    // Other/steered messages retain their own native IDs.
    recovery_anchor: Option<(String, String, crate::session::Again)>,
}

impl ResidentSink {
    pub fn channel(
        session: String,
        provider: String,
        store: SessionStore,
        roster: Option<Arc<crate::roster::Roster>>,
        asks: TurnAsks,
        feed: Option<crate::feed::Feed>,
        subagents: Option<crate::custom_subagents::Source>,
        policy: Arc<dyn TurnPolicy>,
    ) -> (Arc<Self>, mpsc::Receiver<EventWrite>) {
        let (events, writes) = mpsc::channel(32);
        let sink = Self {
            session,
            provider,
            roster,
            port: Arc::new(AskPort { asks, policy, store: store.clone() }),
            store,
            feed,
            subagents,
            events,
            startup: Default::default(),
            submission: Arc::default(),
            recovery_anchor: None,
        };
        (Arc::new(sink), writes)
    }

    /// Set before handing the newly created sink to its adapter.
    pub(crate) fn anchor_recovery(sink: &mut Arc<Self>, prompt: &str, turn: &str, why: crate::session::Again) {
        Arc::get_mut(sink).expect("new turn sink").recovery_anchor =
            Some((prompt.into(), turn.into(), why));
    }

    pub(crate) fn ask_port(&self) -> Arc<dyn AskSink> {
        self.port.clone()
    }

    pub async fn retire(&self) -> io::Result<()> {
        self.port.asks.end().await
    }

    pub(crate) fn retirement(&self) -> TurnAsks {
        self.port.asks.clone()
    }
}

impl TurnSink for ResidentSink {
    fn event(&self, event: EventEnvelope) -> AdapterCall<'_, ()> {
        Box::pin(async move {
            if self.port.asks.is_ended() {
                return Err(closed());
            }
            let (committed, confirmed) = oneshot::channel();
            self.events
                .send(EventWrite { event, committed })
                .await
                .map_err(|_| closed())?;
            confirmed.await.map_err(|_| closed())?
        })
    }

    fn save_state(&self, state: VendorState) -> AdapterCall<'_, ()> {
        Box::pin(async move {
            if !self.port.asks.is_ended()
                && self
                    .store
                    .save_state(&self.session, &self.provider, state)
                    .await?
            {
                Ok(())
            } else {
                Err(closed())
            }
        })
    }

    fn save_fresh_state(&self, state: VendorState) -> AdapterCall<'_, ()> {
        Box::pin(async move {
            if !self.port.asks.is_ended()
                && self
                    .store
                    .save_fresh_state(&self.session, &self.provider, state)
                    .await?
            {
                Ok(())
            } else {
                Err(closed())
            }
        })
    }

    fn handover<'a>(
        &'a self,
        prompt: &'a str,
        fresh: bool,
    ) -> AdapterCall<'a, crate::session::Handover> {
        Box::pin(async move {
            let anchor = self.recovery_anchor.as_ref()
                .filter(|(retry, ..)| retry == prompt);
            let turn = anchor.map_or(prompt, |(_, original, _)| original.as_str());
            // Exercise Stop on the retry after a prepared start lost its process.
            #[cfg(debug_assertions)]
            if anchor.is_some() && std::env::var("KUVO_TEST_RETRY_HANDOVER").as_deref() == Ok(turn) {
                eprintln!("Waiting for Stop on the retry of {turn}");
                self.startup.get().expect("running attempt").cancelled().await;
                return Err(io::ErrorKind::Interrupted.into());
            }
            let mut handover = self.store.handover(
                &self.session,
                &self.provider,
                turn,
                fresh,
                self.roster.as_deref(),
            ).await?;
            // Only a continuation can rely on a prior turn. In particular,
            // a person's Send Again can be behind a later turn's cursor.
            handover.has_prompt &= anchor.is_some();
            if let Some(native) = handover.native.take() {
                let _ = self.submission.thread.set(native);
            }
            self.submission.carries.store(handover.carries, Ordering::Release);
            handover.process_recovery = anchor.is_some_and(|(.., why)| *why == crate::session::Again::Process);
            #[cfg(debug_assertions)]
            if std::env::var("KUVO_TEST_PAUSE_HANDOVER").as_deref() == Ok(turn) {
                eprintln!("Waiting for Stop after preparing {turn}");
                self.startup.get().expect("running attempt").cancelled().await;
            }
            Ok(handover)
        })
    }

    fn sending(&self) -> AdapterCall<'_, ()> {
        Box::pin(async move {
            if self.startup.get().is_some_and(|stop| stop.is_cancelled()) {
                return Err(io::ErrorKind::Interrupted.into());
            }
            let turn = self.port.asks.turn();
            let prompt = self.recovery_anchor.as_ref().map_or(turn, |(id, ..)| id.as_str());
            #[cfg(debug_assertions)]
            if self.recovery_anchor.is_none() && std::env::var("KUVO_TEST_LOSE_INITIAL_START").as_deref() == Ok(turn) {
                return Err(crate::session::process_lost("Process exited before the write"));
            }
            let carries = self.submission.carries.load(Ordering::Acquire);
            let start = crate::inbox::Start {
                agent: self.provider.clone(),
                thread: self.submission.thread.get().cloned(),
                handed: vec![prompt.to_owned()],
                ..Default::default()
            };
            self.store.start_handing(&self.session, turn, start, carries).await?;
            if self.startup.get().is_some_and(|stop| stop.is_cancelled()) {
                return Err(io::ErrorKind::Interrupted.into());
            }
            #[cfg(debug_assertions)]
            kuvo_store::test_stop::at("start-handing");
            #[cfg(debug_assertions)]
            if std::env::var("KUVO_TEST_RETRY_HANDOVER").as_deref() == Ok(turn) {
                // The process is known gone before the write.
                return Err(crate::session::process_lost("Process ended during startup"));
            }
            self.submission.sent.store(true, Ordering::Release);
            Ok(())
        })
    }

    fn refused(&self) {
        self.submission.sent.store(false, Ordering::Release);
    }

    fn custom_subagents(&self) -> AdapterCall<'_, crate::custom_subagents::Subagents> {
        Box::pin(async move {
            let Some(source) = &self.subagents else {
                return Ok(Default::default());
            };
            source.read().await
        })
    }

    fn subagent(&self, task: crate::subagent::Task) -> AdapterCall<'_, crate::subagent::ChildTurn> {
        Box::pin(async move {
            let child = crate::subagent::ChildTurn::start(
                self.store.clone(),
                self.feed.clone(),
                &self.session,
                self.port.asks.turn(),
                task,
            )
            .await?;
            child.attach_parent_asks(&self.port);
            Ok(child)
        })
    }

    fn resume_subagent<'a>(
        &'a self,
        id: &'a str,
        turn: String,
        background: bool,
    ) -> AdapterCall<'a, crate::subagent::ChildTurn> {
        Box::pin(async move {
            let child = crate::subagent::ResumeChild::start_for(
                self.store.clone(),
                self.feed.clone(),
                id,
                turn,
                background,
            )
            .await?;
            child.attach_parent_asks(&self.port);
            Ok(child)
        })
    }
}

pub(crate) struct AskPort {
    pub asks: TurnAsks,
    pub policy: Arc<dyn TurnPolicy>,
    pub store: SessionStore,
}
impl AskPort {
    /// The person's answer, which the tool it's for waits for: nothing of it runs meanwhile.
    async fn answered<T>(&self, call: Option<String>, answer: impl Future<Output = T>) -> T {
        let from = self.store.wait_begins(self.asks.session(), call.clone()).await;
        let answer = answer.await;
        if let Some(from) = from {
            self.store.wait_ends(self.asks.session(), from, call).await;
        }
        answer
    }

    /// Counts that the person is asked, for Settings › Permissions. The ask never waits for it.
    fn count(&self, card: PermissionAsk) {
        let Some(home) = self.store.home() else { return };
        let (store, session) = (self.store.clone(), self.asks.session().to_owned());
        tokio::spawn(async move {
            let folder = store.read(&session).await.ok().flatten().and_then(|header| header.directory().map(str::to_owned)).unwrap_or_default();
            let counted = tokio::task::spawn_blocking(move || {
                let kinds = crate::permissions::kinds(&card, std::path::Path::new(&folder));
                kuvo_store::asked::count(&home, &folder, &kinds, kuvo_os::platform::person_home().as_deref(), jiff::Zoned::now().date())
            }).await;
            if let Err(error) = counted.map_err(io::Error::other).flatten() {
                eprintln!("Kuvo could not count what an agent asked: {error}");
            }
        });
    }

    fn show_permission(&self, ask: PermissionAsk, cancellable: bool) -> AdapterCall<'_, PermissionReply> {
        Box::pin(async move {
            if self.asks.is_ended() {
                return Ok(PermissionReply::denied(None));
            }
            if self.policy.refuses_path(&ask) {
                return Ok(PermissionReply::denied(Some(kuvo_os::given_path::REFUSAL.into())));
            }
            let mut approvals = None;
            match self.asks.replay_permission(&ask).await {
                Ok(Some(reply)) => {
                    // The saved permission was checked before it was accepted. A
                    // current explicit block still takes precedence on recovery.
                    if reply.decision == Decision::Reject {
                        return Ok(reply);
                    }
                    if self.asks.is_ended() {
                        return Ok(PermissionReply::denied(None));
                    }
                    let card = self.policy.card(ask).await?;
                    match self.policy.verify_reply(&card).await {
                        Ok(()) => {}
                        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                            return Ok(PermissionReply::denied(None));
                        }
                        Err(error) => return Err(error),
                    }
                    if self.asks.is_ended() {
                        return Ok(PermissionReply::denied(None));
                    }
                    if reply.decision == Decision::Always {
                        self.policy.remember(&card);
                    }
                    return Ok(reply);
                }
                Ok(None) => {
                    let mut watch = self.asks.watch_approvals();
                    let previous = watch.borrow_and_update().len();
                    approvals = Some((watch, previous));
                    if let Some(decision) = self.policy.permission(&ask).await? {
                        let reply = if self.asks.is_ended() {
                            PermissionReply::denied(None)
                        } else {
                            PermissionReply::new(decision)
                        };
                        crate::turn_facts::decided(self.asks.session(), reply.decision, false);
                        return Ok(reply);
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => return Err(error),
                // An unreadable answer must not silently become an automatic
                // decision. Keep the ask waiting without overwriting its record.
                Err(_) => {}
            }
            let card = self.policy.card(ask.clone()).await?;
            self.count(card.clone());
            let asked = std::time::Instant::now();
            let (waiting, joined) = oneshot::channel();
            let answer = self.asks.permission_with_policy(card, self.policy.clone(), waiting, cancellable);
            tokio::pin!(answer);
            // Always remembers the approval before scanning pending asks. If it missed
            // this call, its approval is visible once the ask has joined that set.
            let recheck = async {
                if joined.await.is_ok()
                    && let Some((watch, previous)) = approvals
                    && watch.has_changed().unwrap_or(false)
                    && self.policy.recheck(&ask, previous).await.unwrap_or(false)
                    && watch.same_channel(&self.asks.watch_approvals())
                {
                    let _ = self.asks.allow_once(&ask.id).await;
                }
            };
            let reply = self.answered(ask.tool_call_id.clone(), async {
                tokio::select! {
                    biased;
                    reply = &mut answer => reply,
                    () = recheck => answer.await,
                }
            }).await;
            crate::turn_facts::asked(
                self.asks.session(),
                kuvo_telemetry::catalog::AskKind::Permission,
                asked,
                reply.is_ok(),
            );
            if let Ok(reply) = &reply {
                crate::turn_facts::decided(self.asks.session(), reply.decision, true);
            }
            reply
        })
    }
}
impl AskSink for AskPort {
    fn for_caller(&self, caller: &str) -> Option<Arc<dyn AskSink>> {
        Some(Arc::new(Self {
            asks: self.asks.clone().with_caller(caller.to_owned()),
            policy: self.policy.clone(),
            store: self.store.clone(),
        }))
    }
    fn for_role(&self, rules: Vec<crate::permissions::Rule>) -> Option<Arc<dyn AskSink>> {
        Some(Arc::new(Self {
            asks: self.asks.clone(),
            policy: self.policy.for_role(rules)?,
            store: self.store.clone(),
        }))
    }
    fn after_turn(&self) -> Option<Arc<dyn AskSink>> {
        Some(Arc::new(AfterTurn(Some(self.policy.clone()))))
    }
    fn held(&self) -> AdapterCall<'_, Vec<crate::permissions::Rule>> {
        self.policy.held()
    }
    fn said(&self) -> AdapterCall<'_, bool> {
        self.policy.said()
    }
    fn by_what_you_said(&self, ask: PermissionAsk) -> AdapterCall<'_, Preflight> {
        if self.asks.is_ended() {
            Box::pin(async { Ok(Preflight::Deny) })
        } else {
            self.policy.by_what_you_said(ask)
        }
    }
    fn preflight(&self, ask: PermissionAsk, native_plan: bool) -> AdapterCall<'_, Preflight> {
        if self.asks.is_ended() {
            Box::pin(async { Ok(Preflight::Deny) })
        } else {
            self.policy.preflight(ask, native_plan)
        }
    }

    fn permission(&self, ask: PermissionAsk) -> AdapterCall<'_, PermissionReply> {
        self.show_permission(ask, true)
    }
    fn permission_needing_decision(&self, ask: PermissionAsk) -> AdapterCall<'_, PermissionReply> {
        self.show_permission(ask, false)
    }

    fn post_question(&self, ask: QuestionAsk) -> AdapterCall<'_, Answer> {
        Box::pin(self.asks.post_question(ask))
    }

    fn question(&self, ask: QuestionAsk) -> AdapterCall<'_, Answer> {
        Box::pin(async move {
            let asked = std::time::Instant::now();
            let answer = self.answered(ask.tool_call_id.clone(), self.asks.question(ask)).await;
            crate::turn_facts::asked(
                self.asks.session(),
                kuvo_telemetry::catalog::AskKind::Question,
                asked,
                answer.is_ok(),
            );
            answer
        })
    }

    fn waits_for_an_answer(&self) -> bool {
        self.asks.any_pending()
    }
    fn wait_for_pending_ask<'a>(&'a self, id: &'a str) -> AdapterCall<'a, ()> {
        Box::pin(self.asks.wait_for_pending(id))
    }
    fn cancel_ask<'a>(&'a self, id: &'a str) -> AdapterCall<'a, ()> {
        Box::pin(self.asks.cancel(id))
    }
    fn native_closed<'a>(&'a self, id: &'a str) -> AdapterCall<'a, ()> {
        Box::pin(self.asks.native_closed(id))
    }

    fn cancel_asks(&self) -> AdapterCall<'_, ()> {
        Box::pin(self.asks.cancel_all())
    }
}
/// A turn's rules once it's over: nothing is asked, so what they'd ask about is refused. With
/// no turn before it here (an agent taken up from an earlier start), nothing overrides its own.
struct AfterTurn(Option<Arc<dyn TurnPolicy>>);

/// What an agent's hooks go by between turns when no turn ran here before them.
pub(crate) fn no_turn_yet() -> Arc<dyn AskSink> {
    Arc::new(AfterTurn(None))
}

impl AskSink for AfterTurn {
    fn for_role(&self, rules: Vec<crate::permissions::Rule>) -> Option<Arc<dyn AskSink>> {
        Some(Arc::new(Self(Some(self.0.as_ref()?.for_role(rules)?))))
    }
    fn preflight(&self, ask: PermissionAsk, native_plan: bool) -> AdapterCall<'_, Preflight> {
        Box::pin(async move {
            let Some(policy) = &self.0 else {
                return Ok(Preflight::NoOverride);
            };
            Ok(match policy.preflight(ask, native_plan).await? {
                Preflight::Ask => Preflight::Deny,
                verdict => verdict,
            })
        })
    }
    fn permission(&self, _: PermissionAsk) -> AdapterCall<'_, PermissionReply> {
        Box::pin(async { Ok(PermissionReply::denied(None)) })
    }
    fn question(&self, _: QuestionAsk) -> AdapterCall<'_, Answer> {
        Box::pin(async { Ok(Answer::Dismissed { reason: None }) })
    }
    fn wait_for_pending_ask<'a>(&'a self, _: &'a str) -> AdapterCall<'a, ()> {
        // No interactive requests are shown between turns.
        Box::pin(std::future::pending())
    }
    fn cancel_ask<'a>(&'a self, _: &'a str) -> AdapterCall<'a, ()> {
        Box::pin(async { Ok(()) })
    }
}

impl AskSink for ResidentSink {
    fn for_caller(&self, caller: &str) -> Option<Arc<dyn AskSink>> {
        self.port.for_caller(caller)
    }
    fn for_role(&self, rules: Vec<crate::permissions::Rule>) -> Option<Arc<dyn AskSink>> {
        self.port.for_role(rules)
    }
    fn after_turn(&self) -> Option<Arc<dyn AskSink>> {
        self.port.after_turn()
    }
    fn held(&self) -> AdapterCall<'_, Vec<crate::permissions::Rule>> {
        self.port.held()
    }
    fn said(&self) -> AdapterCall<'_, bool> {
        self.port.said()
    }
    fn by_what_you_said(&self, ask: PermissionAsk) -> AdapterCall<'_, Preflight> {
        self.port.by_what_you_said(ask)
    }
    fn preflight(&self, ask: PermissionAsk, native_plan: bool) -> AdapterCall<'_, Preflight> {
        self.port.preflight(ask, native_plan)
    }
    fn permission(&self, ask: PermissionAsk) -> AdapterCall<'_, PermissionReply> {
        self.port.permission(ask)
    }
    fn permission_needing_decision(&self, ask: PermissionAsk) -> AdapterCall<'_, PermissionReply> {
        self.port.permission_needing_decision(ask)
    }
    fn post_question(&self, ask: QuestionAsk) -> AdapterCall<'_, Answer> {
        Box::pin(self.port.post_question(ask))
    }

    fn question(&self, ask: QuestionAsk) -> AdapterCall<'_, Answer> {
        self.port.question(ask)
    }
    fn wait_for_pending_ask<'a>(&'a self, id: &'a str) -> AdapterCall<'a, ()> {
        self.port.wait_for_pending_ask(id)
    }
    fn cancel_ask<'a>(&'a self, id: &'a str) -> AdapterCall<'a, ()> {
        self.port.cancel_ask(id)
    }
    fn native_closed<'a>(&'a self, id: &'a str) -> AdapterCall<'a, ()> {
        self.port.native_closed(id)
    }
    fn cancel_asks(&self) -> AdapterCall<'_, ()> {
        self.port.cancel_asks()
    }
}

fn closed() -> io::Error {
    io::Error::new(
        io::ErrorKind::BrokenPipe,
        "The coding-agent turn is no longer open.",
    )
}
