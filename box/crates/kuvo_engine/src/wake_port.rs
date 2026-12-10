//! The box's side of wake-ups and watches: the resident's wake-up rounds and Wake Up Now reach a
//! coding agent's conversation through this handle.

use std::{collections::HashMap, sync::Arc};

use serde_json::{Value, json};

use crate::{
    AgentSessionSource, Engine, api,
    queue::{self, Delivery, Prompt, Target},
};

/// What a wake-up's message starts with, as the Mac words it.
pub const WAKE_MARKER: &str = "[Wake-up] ";
/// Who a wake-up waiting on the box is from, as its queue shows it.
pub(crate) const WAKE_FROM: &str = "Wake-up";
/// Who the news of a conversation's sessions is from, as its queue shows it.
pub const SESSION_NEWS_FROM: &str = "Its sessions";

/// A fixed window, not a debounce: continuous news cannot postpone a turn indefinitely.
pub fn routine_at() -> u64 {
    // A fixture clock for the process-level scenarios, whose waits predate gathering.
    // The real resident always uses the same 45-second window.
    let gather = if std::env::var_os("KUVO_TEST_VAULT_STORE").as_deref() == Some(std::ffi::OsStr::new("1")) {
        std::env::var("KUVO_TEST_ROUTINE_GATHER_MS").ok().and_then(|value| value.parse::<u64>().ok()).unwrap_or(45_000)
    } else {
        45_000
    };
    kuvo_store::now_ms_u64().saturating_add(gather)
}

/// Why a conversation couldn't be asked or written to now; a later round tries again.
#[derive(Debug)]
pub struct Unreachable(pub String);

impl std::fmt::Display for Unreachable {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for Unreachable {}

impl From<api::Error> for Unreachable {
    fn from(error: api::Error) -> Self {
        Self(error.to_string())
    }
}

fn occurrence_id(session: &str, occurrence: &str) -> String {
    format!("msg_{}", crate::disk::key(session, &format!("wake:{occurrence}")))
}

/// How a wake-up went: sent to the conversation, or kept waiting on the box with its stopped
/// queue (it goes once you let the conversation go on).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Delivered {
    Sent,
    Held,
}

/// A message the box writes itself: its id, its text and mark, who it's shown from and in what
/// words while it waits on the box, and whether it's read at the conversation's next step (`steer`)
/// rather than after its turn.
pub struct BoxMessage<'a> {
    pub id: String,
    pub text: String,
    pub metadata: Option<Value>,
    pub from: &'a str,
    pub words: &'a str,
    pub steer: bool,
}

/// The coding agents' conversations, for a round of wake-ups.
pub struct WakeEngine {
    engine: Engine,
}

impl Engine {
    /// The coding agents for wake-ups; none where they don't run here.
    pub fn agents_wake_engine(&self) -> Option<WakeEngine> {
        self.agent_sessions.get()?;
        Some(WakeEngine { engine: self.clone() })
    }
}

impl WakeEngine {
    /// The coding agents, where the conversation is theirs.
    async fn theirs(&self, session: &str) -> Result<Option<Arc<dyn AgentSessionSource>>, Unreachable> {
        let down = |_| Unreachable("The coding agents on this computer aren't answering.".into());
        Ok(self.engine.agent_session(session).await.map_err(down)?.map(|(source, _)| source))
    }

    /// The conversation as its coding agent has it now; `None` once it's gone.
    pub async fn session(&self, session: &str) -> Result<Option<Value>, Unreachable> {
        let down = |_| Unreachable("The coding agents on this computer aren't answering.".into());
        Ok(self.engine.agent_session(session).await.map_err(down)?.map(|(_, header)| Value::Object(header)))
    }

    /// A conversation archived while it waits on you stops, as a phone's Archive has it.
    pub async fn stop_if_waiting(&self, session: &str) {
        if let Ok(Some(source)) = self.theirs(session).await {
            let _ = source.stop_if_waiting(session).await;
        }
    }

    /// Whether the conversation's queue is stopped (you stopped it): what arrives waits on the box.
    pub async fn stopped(&self, session: &str) -> bool {
        self.engine
            .queues
            .get(session)
            .await
            .is_ok_and(|queue| queue.is_paused())
    }

    /// A previous occurrence of this same schedule still waits for a turn, durably.
    /// News deferred until a future prompt does not replace the next scheduled occurrence.
    pub async fn waits_occurrence(&self, session: &str, occurrence: &str) -> Result<bool, Unreachable> {
        let id = occurrence_id(session, occurrence);
        let queues = &self.engine.queues;
        if queues.get(session).await.map_err(|error| Unreachable(error.to_string()))?.contains(&id) {
            queues.seal_waiting(session, &id).await.map_err(|error| Unreachable(error.to_string()))?;
            return Ok(true);
        }
        let Some(source) = self.theirs(session).await? else {
            // A prior completed occurrence on a child that is gone no longer
            // holds future occurrences of its parent's schedule.
            return Ok(false);
        };
        let target = Target(source.as_ref());
        if queue::inbox(&self.engine, target, session).await?.iter().any(|item| item.acknowledges(&id) && !item.routine_deferred()) {
            return queue::reached(&self.engine, target, session, &id).await.map_err(Into::into);
        }
        Ok(false)
    }

    /// Whether the wake-up `occurrence` sent to `session` still waits for its turn (`waits`),
    /// changing nothing.
    pub async fn wake_waits(&self, session: &str, occurrence: &str) -> bool {
        self.waits_occurrence(session, occurrence).await.unwrap_or(false)
    }

    /// Whether the box's message `id` still waits for its turn: in the line its coding agent keeps,
    /// or on the box while you stopped the conversation.
    pub async fn waits(&self, session: &str, id: &str) -> bool {
        if self
            .engine
            .queues
            .get(session)
            .await
            .is_ok_and(|queue| queue.contains(id))
        {
            return true;
        }
        let Ok(Some(source)) = self.theirs(session).await else {
            return false;
        };
        queue::inbox(&self.engine, Target(source.as_ref()), session)
            .await
            .is_ok_and(|inbox| inbox.iter().any(|item| item.acknowledges(id)))
    }

    /// Every message still waiting (as `waits`), and whether it's queued for after the turn: one
    /// to be steered, or picked to start, is on its way to the agent.
    pub async fn waiting(&self, session: &str) -> Result<HashMap<String, bool>, Unreachable> {
        let queue = self.engine.queues.get(session).await;
        let queue = queue.map_err(|error| Unreachable(error.to_string()))?;
        let mut waiting: HashMap<String, bool> = queue.kept_ids().map(|id| (id.to_owned(), true)).collect();
        if let Some(source) = self.theirs(session).await? {
            let line = queue::inbox(&self.engine, Target(source.as_ref()), session).await?;
            for item in line {
                // An aggregate is indivisible: the report watcher must not withdraw
                // it merely to replace one constituent report with a newer one.
                let queued = item.is_queued() && item.routine_aliases().next().is_none();
                waiting.insert(item.id.clone(), queued);
                waiting.extend(item.routine_aliases().map(|id| (id.to_owned(), false)));
            }
        }
        Ok(waiting)
    }

    /// The box's message `id` taken back before its conversation read it: out of its agent's line
    /// and off the box. False once it's being read.
    pub async fn withdraw(&self, session: &str, id: &str) -> Result<bool, Unreachable> {
        if let Some(source) = self.theirs(session).await? {
            let target = Target(source.as_ref());
            if let Err(error) = target.take_back(&self.engine, session, id).await
                && !error.missing()
            {
                return Ok(false);
            }
        }
        self.engine
            .queues
            .clear(session, id)
            .await
            .map_err(|error| Unreachable(error.to_string()))?;
        Ok(!self.waits(session, id).await)
    }

    /// Sends a wake-up's note to its conversation, marked with its summary (what its card shows),
    /// as one message the box makes; kept waiting on the box while you stopped the conversation.
    pub async fn deliver(
        &self,
        session: &str,
        occurrence: &str,
        note: &str,
        summary: Option<&str>,
    ) -> Result<Delivered, Unreachable> {
        self.deliver_wake(session, occurrence, note, summary, false, false).await
    }

    /// A scheduled result waits briefly for other routine news, unlike Wake Up Now.
    pub async fn deliver_routine(&self, session: &str, occurrence: &str, note: &str, summary: Option<&str>) -> Result<Delivered, Unreachable> {
        self.deliver_wake(session, occurrence, note, summary, true, false).await
    }

    /// A check can prove that the agent already knows this exact result when it ran
    /// that same command and saw the same output since the last reading. Never infer
    /// authorship from a file timestamp or from the agent merely being at work.
    pub async fn deliver_watch_result(&self, session: &str, occurrence: &str, note: &str, summary: Option<&str>, check: &str, output: &str, after: u64) -> Result<Delivered, Unreachable> {
        let known = match self.theirs(session).await {
            Ok(Some(source)) => source.recent(session, 32).await.ok().is_some_and(|rows| known_watch_result(&rows, check, output, after)),
            _ => false,
        };
        self.deliver_wake(session, occurrence, note, summary, true, known).await
    }

    async fn deliver_wake(&self, session: &str, occurrence: &str, note: &str, summary: Option<&str>, routine: bool, deferred: bool) -> Result<Delivered, Unreachable> {
        let mut metadata = json!({ "kuvo": { "wake": { "occurrence": occurrence } } });
        if routine {
            metadata["kuvo"]["routineAt"] = json!(routine_at());
        }
        if deferred {
            metadata["kuvo"]["routineDeferred"] = json!(true);
        }
        if let Some(summary) = summary.filter(|summary| !summary.is_empty()) {
            metadata["kuvo"]["wake"]["summary"] = json!(summary);
        }
        let metadata = Some(metadata);
        let id = occurrence_id(session, occurrence);
        let text = format!("{WAKE_MARKER}{note}");
        let message = BoxMessage {
            id,
            text,
            metadata,
            from: WAKE_FROM,
            words: note,
            steer: false,
        };
        self.tell(session, message).await
    }

    /// A new message's id, in the box's order.
    pub fn message_id(&self) -> Result<String, Unreachable> {
        crate::send::new_id(&self.engine).map_err(|_| Unreachable("No ID".into()))
    }

    /// Sends the box's own message to a conversation, waiting on the box (shown from `from`, in
    /// `words`) while you stopped it; never while it moves to or from another computer. One sent
    /// again under the same id is taken once.
    pub async fn tell(
        &self,
        session: &str,
        message: BoxMessage<'_>,
    ) -> Result<Delivered, Unreachable> {
        let BoxMessage {
            id,
            text,
            metadata,
            from,
            words,
            steer,
        } = message;
        let _rental = kuvo_os::rental::enter().map_err(|_| Unreachable("The rented computer cannot take work right now.".into()))?;
        let _turn = self.engine.turn(session).await;
        let _admitted = crate::session_move::admit(&self.engine, session, None)
            .await
            .map_err(|_| Unreachable("The conversation is moving.".into()))?;
        let prompt = Prompt {
            id,
            text,
            delivery: if steer {
                Delivery::Steer
            } else {
                Delivery::Queue
            },
            files: Vec::new(),
            metadata,
            send_now: false,
        };
        let queues = &self.engine.queues;
        if queues.get(session).await.map_err(|error| Unreachable(error.to_string()))?.contains(&prompt.id) {
            queues.seal_waiting(session, &prompt.id).await.map_err(|error| Unreachable(error.to_string()))?;
            return Ok(Delivered::Held);
        }
        let theirs = self.theirs(session).await?.ok_or_else(|| Unreachable("That conversation isn't here.".into()))?;
        let target = Target(theirs.as_ref());
        if queue::reached(&self.engine, target, session, &prompt.id).await? {
            return Ok(Delivered::Sent);
        }
        let force = queue::limit::admit(&self.engine, target, session).await.map_err(|error| Unreachable(error.to_string()))?;
        let held = queues
            .keep_for_turn(
                session,
                &prompt,
                Some(words),
                Some(from.to_owned()),
                None,
                force,
            )
            .await
            .map_err(|error| Unreachable(error.to_string()))?;
        if !held {
            crate::send::post(&self.engine, target, session, &prompt)
                .await
                .map_err(|_| Unreachable("The message couldn’t be sent.".into()))?;
        }
        queues.notify();
        Ok(if held {
            Delivered::Held
        } else {
            Delivered::Sent
        })
    }
}

/// Rows are newest first. A newer execution with a different result invalidates older evidence.
fn known_watch_result(rows: &[Value], check: &str, output: &str, after: u64) -> bool {
    for row in rows {
        let Some(parts) = row["content"].as_array() else { continue };
        for part in parts.iter().rev() {
            if part["type"] != "tool" || part["state"]["input"]["command"].as_str() != Some(check.trim_end()) {
                continue;
            }
            let state = &part["state"];
            if state["status"] != "completed" || part["time"]["completed"].as_u64().is_none_or(|at| at < after) {
                return false;
            }
            let content = state["content"].as_array().filter(|parts| parts.len() == 1)
                .and_then(|parts| parts[0]["text"].as_str());
            return state["metadata"]["output"].as_str().or(content)
                .is_some_and(|observed| observed.trim_end_matches('\n') == output);
        }
    }
    false
}

#[cfg(test)]
mod watch_results {
    use super::*;

    #[test]
    fn a_check_the_agent_itself_ran_with_the_same_result_is_already_known() {
        let reading = json!({"type":"assistant","content":[{"type":"tool","state":{"status":"completed","input":{"command":"cat result"},"metadata":{"output":"done\n"}},"time":{"completed":120}}]});
        assert!(known_watch_result(&[reading.clone()], "cat result", "done", 100));
        assert!(!known_watch_result(&[reading.clone()], "cat result", "new", 100));
        assert!(!known_watch_result(&[reading.clone()], "cat result", "done", 121));
        assert!(!known_watch_result(&[reading], "cat other", "done", 100));
    }
}
