//! The activity card's sections: which ones the card over a conversation shows. Kept with the
//! setup's display settings (a unit of `setupUsageDisplay`, `activityCard`), so every computer in
//! the setup shows the same card; a computer with no setup keeps it with its own.
use serde_json::{Map, Value};

/// The unit of the display settings the choice is kept in.
pub const UNIT: &str = "activityCard";

/// Each section's id, in the order the card draws them, and whether it shows before any choice:
/// what's live, and Outputs.
pub const SECTIONS: [(&str, bool); 8] = [
    ("context", true),
    ("wake-ups", true),
    ("outputs", true),
    ("pictures", true),
    ("sessions", true),
    ("subagents", true),
    ("side-chats", false),
    ("processes", true),
];

/// The most sections a choice keeps, and the longest id: room for sections a newer computer
/// knows and this one doesn't yet, kept for it as they came.
const MOST: usize = 32;
const LONGEST: usize = 40;

/// The choices in `value`: each section's id, shown or not. A section this box doesn't know yet
/// (a newer computer's) is kept as it came, so a choice made there takes; anything that isn't a
/// section's switch is left out, and a value that isn't an object isn't a choice.
pub fn checked(value: &Value) -> Option<Value> {
    let chosen = value.as_object()?;
    let section = |id: &str| {
        SECTIONS.iter().any(|(known, _)| *known == id)
            || (id.len() <= LONGEST && !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_lowercase() || byte == b'-'))
    };
    let kept: Map<String, Value> = chosen
        .iter()
        .filter(|(id, shown)| shown.is_boolean() && section(id))
        .take(MOST)
        .map(|(id, shown)| (id.clone(), shown.clone()))
        .collect();
    Some(Value::Object(kept))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_sections_with_a_switch_are_kept() {
        assert_eq!(checked(&json!({"outputs": false, "side-chats": true, "sessions": "no", "Not A Section!": true})), Some(json!({"outputs": false, "side-chats": true})));
        assert_eq!(checked(&json!(["outputs"])), None);
    }

    /// A section a newer computer knows (Pictures, to a box from before it) is kept as it came:
    /// switched off there, it stays off for the whole setup.
    #[test]
    fn a_newer_computers_section_is_kept_as_it_came() {
        assert_eq!(checked(&json!({"outputs": true, "a-newer-section": false})), Some(json!({"outputs": true, "a-newer-section": false})));
    }
}
