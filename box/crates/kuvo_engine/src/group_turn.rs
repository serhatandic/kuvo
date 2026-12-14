//! Which group chat a conversation's turn is for: a bot answers its group chats from its own
//! conversation, and the group's message that began the turn names the group
//! (`metadata.kuvo.news`, or `groupCard` on one a resumed turn marked). What that turn asks you
//! is the group's; what the bot asks in its other work never is.

use serde_json::Value;

use crate::Engine;

/// How many of its latest rows are read for the turn's start.
const READ: u32 = 120;

/// A group chat a turn is for: its id, and its name as its message said it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnGroup {
    pub id: String,
    pub name: Option<String>,
}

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

/// The group chat whose message began the current turn, if it was a group message.
pub fn of_turn(rows: &[Value]) -> Option<TurnGroup> {
    group_of_row(start_row(rows)?)
}

fn group_of_row(row: &Value) -> Option<TurnGroup> {
    let kuvo = &row["metadata"]["kuvo"];
    let card = kuvo["news"].as_array().into_iter().flatten().find(|card| card["group"].is_string());
    let id = card
        .and_then(|card| card["group"].as_str())
        .or(kuvo["groupCard"].as_str())
        .filter(|id| group_id(id))?;
    let name = kuvo["news"].as_array().into_iter().flatten().find_map(|card| card["title"].as_str())
        .map(str::trim).filter(|name| !name.is_empty()).map(str::to_owned);
    Some(TurnGroup { id: id.to_owned(), name })
}

fn group_id(id: &str) -> bool {
    id.strip_prefix("grp_").is_some_and(|tail| {
        !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    })
}

/// What a group chat's ask was answered with, for the one line it leaves in the group: never what
/// was typed, only what was chosen and the item's name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answered {
    /// A Vault item it asked for, given (`always`: from now on).
    Given { item: String, always: bool },
    /// What it asked to do or use, allowed (`always`: from now on).
    Allowed { always: bool },
    /// Told what to do instead.
    Instead,
    /// Not allowed, or put away unanswered.
    Refused,
    /// Its question answered.
    Answered,
}

/// A group chat's ask answered here: the group, the conversation that asked, and with what.
#[derive(Clone, Debug)]
pub struct GroupAnswer {
    pub group: String,
    pub session: String,
    pub answered: Answered,
}

/// Where a group chat's asks answered here are told (the groups, which keep a line of each).
pub trait GroupAnswers: Send + Sync {
    fn answered(&self, answer: GroupAnswer);
}

// A group discussion can propose a split. Only a dispatched task can
// delegate. Keep informational letters from becoming work via another tool.
fn restricts_work(row: &Value) -> bool {
    let marks = &row["metadata"]["kuvo"];
    row["type"] == "user" && (marks["informationOnly"] == true
        || (group_of_row(row).is_some() && marks["groupWork"] != true))
}

impl Engine {
    /// Check all prompts in the bot's active turn, including a message that
    /// arrived during the turn. If we cannot check it, do not delegate.
    pub async fn bot_can_delegate(&self, session: &str) -> bool {
        let Some(source) = self.agent_source() else { return false };
        let Ok(mut rows) = source.recent(session, READ).await else { return false };
        loop {
            for row in &rows {
                if row["type"] == "idle" {
                    return true;
                }
                if restricts_work(row) {
                    return false;
                }
            }
            if rows.len() < READ as usize {
                return true;
            }
            let Some(before) = rows.last().and_then(|row| row["id"].as_str()) else { return false };
            let Ok(Some(earlier)) = source.before(session, before, READ).await else { return false };
            rows = earlier;
        }
    }

    /// Tells `answers` of each group chat's ask answered here, from now on.
    pub fn attach_group_answers(&self, answers: std::sync::Arc<dyn GroupAnswers>) {
        let _ = self.group_answers.set(answers);
    }

    pub(crate) fn group_answered(&self, card: &Value, session: &str, answered: Answered) {
        if let (Some(group), Some(answers)) = (card["group"].as_str(), self.group_answers.get()) {
            answers.answered(GroupAnswer { group: group.to_owned(), session: session.to_owned(), answered });
        }
    }

    /// The exact group prompt in this conversation's active turn, for a tool that marks it.
    pub async fn group_turn_prompt(&self, session: &str) -> Option<Value> {
        let (source, _) = self.agent_session(session).await.ok()??;
        let rows = source.recent(session, READ).await.ok()?;
        let row = start_row(&rows)?;
        group_of_row(row)?;
        Some(row.clone())
    }

    /// The group chat `session`'s current turn is for, as [`of_turn`] reads it there.
    pub async fn turn_group(&self, session: &str) -> Option<TurnGroup> {
        let (source, _) = self.agent_session(session).await.ok()??;
        read_from(source.as_ref(), session).await.ok().flatten()
    }
}

/// For callers that already found the session and need to distinguish a failed read.
pub(crate) async fn read_from(source: &dyn crate::AgentSessionSource, session: &str) -> std::io::Result<Option<TurnGroup>> {
    let rows = source.recent(session, READ).await?;
    Ok(of_turn(&rows))
}

#[cfg(test)]
mod tests {
    use super::of_turn;
    use serde_json::json;

    #[test]
    fn bot_page_only_authorized_work_can_be_handed_on() {
        let discussion = json!({"type":"user","metadata":{"kuvo":{"news":[{"group":"grp_team"}]}}});
        assert!(super::restricts_work(&discussion));
        let work = json!({"type":"user","metadata":{"kuvo":{"groupCard":"grp_team","groupWork":true}}});
        assert!(!super::restricts_work(&work));
        let to = json!({"metadata":{"kuvo":{"startedBy":"ses_parent"}}});
        for waiting in [false, true] {
            for (id, chief, listed, restricted) in [
                ("ses_parent", false, false, false),
                ("ses_lead", false, true, false),
                ("ses_chief", true, false, false),
                ("ses_other", false, false, true),
            ] {
                let letter = crate::LetterText::from_agent("Lead", id, "Approved work source", &to, chief, Some(listed), waiting);
                let row = json!({"type":"user","metadata":letter.metadata});
                assert_eq!(row["metadata"]["kuvo"]["parts"]["mail"]["session"], id);
                assert_eq!(super::restricts_work(&row), restricted);
            }
        }
    }

    #[test]
    fn a_turn_is_its_group_s_only_when_that_group_s_message_began_it() {
        let group = json!({ "type": "user", "metadata": { "kuvo": { "news": [{ "title": "Team", "said": "Go", "group": "grp_team" }] } } });
        let own = json!({ "type": "user", "text": "[Wake-up] Check the build" });
        let queued = json!({ "type": "user", "delivery": "queue", "metadata": { "kuvo": { "news": [{ "group": "grp_other" }] } } });
        let idle = json!({ "type": "idle" });
        let step = json!({ "type": "assistant" });
        let team = |rows: &[serde_json::Value]| of_turn(rows).map(|group| (group.id, group.name));
        assert_eq!(team(&[step.clone(), group.clone(), idle.clone(), own.clone()]), Some(("grp_team".into(), Some("Team".into()))));
        // (A message told on mid-turn doesn't make the turn its sender's.)
        assert_eq!(team(&[own.clone(), step.clone(), group.clone(), idle.clone()]), Some(("grp_team".into(), Some("Team".into()))));
        assert_eq!(of_turn(&[step.clone(), own.clone(), idle.clone(), group.clone()]), None);
        assert_eq!(of_turn(&[queued, step, own, idle]), None);
        let marked = json!({ "type": "user", "metadata": { "kuvo": { "groupCard": "grp_old" } } });
        assert_eq!(team(&[marked]), Some(("grp_old".into(), None)));
    }
}
