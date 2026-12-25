//! An answer a member wrote that never reached the chat, told apart from one who said nothing. The
//! member's own transcript has it: its call of group_chat_say that ended in an error.
use super::*;
use serde_json::Value;

/// Opens Kuvo's words where it couldn't take an answer, which says nothing against the answer. A
/// call refused by a block, a permission or the chat's rules never has them.
const KEPT: &str = "Your answer isn’t in the group chat: ";
/// Why, as everyone in the chat reads it.
pub(crate) const WHOSE: &str = "Kuvo couldn’t confirm whose answer it is.";
pub(crate) const AWAY: &str = "Kuvo couldn’t reach the group chat.";
const CHANGED: &str = "The chat changed at that moment.";
/// The most of an answer the leader is given.
const MOST: usize = 24 * 1024;

/// What the agent hears where Kuvo couldn't take its call of `name`. `more`: for the agent alone.
pub(crate) fn not_taken(name: &str, why: &str, more: &str) -> String {
    if name == "group_chat_say" { format!("{KEPT}{why} {more}") } else { more.into() }
}

/// The same for what the group chat answered: a refusal stays the refusal it is.
pub(crate) fn error(name: &str, error: &GroupChatError) -> String {
    let more = error.to_string();
    match error {
        GroupChatError::Refused(_) | GroupChatError::Json(_) | GroupChatError::Missing => more,
        GroupChatError::Conflict => not_taken(name, CHANGED, &more),
        GroupChatError::NoTurn => not_taken(name, WHOSE, &more),
        _ => not_taken(name, AWAY, &more),
    }
}

/// The words of a step's group_chat_say, however the step names it: only Kuvo's own error decides
/// whether they're passed on.
fn words(step: &Value) -> Option<&str> {
    let (name, input) = (step["name"].as_str()?, &step["state"]["input"]);
    if name.ends_with("group_chat_say") {
        return input["text"].as_str();
    }
    let runs = input["name"].as_str().filter(|_| name.ends_with(kuvo_store::own_tools::CALL))?;
    (kuvo_store::own_tools::bare(runs) == "group_chat_say").then(|| input["arguments"]["text"].as_str())?
}

/// What the turn with these `rows` (oldest first) last tried to say and couldn't.
pub(super) fn of_turn<'a>(rows: impl IntoIterator<Item = &'a Value>) -> Option<Unposted> {
    let steps = rows.into_iter().flat_map(|row| row["content"].as_array().into_iter().flatten()).filter(|step| step["type"] == "tool");
    let (step, text) = steps.filter_map(|step| Some((step, words(step)?))).last()?;
    // (Some agents call a step done though its tool answered with an error, and some quote it.)
    let mut state = step["state"].clone();
    state.as_object_mut()?.remove("input");
    let said = state.to_string().replace("\\u2019", "’").replace('\'', "’");
    if let Some((_, why)) = said.split_once(KEPT) {
        let why = [WHOSE, AWAY, CHANGED].into_iter().find(|known| why.starts_with(known)).unwrap_or(AWAY);
        let end = (0..=MOST.min(text.len())).rev().find(|at| text.is_char_boundary(*at))?;
        return Some(Unposted { why: why.into(), text: Some(text[..end].into()) });
    }
    if state["status"] != "error" {
        return None;
    }
    let why = if said.contains("permissions don’t allow") { "Its permissions don’t allow it." } else { "The call was refused." };
    Some(Unposted { why: why.into(), text: None })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn step(name: &str, input: Value, error: Option<&str>) -> Value {
        let state = match error {
            Some(message) => json!({"status":"error","input":input,"error":{"type":"tool","message":message}}),
            None => json!({"status":"completed","input":input}),
        };
        json!({"type":"assistant","content":[{"type":"tool","name":name,"state":state}]})
    }

    #[test]
    fn an_answer_kuvo_couldnt_take_is_kept_and_a_refused_one_isnt() {
        let say = json!({"text":"Ready."});
        let lost = not_taken("group_chat_say", WHOSE, "No step of yours is making that call.");
        let kept = Some(Unposted { why: WHOSE.into(), text: Some("Ready.".into()) });
        assert_eq!(of_turn([&step("kuvo_group_chat_say", say.clone(), Some(&lost))]), kept);
        // Whatever the agent's step calls the tool.
        let through = json!({"name":"group_chat_say","arguments":say});
        assert_eq!(of_turn([&step("mcp_new_name_call_tool", through, Some(&format!("Error: {lost}")))]), kept);
        for (said, why) in [
            ("The conversation's permissions don't allow group_chat_say.", "Its permissions don’t allow it."),
            ("The user declined this.", "The call was refused."),
            // The chat's own rules, which say no to it.
            (&error("group_chat_say", &GroupChatError::Refused("It isn't your turn.".into())), "The call was refused."),
        ] {
            assert_eq!(of_turn([&step("kuvo_group_chat_say", say.clone(), Some(said))]), Some(Unposted { why: why.into(), text: None }));
        }
        // It got through in the end, or it never tried.
        let (failed, posted) = (step("kuvo_group_chat_say", say.clone(), Some(&lost)), step("kuvo_group_chat_say", say, None));
        assert_eq!(of_turn([&failed, &posted]), None);
        assert_eq!(of_turn([&step("read", json!({"path":"a"}), Some("No such file"))]), None);
        let done = json!({"type":"assistant","content":[{"type":"tool","name":"kuvo_group_chat_say","state":{"status":"completed","input":{"text":"Ready."},"content":[{"type":"text","text":lost}]}}]});
        assert_eq!(of_turn([&done]), kept);
        assert_eq!(not_taken("group_chat_read", WHOSE, "Why."), "Why.");
    }
}
