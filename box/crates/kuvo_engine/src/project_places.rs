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
    /// It's here, up to date as far as it could be brought.
    pub ready: bool,
}

/// What puts projects here from your other computers (the box's work).
pub trait ProjectPlaces: Send + Sync {
    /// `project` (`{from, source, remote?}`) put here, or the one asked for already, brought up to
    /// date where nothing of its own here would be lost.
    fn place(&self, project: &Value) -> Result<Placed, Refusal>;
    /// `session` works in placement `id`: what's sent to it waits until that's ready.
    fn hold(&self, id: &str, session: &str);
    /// Whether what's sent to `session` waits for its project now.
    fn holds(&self, session: &str) -> bool;
    /// `session`'s project as its page tells it; none for one in no placement.
    fn session_project<'a>(&'a self, session: &'a str) -> futures_util::future::BoxFuture<'a, Option<Value>>;
}

impl Engine {
    /// What puts projects here from your other computers.
    pub fn attach_project_places(&self, places: Arc<dyn ProjectPlaces>) {
        let _ = self.project_places.set(places);
    }

    pub(crate) fn project_places(&self) -> Option<&Arc<dyn ProjectPlaces>> {
        self.project_places.get()
    }

    /// Whether what's sent to `session` waits for its project.
    pub(crate) fn project_holds(&self, session: &str) -> bool {
        self.project_places.get().is_some_and(|places| places.holds(session))
    }

    /// `session`'s project as its page tells it (`project`), where it's one put here.
    pub async fn session_project(&self, session: &str) -> Option<Value> {
        self.project_places.get()?.session_project(session).await
    }

    /// `session`'s project is here: what waited for it goes, in order. False where its coding
    /// agent can't be reached yet (it's tried again).
    pub async fn project_ready(&self, session: &str) -> io::Result<bool> {
        let _turn = self.turn(session).await;
        let Ok(_admitted) = crate::session_move::admit(self, session, None).await else { return Ok(false) };
        let Some(place) = queue::Place::passive(self, session).await else { return Ok(false) };
        let saved = self.queues.get(session).await?;
        let entries = queue::inbox(self, place.target(), session).await.map_err(io::Error::other)?;
        queue::drain(self, place.target(), session, &saved, &entries).await?;
        Ok(true)
    }
}
