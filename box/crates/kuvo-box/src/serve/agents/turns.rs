//! Resident entry points for adapter turns.

use http::StatusCode;
use kuvo_agents::{
    feed::Feed,
    inbox::{Delivery, Input},
    session_runs::SessionRuns,
    session_store::{BY_PERSON, SessionStore},
};
use kuvo_protocol::routes::{
    post_kuvo_agents_api_session_id_agent as select_agent,
    post_kuvo_agents_api_session_id_compact as compact,
    post_kuvo_agents_api_session_id_edit_resend as edit_resend,
    post_kuvo_agents_api_session_id_interrupt as interrupt,
    post_kuvo_agents_api_session_id_prompt as prompt,
};
use kuvo_protocol::{
    JsonStatus, Route, RouteSpec,
    shape::{Primitive, Shape},
};
use kuvo_server::{Access, Refusal, Registry, RouteReply};
use kuvo_store::message_origin;
use serde_json::Value;
use std::{io, sync::Arc};

struct Inbox;
impl RouteSpec for Inbox {
    type Body = ();
    const ROUTE: &'static Route = &Route {
        relay: kuvo_protocol::RelaySize::Bytes(32 * 1024),
        paths: &[],
        method: "GET",
        path: "kuvo/agents/api/session/:id/inbox",
        feature: "",
        answers: &[(200, &Shape::Primitive(Primitive::Any))],
        body: None,
    };
}
impl JsonStatus<200> for Inbox {
    type Body = Value;
}

struct SyntheticNote;
impl RouteSpec for SyntheticNote {
    type Body = Value;
    const ROUTE: &'static Route = &Route {
        relay: kuvo_protocol::RelaySize::Bytes(32 * 1024),
        paths: &[],
        method: "POST",
        path: "kuvo/agents/api/session/:id/synthetic",
        feature: "",
        answers: &[(200, &Shape::Primitive(Primitive::Any))],
        body: Some(&Shape::Primitive(Primitive::Any)),
    };
}
impl JsonStatus<200> for SyntheticNote {
    type Body = Value;
}

struct RevertStatus;
impl RouteSpec for RevertStatus {
    type Body = ();
    const ROUTE: &'static Route = &Route {
        relay: kuvo_protocol::RelaySize::Bytes(32 * 1024),
        paths: &[],
        method: "GET",
        path: "kuvo/agents/api/session/:id/revert/status/:message",
        feature: "agents.undo.status",
        answers: &[(200, &Shape::Primitive(Primitive::Any))],
        body: None,
    };
}
impl JsonStatus<200> for RevertStatus {
    type Body = Value;
}

struct EditResend;
impl RouteSpec for EditResend {
    type Body = Value;
    // Continue accepting older raw prompt bodies while documenting the
    // current client's shape in the Rust route table.
    const ROUTE: &'static Route = edit_resend::Spec::ROUTE;
}
impl JsonStatus<200> for EditResend {
    type Body = Value;
}

struct StageRevert;
impl RouteSpec for StageRevert {
    type Body = Value;
    const ROUTE: &'static Route = &Route {
        relay: kuvo_protocol::RelaySize::Bytes(32 * 1024),
        paths: &[],
        method: "POST",
        path: "kuvo/agents/api/session/:id/revert/stage",
        feature: "",
        answers: &[(200, &Shape::Primitive(Primitive::Any))],
        body: Some(&Shape::Primitive(Primitive::Any)),
    };
}
impl JsonStatus<200> for StageRevert {
    type Body = Value;
}
struct ClearRevert;
impl RouteSpec for ClearRevert {
    type Body = ();
    const ROUTE: &'static Route = &Route {
        relay: kuvo_protocol::RelaySize::Bytes(32 * 1024),
        paths: &[],
        method: "DELETE",
        path: "kuvo/agents/api/session/:id/revert",
        feature: "",
        answers: &[(200, &Shape::Primitive(Primitive::Any))],
        body: None,
    };
}
impl JsonStatus<200> for ClearRevert {
    type Body = Value;
}

struct Branch;
impl RouteSpec for Branch {
    type Body = Value;
    const ROUTE: &'static Route = &Route {
        relay: kuvo_protocol::RelaySize::Bytes(32 * 1024),
        paths: &[],
        method: "POST",
        path: "kuvo/agents/api/kuvo/branch/:id",
        feature: "",
        answers: &[(200, &Shape::Primitive(Primitive::Any))],
        body: Some(&Shape::Primitive(Primitive::Any)),
    };
}
impl JsonStatus<200> for Branch {
    type Body = Value;
}
pub(crate) fn register(
    runs: SessionRuns,
    feed: Feed,
    engine: kuvo_engine::Engine,
    list: kuvo_engine::LocalSessions,
    routes: &mut Registry,
) {
    let inbox = runs.clone();
    routes.register::<Inbox, _, _>(Access::Any, move |call| {
        let runs = inbox.clone();
        async move {
            let id = session_id(call.param("id"))?;
            let data = runs
                .listed(&id)
                .await
                .map_err(super::refuse)?
                .ok_or_else(|| {
                    Refusal::new(StatusCode::NOT_FOUND, "There's no such conversation here.")
                })?;
            Ok(RouteReply::json::<200>(serde_json::json!({"data":data})))
        }
    });
    let (branch_runs, branch_feed, branch_engine) = (runs.clone(), feed.clone(), engine.clone());
    routes.register::<Branch, _, _>(Access::DesktopOrPaired, move |call| {
        let (runs, feed, engine) = (
            branch_runs.clone(),
            branch_feed.clone(),
            branch_engine.clone(),
        );
        async move {
            let session = session_id(call.param("id"))?;
            let before = call.body["before"]
                .as_str()
                .filter(|before| !before.is_empty())
                .ok_or_else(|| {
                    Refusal::new(
                        StatusCode::BAD_REQUEST,
                        "Say which message to branch before.",
                    )
                })?;
            let _admitted = engine.admit_agent_prompt(&session).await?;
            let copy = runs.branch(&session, before).await.map_err(|error| {
                if error.kind() == io::ErrorKind::PermissionDenied {
                    Refusal::new(StatusCode::CONFLICT, error.to_string())
                } else {
                    super::refuse(error)
                }
            })?;
            let directory = copy["location"]["directory"].as_str().map(str::to_owned);
            feed.emit_from(
                "session.created",
                serde_json::json!({"sessionID":copy["id"],"session":copy}),
                directory,
            );
            Ok(RouteReply::json::<200>(serde_json::json!({"data":copy})))
        }
    });
    let status = runs.clone();
    routes.register::<RevertStatus, _, _>(Access::DesktopOrPaired, move |call| {
        let runs = status.clone();
        async move {
            let session = session_id(call.param("id"))?;
            let message = session_id(call.param("message"))?;
            let answer = runs
                .revert_status(&session, &message)
                .await
                .map_err(super::refuse)?;
            Ok(RouteReply::json::<200>(serde_json::json!({"data":answer})))
        }
    });
    let edit_runs = runs.clone();
    let edit_engine = engine.clone();
    routes.register::<EditResend, _, _>(Access::DesktopOrPaired, move |call| {
        let runs = edit_runs.clone();
        let engine = edit_engine.clone();
        let list = list.clone();
        async move {
            let session = session_id(call.param("id"))?;
            let message = call.body["messageID"]
                .as_str()
                .filter(|id| !id.is_empty())
                .ok_or_else(|| Refusal::new(StatusCode::BAD_REQUEST, "Say which message to edit."))?
                .to_owned();
            let mut input = read_input(&call.body)?;
            if let Some(pasted) = call.body.get("pasted") {
                input.other.insert("pasted".into(), pasted.clone());
            }
            let person = kuvo_engine::from_persons_app(&call.request.caller);
            input.other.insert(BY_PERSON.into(), person.into());
            let admitted = engine.admit_agent_prompt(&session).await?;
            let names = engine.edit_name_lookup(&list, &session, &input.text).await;
            let answer = runs
                .edit_resend(session.clone(), message, input, Arc::new(names))
                .await
                .map_err(turn_error)?;
            drop(admitted);
            // (Written in, as a new message is: an archived conversation is back in the lists.)
            if person {
                engine.bring_back(&session).await;
            }
            Ok(RouteReply::json::<200>(serde_json::json!({"data":answer})))
        }
    });
    let undo = runs.clone();
    routes.register::<StageRevert, _, _>(Access::DesktopOrPaired, move |call| {
        let runs = undo.clone();
        async move {
            let session = session_id(call.param("id"))?;
            let message = call.body["messageID"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            let revert = runs
                .stage_revert(session, message)
                .await
                .map_err(super::refuse)?;
            Ok(RouteReply::json::<200>(serde_json::json!({"data":revert})))
        }
    });
    let redo = runs.clone();
    routes.register::<ClearRevert, _, _>(Access::DesktopOrPaired, move |call| {
        let runs = redo.clone();
        async move {
            let session = session_id(call.param("id"))?;
            let answer = runs.clear_revert(session).await.map_err(super::refuse)?;
            Ok(RouteReply::json::<200>(serde_json::json!({"data":answer})))
        }
    });
    let notes = runs.clone();
    let note_engine = engine.clone();
    routes.register::<SyntheticNote, _, _>(Access::DesktopOrPaired, move |call| {
        let runs = notes.clone();
        let engine = note_engine.clone();
        async move {
            let id = session_id(call.param("id"))?;
            let _admitted = engine.admit_agent_prompt(&id).await?;
            let text = match &call.body["text"] {
                Value::String(text) => text.clone(),
                Value::Null => String::new(),
                other => other.to_string(),
            };
            let description = call.body["description"].as_str().map(str::to_owned);
            runs.synthetic(id, text, description)
                .await
                .map_err(super::refuse)?;
            Ok(RouteReply::json::<200>(serde_json::json!({})))
        }
    });
    let as_turns = runs.clone();
    routes.register::<prompt::Spec, _, _>(Access::DesktopOrPaired, move |call| {
        let runs = as_turns.clone();
        let engine = engine.clone();
        async move {
            let id = session_id(call.param("id"))?;
            let mut input = read_input(&call.body)?;
            let given = input.metadata.clone().map(serde_json::Value::Object);
            let person = kuvo_engine::from_persons_app(&call.request.caller)
                && message_origin::from_person(&input.text, given.as_ref());
            message_origin::mark_person(&mut input.metadata, person);
            let handoff = call.body["handoffToken"].as_str().map(str::to_owned);
            if handoff.is_none() && engine.keep_agent_prompt_at_cap(&id, kuvo_engine::AgentLinePrompt {
                id: input.id.clone(), text: input.text.clone(), files: input.files.clone(),
                queue: input.delivery == Delivery::Queue, send_now: false, metadata: input.metadata.clone(),
            }).await? {
                return Ok(RouteReply::json::<200>(prompt::Status200 {}));
            }
            let _admitted = engine.admit_agent_prompt(&id).await?;
            runs.prompt(id, input, handoff)
                .await
                .map_err(super::refuse)?;
            Ok(RouteReply::json::<200>(prompt::Status200 {}))
        }
    });
    let (modes, feed) = (runs.clone(), feed.clone());
    routes.register::<select_agent::Spec, _, _>(Access::DesktopOrPaired, move |call| {
        let (runs, feed) = (modes.clone(), feed.clone());
        async move {
            let id = session_id(call.param("id"))?;
            let agent = call.body["agent"].as_str().unwrap_or_default();
            let Some(changed) = runs.select_agent(&id, agent).await.map_err(super::refuse)? else {
                return Err(super::refuse(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("No session {id}."),
                )));
            };
            if let Some(previous) = changed {
                let mode = if agent.is_empty() || agent == "plan" { "build" } else { agent };
                let mut data = serde_json::json!({ "sessionID": id, "agent": mode });
                if !previous.is_null() {
                    data["previous"] = previous;
                }
                let directory = runs.directory(&id).await;
                feed.emit_from("session.agent.selected", data, directory);
            }
            Ok(RouteReply::json::<200>(select_agent::Status200 {}))
        }
    });
    let summaries = runs.clone();
    routes.register::<compact::Spec, _, _>(Access::DesktopOrPaired, move |call| {
        let runs = summaries.clone();
        async move {
            let id = session_id(call.param("id"))?;
            let state = runs.compact(id).await.map_err(super::refuse)?;
            Ok(RouteReply::json::<200>(compact::Status200 {
                data: kuvo_protocol::routes::types::GetKuvoMarketplaceAppsIdStatusStatus200 {
                    state: state.as_str().into(),
                },
            }))
        }
    });
    routes.register::<interrupt::Spec, _, _>(Access::DesktopOrPaired, move |call| {
        let runs = runs.clone();
        async move {
            let id = session_id(call.param("id"))?;
            let resume = call
                .request
                .path
                .split_once('?')
                .is_some_and(|(_, query)| query.split('&').any(|pair| pair == "resume=true"));
            let interrupted = runs.interrupt_and(id, resume).await.map_err(turn_error)?;
            Ok(RouteReply::json::<200>(interrupt::Status200 {
                interrupted,
            }))
        }
    });
}

/// A message for the conversation's line, as the box hands it over.
pub(super) fn read_input(body: &Value) -> Result<Input, Refusal> {
    let id = match body["id"].as_str() {
        Some(id)
            if !id.is_empty()
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')) =>
        {
            id.to_owned()
        }
        Some(_) => {
            return Err(Refusal::new(
                StatusCode::BAD_REQUEST,
                "Give the message’s ID.",
            ));
        }
        None => SessionStore::make_id("msg").map_err(super::refuse)?,
    };
    let text = match &body["text"] {
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    };
    let files = body["files"].as_array().cloned().unwrap_or_default();
    let delivery = match body["delivery"].as_str() {
        Some("queue") => Delivery::Queue,
        _ => Delivery::Steer,
    };
    let mut input = Input::new(id, text, files, delivery);
    input.metadata = body["metadata"].as_object().cloned();
    Ok(input)
}

pub(super) fn session_id(raw: Option<&str>) -> Result<String, Refusal> {
    let raw = raw.unwrap_or_default();
    percent_encoding::percent_decode_str(raw)
        .decode_utf8()
        .map(|decoded| decoded.into_owned())
        .map_err(|_| super::sessions::missing(raw))
}

fn turn_error(error: io::Error) -> Refusal {
    if error.kind() == io::ErrorKind::AlreadyExists {
        Refusal::new(StatusCode::CONFLICT, error.to_string())
    } else {
        super::refuse(error)
    }
}
