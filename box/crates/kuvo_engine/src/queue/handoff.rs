//! Keep a native prompt's backup until the inbox or transcript confirms it.

use std::{collections::BTreeMap, time::Duration};

use http::StatusCode;
use kuvo_os::process::ProcessIdentity;
use kuvo_server::Refusal;
use serde::{Deserialize, Serialize};

use super::{
    Delivery, Inbox, Queue, Target, inbox, queue_failed, reached, save_failed, saved_removal,
    transcript_has,
};
use crate::{Engine, api};

// The native fields also occur in interrupted sends from older residents.
#[derive(Clone, Default, Deserialize, PartialEq, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct Handoffs {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    handoff: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    handoff_settled: Vec<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    handoff_pids: BTreeMap<String, u32>,
}

impl Handoffs {
    pub(super) fn is_empty(&self) -> bool {
        self.handoff.is_empty()
    }

    pub(super) fn contains(&self, id: &str) -> bool {
        self.handoff.iter().any(|each| each == id)
    }

    fn unresolved(&self, id: &str) -> bool {
        self.contains(id)
            && !self.handoff_settled.iter().any(|each| each == id)
            && !self
                .handoff_pids
                .get(id)
                .is_some_and(|pid| matches!(ProcessIdentity::read(*pid), Ok(None)))
    }

    /// Whether this box has a send of `id` out now, to be answered here. (One an earlier box left
    /// unconfirmed names no process, or another: nothing here will answer it.)
    fn sending_here(&self, id: &str) -> bool {
        self.unresolved(id) && self.handoff_pids.get(id) == Some(&std::process::id())
    }

    fn start(&mut self, id: &str, pid: u32) {
        self.clear(id);
        self.handoff.push(id.to_owned());
        if pid > 0 {
            self.handoff_pids.insert(id.to_owned(), pid);
        }
    }

    pub(super) fn clear(&mut self, id: &str) {
        self.handoff.retain(|each| each != id);
        self.handoff_settled.retain(|each| each != id);
        self.handoff_pids.remove(id);
    }

    pub(super) fn check(&self, id: &str) -> Result<(), Refusal> {
        if self.unresolved(id) {
            return Err(busy("The previous send may still be on its way."));
        }
        Ok(())
    }
}

/// How long a change of a waiting message (an edit, a take-back) waits for its send to the agent
/// to be answered, before saying it's still on its way. The client asks once and shows what this
/// says: it never asks again on a timer of its own (docs/architecture/message-delivery.md).
pub(super) const HANDOFF_WAIT: Duration = Duration::from_secs(20);

/// Waits, at most `most`, for a send of `id` to the agent that this box has out to be answered, so
/// a change asked meanwhile is decided here once it has. One an earlier box left unconfirmed isn't
/// waited on: nothing will answer it. (Whatever the queue says then is checked again by the
/// caller, under its turn.)
pub(super) async fn answered(engine: &Engine, session: &str, id: &str, most: Duration) -> Result<(), Refusal> {
    let deadline = tokio::time::Instant::now() + most;
    let mut changes = engine.queues.changes();
    loop {
        changes.borrow_and_update();
        if !engine.queues.get(session).await.map_err(save_failed)?.handoffs.sending_here(id) {
            return Ok(());
        }
        tokio::select! {
            changed = changes.changed() => if changed.is_err() { return Ok(()); },
            () = tokio::time::sleep_until(deadline) => return Ok(()),
        }
    }
}

fn busy(message: &str) -> Refusal {
    Refusal::new(StatusCode::BAD_GATEWAY, message)
}

fn settled(error: &api::Error) -> bool {
    matches!(error, api::Error::Status(_, _)) || error.connection_refused()
}

pub(super) async fn send(
    engine: &Engine,
    target: Target<'_>,
    session: &str,
    id: &str,
    steer: bool,
) -> Result<bool, Refusal> {
    if saved_removal(engine, session, id)
        .await
        .map_err(save_failed)?
        .is_some_and(|removal| !removal.complete)
    {
        return Ok(false);
    }
    let current = engine.queues.get(session).await.map_err(save_failed)?;
    let Some(row) = current.waiting.iter().find(|row| row.id == id) else {
        return Ok(false);
    };
    let Some(mut prompt) = engine
        .queues
        .waiting_prompt(row)
        .await
        .map_err(save_failed)?
    else {
        return Ok(false);
    };
    if !reached(engine, target, session, id)
        .await
        .map_err(queue_failed)?
    {
        engine
            .queues
            .get(session)
            .await
            .map_err(save_failed)?
            .handoffs
            .check(id)?;
        if steer {
            prompt.delivery = Delivery::Steer;
        }
        prompt.send_now = row.send_now;
        engine
            .queues
            .put(session, |state| state.handoffs.start(id, target.pid()))
            .await
            .map_err(save_failed)?;
        #[cfg(debug_assertions)]
        kuvo_store::test_stop::at("queue-marked");
        let result = target
            .prompt(engine, session, &prompt, Duration::from_secs(120))
            .await;
        #[cfg(debug_assertions)]
        kuvo_store::test_stop::at("queue-in-line");
        if result.as_ref().is_ok() || result.as_ref().is_err_and(settled) {
            engine
                .queues
                .put(session, |state| {
                    state.handoffs.handoff_settled.push(id.to_owned())
                })
                .await
                .map_err(save_failed)?;
        }
        result.map_err(queue_failed)?;
        if !reached(engine, target, session, id)
            .await
            .map_err(queue_failed)?
        {
            return Err(busy("A waiting message was not confirmed."));
        }
    } else if row.send_now {
        let entries = inbox(engine, target, session).await.map_err(queue_failed)?;
        if entries.iter().any(|entry| entry.id == id && !entry.send_now && !entry.unconfirmed && !entry.handed_over) {
            match target.0.advance_line(session, id, true, false).await {
                Ok(_) => {},
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {},
                Err(error) => return Err(save_failed(error)),
            }
        }
    }
    engine
        .queues
        .clear(session, id)
        .await
        .map_err(save_failed)?;
    Ok(true)
}

/// Absence can only settle a completed native POST or one whose process died.
pub(super) async fn removable(
    engine: &Engine,
    target: Option<Target<'_>>,
    session: &str,
    id: &str,
    saved: &Handoffs,
    items: Option<&[Inbox]>,
) -> Result<bool, Refusal> {
    if !saved.contains(id) {
        return Ok(true);
    }
    saved.check(id)?;
    let target = target.ok_or_else(|| busy("The engine isn't answering."))?;
    let read;
    let items = match items {
        Some(items) => items,
        None => {
            read = inbox(engine, target, session).await.map_err(queue_failed)?;
            &read
        }
    };
    if items.iter().any(|entry| entry.id == id) {
        return Err(busy("The engine still holds this message."));
    }
    Ok(!transcript_has(engine, target, session, id)
        .await
        .map_err(queue_failed)?)
}

pub(super) async fn pending(
    engine: &Engine,
    target: Target<'_>,
    session: &str,
    mut queue: Queue,
    items: &[Inbox],
) -> Result<Queue, Refusal> {
    for id in &queue.handoffs.handoff {
        if !items.iter().any(|entry| entry.id == *id)
            && transcript_has(engine, target, session, id)
                .await
                .map_err(queue_failed)?
        {
            queue.waiting.retain(|entry| entry.id != *id);
            queue.held.retain(|entry| entry != id);
        }
    }
    Ok(queue)
}
