//! COMPAT(0.7 engine-passthrough): a released 0.7 Mac reads and writes its engine conversations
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
        _ if listing => Demand::Existing,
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
            let home = engine.home.clone();
            let kept = tokio::task::spawn_blocking(move || crate::models::kept::read(&home)).await;
            if let Ok(Some((_, raw))) = kept {
                return Reply::json(StatusCode::OK, json!({"data": raw.accounts}));
            }
        }
        return down(&engine).await.reply();
    };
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
    let mut outgoing = lease.request(request.method.clone(), &request.path);
    for &name in REQUEST_HEADERS {
        if let Some(value) = request.headers.get(name).filter(|value| !value.is_empty()) {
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
                    engine.tool_words.fill_page(&engine, session_tail.map(|(session, _, _, _)| session), &mut page).await;
                }
                let mut reply = Reply::json(status, page);
                reply.headers = headers;
                Ok::<_, Refusal>(reply)
            } => result.unwrap_or_else(Refusal::reply),
        };
    }
    let events = status.is_success() && request.method == Method::GET && path == "api/event";
    // (Following its events holds nothing: with nothing else using it, OpenCode still stops
    // after its grace, and the feed ends with it.)
    let lease = (!events).then_some(lease);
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
                if !pending.is_empty() { yield pending.into(); }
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

async fn down(engine: &Engine) -> Refusal {
    if engine.stopped_intentionally().await {
        return Refusal::new(StatusCode::SERVICE_UNAVAILABLE, "The engine isn't running.");
    }
    let name = if engine.is_mac_box().await {
        "This Mac's engine"
    } else {
        "This machine's engine"
    };
    Refusal::new(
        StatusCode::SERVICE_UNAVAILABLE,
        format!("{name} is starting. Try again in a moment."),
    )
}

#[cfg(test)]
#[path = "proxy_tests.rs"]
mod tests;
