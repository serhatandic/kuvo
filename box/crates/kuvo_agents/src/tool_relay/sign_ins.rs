//! The servers that turned their sign-ins down: what Your Servers offers a Sign In for. A server is
//! named for its sign-in as OpenCode named it (its name and URL), so one set up again at another
//! address is another; the sign-ins themselves are the box's (`mcp_oauth`). Kept in
//! `run/mcp-sign-ins.json`: when each last turned its sign-in down (ms).

use serde_json::{Map, Value};
use sha1::{Digest, Sha1};
use std::{
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

const FILE: &str = "run/mcp-sign-ins.json";

/// OpenCode's name for a URL server's sign-in.
pub fn integration_id(name: &str, url: &str) -> String {
    let digest = Sha1::new().chain_update(name).chain_update([0]).chain_update(url).finalize();
    format!("mcp_{}", &hex::encode(digest)[..16])
}

/// When you last signed in to `integration` (the server at `server`), or it was refreshed, where
/// you're signed in.
pub fn signed_in_at(home: &Path, integration: &str, server: &str) -> Option<u64> {
    crate::mcp_oauth::McpSignIns::for_home(home).signed_in_at(integration, server)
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
pub fn wants_sign_in(home: &Path, integration: &str, server: &str) -> bool {
    let Some(refused) = turned_down(home).get(integration).and_then(Value::as_u64) else { return false };
    signed_in_at(home, integration, server).is_none_or(|signed| signed < refused)
}
