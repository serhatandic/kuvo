//! Sign-ins OpenCode made before the box signed in to MCP servers itself, read from its database
//! (read only; OpenCode isn't started): taken once, all of them, so nobody signs in again. Its credential's
//! value: `{type: "oauth", access, refresh, expires (ms, 0 for none), metadata: {serverUrl, scope,
//! client: {client_id, client_secret}}}`.

use serde_json::Value;
use std::{
    io,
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

/// Every active MCP sign-in in `database`, by its integration, as the box keeps one, made at
/// `from_open_code` (when OpenCode last made or renewed it); without one where it can't be read as
/// that. None without that database.
pub fn sign_ins(database: &Path) -> io::Result<Vec<(String, Option<Grant>)>> {
    if !database.try_exists()? {
        return Ok(Vec::new());
    }
    let connection = kuvo_store::sqlite::open_index(database, Duration::from_secs(2)).map_err(io::Error::other)?;
    let has: bool = connection
        .query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='credential')", [], |row| row.get(0))
        .map_err(io::Error::other)?;
    if !has {
        return Ok(Vec::new());
    }
    let mut query = connection
        .prepare("SELECT integration_id, value, time_updated FROM credential WHERE integration_id LIKE 'mcp~_%' ESCAPE '~' AND active = 1 ORDER BY time_updated")
        .map_err(io::Error::other)?;
    let rows = query
        .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, i64>(2)?)))
        .and_then(Iterator::collect::<rusqlite::Result<Vec<_>>>)
        .map_err(io::Error::other)?;
    Ok(rows.into_iter().map(|(integration, value, updated)| (integration, grant(&value, updated))).collect())
}

/// Whether a sign-in OpenCode kept is one the box can take over.
pub(crate) fn is_oauth(value: &str) -> bool {
    grant(value, 0).is_some()
}

fn grant(value: &str, updated: i64) -> Option<Grant> {
    let value: Value = serde_json::from_str(value).ok()?;
    if value["type"] != "oauth" {
        return None;
    }
    let text = |value: &Value| value.as_str().filter(|text| !text.is_empty()).map(str::to_owned);
    let access = text(&value["access"])?;
    let updated = updated.max(0) as u64;
    let client = &value["metadata"]["client"];
    Some(Grant {
        server: text(&value["metadata"]["serverUrl"]).unwrap_or_default(),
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
