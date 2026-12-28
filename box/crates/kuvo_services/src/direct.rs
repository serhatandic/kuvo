//! When an undoable proposal can go straight to its line in the conversation.
//! Only Kuvo's own turn and authorship records count. A quote is evidence of
//! where the words came from, not a way to infer their meaning.

use std::path::Path;

use kuvo_agents::permissions::{Decision, NOT_ALLOWED, Resources};
use kuvo_engine::Engine;
use kuvo_store::{bot_turns, message_origin, own_tools, session_rules::Approval};
use serde_json::Value;

/// Refuse a Never, keep the card on Ask or doubt. Only the tool's reversible
/// operations may use a yes. The quote stays on the computer with the chat.
pub async fn check(
    engine: &Engine, home: &Path, mac: bool, session: &str, data: &Value,
    tool: &str, user_request: Option<&str>,
) -> Result<bool, String> {
    Ok(request(engine, home, mac, session, data, tool, user_request).await?.is_some())
}

/// The id of the person's message, also stable across retries of a tool call.
pub async fn request(
    engine: &Engine, home: &Path, mac: bool, session: &str, data: &Value,
    tool: &str, user_request: Option<&str>,
) -> Result<Option<String>, String> {
    if data["id"] != session || data["parentID"].is_string() || data["metadata"]["kuvo"]["engineFor"].is_string() {
        return Ok(None);
    }
    let (rules, mode) = Resources::for_tool(home, data, mac).await
        .map_err(|_| "Kuvo couldn’t check Settings › Permissions.")?;
    match rules.decision(&own_tools::named(tool), &["*".into()]) {
        Some(Decision::Deny) => return Err(NOT_ALLOWED.into()),
        Some(Decision::Ask) => return Ok(None),
        None => {}
    }
    if mode.now != Approval::FullAccess || mode.pending {
        return Ok(None);
    }
    let Some(quote) = user_request.map(str::trim).filter(|s| !s.is_empty()) else { return Ok(None) };
    let Some(source) = engine.agent_source() else { return Ok(None) };
    let Ok(Some(turn)) = source.current_turn(session).await else { return Ok(None) };
    // A bounded look back through the live turn, including steers that have
    // actually joined it. If its beginning can't be established, ask.
    let Ok(rows) = source.recent(session, 64).await else { return Ok(None) };
    let Some(id) = quoted(&rows, &turn, quote) else { return Ok(None) };
    Ok((source.current_turn(session).await.ok().flatten().as_deref() == Some(&turn)).then(|| id.to_owned()))
}

fn quoted<'a>(rows: &'a [Value], turn: &str, quote: &str) -> Option<&'a str> {
    let start = rows.iter().position(|row| row["id"] == turn && row["type"] == "user")?;
    let live = &rows[..=start];
    if live.iter().any(|row| row["type"] == "idle") { return None; }
    let row = live.iter().find(|row| row["type"] == "user")?;
    let marks = &row["metadata"]["kuvo"];
    // Match the whole message. A substring could leave out a “don't”, or
    // match a fragment of a completely different instruction.
    if !bot_turns::yours(row) || message_origin::persons_mark(row.get("metadata")) != Some(true)
        || marks["steerPending"] == true || marks["withNext"] == true || marks["goesOn"] == true
        || ["notice", "note", "questionAnswer", "proposal", "wake", "groupChatGrant", "groupChatTask", "groupResult"]
            .iter().any(|key| !marks[*key].is_null())
        || row["text"].as_str()?.trim() != quote
    {
        return None;
    }
    row["id"].as_str().filter(|id| !id.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_the_last_message_the_person_gave_this_turn_counts() {
        let ask = "Save that as a skill";
        let row = json!({"id":"msg_1","type":"user","text":ask,"metadata":{"kuvo":{"person":true}}});
        let mut steer = row.clone();
        steer["id"] = json!("msg_2");
        let assistant = json!({"type":"assistant","text":"Make a bot"});
        let rows = [assistant, row.clone()];
        assert_eq!(quoted(&rows, "msg_1", ask), Some("msg_1"));
        assert_eq!(quoted(&rows, "msg_1", "Make a bot"), None);
        assert_eq!(quoted(&rows, "msg_1", "a skill"), None);
        assert_eq!(quoted(&rows, "msg_old", ask), None);
        assert_eq!(quoted(&[steer.clone(), row.clone()], "msg_1", ask), Some("msg_2"));
        assert_eq!(quoted(&[steer.clone(), json!({"type":"idle"}), row.clone()], "msg_1", ask), None);
        for marks in [
            json!({}), json!({"person":false}), json!({"person":true,"note":{}}),
            json!({"person":true,"wake":{}}), json!({"person":true,"questionAnswer":{}}),
            json!({"person":true,"steerPending":true}), json!({"person":true,"goesOn":true}),
        ] {
            steer["metadata"]["kuvo"] = marks;
            assert_eq!(quoted(&[steer.clone(), row.clone()], "msg_1", ask), None);
        }
        steer["metadata"] = row["metadata"].clone();
        steer["delivery"] = json!("queue");
        assert_eq!(quoted(&[steer, row], "msg_1", ask), None);
    }
}
