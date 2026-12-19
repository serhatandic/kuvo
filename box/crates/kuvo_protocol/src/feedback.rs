//! The private form's complete payload and validation shared by its editor and the box.
use serde::{Deserialize, Serialize};

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Environment {
    pub version: String,
    pub os: String,
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Draft {
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply_email: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub environment: Option<Environment>,
}

impl Draft {
    pub fn valid_message(&self) -> bool {
        (10..=5000).contains(&self.message.trim().chars().count()) && !self.message.contains('\0')
    }

    pub fn valid(&self) -> bool {
        self.valid_message() && self.reply_email.as_deref().is_none_or(mailbox)
    }
}

pub fn mailbox(address: &str) -> bool {
    let Some((local, domain)) = address.split_once('@') else {
        return false;
    };
    address.len() <= 254
        && local.len() <= 64
        && domain.contains('.')
        && local.split('.').all(|word| {
            !word.is_empty()
                && word
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"!#$%&'*+/=?^_`{|}~-".contains(&c))
        })
        && domain.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
        })
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Outcome {
    pub state: State,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_after_seconds: Option<u64>,
}

#[derive(Deserialize, Serialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "camelCase")]
pub enum State {
    Saved,
    Sent,
    Offline,
    Uncertain,
    Unavailable,
    Invalid,
    DetailsChanged,
    Limited,
}
