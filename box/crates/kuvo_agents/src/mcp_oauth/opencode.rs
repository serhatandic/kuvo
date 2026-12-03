//! Sign-ins OpenCode made before the box signed in to MCP servers itself, read from its database
//! (read only; OpenCode isn't started): taken once, so nobody signs in again. Its credential's
//! value: `{type: "oauth", access, refresh, expires (ms, 0 for none), metadata: {serverUrl, scope,
//! client: {client_id, client_secret}}}`.

use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use super::store::{Client, Grant};

/// OpenCode's database, in the box's home (or where the box was told it is).
pub fn database(home: &Path) -> PathBuf {
    std::env::var_os("KUVO_ENGINE_DATA")
        .filter(|value| !value.is_empty())
        .map_or_else(|| home.join("data/opencode"), PathBuf::from)
        .join("opencode.db")
}

/// The active sign-in OpenCode keeps for `integration`, as the box keeps one, made at
/// `from_open_code` (when OpenCode last made or renewed it).
pub fn sign_in(home: &Path, integration: &str, server: &str) -> Option<Grant> {
    let database = database(home);
    if !database.is_file() {
        return None;
    }
    let connection = kuvo_store::sqlite::open_index(&database, Duration::from_secs(2)).ok()?;
    let (value, updated): (String, i64) = connection
        .query_row(
            "SELECT value, time_updated FROM credential WHERE integration_id = ?1 AND active = 1 ORDER BY time_updated DESC LIMIT 1",
            [integration],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .ok()?;
    let value: Value = serde_json::from_str(&value).ok()?;
    if value["type"] != "oauth" {
        return None;
    }
    let text = |value: &Value| value.as_str().filter(|text| !text.is_empty()).map(str::to_owned);
    let access = text(&value["access"])?;
    let updated = updated.max(0) as u64;
    let client = &value["metadata"]["client"];
    Some(Grant {
        server: text(&value["metadata"]["serverUrl"]).unwrap_or_else(|| server.to_owned()),
        access,
        refresh: text(&value["refresh"]),
        expires: value["expires"].as_f64().filter(|at| *at > 0.0).map(|at| at as u64),
        scope: text(&value["metadata"]["scope"]),
        client: text(&client["client_id"]).map(|id| Client { id, secret: text(&client["client_secret"]) }),
        token_endpoint: None,
        resource: None,
        signed_at: updated,
        from_open_code: Some(updated),
    })
}

/// A migration must not mistake a failed read of the agent's credential database
/// for an absent credential. No tokens are loaded for this presence check.
pub(super) fn may_have_active_sign_in(home: &Path, integration: &str) -> bool {
    let database = database(home);
    match database.try_exists() {
        Ok(false) => return false,
        Err(_) => return true,
        Ok(true) => {}
    }
    let Ok(connection) = kuvo_store::sqlite::open_index(&database, Duration::from_secs(2)) else { return true };
    let has_table = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='credential')",
        [], |row| row.get::<_, bool>(0)
    );
    match has_table {
        Ok(false) => false,
        Ok(true) => connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM credential WHERE integration_id=?1 AND active=1)",
            [integration], |row| row.get::<_, bool>(0)
        ).unwrap_or(true),
        Err(_) => true,
    }
}
