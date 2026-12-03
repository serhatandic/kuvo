//! Side questions have a list and a separate change stream, not the conversation's inbox.

use kuvo_agents::side_questions::{Model, SideQuestions};
use kuvo_protocol::{
    JsonStatus, Route, RouteSpec,
    shape::{Primitive, Shape},
};
use kuvo_server::{Access, JsonLine, Registry, RouteReply};
use serde_json::{Value, json};
use std::io;

macro_rules! side_route {
    ($name:ident,$method:literal,$path:literal,$body:ty,$shape:expr) => {
        struct $name;
        impl RouteSpec for $name {
            type Body = $body;
            const ROUTE: &'static Route = &Route {
                method: $method,
                path: $path,
                feature: "",
                answers: &[(200, &Shape::Primitive(Primitive::Any))],
                body: $shape,
            };
        }
        impl JsonStatus<200> for $name {
            type Body = Value;
        }
    };
}
side_route!(Summary, "GET", "kuvo/agents/api/kuvo/btw", (), None);
side_route!(List, "GET", "kuvo/agents/api/kuvo/btw/:session", (), None);
side_route!(
    Ask,
    "POST",
    "kuvo/agents/api/kuvo/btw/:session",
    Value,
    Some(&Shape::Primitive(Primitive::Any))
);
side_route!(All, "DELETE", "kuvo/agents/api/kuvo/btw/:session", (), None);
side_route!(
    One,
    "DELETE",
    "kuvo/agents/api/kuvo/btw/:session/:id",
    (),
    None
);
side_route!(
    Thread,
    "DELETE",
    "kuvo/agents/api/kuvo/btw/:session/threads/:thread",
    (),
    None
);
side_route!(
    Threads,
    "GET",
    "kuvo/agents/api/kuvo/btw/:session/threads",
    (),
    None
);
side_route!(
    Events,
    "GET",
    "kuvo/agents/api/kuvo/btw/:session/threads/events",
    (),
    None
);

pub(in crate::serve) fn register(questions: SideQuestions, routes: &mut Registry) {
    let service = questions.clone();
    routes.register::<Summary, _, _>(Access::DesktopOrPaired, move |_| {
        let service = service.clone();
        async move { Ok(RouteReply::json::<200>(service.summary().await.map_err(super::refuse)?)) }
    });
    let service = questions.clone();
    routes.register::<List, _, _>(Access::DesktopOrPaired, move |call| {
        let service = service.clone();
        async move {
            let session = super::turns::session_id(call.param("session"))?;
            Ok(RouteReply::json::<200>(service.list(&session).await.map_err(super::refuse)?))
        }
    });
    let service = questions.clone();
    routes.register::<Ask, _, _>(Access::DesktopOrPaired, move |call| {
        let service = service.clone();
        async move {
            let session = super::turns::session_id(call.param("session"))?;
            let bad = |why: &str| {
                super::refuse(io::Error::new(io::ErrorKind::InvalidInput, why.to_owned()))
            };
            let text = call.body["question"]
                .as_str()
                .ok_or_else(|| bad("Say what you'd like to know."))?;
            let thread = match &call.body["thread"] {
                Value::Null => None,
                Value::String(thread) => Some(thread.as_str()),
                _ => {
                    return Err(super::refuse(io::Error::new(
                        io::ErrorKind::NotFound,
                        "There's no such side thread.",
                    )));
                }
            };
            let model = match &call.body["model"] {
                Value::Null => None,
                model => Some(
                    serde_json::from_value::<Model>(model.clone())
                        .map_err(|_| bad("That model isn't one this box knows."))?,
                ),
            };
            let files = match &call.body["files"] {
                Value::Null => vec![],
                Value::Array(files) => files.clone(),
                _ => return Err(bad("Those files couldn't be read.")),
            };
            let question = service
                .ask(&session, text, thread, model, files)
                .await
                .map_err(super::refuse)?;
            Ok(RouteReply::json::<200>(json!({"data":question})))
        }
    });
    let service = questions.clone();
    routes.register::<All, _, _>(Access::DesktopOrPaired, move |call| {
        let service = service.clone();
        async move {
            let session = super::turns::session_id(call.param("session"))?;
            service
                .remove(&session, None, None)
                .await
                .map_err(super::refuse)?;
            Ok(RouteReply::json::<200>(json!({})))
        }
    });
    let service = questions.clone();
    routes.register::<One, _, _>(Access::DesktopOrPaired, move |call| {
        let service = service.clone();
        async move {
            let session = super::turns::session_id(call.param("session"))?;
            service
                .remove(&session, call.param("id"), None)
                .await
                .map_err(super::refuse)?;
            Ok(RouteReply::json::<200>(json!({})))
        }
    });
    let service = questions.clone();
    routes.register::<Thread, _, _>(Access::DesktopOrPaired, move |call| {
        let service = service.clone();
        async move {
            let session = super::turns::session_id(call.param("session"))?;
            service
                .remove(&session, None, call.param("thread"))
                .await
                .map_err(super::refuse)?;
            Ok(RouteReply::json::<200>(json!({})))
        }
    });
    let service = questions.clone();
    routes.register::<Threads, _, _>(Access::DesktopOrPaired, move |call| {
        let service = service.clone();
        async move {
            let session = super::turns::session_id(call.param("session"))?;
            Ok(RouteReply::json::<200>(service.threads(&session).await.map_err(super::refuse)?))
        }
    });
    routes.register::<Events, _, _>(Access::DesktopOrPaired, move |call| {
        let service = questions.clone();
        async move {
            let session = super::turns::session_id(call.param("session"))?;
            let cancel = call.cancel.clone();
            let mut changes = service.changes();
            service.threads(&session).await.map_err(super::refuse)?;
            Ok(RouteReply::ndjson::<200>(async_stream::try_stream! {
                let mut last = Value::Null;
                loop {
                    let next = service.threads(&session).await?;
                    if next != last {
                        yield JsonLine::new(next.clone())?;
                        last = next;
                    }
                    tokio::select! {
                        changed = changes.changed() => if changed.is_err() { break; },
                        () = cancel.cancelled() => break,
                    }
                }
            }))
        }
    });
}
