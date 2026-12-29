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
    Ok(request(engine, home, mac, session, data, tool, user_request, None).await?.is_some())
}

/// The id of the person's message, also stable across retries of a tool call.
pub async fn request(
    engine: &Engine, home: &Path, mac: bool, session: &str, data: &Value,
    tool: &str, user_request: Option<&str>, page: Option<&str>,
) -> Result<Option<String>, String> {
    verify(engine, home, mac, session, data, tool, Evidence::Quote(user_request), page).await
}

/// Only for a bot revising its own starting job. This never counts as
/// user_request for any other action, including a change to another bot.
pub async fn starting_job(
    engine: &Engine, home: &Path, mac: bool, session: &str, data: &Value, tool: &str,
) -> Result<bool, String> {
    if !matches!(tool, "set_job" | "bot_change") { return Ok(false); }
    Ok(verify(engine, home, mac, session, data, tool, Evidence::StartingJob, None).await?.is_some())
}

enum Evidence<'a> {
    Quote(Option<&'a str>),
    StartingJob,
}

async fn verify(
    engine: &Engine, home: &Path, mac: bool, session: &str, data: &Value,
    tool: &str, evidence: Evidence<'_>, page: Option<&str>,
) -> Result<Option<String>, String> {
    if data["id"] != session || data["parentID"].is_string() || data["metadata"]["kuvo"]["engineFor"].is_string() {
        return Ok(None);
    }
    if !allowed(home, data, mac, tool).await? { return Ok(None); }
    let quote = match evidence {
        Evidence::Quote(Some(words)) if !words.trim().is_empty() => Some(words.trim()),
        Evidence::Quote(_) => return Ok(None),
        Evidence::StartingJob => None,
    };
    let Some(source) = engine.agent_source() else { return Ok(None) };
    let Ok(Some(turn)) = source.current_turn(session).await else { return Ok(None) };
    // Includes steers that actually joined this turn. A long turn can
    // span several pages. Require the exact live start even after a resume.
    let Some(rows) = engine.turn_prompts_while(session, accepts(tool, page)).await else { return Ok(None) };
    let id = if let Some(quote) = quote {
        let Some(id) = quoted(&rows, &turn, quote) else { return Ok(None) };
        id
    } else {
        let Some(row) = latest(&rows, &turn) else { return Ok(None) };
        let Some(id) = row["id"].as_str() else { return Ok(None) };
        if written(row).is_none() || !source.starting_job(session, id).await.unwrap_or(false) { return Ok(None); }
        id
    };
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

/// Once a tool may have brought in outside words, don't let this turn
/// leave instructions that agents will act on later without a decision.
fn accepts(tool: &str, page: Option<&str>) -> impl Fn(&Value) -> bool + use<> {
    let lasts = match tool {
        "bot_propose" | "bot_change" | "set_job" | "skill_propose" | "skill_change" => true,
        "settings_change" => page.is_none_or(crate::settings::is_instructions),
        _ => false,
    };
    move |row| !lasts || row["type"] != "assistant" || !row["content"].as_array().into_iter().flatten().any(outside)
}

/// All agents' recorded steps have the same shape. Other servers' tools
/// can have arbitrary names (including just server_tool), so allow known
/// local steps and keep the card on a web search, fetch or unknown step.
/// Never inspect the text of a file, command or result to decide this.
fn outside(part: &Value) -> bool {
    if part["type"] != "tool" { return false; }
    let Some(name) = part["name"].as_str() else { return true };
    if own_tools::tool(name).is_some() {
        let tool = own_tools::bare_tool(name, &part["state"]["input"]);
        return tool.starts_with("browser_") || tool.starts_with("integration_")
            || matches!(tool.as_str(), "call_tool" | "read_conversation" | "group_chat_read");
    }
    let name = name.strip_prefix("functions.").unwrap_or(name).to_ascii_lowercase();
    !matches!(name.as_str(),
        "read" | "write" | "edit" | "multiedit" | "patch" | "apply_patch" | "glob" | "grep" | "list" | "ls"
        | "lints" | "lsp" | "shell" | "bash" | "execute" | "exec_command" | "write_stdin"
        | "skill" | "think" | "plan" | "plan_enter" | "plan_exit" | "todowrite" | "todoread"
        | "question" | "request_user_input" | "request_user_input_async" | "askuserquestion")
}

fn latest<'a>(rows: &'a [Value], turn: &str) -> Option<&'a Value> {
    let start = rows.iter().position(|row| row["id"] == turn && row["type"] == "user")?;
    // A steer updates what the person wants. It can't turn a wake-up,
    // letter or other automatic start into the person's own turn.
    written(&rows[start])?;
    let live = &rows[..=start];
    if live.iter().any(|row| row["type"] == "idle") { return None; }
    live.iter().find(|row| row["type"] == "user")
}

fn quoted<'a>(rows: &'a [Value], turn: &str, quote: &str) -> Option<&'a str> {
    let row = latest(rows, turn)?;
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
    fn a_steer_cannot_make_an_automatic_turn_the_persons() {
        let steer = json!({"id":"second","type":"user","text":"Move this to Studio","metadata":{"kuvo":{"person":true}}});
        for first in ["[Wake-up] Work", "[Message from Mira] Work"] {
            let rows = [steer.clone(), json!({"id":"first","type":"user","text":first,"metadata":{"kuvo":{"person":false}}})];
            assert_eq!(quoted(&rows, "first", "Move this to Studio"), None);
        }
    }

    #[test]
    fn outside_steps_and_opaque_tools_keep_the_card_only_for_lasting_instructions() {
        for (name, input) in [
            ("websearch", json!({})), ("web_fetch", json!({})), ("WebSearch", json!({})),
            ("kuvo_browser_snapshot", json!({})),
            ("mcp__kuvo__call_tool", json!({"name":"browser_navigate"})),
            ("kuvo_integration_call", json!({"integration":"mail"})),
            ("kuvo_integration_mail__search", json!({})), ("mail_search", json!({})),
            ("mcp__calendar__read", json!({})), ("kuvo_read_conversation", json!({})),
            ("tool", json!({})), ("", json!({})),
        ] {
            let row = json!({"type":"assistant","content":[{"type":"text","text":"One moment."},
                {"type":"tool","name":name,"state":{"input":input,"status":"completed"}}]});
            for tool in ["bot_propose", "bot_change", "set_job", "skill_propose", "skill_change"] {
                assert!(!accepts(tool, None)(&row), "{tool} after {name}");
            }
            assert!(!accepts("settings_change", Some(" Instructions "))(&row));
            for page in ["models", "usage", "general"] {
                assert!(accepts("settings_change", Some(page))(&row));
            }
            assert!(accepts("move_session", None)(&row));
            assert!(accepts("service_change", None)(&row));
        }
    }

    #[test]
    fn local_steps_and_a_previous_change_leave_a_short_request_available() {
        let start = json!({"id":"msg_yes","type":"user","text":"yes","metadata":{"kuvo":{"person":true}}});
        for name in ["shell", "functions.exec_command", "read", "grep", "edit", "kuvo_skill_read", "kuvo_bot_propose", "mcp__kuvo__call_tool"] {
            let row = json!({"type":"assistant","content":[{"type":"tool","name":name,
                "state":{"input":{"name":"skill_propose"},"content":[{"text":"websearch"}]}}]});
            assert!(accepts("bot_propose", None)(&row), "{name}");
            assert!(accepts("skill_propose", None)(&row), "{name}");
            assert_eq!(quoted(&[row, start.clone()], "msg_yes", "yes"), Some("msg_yes"));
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
        let note = "Kuvo: You have no job yet.";
        assert_eq!(quoted(&rows, "msg_1", &format!("{ask}\n\n<system-reminder>\n{note}\n</system-reminder>")), None);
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
