//! The link record, shared by the setup owner and the readers of released links.
use crate::locks::OwnedLock;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Map, Value};
use std::{io, path::Path, time::Duration};

mod database;
mod replica;
#[cfg(test)]
mod tests;
pub use database::{Database, FILE, RECEIPT, prepare, repair};

pub const NAME: &str = "link.json";
pub const PATH: &str = "run/link.json";
/// A move or discovery must still recognise this home if a saved setup
/// needs repair and the pre-start file is gone.
pub const HOME_MARKERS: &[&str] = &[
    "setup-card.json", NAME, "setup.db", "setup.head", "serve.json", "keeper.json",
];

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetupView {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub primary: Option<String>,
    #[serde(default)]
    pub aside: bool,
    #[serde(default)]
    pub managed: bool,
    #[serde(default)]
    pub checkpointed: bool,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// COMPAT(2027-03-11): The same disk envelope for released links and the setup actor. The actor
/// supplies its strict setup and authority records; legacy consumers do not
/// need to understand the signed documents to read the common fields.
/// Goes when all supported peers, clients and rollback releases use the replacement.
#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
#[serde(bound(deserialize = "S: Deserialize<'de>, D: Deserialize<'de>"))]
pub struct Link<S = SetupView, D = NoDetails> {
    #[serde(skip)]
    pub devices_disabled: bool,
    #[serde(default)]
    pub format_version: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sign: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub secret: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub relay: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(
        default,
        deserialize_with = "present_setup",
        skip_serializing_if = "Option::is_none"
    )]
    pub setup: Option<S>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shared_setup: Option<String>,
    #[serde(flatten)]
    pub details: D,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

// An explicitly malformed setup is not permission to act as a standalone computer.
fn present_setup<'de, S: Deserialize<'de>, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<S>, D::Error> {
    S::deserialize(deserializer).map(Some)
}

impl<S, D: Default> Default for Link<S, D> {
    fn default() -> Self {
        Self {
            devices_disabled: false,
            format_version: 0,
            id: None,
            key: None,
            sign: None,
            secret: None,
            relay: None,
            name: None,
            setup: None,
            shared_setup: None,
            details: D::default(),
            extra: Map::new(),
        }
    }
}

impl<S, D> std::ops::Deref for Link<S, D> {
    type Target = D;
    fn deref(&self) -> &D {
        &self.details
    }
}
impl<S, D> std::ops::DerefMut for Link<S, D> {
    fn deref_mut(&mut self) -> &mut D {
        &mut self.details
    }
}

/// A reader of just the common envelope keeps other fields as extensions.
#[derive(Clone, Default, Deserialize, Serialize)]
pub struct NoDetails {}

/// Read the saved setup, including the fields of a released link.
/// A missing record is distinct from one that could not be read.
pub fn read<T: DeserializeOwned>(path: &Path) -> io::Result<Option<T>> {
    database::read(path)?.map(|record| serde_json::from_value(Value::Object(record)).map_err(io::Error::from)).transpose()
}

/// Publish under the link lock, or before a staged home is made live.
pub fn write(path: &Path, record: &impl Serialize) -> io::Result<()> {
    database::write(path, &serde_json::from_value(serde_json::to_value(record)?)?)
}

/// The existing lock used by the released writers and setup transactions.
pub fn lock(path: &Path) -> io::Result<OwnedLock> {
    OwnedLock::acquire(&path.with_file_name(".link.lock"), Duration::from_secs(3))
}

/// Update only the keys changed by the owner since it read the record.
/// Other writers' fields are left intact. The caller holds the link lock.
pub fn merge<T: Serialize + DeserializeOwned>(
    path: &Path,
    before: &T,
    after: &T,
    mac: bool,
    finish: impl FnOnce(&mut Map<String, Value>),
) -> io::Result<T> {
    let before: Map<String, Value> = serde_json::from_value(serde_json::to_value(before)?)?;
    let after: Map<String, Value> = serde_json::from_value(serde_json::to_value(after)?)?;
    let mut current: Map<String, Value> = read(path)?
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "The saved link is missing"))?;
    let typed: T = serde_json::from_value(Value::Object(current.clone()))?;
    let canonical: Map<String, Value> = serde_json::from_value(serde_json::to_value(typed)?)?;
    // COMPAT(2027-03-11): An independent legacy field may have changed, but the owner must still
    // be working in the same setup, identity and accepted authority.
    // Goes when all supported peers, clients and rollback releases use the replacement.
    for key in before.keys().chain(after.keys()).chain(canonical.keys()) {
        let (old, new, found) = (before.get(key), after.get(key), canonical.get(key));
        let changed = old != new;
        let fence = match key.as_str() {
            "formatVersion"
            | "setup"
            | "sharedSetup"
            | "shared"
            | "sharedOutcomes"
            | "leadership"
            | "installerInvites"
            | "pendingMachineCleanup" | "localWipe" | "removalSource" | "localUnlink"
            | "macRotation" | "setupMerge" => true,
            "key" | "sign" | "secret" => !mac,
            _ => false,
        };
        if (changed || fence) && found != old && found != new {
            return Err(io::Error::other(format!(
                "{} changed while saving {key}",
                path.display()
            )));
        }
        if changed {
            if matches!(key.as_str(), "shared" | "sharedOutcomes")
                && before.get("sharedSetup") == after.get("sharedSetup")
                && let Some(Value::Object(fields)) = current.get_mut(key)
            {
                // The typed view omits document kinds this version doesn't know.
                if let Some(old) = old.and_then(Value::as_object) {
                    fields.retain(|kind, _| !old.contains_key(kind));
                }
                if let Some(new) = new.and_then(Value::as_object) {
                    fields.extend(new.clone());
                }
                if fields.is_empty() && new.is_none() {
                    current.remove(key);
                }
            } else if let Some(value) = new {
                current.insert(key.clone(), value.clone());
            } else {
                current.remove(key);
            }
        }
    }
    finish(&mut current);
    let saved = serde_json::from_value(Value::Object(current.clone()))?;
    write(path, &current)?;
    Ok(saved)
}
