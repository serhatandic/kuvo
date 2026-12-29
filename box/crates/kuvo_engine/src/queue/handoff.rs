//! One message can be on its way to the agent under a conversation's FIFO turn.
//! A Stop that can't wait for it marks that send. Its completion owns the one
//! later check, so there is no task or timer waiting for a hung agent.

use std::{
    collections::HashMap,
    sync::{Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use crate::Engine;

#[derive(Default)]
pub(super) struct Sends(Mutex<HashMap<String, Sending>>);

struct Sending {
    id: String,
    stopped: bool,
}

#[must_use = "keep the handoff until the agent answers"]
pub(crate) struct Handoff<'a> {
    engine: &'a Engine,
    session: &'a str,
}

pub(super) fn begin<'a>(engine: &'a Engine, session: &'a str, id: &str) -> Handoff<'a> {
    let mut sends = engine.queues.handing.lock();
    sends.insert(
        session.to_owned(),
        Sending {
            id: id.to_owned(),
            stopped: false,
        },
    );
    Handoff { engine, session }
}

impl Sends {
    fn lock(&self) -> MutexGuard<'_, HashMap<String, Sending>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn stop(&self, session: &str, turns: &mut Vec<String>) -> bool {
        if let Some(send) = self.lock().get_mut(session) {
            send.stopped = true;
            if !turns.contains(&send.id) {
                turns.push(send.id.clone());
            }
            return true;
        }
        false
    }
}

impl Handoff<'_> {
    /// Called just before dispatch. If Stop got here first, there will be
    /// no acceptance to check. The message stays in the queue.
    pub(crate) fn held(&self) -> bool {
        let mut sends = self.engine.queues.handing.lock();
        if sends.get(self.session).is_some_and(|send| send.stopped) {
            sends.remove(self.session);
            return true;
        }
        false
    }
}

impl Drop for Handoff<'_> {
    fn drop(&mut self) {
        let send = self.engine.queues.handing.lock().remove(self.session);
        let Some(Sending { id, stopped: true }) = send else {
            return;
        };
        // Join behind any Resume or newer send already waiting. Check under
        // that turn and address only this message, even if the agent moves on.
        let turn = self.engine.turn(self.session);
        let engine = self.engine.clone();
        let session = self.session.to_owned();
        tokio::spawn(async move {
            let check = async {
                let _turn = turn.await;
                let Some(agent) = engine.agent_source() else {
                    return Ok(());
                };
                if engine.queues.get(&session).await?.stopped_send(&id)
                    && agent.current_turn(&session).await?.as_deref() == Some(id.as_str())
                {
                    agent.interrupt_turns(&session, vec![id]).await?;
                }
                Ok::<_, std::io::Error>(())
            };
            if !matches!(
                tokio::time::timeout(Duration::from_secs(30), check).await,
                Ok(Ok(()))
            ) {
                eprintln!(
                    "Kuvo couldn't confirm whether the late message in {session} was stopped."
                );
            }
        });
    }
}
