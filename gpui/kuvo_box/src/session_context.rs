//! How full a conversation's context is, as its box measures it (`data.context` of
//! `GET api/session/<id>`, PROTOCOL.md "Session context"), and where it's summarized by itself.

use serde::Deserialize;
use serde_json::Value;

use crate::messages::Where;
use crate::{BoxClient, Result};

/// In tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextSize {
    /// What the conversation holds now.
    pub used: u64,
    /// What its model holds, where known.
    #[serde(default)]
    pub window: Option<u64>,
    /// Where it's summarized by itself, where the box's setting decides that.
    #[serde(default)]
    pub summarize_at: Option<u64>,
}

/// The conversation's text control, as its owner offers it. Empty follows Settings.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Summarize {
    pub value: String,
    pub label: String,
    pub line: String,
    pub placeholder: String,
    pub suffix: String,
    pub can: bool,
    pub can_follow: bool,
    pub follow_title: String,
    pub effective: Option<u64>,
    pub max_tokens: Option<u64>,
}

/// What a conversation says of its context: how full (from 0 where its model's window is known
/// before a measurement), and where it's summarized, to pick there.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SessionContext {
    pub size: Option<ContextSize>,
    pub summarize: Option<Summarize>,
}

impl BoxClient {
    /// How full `session`'s context is, at `place`: none before a measurement, after a summary
    /// without a new one, or from a box that doesn't say.
    pub fn session_context(&self, session: &str, place: Where) -> Result<Option<ContextSize>> {
        Ok(self.session_context_and_point(session, place)?.size)
    }

    /// How full `session`'s context is, at `place`, and where it's summarized: before a
    /// measurement, 0 of its model's window where its box knows that (`data.contextWindow`).
    pub fn session_context_and_point(&self, session: &str, place: Where) -> Result<SessionContext> {
        self.get(&place.session_route(session, "")).map(SessionContext::from_page)
    }

    /// Save this conversation's number on its computer. An empty value follows Settings again.
    pub fn set_summarize_point(&self, session: &str, value: &str) -> Result<SessionContext> {
        self.value(&crate::transport::Request {
            method: "PATCH".into(),
            path: Where::Agents.session_route(session, "/summarize"),
            headers: Vec::new(),
            body: Some(serde_json::json!({ "value": value })),
        }).map(SessionContext::from_page)
    }
}

impl SessionContext {
    fn from_page(page: Value) -> Self {
        let data = page.get("data");
        let measured = data.and_then(|data| data.get("context")).and_then(|context| serde_json::from_value::<ContextSize>(context.clone()).ok());
        let window = data.and_then(|data| data.get("contextWindow")).and_then(Value::as_u64).filter(|window| *window > 0);
        let mut size = measured.or_else(|| window.map(|window| ContextSize { used: 0, window: Some(window), summarize_at: None }));
        let summarize: Option<Summarize> = data.and_then(|data| data.get("summarize"))
            .filter(|control| control["kind"] == "text")
            .and_then(|control| serde_json::from_value(control.clone()).ok());
        // A fresh control supersedes any older mark in the last measurement.
        if let (Some(size), Some(control)) = (&mut size, &summarize) {
            size.summarize_at = control.effective;
        }
        Self { size, summarize }
    }
}

/// A count of tokens, short: `412k`, `1M`, `1.2M`.
pub fn short_tokens(tokens: u64) -> String {
    if tokens < 1_000 {
        tokens.to_string()
    } else if tokens < 999_500 {
        format!("{}k", (tokens as f64 / 1_000.).round() as u64)
    } else {
        let millions = tokens as f64 / 1_000_000.;
        let tenths = (millions * 10.).round() / 10.;
        if tenths.fract() == 0. { format!("{}M", tenths as u64) } else { format!("{tenths:.1}M") }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_read_as_people_say_them() {
        assert_eq!(short_tokens(412_345), "412k");
        assert_eq!(short_tokens(1_000_000), "1M");
        assert_eq!(short_tokens(999_700), "1M");
        assert_eq!(short_tokens(1_250_000), "1.3M");
        assert_eq!(short_tokens(800), "800");
    }
}
