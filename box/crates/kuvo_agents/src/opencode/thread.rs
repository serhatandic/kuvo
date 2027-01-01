//! An OpenCode conversation on its server: one of its sessions (with the conversation's own ID
//! where it's new), told what to do with prompts, and heard through the server's events. A message
//! sent while it works goes to it at once (`delivery: steer`): OpenCode hears it at its next step,
//! without stopping the tool it runs.

use std::{
    collections::{HashMap, HashSet},
    io,
    path::{Path, PathBuf},
    sync::{
        Arc, Weak,
        atomic::{AtomicU8, Ordering},
    },
    time::Duration,
};

use base64::Engine as _;
use reqwest::Method;
use serde_json::{Map, Value, json};
use tokio::{sync::{Mutex, broadcast, mpsc, oneshot}, time::Instant};

use crate::{
    accounts::AgentKind,
    permissions::{Effect, Rule},
    project_starts::opencode_start::{OpenCodeStart, opencode_start},
    runtime::AdapterCall,
    session::{
        ActiveTurn, Answer, AskSink, Decision, Delivery, EventEnvelope, Field, FieldKind,
        FormOption, MessageRead, ModelRef, Outcome, PermissionAsk, PermissionReply, Preflight, Prompt,
        QuestionAsk, Steer, SteerReceipt, Thread, TurnError, TurnEvent, TurnInput, TurnKind,
        TurnResult, TurnSink, VendorState,
    },
    subagent::{ChildTurn, Messages, Task},
};

use super::{
    asks::{self, Asking, Ledger},
    carried::{Carried, Under},
    events::{Ended, Projection, model_ref},
    own_runs::OwnRuns,
    rewind::{self, LEGACY_SESSION, SESSION},
    server::{self, Event, Kind, Server, ThreadUse, Use},
    shell_output::{Followers, Printed},
    shells::Shells,
};

const INSTRUCTIONS: &str = "opencodeInstructions";
/// Whether it was last on the server for held projects.
const HELD: &str = "opencodeHeld";
/// Told to stop, it's taken as stopped if it doesn't say it has by then.
const STOP: Duration = Duration::from_secs(10);
const RECOVERY_LIMIT: Duration = Duration::from_secs(180);
/// How long it's asked, as its turn ends, whether it has a message.
const ASKS_ITS_INBOX: Duration = Duration::from_secs(3);
const COLD_RECEIPT_TRIES: u8 = 3;

/// The model the agent picks itself: none is set for it.
const DEFAULT_MODEL: &str = "default";

#[derive(Clone)]
pub(super) struct Conversation(Arc<Inner>);

/// A server conversations are on, and what follows the runs it begins by itself.
#[derive(Clone)]
pub(super) struct Place {
    pub server: Server,
    pub own: Arc<OwnRuns>,
}

/// A conversation on one of its places.
struct At {
    place: Place,
    /// Commands it left running there, with what became of them.
    commands: Arc<Shells>,
}

struct Inner {
    shared: Arc<At>,
    /// Where it is while its project is held (`super::held`).
    held: Option<Arc<At>>,
    /// Which of them it's on: it moves only between turns, with nothing of it at work.
    at: std::sync::Mutex<Arc<At>>,
    session: String,
    directory: PathBuf,
    state: Mutex<VendorState>,
    kept_open: Mutex<Option<ThreadUse>>,
    active: Mutex<Weak<Live>>,
    after: AfterTurn,
    carried: Arc<Carried>,
    /// What it asked, each answered once whichever turn heard it.
    asks: Ledger,
    /// Cold recovery may need one native read. Don't repeatedly start an idle server
    /// for a message whose outcome remains unknown.
    read_receipt_attempts: AtomicU8,
}

/// What's done with the server after each turn that ran (its models kept, say).
pub(super) type AfterTurn =
    Box<dyn Fn(&Use) -> futures_util::future::BoxFuture<'static, ()> + Send + Sync>;

impl Conversation {
    pub async fn release(&self) {
        for at in [Some(&self.0.shared), self.0.held.as_ref()].into_iter().flatten() {
            at.commands.close();
        }
        drop(self.0.kept_open.lock().await.take());
    }

    /// Its native session, once opened.
    pub(super) async fn native(&self) -> Option<String> {
        self.0
            .state
            .lock()
            .await
            .get(SESSION)
            .and_then(Value::as_str)
            .map(str::to_owned)
    }

    pub fn keeps_working(&self) -> bool {
        self.0.at().commands.keeps_working()
    }

    pub fn leave_shells(&self) {
        self.0.at().commands.hand_over();
    }

    pub async fn take_shell(&self, left: super::shells::Left) -> io::Result<()> {
        let at = self.0.at();
        let server = &at.place.server;
        if self.0.kept().await.as_deref() != Some(&left.native) || !server.adopted().await? {
            left.remove(server.root());
            return Ok(());
        }
        let Some(used) = server.use_running().await else {
            left.remove(server.root());
            return Ok(());
        };
        if used.record.identity() != left.server {
            left.remove(server.root());
            return Ok(());
        }
        let mut kept = self.0.kept_open.lock().await;
        if kept.is_none() { *kept = Some(used.keep_thread().await); }
        at.commands.resume(&used.caller(), left);
        Ok(())
    }

    pub fn new(
        server: Server,
        context: crate::session::SessionContext,
        after: AfterTurn,
        carried: Arc<Carried>,
        own: Arc<OwnRuns>,
    ) -> Self {
        Self::on(Place { server, own }, None, context, after, carried)
    }

    /// `held`: where it is while its project is held.
    pub fn on(
        shared: Place,
        held: Option<Place>,
        context: crate::session::SessionContext,
        after: AfterTurn,
        carried: Arc<Carried>,
    ) -> Self {
        let at = |place: Place| Arc::new(At {
            commands: Shells::new(
                place.server.clone(),
                &context.session_id,
                context.directory.clone(),
                context.background.clone(),
                context.completion_inbox.clone(),
                place.own.clone(),
            ),
            place,
        });
        let (shared, held) = (at(shared), held.map(at));
        let last = held.clone().filter(|_| context.state.get(HELD) == Some(&Value::Bool(true)));
        Self(Arc::new(Inner {
            at: std::sync::Mutex::new(last.unwrap_or_else(|| shared.clone())),
            shared,
            held,
            session: context.session_id,
            directory: context.directory,
            state: Mutex::new(context.state),
            kept_open: Mutex::new(None),
            active: Mutex::new(Weak::new()),
            after,
            carried,
            asks: Ledger::default(),
            read_receipt_attempts: AtomicU8::new(0),
        }))
    }
}

/// A reversible event boundary before the resident checkpoints every native child.
pub(super) struct Frozen {
    decision: Option<oneshot::Sender<bool>>,
    detached: oneshot::Receiver<io::Result<()>>,
}
impl Frozen {
    pub async fn commit(mut self) -> io::Result<()> {
        if let Some(decision) = self.decision.take() {
            let _ = decision.send(true);
        }
        (&mut self.detached)
            .await
            .map_err(|_| io::Error::other("OpenCode stopped before saving its subagents."))?
    }
}
impl Drop for Frozen {
    fn drop(&mut self) {
        if let Some(decision) = self.decision.take() {
            let _ = decision.send(false);
        }
    }
}
impl Conversation {
    pub async fn freeze(&self) -> Option<Frozen> {
        let active = self.0.active.lock().await.upgrade()?;
        let (ready, boundary) = oneshot::channel();
        let (decision, decided) = oneshot::channel();
        let (done, detached) = oneshot::channel();
        let guard = Frozen {
            decision: Some(decision),
            detached,
        };
        active
            .control
            .send(Control::Freeze {
                ready,
                decided,
                done,
            })
            .ok()?;
        boundary.await.ok()?;
        Some(guard)
    }
}

impl Thread for Conversation {
    fn start(
        &self,
        input: TurnInput,
        sink: Arc<dyn TurnSink>,
    ) -> AdapterCall<'_, Arc<dyn ActiveTurn>> {
        Box::pin(async move { self.0.clone().start(input, sink).await })
    }

    fn stop_child<'a>(&'a self, child: &'a str) -> AdapterCall<'a, bool> {
        Box::pin(async move {
            let Some(active) = self.0.active.lock().await.upgrade() else {
                return Ok(false);
            };
            let (reply, answer) = oneshot::channel();
            if active
                .control
                .send(Control::StopChild(child.into(), reply))
                .is_err()
            {
                return Ok(false);
            }
            answer.await.unwrap_or(Ok(false))
        })
    }

    fn discard_own(&self) -> AdapterCall<'_, bool> {
        Box::pin(async move {
            Ok(match self.0.kept().await {
                Some(native) => self.0.at().place.own.discard(&native).await,
                None => false,
            })
        })
    }

    fn takes_steers(&self) -> bool {
        true
    }

    fn says_what_it_has(&self) -> bool {
        true
    }

    fn has_message<'a>(&'a self, id: &'a str) -> AdapterCall<'a, Option<bool>> {
        Box::pin(async move {
            let Some(native) = self.0.kept().await else {
                return Ok(Some(false));
            };
            let used = self.0.reads_on().await?.use_it().await?;
            // (One it doesn't have can go again under its ID: if it comes after all, OpenCode
            // answers the second with the first, `SessionInbox.reconcile`.)
            has(&used.caller(), &self.0.directory, &native, id).await.map(Some)
        })
    }

    fn resolve_steer(&self, receipt: SteerReceipt) -> AdapterCall<'_, Option<bool>> {
        Box::pin(async move {
            if receipt.thread.is_empty() {
                return Ok(None);
            }
            let server = self.0.reads_on().await?;
            let used = match server.observe().await {
                Some(used) => used,
                None => {
                    // Allow bounded retries of a failed cold start, but don't
                    // restart an idle server repeatedly after a successful read.
                    if self
                        .0
                        .read_receipt_attempts
                        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |attempts| {
                            (attempts < COLD_RECEIPT_TRIES).then_some(attempts + 1)
                        })
                        .is_err()
                    {
                        return Ok(None);
                    }
                    let used = server.use_it().await?;
                    self.0
                        .read_receipt_attempts
                        .store(COLD_RECEIPT_TRIES, Ordering::Relaxed);
                    used
                }
            };
            // OpenCode's durable inbox is checked before its transcript, since
            // an admitted input can move from the former into the latter.
            Ok(confirmed(&used.caller(), &self.0.directory, &receipt)
                .await
                .then_some(true))
        })
    }
}

impl Inner {
    fn listener(&self, used: Use, turn: &Arc<Live>, at: &At, model: ModelRef, sink: Arc<dyn TurnSink>) -> Listener {
        Listener {
            after: (self.after)(&used),
            commands: Some(at.commands.clone()),
            ..Listener::new(used, turn, self.session.clone(), self.carried.clone(), model, sink, self.asks.clone())
        }
    }

    fn at(&self) -> Arc<At> {
        self.at.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone()
    }

    /// The server that's asked what the conversation has: any of them says, so never one that would
    /// open a held project for it.
    async fn reads_on(&self) -> io::Result<Server> {
        let at = self.at();
        Ok(at.place.server.for_folder(&self.directory, Some(&self.session)).await?.clone())
    }

    /// Where its next turn runs, moved there first: what its project would start by itself waits for
    /// the person's yes or its own Full Access, asked about anew each turn. Another conversation in the
    /// same folder is where its own mode has it. Work it left where it is keeps it there until
    /// that's done. With what's handed over of a held project.
    async fn place(&self) -> io::Result<(Arc<At>, OpenCodeStart)> {
        let mut at = self.at();
        let Some(held) = &self.held else { return Ok((at, OpenCodeStart::default())) };
        let home = kuvo_store::home::Home::new(at.place.server.root().to_owned())?;
        let view = crate::project_starts::view_at_turn(&home, &self.directory, &self.session).await?;
        let next = if view.holds(AgentKind::OpenCode) { held } else { &self.shared };
        if !Arc::ptr_eq(&at, next) && !at.commands.keeps_working() && !self.works_on(&at.place.server).await {
            drop(self.kept_open.lock().await.take());
            *self.at.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = next.clone();
            at = next.clone();
        }
        let start = match Arc::ptr_eq(&at, held) {
            true => tokio::task::spawn_blocking(move || opencode_start(&view.found)).await?,
            false => {
                self.shared.place.server.opens(&self.directory, view).await?;
                OpenCodeStart::default()
            }
        };
        Ok((at, start))
    }

    /// Whether OpenCode is at work with it on `server`; so too where it doesn't say.
    async fn works_on(&self, server: &Server) -> bool {
        let Some(native) = self.kept().await else { return false };
        let Some(used) = server.use_running().await else { return false };
        match used.call(Method::GET, "api/session/active", None, None).await {
            Ok(active) => active_id(&active["data"], &native) != Some(false),
            Err(_) => true,
        }
    }

    /// Which server it's on, kept for when it's opened again.
    async fn note_place(&self, at: &Arc<At>, sink: &Arc<dyn TurnSink>) -> io::Result<()> {
        let held = self.held.as_ref().is_some_and(|held| Arc::ptr_eq(at, held));
        let mut state = self.state.lock().await;
        if held == state.contains_key(HELD) {
            return Ok(());
        }
        match held {
            true => drop(state.insert(HELD.into(), true.into())),
            false => drop(state.remove(HELD)),
        }
        sink.save_state(state.clone()).await
    }

    async fn start(
        self: Arc<Self>,
        mut input: TurnInput,
        sink: Arc<dyn TurnSink>,
    ) -> io::Result<Arc<dyn ActiveTurn>> {
        match &input.kind {
            TurnKind::AgentStarted => return self.take_own(input, sink).await,
            TurnKind::Recover { note } => {
                let note = note.clone();
                return self.take_up(input, &note, sink).await;
            }
            TurnKind::Prompt(_) | TurnKind::Compact { .. } => {}
        }
        // (Its subagents as the project's settings have them: in the server's own settings.)
        let custom = sink.custom_subagents().await?;
        let agents = custom.opencode().get("agents").cloned();
        let (at, project) = self.place().await?;
        let used = at.place.server.use_with(agents, input.start_cancel.clone()).await?;
        {
            let mut kept_open = self.kept_open.lock().await;
            if kept_open.is_none() {
                *kept_open = Some(used.keep_thread().await);
            }
        }
        let is_held = self.held.as_ref().is_some_and(|held| Arc::ptr_eq(&at, held));
        if is_held {
            // (Before its folder is opened there.)
            let (home, directory) = (at.place.server.root().to_owned(), self.directory.clone());
            tokio::task::spawn_blocking(move || super::held::hand_over(&home, &directory, &project.parts)).await??;
            if !project.instructions.is_empty() {
                input.instructions = format!("{}\n\n{}", input.instructions, project.instructions).trim_start().to_owned();
            }
        }
        // (Heard from before it's asked, so nothing it says is missed.)
        let events = used.listen().await?;
        let (native, fresh) = self.native(&used, &input.model, &sink).await?;
        self.note_place(&at, &sink).await?;
        self.prepare(&used, &native, &input, &sink.held().await?).await?;
        let (control, controls) = mpsc::unbounded_channel();
        let turn = Arc::new(Live {
            caller: used.caller(),
            native: native.clone(),
            directory: self.directory.clone(),
            control,
            own: Some(at.place.own.clone()),
        });
        *self.active.lock().await = Arc::downgrade(&turn);
        at.place.own.listens(&native, turn.control.clone());
        let mut listener = self.listener(used, &turn, &at, input.model.clone(), sink.clone());
        listener.compact = matches!(input.kind, TurnKind::Compact { .. });
        let first = match &input.kind {
            TurnKind::Compact { .. } => format!("msg_kuvo{}", uuid::Uuid::new_v4().simple()),
            TurnKind::Prompt(prompt) => prompt.id.clone(),
            TurnKind::Recover { .. } | TurnKind::AgentStarted => unreachable!(),
        };
        let sent = self
            .send_first(&input, &sink, &turn, &mut listener, &native, &first, fresh, is_held)
            .await;
        if let Err(error) = sent {
            self.carried.ended(&self.session);
            if listener._used.process_gone().await {
                return Err(crate::session::process_lost(error));
            }
            return Err(error);
        }
        listener.first = first;
        tokio::spawn(listener.run(events, controls));
        Ok(turn)
    }

    /// Its first message (or summary) handed to it.
    #[allow(clippy::too_many_arguments)]
    async fn send_first(
        &self,
        input: &TurnInput,
        sink: &Arc<dyn TurnSink>,
        turn: &Live,
        listener: &mut Listener,
        native: &str,
        first: &str,
        fresh: bool,
        held: bool,
    ) -> io::Result<()> {
        // The server can outlive this resident, even without an orderly handover.
        let carry = || self.carried.begin(Under {
            session: self.session.clone(),
            turn: input.id.clone(),
            native: native.to_owned(),
            directory: self.directory.to_string_lossy().into_owned(),
            held,
            first: first.to_owned(),
            sent: vec![first.to_owned()],
            compact: matches!(input.kind, TurnKind::Compact { .. }),
            children: vec![],
        });
        match &input.kind {
            TurnKind::Compact { .. } => {
                let id = first;
                carry().await?;
                listener.note_sent(id);
                sink.event(envelope(TurnEvent::CompactionStarted)).await?;
                turn.caller
                    .call(
                        Method::POST,
                        &format!("api/session/{native}/compact"),
                        Some(&json!({"id": id, "delivery": "steer"})),
                        Some(&self.directory),
                    )
                    .await
                    .map_err(io::Error::from)?;
            }
            TurnKind::Prompt(prompt) => {
                let mut prompt = prompt.clone();
                sink.handover(&prompt.id, fresh).await?.apply(&mut prompt);
                // One native request ID, also the one saved for this attempt's replay.
                if input.id != first {
                    let mut state = self.state.lock().await;
                    // The interrupted original may have been accepted even if the later
                    // recovery starts with a fresh prompt ID. Keep the earliest native
                    // candidate first so rewind removes all attempts of this logical turn.
                    if prompt.id != input.id {
                        rewind::remember_original(&mut state, &input.id);
                    }
                    rewind::remember_attempt(&mut state, &input.id, first);
                    sink.save_state(state.clone()).await?;
                }
                prompt.id = first.to_owned();
                sink.sending().await?;
                if let Err(error) = carry().await {
                    sink.refused();
                    return Err(error);
                }
                listener.note_sent(&prompt.id);
                match turn.send(&prompt).await {
                    Ok(true) => { listener.admitted.insert(prompt.id); }
                    Ok(false) => {}
                    Err(error) => {
                        // Timeouts, conflicts and server failures can leave a
                        // prompt in the native inbox even without a receipt.
                        if error.status.is_some_and(|status|
                            (400..500).contains(&status) && !matches!(status, 408 | 409))
                        {
                            sink.refused();
                        }
                        return Err(error.into());
                    }
                }
            }
            TurnKind::Recover { .. } | TurnKind::AgentStarted => {}
        }
        Ok(())
    }

    /// A run OpenCode began by itself, followed from its beginning as any turn is. Nothing is sent
    /// to it, and its model, its rules and what it was told stay as it began with them.
    async fn take_own(
        self: Arc<Self>,
        input: TurnInput,
        sink: Arc<dyn TurnSink>,
    ) -> io::Result<Arc<dyn ActiveTurn>> {
        let gone = || io::Error::other("The turn OpenCode began by itself is over.");
        let native = self.kept().await.ok_or_else(gone)?;
        let at = self.at();
        if input.start_cancel.is_cancelled() {
            at.place.own.discard(&native).await;
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "OpenCode's turn was stopped.",
            ));
        }
        // (Never started for it: only the server that runs it has it.)
        let Some(used) = at.place.server.use_running().await else {
            at.place.own.discard(&native).await;
            return Err(gone());
        };
        {
            let mut kept_open = self.kept_open.lock().await;
            if kept_open.is_none() {
                *kept_open = Some(used.keep_thread().await);
            }
        }
        let (control, controls) = mpsc::unbounded_channel();
        let run = at.place.own.take(&native, control.clone()).ok_or_else(gone)?;
        let turn = Arc::new(Live {
            caller: used.caller(),
            native: native.clone(),
            directory: self.directory.clone(),
            control,
            own: None,
        });
        *self.active.lock().await = Arc::downgrade(&turn);
        // (Its row's place in OpenCode's transcript, for going back to before it.)
        let saved = {
            let mut state = self.state.lock().await;
            rewind::remember_attempt(&mut state, &input.id, &run.report);
            sink.save_state(state.clone()).await
        };
        if let Err(error) = saved {
            // (Nothing would show what it does.)
            let _ = turn.interrupt_native(&native).await;
            return Err(error);
        }
        if let Err(error) = self.carried.begin(Under {
            session: self.session.clone(),
            turn: input.id.clone(),
            native: native.clone(),
            directory: self.directory.to_string_lossy().into_owned(),
            held: self.held.as_ref().is_some_and(|held| Arc::ptr_eq(&at, held)),
            first: run.report.clone(),
            sent: vec![run.report.clone()],
            compact: false,
            children: vec![],
        }).await {
            let _ = turn.interrupt_native(&native).await;
            return Err(error);
        }
        let mut listener = self.listener(used, &turn, &at, input.model.clone(), sink);
        listener.delivered.insert(run.report.clone());
        listener.sent.push(run.report.clone());
        listener.first = run.report;
        tokio::spawn(listener.run(run.events, controls));
        Ok(turn)
    }

    /// The session OpenCode has it as, if it has one yet.
    async fn kept(&self) -> Option<String> {
        let state = self.state.lock().await;
        let native = state.get(SESSION).or_else(|| state.get(LEGACY_SESSION))?;
        native.as_str().map(str::to_owned)
    }

    /// A turn the resident before this one left under way: what OpenCode has of it so far told
    /// again from its start (the resident writes the same rows over its own), then heard on as it
    /// goes; what it was asking asked again, with the same asks.
    async fn take_up(
        self: Arc<Self>,
        input: TurnInput,
        note: &crate::hold::TurnNote,
        sink: Arc<dyn TurnSink>,
    ) -> io::Result<Arc<dyn ActiveTurn>> {
        let mut under = Under::of(note)
            .ok_or_else(|| io::Error::other("OpenCode's turn note is incomplete."))?;
        // (Where it runs. Its server gone, what it has is read where its project may be opened.)
        let noted = self.held.as_ref().filter(|_| under.held).unwrap_or(&self.shared);
        let gone = noted.place.server.running().await.is_none();
        let at = match &self.held {
            Some(held) if gone && noted.place.server.for_folder(&self.directory, Some(&self.session)).await?.held().is_none() => held.clone(),
            _ => noted.clone(),
        };
        under.held = self.held.as_ref().is_some_and(|held| Arc::ptr_eq(&at, held));
        *self.at.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = at.clone();
        let used = at.place.server.use_it().await?;
        let events = used.listen().await?;
        let native = under.native.clone();
        let (control, controls) = mpsc::unbounded_channel();
        let turn = Arc::new(Live {
            caller: used.caller(),
            native: native.clone(),
            directory: self.directory.clone(),
            control,
            own: Some(at.place.own.clone()),
        });
        *self.active.lock().await = Arc::downgrade(&turn);
        at.place.own.listens(&native, turn.control.clone());
        let mut listener = self.listener(used, &turn, &at, input.model.clone(), sink);
        self.carried.moved(&self.session, under.held).await?;
        listener.sent = under.sent;
        listener.first = under.first;
        listener.compact = under.compact;
        listener.saved_children = under.children;
        listener.hint();
        tokio::spawn(listener.run(events, controls));
        Ok(turn)
    }

    /// Its session: the one it has, else a new one with the conversation's ID (or OpenCode's own,
    /// where that one is taken). Whether it's new.
    async fn native(
        &self,
        used: &Use,
        model: &ModelRef,
        sink: &Arc<dyn TurnSink>,
    ) -> io::Result<(String, bool)> {
        let mut state = self.state.lock().await;
        let kept = state
            .get(SESSION)
            .or_else(|| state.get(LEGACY_SESSION))
            .and_then(Value::as_str)
            .map(str::to_owned);
        if let Some(native) = kept.clone() {
            match used
                .call(
                    Method::GET,
                    &format!("api/session/{native}"),
                    None,
                    Some(&self.directory),
                )
                .await
            {
                Ok(info) => {
                    if rewind::apply(
                        &mut state,
                        &native,
                        &info["data"],
                        used,
                        &self.directory,
                        sink.as_ref(),
                    )
                    .await?
                    {
                        if state.get(SESSION).and_then(Value::as_str) != Some(&native) {
                            state.insert(SESSION.into(), native.clone().into());
                            sink.save_state(state.clone()).await?;
                        }
                        return Ok((native, false));
                    }
                }
                Err(failure) if failure.status == Some(404) => {
                    let fresh = VendorState::new();
                    sink.save_fresh_state(fresh.clone()).await?;
                    *state = fresh;
                }
                Err(failure) => return Err(failure.into()),
            }
        }
        // (Untitled: OpenCode titles it, as the conversation's title.)
        let mut body = json!({
            "location": {"directory": self.directory},
            "agent": "build",
            "metadata": {"kuvo": {"session": self.session}},
        });
        if let Some(model) = chosen(model) {
            body["model"] = model;
        }
        if let Some(offer) = used.server().tool_offer(&self.session).await
            && !offer.withheld.is_empty()
        {
            body["permissions"] = tool_rules(&[], &offer.withheld).into();
        }
        if kept.as_deref() != Some(&self.session) {
            body["id"] = self.session.clone().into();
        }
        let made = match used
            .call(
                Method::POST,
                "api/session",
                Some(&body),
                Some(&self.directory),
            )
            .await
        {
            Ok(made) => made,
            // (Its ID taken by one of OpenCode's own: one OpenCode names.)
            Err(_) if body.get("id").is_some() => {
                body.as_object_mut().map(|body| body.remove("id"));
                used.call(
                    Method::POST,
                    "api/session",
                    Some(&body),
                    Some(&self.directory),
                )
                .await?
            }
            Err(failure) => return Err(failure.into()),
        };
        let native = made["data"]["id"]
            .as_str()
            .ok_or_else(|| io::Error::other("OpenCode didn't start a session."))?
            .to_owned();
        state.insert(SESSION.into(), native.clone().into());
        state.remove(LEGACY_SESSION);
        state.remove(INSTRUCTIONS);
        sink.save_fresh_state(state.clone()).await?;
        Ok((native, true))
    }

    /// What it runs with: the model picked (with its effort), building (never its plan mode), and
    /// the app's instructions where they changed.
    async fn prepare(&self, used: &Use, native: &str, input: &TurnInput, held: &[Rule]) -> io::Result<()> {
        let at = format!("api/session/{native}");
        let info = used
            .call(Method::GET, &at, None, Some(&self.directory))
            .await?;
        let info = &info["data"];
        if let Some(model) = chosen(&input.model)
            && model_ref(&info["model"]).map(|now| (now.provider, now.id, now.variant))
                != model_ref(&model).map(|wanted| (wanted.provider, wanted.id, wanted.variant))
        {
            used.call(
                Method::POST,
                &format!("{at}/model"),
                Some(&json!({"model": model})),
                Some(&self.directory),
            )
            .await?;
        }
        // Kuvo's tools it's offered, as the box decides for the session its calls name (a session
        // made before, or whose conversation became a bot's, is set again here), and what else it
        // asks about.
        let offer = used.server().tool_offer(native).await;
        let now = info["permissions"].as_array().map_or(&[][..], Vec::as_slice);
        let rules = asks_too(now, offer.as_ref().map(|offer| &offer.withheld[..]), held);
        if now != rules.as_slice() {
            let set = used
                .call(Method::PATCH, &at, Some(&json!({"permissions": rules})), Some(&self.directory))
                .await;
            match set {
                Ok(_) => {}
                // (Each call of Kuvo's tools is still checked by the box; what's to be asked isn't.)
                Err(failure) if own_asks(held).is_empty() => eprintln!("OpenCode's session rules for Kuvo's tools weren't set: {}", failure.message),
                Err(failure) => return Err(failure.into()),
            }
        }
        if info["agent"].as_str() == Some("plan") {
            used.call(
                Method::POST,
                &format!("{at}/agent"),
                Some(&json!({"agent": "build"})),
                Some(&self.directory),
            )
            .await?;
        }
        // (With what its conversation's Kuvo tools are for: its one connection to them can't say.
        // Its subagents' sessions aren't given these entries; they keep the tools, and rules,
        // of the session they work for.)
        let instructions = match offer.filter(|offer| !offer.routes.is_empty()) {
            Some(offer) if input.instructions.is_empty() => format!("Kuvo's tools, also:{}", offer.routes),
            Some(offer) => format!("{}\n\nKuvo's tools, also:{}", input.instructions, offer.routes),
            None => input.instructions.clone(),
        };
        let mut state = self.state.lock().await;
        let told = state
            .get(INSTRUCTIONS)
            .and_then(Value::as_str)
            .unwrap_or("");
        if told != instructions {
            let entry = format!("api/experimental/session/{native}/instructions/entries/kuvo");
            match instructions.is_empty() {
                true => {
                    let _ = used
                        .call(Method::DELETE, &entry, None, Some(&self.directory))
                        .await;
                }
                false => {
                    used.call(
                        Method::PUT,
                        &entry,
                        Some(&json!({"value": instructions})),
                        Some(&self.directory),
                    )
                    .await?;
                }
            }
            state.insert(INSTRUCTIONS.into(), instructions.into());
        }
        Ok(())
    }
}

/// A session's own rules, with Kuvo's tools it isn't offered (`withheld`) denied for everything,
/// which OpenCode leaves out of what the model is shown, and those it is offered let in again.
/// Its other rules stay as they are.
fn tool_rules(rules: &[Value], withheld: &[String]) -> Vec<Value> {
    use kuvo_store::own_tools::{BOT_ONLY, named};
    let ours = |rule: &&Value| {
        rule["resource"] == "*"
            && rule["effect"] == "deny"
            && rule["action"].as_str().is_some_and(|action| BOT_ONLY.iter().any(|tool| named(tool) == action))
    };
    let mut kept: Vec<Value> = rules.iter().filter(|rule| !ours(rule)).cloned().collect();
    // (After the rest: its last matching rule decides.)
    kept.extend(withheld.iter().map(|action| json!({"action": action, "resource": "*", "effect": "deny"})));
    kept
}

/// Where the rules `asks_too` adds begin, in a session's own.
const ASKED_TOO: &str = "kuvo_asks";

/// What `held` holds back that OpenCode does unasked otherwise (`super::ASKS` are the tools it
/// always asks before): it's to ask then, and the box answers by the rules themselves. Before every
/// file it reads: it knows one only by its path in the folder, a rule may have the full one.
/// A skill that's switched off is left off: one it may ask for is one its model is told of.
///
/// What's never allowed of the tools it always asks before is said here too. A session's own rules
/// come after its agent's, which a project can set (`agents.build.permissions`), and its subagents
/// have them as well.
fn own_asks(held: &[Rule]) -> Vec<Value> {
    let (mut asks, mut added) = (Vec::new(), HashSet::new());
    for rule in held {
        for action in ["read", "websearch", "subagent", "skill"].into_iter().filter(|action| rule.action == *action || rule.action == "*") {
            let resource = if action == "read" { "*" } else { &rule.resource };
            let off = rule.action == "skill" && rule.effect == Effect::Deny && !rule.resource.contains(['*', '?', '[']);
            let ask = json!({"action": action, "resource": resource, "effect": if off { "deny" } else { "ask" }});
            if added.insert(ask.to_string()) {
                asks.push(ask);
            }
        }
        let some = rule.action == crate::permissions::SOME_NEVER;
        if some || rule.effect == Effect::Deny && !["read", "websearch", "subagent", "skill"].contains(&rule.action.as_str()) {
            let never = json!({"action": rule.action, "resource": rule.resource, "effect": if some { "ask" } else { "deny" }});
            if added.insert(never.to_string()) {
                asks.push(never);
            }
        }
    }
    // (OpenCode goes by the last that fits: what's never allowed or off stays so, whatever is to be asked of others.)
    asks.sort_by_key(|ask| ask["effect"] == "deny");
    asks
}

/// A session's own rules `now`, with Kuvo's tools it isn't offered (`withheld`; none: as they are)
/// and what it's to ask before for `held`, in place of what was so before.
fn asks_too(now: &[Value], withheld: Option<&[String]>, held: &[Rule]) -> Vec<Value> {
    let own = now.iter().position(|rule| rule["action"] == ASKED_TOO).unwrap_or(now.len());
    let mut rules = match withheld {
        Some(withheld) => tool_rules(&now[..own], withheld),
        None => now[..own].to_vec(),
    };
    let asks = own_asks(held);
    if !asks.is_empty() {
        rules.push(json!({"action": ASKED_TOO, "resource": "*", "effect": "ask"}));
        rules.extend(asks);
    }
    rules
}

/// The model to set, as OpenCode names it; none for its own pick.
fn chosen(model: &ModelRef) -> Option<Value> {
    if model.id == DEFAULT_MODEL
        || model.provider == crate::accounts::AgentKind::OpenCode.provider()
    {
        return None;
    }
    let mut chosen = json!({"providerID": model.provider, "id": model.id});
    if let Some(variant) = model
        .variant
        .as_deref()
        .filter(|variant| *variant != "default")
    {
        chosen["variant"] = variant.into();
    }
    Some(chosen)
}

/// The turn under way, as the resident holds it.
struct Live {
    caller: server::Caller,
    native: String,
    directory: PathBuf,
    control: mpsc::UnboundedSender<Control>,
    /// Told of the messages it sends, whose runs are its own (one that follows a run OpenCode
    /// began has them in that run).
    own: Option<Arc<OwnRuns>>,
}

pub(super) enum Control {
    /// Told to stop, and it didn't say it has.
    Stopped,
    StopRoot(oneshot::Sender<io::Result<()>>),
    AbortStart(oneshot::Sender<io::Result<()>>),
    Sent(String, oneshot::Sender<()>),
    Submitted(String, bool),
    StopChild(String, oneshot::Sender<io::Result<bool>>),
    /// Whether it follows the run this report began, so no other turn needs to.
    Hears(String, oneshot::Sender<bool>),
    Freeze {
        ready: oneshot::Sender<()>,
        decided: oneshot::Receiver<bool>,
        done: oneshot::Sender<io::Result<()>>,
    },
}

impl Live {
    fn receipt(&self, prompt: &Prompt) -> SteerReceipt {
        SteerReceipt {
            thread: self.native.clone(),
            // Native input ID receipts prove acceptance, not a particular turn's refusal.
            turn: String::new(),
            message: prompt.id.clone(),
            holder: None,
        }
    }

    async fn interrupt_native(&self, native: &str) -> io::Result<()> {
        self.caller
            .call(
                Method::POST,
                &format!("api/session/{native}/interrupt"),
                None,
                Some(&self.directory),
            )
            .await
            .map_err(io::Error::from)?;
        Ok(())
    }

    async fn cancel_background_report(&self, id: &str) {
        let _ = self.caller.call(
            Method::DELETE, &format!("api/session/{}/inbox/{}", self.native, server::encode(id)),
            None, Some(&self.directory),
        ).await;
        let _ = self.interrupt_native(&self.native).await;
    }

    async fn submit(&self, prompt: &Prompt) -> Result<Value, server::Failure> {
        let mut body = json!({"id": prompt.id, "text": prompt.text, "delivery": "steer"});
        let files: Vec<Value> = prompt.files.iter().filter_map(file).collect();
        if !files.is_empty() {
            body["files"] = files.into();
        }
        if let Some(own) = &self.own {
            own.prompted(&self.native, &prompt.id);
        }
        self.caller
            .call(
                Method::POST,
                &format!("api/session/{}/prompt", self.native),
                Some(&body),
                Some(&self.directory),
            )
            .await
    }

    fn admitted(&self, prompt: &Prompt, answer: &Value) -> bool {
        answer["data"]["id"] == prompt.id
            && answer["data"]["sessionID"] == self.native
            && answer["data"]["type"] == "user"
    }

    async fn send(&self, prompt: &Prompt) -> Result<bool, server::Failure> {
        match self.submit(prompt).await {
            Ok(answer) => Ok(self.admitted(prompt, &answer)),
            // A lost response or a conflict can follow admission. Only an
            // exact receipt lets this listener wait for the native turn.
            Err(failure) if failure.status.is_none_or(|status| matches!(status, 408 | 409 | 500..))
                && tokio::time::timeout(ASKS_ITS_INBOX, confirmed(
                    &self.caller, &self.directory, &self.receipt(prompt),
                )).await.unwrap_or(false) => Ok(true),
            Err(failure) => Err(failure),
        }
    }
}

/// OpenCode 2.2.6's exact native input receipt (durable inbox and projected message).
/// Absence is never proof the POST did not arrive: return only positive evidence.
async fn confirmed(caller: &server::Caller, directory: &Path, receipt: &SteerReceipt) -> bool {
    has(caller, directory, &receipt.thread, &receipt.message).await.unwrap_or(false)
}

/// Whether OpenCode's session `native` has the message, in its inbox or its transcript: its answer
/// to both, or why there's none.
async fn has(caller: &server::Caller, directory: &Path, native: &str, message: &str) -> io::Result<bool> {
    Ok(native_input(caller, directory, native, message, false).await?.is_some())
}

struct ReplayRows {
    rows: Vec<Value>,
    queued: bool,
    gap: bool,
}

/// Follow the native cursor to this turn's input. Child turns use
/// their latest user message as the boundary.
async fn replay_rows(
    caller: &server::Caller, directory: &Path, native: &str, first: &str,
) -> io::Result<ReplayRows> {
    let path = format!("api/session/{}/message?limit=200&order=desc", server::encode(native));
    let mut url = path.clone();
    let mut rows = Vec::<Value>::new();
    let mut seen = HashSet::new();
    let mut gap = false;
    let mut queued = false;
    let now = kuvo_store::now_ms();
    let made = kuvo_store::age::made(first, now);
    let mut exact = None;
    loop {
        let mut page = caller.read(&url, Some(directory)).await?;
        let batch = page["data"].as_array_mut().ok_or(io::ErrorKind::InvalidData)?;
        let start = batch.iter().position(|row| if first.is_empty() { row["type"] == "user" } else { row["id"] == first });
        if let Some(at) = start {
            batch.truncate(at + 1);
            rows.append(batch);
            break;
        }
        if !rows.is_empty() && batch.first().is_some_and(|row| rows[0]["id"] == row["id"]) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "OpenCode repeated a message page."));
        }
        // Prompt IDs come from kuvo_engine::send::new_id_with. Only
        // compare their timestamp bits (which wrap), never a random
        // suffix, a compact ID or an older sender's arbitrary ID.
        let older = exact.is_none() && made.is_some_and(|made| batch.iter().any(|row| {
            row["id"].as_str().and_then(|id| kuvo_store::age::made(id, now)).is_some_and(|at| at < made)
        }));
        rows.append(batch);
        if let Some(next) = page["cursor"]["next"].as_str().filter(|s| !s.is_empty()) {
            // A queued input can be delivered out of creation order. If
            // the exact row exists, keep paging to it even across clock skew.
            if older {
                match native_input(caller, directory, native, first, true).await? {
                    Some(NativeInput::Delivered(row)) => exact = Some(row),
                    Some(NativeInput::Queued) => { queued = true; break; }
                    None => break,
                }
            }
            if !seen.insert(next.to_owned()) { return Err(io::ErrorKind::InvalidData.into()); }
            url = format!("{path}&cursor={}", server::encode(next));
            continue;
        }
        // Servers that only expose a suffix can still prove receipt.
        if !first.is_empty() {
            let input = match exact {
                Some(row) => Some(NativeInput::Delivered(row)),
                None => native_input(caller, directory, native, first, true).await?,
            };
            match input {
                Some(NativeInput::Delivered(row)) => {
                    if let Some(at) = row["time"]["created"].as_u64() {
                        rows.retain(|r| r["time"]["created"].as_u64().is_none_or(|t| t >= at));
                    }
                    gap = !rows.is_empty();
                    rows.push(row);
                }
                Some(NativeInput::Queued) => queued = true,
                None => {}
            }
        }
        break;
    }
    rows.reverse();
    Ok(ReplayRows { rows, queued, gap })
}

enum NativeInput {
    Queued,
    Delivered(Value),
}

async fn native_input(
    caller: &server::Caller, directory: &Path, native: &str, message: &str, include_reports: bool,
) -> io::Result<Option<NativeInput>> {
    let at = format!("api/session/{}", server::encode(native));
    let matches = |row: &Value| row["id"] == message
        && (row["type"] == "user" || include_reports && row["type"] == "synthetic");
    let inbox = caller
        .read(&format!("{at}/inbox"), Some(directory))
        .await;
    if let Ok(inbox) = &inbox
        && inbox["data"].as_array().is_some_and(|rows| {
            rows.iter()
                .any(|row| matches(row) && row["sessionID"] == native)
        })
    {
        return Ok(Some(NativeInput::Queued));
    }
    let kept = caller.read(&format!("{at}/message/{}", server::encode(message)), Some(directory)).await;
    match kept {
        Ok(mut row) if matches(&row["data"]) => Ok(Some(NativeInput::Delivered(row["data"].take()))),
        Ok(_) => inbox.map(|_| None).map_err(io::Error::from),
        Err(failure) if failure.status == Some(404) => inbox.map(|_| None).map_err(io::Error::from),
        Err(failure) => Err(failure.into()),
    }
}

/// A file as its prompt takes it: a picture inline, another by its path.
fn file(file: &crate::session::PromptFile) -> Option<Value> {
    let uri = match (&file.data, &file.path) {
        (Some(data), _) => format!("data:{};base64,{data}", file.mime),
        (None, Some(path)) if file.mime.starts_with("image/") => match std::fs::read(path) {
            Ok(bytes) => format!(
                "data:{};base64,{}",
                file.mime,
                base64::engine::general_purpose::STANDARD.encode(bytes)
            ),
            Err(_) => url_of(path),
        },
        (None, Some(path)) => url_of(path),
        (None, None) if !file.uri.is_empty() => file.uri.clone(),
        (None, None) => return None,
    };
    let mut part = json!({"uri": uri});
    if let Some(name) = &file.name {
        part["name"] = name.clone().into();
    }
    Some(part)
}

fn url_of(path: &std::path::Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    let text = if text.starts_with('/') {
        text
    } else {
        format!("/{text}")
    };
    format!(
        "file://{}",
        text.split('/')
            .map(server::encode)
            .collect::<Vec<_>>()
            .join("/")
    )
}

impl ActiveTurn for Live {
    fn steer_receipt(&self, prompt: &Prompt) -> Option<SteerReceipt> {
        Some(self.receipt(prompt))
    }

    fn steer(&self, prompt: Prompt) -> AdapterCall<'_, Steer> {
        Box::pin(async move {
            // Register before posting so a terminal event cannot close the
            // listener while a new submission is still on its way.
            let (ready, registered) = oneshot::channel();
            if self
                .control
                .send(Control::Sent(prompt.id.clone(), ready))
                .is_err()
                || registered.await.is_err()
            {
                return Ok(Steer::Declined);
            }
            let answer = self.submit(&prompt).await;
            // This POST's exact native input receipt is a durable admission.
            let admitted = answer.is_ok_and(|answer| self.admitted(&prompt, &answer));
            let _ = self.control.send(Control::Submitted(prompt.id.clone(), admitted));
            if admitted {
                Ok(Steer::Accepted)
            } else {
                // Neither a lost answer nor a conflict proves whether this ID was accepted.
                Ok(Steer::InDoubt(self.receipt(&prompt)))
            }
        })
    }

    fn abort_start(&self) -> AdapterCall<'_, ()> {
        Box::pin(async move {
            let (reply, stopped) = oneshot::channel();
            self.caller.interrupt_reads();
            if self.control.send(Control::AbortStart(reply)).is_err() {
                return Ok(());
            }
            stopped.await.unwrap_or(Ok(()))
        })
    }

    fn interrupt(&self) -> AdapterCall<'_, ()> {
        Box::pin(async move {
            // Only the listener knows which native children are still live,
            // including ones whose parent has already gone native-idle.
            let (reply, stopped) = oneshot::channel();
            self.caller.interrupt_reads();
            if self.control.send(Control::StopRoot(reply)).is_err() {
                return Ok(());
            }
            let result = stopped.await.unwrap_or(Ok(()));
            let control = self.control.clone();
            tokio::spawn(async move {
                tokio::time::sleep(STOP).await;
                let _ = control.send(Control::Stopped);
            });
            result
        })
    }
}

/// A turn the box before this one left under way on the server, which this one doesn't go on
/// with: stopped there, if the server still runs.
pub(super) async fn stop_left(server: &Server, under: &Under) {
    let server = server.held().filter(|_| under.held).unwrap_or(server);
    if let Some(used) = server.use_running().await {
        // (Its subagents first, as a turn stopped here: `Listener::stop_root`.)
        let natives = under.children.iter().map(|child| &child.native).chain([&under.native]);
        for native in natives {
            let _ = used
                .call(
                    Method::POST,
                    &format!("api/session/{native}/interrupt"),
                    None,
                    Some(Path::new(&under.directory)),
                )
                .await;
        }
    }
}

/// Read the outcome of this exact answer. On older transcripts the
/// preceding user or synthetic message supplies its parent.
async fn read_outcome(turn: &Live, native: &str, rows: &[Value], expected: Option<&str>) -> Option<Ended> {
    let at = rows.iter().rposition(|r| matches!(r["type"].as_str(), Some("assistant" | "idle")))?;
    let last = &rows[at];
    if let Some(expected) = expected {
        let parent = rows[..=at].iter().rev().find_map(|row| match row["type"].as_str()? {
            "assistant" | "idle" => row["parentID"].as_str().or_else(|| row["parentMessageID"].as_str()),
            "user" | "synthetic" => row["id"].as_str(),
            _ => None,
        });
        if parent != Some(expected) {
            // Just as in own_runs, a shell report taken during a prompt
            // continues it. Both must appear in this read, with no other
            // prompt in between. An unseen newer steer still wins.
            let start = rows[..=at].iter().rposition(|row| row["id"] == expected)?;
            let mut report = None;
            for row in &rows[start + 1..at + 1] {
                match row["type"].as_str() {
                    Some("synthetic") if row["metadata"]["source"] == "shell" => report = Some(row["id"].as_str()?),
                    Some("user" | "synthetic") => return None,
                    _ => {}
                }
            }
            if report? != parent? { return None; }
        }
    }
    if last["outcome"].is_string() { return Ended::read(last); }
    if at + 1 != rows.len() { return None; }
    let path = format!("api/session/{}", server::encode(native));
    let info = turn.caller.read(&path, Some(&turn.directory)).await.ok()?;
    if info["data"]["lastMessageID"].as_str().is_some_and(|id| last["id"] != id) { return None; }
    Ended::read(&info["data"])
}

/// A subagent's session, shown as its own conversation.
struct Child {
    id: String,
    call: String,
    run: Option<ChildRun>,
}
struct ChildRun {
    turn: ChildTurn,
    projection: Projection,
}
#[derive(Clone, Copy)]
enum PendingChild {
    New,
    NeedsReplay,
}

/// One outstanding obligation. Only a complete read can discharge it.
struct Readback {
    until: Instant,
    due: Instant,
    delay: Duration,
}

enum Progress {
    Working,
    Undelivered,
    Finished(Outcome),
}

/// Evidence from an uninterrupted subscription, after the latest input was
/// taken. Advance only after the sink accepted the corresponding event.
#[derive(Default)]
enum LiveAnswer {
    #[default]
    None,
    Writing(String),
    Saved(String),
    Complete,
    Succeeded,
}

struct Listener {
    session: String,
    carried: Arc<Carried>,
    /// Holds the server while the turn runs: let go as it ends.
    _used: Use,
    /// Done once the turn ran.
    after: futures_util::future::BoxFuture<'static, ()>,
    sink: Arc<dyn TurnSink>,
    native: String,
    model: ModelRef,
    projection: Projection,
    /// Its subagents' sessions, each its own conversation.
    children: HashMap<String, Child>,
    /// Sessions it started for a subagent, not yet tied to the step that started them.
    pending_children: HashMap<String, PendingChild>,
    /// A resumed child has no session.created. Until its parent is verified,
    /// it can block a finish but cannot be given permissions or interrupted.
    unverified_children: HashSet<String>,
    delivered: HashSet<String>,
    sent: Vec<String>,
    submitting: HashSet<String>,
    /// Receipt acknowledged, but the input may still be in the native inbox.
    admitted: HashSet<String>,
    /// Background subagents whose completion has yet to be admitted to the parent.
    background_waiting: HashSet<String>,
    background_notified: HashSet<String>,
    background_reports: HashSet<String>,
    stopping: bool,
    owed: Option<Readback>,
    answer: LiveAnswer,
    // Child session and call IDs from the holder, including those outside the available pages.
    saved_children: Vec<super::carried::ChildNote>,
    first: String,
    compact: bool,
    asks: tokio::task::JoinSet<()>,
    asking: Asking,
    /// Its running commands, followed for what they print.
    shells: Followers,
    /// Commands it left running when a turn ends, to wake it once.
    commands: Option<Arc<Shells>>,
    turn: Arc<Live>,
}

pub(super) fn active_id(active: &Value, session: &str) -> Option<bool> {
    Some(match active {
        Value::Array(ids) => ids.iter().any(|id| id.as_str() == Some(session)),
        Value::Object(ids) => ids.get(session).is_some_and(|busy| busy.as_bool() != Some(false)),
        _ => return None,
    })
}

impl Listener {
    fn new(used: Use, turn: &Arc<Live>, session: String, carried: Arc<Carried>,
           model: ModelRef, sink: Arc<dyn TurnSink>, ledger: Ledger) -> Self {
        Self {
            session, carried, _used: used, after: Box::pin(async {}), sink, native: turn.native.clone(), model,
            projection: Projection::default(),
            children: HashMap::new(),
            pending_children: HashMap::new(),
            unverified_children: HashSet::new(),
            delivered: HashSet::new(),
            sent: Vec::new(),
            submitting: HashSet::new(),
            admitted: HashSet::new(),
            background_waiting: HashSet::new(),
            background_notified: HashSet::new(),
            background_reports: HashSet::new(),
            stopping: false,
            owed: None,
            answer: LiveAnswer::None,
            saved_children: Vec::new(),
            first: String::new(),
            compact: false,
            asks: tokio::task::JoinSet::new(),
            asking: Asking::new(ledger),
            shells: Followers::new(turn.caller.clone(), turn.directory.clone()),
            commands: None,
            turn: turn.clone(),
        }
    }

    fn hint(&mut self) {
        self.answer = LiveAnswer::None;
        let now = Instant::now();
        self.owed.get_or_insert_with(|| Readback {
            until: now + RECOVERY_LIMIT, due: now, delay: Duration::from_secs(1),
        }).due = now;
    }

    /// Its session's rules, as yours are now.
    async fn hold_now(&mut self) -> io::Result<()> {
        let held = self.sink.held().await?;
        let at = format!("api/session/{}", self.native);
        let info = self.turn.caller.call(Method::GET, &at, None, Some(&self.turn.directory)).await?;
        let now = info["data"]["permissions"].as_array().map_or(&[][..], Vec::as_slice);
        let rules = asks_too(now, None, &held);
        if now != rules.as_slice() {
            self.turn.caller.call(Method::PATCH, &at, Some(&json!({"permissions": rules})), Some(&self.turn.directory)).await?;
        }
        Ok(())
    }

    fn note_sent(&mut self, id: &str) {
        if !self.sent.iter().any(|sent| sent == id) { self.sent.push(id.to_owned()); }
    }

    async fn run(
        mut self,
        mut events: broadcast::Receiver<Arc<Event>>,
        mut controls: mpsc::UnboundedReceiver<Control>,
    ) {
        let mut recheck = tokio::time::interval(Duration::from_secs(1));
        recheck.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut printed = self.shells.take_receiver();
        let mut settings = self.turn.caller.settings();
        // (Commands of a turn taken up are followed from here.)
        let sessions: Vec<String> = std::iter::once(self.native.clone())
            .chain(self.children.keys().cloned())
            .collect();
        for session in sessions {
            self.sync_shells(&session);
        }
        let mut asked: Vec<(String, oneshot::Sender<bool>)> = Vec::new();
        let outcome = loop {
            if let Some(outcome) = self.stop_expired() { break outcome; }
            // (Said once it heard the report taken, so after every event before it.)
            for at in (0..asked.len()).rev() {
                if self.delivered.contains(&asked[at].0) {
                    let (_, hears) = asked.swap_remove(at);
                    let _ = hears.send(!self.waiting_for_first());
                }
            }
            // Drain hints queued during the previous read before starting
            // one more. The periodic tick also covers a continuously busy feed.
            if events.is_empty() && !self.stopping
                && self.owed.as_ref().is_some_and(|r| r.due <= Instant::now())
                && let Some(outcome) = self.check_feed(&mut events).await { break outcome; }
            tokio::select! {
                Some(output) = async { printed.as_mut()?.recv().await } => {
                    if let Err(error) = self.printed(output).await {
                        eprintln!("Could not show what an OpenCode command printed: {error}");
                    }
                },
                event = events.recv() => match event {
                    Ok(event) => match self.on(&event).await {
                        Ok(Some(outcome)) => break outcome,
                        Ok(None) => {}
                        // (Its resident went, making way for the next, which takes the turn up:
                        // nothing of it ends here, and its asks wait for that one.)
                        Err(_) => {
                            if let Err(error) = self.detach_children().await {
                                eprintln!("Could not save OpenCode's subagents: {error}");
                            }
                            self.asks.abort_all();
                            return;
                        }
                    },
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        self.hint();
                    }
                    Err(broadcast::error::RecvError::Closed) => break self.exited().await,
                },
                // (What you never allow from now on holds in this turn too.)
                _ = settings.changed() => {
                    if let Err(error) = self.hold_now().await {
                        eprintln!("OpenCode wasn't told of your changed permissions in its turn: {error}");
                    }
                },
                _ = recheck.tick(), if self.stopping || self.owed.is_some() || self.may_be_asked() => {
                    if self.owed.is_none() && self.may_be_asked() && self.asking.due() {
                        self.look().await;
                    }
                    if self.stopping {
                        if let Some(end) = self.stop_outcome().await { break end; }
                        let _ = self.stop_root().await;
                    } else if self.owed.as_ref().is_some_and(|read| Instant::now() >= read.due)
                        && let Some(outcome) = self.check_feed(&mut events).await {
                        break outcome;
                    }
                },
                control = controls.recv() => match control {
                    Some(Control::Sent(id, ready)) => {
                        if let Err(error) = self.carried.sent(&self.session, &id).await {
                            eprintln!("Kuvo could not keep OpenCode's next input: {error}");
                            // Drop ready before the POST, so the caller can queue it.
                            continue;
                        }
                        self.note_sent(&id);
                        self.submitting.insert(id);
                        let _ = ready.send(());
                    }
                    Some(Control::Submitted(id, admitted)) => {
                        self.submitting.remove(&id);
                        if admitted {
                            self.admitted.insert(id);
                        }
                    }
                    Some(Control::StopChild(id, reply)) => { let _ = reply.send(self.stop_child(&id).await); }
                    Some(Control::Hears(report, hears)) => asked.push((report, hears)),
                    Some(Control::StopRoot(reply)) => { let _ = reply.send(self.stop_root().await); }
                    Some(Control::AbortStart(reply)) => {
                        // The ordinary Stop leaves admitted user inputs in
                        // OpenCode's inbox. Here Kuvo still keeps this exact
                        // input for retry, so take back its native copy.
                        let result = self.abort_start().await;
                        let _ = reply.send(result);
                        break Outcome::Interrupted;
                    }
                    Some(Control::Freeze { ready, decided, done }) => {
                        let _ = ready.send(());
                        if decided.await.unwrap_or(false) {
                            self.shells.stop_all();
                            let result = self.detach_children().await;
                            self.asks.abort_all();
                            let _ = done.send(result);
                            // Keep the old root sink open until the resident goes. The new owner replays the native records.
                            std::future::pending::<()>().await;
                        } else { let _ = done.send(Ok(())); }
                    }
                    Some(Control::Stopped) if self.stopping && !self.children.is_empty() => {
                        if let Some(end) = self.stop_outcome().await { break end; }
                        let _ = self.stop_root().await;
                    }
                    Some(Control::Stopped) | None => break Outcome::Interrupted,
                },
            }
        };
        // (A run it's asked about from here on isn't this turn's.)
        drop(controls);
        drop(asked);
        self.finish(outcome).await;
    }

    fn waiting_for_first(&self) -> bool {
        !self.compact && !self.first.is_empty() && !self.delivered.contains(&self.first)
    }

    /// One of the server's events: whether it ended the turn.
    async fn on(&mut self, event: &Event) -> io::Result<Option<Outcome>> {
        let data = &event.data;
        match event.kind {
            Kind::Exited if data["intentional"] == true => return Ok(Some(Outcome::Interrupted)),
            Kind::Exited => return Ok(Some(self.exited().await)),
            Kind::Reconnected => {
                self.hint();
                return Ok(None);
            }
            _ => {}
        }
        let session = data["sessionID"]
            .as_str()
            .or_else(|| data["form"]["sessionID"].as_str())
            .unwrap_or("");
        let ours = session == self.native;
        // (Its title is the conversation's, not the turn's: `titles` takes it whenever it comes.
        // A subagent's comes only in its turn, as the rest of it.)
        if ours && event.kind == Kind::Renamed {
            return Ok(None);
        }
        let child =
            self.children.contains_key(session) || self.pending_children.contains_key(session);
        // The native server may still be running an older, autonomous
        // shell-completion turn. Its steps and end do not belong to our
        // queued first input. On a healthy feed the exact inbox delivery
        // event is the boundary; after a gap a full read proves it
        // from the native transcript. Compaction has no user inbox receipt.
        // What that run asks is answered here, though: no other turn hears
        // it, and our input waits behind it.
        let asks = matches!(
            event.kind,
            Kind::PermissionAsked | Kind::FormCreated
                | Kind::PermissionReplied | Kind::FormReplied | Kind::FormCancelled
        );
        let waiting = !self.stopping && self.waiting_for_first();
        let under_root = ours || child || data["parentID"].as_str() == Some(&self.native);
        if under_root && waiting && !asks
            && !matches!(event.kind, Kind::InboxEnqueued | Kind::InboxDelivered)
        {
            if ours && matches!(event.kind, Kind::Succeeded | Kind::Failed | Kind::Interrupted) {
                self.hint();
                // (Its asks went with it.)
                self.sink.cancel_asks().await?;
            }
            return Ok(None);
        }
        let child = child || asks && !ours && self.is_older_child(session, waiting).await;
        match event.kind {
            Kind::SessionCreated if data["parentID"].as_str() == Some(&self.native) => {
                self.pending_children
                    .insert(session.to_owned(), PendingChild::New);
                return Ok(None);
            }
            Kind::PermissionAsked if ours || child => {
                self.permission(data.clone());
                return Ok(None);
            }
            Kind::FormCreated if ours || child => {
                self.question(data["form"].clone());
                return Ok(None);
            }
            Kind::PermissionReplied | Kind::FormReplied | Kind::FormCancelled if ours || child => {
                let id = data["requestID"]
                    .as_str()
                    .or_else(|| data["id"].as_str())
                    .unwrap_or("");
                // Deleting the native form releases the question tool. Its echo
                // closes a waiting form but leaves the posted card with the user.
                self.ask_port(session).native_closed(id).await?;
                return Ok(None);
            }
            _ => {}
        }
        // A delta has no offset. After a gap only the whole native part
        // can tell us what belongs before this piece.
        if self.owed.is_some() && matches!(event.kind, Kind::TextDelta | Kind::ReasoningDelta) {
            return Ok(None);
        }
        if child {
            if self.stopping && event.kind == Kind::ExecutionStarted {
                let _ = self.turn.interrupt_native(session).await;
            }
            self.child(session, event).await?;
            self.sync_shells(session);
            return Ok(None);
        }
        if !ours {
            return Ok(None);
        }
        if event.kind == Kind::InboxEnqueued && data["item"]["type"] == "synthetic" {
            if let Some(id) = data["inboxID"].as_str() {
                self.background_notification(id, &data["item"]["payload"]["metadata"], false).await;
                if self.stopping && self.sent.iter().any(|sent| sent == id) {
                    // Its completion can wake an otherwise idle root. Cancel
                    // the pending report, or stop the run if it was promoted.
                    self.turn.cancel_background_report(id).await;
                }
            }
            return Ok(None);
        }
        if self.stopping && event.kind == Kind::ExecutionStarted {
            let _ = self.turn.interrupt_native(&self.native).await;
            return Ok(None);
        }
        if event.kind == Kind::InboxDelivered
            && let Some(id) = data["inboxID"].as_str()
        {
            if self.delivered.insert(id.to_owned()) {
                self.answer = LiveAnswer::None;
                if self.sent.iter().any(|sent| sent == id) && id != self.first && !self.background_reports.contains(id) {
                    self.sink.event(envelope(super::events::read(id))).await?;
                }
            }
            return Ok(None);
        }
        if matches!(event.kind, Kind::Succeeded | Kind::Failed | Kind::Interrupted) {
            if self.stopping {
                return Ok(self.stop_outcome().await);
            }
            let complete = event.kind == Kind::Succeeded && matches!(self.answer, LiveAnswer::Complete);
            self.hint();
            if complete {
                self.answer = LiveAnswer::Succeeded;
            }
            return Ok(None);
        }
        if matches!(
            event.kind,
            Kind::ToolProgress | Kind::ToolSucceeded | Kind::ToolFailed
        ) && let Some(native) = data["metadata"]["sessionID"].as_str()
        {
            let call = data["id"].as_str().unwrap_or("");
            let pending = self.pending_children.remove(native);
            // A follow-up names an existing child, so there is no session.created
            // event. The tool input is the explicit link to that native child.
            let input = self.projection_input(call);
            let known = pending.is_some() || self.children.contains_key(native);
            let own = if !known && input["sessionID"] == native && self.projection.is_subagent(call) {
                match self.turn.caller.read(
                    &format!("api/session/{}", server::encode(native)), Some(&self.turn.directory),
                ).await {
                    Ok(info) if info["data"]["parentID"].is_string() => {
                        self.unverified_children.remove(native);
                        info["data"]["parentID"] == self.native
                    }
                    _ => {
                        self.unverified_children.insert(native.to_owned());
                        self.hint();
                        false
                    }
                }
            } else {
                false
            };
            if known || own {
                self.unverified_children.remove(native);
                self.adopt_child(native, call, matches!(pending, Some(PendingChild::NeedsReplay)), Some(input))
                    .await?;
            }
        }
        // In 2.4.4 the subagent tool always returns immediately. OpenCode
        // can go idle on the parent while its child runs, then starts another
        // native turn for the child's synthetic completion message.
        if event.kind == Kind::ToolSucceeded && data["metadata"]["status"] == "running"
            && let Some(native) = data["metadata"]["sessionID"].as_str()
        {
            self.background_started(native);
        }
        if ours
            && event.kind == Kind::ToolSucceeded
            && data["metadata"]["status"] == "running"
            && let Some(shell) = data["metadata"]["shellID"].as_str()
            && let Some(commands) = &self.commands
        {
            let call = data["id"].as_str().unwrap_or("");
            let command = self
                .projection
                .input(call)
                .and_then(|input| input["command"].as_str())
                .unwrap_or("")
                .to_owned();
            commands.started(&self.turn.caller, &self.native, shell, &command);
        }
        if event.kind == Kind::ExecutionStarted || event.kind == Kind::StepStarted {
            if self.delivered.contains(&self.first) {
                self.sink.event(envelope(TurnEvent::PromptStarted)).await?;
            }
        }
        let mut told = self.projection.on(event.kind, data);
        let native = self.native.clone();
        self.sync_shells(&native);
        for event in &mut told {
            self.link_event(event);
        }
        for event in told {
            let next = match &event {
                TurnEvent::StepStarted { .. } if self.owed.is_none() => {
                    Some(data["assistantMessageID"].as_str().filter(|id| !id.is_empty())
                        .map_or(LiveAnswer::None, |id| LiveAnswer::Writing(id.to_owned())))
                }
                TurnEvent::TextSnapshot { kind: crate::session::TextKind::Text, text, .. }
                    if !text.is_empty() => match &self.answer {
                        LiveAnswer::Writing(id) if data["assistantMessageID"] == *id =>
                            Some(LiveAnswer::Saved(id.clone())),
                        _ => None,
                    },
                TurnEvent::StepEnded { finish, error, .. } => Some(match &self.answer {
                    LiveAnswer::Saved(id) if data["assistantMessageID"] == *id
                        && finish.as_deref() == Some("stop") && error.is_none() => LiveAnswer::Complete,
                    _ => LiveAnswer::None,
                }),
                _ => None,
            };
            self.sink.event(envelope(event)).await?;
            if let Some(next) = next { self.answer = next; }
        }
        Ok(None)
    }

    /// Whether something of it may wait for an answer it wasn't told of: its events had a gap, the
    /// run before it holds it up, or a command it called hasn't started.
    fn may_be_asked(&self) -> bool {
        !self.stopping
            && (self.waiting_for_first()
                || self.projection.unstarted().next().is_some()
                || self.children.values().filter_map(|child| child.run.as_ref())
                    .any(|run| run.projection.unstarted().next().is_some()))
    }

    /// Whether `session` is a subagent of the run under way before this turn's own.
    /// Found only while that run holds this one up (`find`); it can go on in this turn after.
    async fn is_older_child(&mut self, session: &str, find: bool) -> bool {
        if let Some(known) = self.asking.others.get(session) {
            return *known;
        }
        if !find {
            return false;
        }
        let info = self.turn.caller.call(
            Method::GET, &format!("api/session/{}", server::encode(session)),
            None, Some(&self.turn.directory),
        ).await;
        let Ok(info) = info else { return false };
        let own = info["data"]["parentID"] == self.native;
        self.asking.others.insert(session.to_owned(), own);
        own
    }

    /// Reads what OpenCode waits for from OpenCode itself: asks this turn wasn't told of are asked
    /// now, those closed meanwhile go, and commands it never started are known as that.
    async fn look(&mut self) -> bool {
        let Some((permissions, forms)) = self.open_asks().await else {
            self.asking.looked(false);
            return false;
        };
        let open: HashSet<&str> = permissions.iter().chain(&forms).filter_map(|ask| ask["id"].as_str()).collect();
        for (id, session) in self.asking.closed(&open) {
            let _ = self.ask_port(&session).native_closed(&id).await;
        }
        let waiting: HashSet<String> = permissions.iter().map(|ask| &ask["source"]["id"])
            .chain(forms.iter().map(|form| &form["metadata"]["tool"]["id"]))
            .filter_map(Value::as_str).map(str::to_owned).collect();
        for ask in permissions {
            self.permission(ask);
        }
        for form in forms {
            self.question(form);
        }
        let whole = self.find_unstarted(&waiting).await;
        self.asking.looked(whole);
        whole
    }

    /// The permissions and forms OpenCode waits for an answer to, in its session and its running
    /// subagents'. None where one couldn't be read.
    async fn open_asks(&mut self) -> Option<(Vec<Value>, Vec<Value>)> {
        let running = self.children.iter().filter(|(_, child)| child.run.is_some()).map(|(native, _)| native);
        let older = self.asking.others.iter().filter(|(_, own)| **own).map(|(native, _)| native);
        let sessions: Vec<String> = std::iter::once(&self.native).chain(running).chain(older).cloned().collect();
        let (mut permissions, mut forms) = (Vec::new(), Vec::new());
        for session in sessions {
            for (path, found) in [("permission", &mut permissions), ("form", &mut forms)] {
                let open = self.turn.caller.read(
                    &format!("api/session/{}/{path}", server::encode(&session)), Some(&self.turn.directory),
                ).await.ok()?;
                found.extend(open["data"].as_array()?.iter().cloned());
            }
        }
        Some((permissions, forms))
    }

    /// The commands called and never started, though nothing is asked about them (`waiting`: the
    /// steps that do wait). OpenCode names a command's shell in its step as it starts, so its own
    /// record of the step says. False where that couldn't be read.
    async fn find_unstarted(&mut self, waiting: &HashSet<String>) -> bool {
        let Some(commands) = self.commands.clone() else { return true };
        let mut whole = true;
        let mut sessions = vec![(self.native.clone(), self.session.clone())];
        sessions.extend(self.children.iter().filter(|(_, child)| child.run.is_some())
            .map(|(native, child)| (native.clone(), child.id.clone())));
        for (native, session) in sessions {
            let projection = if native == self.native {
                Some(&self.projection)
            } else {
                self.children.get(&native).and_then(|child| child.run.as_ref()).map(|run| &run.projection)
            };
            let steps: Vec<String> = projection.into_iter().flat_map(Projection::unstarted)
                .filter(|call| !waiting.contains(*call)).map(str::to_owned).collect();
            let mut never = HashSet::new();
            if !steps.is_empty() {
                let read = self.turn.caller.read(
                    &format!("api/session/{}/message?limit=10&order=desc", server::encode(&native)), Some(&self.turn.directory),
                ).await;
                let rows = read.ok().and_then(|read| read["data"].as_array().cloned());
                whole &= rows.is_some();
                for part in rows.iter().flatten().flat_map(|row| row["content"].as_array().into_iter().flatten()) {
                    if part["type"] == "tool" && part["state"]["status"] == "running"
                        && part["state"]["metadata"]["shellID"].is_null()
                        && let Some(call) = part["id"].as_str().filter(|id| steps.iter().any(|step| step == id))
                    {
                        never.insert(call.to_owned());
                    }
                }
            }
            commands.never_started(&session, never);
        }
        whole
    }

    /// Its commands running now in `session` (its own or a subagent's), each followed.
    fn sync_shells(&mut self, session: &str) {
        let running = if session == self.native {
            self.projection.shells()
        } else {
            self.children
                .get(session)
                .and_then(|child| child.run.as_ref())
                .map(|run| run.projection.shells())
                .unwrap_or_default()
        };
        self.shells.sync(session, &running);
    }

    /// What one of its running commands printed, told as its step's running output.
    async fn printed(&mut self, output: Printed) -> io::Result<()> {
        if output.session == self.native {
            if let Some(mut event) =
                self.projection
                    .printed(&output.call, &output.text, output.restart)
            {
                self.link_event(&mut event);
                self.sink.event(envelope(event)).await?;
            }
        } else if let Some(run) = self
            .children
            .get_mut(&output.session)
            .and_then(|child| child.run.as_mut())
            && let Some(event) = run
                .projection
                .printed(&output.call, &output.text, output.restart)
        {
            run.turn.event(event).await?;
        }
        Ok(())
    }

    fn link_event(&self, event: &mut TurnEvent) {
        if let TurnEvent::Tool { id, metadata, .. } = event {
            let child = metadata
                .get("sessionID")
                .and_then(Value::as_str)
                .and_then(|native| self.children.get(native))
                .or_else(|| self.children.values().find(|child| child.call == *id));
            if let Some(child) = child {
                metadata.insert("sessionID".into(), child.id.clone().into());
            }
        }
    }

    async fn stop_child(&mut self, id: &str) -> io::Result<bool> {
        let Some((native, _)) = self
            .children
            .iter()
            .find(|(_, child)| child.id == id && child.run.is_some())
        else {
            return Ok(false);
        };
        self.turn.interrupt_native(native).await?;
        Ok(true)
    }

    async fn abort_start(&mut self) -> io::Result<()> {
        let mut taken = Ok(());
        if !self.delivered.contains(&self.first) {
            taken = self.turn.caller.call(
                Method::DELETE,
                &format!("api/session/{}/inbox/{}", self.native, server::encode(&self.first)),
                None, Some(&self.turn.directory),
            ).await.map(drop).map_err(io::Error::from);
            if taken.is_ok() {
                self.admitted.remove(&self.first);
                self.sink.refused();
            }
        }
        self.stop_root().await.and(taken)
    }

    async fn stop_root(&mut self) -> io::Result<()> {
        if !self.stopping {
            self.stopping = true;
            self.turn.caller.verify_until(Instant::now() + RECOVERY_LIMIT);
        }
        let until = self.turn.caller.deadline().expect("Stop has a deadline");
        tokio::time::timeout_at(until, self.interrupt_family()).await.map_err(io::Error::from)?
    }

    async fn interrupt_family(&mut self) -> io::Result<()> {
        let mut result = Ok(());
        for (native, child) in &self.children {
            if child.run.is_some() && let Err(error) = self.turn.interrupt_native(native).await {
                result = Err(error);
            }
        }
        if let Err(error) = self.turn.interrupt_native(&self.native).await {
            result = Err(error);
        }
        result
    }

    fn stop_expired(&self) -> Option<Outcome> {
        if !self.stopping || Instant::now() < self.turn.caller.deadline()? { return None; }
        let message = if self.children.values().any(|child| child.run.is_some()) || !self.background_waiting.is_empty() {
            "Kuvo stopped waiting but couldn’t check whether the OpenCode subagent stopped."
        } else {
            "Kuvo stopped waiting but couldn’t check whether OpenCode stopped."
        };
        Some(Outcome::Failed(TurnError { kind: "engine".into(), message: message.into(), status: None, limit: None }))
    }

    async fn stop_outcome(&mut self) -> Option<Outcome> {
        if let Some(end) = self.stop_expired() { return Some(end); }
        if self.stop_settled().await { return Some(Outcome::Interrupted); }
        self.stop_expired()
    }

    async fn stop_settled(&mut self) -> bool {
        if self.children.values().any(|c| c.run.is_some()) {
            let _ = self.settled().await;
        }
        if !self.background_waiting.is_empty()
            || self.children.values().any(|child| child.run.is_some())
        {
            return false;
        }
        // A background completion must not still have a native wake in the
        // inbox. Ordinary accepted user inputs, unlike these automatic
        // reports, are not discarded merely because the user pressed Stop.
        if !self.background_reports.is_empty() {
            let Ok(inbox) = self.turn.caller.read(
                &format!("api/session/{}/inbox", self.native), Some(&self.turn.directory),
            ).await else { return false };
            let Some(rows) = inbox["data"].as_array() else { return false };
            let pending: Vec<_> = rows.iter().filter_map(|row| row["id"].as_str())
                .filter(|id| self.background_reports.contains(*id)).collect();
            if !pending.is_empty() {
                for id in pending {
                    self.turn.cancel_background_report(id).await;
                }
                return false;
            }
        }
        self.native_busy().await == Some(false)
    }


    async fn detach_children(&mut self) -> io::Result<()> {
        let mut result = Ok(());
        for child in self.children.values_mut() {
            if let Some(run) = child.run.take()
                && let Err(error) = run.turn.detach().await
            {
                result = Err(error);
            }
        }
        result
    }

    fn ask_port(&self, native: &str) -> Arc<dyn AskSink> {
        self.children
            .get(native)
            .and_then(|child| child.run.as_ref())
            .and_then(|run| run.turn.asks())
            .unwrap_or_else(|| self.sink.clone())
    }

    /// A subagent's session: its own conversation, from the step that started it.
    async fn adopt_child(&mut self, native: &str, call: &str, replay: bool, input: Option<Value>) -> io::Result<()> {
        let input = input.unwrap_or_else(|| self.projection_input(call));
        let background = input["background"] == true;
        if let Some(child) = self.children.get_mut(native) {
            if child.call == call {
                return Ok(());
            }
            // A new call to a previously finished child starts its next
            // portable turn. Steering a still-running child keeps that turn.
            if child.run.is_none() {
                let logical = crate::subagent::continued_turn(&child.id, &self.first, call);
                let turn = self.sink.resume_subagent(&child.id, logical, background).await?;
                child.run = Some(ChildRun { turn, projection: Projection::default() });
            }
            child.call = call.into();
            self.background_notified.remove(native);
            if let Err(error) = self.carried.child(&self.session, native, call).await {
                eprintln!("Kuvo could not keep OpenCode's subagent: {error}");
            }
            return Ok(());
        }
        let continued = input["sessionID"] == native;
        let task = Task {
            native_id: Some(native.to_owned()),
            requested_model: None,
            call: call.to_owned(),
            title: input["description"]
                .as_str()
                .unwrap_or("A subagent's task")
                .to_owned(),
            prompt: input["prompt"].as_str().map(str::to_owned),
            agent: input["agent"].as_str().map(str::to_owned),
            model: self.model.clone(),
            background,
            messages: Messages::unavailable(),
        };
        let turn = if continued {
            // On a resident switch the previous round's writer may have
            // detached with no final outcome yet. Reopen its continued ID,
            // never the original child's first turn.
            let logical = crate::subagent::continued_turn(native, &self.first, call);
            match self.sink.resume_subagent(native, logical, background).await {
                Ok(turn) => turn,
                Err(error) if error.kind() == io::ErrorKind::NotFound => self.sink.subagent(task).await?,
                Err(error) => return Err(error),
            }
        } else {
            self.sink.subagent(task).await?
        };
        let id = turn.id().to_owned();
        let run = turn.running_turn().is_some().then(|| ChildRun {
            turn,
            projection: Projection::default(),
        });
        if replay && run.is_some() { self.hint(); }
        if let Err(error) = self.carried.child(&self.session, native, call).await {
            eprintln!("Kuvo could not keep OpenCode's subagent: {error}");
        }
        self.children.insert(
            native.into(),
            Child {
                id,
                call: call.into(),
                run,
            },
        );
        Ok(())
    }

    fn projection_input(&self, call: &str) -> Value {
        self.projection.input(call).cloned().unwrap_or(Value::Null)
    }

    async fn child(&mut self, session: &str, event: &Event) -> io::Result<()> {
        let ended = matches!(event.kind, Kind::Succeeded | Kind::Failed | Kind::Interrupted);
        if ended { self.hint(); }
        let Some(child) = self.children.get_mut(session) else {
            if let Some(pending) = self.pending_children.get_mut(session) {
                *pending = PendingChild::NeedsReplay;
            }
            return Ok(());
        };
        let Some(run) = &mut child.run else {
            return Ok(());
        };
        if ended { return Ok(()); }
        for told in run.projection.on(event.kind, &event.data) {
            run.turn.event(told).await?;
        }
        Ok(())
    }

    fn background_started(&mut self, native: &str) {
        if let Some(child) = self.children.get(native) {
            if let Some(run) = &child.run {
                run.turn.in_background(true);
            }
            if !self.background_notified.contains(native) {
                self.background_waiting.insert(native.to_owned());
            }
        }
    }

    async fn background_notification(&mut self, id: &str, metadata: &Value, delivered: bool) {
        if metadata["source"] != "subagent" {
            return;
        }
        let Some(native) = metadata["childID"].as_str() else { return };
        if !self.children.contains_key(native) && !self.pending_children.contains_key(native) {
            return;
        }
        self.background_notified.insert(native.to_owned());
        self.background_waiting.remove(native);
        self.background_reports.insert(id.to_owned());
        if !self.sent.iter().any(|sent| sent == id) {
            self.sent.push(id.to_owned());
            if let Err(error) = self.carried.sent(&self.session, id).await {
                eprintln!("Kuvo could not keep OpenCode's subagent report: {error}");
            }
        }
        self.admitted.insert(id.to_owned());
        if delivered && self.delivered.insert(id.to_owned()) {
            self.answer = LiveAnswer::None;
        }
    }

    /// Reconstruct background work at a resident switch from OpenCode's own
    /// transcript and admitted inbox, not from a version-specific assumption.
    async fn restore_background(&mut self, rows: &[Value]) -> io::Result<()> {
        let all_rows = rows;
        // Only the latest call of each child is current. A previous completed
        // round may have used the same native session ID.
        let start = rows.iter().position(|row| row["id"] == self.first);
        let rows = &rows[start.unwrap_or(0)..];
        let mut latest = HashMap::new();
        for (at, row) in rows.iter().enumerate() {
            for part in row["content"].as_array().into_iter().flatten() {
                if part["type"] == "tool" && part["name"] == "subagent"
                    && let Some(native) = part["state"]["metadata"]["sessionID"].as_str()
                    && let Some(call) = part["id"].as_str()
                    && (start.is_some() || self.children.contains_key(native))
                {
                    latest.insert(native, (at, call, &part["state"]));
                }
            }
        }
        for (native, (at, call, state)) in latest {
            // A feed gap may have hidden both session.created and tool.progress.
            if !self.children.contains_key(native) {
                let info = self.turn.caller.read(
                    &format!("api/session/{}", server::encode(native)), Some(&self.turn.directory),
                ).await?;
                if self.unverified_children.contains(native) && !info["data"]["parentID"].is_string() {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                self.unverified_children.remove(native);
                if info["data"]["parentID"] != self.native {
                    continue;
                }
            }
            self.adopt_child(native, call, true, Some(state["input"].clone())).await?;
            if state["status"] == "completed" && state["metadata"]["status"] == "running" {
                self.background_started(native);
            }
            for row in &rows[at..] {
                if row["type"] == "synthetic" && row["metadata"]["childID"] == native
                    && let Some(id) = row["id"].as_str()
                {
                    self.background_notification(id, &row["metadata"], true).await;
                }
            }
        }
        if !self.children.is_empty() {
            let inbox = self.turn.caller.read(
                &format!("api/session/{}/inbox", self.native), Some(&self.turn.directory),
            ).await?;
            for row in inbox["data"].as_array().into_iter().flatten() {
                if row["type"] == "synthetic" && let Some(id) = row["id"].as_str() {
                    self.background_notification(id, &row["payload"]["metadata"], false).await;
                    if self.stopping && self.sent.iter().any(|sent| sent == id) {
                        self.turn.cancel_background_report(id).await;
                    }
                }
            }
        }
        if let Some(commands) = &self.commands {
            commands.restore(&self.turn.caller, &self.native, all_rows, &self.first).await;
        }
        Ok(())
    }

    async fn native_busy(&mut self) -> Option<bool> {
        let active = self.turn.caller.read("api/session/active", None).await.ok()?;
        active_id(&active["data"], &self.native)
    }

    // Drain the actual subscription, including events already queued before
    // the read. A hint arriving during a look requests just one more pass.
    async fn check_feed(&mut self, events: &mut broadcast::Receiver<Arc<Event>>) -> Option<Outcome> {
        let result = self.settled().await;
        for _ in 0..events.len() {
            match events.try_recv() {
                Ok(event) => {
                    let session = event.data["sessionID"].as_str().unwrap_or("");
                    if session == self.native || self.children.contains_key(session)
                        || self.pending_children.contains_key(session) || event.data["parentID"] == self.native
                    {
                        self.hint();
                    }
                    match self.on(&event).await {
                        Ok(Some(end)) => return Some(end),
                        Ok(None) => {}
                        Err(_) => self.hint(),
                    }
                }
                Err(broadcast::error::TryRecvError::Lagged(_)) => {
                    self.hint();
                    break;
                }
                Err(_) => break,
            }
        }
        result.filter(|_| self.owed.is_none())
    }

    async fn exited(&mut self) -> Outcome {
        self.settled().await.unwrap_or(Outcome::AgentExited(None))
    }

    async fn settled(&mut self) -> Option<Outcome> {
        if self.owed.is_none() { self.hint(); }
        match self.full_look().await {
            Some(Progress::Finished(outcome)) => {
                self.owed = None;
                Some(outcome)
            }
            Some(Progress::Working) => {
                self.owed = None;
                None
            }
            pending @ (None | Some(Progress::Undelivered)) => {
                let read = self.owed.as_mut()?;
                if Instant::now() >= read.until {
                    self.owed = None;
                    if pending.is_some() {
                        return Some(Outcome::Failed(TurnError {
                            kind: "delivery".into(), status: None, limit: None,
                            message: "OpenCode accepted a message but didn’t confirm reading it.".into(),
                        }));
                    }
                    return Some(Outcome::Failed(TurnError {
                        kind: "engine".into(), status: None, limit: None,
                        message: "Kuvo couldn’t tell whether OpenCode finished. You can send another message.".into(),
                    }));
                }
                read.due = Instant::now() + read.delay;
                read.delay = (read.delay * 2).min(Duration::from_secs(15));
                None
            }
        }
    }

    /// A POST receipt admits an input, it doesn't identify an answer. Never
    /// let the same receipt consume the look that discovered it.
    async fn receipts(&mut self, rows: &[Value]) -> io::Result<()> {
        let answer = rows.iter().rposition(|row| matches!(row["type"].as_str(), Some("assistant" | "idle")));
        for id in &self.sent {
            if self.delivered.contains(id) || self.submitting.contains(id) { continue; }
            let row = rows.iter().position(|row| row["id"] == *id);
            if row.is_some_and(|at| answer.is_some_and(|last| at < last) || id == &self.first) {
                self.delivered.insert(id.clone());
                self.answer = LiveAnswer::None;
                continue;
            }
            if id == &self.first { continue; }
            match native_input(&self.turn.caller, &self.turn.directory, &self.native, id, true).await {
                Ok(Some(NativeInput::Queued)) => {
                    self.admitted.insert(id.clone());
                }
                Ok(Some(NativeInput::Delivered(_))) => {
                    if !self.background_reports.contains(id) {
                        self.sink.event(envelope(super::events::read(id))).await?;
                    }
                    self.delivered.insert(id.clone());
                    self.answer = LiveAnswer::None;
                }
                // An unacknowledged POST retains its own receipt for later
                // reconciliation. A failed probe cannot decide its fate.
                Err(error) if self.admitted.contains(id) => return Err(error),
                Err(_) | Ok(None) => {}
            }
        }
        Ok(())
    }

    async fn write_rows(&mut self, page: &ReplayRows) -> io::Result<()> {
        let mut projection = self.projection.clone();
        let (mut told, _) = projection.replay(&page.rows, &self.first);
        if page.gap && !self.delivered.contains(&self.first) {
            told.insert(0, TurnEvent::ReplayGap);
        }
        let last = page.rows.iter().rposition(|row| matches!(row["type"].as_str(), Some("assistant" | "idle"))).unwrap_or(0);
        for mut event in told {
            self.link_event(&mut event);
            if let TurnEvent::Message { id, .. } = &event {
                // A trailing user row may still be awaiting delivery.
                if self.delivered.contains(id) || !self.sent.contains(id)
                    || !page.rows[..last].iter().any(|row| row["id"] == *id) { continue; }
            }
            self.sink.event(EventEnvelope { position: None, delivery: Delivery::Replay, event }).await?;
        }
        self.sink.event(EventEnvelope {
            position: None, delivery: Delivery::Replay, event: TurnEvent::ReplayCaughtUp,
        }).await?;
        self.projection = projection;
        Ok(())
    }

    async fn settle_children(&mut self, active: &Value) -> Option<()> {
        for (native, child) in &mut self.children {
            let Some(run) = &mut child.run else { continue };
            let busy = active_id(active, native)?;
            let page = replay_rows(&self.turn.caller, &self.turn.directory, native, "").await.ok()?;
            let first = page.rows.first()?.get("id")?.as_str()?;
            let mut projection = run.projection.clone();
            let (events, _) = projection.replay(&page.rows, first);
            for event in events { run.turn.event(event).await.ok()?; }
            run.projection = projection;
            if busy { continue; }
            let ended = read_outcome(&self.turn, native, &page.rows, Some(first)).await?;
            let mut projection = run.projection.clone();
            for event in projection.end(&ended) { run.turn.event(event).await.ok()?; }
            run.turn.finish(ended.outcome(None)).await.ok()?;
            child.run = None;
        }
        Some(())
    }

    /// The same read for restart, missing events and a possible end.
    async fn full_look(&mut self) -> Option<Progress> {
        // A complete live answer doesn't depend on reading older pages again.
        // A gap, another delivery or a conflicting end clears this evidence.
        // check_feed still drains events that arrived during the activity read.
        if matches!(self.answer, LiveAnswer::Succeeded) && !self.stopping && !self.compact
            && self.delivered.contains(&self.first) && self.submitting.is_empty()
            && self.sent.iter().all(|id| self.delivered.contains(id))
            && self.children.is_empty() && self.pending_children.is_empty() && self.unverified_children.is_empty()
            && self.saved_children.is_empty() && self.background_waiting.is_empty()
        {
            return Some(if self.native_busy().await? {
                self.answer = LiveAnswer::None;
                Progress::Working
            } else {
                Progress::Finished(Outcome::Succeeded)
            });
        }
        let page = replay_rows(&self.turn.caller, &self.turn.directory, &self.native, &self.first).await.ok()?;
        if page.queued { self.admitted.insert(self.first.clone()); }
        for child in self.saved_children.clone() {
            if self.children.contains_key(&child.native) { continue; }
            let input = page.rows.iter().flat_map(|row| row["content"].as_array().into_iter().flatten())
                .find(|part| part["id"] == child.call).map(|part| part["state"]["input"].clone());
            self.adopt_child(&child.native, &child.call, true, input).await.ok()?;
        }
        self.restore_background(&page.rows).await.ok()?;
        self.write_rows(&page).await.ok()?;
        self.receipts(&page.rows).await.ok()?;
        let status = self.turn.caller.read("api/session/active", None).await.ok()?;
        let active = &status["data"];
        let busy = active_id(active, &self.native)? || self.background_waiting.iter()
            .chain(self.children.keys()).chain(self.pending_children.keys()).chain(&self.unverified_children)
            .any(|id| active_id(active, id) == Some(true));
        let settled = self.settle_children(active).await;
        if busy {
            self.owed.as_mut()?.until = Instant::now() + RECOVERY_LIMIT;
        }
        settled?;
        // A gap may hide both a child and its permission. Only the complete
        // family can account for what is still waiting for an answer.
        if !self.stopping && !self.look().await { return None; }
        // A child outside the page may not send another event here. Keep
        // the recovery read owed until the call has been accounted for.
        if !self.unverified_children.is_empty() { return None; }
        if busy { return Some(Progress::Working); }
        // The first POST may never have happened. The native inbox can
        // still own later steers, which finish() leaves for the next turn.
        if self.waiting_for_first() {
            return Some(if self.admitted.contains(&self.first) {
                Progress::Undelivered
            } else {
                Progress::Finished(Outcome::Interrupted)
            });
        }
        if !self.submitting.is_empty() || !self.background_waiting.is_empty() { return None; }
        if !self.admitted.is_subset(&self.delivered) { return Some(Progress::Undelivered); }
        let expected = if self.compact { None } else {
            // Use native delivery order when available. A newer exact
            // receipt outside the page still rules out an older answer.
            let last = self.sent.iter().rev().find(|id| self.delivered.contains(*id)).unwrap_or(&self.first);
            let latest = page.rows.iter().rev().filter_map(|row| row["id"].as_str())
                .find(|id| self.delivered.contains(*id) && self.sent.iter().any(|sent| sent == id));
            Some(if page.rows.iter().any(|row| row["id"] == *last) { latest.unwrap_or(last) } else { last })
        };
        let ended = read_outcome(&self.turn, &self.native, &page.rows, expected).await?;
        Some(Progress::Finished(ended.outcome(self.projection.limit.clone())))
    }

    async fn finish(mut self, outcome: Outcome) {
        self.shells.stop_all();
        if let Some(commands) = &self.commands {
            commands.turn_ended(self.stopping || matches!(outcome, Outcome::Interrupted));
            for session in self.children.values().map(|child| &child.id).chain([&self.session]) {
                commands.never_started(session, HashSet::new());
            }
        }
        let ended = match &outcome {
            Outcome::Succeeded => Ended::Succeeded,
            Outcome::Failed(error) => Ended::Failed(error.clone()),
            _ => Ended::Interrupted,
        };
        for event in self.projection.end(&ended) {
            let _ = self.sink.event(envelope(event)).await;
        }
        for (_, child) in self.children.drain() {
            if let Some(run) = child.run {
                let _ = run.turn.finish(Outcome::Interrupted).await;
            }
        }
        self.asks.abort_all();
        let _ = self.sink.cancel_asks().await;
        // Only a positive receipt can retire a steer. With a lost POST
        // response, even an empty inbox can't authorize another send.
        for id in self.sent.iter().filter(|id| **id != self.first && !self.delivered.contains(*id)) {
            let has = self.admitted.contains(id) || tokio::time::timeout(ASKS_ITS_INBOX, confirmed(
                &self.turn.caller, &self.turn.directory,
                &SteerReceipt { thread: self.native.clone(), turn: self.first.clone(), message: id.clone(), holder: None },
            )).await.unwrap_or(false);
            if !has {
                continue;
            }
            let keeps = TurnEvent::Message { id: id.clone(), read: MessageRead::NextTurn };
            let _ = self.sink.event(envelope(keeps)).await;
        }
        // A receipt proves ownership even when the process died before
        // the delivery event. The start deadline still needs actual work.
        let took_prompt = self.delivered.contains(&self.first) || self.admitted.contains(&self.first);
        let ran = matches!(outcome, Outcome::Succeeded);
        super::held::close(&self._used, &self.native, &self.turn.directory).await;
        self._used.release().await;
        let written = self
            .sink
            .event(envelope(TurnEvent::Finished(TurnResult {
                outcome,
                took_prompt,
                missed: Vec::new(),
            })))
            .await;
        // (Only now that its end is written: a box making way meanwhile leaves it for the next,
        // which tells its end from OpenCode's rows if this one goes before writing it.)
        if written.is_ok() {
            self.carried.finished(&self.session, &self.first);
        }
        if ran {
            self.after.await;
        }
    }

    /// One of its permission asks, answered by the conversation's rules or by you, once.
    fn permission(&mut self, data: Value) {
        let sink = self.ask_port(data["sessionID"].as_str().unwrap_or(""));
        let turn = self.turn.clone();
        let strings = |value: &Value| -> Vec<String> {
            value
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        };
        let id = data["id"].as_str().unwrap_or("").to_owned();
        let session = data["sessionID"].as_str().unwrap_or("").to_owned();
        let Some(claim) = self.asking.claim(&id, &session, true) else { return };
        let ask = PermissionAsk {
            id: id.clone(),
            tool_call_id: data["source"]["id"].as_str().map(str::to_owned),
            action: data["action"].as_str().unwrap_or("").to_owned(),
            resources: strings(&data["resources"]),
            save: strings(&data["save"]),
            message: data["message"].as_str().map(str::to_owned),
            metadata: data["metadata"].as_object().cloned().unwrap_or_default(),
            already_weighed: false,
            unclassified: false,
        };
        self.asks.spawn(async move {
            let reply = match sink.preflight(ask.clone(), false).await {
                // (With words, or it's a person's no, which ends its turn. What else its step asks
                // has its own answer first.)
                Ok(reason @ (Preflight::Deny | Preflight::PathRefused)) => {
                    claim.alone(&turn.caller, &session).await;
                    let words = if reason == Preflight::PathRefused {
                        kuvo_os::given_path::REFUSAL
                    } else {
                        crate::permissions::NOT_ALLOWED
                    };
                    Ok(PermissionReply::denied(Some(words.into())))
                }
                // (It's allowed there, but some of its kind never is.)
                Ok(_) if ask.message.as_deref() == Some(&turn.caller.mark()) && crate::permissions::understood(&ask) => Ok(Decision::Once.into()),
                // The native reply has only once, always and reject. A
                // rejection can also refuse the session's other open steps.
                _ => sink.permission_needing_decision(ask).await,
            };
            let reply = match reply {
                Ok(reply) => reply,
                Err(error) if left_to_another(&error) => return,
                // (Never let go unchecked, and never left waiting for a decision that won't come.)
                Err(error) => PermissionReply::denied(Some(format!(
                    "Kuvo couldn't check this against your permissions, so it didn't allow it: {error}"
                ))),
            };
            let at = format!("api/session/{session}/permission/{id}/reply");
            if asks::answer(&turn.caller, Method::POST, &at, Some(&permission_reply(&reply))).await {
                claim.settle();
            }
        });
    }

    /// Only the question tool can return early. Consent and integration forms still wait.
    fn question(&mut self, form: Value) {
        let sink = self.ask_port(form["sessionID"].as_str().unwrap_or(""));
        let turn = self.turn.clone();
        let id = form["id"].as_str().unwrap_or("").to_owned();
        let session = form["sessionID"].as_str().unwrap_or("").to_owned();
        let Some(claim) = self.asking.claim(&id, &session, false) else { return };
        let mut metadata = Map::new();
        metadata.insert("kind".into(), "form".into());
        if let Some(own) = form["metadata"].as_object() {
            metadata.extend(own.clone());
        }
        let ask = QuestionAsk {
            id: id.clone(),
            title: form["title"].as_str().unwrap_or("A question").to_owned(),
            fields: form["fields"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(field)
                .collect(),
            tool_call_id: form["metadata"]["tool"]["id"].as_str().map(str::to_owned),
            metadata,
        };
        self.asks.spawn(async move {
            let at = format!("api/session/{session}/form/{id}");
            let ask_is_question = ask.metadata.get("kind").is_some_and(|kind| kind == "question");
            let answer = if ask_is_question {
                sink.post_question(ask).await
            } else {
                sink.question(ask).await
            };
            let dismissal = |words: Option<String>| match words {
                Some(words) => format!("{at}?message={}", server::encode(&words)),
                None => at.clone(),
            };
            let taken = match answer {
                Ok(Answer::Submitted(answer)) => {
                    let body = json!({"answer": answer});
                    asks::answer(&turn.caller, Method::POST, &format!("{at}/reply"), Some(&body)).await
                }
                Ok(Answer::Dismissed { reason }) => {
                    asks::answer(&turn.caller, Method::DELETE, &dismissal(reason), None).await
                }
                Err(error) if left_to_another(&error) => return,
                // (Showing the card failed: release the form with the failure so the agent
                // sees it and its turn goes on.)
                Err(error) => {
                    let what = if ask_is_question { "question" } else { "request" };
                    let words = format!("Kuvo couldn't show your {what}: {error}");
                    asks::answer(&turn.caller, Method::DELETE, &dismissal(Some(words)), None).await
                }
                Ok(Answer::Queued { .. }) => return,
            };
            if taken {
                claim.settle();
            }
        });
    }
}

/// An ask that failed here and still has someone to answer it: the next resident, where this one is
/// going away, or whoever waits for its answer already.
fn left_to_another(error: &io::Error) -> bool {
    matches!(error.kind(), io::ErrorKind::BrokenPipe | io::ErrorKind::AlreadyExists)
}

/// One of a form's fields, as the app's card shows it.
fn field(field: &Value) -> Option<Field> {
    let options = |field: &Value| -> Vec<FormOption> {
        field["options"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|option| {
                let value = option["value"].as_str()?.to_owned();
                Some(FormOption {
                    label: option["label"].as_str().unwrap_or(&value).to_owned(),
                    description: option["description"].as_str().map(str::to_owned),
                    value,
                })
            })
            .collect()
    };
    if field["hidden"] == true {
        return None;
    }
    let custom = field["custom"] == true;
    let kind = match field["type"].as_str()? {
        "string" | "number" | "integer" => FieldKind::String {
            options: options(field),
            custom,
            format: field["format"].as_str().map(str::to_owned),
        },
        "multiselect" => FieldKind::MultiSelect {
            options: options(field),
            custom,
        },
        "boolean" => FieldKind::Boolean,
        "external" => FieldKind::External {
            url: field["url"].as_str().map(str::to_owned),
        },
        _ => return None,
    };
    Some(Field {
        key: field["key"].as_str()?.to_owned(),
        title: field["title"].as_str().map(str::to_owned),
        description: field["description"].as_str().map(str::to_owned),
        required: field["required"] == true,
        kind,
    })
}

/// OpenCode's reply to a permission event: the decision, and a denial's words when it has them.
fn permission_reply(reply: &PermissionReply) -> Value {
    let mut body = json!({
        "decision": match reply.decision {
            Decision::Once => "once",
            Decision::Always => "always",
            Decision::Reject => "reject",
        }
    });
    if reply.decision == Decision::Reject
        && let Some(words) = reply.words()
    {
        body["message"] = json!(words);
    }
    body
}

fn envelope(event: TurnEvent) -> EventEnvelope {
    EventEnvelope {
        position: None,
        delivery: Delivery::Live,
        event,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_skill_switched_off_stays_off_and_one_to_ask_about_is_asked() {
        let rule = |resource: &str, effect| Rule::new("skill", resource, effect);
        let said = |held: &[Rule]| own_asks(held).iter().map(|ask| (ask["resource"].as_str().unwrap().to_owned(), ask["effect"].as_str().unwrap().to_owned())).collect::<Vec<_>>();
        let is = |resource: &str, effect: &str| (resource.to_owned(), effect.to_owned());
        assert_eq!(said(&[rule("notes", Effect::Deny), rule("deploy", Effect::Ask), rule("team-*", Effect::Deny)]), [is("deploy", "ask"), is("team-*", "ask"), is("notes", "deny")]);
    }

    /// A session's own rules are the last OpenCode goes by: a project's or a subagent's can't allow
    /// what you never do. What's to be asked isn't said, as it would let in what they hold back.
    #[test]
    fn a_session_is_told_what_is_never_allowed() {
        let held = [Rule::new("shell", "rm *", Effect::Deny), Rule::new("shell", "git push *", Effect::Ask), Rule::new("read", "*.pem", Effect::Deny)];
        assert_eq!(own_asks(&held), [
            json!({"action": "read", "resource": "*", "effect": "ask"}),
            json!({"action": "shell", "resource": "rm *", "effect": "deny"}),
        ]);
    }

    /// A conversation whose decisions come as told, the next one each time.
    struct Decides(std::sync::Mutex<std::collections::VecDeque<io::Result<PermissionReply>>>);
    impl AskSink for Decides {
        fn preflight(&self, _: PermissionAsk, _: bool) -> AdapterCall<'_, Preflight> { Box::pin(async { Ok(Preflight::NoOverride) }) }
        fn permission(&self, _: PermissionAsk) -> AdapterCall<'_, PermissionReply> {
            let next = self.0.lock().unwrap().pop_front().expect("asked once too often");
            Box::pin(async move { next })
        }
        fn question(&self, _: QuestionAsk) -> AdapterCall<'_, Answer> { Box::pin(async { Err(io::Error::other("the disk is full")) }) }
        fn cancel_ask<'a>(&'a self, _: &'a str) -> AdapterCall<'a, ()> { Box::pin(async { Ok(()) }) }
    }
    impl TurnSink for Decides {
        fn event(&self, _: EventEnvelope) -> AdapterCall<'_, ()> { Box::pin(async { Ok(()) }) }
        fn save_state(&self, _: VendorState) -> AdapterCall<'_, ()> { Box::pin(async { Ok(()) }) }
    }

    // Only OpenCode's HTTP server is a stand-in: it fails to take the first answer it's sent.
    #[tokio::test]
    async fn an_ask_is_answered_once_and_a_decision_that_fails_refuses_it_with_the_reason() {
        use http_body_util::{BodyExt, Full};
        use hyper::{Request, Response, body::{Bytes, Incoming}, service::service_fn};

        let heard = Arc::new(std::sync::Mutex::new(Vec::<(String, Value)>::new()));
        let tcp = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = tcp.local_addr().unwrap().port();
        let said = heard.clone();
        let http = tokio::spawn(async move {
            while let Ok((stream, _)) = tcp.accept().await {
                let said = said.clone();
                tokio::spawn(async move {
                    let service = service_fn(move |request: Request<Incoming>| {
                        let said = said.clone();
                        async move {
                            let at = format!("{} {}", request.method(), request.uri());
                            let bytes = request.into_body().collect().await.unwrap().to_bytes();
                            let mut said = said.lock().unwrap();
                            said.push((at, serde_json::from_slice(&bytes).unwrap_or(Value::Null)));
                            let status = if said.len() == 1 { 500 } else { 200 };
                            Ok::<_, std::convert::Infallible>(
                                Response::builder().status(status).body(Full::new(Bytes::from("{}"))).unwrap(),
                            )
                        }
                    });
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(hyper_util::rt::TokioIo::new(stream), service)
                        .await;
                });
            }
        });
        let scratch = tempfile::tempdir().unwrap();
        let server = Server::new(
            scratch.path(),
            super::super::OpenCodeProgram { executable: scratch.path().join("unused-opencode"), env: Default::default() },
        );
        let used = Use::test_http(server, port);
        let sink = Arc::new(Decides(std::sync::Mutex::new(std::collections::VecDeque::from([
            Err(io::Error::other("the rules can't be read")),
            Err(io::Error::new(io::ErrorKind::BrokenPipe, "going away")),
            Ok(Decision::Once.into()),
        ]))));
        let (control, _controls) = mpsc::unbounded_channel();
        let turn = Arc::new(Live {
            caller: used.caller(),
            native: "ses_a".into(),
            directory: scratch.path().into(),
            control,
            own: None,
        });
        let mut listener = Listener {
            first: String::new(),
            ..Listener::new(used, &turn, "ses_a".into(), Arc::new(Carried::load(scratch.path())),
                ModelRef { provider: "opencode-agent".into(), id: "default".into(), variant: None }, sink.clone(), Ledger::default())
        };
        let ask = |id: &str| json!({"id": id, "sessionID": "ses_a", "action": "shell", "resources": ["touch a"]});
        let answered = || std::mem::take(&mut *heard.lock().unwrap());

        // Heard twice, as its event and read again: one decision. It failed, so it's refused, and
        // the same answer is sent until OpenCode has it.
        listener.permission(ask("per_a"));
        listener.permission(ask("per_a"));
        while listener.asks.join_next().await.is_some() {}
        let sent = answered();
        assert_eq!(sent.len(), 2, "{sent:?}");
        assert_eq!(sent[0], sent[1]);
        assert_eq!(sent[0].0, "POST /api/session/ses_a/permission/per_a/reply");
        assert_eq!(sent[0].1["decision"], "reject");
        assert!(sent[0].1["message"].as_str().unwrap().contains("the rules can't be read"), "{sent:?}");
        heard.lock().unwrap().push(Default::default());
        // Read once more after that, it has its answer.
        listener.permission(ask("per_a"));
        assert!(listener.asks.is_empty());

        // One this resident leaves to the next isn't answered, and can be asked again.
        listener.permission(ask("per_b"));
        while listener.asks.join_next().await.is_some() {}
        assert_eq!(answered().len(), 1, "a resident going away answered");
        heard.lock().unwrap().push(Default::default());
        listener.permission(ask("per_b"));
        while listener.asks.join_next().await.is_some() {}
        let sent = answered();
        assert_eq!(sent[1..].iter().map(|(_, body)| &body["decision"]).collect::<Vec<_>>(), ["once"]);

        // A form that can't be shown is let go with why.
        heard.lock().unwrap().push(Default::default());
        listener.question(json!({"id": "frm_a", "sessionID": "ses_a", "fields": []}));
        while listener.asks.join_next().await.is_some() {}
        let sent = answered();
        assert_eq!(sent.len(), 2);
        assert!(sent[1].0.starts_with("DELETE /api/session/ses_a/form/frm_a?message="), "{sent:?}");
        assert!(sent[1].0.contains("disk"), "{sent:?}");
        http.abort();
    }


    // The store, cut, native-slot handling and request builder are real.
    // Only the OpenCode executable's HTTP server is replaced.
    #[tokio::test]
    async fn an_edited_message_opens_a_fresh_opencode_session_with_only_the_kept_history() {
        use crate::{
            inbox::{Delivery as InboxDelivery, Input, Left, Start},
            permissions::{
                ConfigLocation, Policy,
                turn::{Settings, TurnRules},
            },
            session_store::{SessionStore, TurnSnapshots},
            turn_sink::ResidentSink,
        };
        use http_body_util::{BodyExt, Full};
        use hyper::{
            Request, Response,
            body::{Bytes, Incoming},
            service::service_fn,
        };
        use std::{convert::Infallible, sync::Mutex as Plain};
        use tokio::net::TcpListener;

        let scratch = tempfile::tempdir().unwrap();
        let home = scratch.path();
        let project = home.join("project");
        std::fs::create_dir_all(&project).unwrap();
        assert!(
            std::process::Command::new("git")
                .args(["init", "-q"])
                .current_dir(&project)
                .status()
                .unwrap()
                .success()
        );
        let file = project.join("note.txt");
        std::fs::write(&file, "before").unwrap();
        let id = "ses_openEdit";
        let root = home.join("agents/sessions");
        let folder = root.join(id);
        std::fs::create_dir_all(&folder).unwrap();
        let now = crate::turn_projection::now();
        std::fs::write(folder.join("session.json"), json!({
            "id":id, "projectID":"test", "agent":"build", "location":{"directory":project},
            "model":{"providerID":"opencode-agent","id":"default"}, "time":{"created":now,"updated":now},
        }).to_string()).unwrap();
        let store = SessionStore::new(root);
        assert!(
            store
                .snapshot_start(id, "msg_remove", &project)
                .await
                .unwrap()
        );
        let user = |id: &str, text: &str| json!({"type":"user","id":id,"text":text,"time":{"created":now}});
        let answer = |id: &str, text: &str| json!({"type":"assistant","id":id,"content":[{"type":"text","text":text}]});
        assert!(
            store
                .write_messages(
                    id,
                    vec![
                        user("msg_keep", "Keep this earlier message"),
                        answer("asst_keep", "Earlier answer stays"),
                        user("msg_remove", "Remove these original words"),
                        answer("asst_remove", "Discard this answer"),
                    ]
                )
                .await
                .unwrap()
        );
        std::fs::write(&file, "after").unwrap();
        // (By a tool of the agent's: what nothing of it did stays.)
        let at = kuvo_store::now_ms_u64();
        assert!(store.write_messages(id, vec![json!({"type":"assistant","id":"asst_edit","time":{"created":at},"content":[
            {"type":"tool","id":"edit","name":"edit","state":{"status":"completed"},"time":{"created":at,"ran":at,"completed":at}}]})]).await.unwrap());
        TurnSnapshots::new(project.clone(), vec!["msg_remove".into()])
            .finish(&store, id)
            .await
            .unwrap();
        assert!(
            store
                .save_state(
                    id,
                    "opencode-agent",
                    json!({"opencodeSession":id}).as_object().unwrap().clone()
                )
                .await
                .unwrap()
        );
        let input = Input::new(
            "msg_edit".into(),
            "Replacement words".into(),
            vec![],
            InboxDelivery::Steer,
        );
        store
            .edit_resend(id, "msg_remove", input.clone(), None, None)
            .await
            .unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "before");
        // The ordinary turn writer records the accepted prompt before the native request.
        assert!(
            store
                .write_messages(id, vec![user(&input.id, &input.text)])
                .await
                .unwrap()
        );
        // As in the resident, move the replacement to starting before
        // asking the native session to take it.
        let edited = input.id.clone();
        store.edit_line(id, move |line| {
            line.find_mut(&edited).unwrap().starts = Some(Start::default());
            let left = line.leave(&edited, &Left::Starts("opencode-agent".into()));
            ((), left)
        }).await.unwrap();

        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let heard = Arc::new(Plain::new(Vec::<(String, Value)>::new()));
        let server_heard = heard.clone();
        let notes = home.to_owned();
        let http = tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                let heard = server_heard.clone();
                let notes = notes.clone();
                tokio::spawn(async move {
                    let service = service_fn(move |request: Request<Incoming>| {
                        let heard = heard.clone();
                        let notes = notes.clone();
                        async move {
                            let path = request.uri().path().to_owned();
                            let method = request.method().to_string();
                            let bytes = request.into_body().collect().await.unwrap().to_bytes();
                            let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
                            heard
                                .lock()
                                .unwrap()
                                .push((format!("{method} {path}"), body.clone()));
                            let (status, answer): (u16, Value) = match path.as_str() {
                                "/api/session" if body["id"] == id => {
                                    (409, json!({"message":"ID already exists"}))
                                }
                                "/api/session" if body.get("id").is_none() => {
                                    (200, json!({"data":{"id":"ses_fresh"}}))
                                }
                                "/api/session/ses_fresh/prompt" => {
                                    // The server has the POST and hasn't answered yet. A
                                    // replacement resident must already know its exact ID.
                                    let saved = Carried::load(&notes).all();
                                    assert_eq!(saved.len(), 1);
                                    let under = Under::of(&saved[0]).unwrap();
                                    assert_eq!(under.session, id);
                                    assert_eq!(under.native, "ses_fresh");
                                    assert_eq!(body["id"], under.first);
                                    (200, json!({}))
                                }
                                _ => (400, json!({"message":"Unexpected native request"})),
                            };
                            Ok::<_, Infallible>(
                                Response::builder()
                                    .status(status)
                                    .body(Full::new(Bytes::from(answer.to_string())))
                                    .unwrap(),
                            )
                        }
                    });
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(hyper_util::rt::TokioIo::new(tcp), service)
                        .await;
                });
            }
        });
        let server = Server::new(
            home,
            super::super::OpenCodeProgram {
                executable: home.join("unused-opencode"),
                env: Default::default(),
            },
        );
        let used = Use::test_http(server.clone(), port);
        let context = store.context(id, "opencode-agent").await.unwrap().unwrap();
        let carried = Arc::new(Carried::load(home));
        let own = OwnRuns::follow(server.clone(), store.clone());
        let conversation = Conversation::new(
            server,
            context,
            Box::new(|_| Box::pin(async {})),
            carried.clone(),
            own,
        );
        let policy = Arc::new(TurnRules {
            settings: Settings {
                home: home.into(),
                location: ConfigLocation::Desktop,
            },
            current: Policy::new(project.clone(), None),
            plan: false,
            thread: Arc::new(conversation.clone()),
            remembered: tokio::sync::watch::channel(vec![]).0,
            store: store.clone(),
            session: id.into(),
        });
        let asks = crate::live_asks::LiveAsks::start().for_turn(id.into(), input.id.clone());
        let (sink, _writes) = ResidentSink::channel(
            id.into(),
            "opencode-agent".into(),
            store,
            None,
            asks,
            None,
            None,
            policy,
        );
        let sink: Arc<dyn TurnSink> = sink;
        let model = ModelRef {
            provider: "opencode-agent".into(),
            id: "default".into(),
            variant: None,
        };
        let (native, fresh) = conversation.0.native(&used, &model, &sink).await.unwrap();
        assert_eq!((native.as_str(), fresh), ("ses_fresh", true));
        let (control, _controls) = mpsc::unbounded_channel();
        let turn = Arc::new(Live {
            caller: used.caller(),
            native: native.clone(),
            directory: project,
            control,
            own: None,
        });
        let mut reader = Listener {
            first: String::new(),
            ..Listener::new(used, &turn, id.into(), carried,
                model.clone(), sink.clone(), Ledger::default())
        };
        let turn_input = TurnInput {
            id: input.id.clone(),
            kind: TurnKind::Prompt(input.prompt()),
            model,
            instructions: String::new(),
            permissions: crate::session::PermissionMode::AskFirst,
            plan: false,
            start_cancel: Default::default(),
            bot: false,
        };
        conversation
            .0
            .send_first(
                &turn_input,
                &sink,
                &turn,
                &mut reader,
                &native,
                &input.id,
                fresh,
                false,
            )
            .await
            .unwrap();
        http.abort();
        let heard = heard.lock().unwrap();
        assert_eq!(
            heard
                .iter()
                .map(|(path, _)| path.as_str())
                .collect::<Vec<_>>(),
            [
                "POST /api/session",
                "POST /api/session",
                "POST /api/session/ses_fresh/prompt"
            ]
        );
        let prompt = &heard[2].1;
        assert_eq!(prompt["id"], input.id);
        let text = prompt["text"].as_str().unwrap();
        assert!(
            text.contains("Keep this earlier message")
                && text.contains("Earlier answer stays")
                && text.contains("Replacement words"),
            "{text}"
        );
        assert!(
            !text.contains("Remove these original words") && !text.contains("Discard this answer"),
            "{text}"
        );
    }

    /// The box's tool server, as far as it says who's a bot's (a stand-in for the box's bots).
    struct Bots(&'static [&'static str]);
    impl crate::tool_relay::NativeTools for Bots {
        fn offers_bot_tools<'a>(&'a self, session: &'a str) -> std::pin::Pin<Box<dyn std::future::Future<Output = bool> + Send + 'a>> {
            Box::pin(async move { self.0.contains(&session) })
        }
        fn routes(&self, bot: bool) -> String {
            if bot { "\n- Later: schedule_wake_up.".into() } else { "\n- Later: suggest a bot.".into() }
        }
        fn request<'a>(
            &'a self,
            _: Option<&'a str>,
            _: bool,
            message: Value,
            _: tokio_util::sync::CancellationToken,
            _: Option<mpsc::UnboundedSender<Value>>,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Value> + Send + 'a>> {
            Box::pin(async move { json!({"jsonrpc":"2.0","id":message["id"],"result":{}}) })
        }
    }
    struct NoProgram;
    impl crate::tool_relay::ToolSource for NoProgram {
        fn tools(&self, _: &str) -> Option<crate::tool_relay::Tools> { None }
    }
    struct Sink;
    impl AskSink for Sink {
        fn preflight(&self, _: PermissionAsk, _: bool) -> AdapterCall<'_, Preflight> { Box::pin(async { Ok(Preflight::NoOverride) }) }
        fn permission(&self, _: PermissionAsk) -> AdapterCall<'_, PermissionReply> { Box::pin(async { Ok(Decision::Once.into()) }) }
        fn question(&self, _: QuestionAsk) -> AdapterCall<'_, Answer> { Box::pin(async { Ok(Answer::Dismissed { reason: None }) }) }
        fn cancel_ask<'a>(&'a self, _: &'a str) -> AdapterCall<'a, ()> { Box::pin(async { Ok(()) }) }
    }
    impl TurnSink for Sink {
        fn event(&self, _: EventEnvelope) -> AdapterCall<'_, ()> { Box::pin(async { Ok(()) }) }
        fn save_state(&self, _: VendorState) -> AdapterCall<'_, ()> { Box::pin(async { Ok(()) }) }
    }

    // OpenCode's one connection to Kuvo's tools lists them for all its sessions: each session's
    // own rules leave out what the box doesn't offer its conversation. Only OpenCode's HTTP
    // server is a stand-in; it keeps each session's rules as OpenCode does.
    #[tokio::test]
    async fn each_opencode_session_is_shown_only_the_kuvo_tools_its_conversation_is_offered() {
        use http_body_util::{BodyExt, Full};
        use hyper::{Request, Response, body::{Bytes, Incoming}, service::service_fn};
        use std::{convert::Infallible, sync::Mutex as Plain};

        let scratch = tempfile::tempdir().unwrap();
        let home = scratch.path();
        let project = home.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let bot_only: Vec<String> = kuvo_store::own_tools::BOT_ONLY.iter().map(|tool| format!("kuvo_{tool}")).collect();
        let deny = |action: &str| json!({"action": action, "resource": "*", "effect": "deny"});
        let own = json!({"action": "bash", "resource": "rm *", "effect": "ask"});
        // Sessions made before, by their rules: an old plain one with none of Kuvo's, and a bot's
        // that was once denied them.
        let rules = Arc::new(Plain::new(HashMap::<String, Value>::from([
            ("ses_old".to_owned(), json!([own])),
            ("ses_bot".to_owned(), json!([own, deny("kuvo_set_job"), deny("kuvo_notify_user")])),
        ])));
        let heard = Arc::new(Plain::new(Vec::<(String, Value)>::new()));
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (kept, said) = (rules.clone(), heard.clone());
        let http = tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                let (rules, heard) = (kept.clone(), said.clone());
                tokio::spawn(async move {
                    let service = service_fn(move |request: Request<Incoming>| {
                        let (rules, heard) = (rules.clone(), heard.clone());
                        async move {
                            let (method, path) = (request.method().to_string(), request.uri().path().to_owned());
                            let bytes = request.into_body().collect().await.unwrap().to_bytes();
                            let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
                            heard.lock().unwrap().push((format!("{method} {path}"), body.clone()));
                            let mut rules = rules.lock().unwrap();
                            let answer = match (method.as_str(), path.strip_prefix("/api/session")) {
                                ("POST", Some("")) => {
                                    let id = body["id"].as_str().unwrap().to_owned();
                                    rules.insert(id.clone(), body.get("permissions").cloned().unwrap_or(json!([])));
                                    json!({"data": {"id": id}})
                                }
                                ("GET", Some(id)) => {
                                    let id = id.trim_start_matches('/');
                                    json!({"data": {"id": id, "agent": "build", "permissions": rules.get(id).cloned().unwrap_or(json!([]))}})
                                }
                                ("PATCH", Some(id)) => {
                                    rules.insert(id.trim_start_matches('/').to_owned(), body["permissions"].clone());
                                    json!({})
                                }
                                _ => json!({}),
                            };
                            Ok::<_, Infallible>(Response::new(Full::new(Bytes::from(answer.to_string()))))
                        }
                    });
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(hyper_util::rt::TokioIo::new(tcp), service)
                        .await;
                });
            }
        });
        let server = Server::new(
            home,
            super::super::OpenCodeProgram { executable: home.join("unused-opencode"), env: Default::default() },
        );
        let relay = crate::tool_relay::ToolRelay::new(home.join("run/agents/relay.json"), Arc::new(NoProgram)).unwrap();
        relay.set_native(Arc::new(Bots(&["ses_bot", "ses_newbot"])));
        server.tools_from(relay);
        let used = Use::test_http(server.clone(), port);
        let store = crate::session_store::SessionStore::new(home.join("agents/sessions"));
        let model = ModelRef { provider: "opencode-agent".into(), id: "default".into(), variant: None };
        let sink: Arc<dyn TurnSink> = Arc::new(Sink);
        let conversation = async |id: &str| {
            let folder = home.join("agents/sessions").join(id);
            std::fs::create_dir_all(&folder).unwrap();
            let now = crate::turn_projection::now();
            std::fs::write(folder.join("session.json"), json!({
                "id": id, "projectID": "test", "agent": "build", "location": {"directory": project},
                "model": {"providerID": "opencode-agent", "id": "default"}, "time": {"created": now, "updated": now},
            }).to_string()).unwrap();
            let context = store.context(id, "opencode-agent").await.unwrap().unwrap();
            let own = OwnRuns::follow(server.clone(), store.clone());
            Conversation::new(server.clone(), context, Box::new(|_| Box::pin(async {})), Arc::new(Carried::load(home)), own)
        };
        let turn = TurnInput {
            id: "turn".into(),
            kind: TurnKind::Compact { automatic: false },
            model: model.clone(),
            instructions: String::new(),
            permissions: crate::session::PermissionMode::AskFirst,
            plan: false,
            start_cancel: Default::default(),
            bot: false,
        };
        let told = |id: &str| {
            let entry = format!("PUT /api/experimental/session/{id}/instructions/entries/kuvo");
            let heard = heard.lock().unwrap();
            heard.iter().rev().find(|(said, _)| *said == entry).map(|(_, body)| body["value"].as_str().unwrap().to_owned())
        };
        let shown = |id: &str| {
            let rules = rules.lock().unwrap()[id].clone();
            let denied = |action: &str| rules.as_array().unwrap().iter().rev()
                .find(|rule| rule["action"] == action)
                .is_some_and(|rule| rule["resource"] == "*" && rule["effect"] == "deny");
            bot_only.iter().filter(|tool| !denied(tool)).cloned().collect::<Vec<_>>()
        };

        // A plain conversation's new session is made without them; a bot's, with them.
        for (id, offered) in [("ses_plain", vec![]), ("ses_newbot", bot_only.clone())] {
            let started = conversation(id).await;
            let (native, fresh) = started.0.native(&used, &model, &sink).await.unwrap();
            assert_eq!((native.as_str(), fresh), (id, true));
            started.0.prepare(&used, &native, &turn, &[]).await.unwrap();
            assert_eq!(shown(id), offered, "{id}");
            // (What they're for, told as its own instructions.)
            let later = if offered.is_empty() { "suggest a bot" } else { "schedule_wake_up" };
            assert_eq!(told(id).as_deref(), Some(format!("Kuvo's tools, also:\n- Later: {later}.").as_str()), "{id}");
        }
        // An old plain session is set at its next turn, a bot's given them back: their other
        // rules kept.
        for (id, offered) in [("ses_old", vec![]), ("ses_bot", bot_only.clone())] {
            conversation(id).await.0.prepare(&used, id, &turn, &[]).await.unwrap();
            assert_eq!(shown(id), offered, "{id}");
            assert_eq!(rules.lock().unwrap()[id][0], own, "{id}");
        }
        // A session OpenCode named itself (its ID was taken) is decided by that ID, as its calls
        // are: one that names no conversation of the box's is a plain session's.
        conversation("ses_bot").await.0.prepare(&used, "ses_named", &turn, &[]).await.unwrap();
        assert_eq!(shown("ses_named"), Vec::<String>::new());
        // Set once: a session whose rules already say so isn't changed again.
        heard.lock().unwrap().clear();
        conversation("ses_old").await.0.prepare(&used, "ses_old", &turn, &[]).await.unwrap();
        assert!(!heard.lock().unwrap().iter().any(|(said, _)| said.starts_with("PATCH")));
        // What a rule of yours holds back is asked about, where OpenCode wouldn't by itself: at the
        // session's next turn, and no longer once the rule is gone.
        let is = |action: &str, resource: &str| crate::permissions::Rule::new(action, resource, crate::permissions::Effect::Deny);
        let held = [is("read", "*.pem"), is("shell", "git push *"), is("read", "/project/keys/*")];
        conversation("ses_old").await.0.prepare(&used, "ses_old", &turn, &held).await.unwrap();
        let has = || rules.lock().unwrap()["ses_old"].as_array().unwrap().iter().filter(|rule| rule["effect"] == "ask" && rule["action"] == "read").cloned().collect::<Vec<_>>();
        assert_eq!(has(), [json!({"action": "read", "resource": "*", "effect": "ask"})], "once, and only what it doesn't ask about anyway");
        assert!(shown("ses_old").is_empty());
        assert_eq!(rules.lock().unwrap()["ses_old"][0], own);
        conversation("ses_old").await.0.prepare(&used, "ses_old", &turn, &[]).await.unwrap();
        assert!(has().is_empty() && shown("ses_old").is_empty());
        assert_eq!(rules.lock().unwrap()["ses_old"].as_array().unwrap().len(), 1 + bot_only.len());
        http.abort();
    }

    /// What the turn told the conversation of its steps: (step, state, running output).
    struct Recorder(Arc<std::sync::Mutex<Vec<(String, &'static str, Option<String>)>>>);
    impl AskSink for Recorder {
        fn preflight(&self, _: PermissionAsk, _: bool) -> AdapterCall<'_, Preflight> { Box::pin(async { Ok(Preflight::NoOverride) }) }
        fn permission(&self, _: PermissionAsk) -> AdapterCall<'_, PermissionReply> { Box::pin(async { Ok(Decision::Once.into()) }) }
        fn question(&self, _: QuestionAsk) -> AdapterCall<'_, Answer> { Box::pin(async { Ok(Answer::Dismissed { reason: None }) }) }
        fn cancel_ask<'a>(&'a self, _: &'a str) -> AdapterCall<'a, ()> { Box::pin(async { Ok(()) }) }
    }
    impl TurnSink for Recorder {
        fn event(&self, envelope: EventEnvelope) -> AdapterCall<'_, ()> {
            if let TurnEvent::Tool { id, state, metadata, .. } = envelope.event {
                let state = match state {
                    crate::session::ToolState::Running { .. } => "running",
                    crate::session::ToolState::Completed { .. } => "completed",
                    crate::session::ToolState::Failed { .. } => "failed",
                    crate::session::ToolState::Streaming(_) => "streaming",
                };
                let output = metadata.get("output").and_then(Value::as_str).map(str::to_owned);
                self.0.lock().unwrap().push((id, state, output));
            }
            Box::pin(async { Ok(()) })
        }
        fn save_state(&self, _: VendorState) -> AdapterCall<'_, ()> { Box::pin(async { Ok(()) }) }
    }

    // OpenCode's shell tool says only its shell's ID while the command runs; its server hands
    // over what the command printed by position. Only OpenCode's HTTP server is a stand-in: a
    // command that prints in stages (after one failed request), one stopped as it prints, and one
    // on an OpenCode without the route.
    #[tokio::test]
    async fn a_running_opencode_command_shows_what_it_printed_and_an_older_opencode_shows_nothing() {
        use http_body_util::Full;
        use hyper::{Request, Response, body::{Bytes, Incoming}, service::service_fn};
        use std::{convert::Infallible, sync::Mutex as Plain};

        let scratch = tempfile::tempdir().unwrap();
        let home = scratch.path();
        let project = home.join("project");
        std::fs::create_dir_all(&project).unwrap();
        // What each command printed so far; requests heard, by shell; one failure to come.
        let printed = Arc::new(Plain::new(String::new()));
        let heard = Arc::new(Plain::new(Vec::<String>::new()));
        let failures = Arc::new(Plain::new(1));
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (kept, said, failing) = (printed.clone(), heard.clone(), failures.clone());
        let http = tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                let (printed, heard, failures) = (kept.clone(), said.clone(), failing.clone());
                tokio::spawn(async move {
                    let service = service_fn(move |request: Request<Incoming>| {
                        let (printed, heard, failures) = (printed.clone(), heard.clone(), failures.clone());
                        async move {
                            let path = request.uri().path().to_owned();
                            let query: HashMap<String, u64> = request.uri().query().unwrap_or("").split('&')
                                .filter_map(|pair| pair.split_once('='))
                                .filter_map(|(key, value)| Some((key.to_owned(), value.parse().ok()?)))
                                .collect();
                            let shell = path.strip_prefix("/api/shell/").and_then(|rest| rest.strip_suffix("/output"));
                            if let Some(shell) = shell {
                                heard.lock().unwrap().push(shell.to_owned());
                            }
                            let (status, body) = match shell {
                                Some("sh_new") if std::mem::replace(&mut *failures.lock().unwrap(), 0) > 0 => {
                                    (500, json!({"message": "Busy."}).to_string())
                                }
                                Some("sh_new" | "sh_stop") => {
                                    let printed = printed.lock().unwrap();
                                    let size = printed.len() as u64;
                                    let from = query["cursor"].min(size);
                                    let to = (from + query["limit"]).min(size);
                                    let page = &printed[from as usize..to as usize];
                                    (200, json!({"location": {}, "data": {"output": page, "cursor": to, "size": size, "truncated": false}}).to_string())
                                }
                                // (An older OpenCode: no such route.)
                                Some(_) => (404, String::new()),
                                None => (200, json!({}).to_string()),
                            };
                            Ok::<_, Infallible>(Response::builder().status(status).body(Full::new(Bytes::from(body))).unwrap())
                        }
                    });
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(hyper_util::rt::TokioIo::new(tcp), service)
                        .await;
                });
            }
        });
        let server = Server::new(
            home,
            super::super::OpenCodeProgram { executable: home.join("unused-opencode"), env: Default::default() },
        );
        let used = Use::test_http(server, port);
        let (control, controls) = mpsc::unbounded_channel();
        let turn = Arc::new(Live { caller: used.caller(), native: "ses_run".into(), directory: project, control, own: None });
        let told = Arc::new(Plain::new(Vec::new()));
        let reader = Listener {
            first: String::new(),
            ..Listener::new(used, &turn, "ses_run".into(), Arc::new(Carried::load(home)),
                ModelRef { provider: "opencode-agent".into(), id: "default".into(), variant: None }, Arc::new(Recorder(told.clone())), Ledger::default())
        };
        let (events, feed) = broadcast::channel(64);
        let running = tokio::spawn(reader.run(feed, controls));
        let send = |name: &str, data: Value| {
            let mut data = data;
            data["sessionID"] = "ses_run".into();
            events.send(Arc::new(Event { kind: Kind::of(name), name: name.into(), data })).unwrap();
        };
        let outputs = |call: &str| -> Vec<String> {
            told.lock().unwrap().iter()
                .filter(|(id, state, _)| id == call && *state == "running")
                .filter_map(|(_, _, output)| output.clone())
                .collect()
        };
        let asked = |shell: &str| heard.lock().unwrap().iter().filter(|heard| *heard == shell).count();
        let until = async |what: &dyn Fn() -> bool| {
            for _ in 0..250 {
                if what() {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            panic!("never came");
        };

        // A command starts and prints in stages: its step shows each, in order.
        send("session.tool.called", json!({"id": "call_1", "name": "shell", "input": {"command": "make"}}));
        send("session.tool.progress", json!({"id": "call_1", "metadata": {"shellID": "sh_new"}}));
        printed.lock().unwrap().push_str("one\n");
        until(&|| outputs("call_1").last().is_some_and(|output| output == "one\n")).await;
        printed.lock().unwrap().push_str("two\n");
        until(&|| outputs("call_1").last().is_some_and(|output| output == "one\ntwo\n")).await;
        assert_eq!(outputs("call_1"), ["one\n", "one\ntwo\n"]);
        // (It went on after its server failed once.)
        assert!(asked("sh_new") > 2);

        // It ends: its result is OpenCode's own, and it's no longer asked for.
        send("session.tool.success", json!({"id": "call_1", "content": [{"type": "text", "text": "one\ntwo\n"}], "metadata": {}}));
        until(&|| told.lock().unwrap().iter().any(|(id, state, _)| id == "call_1" && *state == "completed")).await;
        let last = told.lock().unwrap().last().cloned().unwrap();
        assert_eq!(last, ("call_1".into(), "completed", None));
        tokio::time::sleep(Duration::from_millis(300)).await;
        let after = asked("sh_new");
        tokio::time::sleep(Duration::from_millis(1000)).await;
        assert_eq!(asked("sh_new"), after);

        // Stopped while it prints (#5594): OpenCode's word on it is only that it was aborted,
        // with its shell's ID; its step keeps the last it showed.
        printed.lock().unwrap().push_str("three\n");
        send("session.tool.called", json!({"id": "call_4", "name": "shell", "input": {"command": "make again"}}));
        send("session.tool.progress", json!({"id": "call_4", "metadata": {"shellID": "sh_stop"}}));
        until(&|| outputs("call_4").last().is_some_and(|output| output == "one\ntwo\nthree\n")).await;
        send("session.tool.failed", json!({"id": "call_4", "error": {"type": "aborted", "message": "Tool execution aborted"}, "metadata": {"shellID": "sh_stop"}}));
        until(&|| told.lock().unwrap().iter().any(|(id, state, _)| id == "call_4" && *state == "failed")).await;
        let stopped = told.lock().unwrap().iter().rfind(|(id, ..)| id == "call_4").cloned().unwrap();
        assert_eq!(stopped, ("call_4".into(), "failed", Some("one\ntwo\nthree\n".into())));

        // An older OpenCode has no such route: asked once, nothing shown, no more asked.
        send("session.tool.called", json!({"id": "call_2", "name": "shell", "input": {"command": "ls"}}));
        send("session.tool.progress", json!({"id": "call_2", "metadata": {"shellID": "sh_old"}}));
        until(&|| asked("sh_old") == 1).await;
        // (Its answer heard by the box before the next command starts.)
        tokio::time::sleep(Duration::from_millis(300)).await;
        send("session.tool.called", json!({"id": "call_3", "name": "shell", "input": {"command": "pwd"}}));
        send("session.tool.progress", json!({"id": "call_3", "metadata": {"shellID": "sh_older"}}));
        tokio::time::sleep(Duration::from_millis(1000)).await;
        assert_eq!((asked("sh_old"), asked("sh_older")), (1, 0));
        assert!(outputs("call_2").is_empty() && outputs("call_3").is_empty());
        send("session.tool.success", json!({"id": "call_2", "content": [{"type": "text", "text": "a\n"}], "metadata": {}}));
        until(&|| told.lock().unwrap().iter().any(|(id, state, _)| id == "call_2" && *state == "completed")).await;

        drop(events);
        running.await.unwrap();
        http.abort();
    }

    #[test]
    fn its_question_form_is_the_apps_card() {
        let form = json!([
            {"key": "q0", "title": "Size", "description": "Which size?", "type": "string", "custom": true,
             "options": [{"value": "Small", "label": "Small", "description": "A little"}, {"value": "Large", "label": "Large"}]},
            {"key": "q1", "type": "multiselect", "options": [{"value": "Red", "label": "Red"}]},
            {"key": "q2", "type": "string", "hidden": true},
        ]);
        let fields: Vec<Field> = form.as_array().unwrap().iter().filter_map(field).collect();
        assert_eq!(fields.len(), 2);
        let FieldKind::String {
            options, custom, ..
        } = &fields[0].kind
        else {
            panic!("a choice")
        };
        assert!(*custom);
        assert_eq!(
            (options[0].value.as_str(), options[0].description.as_deref()),
            ("Small", Some("A little"))
        );
        assert!(matches!(fields[1].kind, FieldKind::MultiSelect { .. }));
    }

    // A question card that can't be saved must not leave OpenCode's native question form waiting:
    // the form is released with the failure, while a resident going away leaves it for the next one.
    #[tokio::test]
    async fn a_question_that_cannot_be_saved_is_released_with_its_failure_but_handover_keeps_it() {
        use http_body_util::Full;
        use hyper::{Request, Response, body::{Bytes, Incoming}, service::service_fn};
        use std::{convert::Infallible, sync::Mutex as Plain};

        let scratch = tempfile::tempdir().unwrap();
        let home = scratch.path();
        let project = home.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let heard = Arc::new(Plain::new(Vec::<String>::new()));
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let said = heard.clone();
        let http = tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                let said = said.clone();
                tokio::spawn(async move {
                    let service = service_fn(move |request: Request<Incoming>| {
                        let said = said.clone();
                        async move {
                            said.lock().unwrap().push(format!("{} {}", request.method().as_str(), request.uri()));
                            Ok::<_, Infallible>(Response::new(Full::new(Bytes::from("{}"))))
                        }
                    });
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(hyper_util::rt::TokioIo::new(tcp), service)
                        .await;
                });
            }
        });
        struct Failing;
        impl AskSink for Failing {
            fn preflight(&self, _: PermissionAsk, _: bool) -> AdapterCall<'_, Preflight> { Box::pin(async { Ok(Preflight::NoOverride) }) }
            fn permission(&self, _: PermissionAsk) -> AdapterCall<'_, PermissionReply> { Box::pin(async { Ok(Decision::Once.into()) }) }
            fn question(&self, _: QuestionAsk) -> AdapterCall<'_, Answer> { Box::pin(async { Ok(Answer::Dismissed { reason: None }) }) }
            fn post_question(&self, ask: QuestionAsk) -> AdapterCall<'_, Answer> {
                Box::pin(async move {
                    if ask.id == "frm_handover" {
                        Err(io::Error::new(io::ErrorKind::BrokenPipe, "The coding agents are stopping."))
                    } else {
                        Err(io::Error::new(io::ErrorKind::NotADirectory, "open-questions-v1 is not a folder"))
                    }
                })
            }
            fn cancel_ask<'a>(&'a self, _: &'a str) -> AdapterCall<'a, ()> { Box::pin(async { Ok(()) }) }
        }
        impl TurnSink for Failing {
            fn event(&self, _: EventEnvelope) -> AdapterCall<'_, ()> { Box::pin(async { Ok(()) }) }
            fn save_state(&self, _: VendorState) -> AdapterCall<'_, ()> { Box::pin(async { Ok(()) }) }
        }
        let server = Server::new(
            home,
            super::super::OpenCodeProgram { executable: home.join("unused-opencode"), env: Default::default() },
        );
        let used = Use::test_http(server, port);
        let (control, _controls) = mpsc::unbounded_channel();
        let turn = Arc::new(Live { caller: used.caller(), native: "ses_run".into(), directory: project.clone(), control, own: None });
        let mut reader = Listener {
            first: String::new(),
            ..Listener::new(used, &turn, "ses_run".into(), Arc::new(Carried::load(home)),
                ModelRef { provider: "opencode-agent".into(), id: "default".into(), variant: None }, Arc::new(Failing), Ledger::default())
        };
        let form = |id: &str| json!({"id": id, "sessionID": "ses_run", "title": "Pick", "fields": [], "metadata": {"kind": "question"}});
        reader.question(form("frm_storage"));
        reader.question(form("frm_handover"));
        let mut released = None;
        for _ in 0..250 {
            released = heard.lock().unwrap().iter().find(|line| line.starts_with("DELETE ") && line.contains("frm_storage")).cloned();
            if released.is_some() { break; }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let released = released.expect("the failed card's native form is released");
        let query = released.split_once("?message=").expect("with the failure's words").1;
        let words = percent_encoding::percent_decode_str(query).decode_utf8_lossy();
        assert!(words.contains("couldn't show your question") && words.contains("open-questions-v1 is not a folder"), "{words}");
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert!(heard.lock().unwrap().iter().all(|line| !line.contains("frm_handover")), "handover leaves the form for the next resident");
        http.abort();
    }

    // A box making way as a turn ends leaves that turn for the next box until its end is written
    // here: gone first, the next box would never tell its end if this one went before writing it.
    // The conversation's next turn, begun as it ends, stays left too.
    #[tokio::test]
    async fn a_turn_ending_is_left_for_the_next_box_until_its_end_is_written() {
        use std::sync::Mutex as Plain;

        let scratch = tempfile::tempdir().unwrap();
        let home = scratch.path();
        let under = |first: &str| Under {
            session: "ses_run".into(),
            turn: format!("turn_{first}"),
            native: "ses_run".into(),
            directory: home.to_string_lossy().into_owned(),
            held: false,
            first: first.into(),
            sent: vec![first.into()],
            compact: false,
            children: vec![],
        };
        let carried = Arc::new(Carried::load(home));
        carried.begun(&under("msg_1")).unwrap();
        struct Writing {
            carried: Arc<Carried>,
            /// The turns left as its end was written.
            left: Plain<Option<Vec<String>>>,
            next: Under,
        }
        impl AskSink for Writing {
            fn preflight(&self, _: PermissionAsk, _: bool) -> AdapterCall<'_, Preflight> { Box::pin(async { Ok(Preflight::NoOverride) }) }
            fn permission(&self, _: PermissionAsk) -> AdapterCall<'_, PermissionReply> { Box::pin(async { Ok(Decision::Once.into()) }) }
            fn question(&self, _: QuestionAsk) -> AdapterCall<'_, Answer> { Box::pin(async { Ok(Answer::Dismissed { reason: None }) }) }
            fn cancel_ask<'a>(&'a self, _: &'a str) -> AdapterCall<'a, ()> { Box::pin(async { Ok(()) }) }
        }
        impl TurnSink for Writing {
            fn event(&self, envelope: EventEnvelope) -> AdapterCall<'_, ()> {
                Box::pin(async move {
                    if matches!(envelope.event, TurnEvent::Finished(_)) {
                        let left = self.carried.all().into_iter().filter_map(|note| note.turn).collect();
                        *self.left.lock().unwrap() = Some(left);
                        self.carried.begun(&self.next).unwrap();
                    }
                    Ok(())
                })
            }
            fn save_state(&self, _: VendorState) -> AdapterCall<'_, ()> { Box::pin(async { Ok(()) }) }
        }
        let sink = Arc::new(Writing { carried: carried.clone(), left: Plain::new(None), next: under("msg_2") });
        let server = Server::new(
            home,
            super::super::OpenCodeProgram { executable: home.join("unused-opencode"), env: Default::default() },
        );
        let used = Use::test_http(server, 0);
        let (control, _controls) = mpsc::unbounded_channel();
        let turn = Arc::new(Live { caller: used.caller(), native: "ses_run".into(), directory: home.to_owned(), control, own: None });
        let reader = Listener {
            first: "msg_1".into(),
            ..Listener::new(used, &turn, "ses_run".into(), carried.clone(),
                ModelRef { provider: "opencode-agent".into(), id: "default".into(), variant: None }, sink.clone(), Ledger::default())
        };
        reader.finish(Outcome::Succeeded).await;
        assert_eq!(sink.left.lock().unwrap().clone(), Some(vec!["turn_msg_1".to_owned()]), "left until its end is written");
        let left = carried.all().into_iter().filter_map(|note| note.turn).collect::<Vec<_>>();
        assert_eq!(left, vec!["turn_msg_2".to_owned()], "the next turn stays left");
    }

    // A steer stays in the line when neither the POST nor the inbox proves delivery.
    #[tokio::test]
    async fn a_prompt_before_the_last_page_still_replays_its_answer_and_end() {
        use http_body_util::Full;
        use hyper::{Request, Response, body::{Bytes, Incoming}, service::service_fn};
        use std::convert::Infallible;

        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let http = tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let service = service_fn(|request: Request<Incoming>| async move {
                        let path = request.uri().path();
                        let first = json!({"type":"user","id":"msg_first","time":{"created":1}});
                        let page = if path.ends_with("/inbox") {
                            json!({"data":[]})
                        } else if path.ends_with("/message/msg_first") {
                            json!({"data":first})
                        } else if request.uri().query().unwrap_or_default().contains("cursor=older") {
                            json!({"data":[first]})
                        } else {
                            let mut rows = vec![
                                json!({"id":"msg_end","type":"idle","outcome":"succeeded"}),
                                json!({"id":"msg_last","type":"assistant","time":{"created":9,"completed":10},
                                    "content":[{"type":"text","text":"Last words"}]}),
                            ];
                            rows.extend((0..198).map(|n| json!({"id":format!("msg_{n}"),"type":"synthetic"})));
                            let cursor = path.contains("ses_pages").then(|| json!({"next":"older"}));
                            json!({"data":rows,"cursor":cursor})
                        };
                        Ok::<_, Infallible>(Response::new(Full::new(Bytes::from(page.to_string()))))
                    });
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(hyper_util::rt::TokioIo::new(tcp), service).await;
                });
            }
        });
        let scratch = tempfile::tempdir().unwrap();
        let home = scratch.path();
        let server = Server::new(home, super::super::OpenCodeProgram {
            executable: home.join("unused-opencode"), env: Default::default(),
        });
        let used = Use::test_http(server, port);
        for (native, gap) in [("ses_pages", false), ("ses_short", true)] {
            let page = replay_rows(&used.caller(), home, native, "msg_first").await.unwrap();
            assert_eq!(page.gap, gap);
            assert!(!page.queued);
            let (events, end) = Projection::default().replay(&page.rows, "msg_first");
            assert!(matches!(end, Some(Ended::Succeeded)));
            assert!(events.iter().any(|event| matches!(event, TurnEvent::TextSnapshot { text, .. } if text == "Last words")));
        }
        http.abort();
    }

    use std::sync::Mutex as Plain;

    #[derive(Default)]
    struct Heard { store: Option<crate::session_store::SessionStore>, text: Plain<String>, slow: std::sync::atomic::AtomicBool, read: Plain<Vec<String>>, kept: Plain<Vec<String>>, missed: Plain<Vec<String>> }
    impl AskSink for Heard {
        fn preflight(&self, _: PermissionAsk, _: bool) -> AdapterCall<'_, Preflight> { Box::pin(async { Ok(Preflight::NoOverride) }) }
        fn permission(&self, _: PermissionAsk) -> AdapterCall<'_, PermissionReply> { Box::pin(async { Ok(Decision::Once.into()) }) }
        fn question(&self, _: QuestionAsk) -> AdapterCall<'_, Answer> { Box::pin(async { Ok(Answer::Dismissed { reason: None }) }) }
        fn cancel_ask<'a>(&'a self, _: &'a str) -> AdapterCall<'a, ()> { Box::pin(async { Ok(()) }) }
    }
    impl TurnSink for Heard {
        fn subagent(&self, task: Task) -> AdapterCall<'_, ChildTurn> {
            let store = self.store.clone().unwrap();
            Box::pin(async move { ChildTurn::start(store, None, "ses_run", "msg_first", task).await })
        }
        fn event(&self, envelope: EventEnvelope) -> AdapterCall<'_, ()> {
            Box::pin(async move {
                if self.slow.swap(false, Ordering::SeqCst) {
                    tokio::time::pause();
                    tokio::time::advance(Duration::from_secs(9)).await;
                    tokio::time::resume();
                    tokio::task::yield_now().await;
                }
                match envelope.event {
                    TurnEvent::TextDelta { delta, .. } => self.text.lock().unwrap().push_str(&delta),
                    TurnEvent::TextSnapshot { text, .. } => *self.text.lock().unwrap() = text,
                    TurnEvent::Message { id, read: MessageRead::NextTurn } => self.kept.lock().unwrap().push(id),
                    TurnEvent::Message { id, read: MessageRead::Now } => self.read.lock().unwrap().push(id),
                    TurnEvent::Finished(result) => *self.missed.lock().unwrap() = result.missed,
                    _ => {}
                }
                Ok(())
            })
        }
        fn save_state(&self, _: VendorState) -> AdapterCall<'_, ()> { Box::pin(async { Ok(()) }) }
    }

    fn replay_listener(home: &Path, port: u16) -> (Listener, Arc<Heard>) {
        let sink = Arc::new(Heard::default());
        let server = Server::new(
            home,
            super::super::OpenCodeProgram { executable: home.join("unused-opencode"), env: Default::default() },
        );
        let used = Use::test_http(server, port);
        let (control, _controls) = mpsc::unbounded_channel();
        let turn = Arc::new(Live { caller: used.caller(), native: "ses_run".into(), directory: home.to_owned(), control, own: None });
        let reader = Listener {
            first: "msg_first".into(),
            ..Listener::new(used, &turn, "ses_run".into(), Arc::new(Carried::load(home)),
                ModelRef { provider: "opencode-agent".into(), id: "default".into(), variant: None }, sink.clone(), Ledger::default())
        };
        (reader, sink)
    }

    #[derive(Default)]
    struct Snapshot {
        busy: std::sync::atomic::AtomicBool,
        child: std::sync::atomic::AtomicBool,
        paged: std::sync::atomic::AtomicBool,
        older_page_read: std::sync::atomic::AtomicBool,
        blocked: std::sync::atomic::AtomicBool,
        reading: tokio::sync::Notify,
        rows: Plain<Vec<Value>>,
        fail: std::sync::atomic::AtomicBool,
        slow: std::sync::atomic::AtomicBool,
    }

    async fn snapshot() -> (Arc<Snapshot>, u16, tokio::task::JoinHandle<()>) {
        use http_body_util::Full;
        use hyper::{Request, Response, body::{Bytes, Incoming}, service::service_fn};
        let socket = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = socket.local_addr().unwrap().port();
        let state = Arc::new(Snapshot::default());
        let current = state.clone();
        let http = tokio::spawn(async move {
            while let Ok((tcp, _)) = socket.accept().await {
                let state = current.clone();
                tokio::spawn(async move {
                    let service = service_fn(move |request: Request<Incoming>| {
                        let state = state.clone();
                        async move {
                            if state.slow.swap(false, Ordering::SeqCst) {
                                // Move the clock while this request is in flight.
                                tokio::time::pause();
                                tokio::time::advance(Duration::from_secs(9)).await;
                                tokio::time::resume();
                            }
                            let (status, body) = match request.uri().path() {
                                "/api/session/active" if state.busy.load(Ordering::SeqCst) => (200, json!(["ses_run"])),
                                "/api/session/active" if state.child.load(Ordering::SeqCst) => (200, json!(["ses_child"])),
                                "/api/session/ses_child" if !state.child.load(Ordering::SeqCst) =>
                                    (200, json!({"parentID":"another"})),
                                "/api/session/ses_child/message" if state.child.load(Ordering::SeqCst) =>
                                    (200, json!([{"type":"user","id":"msg_child"}])),
                                "/api/session/ses_child/permission" => (200, json!([{"id":"ask","sessionID":"ses_child","action":"shell"}])),
                                "/api/session/active" | "/api/session/ses_run/inbox" => (200, json!([])),
                                p if p.ends_with("/form") || p.ends_with("/permission") || p.ends_with("/interrupt") => (200, json!([])),
                                "/api/session/ses_run/message" if state.blocked.load(Ordering::SeqCst) => {
                                    state.reading.notify_one();
                                    std::future::pending().await
                                }
                                "/api/session/ses_run/message" if state.paged.load(Ordering::SeqCst) => {
                                    if request.uri().query().unwrap().contains("cursor=") {
                                        state.older_page_read.store(true, Ordering::SeqCst);
                                        return Ok(Response::new(Full::new(Bytes::from(r#"{"data":[]}"#))));
                                    }
                                    let page = json!({"data":[{"type":"user","id":"msg_012345678000ABCDEFGHIJKLMN","time":{"created":1}}],
                                        "cursor":{"next":"older"}});
                                    return Ok(Response::new(Full::new(Bytes::from(page.to_string()))));
                                }
                                "/api/session/ses_run/message" if state.fail.swap(false, Ordering::SeqCst) => (503, Value::Null),
                                "/api/session/ses_run/message" => {
                                    let limit = if request.uri().query().unwrap_or_default().contains("limit=10&") { 10 } else { 200 };
                                    let rows: Vec<_> = state.rows.lock().unwrap().iter().rev().take(limit).cloned().collect();
                                    (200, Value::Array(rows))
                                }
                                _ => (404, Value::Null),
                            };
                            Ok::<_, std::convert::Infallible>(Response::builder().status(status)
                                .body(Full::new(Bytes::from(json!({"data":body}).to_string()))).unwrap())
                        }
                    });
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(hyper_util::rt::TokioIo::new(tcp),service).await;
                });
            }
        });
        (state, port, http)
    }

    fn final_rows() -> Vec<Value> {
        vec![json!({"type":"user","id":"msg_first"}),
             json!({"type":"assistant","id":"last","time":{"completed":2},"content":[{"type":"text","text":"last words"}]}),
             json!({"type":"idle","id":"end","outcome":"succeeded"})]
    }

    fn reading(home: &Path, port: u16) -> (Listener, Arc<Heard>) {
        let (mut reader, sink) = replay_listener(home, port);
        reader.sent.push(reader.first.clone());
        reader.delivered.insert(reader.first.clone());
        reader.hint();
        (reader, sink)
    }

    #[tokio::test]
    async fn a_receipt_found_in_recovery_needs_an_answer_of_its_own() {
        let (state, port, http) = snapshot().await;
        let scratch = tempfile::tempdir().unwrap();
        let (mut reader, _) = reading(scratch.path(), port);
        reader.sent.push("wake".into());
        reader.admitted.insert("wake".into());
        reader.answer = LiveAnswer::Succeeded;
        let mut rows = final_rows();
        rows.insert(1, json!({"type":"user","id":"wake"}));
        reader.receipts(&rows).await.unwrap();
        assert!(reader.delivered.contains("wake"));
        state.fail.store(true, Ordering::SeqCst);
        assert!(!matches!(reader.settled().await, Some(Outcome::Succeeded)));
        *state.rows.lock().unwrap() = rows;
        assert!(matches!(reader.settled().await, Some(Outcome::Succeeded)));
        http.abort();
    }

    #[tokio::test]
    async fn a_resumed_child_whose_parent_lookup_failed_prevents_early_success() {
        let (state, port, http) = snapshot().await;
        let scratch = tempfile::tempdir().unwrap();
        let (mut reader, _) = reading(scratch.path(), port);
        reader.owed = None;
        state.child.store(true, Ordering::SeqCst);
        *state.rows.lock().unwrap() = final_rows();
        for (kind, mut data) in [
            (Kind::ToolCalled, json!({"id":"again","name":"subagent","input":{"sessionID":"ses_child"}})),
            (Kind::ToolSucceeded, json!({"id":"again","metadata":{"sessionID":"ses_child","status":"running"}})),
            (Kind::StepStarted, json!({})),
            (Kind::TextEnded, json!({"text":"Parent done"})),
            (Kind::StepEnded, json!({"finish":"stop"})),
            (Kind::Succeeded, json!({})),
        ] {
            data["sessionID"] = json!("ses_run");
            data["assistantMessageID"] = json!("last");
            reader.on(&Event { kind, data, name: String::new() }).await.unwrap();
        }
        assert!(reader.settled().await.is_none());
        assert!(reader.owed.is_some());
        state.child.store(false, Ordering::SeqCst);
        assert!(reader.settled().await.is_none(), "the transcript still lacks the call");
        let mut rows = final_rows();
        rows.insert(1, json!({"type":"assistant","id":"task","time":{"completed":1},"content":[
            {"id":"again","type":"tool","name":"subagent","state":{"status":"completed",
                "metadata":{"sessionID":"ses_child","status":"running"}}}]}));
        *state.rows.lock().unwrap() = rows;
        assert!(matches!(reader.settled().await, Some(Outcome::Succeeded)), "a verified different parent does not hold us");
        http.abort();
    }

    #[tokio::test]
    async fn a_saved_final_answer_and_idle_settle_the_live_turn_even_if_history_is_unreadable() {
        let (state, port, http) = snapshot().await;
        let scratch = tempfile::tempdir().unwrap();
        for case in ["complete", "missing", "later", "gap", "busy", "tools"] {
            let (mut reader, sink) = replay_listener(scratch.path(), port);
            reader.sent = vec![reader.first.clone(), "wake".into()];
            reader.admitted.extend(reader.sent.iter().cloned());
            let mut feed = vec![
                (Kind::InboxDelivered, json!({"inboxID":"msg_first"})),
                (Kind::InboxDelivered, json!({"inboxID":"wake"})),
                (Kind::StepStarted, json!({})),
                (Kind::TextEnded, json!({"text":"the report"})),
                (Kind::StepEnded, json!({"finish":if case == "tools" { "tool-calls" } else { "stop" }})),
                (Kind::Succeeded, json!({})),
            ];
            if case == "missing" || case == "later" {
                let wake = feed.remove(1);
                if case == "later" { feed.push(wake); }
            }
            if case == "gap" { feed.push((Kind::Reconnected, json!({}))); }
            for (kind, mut data) in feed {
                data["sessionID"] = json!("ses_run");
                data["assistantMessageID"] = json!("last");
                reader.on(&Event { kind, data, name: String::new() }).await.unwrap();
            }
            assert_eq!(&*sink.text.lock().unwrap(), "the report");
            *state.rows.lock().unwrap() = final_rows();
            state.fail.store(case != "missing", Ordering::SeqCst);
            state.busy.store(case == "busy", Ordering::SeqCst);
            reader.owed.as_mut().unwrap().until = Instant::now();
            let result = reader.settled().await;
            match case {
                "complete" => assert!(matches!(result, Some(Outcome::Succeeded)), "{result:?}"),
                "missing" => {
                    assert!(matches!(&result, Some(Outcome::Failed(error)) if error.kind == "delivery"), "{result:?}");
                    reader.finish(result.unwrap()).await;
                    assert_eq!(&*sink.kept.lock().unwrap(), &["wake"]);
                }
                _ => assert!(!matches!(result, Some(Outcome::Succeeded)), "{case}"),
            }
        }
        http.abort();
    }

    #[tokio::test]
    async fn one_look_finds_the_parent_behind_nine_assistant_steps_and_idle() {
        let (state, port, http) = snapshot().await;
        let scratch = tempfile::tempdir().unwrap();
        let (mut reader, _) = reading(scratch.path(), port);
        let mut rows = final_rows();
        rows.splice(1..1, (0..8).map(|n| json!({"type":"assistant","id":format!("step{n}"),"time":{"completed":1}})));
        *state.rows.lock().unwrap() = rows;
        assert!(matches!(reader.settled().await, Some(Outcome::Succeeded)));
        http.abort();
    }

    #[tokio::test]
    async fn a_shell_report_taken_during_the_turn_belongs_to_that_prompt_only() {
        let (state, port, http) = snapshot().await;
        let scratch = tempfile::tempdir().unwrap();
        let (mut reader, _) = reading(scratch.path(), port);
        let mut rows = final_rows();
        rows.splice(1..1, [
            json!({"type":"assistant","id":"command","time":{"completed":1}}),
            json!({"type":"synthetic","id":"report","metadata":{"source":"shell"}}),
        ]);
        *state.rows.lock().unwrap() = rows;
        assert!(matches!(reader.settled().await, Some(Outcome::Succeeded)));
        reader.sent.push("newer".into());
        reader.delivered.insert("newer".into());
        assert!(reader.settled().await.is_none());
        http.abort();
    }

    #[tokio::test]
    async fn restoring_a_child_report_cannot_consume_the_owed_look() {
        let (state, port, http) = snapshot().await;
        let scratch = tempfile::tempdir().unwrap();
        let (mut reader, _) = reading(scratch.path(), port);
        reader.children.insert("child".into(), Child { id:"child".into(), call:"call".into(), run:None });
        let mut rows = final_rows();
        rows.splice(1..1, [
            json!({"type":"assistant","id":"task","time":{"completed":1},"content":[
                {"id":"call","type":"tool","name":"subagent","state":{"status":"completed","metadata":{"sessionID":"child","status":"running"}}}]}),
            json!({"type":"synthetic","id":"report","metadata":{"childID":"child","source":"subagent"}}),
        ]);
        *state.rows.lock().unwrap() = rows;
        reader.hint();
        assert!(matches!(reader.settled().await, Some(Outcome::Succeeded)));
        assert!(reader.delivered.contains("report"));
        http.abort();
    }

    #[tokio::test]
    async fn slow_storage_after_a_failed_startup_snapshot_keeps_the_look() {
        let (state, port, http) = snapshot().await;
        let scratch = tempfile::tempdir().unwrap();
        let (mut reader, sink) = reading(scratch.path(), port);
        *state.rows.lock().unwrap() = final_rows();
        reader.delivered.clear();
        state.fail.store(true, Ordering::SeqCst);
        assert!(reader.settled().await.is_none());
        sink.slow.store(true, Ordering::SeqCst);
        let mut outcome = reader.settled().await;
        if outcome.is_none() {
            assert!(reader.owed.is_some(), "the retry was cancelled without another look");
            outcome = reader.settled().await;
        }
        assert!(matches!(outcome, Some(Outcome::Succeeded)));
        assert_eq!(&*sink.text.lock().unwrap(), "last words");
        http.abort();
    }

    #[tokio::test]
    async fn child_end_cannot_skip_the_parents_queued_text() {
        let (state, port, http) = snapshot().await;
        let scratch = tempfile::tempdir().unwrap();
        let (mut reader, sink) = reading(scratch.path(), port);
        *state.rows.lock().unwrap() = final_rows();
        let (feed, mut events) = broadcast::channel(4);
        feed.send(Arc::new(Event { kind:Kind::TextEnded, name:String::new(),
            data:json!({"assistantMessageID":"last","sessionID":"ses_run","text":"last words"}) })).unwrap();
        let mut end = reader.check_feed(&mut events).await;
        if end.is_none() {
            while let Ok(event) = events.try_recv() { reader.on(&event).await.unwrap(); }
            end = reader.settled().await;
        }
        assert!(matches!(end, Some(Outcome::Succeeded)));
        assert_eq!(&*sink.text.lock().unwrap(), "last words");
        http.abort();
    }

    #[tokio::test]
    async fn text_after_a_gap_matches_the_whole_part_in_every_order() {
        let (state, port, http) = snapshot().await;
        let scratch = tempfile::tempdir().unwrap();
        let mut rows = final_rows();
        rows[1]["content"][0]["text"] = json!("abcdefghi");
        *state.rows.lock().unwrap() = rows;
        let piece = |text: &str| Event { kind: Kind::TextDelta, name: String::new(),
            data: json!({"sessionID":"ses_run","assistantMessageID":"last","ordinal":0,"delta":text}) };
        for order in ["pgl", "plg", "gpl", "glp", "lpg", "lgp"] {
            let (mut reader, sink) = replay_listener(scratch.path(), port);
            reader.sent.push(reader.first.clone());
            reader.delivered.insert(reader.first.clone());
            reader.on(&piece("abc")).await.unwrap();
            for step in order.bytes() {
                match step {
                    b'p' => { reader.on(&piece("ghi")).await.unwrap(); }
                    b'g' => { reader.on(&Event { kind:Kind::Reconnected, name:String::new(), data:Value::Null }).await.unwrap(); }
                    _ => { reader.settled().await; }
                }
            }
            assert!(matches!(reader.settled().await, Some(Outcome::Succeeded)));
            assert_eq!(&*sink.text.lock().unwrap(), "abcdefghi", "{order}");
        }
        http.abort();
    }

    async fn with_child(home: &Path, port: u16) -> Listener {
        let (mut reader, _) = reading(home, port);
        let store = crate::session_store::SessionStore::new(home.join("sessions"));
        store.create(json!({"id":"ses_run","location":{"directory":home}}).as_object().unwrap().clone()).await.unwrap();
        reader.sink = Arc::new(Heard { store: Some(store), ..Heard::default() });
        reader.saved_children.push(super::super::carried::ChildNote { native:"ses_child".into(), call:"call".into() });
        reader
    }

    #[tokio::test]
    async fn a_child_found_by_the_look_brings_its_own_permission() {
        let (state, port, http) = snapshot().await;
        let scratch = tempfile::tempdir().unwrap();
        let mut reader = with_child(scratch.path(), port).await;
        state.child.store(true, Ordering::SeqCst);
        *state.rows.lock().unwrap() = final_rows();
        reader.on(&Event { kind: Kind::Reconnected, name:String::new(), data:Value::Null }).await.unwrap();
        reader.look().await; // The early poll can only see the parent.
        assert!(reader.settled().await.is_none());
        assert!(reader.children["ses_child"].run.is_some());
        assert_eq!(reader.asks.len(), 1);
        assert!(reader.owed.is_none());
        reader.detach_children().await.unwrap();
        http.abort();
    }

    #[tokio::test]
    async fn an_unreadable_child_cannot_keep_stop_waiting() {
        let (state, port, http) = snapshot().await;
        let scratch = tempfile::tempdir().unwrap();
        let mut reader = with_child(scratch.path(), port).await;
        *state.rows.lock().unwrap() = final_rows();
        assert!(reader.settled().await.is_none());
        assert!(reader.children["ses_child"].run.is_some());
        reader.stop_root().await.unwrap();
        // The child never answers another read, even past the recovery limit.
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(181)).await;
        tokio::time::resume();
        let end = reader.on(&Event { kind:Kind::Interrupted, name:String::new(),
            data:json!({"sessionID":"ses_run"}) }).await.unwrap();
        assert!(matches!(end, Some(Outcome::Failed(error)) if error.message.contains("subagent")));
        reader.detach_children().await.unwrap();
        http.abort();
    }

    #[tokio::test]
    async fn an_unsent_start_does_not_scan_older_pages() {
        let (state, port, http) = snapshot().await;
        let scratch = tempfile::tempdir().unwrap();
        let (mut reader, _) = replay_listener(scratch.path(), port);
        reader.first = "msg_012345679000ABCDEFGHIJKLMN".into();
        reader.sent.push(reader.first.clone());
        state.paged.store(true, Ordering::SeqCst);
        assert!(matches!(reader.settled().await, Some(Outcome::Interrupted)));
        assert!(!state.older_page_read.load(Ordering::SeqCst), "read past the earlier message");
        http.abort();
    }

    #[tokio::test]
    async fn stop_can_interrupt_the_page_in_flight() {
        let (state, port, http) = snapshot().await;
        let scratch = tempfile::tempdir().unwrap();
        let (mut reader, _) = reading(scratch.path(), port);
        let (control, controls) = mpsc::unbounded_channel();
        Arc::get_mut(&mut reader.turn).unwrap().control = control;
        let turn = reader.turn.clone();
        let (_feed, events) = broadcast::channel(4);
        state.blocked.store(true, Ordering::SeqCst);
        let run = tokio::spawn(reader.run(events, controls));
        state.reading.notified().await;
        tokio::time::timeout(Duration::from_secs(2), turn.interrupt()).await
            .expect("Stop waited behind history").unwrap();
        run.abort();
        http.abort();
    }

    #[tokio::test]
    async fn one_look_in_every_recovery_order() {
        #[derive(Clone, Copy, Debug)]
        enum Change { Reconnect, ChildEnd, Text, FailedRead, SlowRead }
        use Change::*;
        fn orders(steps: &mut [Change], at: usize, all: &mut Vec<Vec<Change>>) {
            if at == steps.len() { all.push(steps.to_vec()); return; }
            for next in at..steps.len() {
                steps.swap(at, next);
                orders(steps, at+1, all);
                steps.swap(at, next);
            }
        }
        let mut all = Vec::new();
        orders(&mut [Reconnect, ChildEnd, Text, FailedRead, SlowRead], 0, &mut all);
        assert_eq!(all.len(), 120);
        let (state, port, http) = snapshot().await;
        let scratch = tempfile::tempdir().unwrap();
        for order in all {
            let (mut reader, sink) = reading(scratch.path(), port);
            reader.pending_children.insert("child".into(), PendingChild::New);
            let (feed, mut events) = broadcast::channel(8);
            let mut rows = final_rows()[..2].to_vec();
            rows[1]["content"][0]["text"] = json!("last");
            rows[1]["time"] = Value::Null;
            *state.rows.lock().unwrap() = rows;
            for change in &order {
                match change {
                    Reconnect | ChildEnd => {
                        let (kind, data) = match change {
                            Reconnect => (Kind::Reconnected, Value::Null),
                            _ => (Kind::Succeeded, json!({"sessionID":"child"})),
                        };
                        assert!(reader.on(&Event {kind, data, name:String::new()}).await.unwrap().is_none());
                    }
                    Text => {
                        // Published after persistence. It can already be waiting
                        // in the live channel when a timer starts the next read.
                        *state.rows.lock().unwrap() = final_rows()[..2].to_vec();
                        feed.send(Arc::new(Event {kind: Kind::TextEnded, name: String::new(),
                            data:json!({"sessionID":"ses_run","assistantMessageID":"last","text":"last words"})})).unwrap();
                        continue;
                    }
                    FailedRead => state.fail.store(true, Ordering::SeqCst),
                    SlowRead => state.slow.store(true, Ordering::SeqCst),
                }
                assert!(reader.check_feed(&mut events).await.is_none(), "{order:?}");
            }
            *state.rows.lock().unwrap() = final_rows();
            let mut outcome = reader.check_feed(&mut events).await;
            if outcome.is_none() {
                while let Ok(event) = events.try_recv() { reader.on(&event).await.unwrap(); }
                outcome = reader.settled().await;
            }
            assert!(matches!(outcome, Some(Outcome::Succeeded)), "{order:?}");
            assert_eq!(&*sink.text.lock().unwrap(), "last words", "{order:?}");
        }
        http.abort();
    }

    #[tokio::test]
    async fn startup_distinguishes_an_older_steer_from_one_taken_after_the_page() {
        use http_body_util::Full;
        use hyper::{Request, Response, body::{Bytes, Incoming}, service::service_fn};
        use std::{convert::Infallible, sync::atomic::AtomicBool};

        use crate::recovery_cases::{orders, Step::*};
        let cases = orders(&[Ask, Answer, Child, Finish]);
        for (case, order) in [("snapshot", Vec::new()), ("older", Vec::new()), ("older_retry", Vec::new()), ("new_retry", cases[0].clone())].into_iter()
            .chain(["running", "finished"].into_iter().flat_map(|name| cases.iter().cloned().map(move |order| (name, order)))) {
            let socket = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let port = socket.local_addr().unwrap().port();
            let checked = Arc::new(AtomicBool::new(false));
            let running = Arc::new(AtomicBool::new(case == "running" || case.ends_with("_retry")));
            let current = running.clone();
            let http = tokio::spawn(async move {
                while let Ok((tcp, _)) = socket.accept().await {
                    let checked = checked.clone();
                    let running = current.clone();
                    tokio::spawn(async move {
                        let service = service_fn(move |request: Request<Incoming>| {
                            let checked = checked.clone();
                            let running = running.clone();
                            async move {
                                let after = checked.load(Ordering::SeqCst);
                                let body = match request.uri().path() {
                                    "/api/session/active" if after && case.ends_with("_retry") && running.swap(false, Ordering::SeqCst) => Value::Null,
                                    "/api/session/active" if after && running.load(Ordering::SeqCst) => json!(["ses_run"]),
                                    "/api/session/active" | "/api/session/ses_run/inbox"
                                    | "/api/session/ses_run/permission" | "/api/session/ses_run/form" => json!([]),
                                    "/api/session/ses_run/message/msg_first" => json!({"id":"msg_first","type":"user"}),
                                    "/api/session/ses_run/message/msg_early" => {
                                        // Delivery races the exact lookup, after the initial idle page.
                                        checked.store(true, Ordering::SeqCst);
                                        json!({"id":"msg_early","type":"user"})
                                    }
                                    "/api/session/ses_run/permission/q/reply" => Value::Null,
                                    "/api/session/ses_run/message" if case == "snapshot" =>
                                        json!([{"id":"new_end","type":"idle","outcome":"failed","parentID":"msg_early"},
                                            {"id":"new_answer","type":"assistant","parentID":"msg_early"},{"id":"msg_early","type":"user"}]),
                                    "/api/session/ses_run/message" if after && !case.starts_with("older") =>
                                        json!([{"id":"new_end","type":"idle","outcome":"failed"},{"id":"msg_early","type":"user"}]),
                                    "/api/session/ses_run/message" if case.starts_with("older") =>
                                        json!([{"id":"old_end","type":"idle","outcome":"succeeded","parentID":"msg_early"}]),
                                    "/api/session/ses_run/message" => json!([{"id":"old_end","type":"idle","outcome":"succeeded","parentID":"msg_first"}]),
                                    path => panic!("unexpected lookup {path}"),
                                };
                                Ok::<_, Infallible>(Response::new(Full::new(Bytes::from(json!({"data":body}).to_string()))))
                            }
                        });
                        let _ = hyper::server::conn::http1::Builder::new()
                            .serve_connection(hyper_util::rt::TokioIo::new(tcp), service).await;
                    });
                }
            });
            let scratch = tempfile::tempdir().unwrap();
            let (mut reader, sink) = replay_listener(scratch.path(), port);
            let under = Under {
                session: reader.session.clone(), turn: "turn_1".into(), native: reader.native.clone(),
                directory: scratch.path().display().to_string(), held: false, first: reader.first.clone(),
                sent: vec![reader.first.clone(), "msg_early".into()], compact: false, children: vec![],
            };
            reader.sent.extend(under.sent.iter().cloned());
            reader.hint();
            if case == "snapshot" {
                // B was taken between subscribing and reading the page. A's
                // success is buffered, B's failure is now readable.
                let old = Event { kind: Kind::Succeeded, name: String::new(), data: json!({"sessionID":"ses_run"}) };
                assert!(reader.on(&old).await.unwrap().is_none(), "A's success ended B");
                assert!(matches!(reader.settled().await, Some(Outcome::Failed(_))));
            } else if case == "older_retry" {
                assert!(reader.settled().await.is_none());
                assert!(matches!(reader.settled().await, Some(Outcome::Succeeded)));
            } else if case == "older" {
                assert!(matches!(reader.settled().await, Some(Outcome::Succeeded)));
            } else {
                // The subscription exists before startup reads. Let either side
                // of attachment enqueue the previous run's terminal event.
                let (feed, mut events) = broadcast::channel(8);
                reader.pending_children.insert("child".into(), PendingChild::New);
                for step in order {
                    let kind = match step {
                        Attach => {
                            assert!(reader.settled().await.is_none());
                            continue;
                        }
                        Ask => Kind::PermissionAsked,
                        Answer => Kind::PermissionReplied,
                        Child | Finish => Kind::Succeeded,
                        Exit => {
                            for (kind, data) in [
                                (Kind::InboxDelivered, json!({"sessionID":"ses_run","inboxID":"msg_early"})),
                                (Kind::Failed, json!({"sessionID":"ses_run"})),
                            ] {
                                feed.send(Arc::new(Event { kind, name: String::new(), data })).ok().unwrap();
                            }
                            Kind::Exited
                        }
                    };
                    let data = json!({"sessionID": if step == Child {"child"} else {"ses_run"}, "id":"q"});
                    feed.send(Arc::new(Event { kind, name: String::new(), data })).ok().unwrap();
                }
                let mut finished = false;
                while let Ok(event) = events.try_recv() {
                    if event.kind == Kind::InboxDelivered {
                        assert!(reader.delivered.contains("msg_early"));
                        running.store(false, Ordering::SeqCst);
                    }
                    let outcome = reader.on(&event).await.unwrap();
                    if event.kind == Kind::Exited {
                        assert!(matches!(outcome, Some(Outcome::Failed(_))), "exit overtook the last answer");
                        finished = true;
                    } else {
                        assert!(outcome.is_none(), "an event ended the turn in {case}");
                    }
                }
                assert!(finished);
                assert_eq!(reader.asks.len(), 1);
                assert!(matches!(reader.pending_children["child"], PendingChild::NeedsReplay));
                drop(feed);
            }
            assert_eq!(*sink.read.lock().unwrap(), ["msg_early"], "{case}");
            http.abort();
        }
    }

    #[tokio::test]
    async fn an_idle_parent_can_wait_for_a_quiet_child_of_any_length() {
        use http_body_util::Full;
        use hyper::{Request, Response, body::{Bytes, Incoming}, service::service_fn};
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let http = tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let service = service_fn(|request: Request<Incoming>| async move {
                        let body = match request.uri().path() {
                            "/api/session/active" => json!(["child"]),
                            "/api/session/ses_run/permission" | "/api/session/ses_run/form" => json!([]),
                            "/api/session/ses_run/message" => json!([{"id":"end","type":"idle","outcome":"succeeded","parentID":"msg_first"},{"type":"user","id":"msg_first"}]),
                            path => panic!("unexpected lookup {path}"),
                        };
                        Ok::<_, std::convert::Infallible>(Response::new(Full::new(Bytes::from(json!({"data":body}).to_string()))))
                    });
                    let _ = hyper::server::conn::http1::Builder::new().serve_connection(hyper_util::rt::TokioIo::new(tcp),service).await;
                });
            }
        });
        let scratch = tempfile::tempdir().unwrap();
        let (mut reader, _) = replay_listener(scratch.path(), port);
        reader.delivered.insert(reader.first.clone());
        reader.sent.push(reader.first.clone());
        reader.background_waiting.insert("child".into());
        let idle = Event { kind: Kind::Succeeded, name: String::new(), data: json!({"sessionID":"ses_run"}) };
        assert!(reader.on(&idle).await.unwrap().is_none());
        for _ in 0..3 {
            reader.hint();
            reader.owed.as_mut().unwrap().until = Instant::now();
            assert!(reader.settled().await.is_none(), "healthy child was reported failed");
        }
        reader.background_waiting.clear();
        assert!(matches!(reader.settled().await, Some(Outcome::Succeeded)));
        http.abort();
    }

    #[tokio::test]
    async fn outstanding_opencode_loss_is_neither_receipt_nor_refusal() {
        use http_body_util::Full;
        use hyper::{Request, Response, body::{Bytes, Incoming}, service::service_fn};
        use std::convert::Infallible;

        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let http = tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let service = service_fn(|request: Request<Incoming>| async move {
                        let inbox = json!({"data": [{"id": "msg_inbox", "type": "user", "sessionID": "ses_run"}]});
                        let (status, body) = match request.uri().path() {
                            "/api/session/active" | "/api/session/ses_run/permission" | "/api/session/ses_run/form" => (200, json!({"data":[]})),
                            "/api/session/ses_run/message" => (200, json!({"data":[{"id":"last","type":"assistant"}]})),
                            "/api/session/ses_run/inbox" => (200, inbox),
                            "/api/session/ses_run/message/msg_early" =>
                                (200, json!({"data":{"id":"msg_early","type":"user","sessionID":"ses_run"}})),
                            _ => (404, json!({})),
                        };
                        Ok::<_, Infallible>(Response::builder().status(status).body(Full::new(Bytes::from(body.to_string()))).unwrap())
                    });
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(hyper_util::rt::TokioIo::new(tcp), service)
                        .await;
                });
            }
        });
        for (outcome, port, kept) in [
            (Outcome::Succeeded, port, vec!["msg_answered", "msg_inbox"]),
            (Outcome::Interrupted, port, vec!["msg_answered", "msg_inbox"]),
            // (Its server is gone.)
            (Outcome::AgentExited(None), 1, vec!["msg_answered"]),
        ] {
            let scratch = tempfile::tempdir().unwrap();
            let home = scratch.path();
            let ids = |ids: &[&str]| ids.iter().map(|id| (*id).to_owned()).collect::<HashSet<_>>();
            let (mut reader, sink) = replay_listener(home, port);
            reader.delivered = ids(&["msg_first", "msg_read"]);
            reader.sent = ["msg_first", "msg_read", "msg_answered", "msg_inbox", "msg_lost"].map(String::from).to_vec();
            reader.admitted = ids(&["msg_answered"]);
            if port != 1 {
                // Crash after the note but before the POST. No feed event is
                // coming and an older turn's idle must not count as success.
                reader.delivered.remove("msg_first");
                assert!(matches!(reader.settled().await, Some(Outcome::Interrupted)));
                reader.delivered.insert("msg_first".into());
                // The first and last pages can be recovered while this
                // steer's delivery has fallen outside the replay window.
                reader.sent.push("msg_early".into());
                reader.receipts(&[]).await.unwrap();
                assert!(reader.delivered.contains("msg_early"));
                assert!(!reader.delivered.contains("msg_inbox"));
                assert!(!reader.delivered.contains("msg_lost"));
                let all = std::mem::replace(&mut reader.sent, vec!["msg_first".into(), "msg_early".into()]);
                reader.hint();
                assert!(reader.settled().await.is_none());
                let read = reader.owed.as_mut().expect("the final outcome read failed, keep checking");
                assert!(read.delay > Duration::from_secs(1));
                read.until = Instant::now();
                assert!(matches!(reader.settled().await, Some(Outcome::Failed(_))));
                reader.sent = all;
            }
            reader.finish(outcome).await;
            let sorted = |ids: &Plain<Vec<String>>| { let mut ids = ids.lock().unwrap().clone(); ids.sort(); ids };
            assert_eq!(sorted(&sink.kept), kept);
            assert!(sorted(&sink.missed).is_empty());
        }
        http.abort();
    }

    #[test]
    fn its_model_is_set_with_its_effort_and_its_own_pick_is_left_to_it() {
        let model = |provider: &str, id: &str, variant: Option<&str>| ModelRef {
            provider: provider.into(),
            id: id.into(),
            variant: variant.map(str::to_owned),
        };
        assert_eq!(
            chosen(&model("opencode-go", "deepseek", Some("high"))),
            Some(json!({"providerID": "opencode-go", "id": "deepseek", "variant": "high"}))
        );
        assert_eq!(
            chosen(&model("standin", "scripted", Some("default"))),
            Some(json!({"providerID": "standin", "id": "scripted"}))
        );
        assert_eq!(chosen(&model("opencode-agent", "default", None)), None);
    }

    #[test]
    fn a_denials_reason_travels_with_the_reject_reply() {
        let denied = PermissionReply::denied(Some("Lead: Not now.".into()));
        assert_eq!(
            permission_reply(&denied),
            json!({"decision": "reject", "message": "Lead: Not now."})
        );
        assert_eq!(
            permission_reply(&PermissionReply::denied(None)),
            json!({"decision": "reject"})
        );
        assert_eq!(
            permission_reply(&PermissionReply::new(Decision::Once)),
            json!({"decision": "once"})
        );
    }

    #[test]
    fn a_picture_goes_inline_and_another_file_by_its_path() {
        let folder = tempfile::tempdir().unwrap();
        let picture = folder.path().join("a b.png");
        std::fs::write(&picture, b"png").unwrap();
        let of = |path: PathBuf, mime: &str| crate::session::PromptFile {
            uri: String::new(),
            mime: mime.into(),
            name: Some("x".into()),
            path: Some(path),
            data: None,
        };
        assert_eq!(
            file(&of(picture.clone(), "image/png")).unwrap()["uri"],
            "data:image/png;base64,cG5n"
        );
        let uri = file(&of(picture, "application/zip")).unwrap()["uri"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(
            uri.starts_with("file:///") && uri.ends_with("/a%20b.png"),
            "{uri}"
        );
    }
}
