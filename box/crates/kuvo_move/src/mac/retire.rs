//! A beta.1 Mac's move away that had switched: the copy it went to is the one
//! that lives, and the app would have taken this Mac's original away next. The
//! move does that last step, so the conversation is listed once, where it went.
//! The earlier app's own folder keeps the original as it was.

use super::{engine, invalid};
use crate::Error;
use kuvo_store::{format::Fields, sqlite};
use reqwest::blocking::Client;
use serde_json::Value;
use std::{path::Path, time::Duration};

/// Conversations (a moved chat's or bot's, with their subagents') whose move
/// from this Mac had switched: a record without `from` left this Mac.
pub(super) fn switched_away(prefs: &Fields) -> Vec<String> {
    let mut sessions: Vec<String> = prefs
        .get("movesUnderWay")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|record| record["stage"] == "switched" && record["from"].is_null())
        .flat_map(|record| record["sessions"].as_array().into_iter().flatten())
        .filter_map(Value::as_str)
        .filter(|id| id.starts_with("ses_") && id.len() <= 100)
        .map(str::to_owned)
        .collect();
    sessions.sort_unstable();
    sessions.dedup();
    sessions
}

/// Delete `sessions` from the staged database through the pinned engine, so
/// every table it keeps for one goes with it, then check they're gone.
pub(super) fn originals(
    engine: &Path,
    data: &Path,
    scratch: &Path,
    sessions: &[String],
) -> Result<(), Error> {
    let database = data.join("opencode/opencode.db");
    let held = |db: &rusqlite::Connection| -> Result<Vec<String>, Error> {
        let mut found = Vec::new();
        for id in sessions {
            let here: bool = db.query_row(
                "SELECT EXISTS (SELECT 1 FROM session_v2 WHERE id = ?1)",
                [id],
                |row| row.get(0),
            )?;
            if here {
                found.push(id.clone());
            }
        }
        Ok(found)
    };
    let present = held(&sqlite::open_index(&database, Duration::from_secs(3))?)?;
    if present.is_empty() {
        return Ok(());
    }
    engine::with_engine(engine, data, scratch, |base, password| {
        let client = Client::builder()
            .timeout(Duration::from_secs(60))
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .build()
            .map_err(std::io::Error::other)?;
        for id in &present {
            let mut url = base.join("/api/session").map_err(std::io::Error::other)?;
            url.path_segments_mut()
                .map_err(|_| invalid("The staged engine has an invalid address."))?
                .push(id);
            client
                .delete(url)
                .basic_auth("opencode", Some(password))
                .send()
                .and_then(reqwest::blocking::Response::error_for_status)
                .map_err(std::io::Error::other)?;
        }
        Ok(())
    })?;
    if !held(&sqlite::open_index(&database, Duration::from_secs(3))?)?.is_empty() {
        return Err(invalid(
            "The staged engine kept a conversation whose move had already switched.",
        ));
    }
    Ok(())
}
