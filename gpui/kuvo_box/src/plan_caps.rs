//! A bot's or session's own caps (PROTOCOL.md "User-set usage caps"): the share of a plan's
//! 5-hour and weekly limits at which its box holds the next turn, typed as a percentage. Empty
//! follows Settings › Usage; the box reads what's typed and says why where it can't.

use serde::Deserialize;
use serde_json::{Value, json};

use crate::client::BoxClient;
use crate::error::Result;
use crate::transport::Request;

/// The feature a box advertises once it holds turns at caps.
pub const FEATURE: &str = "usage.pause-caps";

/// One conversation's caps, as its box says them (`data.conversationCaps`).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ConversationCaps {
    /// The bot or session they're for.
    pub id: String,
    /// One row a window: 5 hours, then the week.
    pub rows: Vec<CapRow>,
    /// The version they were read at, sent back with a change.
    #[serde(default)]
    pub based: Value,
    /// `true`, or why they can't be changed from here (`{why}`).
    #[serde(default)]
    pub can: Value,
    /// Whose they are where one is its own ("This bot’s own"); none where both follow Settings.
    #[serde(default)]
    pub own: Option<String>,
    /// The action that makes both follow Settings again ("Follow Settings"), where one is its own.
    #[serde(default)]
    pub follow: Option<String>,
    /// What else can pause it, under the rows.
    #[serde(default)]
    pub note: Option<String>,
}

/// One window's cap: its title, what's typed (empty: it follows Settings) and what an empty field
/// follows ("80% · Settings").
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct CapRow {
    pub id: String,
    /// `session` (5 hours) or `weekly`.
    pub window: String,
    pub title: String,
    #[serde(default)]
    pub value: String,
    #[serde(default)]
    pub placeholder: String,
}

impl ConversationCaps {
    /// Why they can't be changed here (on a computer that isn't the main one), in its words.
    pub fn why_not(&self) -> Option<String> {
        match &self.can {
            Value::Bool(true) => None,
            Value::Object(why) => Some(why.get("why").and_then(Value::as_str).unwrap_or("These can’t be changed from here.").to_owned()),
            _ => Some("These can’t be changed from here.".to_owned()),
        }
    }
}

fn route(conversation: &str) -> String {
    format!("kuvo/agents/api/kuvo/usage/settings?conversation={conversation}")
}

fn caps(answer: Value) -> Result<ConversationCaps> {
    let caps = answer.get("data").and_then(|data| data.get("conversationCaps")).cloned().unwrap_or(Value::Null);
    serde_json::from_value(caps).map_err(|error| crate::Error::BadAnswer(format!("conversation caps: {error}")))
}

impl BoxClient {
    /// `conversation`'s own caps (a bot's by its bot id, so they outlast its sessions); none from
    /// a box that doesn't hold turns at caps.
    pub fn conversation_caps(&self, conversation: &str) -> Result<Option<ConversationCaps>> {
        if !self.has_feature(FEATURE)? {
            return Ok(None);
        }
        caps(self.get(&route(conversation))?).map(Some)
    }

    /// One window's cap as typed ("65", "65%", "off"; empty follows Settings), from the version
    /// read: the caps as they are now, or the box's refusal in its words.
    pub fn type_conversation_cap(&self, conversation: &str, window: &str, typed: &str, based: &Value) -> Result<ConversationCaps> {
        let request = Request { method: "PUT".into(), path: route(conversation), headers: Vec::new(), body: Some(json!({ "window": window, "value": typed, "based": based })) };
        caps(self.value(&request)?)
    }

    /// Both windows follow Settings again.
    pub fn follow_settings_caps(&self, conversation: &str, based: &Value) -> Result<ConversationCaps> {
        let request = Request { method: "PUT".into(), path: route(conversation), headers: Vec::new(), body: Some(json!({ "follow": true, "based": based })) };
        caps(self.value(&request)?)
    }
}
