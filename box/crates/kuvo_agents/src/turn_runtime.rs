//! Drive a thread's startup, transcript writes and controls independently.

use crate::{
    foreground::Foreground,
    runtime::AdapterCall,
    session::{
        ActiveTurn, EventEnvelope, ModelRef, Outcome, Prompt, Steer, SteerReceipt,
        Thread, TurnEvent, TurnInput, TurnResult,
    },
    turn_projection::Projection,
    turn_sink::{EventWrite, ResidentSink},
};
use std::{
    io::{self, ErrorKind},
    sync::Arc,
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
    /// The agent ended; its transcript and repository files are being finalized.
    Finishing(Arc<Controls>),
    Done(Arc<Controls>, Completion),
}
impl State {
    fn controls(&self) -> &Arc<Controls> {
        match self {
            Self::Starting(controls)
            | Self::Active(controls, _)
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
        replay_from: u64,
    ) -> Self
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = ()> + Send + 'static,
    {
        let control = attempt.controls(replay_from);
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
    async fn active(&self) -> io::Result<Arc<dyn ActiveTurn>> {
        let mut state = self.state.clone();
        let latest = state
            .wait_for(|state| !matches!(state, State::Starting(_)))
            .await;
        match latest.as_deref() {
            Ok(State::Active(_, turn)) => Ok(turn.clone()),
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
            Ok(State::Active(..) | State::Finishing(_) | State::Done(_, Ok(_))) => Ok(()),
            Ok(State::Done(_, Err(error))) => Err(io::Error::new(error.kind(), error.to_string())),
            _ => Err(io::Error::new(
                ErrorKind::BrokenPipe,
                "The agent stopped while starting.",
            )),
        }
    }

    pub async fn steer(&self, prompt: Prompt) -> io::Result<Steer> {
        self.active().await?.steer(prompt).await
    }

    pub async fn steer_receipt(&self, prompt: &Prompt) -> Option<SteerReceipt> {
        self.active().await.ok()?.steer_receipt(prompt)
    }

    pub async fn interrupt(&self) -> io::Result<()> {
        self.stop.cancel();
        let result = match self.active().await {
            Ok(turn) => turn.interrupt().await,
            Err(error) => Err(error),
        };
        if result.is_err() {
            // Cancellation can already be closing the very turn we selected.
            // Wait for its existing completion, rather than refusing a Stop
            // which has successfully interrupted a native start or attempt.
            if self.is_finishing()
                && matches!(self.finished().await, Ok(Some(Outcome::Interrupted)))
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
    Unwritable(Arc<io::Error>),
}
impl End {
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
            Self::Unwritable(error) => Err(error),
        }
    }
}
fn shared_error(error: &io::Error) -> Arc<io::Error> {
    Arc::new(io::Error::new(error.kind(), error.to_string()))
}

#[allow(clippy::too_many_arguments)]
async fn run<F, Fut>(
    attempt: Attempt,
    controls: Arc<Controls>,
    mut writer: Projection,
    mut foreground: Foreground,
    mut moments: Moments,
    publish: watch::Sender<State>,
    stop: CancellationToken,
    boundary: F,
) where
    F: Fn() -> Fut + Send + Sync,
    Fut: std::future::Future<Output = ()> + Send,
{
    let retirement = attempt.sink.retirement();
    let end = drive_attempt(
        attempt,
        &controls,
        &mut writer,
        &mut foreground,
        &mut moments,
        &publish,
        &boundary,
    )
    .await;
    // Native background work remains listed; temporary foreground work ends now.
    foreground.end_all();
    publish.send_replace(State::Finishing(controls.clone()));
    let completion = end.final_write(&mut writer, &stop).await;
    let _ = retirement.end().await;
    if let Some(facts) = moments.facts.take() {
        let outcome = completion.as_ref().ok().and_then(Option::as_ref);
        facts.finish(outcome, stop.is_cancelled());
    }
    publish.send_replace(State::Done(controls, completion));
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
                    }
                    Err(error) => return End::Unreported(error),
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
                    return End::Unreported(error);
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
