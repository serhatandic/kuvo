//! What's been read (PROTOCOL.md, "Read state is the box's"): a conversation read up to where its
//! last turn ended, wherever it lives here, as a client opens it (`POST kuvo/sessions/<id>/read`),
//! as you see a bot, or as the box reads a turn that has nothing for you. What it asks still waits.

use http::StatusCode;
use kuvo_protocol::routes::post_kuvo_sessions_id_read as route;
use kuvo_server::{Access, Refusal, Registry, RouteReply};

use crate::{Engine, LocalSessions, sessions::id};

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
    /// `id` read up to the turn that ended at `idle` (ms; none: its latest), on the coding agents,
    /// as a client reads the conversation it shows.
    pub async fn mark_read(&self, id: &str, idle: Option<u64>) -> Result<Read, Refusal> {
        let failed = || {
            Refusal::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "It couldn’t be marked as read just now. Try again in a moment.",
            )
        };
        // A read writes viewed state. A move must either carry that write or refuse it.
        let _admitted = crate::session_move::admit(self, id, None).await.map_err(|_| failed())?;
        let fence = crate::session_move::action_state(self, id).await?;
        crate::session_move::check_action(&fence).map_err(|_| failed())?;
        if let Some((source, _)) = self.agent_session(id).await? {
            return match source.view(id, idle).await.map_err(|_| failed())? {
                None => Ok(Read::Missing),
                Some(read) => Ok(if read { Read::Now } else { Read::Already }),
            };
        }
        // (Every conversation here is a coding agent's: one they don't have isn't here.)
        Ok(Read::Missing)
    }
}

pub(crate) fn register(engine: &Engine, list: LocalSessions, routes: &mut Registry) {
    let engine = engine.clone();
    routes.register::<route::Spec, _, _>(Access::Any, move |call| {
        let engine = engine.clone();
        let list = list.clone();
        async move {
            let session = id(&call)?;
            match engine.mark_read(&session, None).await? {
                Read::Missing => Err(Refusal::new(
                    StatusCode::NOT_FOUND,
                    "That conversation isn't here.",
                )),
                read => {
                    // A saved write may have raced the directory watch; refresh the inventory
                    // after it is committed, even if it had already been read.
                    list.refresh();
                    Ok(RouteReply::json::<200>(route::Status200 {
                        read: read == Read::Now,
                    }))
                }
            }
        }
    });
}
