//! The subset of an event feed requested by a conversation or model picker.

use serde_json::Value;

pub const MODELS_CHANGED: &[&str] = &[
    "server.connected", "credential.updated", "credential.switched", "integration.updated",
    "model.updated", "provider.updated", "config.updated",
];

pub enum Scope {
    All,
    Models,
    Conversation(String),
}

impl Scope {
    pub fn requested(path: &str) -> Self {
        if let Some((_, query)) = path.split_once('?') {
            for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
                match key.as_ref() {
                    "models" if value == "1" => return Self::Models,
                    "session" if !value.is_empty() => return Self::Conversation(value.into_owned()),
                    _ => {}
                }
            }
        }
        Self::All
    }

    pub fn wants(&self, kind: &str, data: &Value) -> bool {
        if matches!(self, Self::All) || kind == "server.heartbeat" || MODELS_CHANGED.contains(&kind) {
            return true;
        }
        matches!(self, Self::Conversation(id) if data["sessionID"].as_str()
            .or_else(|| data["info"]["sessionID"].as_str())
            .or_else(|| data["info"]["id"].as_str()) == Some(id.as_str()))
    }
}
