//! Your servers' sign-ins, as OpenCode keeps them (its database, read only), and the servers that
//! turned theirs down: what Your Servers offers a Sign In for while OpenCode isn't running to say.
//! A server is named for its sign-in as OpenCode names it (its name and URL), so one set up again
//! at another address is another. Kept in `run/mcp-sign-ins.json`: when each last turned its
//! sign-in down (ms).

use serde_json::{Map, Value};
use sha1::{Digest, Sha1};
use std::{
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const FILE: &str = "run/mcp-sign-ins.json";

/// OpenCode's name for a URL server's sign-in.
pub fn integration_id(name: &str, url: &str) -> String {
    let digest = Sha1::new().chain_update(name).chain_update([0]).chain_update(url).finalize();
    format!("mcp_{}", &hex::encode(digest)[..16])
}

/// OpenCode's database, in the box's home (or where the box was told it is).
pub(super) fn database(home: &Path) -> PathBuf {
    std::env::var_os("KUVO_ENGINE_DATA")
        .filter(|value| !value.is_empty())
        .map_or_else(|| home.join("data/opencode"), PathBuf::from)
        .join("opencode.db")
}

/// The active sign-in OpenCode keeps for `integration`, as it keeps it (its `value`), and when it
/// was last made or renewed (ms).
pub(super) fn active(home: &Path, integration: &str) -> Option<(Value, u64)> {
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
    (value["type"] == "oauth").then_some((value, updated.max(0) as u64))
}

/// When you last signed in to `integration` (or OpenCode renewed it), where you're signed in.
pub fn signed_in_at(home: &Path, integration: &str) -> Option<u64> {
    active(home, integration).map(|(_, at)| at)
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |at| at.as_millis() as u64)
}

/// When each server last turned its sign-in down (ms), by its sign-in's name.
pub fn turned_down(home: &Path) -> Map<String, Value> {
    std::fs::read(home.join(FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_default()
}

/// `integration` turned its sign-in down (or asked for one) just now. (One at a time: the tools
/// relay and Your Servers both keep them.)
pub fn mark_turned_down(home: &Path, integration: &str) {
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut kept = turned_down(home);
    kept.insert(integration.to_owned(), now().into());
    let file = home.join(FILE);
    if let Some(folder) = file.parent()
        && kuvo_store::files::create_private_dirs(folder).is_ok()
        && let Ok(bytes) = serde_json::to_vec(&Value::Object(kept))
    {
        let _ = kuvo_store::files::write_atomic(&file, &bytes);
    }
}

/// Whether `integration` wants signing in: it turned its sign-in down since you last signed in.
pub fn wants_sign_in(home: &Path, integration: &str) -> bool {
    let Some(refused) = turned_down(home).get(integration).and_then(Value::as_u64) else { return false };
    signed_in_at(home, integration).is_none_or(|signed| signed < refused)
}
