//! OpenCode's Terminal sign-in and Kuvo's contained server have separate data stores.
//! Bring over newly seen active API keys through OpenCode's credential API, never OAuth
//! tokens (two independent renewals would invalidate each other). A local sign-in wins;
//! a disconnected key is not brought over again unless the external credential changes.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::Duration,
};

use http::{Method, StatusCode};
use kuvo_os::platform::{Environment, Platform, env_value};
use kuvo_server::Refusal;
use serde_json::{Value, json};

use crate::{Engine, api, disk, lifetime::Demand};

fn own_xdg(home: &Path, account: &Path, env: &Environment, kind: &str, fallback: &str) -> PathBuf {
    let platform = Platform::current();
    let own = env_value(platform, env, &format!("KUVO_OWN_XDG_{kind}_HOME"))
        .or_else(|| env_value(platform, env, &format!("XDG_{kind}_HOME")))
        .map(PathBuf::from)
        .filter(|path| {
            path.is_absolute()
                && !path.starts_with(home)
                && !path.starts_with(account.join(".kuvo-code"))
        });
    own.unwrap_or_else(|| account.join(fallback))
        .join("opencode")
}

pub(crate) fn own_database(home: &Path, account: &Path, env: &Environment) -> PathBuf {
    own_xdg(home, account, env, "DATA", ".local/share").join("opencode.db")
}

pub(crate) fn own_config(home: &Path, account: &Path, env: &Environment) -> PathBuf {
    own_xdg(home, account, env, "CONFIG", ".config")
}

/// A provider id is not an endpoint identity when either installation overrides it.
/// Only send an automatically discovered key to the standard catalog provider.
/// These are global native credentials, not project-scoped configuration. A key
/// for a nonstandard or Terminal-only provider must be added explicitly in Kuvo.
fn standard_provider(folder: &Path, provider: &str) -> bool {
    for name in ["opencode.json", "opencode.jsonc"] {
        let bytes = match std::fs::read(folder.join(name)) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return false,
        };
        // Fail closed for configuration we cannot establish is safe.
        let Ok(config) = kuvo_store::settings::settings_object(&bytes) else {
            return false;
        };
        if ["provider", "providers", "integration", "integrations"]
            .iter()
            .any(|field| {
                config[field].get(provider).is_some()
                    || (!config[field].is_null() && !config[field].is_object())
            })
            || ["plugin", "plugins"].iter().any(|field| {
                !config[field].is_null()
                    && config[field]
                        .as_array()
                        .is_none_or(|plugins| !plugins.is_empty())
            })
        {
            return false;
        }
    }
    // Native plugins can also live in the config directory without a config entry.
    ["plugin", "plugins"]
        .iter()
        .all(|name| match std::fs::read_dir(folder.join(name)) {
            Ok(mut entries) => entries.next().is_none(),
            Err(error) => error.kind() == std::io::ErrorKind::NotFound,
        })
}

type Seen = BTreeMap<String, (String, i64)>;

struct Key {
    provider: String,
    revision: (String, i64),
    value: Value,
}

fn keys(path: &Path) -> Option<Vec<Key>> {
    if !path.is_file() {
        return Some(Vec::new());
    }
    let connection = rusqlite::Connection::open_with_flags(
        path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()?;
    connection.busy_timeout(Duration::from_secs(1)).ok()?;
    // Earlier native OpenCode databases may exist without the credential table.
    // They cannot contain an importable key and must not prevent Disconnect.
    let mut columns = connection.prepare("PRAGMA table_info(credential)").ok()?;
    let columns: std::collections::BTreeSet<_> = columns
        .query_map([], |row| row.get::<_, String>(1))
        .ok()?
        .collect::<Result<_, _>>()
        .ok()?;
    if !["integration_id", "id", "time_updated", "value", "active"]
        .iter()
        .all(|name| columns.contains(*name))
    {
        return Some(Vec::new());
    }
    let mut query = connection.prepare(
        "SELECT integration_id, id, time_updated, value FROM credential WHERE active = 1 AND json_valid(value) AND json_extract(value, '$.type') = 'key'",
    ).ok()?;
    let rows = query
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, String>(3)?,
            ))
        })
        .ok()?;
    Some(
        rows.filter_map(|row| {
            let (provider, id, updated, value) = row.ok()?;
            let value: Value = serde_json::from_str(&value).ok()?;
            if provider.is_empty() || value["key"].as_str().is_none_or(str::is_empty) {
                return None;
            }
            Some(Key {
                provider,
                revision: (id, updated),
                value,
            })
        })
        .collect(),
    )
}

impl Engine {
    /// Suppress the currently available external key before a local Disconnect, even
    /// if a picker has not yet observed the external change.
    pub(crate) async fn suppress_own_provider_key(&self, provider: &str) -> Result<(), Refusal> {
        if !self.own_opencode_db.is_file() {
            return Ok(());
        }
        let failure = || {
            Refusal::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "OpenCode’s sign-ins couldn’t be read. Try again.",
            )
        };
        let source = self.own_opencode_db.clone();
        let keys = tokio::task::spawn_blocking(move || keys(&source))
            .await
            .ok()
            .flatten()
            .ok_or_else(failure)?;
        let Some(key) = keys.into_iter().find(|key| key.provider == provider) else {
            return Ok(());
        };
        let marker = self.home.join("run/engine/imported-provider-keys.json");
        let mut seen = disk::read::<Seen>(&marker)
            .await
            .map_err(|_| failure())?
            .unwrap_or_default();
        seen.insert(key.provider, key.revision);
        disk::durable(marker, seen).await.map_err(|_| failure())
    }

    /// Explicit account discovery or a model picker opening can discover newly added native
    /// keys. Without new keys this never starts OpenCode. All credential mutations share
    /// a turn, so a simultaneous local key replacement or disconnect cannot race an import.
    pub(crate) async fn discover_own_provider_keys(&self, picker: bool) {
        if !self.opencode_installed() || !self.own_opencode_db.is_file() {
            return;
        }
        // Another sign-in may be underway. Don't hold the picker or Accounts behind it;
        // the next read will discover any pending external key.
        let Ok(_turn) =
            tokio::time::timeout(Duration::from_secs(1), self.turn("provider-credentials")).await
        else {
            return;
        };
        if picker
            && self
                .own_provider_retry
                .lock()
                .await
                .is_some_and(|at| at > tokio::time::Instant::now())
        {
            return;
        }
        let marker = self.home.join("run/engine/imported-provider-keys.json");
        let Some(seen) = disk::read::<Seen>(&marker).await.ok() else {
            return;
        };
        let mut seen = seen.unwrap_or_default();
        let source = self.own_opencode_db.clone();
        let Some(pending) = tokio::task::spawn_blocking(move || keys(&source))
            .await
            .ok()
            .flatten()
        else {
            return;
        };
        let pending: Vec<_> = pending
            .into_iter()
            .filter(|key| {
                seen.get(&key.provider) != Some(&key.revision)
                    && standard_provider(&self.own_opencode_config, &key.provider)
                    && standard_provider(&self.home.join("config/opencode"), &key.provider)
                    && standard_provider(&self.home.join("workspace"), &key.provider)
                    && standard_provider(&self.home.join("workspace/.opencode"), &key.provider)
                    && standard_provider(&self.home.join("box"), &key.provider)
            })
            .collect();
        if pending.is_empty() {
            return;
        }
        *self.own_provider_retry.lock().await =
            Some(tokio::time::Instant::now() + Duration::from_secs(30));
        let Some(lease) = self.opencode(Demand::Start).await else {
            return;
        };
        // The port can be ready before OpenCode registers its providers. Keep this
        // lease through the short readiness wait, including partial catalogues.
        let until = tokio::time::Instant::now() + Duration::from_secs(3);
        let accounts = loop {
            let Ok(mut listed) = self
                .call_raw(&lease, Method::GET, "api/integration", None, api::WAIT)
                .await
            else {
                return;
            };
            let Some(accounts) = listed["data"].as_array_mut() else {
                return;
            };
            if pending
                .iter()
                .all(|key| accounts.iter().any(|account| account["id"] == key.provider))
                || tokio::time::Instant::now() >= until
            {
                break std::mem::take(accounts);
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        };
        let mut changed = false;
        for key in pending {
            let Some(account) = accounts
                .iter()
                .find(|account| account["id"] == key.provider)
            else {
                continue;
            };
            // Starting may project legacy provider settings into its native config.
            // Check that projected file too, before passing any key to OpenCode.
            if !standard_provider(&self.home.join("config/opencode"), &key.provider) {
                continue;
            }
            // Never replace any existing local credential or import into a non-key integration.
            if account["metadata"]["source"] == "mcp"
                || !account["methods"]
                    .as_array()
                    .is_some_and(|methods| methods.iter().any(|method| method["type"] == "key"))
            {
                continue;
            }
            let connected = account["connections"]
                .as_array()
                .is_some_and(|connections| {
                    connections
                        .iter()
                        .any(|connection| connection["type"] == "credential")
                });
            if !connected {
                let body = json!({"integrationID": key.provider, "label": "API key", "value": key.value, "activate": true});
                if self
                    .call_raw(
                        &lease,
                        Method::POST,
                        "api/credential",
                        Some(&body),
                        api::WAIT,
                    )
                    .await
                    .is_err()
                {
                    continue;
                }
                changed = true;
            }
            seen.insert(key.provider, key.revision);
            // Record only provider, credential id and revision, not its key or metadata.
            if disk::durable(marker.clone(), seen.clone()).await.is_err() {
                break;
            }
        }
        if changed {
            self.provider_credentials_changed().await;
            *self.own_provider_retry.lock().await = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_data_and_config_are_not_the_contained_paths() {
        let scratch = tempfile::tempdir().unwrap();
        let account = scratch.path().join("account");
        let home = account.join(".kuvo-code");
        let mut env = Environment::new();
        env.insert("KUVO_OWN_XDG_DATA_HOME".into(), "".into());
        env.insert("XDG_DATA_HOME".into(), home.join("data").into_os_string());
        assert_eq!(
            own_database(&home, &account, &env),
            account.join(".local/share/opencode/opencode.db")
        );
        let own = scratch.path().join("own-data");
        env.insert(
            "KUVO_OWN_XDG_DATA_HOME".into(),
            own.clone().into_os_string(),
        );
        assert_eq!(
            own_database(&home, &account, &env),
            own.join("opencode/opencode.db")
        );
    }

    #[test]
    fn native_keys_only_and_no_override_of_the_destination_provider() {
        let scratch = tempfile::tempdir().unwrap();
        let db = scratch.path().join("opencode.db");
        let connection = rusqlite::Connection::open(&db).unwrap();
        assert!(
            keys(&db).unwrap().is_empty(),
            "legacy native database without credential table"
        );
        connection.execute_batch("CREATE TABLE credential (integration_id TEXT, id TEXT, time_updated INTEGER, value TEXT, active INTEGER)").unwrap();
        for (provider, kind, active) in [
            ("opencode-go", "key", 1),
            ("openai", "oauth", 1),
            ("xai", "key", 0),
        ] {
            connection
                .execute(
                    "INSERT INTO credential VALUES (?1, ?2, 1, ?3, ?4)",
                    rusqlite::params![
                        provider,
                        provider,
                        json!({"type":kind,"key":"fake"}).to_string(),
                        active
                    ],
                )
                .unwrap();
        }
        let found = keys(&db).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].provider, "opencode-go");
        assert!(standard_provider(scratch.path(), "opencode-go"));
        std::fs::write(
            scratch.path().join("opencode.json"),
            r#"{"provider":{"opencode-go":{"options":{"baseURL":"http://localhost.invalid"}}}}"#,
        )
        .unwrap();
        assert!(!standard_provider(scratch.path(), "opencode-go"));
    }
}
