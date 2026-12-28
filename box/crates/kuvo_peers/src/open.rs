//! A conversation opened in one answer (`kuvo/sessions/:session/open`): where it is, whether it
//! runs, its newest page and the parts of your messages on it. Opened one by one, a conversation on
//! another computer took three trips there in a row (where it runs, its page, then its parts and
//! whether it runs again); here its page and where it runs are asked of it at once, and the parts
//! are read here, so it opens in one.

use bytes::Bytes;
use http::{HeaderMap, Method, StatusCode};
use http_body_util::BodyExt;
use kuvo_server::{Caller, DispatchRequest, Dispatcher, Reply};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::{
    session_follow::{Follows, Resource, local_caller, query_value, read_here},
    setup_lists::Reader,
};

/// What a box that answers it says (`kuvo/info`).
pub const FEATURE: &str = "sessions.open";
/// How many messages a page holds when the asker doesn't say.
const PAGE: u32 = 100;
/// The most a page holds.
const MOST: u32 = 500;
/// A page's answer read whole at most this big (a page of tool output carried from another
/// computer: as its messages route carries it).
const MOST_PAGE: usize = kuvo_wire::page::MOST;
/// What a running turn's row says, where nothing more particular is under way (a summary has
/// its own `workingTitle`, on its row).
pub const WORKING: &str = "Working…";
/// The refusals the route says (`kuvo_protocol`): any other is said as its computer not answering.
const SAID: [u16; 5] = [403, 404, 405, 409, 503];

pub(crate) async fn open(
    reader: &Reader,
    follows: &Follows,
    dispatcher: Dispatcher,
    caller: &Caller,
    session: &str,
    query: &str,
) -> Reply {
    let limit = query_value(query, "limit")
        .and_then(|limit| limit.parse::<u32>().ok())
        .filter(|limit| *limit > 0)
        .unwrap_or(PAGE)
        .min(MOST);
    let mut newest = format!("limit={limit}&order=desc");
    if query_value(query, "outputs").as_deref() == Some("folded") {
        newest.push_str("&outputs=folded");
    }
    let location = {
        let computer = query_value(query, "computer");
        match crate::routes::location(reader, session, false, computer.as_deref()).await {
            Ok(found) => serde_json::to_value(&found).unwrap_or_default(),
            Err(refusal) => return refusal.reply(),
        }
    };
    let mut answer = match location.get("on") {
        Some(on) => {
            let computer = on["id"].as_str().unwrap_or_default();
            // Where it runs and its page, asked of its computer at once.
            let runs = follows.read(
                dispatcher.clone(),
                caller,
                computer,
                session,
                Resource::Location,
                "",
            );
            let page = follows.read(
                dispatcher.clone(),
                caller,
                computer,
                session,
                Resource::Messages,
                &newest,
            );
            // (Where it runs is still heard while a long page comes: its relay listener isn't
            // left to fill up behind it.)
            let page = async move { whole_page(page.await).await };
            tokio::pin!(runs, page);
            let mut ran = None;
            let page = loop {
                tokio::select! {
                    page = &mut page => break page,
                    said = &mut runs, if ran.is_none() => ran = Some(said),
                }
            };
            let mut answer = match page {
                Ok(answer) => answer,
                Err(refused) => return refused,
            };
            answer["on"] = on.clone();
            // Away: its last copy, as its messages are read while it is (where it runs isn't
            // waited for: its computer isn't answering).
            if answer.get("away").is_none() {
                let ran = match ran {
                    Some(ran) => ran,
                    None => runs.await,
                };
                match whole(ran).await.and_then(|ran| {
                    ran.is_object()
                        .then_some(ran)
                        .ok_or_else(|| unreadable(UNREADABLE))
                }) {
                    Ok(ran) => {
                        let (Some(place @ ("engine" | "agents")), Some(running)) =
                            (ran["place"].as_str(), ran["running"].as_bool())
                        else {
                            return unreadable(
                                "The conversation’s computer said where it runs in a way this one can’t read.",
                            );
                        };
                        answer["place"] = place.into();
                        answer["running"] = running.into();
                        if let Some(turn) = ran["turn"].as_str() {
                            answer["turn"] = turn.into();
                        }
                        if ran["activity"].is_object() {
                            answer["activity"] = ran["activity"].clone();
                        }
                    }
                    Err(refused) => return refused,
                }
            }
            answer
        }
        None => {
            let place = location["place"].clone();
            let prefix = if place == "agents" {
                "kuvo/agents/"
            } else {
                ""
            };
            let cancel = CancellationToken::new();
            let (page, active) = tokio::join!(
                read_here(
                    &dispatcher,
                    format!("{prefix}api/session/{session}/message?{newest}"),
                    cancel.clone()
                ),
                read_here(&dispatcher, format!("{prefix}api/session/active"), cancel),
            );
            let mut answer = match whole_page(page).await {
                Ok(answer) => answer,
                Err(refused) => return refused,
            };
            // Whether it runs, as its engine (or bridge) says now (its ids, or a map by id); as
            // its list said, where it can't say.
            let active = whole(active).await.ok();
            let running = active.as_ref().and_then(|active| active_session(active, session));
            answer["place"] = place;
            answer["running"] = running.map_or_else(|| location["running"].clone(), Value::Bool);
            if let Some(turn) = active.as_ref().and_then(|active| active_turn(active, session)) {
                answer["turn"] = turn.into();
            }
            if let Some(activity) = active.as_ref().and_then(|active| active_line(active, session)) {
                answer["activity"] = activity.clone();
            }
            answer
        }
    };
    let takes=query_value(query,"takes").as_deref()==Some("1");
    if let Some(project)=answer.get_mut("project").and_then(Value::as_object_mut) {
        let landing=project.remove("landing");
        // COMPAT(2027-03-11): a page from beta 105 can still offer a branch.
        // Use the name in the local roster even if the other computer has gone away.
        let beta = project.remove("bringBack").is_some()
            || project.get("shown").is_some_and(|shown| shown["action"]["id"] == "bring_back");
        if beta && project.contains_key("placement")
            && project.get("state").is_some_and(|state| state == "ready") && !project.contains_key("home")
        {
            let view = reader.view();
            let name = project.get("computer").and_then(Value::as_str)
                .and_then(kuvo_wire::keys::decode_exact::<32>)
                .and_then(|key| view.roster.member(&key).map(|p| p.name.as_str()))
                .filter(|s| !s.is_empty()).unwrap_or("the other computer");
            project.insert("shown".into(), json!({
                "tone":"quiet", "short":"Older copy", "words":crate::project_link::older_copy(name), "card":false
            }));
        }
        if takes {
            if project.get("home").is_some(){
                project.retain(|k,_|matches!(k.as_str(),"home"|"computer"|"directory"));
            }
            if let Some(landing)=landing {answer["landing"]=landing;}
        }else if project.get("placement").is_some() {
            project.remove("home");
        }else if project.get("home").is_some() || landing.is_some(){
            answer.as_object_mut().unwrap().remove("project");
        }
    }
    if !answer["data"].is_array() {
        answer["data"] = json!([]);
    }
    // What its row says while a turn runs, in the box's words (#5615), where its computer doesn't
    // say what it's doing (`activity`: an older one).
    answer["workingTitle"] = WORKING.into();
    // Read again by someone who has its page: only what changed since.
    if let Some(since) = query_value(query, "since")
        && let Ok(mut given) = follows.given().lock()
    {
        given.answer(&mut answer, session, &since);
    }
    // (Of the messages it gives whole: whoever has the others was told theirs with them.)
    answer["parts"] = parts(&dispatcher, &answer["data"]).await;
    if let Some(heard) = query_value(query, "heard") {
        kuvo_wire::page::reuse_for_app(&mut answer, &heard);
    }
    Reply::json(StatusCode::OK, answer)
}

/// The runtime's active conversation set, not the asynchronously published
/// sidebar list. Absence is meaningful only in a known set.
pub(crate) fn active_session(active: &Value, session: &str) -> Option<bool> {
    match active.get("data")? {
        Value::Object(ids) => Some(ids.contains_key(session)),
        Value::Array(ids) => Some(ids.iter().any(|id| id == session)),
        _ => None,
    }
}

/// The turn it's in, where its runtime says which: what a Stop names.
pub(crate) fn active_turn<'a>(active: &'a Value, session: &str) -> Option<&'a str> {
    active["data"][session]["turn"].as_str()
}

/// What the turn it's in is doing, where its runtime says it (an older box doesn't).
pub(crate) fn active_line<'a>(active: &'a Value, session: &str) -> Option<&'a Value> {
    Some(&active["data"][session]["activity"]).filter(|line| line.is_object())
}

const UNREADABLE: &str = "The conversation’s page couldn’t be read.";

/// A reply's whole answer, where it's one; its refusal where it isn't (in its own words, as one
/// the route says).
pub(crate) async fn whole(reply: Reply) -> Result<Value, Reply> {
    let status = reply.status;
    let read = http_body_util::Limited::new(reply.body, MOST_PAGE)
        .collect()
        .await;
    let bytes = match read {
        Ok(bytes) => bytes,
        Err(error) => {
            // (Any other is one cut off on its way.)
            return Err(unreadable(if error.is::<http_body_util::LengthLimitError>() {
                "The conversation’s newest page is too long to open at once."
            } else {
                "The conversation’s computer isn’t answering."
            }));
        }
    };
    let said = serde_json::from_slice::<Value>(&bytes.to_bytes()).ok();
    if status == StatusCode::OK {
        return said.ok_or_else(|| unreadable(UNREADABLE));
    }
    let message = said
        .as_ref()
        .and_then(|said| said.get("message")?.as_str())
        .unwrap_or("The conversation’s computer isn’t answering.")
        .to_owned();
    let status = if SAID.contains(&status.as_u16()) {
        status
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    Err(kuvo_server::Refusal::new(status, message).reply())
}

/// A page's whole answer: `{data, cursor?}`, or, as an engine from before answers, its rows alone.
pub(crate) async fn whole_page(reply: Reply) -> Result<Value, Reply> {
    match whole(reply).await? {
        Value::Array(rows) => Ok(json!({ "data": rows })),
        page if page.is_object() => Ok(page),
        _ => Err(unreadable(UNREADABLE)),
    }
}

fn unreadable(message: &str) -> Reply {
    kuvo_server::Refusal::new(StatusCode::SERVICE_UNAVAILABLE, message).reply()
}

/// The parts of your messages on `page` that keep none with them (and aren't the box's own
/// notes), as this box reads them (`kuvo/messages/parts`): by message id and the text they're of.
async fn parts(dispatcher: &Dispatcher, page: &Value) -> Value {
    let unread: Vec<(&str, &str)> = page
        .as_array()
        .into_iter()
        .flatten()
        .filter(|row| row["type"] == "user")
        .filter(|row| {
            let kuvo = row.pointer("/metadata/kuvo");
            kuvo.and_then(|kuvo| kuvo.get("note")).is_none()
                && kuvo
                    .and_then(|kuvo| kuvo.pointer("/parts/words"))
                    .and_then(Value::as_str)
                    .is_none()
        })
        .filter_map(|row| {
            Some((
                row["id"].as_str()?,
                row["text"].as_str().unwrap_or_default(),
            ))
        })
        .collect();
    if unread.is_empty() {
        return json!([]);
    }
    let texts: Vec<&str> = unread.iter().map(|(_, text)| *text).collect();
    let mut headers = HeaderMap::new();
    headers.insert(
        http::header::CONTENT_TYPE,
        http::HeaderValue::from_static("application/json"),
    );
    let read = dispatcher
        .dispatch(
            DispatchRequest {
                method: Method::POST,
                path: "kuvo/messages/parts".into(),
                headers,
                body: Bytes::from(json!({ "texts": texts }).to_string()),
                caller: local_caller(),
            },
            CancellationToken::new(),
        )
        .await;
    // (None read: they're asked again as they're shown.)
    let Some(read) = whole(read)
        .await
        .ok()
        .and_then(|read| read.get("parts")?.as_array().cloned())
        .filter(|read| read.len() == unread.len())
    else {
        return json!([]);
    };
    unread
        .into_iter()
        .zip(read)
        .map(|((id, text), parts)| json!({ "id": id, "text": text, "parts": parts }))
        .collect()
}
