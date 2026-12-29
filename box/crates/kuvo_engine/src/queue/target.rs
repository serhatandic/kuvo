//! Where a conversation's messages go: the line the coding agents keep for theirs.

use std::{io, sync::Arc};

use http::StatusCode;
use serde_json::{Map, Value};

use super::{Delivery, Inbox, Prompt};
use crate::{AgentEdit, AgentLineEdit, AgentLinePrompt, AgentSessionSource, AgentTakeBack, Engine, api};

/// The owned place a command works on: the coding agents', whose conversation it is.
pub(crate) struct Place(pub(crate) Arc<dyn AgentSessionSource>);

impl Place {
    pub(crate) fn target(&self) -> Target<'_> {
        Target(self.0.as_ref())
    }

    /// The coding agents' place for their conversation, if it's theirs.
    pub(crate) async fn agents(
        engine: &Engine,
        session: &str,
    ) -> Result<Option<Self>, kuvo_server::Refusal> {
        Ok(engine.agent_session(session).await?.map(|(source, _)| Self(source)))
    }

    /// The place to follow a conversation's events on.
    pub(crate) async fn passive(engine: &Engine, session: &str) -> Option<Self> {
        Self::agents(engine, session).await.ok().flatten()
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Target<'a>(pub(crate) &'a dyn AgentSessionSource);

/// The agents' errors in the engine's terms, so the queue's checks (a
/// missing message, a refusal) hold for both.
fn answered(error: io::Error) -> api::Error {
    api::Error::Status(io_status(&error), error.to_string())
}

/// A direct agent prompt's queue or agent I/O failure, with the same status as
/// the agent's route would give it. A move fence already supplies its own Refusal.
pub(super) fn refusal(error: io::Error) -> kuvo_server::Refusal {
    kuvo_server::Refusal::new(io_status(&error), error.to_string())
}

fn io_status(error: &io::Error) -> StatusCode {
    match error.kind() {
        io::ErrorKind::NotFound => StatusCode::NOT_FOUND,
        io::ErrorKind::InvalidInput | io::ErrorKind::Unsupported => StatusCode::BAD_REQUEST,
        io::ErrorKind::AlreadyExists => StatusCode::CONFLICT,
        _ => StatusCode::SERVICE_UNAVAILABLE,
    }
}

impl Target<'_> {
    pub(crate) async fn inbox(self, _engine: &Engine, session: &str) -> Result<Vec<Inbox>, api::Error> {
        let rows = self
            .0
            .line(session)
            .await
            .map_err(answered)?
            .ok_or_else(|| answered(io::ErrorKind::NotFound.into()))?;
        rows.into_iter()
            .map(serde_json::from_value)
            .collect::<Result<_, _>>()
            .map_err(api::Error::Invalid)
    }

    /// Whether its agent reads a steer at its next step (where it can't be told, as most do).
    pub(crate) async fn takes_steers(self, session: &str) -> bool {
        self.0.takes_steers(session).await.unwrap_or(true)
    }

    /// Whether the conversation's transcript has message `id`.
    pub(crate) async fn has_message(self, _engine: &Engine, session: &str, id: &str) -> Result<bool, api::Error> {
        self.0.has_message(session, id).await.map_err(answered)
    }

    pub(crate) async fn confirm(self, session: &str, id: &str) -> Result<bool, api::Error> {
        self.0.confirm_line(session, id).await.map_err(answered)
    }

    pub(crate) async fn set_delivery(
        self,
        _engine: &Engine,
        session: &str,
        id: &str,
        delivery: Delivery,
    ) -> Result<(), api::Error> {
        self.0.set_delivery(session, id, delivery == Delivery::Queue).await.map_err(answered)
    }

    /// Take a waiting item out of the line. A missing one is a 404.
    pub(crate) async fn take_back(self, _engine: &Engine, session: &str, id: &str) -> Result<(), api::Error> {
        match self.0.take_back(session, id).await.map_err(answered)? {
            AgentTakeBack::Removed => Ok(()),
            AgentTakeBack::Missing => Err(api::Error::Status(
                StatusCode::NOT_FOUND,
                "It isn’t waiting any more.".into(),
            )),
            AgentTakeBack::Busy => Err(api::Error::Status(
                StatusCode::CONFLICT,
                "Kuvo is checking whether the agent took this message.".into(),
            )),
        }
    }

    /// Change a waiting item in its place, from the revision the edit was made for.
    pub(crate) async fn edit(self, session: &str, id: &str, edit: AgentLineEdit) -> Result<AgentEdit, api::Error> {
        self.0.edit_waiting(session, id, edit).await.map_err(answered)
    }

    /// Hold a waiting item while it's open for editing, or let it go again.
    pub(crate) async fn edit_hold(self, session: &str, id: &str, hold: bool) -> Result<bool, api::Error> {
        self.0.edit_hold(session, id, hold).await.map_err(answered)
    }

    /// Renew an open edit's lease: false once it isn't held.
    pub(crate) async fn renew_edit(self, session: &str, id: &str) -> Result<bool, api::Error> {
        self.0.renew_edit(session, id).await.map_err(answered)
    }

    pub(crate) async fn interrupt(self, _engine: &Engine, session: &str, resume: bool) -> Result<(), api::Error> {
        self.0.interrupt(session, resume).await.map(|_| ()).map_err(answered)
    }

    /// Stop the turn under way only if it's one of `turns`.
    pub(crate) async fn interrupt_turns(self, session: &str, turns: Vec<String>) -> Result<(), api::Error> {
        self.0.interrupt_turns(session, turns).await.map(|_| ()).map_err(answered)
    }

    pub(crate) async fn is_running(self, _engine: &Engine, session: &str) -> Result<bool, api::Error> {
        // The running list includes subagents, but a turn can leave the line
        // before it appears there. Confirm idle with the actor that owns the
        // turn, including its preparation, before advancing the queue.
        if self.0.running_changes().is_some_and(|running| running.borrow().contains(session)) {
            return Ok(true);
        }
        Ok(self.0.current_turn(session).await.map_err(answered)?.is_some())
    }

    /// The conversation's last `limit` rows, newest first.
    pub(crate) async fn recent(self, _engine: &Engine, session: &str, limit: u32) -> Result<Vec<Value>, api::Error> {
        self.0.recent(session, limit).await.map_err(answered)
    }

    /// A conversation with no model (an older record) takes this computer's
    /// starting model first. Do this before the final check for a pause.
    pub(crate) async fn prepare<'a>(
        self,
        engine: &'a Engine,
        session: &'a str,
        id: &str,
    ) -> Result<super::handoff::Handoff<'a>, api::Error> {
        let sending = super::handoff::begin(engine, session, id);
        let header = self.0.session(session).await.map_err(answered)?;
        let named = |header: &Map<String, Value>| header.get("model").is_some_and(|model| model["providerID"].is_string());
        if header.as_ref().is_some_and(|header| !named(header))
            && let Some(model) = crate::start_session::starting_model(engine).await
        {
            self.0.select_model(session, model).await.map_err(answered)?;
        }
        Ok(sending)
    }

    pub(crate) async fn prompt(self, session: &str, prompt: &Prompt) -> Result<Value, api::Error> {
        self.0
            .put_in_line(
                session,
                AgentLinePrompt {
                    id: prompt.id.clone(),
                    text: prompt.text.clone(),
                    files: prompt.files.clone(),
                    queue: prompt.delivery == Delivery::Queue,
                    send_now: prompt.send_now,
                    metadata: prompt.metadata.as_ref().and_then(Value::as_object).cloned(),
                },
            )
            .await
            .map_err(answered)?;
        Ok(Value::Object(Map::new()))
    }
}
