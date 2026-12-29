//! Drive a thread's startup, transcript writes and controls independently.

use crate::{
    foreground::Foreground,
    runtime::AdapterCall,
    session::{
        ActiveTurn, Again, Delivery, EventEnvelope, Leave, ModelRef, Outcome, Prompt, Steer, SteerReceipt,
        Thread, ToolState, TurnEvent, TurnInput, TurnKind, TurnResult,
    },
    turn_projection::{Projection, Waits, failed_for},
    turn_sink::{EventWrite, ResidentSink},
};
use std::{
    collections::HashSet,
    io::{self, ErrorKind},
    sync::{Arc, Mutex, MutexGuard, PoisonError, atomic::{AtomicBool, Ordering}},
    time::Duration,
};
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;

/// What a turn heard, kept for its facts (`turn_facts`). What it writes is told by its writer.
pub(crate) struct Moments {
    session: String,
    facts: Option<crate::turn_facts::TurnFacts>,
}

impl Moments {
    pub(crate) fn new(session: &str) -> Self {
        Self {
            session: session.to_owned(),
            facts: None,
        }
    }

    fn heard(&mut self, event: &TurnEvent) {
        if let Some(facts) = &mut self.facts {
            facts.heard(event);
        }
    }
}

pub trait TurnWriter: Send {
    fn apply<'a>(&'a mut self, event: &'a EventEnvelope) -> AdapterCall<'a, ()>;

    /// The turn ended without its agent saying how: it couldn't start, or
    /// stopped reporting. Write it as failed with `error`.
    fn abandon<'a>(&'a mut self, _error: &'a io::Error) -> AdapterCall<'a, ()> {
        Box::pin(async { Ok(()) })
    }

    /// The turn was stopped before its agent started it, and couldn't
    /// start: write it as stopped.
    fn stopped(&mut self) -> AdapterCall<'_, ()> {
        Box::pin(async { Ok(()) })
    }
}

/// One turn with its agent.
pub(crate) struct Attempt {
    pub thread: Arc<dyn Thread>,
    pub input: TurnInput,
    pub sink: Arc<ResidentSink>,
    pub writes: mpsc::Receiver<EventWrite>,
}

/// Opens another native attempt of the same logical turn, on its input's model.
pub(crate) type Reopen = Box<dyn Fn(TurnInput, Again) -> AdapterCall<'static, Attempt> + Send + Sync>;

/// The model a turn is on, and the one it goes on with once its step is done.
struct Models {
    on: ModelRef,
    /// The last one picked for it, where that's another.
    wanted: Option<ModelRef>,
    /// Its agent summarizes the conversation now: it isn't left meanwhile.
    summarizing: bool,
    /// Its agent was told to stop, so that the turn goes on on `wanted`.
    left: bool,
}

#[derive(Clone)]
struct Switch {
    models: Arc<Mutex<Models>>,
    step_done: watch::Sender<Option<tokio::time::Instant>>,
}

impl Switch {
    fn new(on: ModelRef) -> Self {
        Self {
            models: Arc::new(Mutex::new(Models { on, wanted: None, summarizing: false, left: false })),
            step_done: watch::channel(None).0,
        }
    }

    fn models(&self) -> MutexGuard<'_, Models> {
        self.models.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn waits(&self) -> bool {
        let models = self.models();
        models.wanted.is_some() && !models.summarizing && !models.left
    }

    /// The model its next attempt is on, and whether that's another.
    fn take(&self) -> (ModelRef, bool) {
        let mut models = self.models();
        (models.left, models.summarizing) = (false, false);
        let wanted = models.wanted.take();
        let switched = wanted.is_some();
        if let Some(model) = wanted {
            models.on = model;
        }
        (models.on.clone(), switched)
    }
}

/// What a turn put on another model does first.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SwitchWaits {
    /// The step it's at.
    Step,
    /// The person's answer to what it asks.
    Answer,
    /// The summary its agent makes.
    Summary,
    /// This many subagents.
    Subagents(usize),
    /// What it left running, which ends with its turn.
    LeftRunning,
    /// All of it: only its next turn is on that model.
    Turn,
    /// Nothing: it's on that model.
    Nothing,
}

/// Bound consecutive process crashes, rather than restarting a broken installation forever.
const PROCESS_RESTARTS: u32 = 3;

/// Bound a durable handoff for which no start has been reported. A real
/// execution, step or response disables this timer; it is not a turn limit.
pub(crate) const TURN_START: Duration = Duration::from_secs(180);
/// The OpenCode adapter can need two bounded native HTTP calls to take it back.
const START_ABORT_GRACE: Duration = Duration::from_secs(70);

/// How often a turn past its start's deadline looks whether the person has answered.
const ASKED_AGAIN: Duration = Duration::from_secs(1);

/// How long a resident making way waits for what a gone process did to be saved: a part of the two
/// seconds its whole handover has.
const RETRY_SETTLE: Duration = Duration::from_millis(500);

/// Where a turn is between two native attempts.
#[derive(Default, PartialEq)]
enum Retry {
    /// An attempt is under way, or the turn is over.
    #[default]
    No,
    /// The process is confirmed gone, and what it did is being saved.
    Settling,
    /// Nothing runs: the next attempt waits its moment, after this row.
    Waiting(String),
    /// The next resident begins it.
    HandedOver,
}

/// Who begins a turn's next attempt: this resident, until it makes way. Both sides change it in
/// one step, so an attempt is either begun here or handed over, never both.
#[derive(Default)]
struct RetryGate {
    retry: Retry,
    closed: bool,
}

type Retries = Arc<watch::Sender<RetryGate>>;

/// Whether the next attempt may begin here.
fn begins_retry(retries: &Retries) -> bool {
    retries.send_if_modified(|gate| {
        if !gate.closed {
            gate.retry = Retry::No;
        }
        !gate.closed
    })
}

fn start_wait() -> Duration {
    if std::env::var_os("KUVO_TEST_PATH_ONLY").as_deref() == Some(std::ffi::OsStr::new("1"))
        && let Ok(ms) = std::env::var("KUVO_TEST_TURN_START_MS")
        && let Ok(ms) = ms.parse::<u64>()
    {
        return Duration::from_millis(ms.max(1));
    }
    TURN_START
}

/// How long a turn waits before its agent is started again, the `restarts`th time.
fn retry_wait(restarts: u32) -> Duration {
    if std::env::var_os("KUVO_TEST_PATH_ONLY").as_deref() == Some(std::ffi::OsStr::new("1"))
        && let Ok(ms) = std::env::var("KUVO_TEST_RETRY_MS")
        && let Ok(ms) = ms.parse::<u64>()
    {
        return Duration::from_millis(ms);
    }
    Duration::from_millis(250 * u64::from(restarts))
}

fn start_timeout() -> io::Error {
    io::Error::new(ErrorKind::TimedOut, "The agent did not start the message in time. Try again.")
}

pub(crate) struct Controls {
    pub replay_from: u64,
    pub model: ModelRef,
    pub thread: Arc<dyn Thread>,
    pub asks: Arc<dyn crate::session::AskSink>,
}
impl Attempt {
    fn controls(&self, replay_from: u64) -> Arc<Controls> {
        Arc::new(Controls {
            replay_from,
            model: self.input.model.clone(),
            thread: self.thread.clone(),
            asks: self.sink.ask_port(),
        })
    }
}
type Completion = Result<Option<Outcome>, Arc<io::Error>>;

#[derive(Clone)]
enum State {
    Starting(Arc<Controls>),
    Active(Arc<Controls>, Arc<dyn ActiveTurn>),
    /// The prior native attempt is over; the next is being prepared.
    Between(Arc<Controls>),
    /// The agent ended; its transcript and repository files are being finalized.
    Finishing(Arc<Controls>),
    Done(Arc<Controls>, Completion),
}
impl State {
    fn controls(&self) -> &Arc<Controls> {
        match self {
            Self::Starting(controls)
            | Self::Active(controls, _)
            | Self::Between(controls)
            | Self::Finishing(controls)
            | Self::Done(controls, _) => controls,
        }
    }
}

#[derive(Clone)]
pub struct RunningTurn {
    state: watch::Receiver<State>,
    /// Stop belongs to the turn, including its native startup.
    stop: CancellationToken,
    waiting_start: Arc<AtomicBool>,
    retries: Retries,
    /// This resident makes way for the next: its writer waits for no held database any more.
    making_way: CancellationToken,
    /// Its Stop is for a message that goes next (`supersede`).
    superseded: Arc<AtomicBool>,
    pause: Arc<std::sync::OnceLock<&'static str>>,
    switch: Switch,
}

impl RunningTurn {
    pub(crate) fn launch<F, Fut>(
        attempt: Attempt,
        writer: Projection,
        foreground: Foreground,
        moments: Moments,
        boundary: F,
        reopen: Reopen,
    ) -> Self
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = ()> + Send + 'static,
    {
        let control = attempt.controls(writer.replay_from());
        let mut moments = moments;
        moments.facts = Some(crate::turn_facts::TurnFacts::new(&moments.session, &attempt.input));
        let (publish, state) = watch::channel(State::Starting(control.clone()));
        let stop = attempt.input.start_cancel.clone();
        // COMPAT(2027-03-11): 105/106 could save a Codex start without
        // either a request number or an outstanding handoff. Its stray
        // refusal has no safe owner. Use the normal silent-start deadline.
        let unnumbered = matches!(&attempt.input.kind, TurnKind::Recover { note }
            if note.request.is_none()
                && note.state.as_ref().is_none_or(|state| state["codexTurn"].is_null())
                && crate::accounts::Provider::of_model(&attempt.input.model.provider)
                    .is_some_and(|p| p.kind == crate::accounts::AgentKind::Codex));
        let waiting_start = Arc::new(AtomicBool::new(writer.awaiting_start() || unnumbered));
        let retries = Retries::new(watch::channel(RetryGate::default()).0);
        let making_way = CancellationToken::new();
        let superseded = Arc::new(AtomicBool::new(false));
        let switch = Switch::new(attempt.input.model.clone());
        let pause: Arc<std::sync::OnceLock<&'static str>> = Arc::default();
        let writer = writer.waiting(Waits { pause: pause.clone(), stop: stop.clone(), making_way: making_way.clone(), superseded: superseded.clone() });
        tokio::spawn(run(
            attempt,
            control,
            writer,
            foreground,
            moments,
            publish,
            stop.clone(),
            waiting_start.clone(),
            retries.clone(),
            switch.clone(),
            boundary,
            reopen,
        ));
        Self { state, stop, waiting_start, retries, making_way, superseded, switch, pause }
    }

    /// The turn goes on on `model` once the step it's at is done. The last one asked for counts:
    /// back on the one it runs on, it stays where it is.
    pub(crate) fn switch_to(&self, model: ModelRef) {
        let mut models = self.switch.models();
        models.wanted = Some(model).filter(|model| *model != models.on);
    }

    /// What it does before it goes on on the model it was put on, with `subagents` at work.
    pub(crate) async fn switch_waits(&self, subagents: usize) -> SwitchWaits {
        {
            let models = self.switch.models();
            if models.left {
                return SwitchWaits::Step;
            }
            if models.wanted.is_none() {
                return SwitchWaits::Nothing;
            }
            if models.summarizing {
                return SwitchWaits::Summary;
            }
        }
        let state = self.state.borrow().clone();
        let leave = match state {
            State::Active(_, turn) => turn.leave().await.unwrap_or(Leave::Never),
            State::Starting(_) | State::Between(_) => Leave::Now,
            State::Finishing(_) | State::Done(..) => Leave::Never,
        };
        match leave {
            Leave::Never => SwitchWaits::Turn,
            _ if subagents > 0 => SwitchWaits::Subagents(subagents),
            Leave::LeftRunning => SwitchWaits::LeftRunning,
            Leave::Now if self.control().asks.waits_for_an_answer() => SwitchWaits::Answer,
            Leave::Now => SwitchWaits::Step,
        }
    }

    /// This resident makes way: no process is started again for this turn here, and its saves
    /// stop waiting for a held database (the next resident takes the turn up from what's saved).
    pub(crate) fn close_retries(&self) {
        self.making_way.cancel();
        self.retries.send_modify(|gate| gate.closed = true);
    }

    /// The retry this turn waits for, left to the next resident: the row it goes on after. None
    /// where none waits (an attempt is under way, or its process isn't known to be gone), or the
    /// turn was stopped.
    pub(crate) async fn hand_over_retry(&self) -> Option<String> {
        self.close_retries();
        let mut settled = self.retries.subscribe();
        let _ = tokio::time::timeout(
            RETRY_SETTLE,
            settled.wait_for(|gate| gate.retry != Retry::Settling),
        )
        .await
        .map(drop);
        let mut after = None;
        self.retries.send_if_modified(|gate| {
            if self.stop.is_cancelled() {
                return false;
            }
            let Retry::Waiting(row) = &gate.retry else {
                return false;
            };
            after = Some(row.clone());
            gate.retry = Retry::HandedOver;
            true
        });
        after
    }

    pub(crate) fn control(&self) -> Arc<Controls> {
        self.state.borrow().controls().clone()
    }

    pub(crate) fn ask_sink(&self) -> Option<Arc<dyn crate::session::AskSink>> {
        if self.stop.is_cancelled() {
            return None;
        }
        match &*self.state.borrow() {
            State::Starting(control) | State::Active(control, _) => Some(control.asks.clone()),
            _ => None,
        }
    }

    // A steer belongs to the native turn last shown to its sender.
    async fn active(&self, number: u64) -> io::Result<Arc<dyn ActiveTurn>> {
        let mut state = self.state.clone();
        let latest = state
            .wait_for(|state| state.controls().replay_from != number || !matches!(state, State::Starting(_)))
            .await;
        match latest.as_deref() {
            Ok(State::Active(control, turn)) if control.replay_from == number => Ok(turn.clone()),
            Ok(State::Done(_, Err(error))) => Err(copy_error(error)),
            _ => Err(io::Error::new(ErrorKind::NotFound, "That turn has ended.")),
        }
    }

    pub async fn ready(&self) -> io::Result<()> {
        let mut state = self.state.clone();
        let latest = state
            .wait_for(|state| !matches!(state, State::Starting(_)))
            .await;
        match latest.as_deref() {
            Ok(State::Active(..) | State::Between(_) | State::Finishing(_) | State::Done(_, Ok(_))) => Ok(()),
            Ok(State::Done(_, Err(error))) => Err(copy_error(error)),
            _ => Err(io::Error::new(
                ErrorKind::BrokenPipe,
                "The agent stopped while starting.",
            )),
        }
    }

    pub async fn steer(&self, prompt: Prompt, number: u64, handed: tokio::sync::oneshot::Sender<()>) -> io::Result<Steer> {
        // Selecting an already-ended turn cannot have sent anything to
        // the agent. Only errors from the adapter call are ambiguous.
        let Ok(turn) = self.active(number).await else {
            return Ok(Steer::Declined);
        };
        turn.steer_handing(prompt, handed).await
    }

    pub(crate) async fn resume_routine(&self, prompt: Prompt, number: u64) -> io::Result<Steer> {
        let Ok(turn) = self.active(number).await else {
            return Ok(Steer::Declined);
        };
        turn.resume_routine(prompt).await
    }

    pub async fn steer_receipt(&self, prompt: &Prompt, number: u64) -> Option<SteerReceipt> {
        self.active(number).await.ok()?.steer_receipt(prompt)
    }

    /// Whether the Stop it's being ended by is for the person's next message (Send Now), and not
    /// for good: its end says so.
    pub(crate) fn supersede(&self, next: bool) {
        self.superseded.store(next, Ordering::SeqCst);
    }

    /// The turn can finish a step while the mover is saving the pause
    /// or holding wake-ups. Count it, but never a step before this pause.
    pub(crate) async fn move_step(&self, since: tokio::time::Instant) {
        let mut steps = self.switch.step_done.subscribe();
        let _ = steps.wait_for(|at| at.is_some_and(|at| at >= since)).await;
    }

    pub(crate) async fn pause(&self, reason: &'static str) -> io::Result<()> {
        if self.is_finishing() || self.stop.is_cancelled() {
            return self.finished().await.map(drop);
        }
        if self.control().asks.waits_for_an_answer() {
            return Err(io::Error::other("This session is waiting for an answer. Answer it here first."));
        }
        let _ = self.pause.set(reason);
        self.interrupt().await?;
        self.finished().await.map(drop)
    }

    pub async fn interrupt(&self) -> io::Result<()> {
        self.stop.cancel();
        let number = self.control().replay_from;
        let result = match self.active(number).await {
            Ok(turn) => turn.interrupt().await,
            Err(error) => Err(error),
        };
        if result.is_err() {
            // Cancellation can already be closing the very turn we selected,
            // or the agent can have ended on its own. Wait for its existing
            // completion: any recorded outcome means this turn is no longer
            // running, regardless of whether Stop was what ended it.
            let between = matches!(&*self.state.borrow(), State::Between(_));
            if between && self.retries.borrow().closed {
                // The next resident goes by the conversation: it's stopped once that says so.
                return self.finished().await.map(drop);
            }
            if between
                || self.control().replay_from != number
                || (self.is_finishing() && self.finished().await.is_ok())
            {
                return Ok(());
            }
        }
        result
    }

    /// Whether the native attempt `number` still goes on. Once it doesn't, the turn's writer has
    /// looked for the messages it left unread, or is about to.
    pub(crate) fn goes_on(&self, number: u64) -> bool {
        matches!(&*self.state.borrow(), State::Starting(control) | State::Active(control, _) if control.replay_from == number)
    }

    pub(crate) fn is_finishing(&self) -> bool {
        matches!(&*self.state.borrow(), State::Finishing(_) | State::Done(..))
    }

    pub(crate) fn awaiting_start(&self) -> bool {
        self.waiting_start.load(Ordering::Acquire)
    }

    pub(crate) fn accepts_steers(&self) -> bool {
        !self.awaiting_start() && matches!(
            &*self.state.borrow(),
            State::Starting(_) | State::Active(..)
        )
    }

    pub async fn finished(&self) -> io::Result<Option<Outcome>> {
        let mut state = self.state.clone();
        let latest = state
            .wait_for(|state| matches!(state, State::Done(..)))
            .await;
        match latest.as_deref() {
            Ok(State::Done(_, Ok(outcome))) => Ok(outcome.clone()),
            Ok(State::Done(_, Err(error))) => Err(copy_error(error)),
            _ => Err(io::Error::new(
                ErrorKind::BrokenPipe,
                "The turn stopped without a result.",
            )),
        }
    }
}

enum End {
    Reported(EventWrite, TurnResult),
    Unreported(io::Error),
    Lost(TurnResult),
    Unwritable(Arc<io::Error>),
}
impl End {
    fn result(&self, provider: &str) -> Option<TurnResult> {
        match self {
            Self::Reported(_, result) => Some(result.clone()),
            Self::Unreported(error) => Some(failed_for(provider, error)),
            Self::Lost(result) => Some(result.clone()),
            Self::Unwritable(_) => None,
        }
    }
    fn with_outcome(mut self, outcome: Outcome) -> Self {
        match &mut self {
            Self::Reported(update, result) => {
                result.outcome = outcome;
                update.event.event = TurnEvent::Finished(result.clone());
            }
            Self::Lost(result) => result.outcome = outcome,
            _ => {}
        }
        self
    }

    async fn final_write(self, writer: &mut Projection, stop: &CancellationToken) -> Completion {
        match self {
            Self::Reported(update, result) => {
                let saved = writer.apply(&update.event).await;
                let completion = saved
                    .as_ref()
                    .map(|_| Some(result.outcome))
                    .map_err(shared_error);
                update.finish(saved);
                completion
            }
            Self::Unreported(error) => couldnt_start(writer, error, stop).await,
            Self::Lost(result) => {
                let outcome = result.outcome.clone();
                writer.finish(result).await.map(|_| Some(outcome)).map_err(Arc::new)
            }
            Self::Unwritable(error) => Err(error),
        }
    }
    async fn partial_write(self, writer: &mut Projection, result: &TurnResult, why: Again) -> io::Result<()> {
        let saved = writer.finish_attempt(result, why).await;
        match self {
            Self::Reported(update, _) => {
                let acknowledged = saved
                    .as_ref()
                    .map(|_| ())
                    .map_err(|error| io::Error::new(error.kind(), error.to_string()));
                update.finish(acknowledged);
            }
            Self::Unreported(_) | Self::Lost(_) | Self::Unwritable(_) => {}
        }
        saved
    }
}
fn copy_error(error: &io::Error) -> io::Error {
    if let Some(code) = error.raw_os_error() {
        io::Error::from_raw_os_error(code)
    } else if error.get_ref().is_none() {
        error.kind().into()
    } else if let Some(reason) = error.get_ref().and_then(|source| source.downcast_ref::<crate::session::TurnError>()) {
        io::Error::new(error.kind(), reason.clone())
    } else if let Some(inner) = error.get_ref().and_then(|source| source.downcast_ref::<io::Error>()) {
        io::Error::new(error.kind(), copy_error(inner))
    } else {
        io::Error::new(error.kind(), error.to_string())
    }
}

fn shared_error(error: &io::Error) -> Arc<io::Error> {
    Arc::new(copy_error(error))
}

#[allow(clippy::too_many_arguments)]
async fn run<F, Fut>(
    mut attempt: Attempt,
    mut controls: Arc<Controls>,
    mut writer: Projection,
    mut foreground: Foreground,
    mut moments: Moments,
    publish: watch::Sender<State>,
    stop: CancellationToken,
    waiting_start: Arc<AtomicBool>,
    retries: Retries,
    switch: Switch,
    boundary: F,
    reopen: Reopen,
) where
    F: Fn() -> Fut + Send + Sync,
    Fut: std::future::Future<Output = ()> + Send,
{
    let mut process_restarts = writer.restarts();
    let completion = loop {
        let previous = attempt.input.clone();
        let retirement = attempt.sink.retirement();
        // An adopted turn doesn't call handover again. Its first reply
        // must still settle any messages the earlier resident carried.
        if matches!(previous.kind, TurnKind::Recover { .. }) {
            attempt.sink.submission.carries.store(true, Ordering::Release);
        }
        writer.submission = Some(attempt.sink.submission.clone());
        let mut end = drive_attempt(
            attempt,
            &controls,
            &mut writer,
            &mut foreground,
            &mut moments,
            &publish,
            &waiting_start,
            &boundary,
            &switch,
            &retries,
            &stop,
        )
        .await;
        if writer.submission.as_ref().is_some_and(|start| start.sent.load(Ordering::Acquire)) {
            writer.delivery = crate::session::PromptDelivery::Sent;
        }
        // A native background terminal may already be listed. Remove the
        // temporary foreground entry before the portable idle row can be read.
        foreground.end_all();
        let result = end.result(&controls.model.provider);
        writer.ended_by_agent = matches!(&end, End::Reported(_, result) if !matches!(result.outcome, Outcome::AgentExited(_)));
        // A confirmed process exit allows a negative history answer
        // to settle the write. Give a busy adapter a bounded chance.
        // The durable queue checks again after the adapter retires.
        if writer.delivery == crate::session::PromptDelivery::Sent && !writer.heard
            && matches!(result, Some(TurnResult { outcome: Outcome::AgentExited(_), took_prompt: false, .. }))
            && let TurnKind::Prompt(prompt) = &previous.kind
        {
            if let Ok(Ok(Some(false))) = tokio::time::timeout(
                Duration::from_secs(3), controls.thread.has_message(&prompt.id),
            ).await {
                writer.delivery = crate::session::PromptDelivery::Unsent;
            }
        }
        // A broken transport proves neither delivery nor refusal. Do not
        // start another attempt while the first may still be admitted.
        let uncertain = writer.delivery == crate::session::PromptDelivery::Sent && !writer.heard
            && result.as_ref().is_some_and(|result| !result.took_prompt && !matches!(result.outcome, Outcome::Succeeded));
        if uncertain {
            writer.delivery = crate::session::PromptDelivery::Unconfirmed;
        }
        // Its agent was left for another model: that isn't the turn's end, nor a lost process.
        let left = switch.models().left
            && matches!(&result, Some(TurnResult { outcome: Outcome::Interrupted | Outcome::AgentExited(_), .. }));
        if let Some(TurnResult { outcome: outcome @ (Outcome::AgentExited(_) | Outcome::Interrupted), .. }) = result
            && !uncertain && (left || matches!(outcome, Outcome::AgentExited(_)))
        {
            let why = if left { Again::Switched } else { Again::Process };
            if !left && !stop.is_cancelled() && let Some(facts) = &mut moments.facts {
                facts.process_exited();
            }
            if stop.is_cancelled() {
                end = end.with_outcome(Outcome::Interrupted);
            } else if left || process_restarts < PROCESS_RESTARTS {
                process_restarts += u32::from(!left);
                retries.send_modify(|gate| gate.retry = Retry::Settling);
                publish.send_replace(State::Between(controls.clone()));
                // Keep the partial steps, snapshot and logical turn alive. A new
                // sink gets its own ask port only after the previous one retires.
                let result = end.result(&controls.model.provider).expect("process exit result");
                let saved = end.partial_write(&mut writer, &result, why).await;
                let _ = retirement.end().await;
                if let Err(error) = saved {
                    break Err(Arc::new(error));
                }
                let after = match writer.restart_attempt(why).await {
                    Ok(after) => after,
                    Err(error) => break Err(Arc::new(error)),
                };
                retries.send_modify(|gate| gate.retry = Retry::Waiting(after));
                let wait = if left { Duration::ZERO } else { retry_wait(process_restarts) };
                // Stop during the delay or a new start cancels the logical turn.
                let next = tokio::select! {
                    biased;
                    () = stop.cancelled() => None,
                    next = async {
                        tokio::time::sleep(wait).await;
                        if !begins_retry(&retries) {
                            // This resident makes way: only a Stop still ends the turn here.
                            std::future::pending::<()>().await;
                        }
                        // (The last model asked for until now. A lost process goes on there too.)
                        let (model, switched) = switch.take();
                        if switched {
                            if let Some(facts) = &mut moments.facts {
                                facts.switched(&model);
                            }
                            writer.go_on_with(model.clone());
                        }
                        let why = if switched { Again::Switched } else { why };
                        reopen(continuation(previous, model, why)?, why).await
                    } => Some(next),
                };
                match next {
                    None => {
                        publish.send_replace(State::Finishing(controls.clone()));
                        break writer.stopped().await.map(|_| Some(Outcome::Interrupted)).map_err(Arc::new);
                    }
                    Some(Err(error)) => {
                        publish.send_replace(State::Finishing(controls.clone()));
                        break couldnt_start(&mut writer, error, &stop).await;
                    }
                    Some(Ok(next)) => {
                        if stop.is_cancelled() {
                            let _ = next.sink.retirement().end().await;
                            publish.send_replace(State::Finishing(controls.clone()));
                            break writer.stopped().await.map(|_| Some(Outcome::Interrupted)).map_err(Arc::new);
                        }
                        controls = next.controls(writer.replay_from());
                        publish.send_replace(State::Starting(controls.clone()));
                        attempt = next;
                        continue;
                    }
                }
            } else {
                // No explicit stop was requested. A repeatedly crashing maker
                // is a failure, not a user-stopped conversation.
                let problem = match outcome {
                    Outcome::AgentExited(problem) => problem,
                    _ => None,
                };
                let error = problem.unwrap_or_else(|| crate::session::TurnError {
                    kind: "agent".into(),
                    message: "The agent's process repeatedly stopped before finishing the turn.".into(),
                    status: None,
                    limit: None,
                });
                if let Some(facts) = &mut moments.facts {
                    facts.retries_exhausted();
                }
                end = end.with_outcome(Outcome::Failed(error));
            }
        }
        // (It ended before it could be left: no attempt follows for the next resident to begin.)
        retries.send_modify(|gate| gate.retry = Retry::No);
        publish.send_replace(State::Finishing(controls.clone()));
        let completion = end.final_write(&mut writer, &stop).await;
        let _ = retirement.end().await;
        break completion;
    };
    retries.send_modify(|gate| gate.retry = Retry::No);
    if let Some(facts) = moments.facts.take() {
        let outcome = completion.as_ref().ok().and_then(Option::as_ref);
        facts.finish(outcome, stop.is_cancelled());
    }
    publish.send_replace(State::Done(controls, completion));
}

/// A confirmed process loss during native startup needn't produce a terminal
/// event; ambiguous transport failures are ordinary failures, not permission
/// to start a competing process.
fn unreported(provider: &str, error: io::Error) -> End {
    if crate::session::is_process_lost(&error) {
        let mut result = failed_for(provider, &error);
        let Outcome::Failed(problem) = result.outcome else { unreachable!() };
        result.outcome = Outcome::AgentExited(Some(problem));
        End::Lost(result)
    } else if matches!(error.kind(), ErrorKind::BrokenPipe | ErrorKind::UnexpectedEof | ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted) {
        // The native turn might still be alive; do not start a competing process.
        End::Unreported(io::Error::new(ErrorKind::ConnectionAborted, error))
    } else {
        End::Unreported(error)
    }
}

/// The maker resumes its saved native conversation. A new native message ID
/// avoids a protocol's prompt deduplication, but the logical turn ID stays put.
/// Keep the original request and attachments in case native resume fails.
/// The sink's handover removes them if the native thread already saw them.
fn continuation(mut input: TurnInput, model: ModelRef, why: Again) -> io::Result<TurnInput> {
    input.model = model;
    if matches!(input.kind, TurnKind::Compact { .. }) {
        return Ok(input);
    }
    let (text, files) = match input.kind {
        TurnKind::Prompt(prompt) if prompt.id != input.id => (why.asks(Again::original(&prompt.text)), prompt.files),
        TurnKind::Prompt(prompt) => (why.asks(Some(&prompt.text)), prompt.files),
        _ => (why.asks(None), Vec::new()),
    };
    input.kind = TurnKind::Prompt(Prompt {
        id: crate::session_store::SessionStore::make_id("msg")?,
        text,
        files,
        synthetic: true,
        card_answer: None,
    });
    Ok(input)
}

#[allow(clippy::too_many_arguments)]
async fn drive_attempt<F, Fut>(
    attempt: Attempt,
    controls: &Arc<Controls>,
    writer: &mut Projection,
    foreground: &mut Foreground,
    moments: &mut Moments,
    publish: &watch::Sender<State>,
    waiting_start: &AtomicBool,
    boundary: &F,
    switch: &Switch,
    retries: &Retries,
    stop: &CancellationToken,
) -> End
where
    F: Fn() -> Fut + Send + Sync,
    Fut: std::future::Future<Output = ()> + Send,
{
    let Attempt {
        thread,
        mut input,
        sink,
        mut writes,
        ..
    } = attempt;
    let native_steer = thread.takes_steers();
    // Cancel an unresolved native startup without pretending the person asked
    // to Stop. If it already returned a controller, take back that attempt.
    let startup = sink.startup.get_or_init(|| input.start_cancel.child_token()).clone();
    input.start_cancel = startup.clone();
    let start = thread.start(input, sink);
    tokio::pin!(start);
    let mut started = false;
    let mut writes_closed = false;
    let native_step = crate::accounts::Provider::of_model(&controls.model.provider)
        .is_some_and(|provider| matches!(provider.kind,
            crate::accounts::AgentKind::OpenCode | crate::accounts::AgentKind::Claude));
    let mut active: Option<Arc<dyn ActiveTurn>> = None;
    let mut abort: Option<AdapterCall<'static, ()>> = None;
    let mut deadline = waiting_start.load(Ordering::Acquire)
        .then(|| tokio::time::Instant::now() + start_wait());
    let mut expired = false;
    let mut asked = false;
    // The tools it runs now: with none left, its step is done.
    let mut tools = HashSet::new();
    let mut leave: Option<AdapterCall<'static, Leave>> = None;
    let mut leaving: Option<AdapterCall<'static, ()>> = None;
    loop {
        let save_at = writer.save_at();
        tokio::select! {
            // (What streamed is saved a moment after, at most.)
            () = crate::subagent::save_after(save_at) => {
                if let Err(error) = writer.save().await {
                    return End::Unwritable(shared_error(&error));
                }
            }
            () = async {
                match deadline {
                    Some(at) => tokio::time::sleep_until(at).await,
                    None => std::future::pending().await,
                }
            } => {
                if expired {
                    // Retire the sink even if the adapter never acknowledges
                    // the cancellation. The input remains unconfirmed, not
                    // automatically resent to a potentially live native turn.
                    return End::Lost(failed_for(&controls.model.provider, &start_timeout()));
                }
                // What it waits behind waits for the person: that's no start that got lost. Once
                // they answered, it has its whole time again.
                if controls.asks.waits_for_an_answer() {
                    asked = true;
                    deadline = Some(tokio::time::Instant::now() + ASKED_AGAIN);
                    continue;
                }
                if std::mem::take(&mut asked) {
                    deadline = Some(tokio::time::Instant::now() + start_wait());
                    continue;
                }
                eprintln!("Kuvo timed out waiting for {} to start the message in {}", controls.model.provider, moments.session);
                expired = true;
                deadline = Some(tokio::time::Instant::now() + START_ABORT_GRACE);
                startup.cancel();
                if let Some(turn) = active.clone() {
                    abort = Some(Box::pin(async move { turn.abort_start().await }));
                }
            }
            result = async { abort.as_mut().expect("abort pending").await }, if abort.is_some() => {
                abort = None;
                if let Err(error) = result {
                    eprintln!("Kuvo could not take back an unstarted turn: {error}");
                }
            }
            // (Asked and told beside its events: it may have to say one before it answers.)
            can = async { leave.as_mut().expect("asked whether it can be left").await }, if leave.is_some() => {
                leave = None;
                if matches!(can, Ok(Leave::Now)) && tools.is_empty() && !stop.is_cancelled()
                    && may_leave(switch, controls, foreground)
                    && let Some(turn) = active.clone()
                    && begins_leaving(retries)
                {
                    switch.models().left = true;
                    leaving = Some(Box::pin(async move { turn.interrupt().await }));
                }
            }
            told = async { leaving.as_mut().expect("being left").await }, if leaving.is_some() => {
                leaving = None;
                if let Err(error) = told {
                    // (It goes on as it was, and is left after another step.)
                    eprintln!("Kuvo could not leave a turn for another model: {error}");
                    switch.models().left = false;
                    retries.send_modify(|gate| gate.retry = Retry::No);
                }
            }
            reply = &mut start, if !started => {
                match reply {
                    Ok(turn) => {
                        if writes_closed && !expired {
                            return unreported(&controls.model.provider, io::Error::new(ErrorKind::BrokenPipe, "The adapter stopped reporting its turn."));
                        }
                        started = true;
                        if let Some(facts) = &mut moments.facts {
                            facts.agent_started();
                        }
                        active = Some(turn.clone());
                        if expired {
                            abort = Some(Box::pin(async move { turn.abort_start().await }));
                        } else {
                            publish.send_replace(State::Active(controls.clone(), turn));
                        }
                        if !expired && native_steer && controls.replay_from > 0 { boundary().await; }
                    }
                    Err(_) if expired => return End::Lost(failed_for(&controls.model.provider, &start_timeout())),
                    Err(error) => return unreported(&controls.model.provider, error),
                }
            }
            update = writes.recv(), if !writes_closed => {
                let Some(update) = update else {
                    // Don't wait on an unresolved start outside the select:
                    // it too must be subject to the handoff's deadline.
                    if started {
                        return if expired { End::Lost(failed_for(&controls.model.provider, &start_timeout())) }
                            else { unreported(&controls.model.provider, io::Error::new(ErrorKind::BrokenPipe, "The adapter stopped reporting its turn.")) };
                    }
                    writes_closed = true;
                    continue;
                };
                if let TurnEvent::Finished(result) = &update.event.event {
                    let result = result.clone();
                    let end = End::Reported(update, result);
                    return if expired {
                        end.with_outcome(failed_for(&controls.model.provider, &start_timeout()).outcome)
                    } else { end };
                }
                let settled = settles(&mut tools, &update.event.event) && update.event.delivery == Delivery::Live;
                match &update.event.event {
                    TurnEvent::CompactionStarted => switch.models().summarizing = true,
                    TurnEvent::CompactionEnded { .. } | TurnEvent::StepStarted { .. } => switch.models().summarizing = false,
                    _ => {}
                }
                // Adapters also synthesize display steps on first text and at turn end.
                // Only a live completion, with no concurrent tool left, can end this wait.
                let completed = tools.is_empty() && update.event.delivery == Delivery::Live
                    && (settled || completed_step(&controls.model.provider, &update.event.event));
                let step = !native_steer && matches!(&update.event.event, TurnEvent::StepBoundary);
                // A native execution or model activity proves this is no
                // longer a silent handoff. Codex and ACP open a display
                // step before submitting the prompt; that alone proves nothing.
                let progress = matches!(&update.event.event,
                    TurnEvent::PromptStarted | TurnEvent::Tool { .. } | TurnEvent::Retrying(_)
                    | TurnEvent::CompactionStarted)
                    || matches!(&update.event.event, TurnEvent::TextDelta { delta, .. } if !delta.is_empty())
                    || native_step && matches!(&update.event.event, TurnEvent::StepStarted { .. });
                let newly_started = !expired && progress && waiting_start.swap(false, Ordering::AcqRel);
                if newly_started { deadline = None; }
                foreground.heard(&update.event.event);
                moments.heard(&update.event.event);
                let result = writer.apply(&update.event).await;
                let error = result.as_ref().err().map(shared_error);
                update.finish(result);
                if let Some(error) = error { return End::Unwritable(error); }
                if completed { switch.step_done.send_replace(Some(tokio::time::Instant::now())); }
                if step || newly_started { boundary().await; }
                if settled && !expired && leave.is_none() && !stop.is_cancelled()
                    && may_leave(switch, controls, foreground)
                    && let Some(turn) = active.clone()
                {
                    leave = Some(Box::pin(async move { turn.leave().await }));
                }
            }
        }
    }
}

fn completed_step(provider: &str, event: &TurnEvent) -> bool {
    use crate::accounts::{AgentKind, Provider};
    match event {
        // Claude Code and OpenCode name the nonterminal finish.
        TurnEvent::StepEnded { finish: Some(why), error: None, .. } => why == "tool-calls",
        // Codex reports usage at the end of a model call. Empty ends are display-only.
        TurnEvent::StepEnded { usage: Some(_), error: None, .. } =>
            Provider::of_model(provider).is_some_and(|p| p.kind == AgentKind::Codex),
        TurnEvent::StepBoundary =>
            Provider::of_model(provider).is_some_and(|p| p.kind == AgentKind::Cursor),
        _ => false,
    }
}

/// Whether `event` ends the last of the `tools` its agent runs.
fn settles(tools: &mut HashSet<String>, event: &TurnEvent) -> bool {
    match event {
        TurnEvent::Tool { id, state: ToolState::Streaming(_) | ToolState::Running { .. }, .. } => {
            tools.insert(id.clone());
            false
        }
        TurnEvent::Tool { id, state: ToolState::Completed { .. } | ToolState::Failed { .. }, .. } => {
            tools.remove(id);
            tools.is_empty()
        }
        _ => false,
    }
}

/// Whether the turn waits to go on on another model, and leaving its agent now ends neither a
/// subagent nor what it asks.
fn may_leave(switch: &Switch, controls: &Controls, foreground: &Foreground) -> bool {
    switch.waits() && !controls.asks.waits_for_an_answer() && foreground.subagents() == 0
}

/// Its agent is about to be left, unless this resident makes way: then the next one does it. One
/// that makes way meanwhile waits for what the agent did to be saved, as for a lost process.
fn begins_leaving(retries: &Retries) -> bool {
    retries.send_if_modified(|gate| {
        if !gate.closed {
            gate.retry = Retry::Settling;
        }
        !gate.closed
    })
}

/// A turn its agent couldn't start ends failed with why, or stopped if you
/// stopped it meanwhile.
async fn couldnt_start(
    writer: &mut impl TurnWriter,
    error: io::Error,
    stop: &CancellationToken,
) -> Completion {
    if stop.is_cancelled() {
        if let Err(unwritten) = writer.stopped().await {
            eprintln!("Kuvo could not write a turn stopped as it started: {unwritten}");
        }
        return Ok(Some(Outcome::Interrupted));
    }
    if let Err(unwritten) = writer.abandon(&error).await {
        eprintln!("Kuvo could not write a turn that failed to start: {unwritten}");
    }
    Err(Arc::new(error))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::TurnSink;
    use futures_util::poll;

    struct Unused;
    impl Thread for Unused {
        fn start(&self, _: TurnInput, _: Arc<dyn TurnSink>) -> AdapterCall<'_, Arc<dyn ActiveTurn>> {
            Box::pin(async { Err(io::Error::other("nothing starts here")) })
        }
    }

    /// A turn whose process is gone, and what that did isn't saved yet.
    fn settling() -> (RunningTurn, Arc<Controls>, watch::Sender<State>) {
        let controls = Arc::new(Controls {
            replay_from: 1,
            model: ModelRef { provider: "codex-cli".into(), id: "one".into(), variant: None },
            thread: Arc::new(Unused),
            asks: crate::turn_sink::no_turn_yet(),
        });
        let (publish, state) = watch::channel(State::Between(controls.clone()));
        let gate = RetryGate { retry: Retry::Settling, closed: false };
        let turn = RunningTurn {
            state,
            stop: CancellationToken::new(),
            waiting_start: Arc::default(),
            retries: Retries::new(watch::channel(gate).0),
            making_way: CancellationToken::new(),
            superseded: Default::default(),
            pause: Default::default(),
            switch: Switch::new(controls.model.clone()),
        };
        (turn, controls, publish)
    }

    fn waits(turn: &RunningTurn) {
        turn.retries.send_modify(|gate| gate.retry = Retry::Waiting("msg_row".into()));
    }

    #[tokio::test]
    async fn a_retry_is_handed_over_once_its_exit_is_saved_and_no_longer_begins_here() {
        let (turn, _, _publish) = settling();
        let mut handing = Box::pin(turn.hand_over_retry());
        assert!(poll!(&mut handing).is_pending());
        waits(&turn);
        assert_eq!(handing.await.as_deref(), Some("msg_row"));
        assert!(!begins_retry(&turn.retries));
        assert_eq!(turn.hand_over_retry().await, None);
    }

    #[tokio::test]
    async fn a_stop_while_the_handover_waits_leaves_no_retry_and_answers_once_the_turn_ended() {
        let (turn, controls, publish) = settling();
        let mut handing = Box::pin(turn.hand_over_retry());
        assert!(poll!(&mut handing).is_pending());
        let mut stopping = Box::pin(turn.interrupt());
        assert!(poll!(&mut stopping).is_pending());
        waits(&turn);
        assert_eq!(handing.await, None);
        assert!(!begins_retry(&turn.retries));
        assert!(poll!(&mut stopping).is_pending(), "its end isn't saved yet");
        publish.send_replace(State::Done(controls, Ok(Some(Outcome::Interrupted))));
        stopping.await.unwrap();
    }
}
