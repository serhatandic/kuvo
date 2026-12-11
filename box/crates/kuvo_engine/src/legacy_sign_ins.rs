//! COMPAT(2027-03-11): OpenCode imports v1 auth.json once. A later v2
//! credential deletion leaves it untouched. Remove this when supported
//! installations no longer have v1 sign-ins to disconnect.

use std::{
    collections::BTreeMap,
    io::{self, Read},
    path::PathBuf,
};

use http::StatusCode;
use kuvo_server::Refusal;
use serde::de::{MapAccess, Visitor};
use serde_json::{Value, json, value::RawValue};

use crate::Engine;

// Only known provider identities may stand alone when a plugin is absent.
// Never turn arbitrary keys from a credentials file into account names.
pub(crate) const OLDER_PROVIDERS: &[(&str, &str)] = &[
    ("github-copilot", "GitHub Copilot"),
    ("google", "Google"),
    ("openai", "OpenAI"),
    ("nvidia", "NVIDIA"),
    ("opencode-go", "OpenCode Go"),
];

// Preserve even unknown values and numbers outside serde_json::Value's range.
// A duplicate key would silently lose an unrelated account on reserialization.
struct Entries(BTreeMap<String, Box<RawValue>>);

impl<'de> serde::Deserialize<'de> for Entries {
    fn deserialize<D: serde::Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        struct Object;
        impl<'de> Visitor<'de> for Object {
            type Value = Entries;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("OpenCode sign-ins")
            }
            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Entries, M::Error> {
                let mut entries = BTreeMap::new();
                while let Some((key, value)) = map.next_entry()? {
                    if entries.insert(key, value).is_some() {
                        return Err(serde::de::Error::custom("duplicate provider"));
                    }
                }
                Ok(Entries(entries))
            }
        }
        de.deserialize_map(Object)
    }
}

pub(crate) struct Legacy {
    path: PathBuf,
    original: Vec<u8>,
    entries: Entries,
}

fn failure(message: &str) -> Refusal {
    Refusal::new(StatusCode::BAD_GATEWAY, message)
}

fn unreadable() -> Refusal {
    failure("Couldn’t read OpenCode’s older sign-ins. Check access to auth.json and try again.")
}

impl Engine {
    pub(crate) async fn legacy_sign_ins(&self) -> Result<Option<Legacy>, Refusal> {
        let Some(server) = self.opencode_server.clone() else {
            return Ok(None);
        };
        tokio::task::spawn_blocking(move || {
            let Some(path) = server.legacy_auth().map_err(|_| unreadable())? else { return Ok(None) };
            let mut file = match kuvo_os::files::open_payload(&path) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
                Err(_) => return Err(unreadable()),
                Ok(file) => file,
            };
            let mut original = Vec::new();
            file.read_to_end(&mut original).map_err(|_| unreadable())?;
            let entries = serde_json::from_slice(&original).map_err(|_| {
                failure("OpenCode’s auth.json is damaged or has duplicate entries. Check the file and try again.")
            })?;
            Ok(Some(Legacy { path, original, entries }))
        }).await.map_err(|_| unreadable())?
    }

    /// Only for Accounts. A v1 entry is not evidence of a working v2 sign-in.
    pub async fn include_older_sign_ins(&self, plans: &mut Vec<Value>) -> Result<(), Refusal> {
        if plans.is_empty() || !self.opencode_installed() {
            return Ok(());
        }
        let Some(old) = self.legacy_sign_ins().await? else {
            return Ok(());
        };
        for &(id, name) in OLDER_PROVIDERS {
            if old.supports(id) && !plans.iter().any(|plan| plan["id"] == id) {
                plans.push(json!({"id":id, "name":name, "methods":[], "connections":[]}));
            }
        }
        for plan in plans {
            let Some(provider) = plan["id"].as_str() else {
                continue;
            };
            if plan["metadata"]["source"] == "mcp" || !old.supports(provider) {
                continue;
            }
            let Some(connections) = plan["connections"].as_array_mut() else {
                continue;
            };
            if !connections.iter().any(|c| c["type"] == "credential") {
                connections.push(json!({"type":"credential","status":{
                    "status":"failed","message":"Saved by an older version of OpenCode."
                }}));
            }
        }
        Ok(())
    }
}

impl Legacy {
    fn matches<'a>(&'a self, provider: &'a str) -> impl Iterator<Item = &'a RawValue> {
        self.entries.0.iter().filter_map(move |(name, raw)| {
            (name.trim_end_matches('/') == provider).then_some(raw.as_ref())
        })
    }

    fn supports(&self, provider: &str) -> bool {
        self.matches(provider).any(|raw| {
            let Ok(entry) = serde_json::from_str::<Value>(raw.get()) else {
                return false;
            };
            match entry["type"].as_str() {
                Some("api") => entry["key"].as_str().is_some_and(|key| !key.is_empty()),
                Some("oauth") => entry["refresh"].is_string(),
                _ => false,
            }
        })
    }

    pub(crate) fn check(&self, provider: &str) -> Result<bool, Refusal> {
        let mut matching = self.matches(provider);
        if matching.next().is_none() {
            return Ok(false);
        }
        if matching.next().is_some() {
            return Err(failure(
                "OpenCode’s auth.json has more than one entry for this provider. Check the file and try again.",
            ));
        }
        if !self.supports(provider) {
            return Err(failure(
                "OpenCode’s auth.json has an unrecognized sign-in for this provider. Check the file and try again.",
            ));
        }
        Ok(true)
    }

    pub(crate) async fn remove(mut self, provider: &str) -> Result<(), Refusal> {
        self.entries
            .0
            .retain(|name, _| name.trim_end_matches('/') != provider);
        let failed = || {
            failure(
                "Couldn’t finish disconnecting. Check write access to OpenCode’s auth.json and try again.",
            )
        };
        tokio::task::spawn_blocking(move || {
            let bytes = serde_json::to_vec_pretty(&self.entries.0).map_err(|_| failed())?;
            match kuvo_store::opencode::replace_legacy_auth(&self.path, &self.original, &bytes) {
                Ok(true) => Ok(()),
                Ok(false) => Err(failure(
                    "OpenCode’s auth.json changed. Check Accounts and try disconnecting again.",
                )),
                Err(_) => Err(failed()),
            }
        })
        .await
        .map_err(|_| failed())?
    }
}
