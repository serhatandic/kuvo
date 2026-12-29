//! What began a turn of a conversation, and what in it the person wrote.

use serde_json::Value;

use crate::Engine;

/// How many of its latest rows are read for the turn's start.
const READ: u32 = 120;

/// The first message of the current turn in `rows` (newest first), since the last turn ended.
/// None when its start is out of reach.
fn start_row(rows: &[Value]) -> Option<&Value> {
    let mut start = None;
    let mut ended = false;
    for row in rows {
        match row["type"].as_str() {
            Some("idle") => {
                ended = true;
                break;
            }
            // (One that waits its turn hasn't begun anything yet.)
            Some("user") if row["delivery"] != "queue" => start = Some(row),
            _ => {}
        }
    }
    // (Read back to the turn's start, or to the conversation's.)
    if !ended && rows.len() >= READ as usize {
        return None;
    }
    start
}

pub use kuvo_store::message_origin::goes_on;

fn from_user(row: &Value) -> bool {
    row["delivery"] != "queue" && by_user(row)
}

/// Written by the user, also while it waits its turn.
fn by_user(row: &Value) -> bool {
    let marks = &row["metadata"]["kuvo"];
    row["type"] == "user"
        // (`informationOnly`: on messages of agents from before 0.8.0-beta.104, and a group chat's parts.)
        && !marks["informationOnly"].is_boolean()
        && ["news", "groupChatGrant", "groupChatTask", "groupCard", "note", "wake", "nativeCompletion"]
            .iter().all(|field| marks[*field].is_null())
        && marks["parts"]["mail"].is_null()
        && row["text"].as_str().is_some_and(|text| !kuvo_store::message_origin::has_automated_opening(text))
}

/// What the person typed in this message to an agent, by Kuvo's own mark that they wrote it. Their
/// answers and approvals passed on aren't it, nor what they quoted or pasted.
pub fn typed(row: &Value) -> Option<String> {
    let marks = &row["metadata"]["kuvo"];
    if marks["person"] != true || !by_user(row) || !marks["questionAnswer"].is_null() || !marks["answer"].is_null() {
        return None;
    }
    let parts = &marks["parts"];
    let words = parts["words"].as_str().or(row["text"].as_str())?;
    let at = |value: &Value| usize::try_from(value.as_u64()?).ok();
    let pasted: Vec<_> = parts["pasted"].as_array().into_iter().flatten()
        .filter_map(|part| Some((at(&part["start"])?, at(&part["end"])?)))
        .collect();
    typed_words(words, &pasted)
}

/// `text` without what was pasted in it (`pasted`, in UTF-8 bytes) or quoted.
pub fn typed_words(text: &str, pasted: &[(usize, usize)]) -> Option<String> {
    let mut kept = String::new();
    let mut from = 0;
    for (start, end) in pasted {
        // (Marks that don't fit say something was pasted, and not where.)
        if *start < from || end < start {
            return None;
        }
        kept.push_str(text.get(from..*start)?);
        from = *end;
    }
    kept.push_str(text.get(from..)?);
    let lines: Vec<_> = kept.lines().filter(|line| !line.trim_start().starts_with('>')).collect();
    let kept = lines.join("\n").trim().to_owned();
    kept.chars().any(char::is_alphanumeric).then_some(kept)
}

/// What the user wrote after `at` (ms) in `rows` (newest first) that no turn has ended on yet.
fn unread_since(rows: &[Value], at: u64) -> Option<u64> {
    rows.iter().take_while(|row| row["type"] != "idle").filter(|row| by_user(row))
        .filter_map(|row| row["time"]["created"].as_f64()).map(|created| created as u64).find(|created| *created > at)
}

/// When the user last wrote something that the turn under way has to deal with: after `at` (ms), or
/// at any time while it was on already. (`rows` newest first.)
fn unheard_since(rows: &[Value], at: u64) -> Option<u64> {
    let start = start_row(rows).map(|row| &row["id"]);
    rows.iter().take_while(|row| row["type"] != "idle").filter(|row| by_user(row))
        .filter_map(|row| Some((row, row["time"]["created"].as_f64()? as u64)))
        .find(|(row, created)| *created > at || start != Some(&row["id"]))
        .map(|(_, created)| created)
}

/// The user's answer on a card, passed on as a message (`by`: another agent that answered it).
fn users_answer(row: &Value) -> bool {
    let marks = &row["metadata"]["kuvo"];
    row["type"] == "user"
        && (marks["questionAnswer"].is_object() && marks["questionAnswer"]["by"].is_null()
            || marks["note"]["from"] == "Your answer")
}

impl Engine {
    pub async fn group_chat_participant(&self, session: &str) -> Result<Value, kuvo_server::Refusal> {
        let fence = crate::session_move::action_state(self, session).await?;
        crate::session_move::check_action(&fence)?;
        self.agent_session(session).await?.map(|(_, header)| Value::Object(header))
            .ok_or_else(|| kuvo_server::Refusal::new(http::StatusCode::NOT_FOUND, "Conversation unavailable."))
    }

    /// Delivered prompts in this turn, newest first. An assistant step can
    /// outlive many pages. Fail closed if we lose the beginning of the turn.
    /// One that went on after a usage limit is read back to where it began.
    pub async fn turn_prompts(&self, session: &str) -> Option<Vec<Value>> {
        self.turn_prompts_while(session, |_| true).await
    }

    /// Inspect each row during the same walk as the prompts. Stop when a
    /// step rules this turn out, without accumulating a history of outputs.
    pub async fn turn_prompts_while(&self, session: &str, accepts: impl Fn(&Value) -> bool) -> Option<Vec<Value>> {
        let source = self.agent_source()?;
        let mut rows = source.recent(session, READ).await.ok()?;
        let mut prompts = Vec::new();
        loop {
            let more = rows.len() == READ as usize;
            let before = rows.last().and_then(|row| row["id"].as_str()).map(str::to_owned);
            for row in rows {
                if row["type"] == "idle" {
                    if row["outcome"] == "failed" && prompts.last().is_some_and(goes_on) {
                        prompts.pop();
                        continue;
                    }
                    return Some(prompts);
                }
                if !accepts(&row) { return None; }
                if row["type"] == "user" && row["delivery"] != "queue" {
                    prompts.push(row);
                }
            }
            if !more {
                return Some(prompts);
            }
            let before = before?;
            rows = source.before(session, &before, READ).await.ok()??;
            if rows.last().is_some_and(|row| row["id"] == before) {
                return None;
            }
        }
    }

    /// Whether this turn may change the bot's job, which only the user can: they wrote something in
    /// it, whether that began it or arrived during it, or answered a card. What a group chat's
    /// members say is never that. No when the turn can't be read.
    pub async fn can_change_job(&self, session: &str) -> bool {
        self.turn_prompts(session).await.is_some_and(|prompts| {
            // The composed first task is visible in the chat but isn't a
            // fresh request to edit this bot or another one.
            prompts.iter().any(|row| (from_user(row) && row["metadata"]["kuvo"]["jobStart"] != true) || users_answer(row))
        })
    }

    /// Whether `session`'s agent is still on something the user wrote after `at` (ms): what it
    /// proposed before may be about to change.
    pub async fn reads_since(&self, session: &str, at: u64) -> bool {
        let Some(source) = self.agent_source() else { return false };
        let written = unread_since(&source.recent(session, READ).await.unwrap_or_default(), at);
        // (One just written has its turn begin a moment later.)
        written.is_some_and(|written| self.running_sessions().contains(session)
            || kuvo_store::now_ms_u64().saturating_sub(written) < 5_000)
    }

    /// Whether `session`'s agent has yet to deal with something the user wrote: after `at` (ms), or
    /// into the turn it had on then. Kept in a turn a restart cut short, it's told again soon.
    pub async fn hears_you(&self, session: &str, at: u64) -> bool {
        let Some(source) = self.agent_source() else { return false };
        let written = unheard_since(&source.recent(session, READ).await.unwrap_or_default(), at);
        written.is_some_and(|written| self.running_sessions().contains(session)
            || kuvo_store::now_ms_u64().saturating_sub(written) < 10 * 60_000)
    }

}

#[cfg(test)]
mod tests {
    use serde_json::json;

    #[test]
    fn what_the_user_wrote_is_unread_until_its_turn_ends() {
        let wrote = |at: u64, delivery: &str| json!({ "type": "user", "text": "Fridays, please", "delivery": delivery, "time": { "created": at } });
        let (step, idle) = (json!({ "type": "assistant" }), json!({ "type": "idle" }));
        let note = json!({ "type": "user", "text": "Done.", "metadata": { "kuvo": { "note": { "from": "Digest" } } }, "time": { "created": 50 } });
        assert_eq!(super::unread_since(&[step.clone(), wrote(40, "steer"), step.clone(), wrote(10, "steer")], 20), Some(40));
        assert_eq!(super::unread_since(&[wrote(40, "queue"), step.clone()], 20), Some(40), "it waits its turn");
        assert_eq!(super::unread_since(&[step.clone(), wrote(10, "steer")], 20), None, "written before it was proposed");
        assert_eq!(super::unread_since(&[idle, step.clone(), wrote(40, "steer")], 20), None, "read, and nothing came of it");
        assert_eq!(super::unread_since(&[note, step], 20), None, "news isn't the user's");
    }

    #[test]
    fn what_the_user_wrote_into_a_turn_is_unheard_until_it_ends() {
        let wrote = |id: &str, at: u64| json!({ "type": "user", "id": id, "text": "Don’t announce it", "delivery": "steer", "time": { "created": at } });
        let grant = json!({ "type": "user", "id": "msg_grant", "metadata": { "kuvo": { "groupChatGrant": {} } }, "time": { "created": 5 } });
        let (step, idle) = (json!({ "type": "assistant" }), json!({ "type": "idle" }));
        assert_eq!(super::unheard_since(&[step.clone(), wrote("msg_1", 10), grant.clone(), idle.clone()], 20), Some(10), "just before the finish");
        assert_eq!(super::unheard_since(&[step.clone(), wrote("msg_1", 10), idle.clone()], 20), None, "it began the turn that finished");
        assert_eq!(super::unheard_since(&[step.clone(), wrote("msg_1", 30), idle.clone()], 20), Some(30), "written since");
        assert_eq!(super::unheard_since(&[idle, wrote("msg_1", 30), grant], 20), None, "dealt with");
    }
}
