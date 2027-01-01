//! The box's side of wake-ups and watches: the resident's wake-up rounds and Wake Up Now reach a
//! coding agent's conversation through this handle.

use std::{collections::HashMap, sync::Arc};

use serde_json::{Value, json};

use crate::{
    AgentSessionSource, Engine, api,
    attachments::Attachments,
    queue::{self, Delivery, Prompt, Target},
};

/// What a wake-up's message starts with, as the Mac words it.
pub const WAKE_MARKER: &str = "[Wake-up] ";
/// Who a wake-up waiting on the box is from, as its queue shows it.
pub(crate) const WAKE_FROM: &str = "Wake-up";
/// Who the news of a conversation's sessions is from, as its queue shows it.
pub const SESSION_NEWS_FROM: &str = "Its sessions";

/// An ask carried in session news. The acknowledgement names the letter,
/// never the content of the turn, an answer, or a native ask ID.
pub enum AskTurn {
    Delivered { session: String, starter: String, message: String },
    Ended { blocked: bool },
}

/// What the box's work knows of news of sessions that comes from another computer.
pub trait SessionNews: Send + Sync {
    fn ask_turn<'a>(&'a self, peer: String, letter: String, turn: AskTurn) -> std::pin::Pin<Box<dyn Future<Output = std::io::Result<()>> + Send + 'a>>;

    /// What `text`, for `starter` here, is: its `metadata.kuvo` as news from here has it.
    fn read<'a>(&'a self, starter: &'a str, text: &'a str) -> std::pin::Pin<Box<dyn Future<Output = Value> + Send + 'a>>;
}

impl crate::Engine {
    pub fn attach_session_news(&self, news: std::sync::Arc<dyn SessionNews>) {
        let _ = self.session_news.set(news);
    }

    pub async fn ask_turn(&self, peer: String, letter: String, turn: AskTurn) -> std::io::Result<()> {
        let news = self.session_news.get().ok_or_else(|| std::io::Error::other("Session news is starting"))?;
        news.ask_turn(peer, letter, turn).await
    }

    /// Adds to a letter's `metadata.kuvo`, news of `starter`'s sessions, what it is.
    pub async fn read_session_news(&self, starter: &str, text: &str, kuvo: &mut Value) {
        let Some(news) = self.session_news.get() else { return };
        let read = news.read(starter, text).await;
        if read["sessions"].as_array().is_some_and(|sessions| !sessions.is_empty()) {
            kuvo["note"]["sessions"] = read["sessions"].clone();
        }
        if read["answersYou"] == true {
            kuvo["answersYou"] = json!(true);
        }
    }
}

pub use kuvo_store::message_origin::routine_at;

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

/// Who the message with an answer is from, as it shows.
pub(crate) const ANSWER_FROM: &str = "Your answer";

/// What the person answered to something a conversation asked, once the call that asked is over
/// (`WakeEngine::tell_answer`): a project, a limit reset, a proposal, something from the Vault.
pub struct LateAnswer<'a> {
    pub session: &'a str,
    /// The ask's id, and what tells one answer to it from the next, where it can be asked again.
    pub ask: &'a str,
    pub again: &'a str,
    /// When it was asked: what its conversation's starter asked of it then goes on by it.
    pub asked: Value,
    /// What the agent reads.
    pub told: &'a str,
    /// What the conversation's list and an app without the card show.
    pub line: &'a str,
    /// The card as it was answered.
    pub card: Option<&'a Value>,
}

impl LateAnswer<'_> {
    /// Its message's id: the same each time this answer is told.
    fn message(&self) -> String {
        let given = [self.ask, self.again].concat();
        let id = given.split_once('_').map_or(given.as_str(), |(_, id)| id);
        format!("msg_answer{}", id.replace('_', ""))
    }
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
    /// Files in the conversation's own folder that go with it.
    pub files: Vec<std::path::PathBuf>,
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
        self.engine.withdraw_mac_request(session).await;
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

    /// Whether the person stopped the conversation, rather than a usage limit pausing it.
    pub async fn stopped_by_you(&self, session: &str) -> bool {
        self.engine
            .queues
            .get(session)
            .await
            .is_ok_and(|queue| queue.stopped_by_you())
    }

    /// A previous occurrence of this same schedule still waits for a turn, durably.
    /// News deferred until a future prompt does not replace the next scheduled occurrence.
    pub async fn waits_occurrence(&self, session: &str, occurrence: &str) -> Result<bool, Unreachable> {
        let id = occurrence_id(session, occurrence);
        let queues = &self.engine.queues;
        if queues.get(session).await.map_err(|error| Unreachable(error.to_string()))?.contains(&id) {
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

    pub async fn repeat_waiting(&self, session: &str, occurrence: &str, note: &str, summary: Option<&str>) -> Result<(), Unreachable> {
        if self.engine.update_waiting_wake(session, occurrence_id(session, occurrence), note.to_owned(), summary.map(str::to_owned))
            .await.map_err(|error| Unreachable(error.to_string()))?
        {
            return Ok(());
        }
        // Sign-in or removal may have taken the old occurrence while this
        // round waited for the turn. Keep the new one due in that case.
        if self.takes_next_round(session, occurrence).await? != Some(true) {
            return Err(Unreachable("Checking the previous wake-up.".into()));
        }
        Ok(())
    }

    /// Whether a round of a wake-up that's due goes with its last, `occurrence`, which still waits
    /// for its turn. Not with one nobody can say was heard, or whose turn was turned away: that waits
    /// for the person, maybe for ever. None while its agent is still to be asked about it.
    pub async fn takes_next_round(&self, session: &str, occurrence: &str) -> Result<Option<bool>, Unreachable> {
        let id = occurrence_id(session, occurrence);
        if let Some(source) = self.theirs(session).await? {
            let inbox = queue::inbox(&self.engine, Target(source.as_ref()), session).await?;
            if let Some(item) = inbox.iter().find(|item| (item.unconfirmed || item.turned_away) && item.acknowledges(&id)) {
                return Ok((!item.settling).then_some(false));
            }
        }
        self.waits_occurrence(session, occurrence).await.map(Some)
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
            .clear(session, id, false)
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
        self.deliver_wake(session, occurrence, note, summary, None, false, false).await
    }

    /// A scheduled result waits briefly for other routine news, unlike Wake Up Now.
    pub async fn deliver_routine(&self, session: &str, occurrence: &str, note: &str, summary: Option<&str>) -> Result<Delivered, Unreachable> {
        self.deliver_wake(session, occurrence, note, summary, Some(routine_at()), false, false).await
    }

    /// The command runner knows which other commands from that turn still run.
    pub async fn deliver_command(&self, session: &str, occurrence: &str, note: &str, summary: &str, at: u64, service: bool) -> Result<Delivered, Unreachable> {
        self.deliver_wake(session, occurrence, note, Some(summary), Some(at), false, service).await
    }

    /// A check can prove that the agent already knows this exact result when it ran
    /// that same command and saw the same output since the last reading. Never infer
    /// authorship from a file timestamp or from the agent merely being at work.
    pub async fn deliver_watch_result(&self, session: &str, occurrence: &str, note: &str, summary: Option<&str>, check: &str, output: &str, after: u64) -> Result<Delivered, Unreachable> {
        let known = match self.theirs(session).await {
            Ok(Some(source)) => source.recent(session, 32).await.ok().is_some_and(|rows| known_watch_result(&rows, check, output, after)),
            _ => false,
        };
        self.deliver_wake(session, occurrence, note, summary, Some(routine_at()), known, false).await
    }

    async fn deliver_wake(&self, session: &str, occurrence: &str, note: &str, summary: Option<&str>, routine: Option<u64>, deferred: bool, service: bool) -> Result<Delivered, Unreachable> {
        let mut metadata = json!({ "kuvo": { "wake": { "occurrence": occurrence } } });
        if kuvo_store::bot_words::for_itself(note) {
            metadata["kuvo"]["wake"]["for"] = json!("bot");
        }
        if let Some(at) = routine {
            metadata["kuvo"]["routineAt"] = json!(at);
        }
        if service {
            metadata["kuvo"]["serviceResult"] = json!(true);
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
            files: vec![],
        };
        self.tell(session, message).await
    }

    /// A new message's id, in the box's order.
    pub fn message_id(&self) -> Result<String, Unreachable> {
        crate::send::new_id(&self.engine).map_err(|_| Unreachable("No ID".into()))
    }

    /// Tells a conversation what the person answered to what it asked, once the call that asked is
    /// over: the message says it as the person's answer, keeps the card as it was answered, and
    /// wakes its agent, or reaches it while it works. Told again (after a restart, say), it's
    /// taken once.
    pub async fn tell_answer(&self, answer: LateAnswer<'_>) -> Result<Delivered, Unreachable> {
        let mut kuvo = json!({
            "person": true,
            "note": { "from": ANSWER_FROM, "line": answer.line },
            "answer": { "ask": answer.ask, "asked": answer.asked },
        });
        if let Some(card) = answer.card {
            kuvo["proposal"] = card.clone();
        }
        self.tell(answer.session, BoxMessage {
            id: answer.message(),
            text: format!("[The user answered] {}", answer.told),
            metadata: Some(json!({ "kuvo": kuvo })),
            from: ANSWER_FROM,
            words: answer.line,
            steer: true,
            files: vec![],
        }).await
    }

    /// Leaves in the conversation that nobody answered what it asked, with the card as it was. No
    /// work depends on it, so its agent isn't woken.
    pub async fn keep_unanswered(&self, left: &LateAnswer<'_>) -> Result<(), Unreachable> {
        let mut kuvo = json!({ "notice": true });
        if let Some(card) = left.card {
            kuvo["proposal"] = card.clone();
        }
        self.keep_line(left.session, &left.message(), left.line.to_owned(), Some(json!({ "kuvo": kuvo }))).await
    }

    pub(crate) async fn keep_line(&self, session: &str, id: &str, text: String, metadata: Option<Value>) -> Result<(), Unreachable> {
        // (Gone with everything in it: there's nowhere to say it.)
        let Some(source) = self.theirs(session).await? else { return Ok(()) };
        let _turn = self.engine.turn(session).await;
        let _admitted = crate::session_move::admit(&self.engine, session, None)
            .await
            .map_err(|_| Unreachable("The conversation is moving.".into()))?;
        source.keep_line(session, id, text, metadata).await
            .map(|_| ())
            .map_err(|error| Unreachable(error.to_string()))
    }

    /// Has the agent read what came of what it did with the next message it gets, whoever sends
    /// that. It begins no turn of its own.
    pub async fn tell_with_next(&self, answer: &LateAnswer<'_>) -> Result<Delivered, Unreachable> {
        self.tell(answer.session, BoxMessage {
            id: format!("{}next", answer.message()),
            text: answer.told.to_owned(),
            metadata: Some(json!({ "kuvo": {
                "person": false,
                "note": { "from": WAKE_FROM, "line": answer.line },
                "routineAt": kuvo_store::now_ms_u64(), "routineDeferred": true, "withNext": true,
                "wake": { "occurrence": format!("undone:{}", answer.ask) },
            } })),
            from: WAKE_FROM,
            words: answer.line,
            steer: false,
            files: vec![],
        }).await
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
            files,
        } = message;
        let _rental = kuvo_os::rental::enter().map_err(|_| Unreachable("The rented computer cannot take work right now.".into()))?;
        let _turn = self.engine.turn(session).await;
        let _admitted = crate::session_move::admit(&self.engine, session, None)
            .await
            .map_err(|_| Unreachable("The conversation is moving.".into()))?;
        let files = Attachments::here(&self.engine, session, files).await;
        let prompt = Prompt {
            id,
            text: crate::parts::with_attachment_note(&text, &files, false),
            delivery: if steer {
                Delivery::Steer
            } else {
                Delivery::Queue
            },
            files: files.files,
            metadata,
            send_now: false,
        };
        let queues = &self.engine.queues;
        if queues.get(session).await.map_err(|error| Unreachable(error.to_string()))?.contains(&prompt.id) {
            return Ok(Delivered::Held);
        }
        let theirs = self.theirs(session).await?.ok_or_else(|| Unreachable("That conversation isn't here.".into()))?;
        let target = Target(theirs.as_ref());
        if queue::reached(&self.engine, target, session, &prompt.id).await? {
            return Ok(Delivered::Sent);
        }
        let force = queue::limit::admit(&self.engine, target, session, prompt.delivery).await.map_err(|error| Unreachable(error.to_string()))?;
        let held = queues
            .keep(
                session,
                &prompt,
                Some(words),
                Some(from.to_owned()),
                None,
                force,
            )
            .await
            .map_err(|error| Unreachable(error.to_string()))?;
        let result = if held {
            Delivered::Held
        } else {
            let waiting = crate::send::IfHeld { prompt: None, words: Some(words), from: Some(from) };
            crate::send::post(&self.engine, target, session, &prompt, waiting)
                .await
                .map_err(|_| Unreachable("The message couldn’t be sent.".into()))?
        };
        queues.notify();
        Ok(result)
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
