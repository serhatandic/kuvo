//! Sessions in a project another of your computers has, put on this one for them
//! (`projects.place`): started at once in the folder it goes in, with what's sent to them waiting
//! in their queue until it's there, then going in order, once.

use std::{io, path::PathBuf, sync::Arc};

use kuvo_server::Refusal;
use serde_json::Value;

use crate::{Engine, queue};

/// A project put here for a session, as [`ProjectPlaces::place`] gives it.
pub struct Placed {
    /// Its placement here.
    pub id: String,
    /// The folder it's in here: made, and empty while it's on its way.
    pub folder: PathBuf,
}

/// What puts projects here from your other computers (the box's work).
pub trait ProjectPlaces: Send + Sync {
    fn trips(&self) -> &dyn ProjectTrips;
    /// `project` (`{from, source, remote?}`) put here, or the one asked for already, brought up to
    /// date where nothing of its own here would be lost.
    fn place(&self, project: &Value) -> Result<Placed, Refusal>;
    /// A worktree needs the actual checkout before the session can be created.
    fn ready_for_worktree<'a>(&'a self, placed: &'a Placed) -> futures_util::future::BoxFuture<'a, Result<(), Refusal>>;
    /// `session` works in placement `id`: what's sent to it waits until that's ready.
    fn hold(&self, id: &str, session: &str);
    /// Whether what's sent to `session` waits for its project now.
    fn holds(&self, session: &str) -> bool;
    /// Whether `session` works in a project put here (held now or before).
    fn placed(&self, session: &str) -> bool;
    /// `session`'s project as its page tells it; none for one in no placement.
    fn session_project<'a>(&'a self, session: &'a str, local: bool) -> futures_util::future::BoxFuture<'a, Option<Value>>;
}

impl Engine {
    /// What puts projects here from your other computers.
    pub fn attach_project_places(&self, places: Arc<dyn ProjectPlaces>) {
        let _ = self.project_places.set(places);
    }

    pub fn project_places(&self) -> Option<&Arc<dyn ProjectPlaces>> {
        self.project_places.get()
    }

    /// The sessions whose messages waited for their project when the box stopped, held as the
    /// box starts until what puts projects here is attached (it says from then on).
    pub fn hold_until_placed(&self, sessions: impl IntoIterator<Item = String>) {
        if let Ok(mut held) = self.project_held_early.lock() {
            held.extend(sessions);
        }
    }

    /// Whether what's sent to `session` waits for its project.
    pub(crate) fn project_holds(&self, session: &str) -> bool {
        match self.project_places.get() {
            Some(places) => places.holds(session),
            None => self.project_held_early.lock().is_ok_and(|held| held.contains(session)),
        }
    }

    /// `session` has no model yet and nothing here to run it on (Chief, until someone has signed in
    /// to an agent): what's sent to it waits in its queue, drawn in its conversation as sent, with
    /// `line` under it (what it waits for, where that's known).
    pub fn wait_for_model(&self, session: &str, line: Option<String>) {
        let Ok(mut held) = self.awaits_model.lock() else { return };
        if held.insert(session.to_owned(), line.clone()) != Some(line) {
            drop(held);
            self.queues.notify();
        }
    }

    /// `session` has one: what's sent to it goes, and what waited with [`Engine::release`]. Whether
    /// it had none until now.
    pub fn has_model(&self, session: &str) -> bool {
        // (Its messages go behind those that waited from here on, with no moment in between.)
        if self.waits_for_model(session) && let Ok(mut awaited) = self.awaited_model.lock() {
            awaited.insert(session.to_owned());
        }
        self.awaits_model.lock().is_ok_and(|mut held| held.remove(session).is_some())
    }

    pub fn waits_for_model(&self, session: &str) -> bool {
        self.model_awaited(session).is_some()
    }

    /// What's said under what waits for `session`'s model; none where nothing does.
    pub(crate) fn model_awaited(&self, session: &str) -> Option<Option<String>> {
        self.awaits_model.lock().ok()?.get(session).cloned()
    }

    /// Whether what's sent to `session` waits: for its project, or for a model.
    pub(crate) fn holds(&self, session: &str) -> bool {
        self.project_holds(session) || self.waits_for_model(session)
    }

    /// A session with messages still waiting from when it held, for its project or for a model: a
    /// new one waits behind them, so they go in order.
    pub(crate) async fn has_backlog(&self, session: &str) -> bool {
        let awaited = self.awaited_model.lock().is_ok_and(|awaited| awaited.contains(session));
        if !awaited && !self.project_places.get().is_some_and(|places| places.placed(session)) {
            return false;
        }
        let waits = self.queues.get(session).await.is_ok_and(|queue| queue.has_waiting());
        if awaited && !waits && let Ok(mut awaited) = self.awaited_model.lock() {
            awaited.remove(session);
        }
        waits
    }

    /// `session`'s project as its page tells it (`project`), where it's one put here.
    pub async fn session_project(&self, session: &str, local: bool) -> Option<Value> {
        self.project_places.get()?.session_project(session, local).await
    }

    /// `session`'s project is here, or its model: what waited for it goes, in order. False where
    /// its coding agent can't be reached yet (it's tried again).
    /// A session that isn't here any more (deleted, or moved) has nothing to go: true.
    pub async fn release(&self, session: &str) -> io::Result<bool> {
        if self.holds(session) { return Ok(false); }
        let _turn = self.turn(session).await;
        if !self.queues.get(session).await?.has_waiting() { return Ok(true); }
        let Ok(_admitted) = crate::session_move::admit(self, session, None).await else { return Ok(false) };
        if self.agent_source().is_none() { return Ok(false); }
        let place = match queue::Place::agents(self, session).await {
            Ok(Some(place)) => place,
            Ok(None) => return Ok(true),
            Err(_) => return Ok(false),
        };
        // (A retry may have taken the placement again while this waited.)
        if self.holds(session) { return Ok(false); }
        let saved = self.queues.get(session).await?;
        let entries = queue::inbox(self, place.target(), session).await.map_err(io::Error::other)?;
        if self.holds(session) { return Ok(false); }
        queue::drain(self, place.target(), session, &saved, &entries).await?;
        Ok(true)
    }
}

/// Only the local resident provides a source path. The receiving resident
/// resolves the move id against the transfer it accepted from that peer.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct ProjectTrip {
    pub id: String,
    pub folder: PathBuf,
    pub peer: String,
    pub sessions: Vec<String>,
    pub env: Option<bool>,
    #[serde(default)]
    pub home: bool,
}

pub trait ProjectTrips: Send + Sync {
    fn returning(&self, _folder: &std::path::Path, _peer: &str) -> bool { false }
    fn arrived<'a>(&'a self, _id: &'a str, _session: &'a str) -> futures_util::future::BoxFuture<'a, io::Result<()>> {
        Box::pin(async { Ok(()) })
    }
    fn retired<'a>(&'a self, _session: &'a str) -> futures_util::future::BoxFuture<'a, io::Result<()>> {
        Box::pin(async { Ok(()) })
    }
    fn freeze(&self, _trip: &ProjectTrip, _names: Option<&[String]>) -> io::Result<()> { Ok(()) }
    fn check_source(&self, _trip: &ProjectTrip) -> io::Result<()> { Ok(()) }
    fn bundle(&self, _trip: &ProjectTrip, _carry: &std::path::Path) -> io::Result<()> { Ok(()) }
    /// Idempotent, after the decision has been saved. Only an admitted receiver has a carry.
    fn settle(&self, _peer: &str, _trip: &str, admitted: bool, _carry: Option<&std::path::Path>) -> io::Result<()> {
        if admitted { Ok(()) } else { Err(io::ErrorKind::Unsupported.into()) }
    }
    fn inspect<'a>(
        &'a self,
        folder: &'a std::path::Path,
        peers: Vec<String>,
    ) -> futures_util::future::BoxFuture<'a, io::Result<TripPreview>>;
    fn send<'a>(
        &'a self,
        trip: &'a ProjectTrip,
        final_copy: bool,
    ) -> futures_util::future::BoxFuture<'a, io::Result<LeftBehind>>;
    fn receive(&self, peer: &str, trip: &str, session: &str) -> io::Result<PathBuf>;
}

#[derive(Default)]
pub struct TripPreview {
    pub name: String,
    pub env: Vec<String>,
    pub home: Option<String>,
    pub refusals: std::collections::BTreeMap<String, String>,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LeftBehind {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub left: Vec<String>,
    pub left_count: usize,
}
