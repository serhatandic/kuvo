//! Each explicit delivery choice is an independent setup edit. The old
//! notifications switches are never converted into these fields.
use serde::Deserialize;
use serde_json::Value;

pub const UNDER_TEN: &str = "underTenPercent";
pub const CLOSE: &str = "healthyToClose";
pub const RUNNING_OUT: &str = "closeToRunningOut";

pub fn is_field(key: &str) -> bool {
    matches!(key, UNDER_TEN | CLOSE | RUNNING_OUT)
}

/// The same wire values as the app's notification picker.
#[derive(Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Delivery {
    Never,
    InKuvo,
    Background,
}

impl Delivery {
    pub fn read(value: &Value) -> Option<Self> {
        Self::deserialize(value).ok()
    }
}
