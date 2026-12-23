//! A one-off, tool-free answer collected from a small, disposable turn.

use crate::{
    runtime::AdapterCall,
    session::{
        Answer, AskSink, EventEnvelope, ModelRef, Outcome, PermissionAsk, PermissionMode,
        PermissionReply, Preflight, Prompt, QuestionAsk, TextKind, TurnEvent, TurnInput, TurnKind,
        TurnResult, TurnSink, Usage, VendorState,
    },
};
use std::{
    future::Future,
    io,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

/// What a one-off call came to.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OneOff {
    pub text: String,
    /// The tokens it used, where its agent says and keeps no record of its own that Usage reads
    /// (the others are counted from that).
    pub usage: Option<Usage>,
}

impl From<String> for OneOff {
    fn from(text: String) -> Self {
        Self { text, usage: None }
    }
}

/// Runs a one-off call in a task of its own. Dropping what's returned tells the call to stop, and
/// the task still cleans up after itself: its turn stopped, its conversation and folder gone.
pub(crate) async fn stoppable<F>(run: impl FnOnce(CancellationToken) -> F) -> io::Result<OneOff>
where
    F: Future<Output = io::Result<OneOff>> + Send + 'static,
{
    let stop = CancellationToken::new();
    let running = tokio::spawn(run(stop.clone()));
    let _stop = stop.drop_guard();
    running.await.map_err(io::Error::other)?
}

pub(crate) fn stopped() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "The one-off answer was stopped.")
}

pub(crate) struct Collect {
    text: Mutex<String>,
    done: watch::Sender<Option<TurnResult>>,
}

impl Collect {
    pub fn new() -> Arc<Self> {
        let (done, _) = watch::channel(None);
        Arc::new(Self {
            text: Mutex::new(String::new()),
            done,
        })
    }

    pub async fn result(&self, within: Duration, stop: &CancellationToken) -> io::Result<String> {
        let mut done = self.done.subscribe();
        let result = stop
            .run_until_cancelled(tokio::time::timeout(within, done.wait_for(Option::is_some)))
            .await
            .ok_or_else(stopped)?
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "The one-off answer took too long."))?
            .map_err(|_| io::Error::other("The agent stopped before answering."))?;
        let result = result.as_ref().cloned().expect("finished");
        match result.outcome {
            Outcome::Succeeded => Ok(self
                .text
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .trim()
                .to_owned()),
            Outcome::Failed(error) => Err(io::Error::other(error.message)),
            Outcome::Interrupted => Err(stopped()),
            Outcome::AgentExited(error) => Err(io::Error::other(error.map_or_else(
                || "The agent exited before answering.".to_owned(),
                |error| error.message,
            ))),
        }
    }
}

impl AskSink for Collect {
    fn preflight(&self, _: PermissionAsk, _: bool) -> AdapterCall<'_, Preflight> {
        Box::pin(async { Ok(Preflight::Deny) })
    }

    fn permission(&self, _: PermissionAsk) -> AdapterCall<'_, PermissionReply> {
        Box::pin(async {
            Ok(PermissionReply::denied(Some(
                "The small pass doesn't use tools.".into(),
            )))
        })
    }

    fn question(&self, _: QuestionAsk) -> AdapterCall<'_, Answer> {
        Box::pin(async {
            Ok(Answer::Dismissed {
                reason: Some("The small pass doesn't ask questions.".into()),
            })
        })
    }

    fn cancel_ask<'a>(&'a self, _: &'a str) -> AdapterCall<'a, ()> {
        Box::pin(async { Ok(()) })
    }
}

impl TurnSink for Collect {
    fn event(&self, event: EventEnvelope) -> AdapterCall<'_, ()> {
        Box::pin(async move {
            match event.event {
                TurnEvent::TextDelta {
                    kind: TextKind::Text,
                    delta,
                    ..
                } => self
                    .text
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .push_str(&delta),
                TurnEvent::Finished(result) => {
                    self.done.send_replace(Some(result));
                }
                _ => {}
            }
            Ok(())
        })
    }

    fn save_state(&self, _: VendorState) -> AdapterCall<'_, ()> {
        Box::pin(async { Ok(()) })
    }
}

pub(crate) fn prompt_input(id: String, text: String, model: ModelRef) -> TurnInput {
    TurnInput {
        id: id.clone(),
        kind: TurnKind::Prompt(Prompt {
            id,
            text,
            files: Vec::new(),
            synthetic: false,
            card_answer: None,
        }),
        model,
        instructions: String::new(),
        permissions: PermissionMode::AskFirst,
        plan: false,
        start_cancel: Default::default(),
        bot: false,
    }
}
