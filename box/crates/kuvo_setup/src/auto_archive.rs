//! Shared, independently versioned session archive preferences.
use serde_json::Value;

pub const DAYS: &str = "autoArchiveDays";
pub const MERGED: &str = "autoArchiveMerged";

pub fn checked(key: &str, value: &Value) -> Option<Value> {
    match key {
        DAYS if value.is_null() || matches!(value.as_u64(), Some(7 | 14 | 30 | 90)) => Some(value.clone()),
        MERGED if value.is_boolean() => Some(value.clone()),
        _ => None,
    }
}
