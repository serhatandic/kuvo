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

/// The group chat whose message began the turn in `rows` (newest first): its first message since
/// the last turn ended. None for a turn something else began, or one whose start is out of reach.
pub fn of_turn(rows: &[Value]) -> Option<TurnGroup> {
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
    let kuvo = &start?["metadata"]["kuvo"];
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

impl Engine {
    /// Tells `answers` of each group chat's ask answered here, from now on.
    pub fn attach_group_answers(&self, answers: std::sync::Arc<dyn GroupAnswers>) {
        let _ = self.group_answers.set(answers);
    }

    pub(crate) fn group_answered(&self, card: &Value, session: &str, answered: Answered) {
        if let (Some(group), Some(answers)) = (card["group"].as_str(), self.group_answers.get()) {
            answers.answered(GroupAnswer { group: group.to_owned(), session: session.to_owned(), answered });
        }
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
