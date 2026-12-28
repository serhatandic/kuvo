//! When an undoable proposal can go straight to its line in the conversation.
//! Only Kuvo's own turn and authorship records count. A quote is evidence of
//! where the words came from, not a way to infer their meaning.

use std::path::Path;

use kuvo_agents::permissions::{Decision, NOT_ALLOWED, Resources};
use kuvo_engine::{Engine, turn_origin};
use kuvo_store::{bot_turns, own_tools, session_rules::Approval};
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
    if !allowed(home, data, mac, tool).await? { return Ok(None); }
    let Some(quote) = user_request.map(str::trim).filter(|s| !s.is_empty()) else { return Ok(None) };
    let Some(source) = engine.agent_source() else { return Ok(None) };
    let Ok(Some(turn)) = source.current_turn(session).await else { return Ok(None) };
    // Includes steers that actually joined this turn. A long turn can
    // span several pages. Require the exact live start even after a resume.
    let Some(rows) = engine.turn_prompts(session).await else { return Ok(None) };
    let Some(id) = asked(&rows, &turn, quote, tool) else { return Ok(None) };
    Ok((source.current_turn(session).await.ok().flatten().as_deref() == Some(&turn)).then(|| id.to_owned()))
}

async fn allowed(home: &Path, data: &Value, mac: bool, tool: &str) -> Result<bool, String> {
    let (rules, mode) = Resources::for_tool(home, data, mac).await
        .map_err(|_| "Kuvo couldn’t check Settings › Permissions.")?;
    match rules.decision(&own_tools::named(tool), &["*".into()]) {
        Some(Decision::Deny) => Err(NOT_ALLOWED.into()),
        Some(Decision::Ask) => Ok(false),
        None => Ok(mode.now == Approval::FullAccess && !mode.pending && mode.applied.is_some()),
    }
}

fn asked<'a>(rows: &'a [Value], turn: &str, quote: &str, tool: &str) -> Option<&'a str> {
    let id = quoted(rows, turn, quote)?;
    // Moving the conversation also ends the work going on here. A steer
    // alone can't move a turn another agent or a wake-up started.
    if tool == "move_session" {
        written(rows.iter().find(|row| row["id"] == turn)?)?;
    }
    Some(id)
}

fn quoted<'a>(rows: &'a [Value], turn: &str, quote: &str) -> Option<&'a str> {
    let start = rows.iter().position(|row| row["id"] == turn && row["type"] == "user")?;
    let live = &rows[..=start];
    if live.iter().any(|row| row["type"] == "idle") { return None; }
    let row = live.iter().find(|row| row["type"] == "user")?;
    // Match the whole message. A substring could leave out a “don't”, or
    // match a fragment of a completely different instruction.
    if written(row)? != quote { return None; }
    row["id"].as_str().filter(|id| !id.is_empty())
}

fn written(row: &Value) -> Option<String> {
    let marks = &row["metadata"]["kuvo"];
    if !bot_turns::yours(row) || marks["steerPending"] == true || marks["withNext"] == true
        || marks["jobStart"] == true || marks["goesOn"] == true || !marks["notice"].is_null() || !marks["proposal"].is_null()
    {
        return None;
    }
    turn_origin::typed(row)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn the_tools_own_ask_and_never_rules_still_apply_in_full_access() {
        let home = tempfile::tempdir().unwrap();
        let folder = home.path();
        std::fs::create_dir_all(folder.join("box")).unwrap();
        std::fs::write(folder.join("box/approval.json"), br#"{"fullAccess":true,"last":"askFirst","since":10}"#).unwrap();
        let mut data = json!({"id":"ses_a","directory":folder,"metadata":{"kuvo":{
            "approval":"fullAccess","applied":"fullAccess"
        }}});
        for tool in ["bot_propose", "set_job", "bot_change", "skill_propose", "skill_change", "service_change", "settings_change", "move_session"] {
            for (effect, result) in [("allow", Ok(true)), ("ask", Ok(false)), ("deny", Err(NOT_ALLOWED.to_string()))] {
                let rules = json!([{"action":own_tools::named(tool),"effect":effect,"resource":"*"}]);
                data["permissions"] = rules.clone();
                data["metadata"]["kuvo"]["held"] = rules;
                assert_eq!(allowed(folder, &data, false, tool).await, result, "{tool} {effect}");
            }
        }
    }

    #[test]
    fn a_move_also_checks_the_first_message_when_a_person_steers() {
        let steer = json!({"id":"second","type":"user","text":"Move this to Studio","metadata":{"kuvo":{"person":true}}});
        for first in ["[Wake-up] Work", "[Message from Mira] Work"] {
            let rows = [steer.clone(), json!({"id":"first","type":"user","text":first,"metadata":{"kuvo":{"person":false}}})];
            assert_eq!(asked(&rows, "first", "Move this to Studio", "move_session"), None);
        }
    }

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
            json!({"person":true,"jobStart":true}), json!({"person":true,"wake":{}}), json!({"person":true,"questionAnswer":{}}),
            json!({"person":true,"steerPending":true}), json!({"person":true,"goesOn":true}),
            json!({"person":true,"parts":{"pasted":[{"start":0,"end":ask.len()}]}}),
        ] {
            steer["metadata"]["kuvo"] = marks;
            assert_eq!(quoted(&[steer.clone(), row.clone()], "msg_1", ask), None);
        }
        steer["metadata"] = row["metadata"].clone();
        steer["delivery"] = json!("queue");
        assert_eq!(quoted(&[steer, row], "msg_1", ask), None);
    }
}
