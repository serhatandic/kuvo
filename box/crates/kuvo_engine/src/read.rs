//! What's been read (PROTOCOL.md, "Read state is the box's"): a conversation read up to where its
//! last turn ended, wherever it lives here, as a client opens it (`POST kuvo/sessions/<id>/read`),
//! as you see a bot, or as the box reads a turn that has nothing for you. What it asks still waits.

use http::{Method, StatusCode};
use kuvo_protocol::routes::post_kuvo_sessions_id_read as route;
use kuvo_server::{Access, Refusal, Registry, RouteReply};
use serde_json::{Value, json};

use crate::{
    Engine, api,
    sessions::{Session, id, path},
};

/// What reading a conversation did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Read {
    /// There's no such conversation here.
    Missing,
    /// Nothing new: it was read that far already.
    Already,
    /// Read, and told to every client (`session.viewed`).
    Now,
}

impl Engine {
    /// `id` read up to the turn that ended at `idle` (ms; none: its latest), on the coding agents
    /// or the engine, as a client reads the conversation it shows.
    pub async fn mark_read(&self, id: &str, idle: Option<u64>) -> Result<Read, Refusal> {
        let failed = || {
            Refusal::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "It couldn’t be marked as read just now. Try again in a moment.",
            )
        };
        if let Some((source, _)) = self.agent_session(id).await? {
            return match source.view(id, idle).await.map_err(|_| failed())? {
                None => Ok(Read::Missing),
                Some(read) => Ok(if read { Read::Now } else { Read::Already }),
            };
        }
        let lease = api::start(self).await?;
        let route = path(id);
        let session = match self.call::<Session>(&lease, Method::GET, &route, None).await {
            Ok(session) => session,
            Err(error) if error.missing() => return Ok(Read::Missing),
            Err(_) => return Err(failed()),
        };
        let viewed = session.time.viewed.unwrap_or_default();
        let Some(idle) = idle.or(session.time.idle).filter(|idle| *idle > viewed) else {
            return Ok(Read::Already);
        };
        let body = json!({ "idle": idle });
        self.call::<Value>(&lease, Method::POST, &format!("{route}/view"), Some(&body))
            .await
            .map_err(|_| failed())?;
        Ok(Read::Now)
    }
}

pub(crate) fn register(engine: &Engine, routes: &mut Registry) {
    let engine = engine.clone();
    routes.register::<route::Spec, _, _>(Access::Any, move |call| {
        let engine = engine.clone();
        async move {
            let session = id(&call)?;
            match engine.mark_read(&session, None).await? {
                Read::Missing => Err(Refusal::new(
                    StatusCode::NOT_FOUND,
                    "That conversation isn't here.",
                )),
                read => Ok(RouteReply::json::<200>(route::Status200 {
                    read: read == Read::Now,
                })),
            }
        }
    });
}
