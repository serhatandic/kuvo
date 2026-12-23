//! COMPAT(2027-03-11): (since 2026-11-30) seats. Before bots answered group chats in their own conversations
//! (#5242), a group gave each bot a seat there: a conversation of its own, marked `kuvo.seat`
//! with the group and bot it was made for. A box makes none now and retires each on its bot's
//! next turn in that group. Until then this is the one place that knows a conversation is one,
//! and what a seat may not do; everything else asks here. Goes once no computer of a setup runs
//! a release with seats.
use serde_json::Value;

/// The conversation note a seat carries, among those that keep a conversation out of lists.
pub const NOTE: &str = "seat";

/// The seat note, given what a conversation's Kuvo notes hold under `NOTE`, if it marks a seat.
pub fn marked(note: Option<&Value>) -> Option<&Value> {
    note.filter(|note| !matches!(note, Value::Null | Value::Bool(false)))
}

/// The seat note in a conversation's `metadata`, if it's a seat.
pub fn note(metadata: &Value) -> Option<&Value> {
    marked(metadata["kuvo"].get(NOTE))
}

/// Whether a conversation's record (its id, `metadata` and the rest) is a seat.
pub fn is(record: &Value) -> bool {
    note(&record["metadata"]).is_some()
}

/// The group a seat was made for, from its note.
pub fn group(note: &Value) -> Option<&str> {
    note["group"].as_str().filter(|group| !group.is_empty())
}

/// The bot a seat was made for, from its note.
pub fn bot(note: &Value) -> Option<&str> {
    note["bot"].as_str()
}

/// Why a seat may not use this tool, for every tool a seat may not use: the work is handed out
/// after a chat's wrap-up, wake-ups belong to conversations, and the user reads the chat.
pub fn refusal(tool: &str) -> Option<&'static str> {
    Some(match tool {
        "send_message" | "start_session" => {
            "Not from a group chat: talk it through here; the work is handed out after the wrap-up."
        }
        "schedule_wake_up" | "watch_for_change" | "list_wake_ups" | "cancel_wake_up" => {
            "Wake-ups and watches aren’t available from a group chat."
        }
        "notify_user" | "user_at_computer" => "In a group chat, say it in the chat: the user reads it there.",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_seat_is_known_by_its_note_and_refused_what_only_a_conversation_of_its_own_does() {
        let seat = json!({"id":"ses_s","metadata":{"kuvo":{"seat":{"group":"grp_a","bot":"bot_a"}}}});
        assert!(is(&seat));
        let found = note(&seat["metadata"]).unwrap();
        assert_eq!((group(found), bot(found)), (Some("grp_a"), Some("bot_a")));
        for own in [
            json!({"id":"ses_o","metadata":{"kuvo":{"bot":"bot_a"}}}),
            json!({"id":"ses_o","metadata":{"kuvo":{"seat":null}}}),
            json!({"id":"ses_o","metadata":{"kuvo":{"seat":false}}}),
            json!({"id":"ses_o"}),
        ] {
            assert!(!is(&own), "{own}");
        }

        for tool in ["send_message", "start_session", "schedule_wake_up", "watch_for_change",
            "list_wake_ups", "cancel_wake_up", "notify_user", "user_at_computer"]
        {
            assert!(refusal(tool).is_some(), "{tool}");
        }
        for tool in ["queue_add", "read_conversation", "list_agents", "set_job"] {
            assert_eq!(refusal(tool), None, "{tool}");
        }
    }
}
