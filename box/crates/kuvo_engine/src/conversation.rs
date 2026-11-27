//! Shared treatment of stored and streaming conversation summaries.

mod reasoning;
pub(crate) mod tool_words;

use kuvo_os::timer_fires::{self, Timer};
use std::{collections::BTreeSet, sync::Arc};

use serde_json::{Value, json};

type Thinking = tokio::sync::watch::Sender<Arc<BTreeSet<String>>>;

/// What's thinking here (`merged`): the coding agents' conversations, from their turns' moments.
pub(crate) fn thinking(engine: crate::Engine, merged: Thinking, stop: tokio_util::sync::CancellationToken) {
    let mut events = engine.agent_sessions.get().and_then(|source| source.events());
    tokio::spawn(async move {
        let mut agents = reasoning::Reasoning::default();
        loop {
            tokio::select! {
                () = stop.cancelled() => break,
                event = async {
                    match &mut events {
                        Some(events) => events.recv().await,
                        None => std::future::pending().await,
                    }
                } => match event {
                    Ok(event) => {
                        agents.hear(&event.session, event.kind);
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => events = None,
                },
                () = async {
                    match agents.next() {
                        Some(deadline) => timer_fires::sleep_until(Timer::EngineReconnect, deadline).await,
                        None => std::future::pending().await,
                    }
                } => agents.advance(),
            }
            let all = agents.visible();
            merged.send_if_modified(|current| {
                let changed = **current != all;
                if changed {
                    *current = Arc::new(all);
                }
                changed
            });
        }
    });
}

impl crate::Engine {
    /// Rows of a conversation (a page's `data`) as clients are shown them: its summaries titled
    /// and each step in words, as the engine's pages are.
    pub async fn shown_rows(&self, rows: Vec<Value>) -> Vec<Value> {
        let mut page = json!({ "data": rows });
        compaction_page(&mut page);
        self.tool_words.fill_page(self, &mut page).await;
        match page["data"].take() {
            Value::Array(rows) => rows,
            _ => Vec::new(),
        }
    }
}

pub(crate) fn compaction_page(page: &mut Value) {
    match page.get_mut("data") {
        Some(Value::Array(messages)) => messages.iter_mut().for_each(compaction_message),
        Some(message) => compaction_message(message),
        None => {}
    }
}

fn compaction_message(message: &mut Value) {
    if message["type"] != "compaction" {
        return;
    }
    let status = message["status"].as_str();
    let title = match status {
        Some("running") => "Summarizing the conversation…",
        Some("completed") => "Conversation summarized",
        Some("failed") => "Couldn’t summarize the conversation",
        _ => "Conversation summary",
    };
    if status == Some("running") {
        message["workingTitle"] = json!(title);
    }
    message["title"] = json!(title);
}

pub(crate) fn compaction_event(line: &[u8]) -> Option<Vec<u8>> {
    let payload = line.strip_prefix(b"data:")?;
    if !payload
        .windows(b"session.compaction.".len())
        .any(|part| part == b"session.compaction.")
    {
        return None;
    }
    let mut event: Value = serde_json::from_slice(payload).ok()?;
    let status = match event["type"].as_str()? {
        "session.compaction.started" => "running",
        "session.compaction.ended" => "completed",
        "session.compaction.failed" => "failed",
        _ => return None,
    };
    let data = event.get_mut("data")?.as_object_mut()?;
    let mut message = json!({ "type": "compaction", "status": status });
    compaction_message(&mut message);
    data.insert("title".into(), message["title"].take());
    if let Some(working) = message.get_mut("workingTitle") {
        data.insert("workingTitle".into(), working.take());
    }
    let mut encoded = b"data: ".to_vec();
    serde_json::to_writer(&mut encoded, &event).ok()?;
    encoded.extend_from_slice(if line.ends_with(b"\r\n") {
        b"\r\n"
    } else {
        b"\n"
    });
    Some(encoded)
}


