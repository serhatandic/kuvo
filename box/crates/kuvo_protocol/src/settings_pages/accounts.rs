//! What Settings › Accounts says of a coding agent's program update, from what the box keeps of it
//! (an account's `metadata.programUpdate`).

use serde_json::{Value, json};

/// Why a program's update failed, as the person can be told: the reason the updater gave in Kuvo's
/// own words (`programUpdate.reason`), never its `message`, which can hold what the program printed.
/// A box from before it said one, or one that isn't a line of words, leaves the notice plain.
fn failure_reason(update: &Value) -> Option<&str> {
    let reason = update["reason"].as_str()?.trim();
    (!reason.is_empty() && !reason.contains(['\n', '\r'])).then_some(reason)
}

/// The row's notice once `name`'s update failed: "Couldn’t update {name}", then its reason on a line
/// of its own where the box gave one. None while it hasn't failed.
pub fn update_failed_notice(name: &str, update: &Value) -> Option<Value> {
    if update["state"] != "failed" {
        return None;
    }
    let words = match failure_reason(update) {
        Some(reason) => format!("Couldn’t update {name}\n{reason}"),
        None => format!("Couldn’t update {name}"),
    };
    Some(json!({ "words": words, "tone": "warning" }))
}
