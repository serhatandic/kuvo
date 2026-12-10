//! Drive a thread's startup, transcript writes and controls independently.

use crate::{
    foreground::Foreground,
    runtime::AdapterCall,
    session::{
        ActiveTurn, EventEnvelope, ModelRef, Outcome, Prompt, Steer, SteerReceipt,
        Thread, TurnEvent, TurnInput, TurnKind, TurnResult, PROCESS_CARRY_ON,
    },
    turn_projection::{Projection, failed_result},
    turn_sink::{EventWrite, ResidentSink},
};
use std::{
    io::{self, ErrorKind},
    sync::Arc,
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

/// Opens another native attempt of the same logical turn, on the same account.
pub(crate) type Reopen = Box<dyn Fn(TurnInput) -> AdapterCall<'static, Attempt> + Send + Sync>;

/// Bound consecutive process crashes, rather than restarting a broken installation forever.
const PROCESS_RESTARTS: u32 = 3;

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
        tokio::spawn(run(
            attempt,
            control,
            writer,
            foreground,
            moments,
            publish,
            stop.clone(),
            boundary,
            reopen,
        ));
        Self { state, stop }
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
            Ok(State::Done(_, Err(error))) => Err(io::Error::new(error.kind(), error.to_string())),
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
            Ok(State::Done(_, Err(error))) => Err(io::Error::new(error.kind(), error.to_string())),
            _ => Err(io::Error::new(
                ErrorKind::BrokenPipe,
                "The agent stopped while starting.",
            )),
        }
    }

    pub async fn steer(&self, prompt: Prompt, number: u64) -> io::Result<Steer> {
        // Selecting an already-ended turn cannot have sent anything to
        // the agent. Only errors from the adapter call are ambiguous.
        let Ok(turn) = self.active(number).await else {
            return Ok(Steer::Declined);
        };
        turn.steer(prompt).await
    }

    pub async fn steer_receipt(&self, prompt: &Prompt, number: u64) -> Option<SteerReceipt> {
        self.active(number).await.ok()?.steer_receipt(prompt)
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
            if between
                || self.control().replay_from != number
                || (self.is_finishing() && self.finished().await.is_ok())
            {
                return Ok(());
            }
        }
        result
    }

    pub(crate) fn is_finishing(&self) -> bool {
        matches!(&*self.state.borrow(), State::Finishing(_) | State::Done(..))
    }

    pub(crate) fn accepts_steers(&self) -> bool {
        matches!(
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
            Ok(State::Done(_, Err(error))) => Err(io::Error::new(error.kind(), error.to_string())),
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
    fn result(&self) -> Option<TurnResult> {
        match self {
            Self::Reported(_, result) => Some(result.clone()),
            Self::Unreported(error) => Some(failed_result(error)),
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
    async fn partial_write(self, writer: &mut Projection, result: &TurnResult) -> io::Result<()> {
        let saved = writer.finish_attempt(result).await;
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
fn shared_error(error: &io::Error) -> Arc<io::Error> {
    Arc::new(io::Error::new(error.kind(), error.to_string()))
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
    boundary: F,
    reopen: Reopen,
) where
    F: Fn() -> Fut + Send + Sync,
    Fut: std::future::Future<Output = ()> + Send,
{
    let mut process_restarts = 0;
    let completion = loop {
        let previous = attempt.input.clone();
        let retirement = attempt.sink.retirement();
        let mut end = drive_attempt(
            attempt,
            &controls,
            &mut writer,
            &mut foreground,
            &mut moments,
            &publish,
            &boundary,
        )
        .await;
        // A native background terminal may already be listed. Remove the
        // temporary foreground entry before the portable idle row can be read.
        foreground.end_all();
        let result = end.result();
        if let Some(TurnResult { outcome: Outcome::AgentExited(problem), .. }) = result {
            if !stop.is_cancelled() && let Some(facts) = &mut moments.facts {
                facts.process_exited();
            }
            if stop.is_cancelled() {
                end = end.with_outcome(Outcome::Interrupted);
            } else if process_restarts < PROCESS_RESTARTS {
                process_restarts += 1;
                publish.send_replace(State::Between(controls.clone()));
                // Keep the partial steps, snapshot and logical turn alive. A new
                // sink gets its own ask port only after the previous one retires.
                let result = end.result().expect("process exit result");
                let saved = end.partial_write(&mut writer, &result).await;
                let _ = retirement.end().await;
                if let Err(error) = saved {
                    break Err(Arc::new(error));
                }
                if let Err(error) = writer.restart_attempt().await {
                    break Err(Arc::new(error));
                }
                let input = continuation(previous);
                // Stop during the delay or a new start cancels the logical turn.
                let next = tokio::select! {
                    biased;
                    () = stop.cancelled() => None,
                    next = async {
                        tokio::time::sleep(Duration::from_millis(250 * u64::from(process_restarts))).await;
                        reopen(input?).await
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
                let error = problem.unwrap_or_else(|| crate::session::TurnError {
                    kind: "agent".into(),
                    message: "The agent's process repeatedly stopped before finishing the turn.".into(),
                    status: None,
                    limit: None,
                });
                end = end.with_outcome(Outcome::Failed(error));
            }
        }
        publish.send_replace(State::Finishing(controls.clone()));
        let completion = end.final_write(&mut writer, &stop).await;
        let _ = retirement.end().await;
        break completion;
    };
    if let Some(facts) = moments.facts.take() {
        let outcome = completion.as_ref().ok().and_then(Option::as_ref);
        facts.finish(outcome, stop.is_cancelled());
    }
    publish.send_replace(State::Done(controls, completion));
}

/// A confirmed process loss during native startup needn't produce a terminal
/// event; ambiguous transport failures are ordinary failures, not permission
/// to start a competing process.
fn unreported(error: io::Error) -> End {
    if crate::session::is_process_lost(&error) {
        let mut result = failed_result(&error);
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
fn continuation(mut input: TurnInput) -> io::Result<TurnInput> {
    if matches!(input.kind, TurnKind::Compact) {
        return Ok(input);
    }
    let (text, files) = match input.kind {
        TurnKind::Prompt(prompt) if prompt.id != input.id => (prompt.text, prompt.files),
        TurnKind::Prompt(prompt) => {
            (format!("{PROCESS_CARRY_ON}\n\nOriginal message:\n{}", prompt.text), prompt.files)
        }
        _ => (PROCESS_CARRY_ON.to_owned(), Vec::new()),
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
    boundary: &F,
) -> End
where
    F: Fn() -> Fut + Send + Sync,
    Fut: std::future::Future<Output = ()> + Send,
{
    let Attempt {
        thread,
        input,
        sink,
        mut writes,
        ..
    } = attempt;
    let native_steer = thread.takes_steers();
    let start = thread.start(input, sink);
    tokio::pin!(start);
    let mut started = false;
    loop {
        let save_at = writer.save_at();
        tokio::select! {
            // (What streamed is saved a moment after, at most.)
            () = crate::subagent::save_after(save_at) => {
                if let Err(error) = writer.save().await {
                    return End::Unwritable(shared_error(&error));
                }
            }
            reply = &mut start, if !started => {
                match reply {
                    Ok(turn) => {
                        started = true;
                        if let Some(facts) = &mut moments.facts {
                            facts.agent_started();
                        }
                        publish.send_replace(State::Active(controls.clone(), turn));
                        if native_steer && controls.replay_from > 0 { boundary().await; }
                    }
                    Err(error) => return unreported(error),
                }
            }
            update = writes.recv() => {
                let Some(update) = update else {
                    let quiet = || io::Error::new(ErrorKind::BrokenPipe, "The adapter stopped reporting its turn.");
                    let error = if started { quiet() } else {
                        match (&mut start).await {
                            Ok(_) => quiet(),
                            Err(error) => error,
                        }
                    };
                    return unreported(error);
                };
                if let TurnEvent::Finished(result) = &update.event.event {
                    let result = result.clone();
                    return End::Reported(update, result);
                }
                let step = !native_steer && matches!(&update.event.event, TurnEvent::StepBoundary);
                foreground.heard(&update.event.event);
                moments.heard(&update.event.event);
                let result = writer.apply(&update.event).await;
                let error = result.as_ref().err().map(shared_error);
                update.finish(result);
                if let Some(error) = error { return End::Unwritable(error); }
                if step { boundary().await; }
            }
        }
    }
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
