//! The result of a letter, as a human reads it (not the agent's tool reply).
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SendOutcome {
    Refused,
    Sent,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendResult {
    pub outcome: SendOutcome,
    pub target: String,
    pub words: String,
}

impl SendResult {
    fn new(outcome: SendOutcome, target: &str, words: &str) -> Self {
        let target = target.split_whitespace().collect::<Vec<_>>().join(" ");
        Self {
            outcome,
            target: if target.is_empty() {
                "an agent".into()
            } else {
                target.chars().take(200).collect()
            },
            words: words.into(),
        }
    }

    pub fn refused(input: &Value) -> Self {
        let text = |field: &str| {
            input[field]
                .as_str()
                .filter(|value| !value.trim().is_empty())
        };
        let target = text("to").unwrap_or_default();
        let words = if target.is_empty() {
            "It had no recipient."
        } else if text("text").is_none() {
            "It had no text."
        } else if input.get("delivery").is_some()
            && !matches!(text("delivery"), Some("now" | "steer" | "queue"))
        {
            "Its delivery choice wasn't valid."
        } else {
            "The message wasn't accepted."
        };
        Self::not_sent(target, words)
    }

    pub fn not_sent(target: &str, words: &str) -> Self {
        Self::new(SendOutcome::Refused, target, words)
    }

    pub fn sent(target: &str) -> Self {
        Self::new(SendOutcome::Sent, target, "Sent.")
    }

    pub fn on_its_way(target: &str) -> Self {
        Self::new(SendOutcome::Sent, target, "It's on its way.")
    }

    pub fn pending(target: &str) -> Self {
        Self::new(SendOutcome::Sent, target, "Its delivery couldn't be confirmed.")
    }

    pub fn failed(target: &str) -> Self {
        Self::new(SendOutcome::Failed, target, "It wasn't delivered.")
    }
}
