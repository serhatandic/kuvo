//! COMPAT(0.7 engine-passthrough): [review 2027-03-11] a released 0.7 Mac reads and writes its engine conversations
//! through `api/…`, passed through as it sent them to OpenCode's one server, where they are now.
//! Goes on the user's word, once no Mac from before 1.0 connects.

use std::{io, time::Duration};

use futures_util::StreamExt;
use http::{HeaderMap, Method, StatusCode, header};
use http_body_util::BodyExt;
use kuvo_server::{DispatchRequest, Refusal, Reply};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::lifetime::{Demand, Engine, Lease};

pub(crate) const DIRECTORY: &str = "x-opencode-directory";
const REQUEST_HEADERS: &[&str] = &["content-type", "accept", DIRECTORY, "last-event-id"];
const RESPONSE_HEADERS: &[&str] = &["content-type", "cache-control"];
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);
const SESSION_WRITE_TURN: Duration = Duration::from_secs(30);

/// Whether anything in `directory` waits on you or runs (a question, a permission, a command).
pub(crate) async fn folder_busy(lease: &Lease, directory: &str) -> bool {
    let get = |path| async move {
        lease
            .request(Method::GET, path)
            .header(DIRECTORY, utf8_percent_encode(directory, NON_ALPHANUMERIC).to_string())
            .timeout(PROBE_TIMEOUT)
            .send()
            .await?
            .error_for_status()?
            .json::<Value>()
            .await
    };
    let Ok((forms, permissions, commands)) = tokio::try_join!(
        get("api/form"),
        get("api/permission/request"),
        get("api/shell"),
    ) else {
        return true;
    };
    let running = |jobs: &Value| {
        list(jobs).is_none_or(|jobs| {
            jobs.iter()
                .any(|job| !job.is_object() || job["status"] == "running")
        })
    };
    list(&forms).is_none_or(|forms| !forms.is_empty())
        || list(&permissions).is_none_or(|permissions| !permissions.is_empty())
        || running(&commands)
}

fn list(answer: &Value) -> Option<&Vec<Value>> {
    answer.as_array().or_else(|| answer.get("data")?.as_array())
}

pub(crate) async fn http(
    engine: Engine,
    request: DispatchRequest,
    cancel: CancellationToken,
) -> Reply {
    if let Some(key) = crate::raw_prompts::prompt(&request) {
        let here = engine.clone();
        let send = tokio::spawn(async move {
            let turn_key = crate::disk::key(&key.0, &key.1);
            let _turn = here.draft_turns.acquire(&turn_key).await;
            if let Some(answer) = here.raw_prompts.read(&key).await {
                return Some(answer);
            }
            let answer = tokio::time::timeout(Duration::from_secs(120), async {
                let reply = forward(here.clone(), request, CancellationToken::new()).await;
                let body = reply.body.collect().await.ok()?.to_bytes().to_vec();
                Some(crate::raw_prompts::Answer {
                    status: reply.status,
                    headers: reply.headers,
                    body,
                })
            })
            .await
            .ok()
            .flatten()?;
            if answer.status.is_success() {
                here.raw_prompts.keep(key, answer.clone()).await;
            }
            Some(answer)
        });
        return match send.await.ok().flatten() {
            Some(answer) => answer.reply(),
            None => down(&engine).await.reply(),
        };
    }
    if let Some(key) = crate::raw_prompts::removed(&request) {
        engine.raw_prompts.forget(key).await;
    }
    forward(engine, request, cancel).await
}

async fn forward(engine: Engine, request: DispatchRequest, cancel: CancellationToken) -> Reply {
    let path = request.path.split('?').next().unwrap_or_default();
    let _admitted = if let Some(id) = crate::session_move::prompt_target(&request.method, path) {
        match crate::session_move::admit(&engine, &id, None).await {
            Ok(write) => Some(write),
            Err(error) => return error.reply(),
        }
    } else {
        None
    };
    // (Listing OpenCode's accounts never starts it: its kept list answers while it isn't running.)
    let listing = request.method == Method::GET && path == "api/integration";
    let demand = match path {
        "api/event" | "api/session/active" => Demand::Passive,
        _ if listing => Demand::Passive,
        _ => Demand::Start,
    };
    let lease = tokio::select! {
        lease = engine.acquire(demand) => lease,
        () = cancel.cancelled() => None,
    };
    let Some(lease) = lease else {
        if path == "api/session/active" {
            return Reply::json(StatusCode::OK, json!({"data": []}));
        }
        if listing {
            if let Some(raw) = engine.catalogs.kept(&engine).await {
                return Reply::json(StatusCode::OK, json!({"data": raw.accounts}));
            }
        }
        return down(&engine).await.reply();
    };
    // Acquiring the lease may itself complete migration. Check after that
    // boundary, before forwarding anything to the shared native store.
    let mut native = match kuvo_store::home::read_native_opencode(&engine.home) {
        Ok(native) => native,
        Err(_) => return Refusal::new(StatusCode::SERVICE_UNAVAILABLE, "OpenCode migration could not be read.").reply(),
    };
    if let Some(native) = &mut native {
        if path.starts_with("api/session") || path == "api/event" {
            if let Some(source) = engine.agent_source() {
                let owned = native_owned(&*source, &request, native).await;
                match owned {
                    Ok(ids) => native.sessions.extend(ids),
                    Err(_) => return Refusal::new(StatusCode::SERVICE_UNAVAILABLE, "OpenCode ownership could not be read.").reply(),
                }
            }
        }
        native.sessions.retain(|id| !native.removed.contains(id));
        if !native_route_allowed(&request, &native.sessions) {
            return Reply::json(StatusCode::NOT_FOUND, json!({}));
        }
        if request.method == Method::DELETE
            && path.strip_prefix("api/session/").is_some_and(|tail| !tail.contains('/'))
        {
            // COMPAT(2027-03-11): Legacy raw deletes have no agent-store ownership transaction.
            // A native recursive delete cannot atomically exclude a terminal
            // child. Keep the native row; use Kuvo's own conversation removal.
            // Goes when supported upgrades, restores and rollbacks no longer need the old records.
            return Refusal::new(StatusCode::CONFLICT, "Remove the conversation from Kuvo's conversation list.").reply();
        }
    }
    if let Err(refused) = crate::consent::raw(&engine, &lease, &request, &cancel).await {
        return refused.reply();
    }
    let changing = (request.method == Method::PATCH)
        .then(|| path.strip_prefix("api/session/"))
        .flatten()
        .and_then(|id| percent_encoding::percent_decode_str(id).decode_utf8().ok())
        .filter(|id| crate::sessions::valid_id(id));
    let mut session_turn = None;
    if let Some(id) = &changing {
        session_turn = cancel.run_until_cancelled(engine.note_turn(id)).await;
        if session_turn.is_none() {
            return down(&engine).await.reply();
        }
    }
    let body = serde_json::from_slice::<Value>(&request.body).ok();
    // The subscription belongs to Kuvo. The engine still supplies its ordinary feed.
    let scope = (path == "api/event").then(|| kuvo_protocol::events::Scope::requested(&request.path))
        .filter(|scope| !matches!(scope, kuvo_protocol::events::Scope::All));
    let upstream = if scope.is_some() { path } else { &request.path };
    let Some(way) = lease.way(&request.method, upstream, &request.headers, body.as_ref()).await else {
        return Refusal::new(StatusCode::CONFLICT, crate::opening::REFUSED).reply();
    };
    let mut outgoing = lease.request(request.method.clone(), &way.path);
    for &name in REQUEST_HEADERS {
        if let Some(value) = way.headers.get(name).filter(|value| !value.is_empty()) {
            outgoing = outgoing.header(name, value);
        }
    }
    if !matches!(request.method, Method::GET | Method::HEAD) && !request.body.is_empty() {
        let body = crate::attachments::raw(&engine, &request).await;
        outgoing = outgoing.body(body.map_or(request.body, Into::into));
    }
    let send = async {
        let request = outgoing.send();
        tokio::pin!(request);
        tokio::select! {
            answer = &mut request => answer.ok(),
            _ = tokio::time::sleep(SESSION_WRITE_TURN), if session_turn.is_some() => {
                drop(session_turn.take());
                request.await.ok()
            }
        }
    };
    let response = tokio::select! {
        result = send => result,
        () = cancel.cancelled() => None,
    };
    let Some(response) = response else {
        return down(&engine).await.reply();
    };
    let status = response.status();
    drop(session_turn);
    let headers: HeaderMap = RESPONSE_HEADERS
        .iter()
        .filter_map(|&name| {
            response
                .headers()
                .get(name)
                .cloned()
                .map(|value| (header::HeaderName::from_static(name), value))
        })
        .collect();
    if native.is_some() && status.is_success() && matches!(path, "api/session" | "api/session/active") {
        let Ok(mut value) = response.json::<Value>().await else {
            return Refusal::new(StatusCode::BAD_GATEWAY, "OpenCode’s conversations couldn’t be read.").reply();
        };
        if request.method == Method::POST && path == "api/session" {
            let id = value.get("data").unwrap_or(&value)["id"].as_str();
            if id.is_none_or(|id| kuvo_store::home::remember_raw_opencode_session(&engine.home, id).is_err()) {
                return Refusal::new(StatusCode::SERVICE_UNAVAILABLE, "OpenCode’s conversation could not be recorded.").reply();
            }
        } else {
            let state = native.as_ref().expect("native scope was checked");
            let data = if value.get("data").is_some() { &mut value["data"] } else { &mut value };
            match data {
                Value::Array(rows) => rows.retain(|row| row.as_str().or_else(|| row["id"].as_str()).is_some_and(|id| state.sessions.contains(id))),
                Value::Object(rows) => rows.retain(|id, _| state.sessions.contains(id)),
                _ => return Refusal::new(StatusCode::BAD_GATEWAY, "OpenCode’s conversations couldn’t be read.").reply(),
            }
        }
        let mut reply = Reply::json(status, value);
        reply.headers = headers;
        return reply;
    }
    let session_tail = path.strip_prefix("api/session/").and_then(|path| {
        let mut parts = path.split('/');
        let id = parts.next()?;
        (!id.is_empty()).then_some((id, parts.next(), parts.next(), parts.next()))
    });
    let session_read = matches!(session_tail, Some((id, None, None, None)) if id != "active");
    let message_read = matches!(session_tail, Some((_, Some("message"), _, None)));
    if status.is_success() && request.method == Method::GET && (session_read || message_read) {
        return tokio::select! {
            () = cancel.cancelled() => down(&engine).await.reply(),
            result = async {
                let mut page = response.json::<Value>().await.map_err(|_| {
                    Refusal::new(StatusCode::BAD_GATEWAY, "The engine's conversation could not be read.")
                })?;
                if session_read {
                    if let Some(session) = page.get_mut("data").and_then(Value::as_object_mut) {
                        crate::context::enrich(&engine, &lease, path, &request.headers, session).await;
                    }
                } else {
                    crate::conversation::compaction_page(&mut page);
                    // (Each of yours says the files it carries, as a read of the box's own does.)
                    match page.get_mut("data") {
                        Some(Value::Array(rows)) => {
                            for row in rows {
                                crate::parts::mark_files(&engine.home, row).await;
                            }
                        }
                        Some(row) => crate::parts::mark_files(&engine.home, row).await,
                        None => {}
                    }
                    if let (Some((session, _, _, _)), Some(Value::Array(rows))) = (session_tail, page.get_mut("data")) {
                        engine.read_notes(session, rows).await;
                    }
                    engine.tool_words.fill_page(&engine, session_tail.map(|(session, _, _, _)| session), &mut page).await;
                    crate::conversation::turn_words::fill(&mut page);
                    if let Some((session, _, _, _)) = session_tail {
                        engine.limit_words(session, &mut page).await;
                        let rows = |page: &Value| page["data"].as_array().map_or(0, Vec::len);
                        let read = rows(&page);
                        engine.bot_turns(session, &mut page, "data").await;
                        // (OpenCode gives a way back on every page. A client goes by a full one, and
                        // this one no longer says that it was.)
                        let limit = crate::query(&request.path, "limit").and_then(|limit| limit.parse::<usize>().ok());
                        if rows(&page) < read && limit.is_some_and(|limit| read >= limit) && page["cursor"].is_object() {
                            page["cursor"]["more"] = Value::Bool(true);
                        }
                    }
                }
                let mut reply = Reply::json(status, page);
                reply.headers = headers;
                Ok::<_, Refusal>(reply)
            } => result.unwrap_or_else(Refusal::reply),
        };
    }
    let events = status.is_success() && request.method == Method::GET && path == "api/event";
    let stream = async_stream::try_stream! {
        let _lease = lease;
        let mut stream = response.bytes_stream();
        let mut pending = Vec::new();
        loop {
            let next = tokio::select! {
                part = stream.next() => part,
                () = cancel.cancelled() => break,
            };
            let Some(piece) = next else {
                if !pending.is_empty() && !(events && native.is_some()) { yield pending.into(); }
                break;
            };
            let piece = piece.map_err(io::Error::other)?;
            if !events {
                yield piece;
                continue;
            }
            pending.extend_from_slice(&piece);
            let end = pending.iter().rposition(|byte| *byte == b'\n').map_or(0, |index| index + 1);
            if end > 0 {
                let rest = pending.split_off(end);
                let complete = std::mem::replace(&mut pending, rest);
                let mut output = Vec::with_capacity(complete.len());
                for line in complete.split_inclusive(|byte| *byte == b'\n') {
                    if native.is_some() && !native_event_allowed(&engine.home, native.as_ref().map(|state| &state.sessions), line) {
                        continue;
                    }
                    if let Some(scope) = &scope && let Some(data) = line.strip_prefix(b"data:") {
                        let Ok(event) = serde_json::from_slice::<Value>(data) else { continue };
                        let event = event.get("payload").unwrap_or(&event);
                        let body = event.get("data").or_else(|| event.get("properties")).unwrap_or(&Value::Null);
                        if !scope.wants(event["type"].as_str().unwrap_or_default(), body) {
                            continue;
                        }
                    }
                    if let Some(event) = crate::conversation::compaction_event(line) {
                        output.extend_from_slice(&event);
                    } else {
                        output.extend_from_slice(line);
                    }
                }
                yield output.into();
            }
            if pending.len() > 4 * 1024 * 1024 {
                Err(io::Error::other("The engine event is too large."))?;
            }
        }
    };
    let mut reply = Reply::stream(status, "application/octet-stream", stream);
    reply.headers = headers;
    reply
}

/// What the request needs to know of the conversations we own beyond the journal's: every one for
/// a list or the events, else only those it names (reading every conversation's slot for each
/// request took seconds on a computer with thousands).
async fn native_owned(
    source: &dyn crate::agent_sessions::AgentSessionSource,
    request: &DispatchRequest,
    native: &kuvo_store::home::NativeOpenCode,
) -> io::Result<std::collections::BTreeSet<String>> {
    let Some(named) = native_named(request) else {
        return source.native_opencode_ids().await;
    };
    let mut owned = std::collections::BTreeSet::new();
    for id in named {
        if !native.sessions.contains(&id) && !native.removed.contains(&id) && source.owns_native_opencode(&id).await? {
            owned.insert(id);
        }
    }
    Ok(owned)
}

/// The conversations `native_route_allowed` asks about for this request; none where what it
/// answers is filtered by every one of ours.
fn native_named(request: &DispatchRequest) -> Option<std::collections::BTreeSet<String>> {
    let path = request.path.split('?').next().unwrap_or_default();
    if matches!(path, "api/session/active" | "api/event") || (path == "api/session" && request.method != Method::POST) {
        return None;
    }
    let parent = matches!(request.method, Method::POST | Method::PATCH)
        .then(|| serde_json::from_slice::<Value>(&request.body).ok()?["parentID"].as_str().map(str::to_owned))
        .flatten();
    let session = path.starts_with("api/session/")
        .then(|| path.trim_start_matches("api/session/").split('/').next()).flatten().map(str::to_owned);
    Some(session.into_iter().chain(parent)
        .filter_map(|id| percent_encoding::percent_decode_str(&id).decode_utf8().ok().map(|id| id.into_owned()))
        .collect())
}

/// Keep the released raw routes working for their own sessions, never as a
/// general-purpose proxy into the terminal's conversation database.
fn native_route_allowed(request: &DispatchRequest, ids: &std::collections::BTreeSet<String>) -> bool {
    let path = request.path.split('?').next().unwrap_or_default();
    let own = |id: &str| percent_encoding::percent_decode_str(id).decode_utf8().ok()
        .is_some_and(|id| ids.contains(id.as_ref()));
    match path {
        "api/session" if request.method == Method::POST => {
            if request.body.is_empty() { return true; }
            let Ok(body) = serde_json::from_slice::<Value>(&request.body) else { return false; };
            body.is_object() && body["id"].is_null()
                && body["parentID"].as_str().is_none_or(own)
        }
        "api/session" | "api/session/active" | "api/event" => request.method == Method::GET,
        _ if path.starts_with("api/session/") => {
            let mut parts = path.trim_start_matches("api/session/").split('/');
            let Some(id) = parts.next() else { return false; };
            if !own(id) { return false; }
            // Don't forward ambiguous paths or operations which create/return
            // other session identities without an ownership receipt.
            let tail: Vec<_> = parts.collect();
            let clean = |part: &&str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
            if !tail.iter().all(clean) { return false; }
            match tail.as_slice() {
                [] => match request.method {
                    Method::GET | Method::DELETE => true,
                    Method::PATCH => serde_json::from_slice::<Value>(&request.body).is_ok_and(|body|
                        body["parentID"].as_str().is_none_or(own)),
                    _ => false,
                },
                ["message", ..] | ["prompt"] | ["model"] | ["compact"] | ["abort"] |
                ["permission", ..] | ["form", ..] | ["revert", ..] | ["shell", ..] |
                ["title"] | ["status"] | ["command"] => true,
                _ => false,
            }
        }
        "api/integration" | "api/provider" | "api/model" | "api/model/default"
        | "api/form" | "api/permission/request" | "api/shell"
        | "api/mcp" | "api/agent" | "api/skill" | "api/command" => request.method == Method::GET,
        _ if path.starts_with("api/shell/") => request.method == Method::GET
            && path.trim_start_matches("api/shell/").split('/').all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')),
        _ => false,
    }
}

fn native_event_allowed(home: &std::path::Path, initial: Option<&std::collections::BTreeSet<String>>, line: &[u8]) -> bool {
    let Ok(line) = std::str::from_utf8(line) else { return false; };
    let Some(data) = line.trim_end().strip_prefix("data:") else {
        return line.trim().is_empty() || line.starts_with(':');
    };
    let Ok(event) = serde_json::from_str::<Value>(data.trim()) else { return false; };
    let event = event.get("payload").unwrap_or(&event);
    let body = event.get("data").or_else(|| event.get("properties")).unwrap_or(&Value::Null);
    let id = body["sessionID"].as_str().or_else(|| body["info"]["sessionID"].as_str())
        .or_else(|| body["info"]["id"].as_str());
    if let Some(id) = id {
        return initial.is_some_and(|ids| ids.contains(id)) || kuvo_store::home::native_opencode(home).is_some_and(|state| state.sessions.contains(id));
    }
    matches!(event["type"].as_str(), Some("server.connected" | "server.heartbeat"))
}

async fn down(engine: &Engine) -> Refusal {
    if engine.stopped_intentionally().await {
        return Refusal::new(StatusCode::SERVICE_UNAVAILABLE, "OpenCode isn't running.");
    }
    Refusal::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "OpenCode is starting. Try again in a moment.",
    )
}

#[cfg(test)]
#[path = "proxy_tests.rs"]
mod tests;
