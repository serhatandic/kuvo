//! The activity card's sections: which ones the card over a conversation shows. Kept with the
//! setup's display settings (a unit of `setupUsageDisplay`, `activityCard`), so every computer in
//! the setup shows the same card; a computer with no setup keeps it with its own.
use serde_json::{Map, Value};

/// The unit of the display settings the choice is kept in.
pub const UNIT: &str = "activityCard";

/// Each section's id, in the order the card draws them, and whether it shows before any choice:
/// what's live, and Outputs.
pub const SECTIONS: [(&str, bool); 7] = [
    ("context", true),
    ("wake-ups", true),
    ("outputs", true),
    ("sessions", true),
    ("subagents", true),
    ("side-chats", false),
    ("processes", true),
];

/// The choices in `value` this box knows: a known section's id, shown or not. Anything else is
/// left out; a value that isn't an object isn't a choice.
pub fn checked(value: &Value) -> Option<Value> {
    let chosen = value.as_object()?;
    let known: Map<String, Value> = chosen
        .iter()
        .filter(|(id, shown)| shown.is_boolean() && SECTIONS.iter().any(|(known, _)| known == id))
        .map(|(id, shown)| (id.clone(), shown.clone()))
        .collect();
    Some(Value::Object(known))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_known_sections_with_a_switch_are_kept() {
        assert_eq!(checked(&json!({"outputs": false, "side-chats": true, "gone": true, "sessions": "no"})), Some(json!({"outputs": false, "side-chats": true})));
        assert_eq!(checked(&json!(["outputs"])), None);
    }
}
