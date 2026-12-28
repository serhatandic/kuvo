//! The placement routes (`kuvo/projects/place`, `kuvo/projects/placements…`).

use std::time::Duration;

use http::StatusCode;
use kuvo_protocol::routes::{
    get_kuvo_projects_placements as placements_get,
    get_kuvo_projects_placements_events as placements_events,
    post_kuvo_projects_place as place,
    post_kuvo_projects_placements_id_action as placement_action,
    post_kuvo_projects_placements_id_retry as placement_retry,
    get_kuvo_projects_startable as startable,
    post_kuvo_projects_bring_back as bring_back,
    get_kuvo_projects_bring_back_id as bring_back_get,
};
use kuvo_server::{Access, JsonLine, Refusal, Registry, RouteReply};
use serde_json::{Value, json};

use super::{Placements, Refused};

/// Changes told at most this often while a placement runs (its progress).
pub(super) const TOLD_EVERY: Duration = Duration::from_millis(500);

fn refusal(status: u16, message: impl Into<String>) -> Refusal {
    Refusal::new(StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_REQUEST), message.into())
}

fn id_of<T>(call: &kuvo_server::RouteCall<T>) -> String {
    percent_encoding::percent_decode_str(call.param("id").unwrap_or_default()).decode_utf8_lossy().into_owned()
}

fn local<T>(call: &kuvo_server::RouteCall<T>) -> bool {
    matches!(call.request.caller.transport(), kuvo_server::Transport::Http { .. })
}

pub fn register(placements: &Placements, routes: &mut Registry) {
    let changes=placements.clone();
    routes.register::<kuvo_protocol::routes::post_kuvo_landings_id_action::Spec,_,_>(Access::Any,move|call|{
        let places=changes.clone();
        async move{
            let id=call.param("id").unwrap_or_default();
            let body=serde_json::from_slice::<Value>(&call.request.body).unwrap_or_default();
            let how=body["action"].as_str().filter(|s|matches!(*s,"retry"|"undo"|"putBack"|"separateFolder"))
                .ok_or_else(||refusal(409,"Choose an action for these changes."))?;
            let landing=places.home_action(id,how).await.map_err(|e|refusal(409,e.to_string()))?;
            Ok(RouteReply::json_as_kept::<200>(json!({"landing":landing})))
        }
    });
    let here = placements.clone();
    routes.register::<place::Spec, _, _>(Access::Any, move |call| {
        let placements = here.clone();
        async move {
            let given = serde_json::from_slice::<Value>(&call.request.body).unwrap_or_default();
            let (Some(from), Some(source)) = (given["from"].as_str(), given["source"].as_str()) else {
                return Err(refusal(400, "Say which computer and which of its projects (from, source)."));
            };
            let remote = given["remote"].as_str().map(str::to_owned);
            let placement = placements.place(from, source, remote).map_err(|refused| match refused {
                Refused::Unknown(why) => refusal(404, why),
                Refused::Here => refusal(409, "That project is on this computer already."),
                Refused::Unreadable => refusal(503, "A newer version of Kuvo saved the projects on this computer."),
                Refused::NotYet => refusal(503, "This computer is still starting: try again in a moment."),
            })?;
            let told = placements.told_one(&placement.id, local(&call)).await.unwrap_or_default();
            Ok(RouteReply::json_as_kept::<202>(json!({"placement": told})))
        }
    });
    let here = placements.clone();
    routes.register::<startable::Spec, _, _>(Access::Any, move |call| {
        let placements = here.clone();
        async move {
            let query = call.request.path.split_once('?').map_or("", |(_, query)| query);
            let computer = url::form_urlencoded::parse(query.as_bytes()).find(|(name, _)| name == "computer").map(|(_, value)| value.into_owned())
                .ok_or_else(|| refusal(400, "Say which computer (computer)."))?;
            let projects = placements.startable(&computer).await.map_err(|(status, why)| refusal(status, why))?;
            Ok(RouteReply::json_as_kept::<200>(json!({"projects": projects})))
        }
    });
    let here = placements.clone();
    routes.register::<bring_back::Spec, _, _>(Access::Any, move |call| {
        let placements = here.clone();
        async move {
            let given = serde_json::from_slice::<Value>(&call.request.body).unwrap_or_default();
            let (Some(computer), Some(directory)) = (given["from"].as_str(), given["directory"].as_str()) else {
                return Err(refusal(400, "Say which computer and its folder there (from, directory)."));
            };
            let told = placements.bring_back_anywhere(computer, directory).await.map_err(|(status, why)| refusal(status, why))?;
            Ok(RouteReply::json_as_kept::<202>(json!({"bringBack": told})))
        }
    });
    let here = placements.clone();
    routes.register::<bring_back_get::Spec, _, _>(Access::Any, move |call| {
        let placements = here.clone();
        async move {
            let record = placements.bring_back_record(&id_of(&call)).ok_or_else(|| refusal(404, "There's no such bring-back here."))?;
            Ok(RouteReply::json_as_kept::<200>(json!({"bringBack": placements.bring_told(&record)})))
        }
    });
    let here = placements.clone();
    routes.register::<placements_get::Spec, _, _>(Access::Any, move |call| {
        let placements = here.clone();
        async move { Ok(RouteReply::json_as_kept::<200>(json!({"placements": placements.told(local(&call)).await}))) }
    });
    let here = placements.clone();
    routes.register::<placements_events::Spec, _, _>(Access::Any, move |call| {
        let placements = here.clone();
        async move {
            let mut changed = placements.changed();
            let cancel = call.cancel.clone();
            let on_destination = local(&call);
            Ok(RouteReply::ndjson::<200>(async_stream::try_stream! {
                let mut last: Option<Value> = None;
                loop {
                    let now = json!({"placements": placements.told(on_destination).await});
                    if last.as_ref() != Some(&now) {
                        yield JsonLine::new(serde_json::from_value(now.clone())?)?;
                        last = Some(now);
                    }
                    tokio::select! {
                        () = cancel.cancelled() => break,
                        () = tokio::time::sleep(TOLD_EVERY) => {}
                    }
                    tokio::select! {
                        () = cancel.cancelled() => break,
                        told = changed.changed() => if told.is_err() { break },
                    }
                }
            }))
        }
    });
    let here = placements.clone();
    routes.register::<placement_retry::Spec, _, _>(Access::Any, move |call| {
        let placements = here.clone();
        async move {
            let id = id_of(&call);
            placements.retry(&id).ok_or_else(|| refusal(404, "There's no such project here."))?;
            let told = placements.told_one(&id, local(&call)).await.unwrap_or_default();
            Ok(RouteReply::json_as_kept::<200>(json!({"placement": told})))
        }
    });
    let here = placements.clone();
    routes.register::<placement_action::Spec, _, _>(Access::Any, move |call| {
        let placements = here.clone();
        async move {
            let id = id_of(&call);
            let given = serde_json::from_slice::<Value>(&call.request.body).unwrap_or_default();
            let (Some(computer), Some(action)) = (given["computer"].as_str(), given["action"].as_str()) else {
                return Err(refusal(400, "Say which computer and what to do (computer, action)."));
            };
            let answer = placements.act(computer, &id, action, given["copy"].as_bool()).await
                .map_err(|(status, why)| refusal(status, why))?;
            let placement = answer.get("placement").cloned().unwrap_or(Value::Null);
            Ok(RouteReply::json_as_kept::<200>(json!({"placement": placement})))
        }
    });
}
