//! Looking for new models and agent versions because a person asked (`kuvo/models/look`): how the
//! line under each list of models stands, in its box's words.

use std::collections::HashMap;

use serde::Deserialize;
use serde_json::json;

use crate::{client::BoxClient, error::Result, transport::Request};

/// A box that has it. Without it there's no line.
pub const FEATURE: &str = "models.look";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tone {
    Quiet,
    Warning,
    Busy,
    /// (And one a newer box says that this client doesn't know.)
    #[default]
    #[serde(other)]
    Plain,
}

/// Each of `providers`' programs brought up to date.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Action {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub providers: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Line {
    #[serde(default)]
    pub tone: Tone,
    pub title: String,
    /// The title in two or three words, where there's nothing to act on (none from a box before
    /// it had one).
    #[serde(default)]
    pub short: Option<String>,
    #[serde(default)]
    pub detail: Option<String>,
    /// What `{ago}` in its words is counted from (ms, on the box's clock).
    #[serde(default)]
    pub since: Option<f64>,
    #[serde(default)]
    pub action: Option<Action>,
}

impl Line {
    /// Whether there's nothing to act on: how the list stands, that it's being asked for, or that
    /// nothing is new. Said at the refresh button, never as a line of its own.
    pub fn is_passing(&self) -> bool {
        self.tone == Tone::Quiet || self.tone == Tone::Busy && self.detail.is_none()
    }

    /// Its title and detail as they read at `now`, on the box's clock.
    pub fn words(&self, now: f64) -> (String, Option<String>) {
        let ago = self.since.and_then(|since| kuvo_protocol::display_words::age_in_words(since, now)).unwrap_or_default();
        (self.title.replace("{ago}", &ago), self.detail.as_ref().map(|detail| detail.replace("{ago}", &ago)))
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Lines {
    pub rest: Line,
    #[serde(default)]
    pub news: Option<Line>,
    /// When the news ended; none while it's under way or still needs the person.
    #[serde(default, rename = "newsAt")]
    pub news_at: Option<f64>,
}

impl Lines {
    /// What's said in a picker open since `opened`.
    pub fn shown(&self, opened: f64) -> &Line {
        self.news.as_ref().filter(|_| self.news_at.is_none_or(|at| at > opened)).unwrap_or(&self.rest)
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct New {
    #[serde(rename = "providerID")]
    pub provider_id: String,
    pub id: String,
    pub at: f64,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Look {
    /// The box's clock as it answered (ms).
    pub at: f64,
    #[serde(default)]
    pub agents: HashMap<String, Lines>,
    #[serde(default)]
    pub others: Option<Lines>,
    #[serde(default)]
    pub all: Option<Lines>,
    #[serde(default)]
    pub new: Vec<New>,
}

impl BoxClient {
    /// How the lines stand. Asks no agent.
    pub fn model_look(&self) -> Result<Look> {
        self.get("kuvo/models/look")
    }

    /// `provider`'s early versions there: `on` or `off`, its newest one this once (`get`), or
    /// `back` to the normal one.
    pub fn early_versions(&self, provider: &str, what: &str) -> Result<()> {
        self.done(&Request::post("kuvo/agents/early-versions", json!({ "provider": provider, "do": what })))
    }

    /// Asks the agent `provider`'s models are from (none: every one signed in there) for its
    /// models and its newest version: how the lines stand as it starts.
    pub fn look_for_models(&self, provider: Option<&str>) -> Result<Look> {
        let body = provider.map_or_else(|| json!({}), |provider| json!({ "provider": provider }));
        self.value(&Request::post("kuvo/models/look", body))
    }
}
