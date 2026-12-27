//! Closed commands have the same short row in events and pages. Only a
//! separate, open step owns a previous tail and a subscription to writes.
use super::*;
use tokio_util::sync::CancellationToken;

pub(in crate::serve::agents) fn requested(path: &str) -> bool {
    query(path, "outputs") == Some("folded")
}

fn command(tool: &Value) -> bool {
    tool["type"] == "tool" && matches!(tool["name"].as_str(), Some("shell" | "bash"))
}

pub(in crate::serve::agents) fn fold(tool: &mut Value) {
    if !command(tool) {
        return;
    }
    let state = &mut tool["state"];
    let mut printed = state["metadata"]["output"]
        .as_str()
        .is_some_and(|s| !s.is_empty());
    if let Some(metadata) = state.get_mut("metadata").and_then(Value::as_object_mut) {
        metadata.remove("output");
    }
    if let Some(parts) = state.get_mut("content").and_then(Value::as_array_mut) {
        parts.retain(|part| {
            if part["type"] != "text" {
                return true;
            }
            printed |= part["text"].as_str().is_some_and(|s| !s.is_empty());
            false
        });
    }
    if let Some(failure) = tool.get_mut("failure").filter(|v| v["error"].is_string()) {
        failure["error"] = failure["line"].clone();
        printed = true;
    }
    if printed {
        let state = &mut tool["state"];
        if let Some(error) = state.get_mut("error").and_then(Value::as_object_mut) {
            error.remove("message");
        }
        state["metadata"]["outputDeferred"] = true.into();
    }
}

pub(super) fn step(
    path: &str,
    scope: &kuvo_protocol::events::Scope,
) -> Option<(String, String, String)> {
    let kuvo_protocol::events::Scope::Conversation(session) = scope else {
        return None;
    };
    let read = |key| {
        percent_encoding::percent_decode_str(query(path, key)?)
            .decode_utf8()
            .ok()
            .map(|s| s.into_owned())
    };
    Some((session.clone(), read("step")?, read("call")?))
}

/// Subscribe before the first indexed read. The store's watch retains just
/// the latest write even if the command prints thousands of times per second.
pub(super) fn follow(
    store: SessionStore,
    engine: kuvo_engine::Engine,
    (session, row, id): (String, String, String),
    cancel: CancellationToken,
) -> impl futures_core::Stream<Item = std::io::Result<Bytes>> + Send + 'static {
    async_stream::stream! {
        let mut changes = store.message_changes();
        let mut previous = String::new();
        let mut beat = timer_fires::interval_at(Timer::WireSse, tokio::time::Instant::now() + HEARTBEAT, HEARTBEAT);
        loop {
            changes.borrow_and_update();
            let part = async {
                let saved = store.message(&session, &row).await.ok()??;
                let mut shown = engine.shown_page(&session, vec![saved]).await.pop()?;
                shown["content"].as_array_mut()?.iter_mut().find(|part| command(part) && part["id"] == id).map(Value::take)
            }.await;
            let Some(part) = part else {
                yield Ok(said("output.unavailable", json!({}), None));
                cancel.cancelled().await;
                break;
            };
            let state = &part["state"];
            let running = matches!(state["status"].as_str(), Some("running" | "streaming" | "pending"));
            let mut text = kuvo_words::tool_note::printed(state);
            if let Some(error) = part["failure"]["error"].as_str() {
                text = error.to_owned();
            } else if text.is_empty() {
                text = state["metadata"]["output"].as_str().unwrap_or_default().to_owned();
            }
            if previous != text || !running {
                let mut update = kuvo_wire::page::output::change(&previous, &text);
                if !running { update["done"] = true.into(); }
                yield Ok(said("output", update, None));
                previous = text;
            }
            // One last answer, then the reader drops the topic.
            if !running { cancel.cancelled().await; break; }
            tokio::select! {
                () = cancel.cancelled() => break,
                () = timer_fires::sleep(Timer::AgentOutputFollow, Duration::from_millis(250)) => {}
            }
            tokio::select! {
                () = cancel.cancelled() => break,
                _ = beat.tick() => yield Ok(said("server.heartbeat", json!({}), None)),
                changed = changes.changed() => if changed.is_err() { break; },
            }
        }
    }
}
