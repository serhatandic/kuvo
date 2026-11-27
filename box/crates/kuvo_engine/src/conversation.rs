//! Shared treatment of stored and streaming conversation summaries.

mod reasoning;
mod summary;
pub(crate) mod tool_words;

use kuvo_os::timer_fires::{self, Timer};
use std::{collections::BTreeSet, sync::Arc};

use serde_json::{Value, json};

type Thinking = tokio::sync::watch::Sender<Arc<BTreeSet<String>>>;

/// What's thinking here, as one (`merged`): the engine's conversations, as the engine's watcher
/// says through the sender this answers, and the coding agents', from their turns' moments.
pub(crate) fn thinking(
    engine: crate::Engine,
    merged: Thinking,
    stop: tokio_util::sync::CancellationToken,
) -> Thinking {
    let (own, mut engine_side) = tokio::sync::watch::channel(Arc::new(BTreeSet::new()));
    let mut events = engine
        .agent_sessions
        .get()
        .and_then(|source| source.events());
    tokio::spawn(async move {
        let mut agents = reasoning::Reasoning::default();
        let mut engine_open = true;
        loop {
            tokio::select! {
                () = stop.cancelled() => break,
                changed = engine_side.changed(), if engine_open => {
                    engine_open = changed.is_ok();
                },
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
            let mut all = engine_side.borrow().as_ref().clone();
            all.extend(agents.visible());
            merged.send_if_modified(|current| {
                let changed = **current != all;
                if changed {
                    *current = Arc::new(all);
                }
                changed
            });
        }
    });
    own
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

use crate::lifetime::EngineEvent as Event;

pub(crate) fn watch(
    engine: crate::Engine,
    refresh: tokio::sync::mpsc::WeakSender<()>,
    inventory_changed: tokio::sync::watch::Sender<u64>,
    ask_updates: tokio::sync::watch::Sender<Arc<crate::asks::Book>>,
    models_changed: tokio::sync::mpsc::Sender<()>,
    thinking: tokio::sync::watch::Sender<Arc<BTreeSet<String>>>,
    stop: tokio_util::sync::CancellationToken,
) -> tokio::task::JoinHandle<()> {
    use futures_util::StreamExt;
    use http::Method;
    use tokio::time::{Duration, sleep};

    let attachments = crate::attachment_retention::watch(engine.clone());
    let worktrees = crate::worktree_notes::watch(engine.clone(), stop.clone());
    tokio::spawn(async move {
        let mut states = engine.states();
        let mut asks = crate::asks::Book::new();
        let mut reasoning = reasoning::Reasoning::default();
        let mut generation = None;
        let mut queues = crate::queue::QueueEvents::default();
        let mut scan = None::<tokio::task::JoinHandle<()>>;
        loop {
            let Some(keep) = refresh.upgrade() else {
                break;
            };
            if keep.is_closed() {
                break;
            }
            // Retain no sender while the feed is open; the list owns its lifetime.
            drop(keep);
            // Subscribe before looking: a parked engine needs no retry timer. A state change
            // tells us when it can have events again.
            states.borrow_and_update();
            let Some(lease) = engine.acquire(crate::lifetime::Demand::Passive).await else {
                if states.changed().await.is_err() {
                    break;
                }
                continue;
            };
            let lease = Arc::new(lease);
            states.borrow_and_update();
            let pin = (lease.record.pid, lease.record.port);
            if generation.is_none() {
                asks = crate::asks::restore(&engine, pin).await;
                if !asks.is_empty() {
                    ask_updates.send_replace(std::sync::Arc::new(asks.clone()));
                }
            } else if generation != Some(pin) {
                asks.clear();
                reasoning = reasoning::Reasoning::default();
                thinking.send_replace(Arc::new(BTreeSet::new()));
                queues = crate::queue::QueueEvents::default();
                ask_updates.send_replace(std::sync::Arc::new(asks.clone()));
            }
            let new_generation = generation != Some(pin);
            if new_generation {
                crate::asks::checkpoint(&engine, pin, &asks).await;
                let _ = models_changed.try_send(());
            }
            let request = engine
                .upstream
                .request(&lease.record, Method::GET, "api/event");
            let connected = tokio::time::timeout(crate::api::WAIT, request.send()).await;
            if let Ok(Ok(response)) = connected
                && response.status().is_success()
            {
                engine.catalogs.invalidate(false);
                // A reconnected feed could have missed an inventory event. The first connection
                // already has the engine-state change to seed the list; recovery needs a reread.
                if !new_generation {
                    inventory_changed.send_modify(|revision| *revision = revision.wrapping_add(1));
                    if let Some(list) = refresh.upgrade() {
                        let _ = list.try_send(());
                    }
                }
                if new_generation {
                    generation = Some(pin);
                    if let Some(previous) = scan.take() {
                        previous.abort();
                    }
                    let engine = engine.clone();
                    let stopped = stop.clone();
                    scan = Some(tokio::spawn(async move {
                        let Some(lease) = engine
                            .acquire(crate::lifetime::Demand::Passive)
                            .await
                            .filter(|lease| (lease.record.pid, lease.record.port) == pin)
                        else {
                            return;
                        };
                        tokio::select! {
                            () = stopped.cancelled() => {},
                            result = crate::queue::scan(&engine, &lease) => if let Err(error) = result {
                                eprintln!("Checking the engine's saved queues: {error}");
                            }
                        }
                    }));
                }
                if let Some(attachments) = &attachments {
                    let _ = attachments.send(None);
                }
                // (What was asked or answered while the feed was closed went unheard: read now,
                // with the feed open, so nothing after slips between.)
                if crate::asks::reconcile(&engine, &lease, &mut asks).await {
                    ask_updates.send_replace(std::sync::Arc::new(asks.clone()));
                    crate::asks::checkpoint(&engine, pin, &asks).await;
                }
                let mut chunks = response.bytes_stream();
                let mut summaries = tokio::task::JoinSet::new();
                let mut line = Vec::new();
                loop {
                    let next = tokio::select! {
                        next = chunks.next() => next,
                        _ = summaries.join_next(), if !summaries.is_empty() => continue,
                        () = async {
                            match reasoning.next() {
                                Some(deadline) => timer_fires::sleep_until(Timer::EngineReconnect, deadline).await,
                                None => std::future::pending().await,
                            }
                        } => {
                            reasoning.advance();
                            thinking.send_replace(Arc::new(reasoning.visible()));
                            continue;
                        },
                        _ = states.changed() => break,
                    };
                    let Some(Ok(chunk)) = next else {
                        break;
                    };
                    let Some(list) = refresh.upgrade().filter(|list| !list.is_closed()) else {
                        return;
                    };
                    for part in chunk.split_inclusive(|byte| *byte == b'\n') {
                        line.extend_from_slice(part);
                        if line.len() > 4 * 1024 * 1024 {
                            return;
                        }
                        if !line.ends_with(b"\n") {
                            continue;
                        }
                        if let Some(event) = line
                            .strip_prefix(b"data:")
                            .and_then(|data| serde_json::from_slice::<Event>(data).ok())
                        {
                            let event = Arc::new(event);
                            if engine.heard.receiver_count() > 0 {
                                let _ = engine.heard.send(event.clone());
                            }
                            engine.catalogs.event(&event.kind, &event.data);
                            if event.kind == "session.deleted"
                                && let Some(attachments) = &attachments
                                && let Some(session) = event.data["sessionID"].as_str()
                            {
                                let _ = attachments.send(Some(session.to_owned()));
                            }
                            if crate::model_refresh::work_ended(&event.kind) {
                                let _ = models_changed.try_send(());
                            }
                            if crate::asks::note(&mut asks, &event.kind, &event.data) {
                                ask_updates.send_replace(std::sync::Arc::new(asks.clone()));
                                crate::asks::checkpoint(&engine, pin, &asks).await;
                            }
                            if changes_inventory(&event.kind) {
                                inventory_changed
                                    .send_modify(|revision| *revision = revision.wrapping_add(1));
                                let _ = list.try_send(());
                            }
                            if let Some(session) = event.data["sessionID"]
                                .as_str()
                                .or_else(|| event.data["info"]["id"].as_str())
                                .filter(|id| crate::sessions::valid_id(id))
                            {
                                if event.kind == "session.created" {
                                    let _ = worktrees.send(session.to_owned());
                                }
                                if event.kind == "session.execution.succeeded" {
                                    let worker = engine.clone();
                                    let lease = lease.clone();
                                    let session = session.to_owned();
                                    summaries.spawn(async move {
                                        let _ = summary::keep_read(&worker, &lease, &session).await;
                                    });
                                }
                                if reasoning.hear(session, &event.kind) {
                                    thinking.send_replace(Arc::new(reasoning.visible()));
                                }
                                queues.hear(
                                    &engine,
                                    session,
                                    &event.kind,
                                    &event.data,
                                    stop.clone(),
                                );
                            }
                        }
                        line.clear();
                    }
                }
            }
            sleep(Duration::from_millis(250)).await;
        }
    })
}

fn changes_inventory(kind: &str) -> bool {
    matches!(
        kind,
        "session.created"
            | "session.deleted"
            | "session.renamed"
            | "session.updated"
            | "session.metadata.updated"
            | "session.moved"
            | "session.viewed"
            | "session.revert.staged"
            | "session.revert.cleared"
            | "session.revert.committed"
            | "session.shell.started"
            | "session.shell.ended"
            | "session.idle"
            | "session.execution.started"
            | "session.execution.succeeded"
            | "session.execution.failed"
            | "session.execution.interrupted"
    )
}
