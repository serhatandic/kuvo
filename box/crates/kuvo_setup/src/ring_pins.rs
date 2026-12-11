//! The account shown on each agent's usage ring, shared with the other usage preferences.
use serde_json::{Value, json};

use crate::{Error, storage::Files};

pub const UNIT: &str = "ringPins";

pub fn checked(value: &Value) -> Option<Value> {
    let pins = value.as_object()?;
    (pins.len() <= 32 && pins.iter().all(|(agent, row)| {
        !agent.is_empty()
            && agent.len() <= 40
            && agent.bytes().all(|byte| byte.is_ascii_lowercase() || byte == b'-')
            && row.as_str().is_some_and(|row| {
                !row.is_empty() && row.len() <= 200 && !row.chars().any(char::is_control)
            })
    })).then(|| value.clone())
}


pub fn settings_scope_matches(value: &Value, setup: &str) -> bool {
    value.get("setup").filter(|scope| scope.is_null() || scope.is_string())
        .is_none_or(|scope| scope.as_str() == Some(setup))
}

/// Adopt the main computer's accepted local preferences before the first shared pin edit.
pub(crate) fn initial_preferences(files: &Files, setup: &str) -> Result<Option<Value>, Error> {
    let Some(value) = files.read::<Value>("agents/usage/settings.json")? else {
        return Ok(None);
    };
    if !settings_scope_matches(&value, setup) {
        return Ok(None);
    }
    if !value.is_object() || value["kuvo"].as_u64().is_some_and(|version| version > 1) {
        return Err(Error::Invalid("usage settings"));
    }
    let mut units = value["units"].as_object().cloned().unwrap_or_default();
    if !units.contains_key("codexFallback")
        && let Some(fallback) = value["codex"].get("fallback")
        && (fallback.is_string() || fallback.is_null())
    {
        let fallback = if fallback == "" { Value::Null } else { fallback.clone() };
        units.insert("codexFallback".into(), json!({
            "value": fallback, "stamp": {"v": 0, "by": "", "imported": true},
        }));
    }
    let imported = value["imported"] == true;
    Ok((imported || !units.is_empty()).then(|| json!({"units": units, "imported": imported})))
}
