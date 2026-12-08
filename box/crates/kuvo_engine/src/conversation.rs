//! Shared treatment of stored and streaming conversation summaries.

mod moments;
mod reasoning;
pub(crate) mod tool_words;
pub(crate) mod turn_words;

use kuvo_os::timer_fires::{self, Timer};
use std::sync::Arc;

use serde_json::{Value, json};

pub(crate) use moments::{Blocked, Moments};

/// The moments of the coding agents' conversations here (`merged`), from their turns' events,
/// starting from those `seed` stopped. The queue (not an old failure event) owns limit stops.
pub(crate) fn moments(
    mut events: Option<crate::AgentEvents>,
    queues: crate::queue::QueueStore,
    seed: Vec<(String, Blocked)>,
    merged: tokio::sync::watch::Sender<Arc<Moments>>,
    stop: tokio_util::sync::CancellationToken,
    engine: Option<crate::Engine>,
) {
    tokio::spawn(async move {
        let mut follow = moments::Follow::seeded(seed);
        // Each conversation's to-do line, read again as its list or its turn changes.
        let mut plans: std::collections::BTreeMap<String, (String, String)> = std::collections::BTreeMap::new();
        let mut queue_changes = queues.limit_changes();
        let mut active_limits = queues.active_limits().await.unwrap_or_default();
        // Those whose turn failed at a limit that the queue doesn't hold yet: stopped by it until
        // the queue keeps the stop (or the conversation runs again), so the row never says a
        // failed turn ended well meanwhile (#5749: its bot isn't Done for it, not even for a
        // moment, as a release the queue makes just after the failure would have it).
        let mut limited_since: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        loop {
            let at = crate::disk::now();
            active_limits.retain(|_, reset| reset.is_none_or(|reset| reset > at));
            let deadline = active_limits.values().flatten().copied().min();
            let mut now = follow.moments();
            now.plans.clone_from(&plans);
            now.stopped.retain(|id, blocked| *blocked != Blocked::Limit || limited_since.contains(id));
            now.stopped.extend(active_limits.keys().map(|id| (id.clone(), Blocked::Limit)));
            merged.send_if_modified(|current| {
                let changed = **current != now;
                if changed {
                    *current = Arc::new(now);
                }
                changed
            });
            tokio::select! {
                () = stop.cancelled() => break,
                changed = queue_changes.changed() => {
                    if changed.is_err() { break; }
                    if let Ok(limits) = queues.active_limits().await { active_limits = limits; }
                    limited_since.retain(|id| !active_limits.contains_key(id));
                },
                () = async {
                    match deadline {
                        Some(at) => timer_fires::sleep(Timer::EngineQueueLimit, std::time::Duration::from_millis(at.saturating_sub(crate::disk::now()).max(1))).await,
                        None => std::future::pending().await,
                    }
                } => {},
                event = async {
                    match &mut events {
                        Some(events) => events.recv().await,
                        None => std::future::pending().await,
                    }
                } => match event {
                    Ok(event) => {
                        follow.hear(&event.session, event.kind, &event.data);
                        match event.kind {
                            "session.execution.failed" if crate::queue::limit::is_limit(&event.data["error"]) => {
                                limited_since.insert(event.session.clone());
                            }
                            "session.execution.started" | "session.deleted" => {
                                limited_since.remove(&event.session);
                            }
                            _ => {}
                        }
                        if PLAN_CHANGES.contains(&event.kind)
                            && let Some(engine) = &engine
                        {
                            match engine.plan(&event.session).await {
                                Some(plan) => plans.insert(event.session.clone(), (plan.short, plan.line)),
                                None => plans.remove(&event.session),
                            };
                        }
                    }
                    Err(crate::NotHeard::Missed) => follow.missed(),
                    Err(crate::NotHeard::Closed) => events = None,
                },
                () = async {
                    match follow.next() {
                        Some(deadline) => timer_fires::sleep_until(Timer::EngineReconnect, deadline).await,
                        None => std::future::pending().await,
                    }
                } => follow.advance(),
            }
        }
    });
}

/// What can change a conversation's to-do line: its list, its turn starting or ending, and an ask.
const PLAN_CHANGES: &[&str] = &[
    "session.plan.updated",
    "session.execution.started",
    "session.execution.succeeded",
    "session.execution.failed",
    "session.execution.interrupted",
    "permission.asked",
    "form.created",
];

impl crate::Engine {
    /// Rows of a conversation (a page's `data`) as clients are shown them: its summaries titled
    /// and each step in words, as the engine's pages are.
    pub async fn shown_rows(&self, session: &str, rows: Vec<Value>) -> Vec<Value> {
        self.shown_rows_around(session, rows, None).await
    }

    /// As `shown_rows`, for a conversation with the to-do list `plan` (`Engine::plan`, read by the
    /// caller): each of its lists' rows in the transcript ends the group of steps it stands in.
    pub async fn shown_rows_around(&self, session: &str, mut rows: Vec<Value>, plan: Option<&crate::plan::Plan>) -> Vec<Value> {
        // (Each of yours says the files it carries: the box decides which `[name]` is one.)
        for row in &mut rows {
            crate::parts::mark_files(&self.home, row).await;
        }
        let mut page = json!({ "data": rows });
        compaction_page(&mut page);
        self.tool_words.fill_page(self, Some(session), &mut page).await;
        let lists: std::collections::HashSet<&str> = plan.into_iter().flat_map(crate::plan::Plan::rows_after).collect();
        turn_words::fill_around(&mut page, &lists);
        self.limit_words(session, &mut page).await;
        match page["data"].take() {
            Value::Array(rows) => rows,
            _ => Vec::new(),
        }
    }
}

impl crate::Engine {
    /// The limit ends on a page (`turn_words::limit_marks`): the account its conversation runs on,
    /// and none of going on where you stopped it since. Read only where the page has one.
    pub(crate) async fn limit_words(&self, session: &str, page: &mut Value) {
        let has = page["data"].as_array().is_some_and(|rows| rows.iter().any(|row| row["metadata"]["kuvo"]["limit"]["said"].is_object()));
        if !has {
            return;
        }
        let queue = self.queues.get(session).await.unwrap_or_default();
        let mut account = queue.limit_account().map(str::to_owned);
        if account.is_none()
            && let (Some(source), Some(models)) = (self.agent_source(), self.agent_models.as_ref())
            && let Ok(Ok(Some(context))) = tokio::time::timeout(std::time::Duration::from_secs(1), source.plan_limit_context(session)).await
        {
            account = models.plan_account(&context.provider).map(|account| account.title);
        }
        turn_words::limit_marks(page, account.as_deref(), queue.stopped_by_you());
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



#[cfg(test)]
mod tests {
    use serde_json::json;

    // A transcript read says each of your messages' files, as the box decides them (#5557): a
    // client draws `attachments` and never reads which "[name]" is a file from the words.
    #[tokio::test]
    async fn a_read_says_the_files_each_of_yours_carries() {
        let home = tempfile::tempdir().unwrap();
        let engine = crate::Engine::new(home.path().to_owned(), Default::default()).unwrap();
        // (Kept by the box, so it says where it's opened: #5597.)
        let log = home.path().join("attachments/ses_a/crash.log");
        std::fs::create_dir_all(log.parent().unwrap()).unwrap();
        std::fs::write(&log, "15:02 INFO started\n").unwrap();
        let address = url::Url::from_file_path(&log).unwrap().to_string();
        let words = "[crash.log] why?";
        let rows = engine
            .shown_rows(
                "ses_a",
                vec![
                    json!({ "type": "user", "id": "msg_1", "text": words,
                        "metadata": { "kuvo": { "parts": { "words": words, "paths": [log.to_string_lossy()] } } } }),
                    json!({ "type": "assistant", "id": "msg_2", "content": [] }),
                ],
            )
            .await;
        assert_eq!(
            rows[0]["attachments"],
            json!([{ "name": "crash.log", "kind": "text", "kindLabel": "Log", "size": 19,
                "path": log.to_string_lossy(), "uri": address, "written": { "start": 0, "end": 11 } }])
        );
        assert!(rows[1].get("attachments").is_none());
    }

    // One from before parts were kept names its files in a block at its end: they're its files
    // still, read from its text, and its "[name]" placed in the words read from it.
    #[tokio::test]
    async fn a_message_from_before_parts_says_the_files_its_text_names() {
        let home = tempfile::tempdir().unwrap();
        let engine = crate::Engine::new(home.path().to_owned(), Default::default()).unwrap();
        let zip = home.path().join("bundle.zip");
        std::fs::write(&zip, [0u8; 10]).unwrap();
        let text = format!(
            "[bundle.zip] unpack it\n\n<attached-files>\nOpen these attached files with your tools if you need them:\n{}\n</attached-files>",
            zip.to_string_lossy()
        );
        let rows = engine.shown_rows("ses_a", vec![json!({ "type": "user", "id": "msg_1", "text": text })]).await;
        assert_eq!(
            rows[0]["attachments"],
            json!([{ "name": "bundle.zip", "kind": "archive", "kindLabel": "ZIP", "size": 10,
                "path": zip.to_string_lossy(), "uri": null, "written": { "start": 0, "end": 12 } }])
        );
    }
}
