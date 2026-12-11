//! A box's settings, as each computer keeps its own (PROTOCOL.md): its engine's settings document
//! (`kuvo/config`, changed a path at a time), its browser's settings (`kuvo/browser/settings`), and
//! the usage panel's settings shared by your computers, the usage notices among them
//! (`kuvo/agents/api/kuvo/usage/settings`). This reads and changes them; the box decides what each
//! means.

use serde::Deserialize;
use serde_json::{Value, json};

use crate::client::BoxClient;
use crate::error::Result;
use crate::transport::Request;

fn with_method(method: &str, path: impl Into<String>, body: Value) -> Request {
    Request { method: method.into(), path: path.into(), headers: Vec::new(), body: Some(body) }
}

// MARK: The engine's settings

/// The engine's settings document as the box serves it, read by path.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Config(pub Value);

impl Config {
    /// The value at `path` (`["agents", "title", "model"]`), if set.
    pub fn at(&self, path: &[&str]) -> Option<&Value> {
        path.iter().try_fold(&self.0, |value, key| value.get(key))
    }

    /// A model it names at `path` (`provider/model`), if set.
    pub fn model_at(&self, path: &[&str]) -> Option<String> {
        self.at(path).and_then(Value::as_str).map(str::to_owned)
    }
}

// MARK: The browser

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct SearchEngine {
    pub id: String,
    pub title: String,
}

/// This computer's browser's settings.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct BrowserSettings {
    #[serde(rename = "searchEngine")]
    pub search_engine: String,
    #[serde(default, rename = "searchEngines")]
    pub search_engines: Vec<SearchEngine>,
    #[serde(default, rename = "tidiesAgentTabs")]
    pub tidies_agent_tabs: bool,
    #[serde(default, rename = "offersToSave")]
    pub offers_to_save: bool,
    /// Sites it never offers to save a sign-in for.
    #[serde(default)]
    pub never: Vec<String>,
}

// MARK: Usage settings

/// Which usage notices are on, as your computers share them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, serde::Serialize)]
pub struct UsageNotices {
    #[serde(default, rename = "underTenPercent")]
    pub under_ten_percent: bool,
    #[serde(default, rename = "healthyToClose")]
    pub healthy_to_close: bool,
    #[serde(default, rename = "closeToRunningOut")]
    pub close_to_running_out: bool,
}

/// A provider whose usage notices can't be sent, in the box's words.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct NoticeAvailability {
    pub provider: String,
    #[serde(default)]
    pub available: bool,
    #[serde(default)]
    pub message: String,
}

/// The usage settings this app draws: the notices, the version they're changed from, and the
/// providers that can't send them.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct UsageSettings {
    pub notices: UsageNotices,
    /// Archive a session after this many days without activity (7, 14, 30 or 90); none: off.
    pub auto_archive_days: Option<u32>,
    /// Archive a session once its pull request is merged.
    pub auto_archive_merged: bool,
    /// The notices part's version (`None`: never set), sent back as what a change is based on.
    pub version: Option<String>,
    pub unavailable: Vec<NoticeAvailability>,
}

/// The anonymous usage switch as a computer has it (`kuvo/analytics`): as you set it for all your
/// computers, and whether this one sends now (where not, `why`).
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Analytics {
    pub enabled: bool,
    #[serde(default)]
    pub sending: bool,
    #[serde(default)]
    pub why: Option<String>,
    /// False while the switch is this computer's alone (outside a setup, or before the setup's
    /// value reaches it).
    #[serde(default)]
    pub setup_wide: bool,
    /// Whether the app shows the first-launch note now, as the box decides it (`noteDue`): once
    /// COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
    /// for the setup, and only where something would be sent. An older box doesn't say: no note.
    #[serde(default)]
    pub note_due: bool,
    /// The published list of everything sent, as the box gives its address: the note's link.
    #[serde(default)]
    pub list: Option<String>,
    /// The note's words and how long it stays while looked at (none from a box that doesn't say
    /// them: then there's no note).
    #[serde(default)]
    pub note: Option<UsageNote>,
}

/// The first-launch usage note's words, as the box says them (`note` in `kuvo/analytics`).
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageNote {
    pub title: String,
    pub words: String,
    /// The link's words (to `list`).
    pub more: String,
    /// The primary choice's words, which close it with sharing on (none from a box that doesn't
    /// say them: no such button, the close does the same).
    #[serde(default)]
    pub keep_on: Option<String>,
    pub turn_off: String,
    /// How long it stays, counted only while it's looked at, before it closes by itself.
    pub closes_after_ms: u64,
}

impl BoxClient {
    /// The anonymous usage switch.
    pub fn analytics(&self) -> Result<Analytics> {
        self.get("kuvo/analytics")
    }

    /// Turns anonymous usage on or off for all your computers: answered as it stands then.
    pub fn set_analytics(&self, enabled: bool) -> Result<Analytics> {
        self.value(&with_method("PUT", "kuvo/analytics", json!({ "enabled": enabled })))
    }

    /// The first-launch note was shown (and, where `turn_off`, you turned sharing off in it):
    /// answered as it stands then.
    pub fn note_shown(&self, turn_off: bool) -> Result<Analytics> {
        let body = if turn_off { json!({ "enabled": false, "noted": true }) } else { json!({ "noted": true }) };
        self.value(&with_method("PUT", "kuvo/analytics", body))
    }

    /// The app's own events (`update_now_shown`, `notification_acted`), sent through this box,
    /// which takes only those on the published list (docs/telemetry.md).
    pub fn app_events(&self, events: Value) -> Result<Value> {
        self.value(&with_method("POST", "kuvo/analytics/events", json!({ "events": events })))
    }

    /// The engine's settings document.
    pub fn config(&self) -> Result<Config> {
        self.get::<Value>("kuvo/config").map(Config)
    }

    /// Sets one value at `path` (`None` removes it), from what was read there (`was`), so one
    /// changed meanwhile is refused (409) rather than overwritten. Answers the whole document.
    pub fn set_config(&self, path: &[&str], value: Option<&str>, was: Option<&str>) -> Result<Config> {
        let change = json!({ "path": path, "value": value, "was": was });
        self.value::<Value>(&with_method("PATCH", "kuvo/config", json!({ "changes": [change] }))).map(Config)
    }

    /// Changes some of the browser's settings (`{"searchEngine": "kagi"}`), answered whole.
    pub fn set_browser_settings(&self, changes: Value) -> Result<BrowserSettings> {
        self.value(&with_method("PATCH", "kuvo/browser/settings", changes))
    }

    pub fn usage_settings(&self) -> Result<UsageSettings> {
        let answer: Value = self.get("kuvo/agents/api/kuvo/usage/settings")?;
        Ok(usage_settings(&answer))
    }

    /// Sets after how many days without activity sessions are archived by themselves (`None`: they
    /// aren't), for all your computers: answered as it stands then.
    pub fn set_auto_archive_days(&self, days: Option<u32>) -> Result<UsageSettings> {
        let answer: Value = self.value(&with_method("PUT", "kuvo/agents/api/kuvo/usage/settings", json!({ "autoArchiveDays": days })))?;
        Ok(usage_settings(&answer))
    }

    /// Sets whether a session is archived by itself once its pull request is merged.
    pub fn set_auto_archive_merged(&self, on: bool) -> Result<UsageSettings> {
        let answer: Value = self.value(&with_method("PUT", "kuvo/agents/api/kuvo/usage/settings", json!({ "autoArchiveMerged": on })))?;
        Ok(usage_settings(&answer))
    }

    /// Turns the usage notices on and off, as one part, from the version read.
    pub fn set_usage_notices(&self, notices: UsageNotices, based: Option<&str>) -> Result<UsageSettings> {
        let body = json!({ "notifications": notices, "based": { "notifications": based } });
        let answer: Value = self.value(&with_method("PUT", "kuvo/agents/api/kuvo/usage/settings", body))?;
        Ok(usage_settings(&answer))
    }
}

fn usage_settings(answer: &Value) -> UsageSettings {
    let data = answer.get("data").unwrap_or(answer);
    let notices = data.pointer("/settings/notifications").and_then(|part| serde_json::from_value(part.clone()).ok()).unwrap_or_default();
    let version = data.pointer("/versions/notifications").and_then(Value::as_str).map(str::to_owned);
    let unavailable = data
        .get("notificationAvailability")
        .and_then(Value::as_array)
        .map(|list| list.iter().filter_map(|item| serde_json::from_value::<NoticeAvailability>(item.clone()).ok()).filter(|item| !item.available).collect())
        .unwrap_or_default();
    let auto_archive_days = data.pointer("/settings/autoArchiveDays").and_then(Value::as_u64).map(|days| days as u32);
    let auto_archive_merged = data.pointer("/settings/autoArchiveMerged").and_then(Value::as_bool).unwrap_or(false);
    UsageSettings { notices, auto_archive_days, auto_archive_merged, version, unavailable }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_settings_read_the_archive_choices_off_by_default() {
        let read = usage_settings(&json!({ "data": { "settings": { "autoArchiveDays": 30, "autoArchiveMerged": true }, "versions": {} } }));
        assert_eq!((read.auto_archive_days, read.auto_archive_merged), (Some(30), true));
        let never_set = usage_settings(&json!({ "data": { "settings": {}, "versions": {} } }));
        assert_eq!((never_set.auto_archive_days, never_set.auto_archive_merged), (None, false));
        let off = usage_settings(&json!({ "data": { "settings": { "autoArchiveDays": null }, "versions": {} } }));
        assert_eq!(off.auto_archive_days, None);
    }

    #[test]
    fn usage_settings_read_the_notices_part_and_its_version() {
        let read = usage_settings(&json!({ "data": { "settings": { "notifications": { "underTenPercent": true } }, "versions": { "notifications": "3/mac" }, "notificationAvailability": [{ "provider": "devin", "available": false, "message": "Devin doesn’t say its limits." }] } }));
        assert!(read.notices.under_ten_percent && !read.notices.close_to_running_out);
        assert_eq!(read.version.as_deref(), Some("3/mac"));
        assert_eq!(read.unavailable.len(), 1);
        let never_set = usage_settings(&json!({ "data": { "settings": {}, "versions": {} } }));
        assert_eq!(never_set, UsageSettings::default());
    }

    #[test]
    fn a_config_is_read_by_path() {
        let config = Config(json!({ "model": "anthropic/claude-sonnet-4-5", "agents": { "title": { "model": "openai/gpt-5-mini" } } }));
        assert_eq!(config.model_at(&["agents", "title", "model"]).as_deref(), Some("openai/gpt-5-mini"));
        assert_eq!(config.model_at(&["subagent_model"]), None);
    }
}
