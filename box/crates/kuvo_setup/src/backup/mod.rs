//! COMPAT(2027-03-11): What's left of the daily backups, which are retired: checking a point a
//! removal already relies on (`wipe`), and the copy made before the switch from the TypeScript box
//! (`switch_copy`). Goes once no supported upgrade, repair or rollback can reach that installation.
mod archive;
mod switch_copy;
mod wipe;

use std::{fmt, io, path::Path};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use kuvo_store::home::Home;
use serde::{Deserialize, Serialize};

pub use switch_copy::ready_for_rust;
pub(crate) use wipe::{ConfiguredPoint, with_verified_configured_disk};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Message(&'static str),
    #[error("{0}")]
    Detail(String),
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Layout(#[from] kuvo_store::layout::Error),
}

pub type Result<T> = std::result::Result<T, Error>;

/// Kept out of Debug.
pub(crate) struct RecoveryKey([u8; 32]);

impl RecoveryKey {
    pub fn parse(given: &str) -> Result<Self> {
        let mut bytes = [0; 32];
        if given.len() == 43 && URL_SAFE_NO_PAD.decode_slice(given, &mut bytes) == Ok(32) {
            return Ok(Self(bytes));
        }
        Err(Error::Message(
            "Enter the recovery key shown when this backup was set up.",
        ))
    }
}

fn url_token(value: &str, len: usize) -> bool {
    value.len() == len
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub(crate) struct Source(String);

impl TryFrom<String> for Source {
    type Error = Error;

    fn try_from(value: String) -> Result<Self> {
        if value.strip_prefix("b_").is_some_and(|id| url_token(id, 22)) {
            Ok(Self(value))
        } else {
            Err(Error::Message("Choose the backup's computer."))
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub(crate) struct PointId(String);

impl TryFrom<String> for PointId {
    type Error = Error;

    fn try_from(value: String) -> Result<Self> {
        let valid = value.get(..23).is_some_and(|date| {
            date.bytes()
                .zip(b"0000-00-00T000000.000Z-")
                .all(|(b, mask)| {
                    if *mask == b'0' {
                        b.is_ascii_digit()
                    } else {
                        b == *mask
                    }
                })
        }) && value
            .get(23..)
            .and_then(|rest| rest.split_once('-'))
            .is_some_and(|(reason, nonce)| {
                matches!(reason, "daily" | "move" | "wipe" | "update" | "vault")
                    && nonce.len() == 16
                    && nonce
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            });
        if valid {
            Ok(Self(value))
        } else {
            Err(Error::Message("Choose a dated backup."))
        }
    }
}

macro_rules! text_id {
    ($id:ty) => {
        impl fmt::Display for $id {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl From<$id> for String {
            fn from(value: $id) -> Self {
                value.0
            }
        }
    };
}

text_id!(Source);
text_id!(PointId);

fn context(source: &Source, id: &PointId) -> Vec<u8> {
    format!("backup\0{source}\0{id}").into_bytes()
}

pub struct Backups {
    home: Home,
}

impl Backups {
    pub fn new(home: Home) -> Self {
        Self { home }
    }

    pub fn root(&self) -> &Path {
        self.home.root()
    }
}

/// Identity checked by the computer that was explicitly selected for an SSH deposit.
pub fn ssh_identity(home: &Path) -> Result<String> {
    let kept: crate::model::Link = crate::storage::Files::new(home.to_owned())
        .read(crate::actor::LINK)
        .map_err(|error| Error::Detail(error.to_string()))?
        .ok_or(Error::Message(
            "The computer’s backup identity is unavailable.",
        ))?;
    if let Ok(identity) = crate::model::Identity::read(&kept) {
        return Ok(identity.public);
    }
    kept.extra
        .get("keyNow")
        .and_then(serde_json::Value::as_str)
        .filter(|key| url_token(key, 43))
        .map(str::to_owned)
        .ok_or(Error::Message(
            "The computer’s backup identity is unavailable.",
        ))
}
