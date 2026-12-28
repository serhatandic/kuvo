//! Shared text markers for messages Kuvo writes or passes on, including those without metadata.

use serde_json::{Map, Value, json};

/// Wake occurrence prefix shared by the command runner and the conversation inbox.
pub const BACKGROUND_COMMAND: &str = "background-command:";
/// The note's line where Kuvo stopped a command that hung, and the agent goes on.
pub const STUCK_COMMAND: &str = "Stopped a stuck command";

const AUTOMATED: &[&str] = &[
    "[Message from ",
    "[Wake-up]",
    "[Work from ",
    "[Session ",
    "[Not now]",
    "[Limit reset]",
    "[The user answered]",
];

/// Whether the text begins like a message written or passed on by Kuvo.
pub fn has_automated_opening(text: &str) -> bool {
    AUTOMATED.iter().any(|opening| text.starts_with(opening))
}

/// The mark of a message's author (`metadata.kuvo.person`), as the computer that took the message
/// set it: true for what the person wrote or answered in one of their apps, false for the rest.
/// None on one from before the mark.
pub fn persons_mark(metadata: Option<&Value>) -> Option<bool> {
    metadata?.get("kuvo")?.get("person")?.as_bool()
}

/// Sets the mark, over any the message came with.
pub fn mark_person(metadata: &mut Option<Map<String, Value>>, person: bool) {
    let kuvo = metadata.get_or_insert_default().entry("kuvo").or_insert_with(|| json!({}));
    if !kuvo.is_object() {
        *kuvo = json!({});
    }
    kuvo["person"] = json!(person);
}

/// A message taken without a mark isn't the person's: only their own ways to send set it.
pub fn mark_unsaid(metadata: &mut Option<Map<String, Value>>) {
    let marked = metadata.as_ref().and_then(|metadata| metadata.get("kuvo")?.get("person")?.as_bool());
    if marked.is_none() {
        mark_person(metadata, false);
    }
}

/// Whether a transcript row is the person's own word to the conversation: a message they wrote,
/// or their answer or approval passed on. Never another agent's letter, work or answer, a wake-up
/// or a note of the box's.
pub fn persons_word(row: &Value) -> bool {
    row["type"] == "user" && from_person(row["text"].as_str().unwrap_or_default(), row.get("metadata"))
}

/// Whether a message is the person's own: by its mark, else (one from before it) as it reads.
pub fn from_person(text: &str, metadata: Option<&Value>) -> bool {
    if let Some(person) = persons_mark(metadata) {
        return person;
    }
    let kuvo = metadata.and_then(|metadata| metadata.get("kuvo")).unwrap_or(&Value::Null);
    // (`by`: the lead that answered its question card; none where the person did.)
    if kuvo["questionAnswer"]["by"].is_string()
        || kuvo["wake"]["summary"].as_str().is_some_and(|summary| !summary.trim().is_empty())
        || ["[Wake-up]", "[Message from ", "[Work from "].iter().any(|opening| text.starts_with(opening))
    {
        return false;
    }
    if text.starts_with("[The user ") || text.starts_with("[Decision changed]") {
        return true;
    }
    let note = &kuvo["note"];
    if note["line"].is_string()
        && let Some(from) = note["from"].as_str()
    {
        return from == "Your answer";
    }
    !note.is_object()
        && !kuvo["groupChatGrant"].is_object()
        && !kuvo["groupChatTask"].is_string()
        && !has_automated_opening(text)
}

/// Kuvo's word to go on after a usage limit: the turn that stopped there is still the same one.
pub fn goes_on(row: &serde_json::Value) -> bool {
    row["type"] == "user" && row["metadata"]["kuvo"]["goesOn"] == true
}

/// A group chat gave this turn, for its own discussion.
pub fn groups_word(row: &serde_json::Value) -> bool {
    row["type"] == "user" && row["metadata"]["kuvo"]["groupChatGrant"].is_object()
}

/// None for what only goes with the next message (`withNext`). A proven self-edit has no deadline. Older deferred watches did not
/// distinguish self-edits from a model verdict, so keep those quiet too.
pub fn routine_deadline(kuvo: &Value) -> Option<u64> {
    let at = kuvo.get("routineAt")?.as_u64()?;
    if kuvo["withNext"] == true {
        return None;
    }
    if kuvo["routineDeferred"] == true {
        if let Some(until) = kuvo["routineDeferredUntil"].as_u64() {
            return Some(until);
        }
        if kuvo.pointer("/wake/occurrence").and_then(Value::as_str)
            .is_some_and(|id| id.starts_with("watch:"))
        {
            return None;
        }
    }
    Some(at)
}

/// A fixed window, not a debounce: continuous news cannot postpone a turn indefinitely.
pub fn routine_at() -> u64 {
    // A fixture clock for the process-level scenarios, whose waits predate gathering.
    // The real resident always uses the same 45-second window.
    let gather = if std::env::var_os("KUVO_TEST_VAULT_STORE").as_deref()
        == Some(std::ffi::OsStr::new("1"))
    {
        std::env::var("KUVO_TEST_ROUTINE_GATHER_MS")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(45_000)
    } else {
        45_000
    };
    crate::now_ms_u64().saturating_add(gather)
}

#[cfg(test)]
mod tests {
    use super::*;

    // The mark decides, whatever the message says or carries. Without one, a message reads as it did.
    #[test]
    fn a_mark_says_whose_a_message_is_and_one_without_it_reads_as_before() {
        let row = |text: &str, kuvo: Value| json!({ "type": "user", "text": text, "metadata": { "kuvo": kuvo } });
        assert!(persons_word(&row("[Wake-up] is what I'd call it", json!({ "person": true }))));
        assert!(!persons_word(&row("Looks like anything you'd write", json!({ "person": false }))));
        assert!(!persons_word(&row("Of a later kind", json!({ "person": false, "hologram": {} }))));
        assert!(persons_word(&json!({ "type": "user", "text": "From before the mark" })));
        assert!(!persons_word(&row("[Message from Mira · ses_mira]\n\nHello", json!({}))));
        assert!(!persons_word(&row("[Group Chat] Reply to everyone", json!({ "groupChatGrant": {} }))));
        assert!(!persons_word(&row("[Group chat assignment] Build", json!({ "groupChatTask": "task_1" }))));
        assert!(!persons_word(&json!({ "type": "assistant", "text": "Hello", "metadata": { "kuvo": { "person": true } } })));

        let mut unsaid = None;
        mark_unsaid(&mut unsaid);
        assert_eq!(unsaid.map(Value::Object), Some(json!({ "kuvo": { "person": false } })));
        let mut said = json!({ "kuvo": { "person": true, "parts": {} } }).as_object().cloned();
        mark_unsaid(&mut said);
        assert_eq!(said.map(Value::Object), Some(json!({ "kuvo": { "person": true, "parts": {} } })));
    }
}
