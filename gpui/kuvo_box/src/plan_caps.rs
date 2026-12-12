//! A bot's or session's own caps (PROTOCOL.md "User-set usage caps"): the share of a plan's
//! 5-hour and weekly limits at which its box holds the next turn, typed as a percentage, over how
//! much of each is used now. Empty follows Settings › Usage; the box reads what's typed, says why
//! where it can't, and which cap is in force where another is stricter.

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
    /// The action that makes both follow Settings again ("Follow Settings"), where one is its own.
    #[serde(default)]
    pub follow: Option<String>,
}

/// One window's cap: what's typed (empty: it follows Settings), what an empty field follows
/// ("80%"), and the plan's use beside it.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct CapRow {
    pub id: String,
    /// `session` (5 hours) or `weekly`.
    pub window: String,
    /// Its name in a line of its own ("5-hour limit"), and beside its meter ("5 hours").
    pub title: String,
    #[serde(default)]
    pub short: Option<String>,
    #[serde(default)]
    pub value: String,
    #[serde(default)]
    pub placeholder: String,
    /// How much of the window is used; none where no reading is current, which `unread` says.
    #[serde(default)]
    pub meter: Option<CapMeter>,
    /// Why there's no meter ("No current reading").
    #[serde(default)]
    pub unread: Option<String>,
    /// The cap its next turn is held at, whoever set it; none where it's off.
    #[serde(default)]
    pub cap: Option<CapInForce>,
    /// Whose cap that is, in words, where it isn't the one shown in the field.
    #[serde(default)]
    pub stricter: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
pub struct CapMeter {
    /// The share used, 0 to 1.
    pub used: f64,
    /// Close to the cap, or past it.
    #[serde(default)]
    pub near: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct CapInForce {
    pub percent: u8,
    /// The setting it comes from: `own`, `bot`, `default`, `account` or `lead`.
    #[serde(default)]
    pub from: String,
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

/// `conversation`'s caps, as `session` meets them: a bot's are its own, its plan the session's.
fn route(conversation: &str, session: &str) -> String {
    let session = if session == conversation { String::new() } else { format!("&session={session}") };
    format!("kuvo/agents/api/kuvo/usage/settings?conversation={conversation}{session}")
}

fn said(answer: &Value) -> &Value {
    &answer["data"]["conversationCaps"]
}

fn caps(answer: Value) -> Result<ConversationCaps> {
    ConversationCaps::deserialize(said(&answer)).map_err(|error| crate::Error::BadAnswer(format!("conversation caps: {error}")))
}

impl BoxClient {
    /// `conversation`'s own caps (a bot's by its bot id, so they outlast its sessions) over the
    /// plan of `session`; none from a box that doesn't hold turns at caps, or takes none typed.
    pub fn conversation_caps(&self, conversation: &str, session: &str) -> Result<Option<ConversationCaps>> {
        if !self.has_feature(FEATURE)? {
            return Ok(None);
        }
        let answer: Value = self.get(&route(conversation, session))?;
        // COMPAT(2027-03-12): a box from before caps were typed offers a list to pick from, its rows naming no window.
        // Goes when no box that old is supported.
        if said(&answer)["rows"].as_array().is_some_and(|rows| rows.iter().any(|row| !row["window"].is_string())) {
            return Ok(None);
        }
        caps(answer).map(Some)
    }

    /// One window's cap as typed ("65", "65%", "off"; empty follows Settings), from the version
    /// read: the caps as they are now, or the box's refusal in its words.
    pub fn type_conversation_cap(&self, conversation: &str, session: &str, window: &str, typed: &str, based: &Value) -> Result<ConversationCaps> {
        let request = Request { method: "PUT".into(), path: route(conversation, session), headers: Vec::new(), body: Some(json!({ "window": window, "value": typed, "based": based })) };
        caps(self.value(&request)?)
    }

    /// Both windows follow Settings again.
    pub fn follow_settings_caps(&self, conversation: &str, session: &str, based: &Value) -> Result<ConversationCaps> {
        let request = Request { method: "PUT".into(), path: route(conversation, session), headers: Vec::new(), body: Some(json!({ "follow": true, "based": based })) };
        caps(self.value(&request)?)
    }
}
