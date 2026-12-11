//! COMPAT(2027-03-11): Settle an already switched beta.1 move. Goes when no supported upgrade or recovery starts from those installations.
//! A beta.1 Mac's move away that had switched: the copy it went to is the one
//! that lives, and the app would have taken this Mac's original away next. The
//! move does that last step, so the conversation is listed once, where it went.
//! The earlier app's own folder keeps the original as it was.

use super::{database, invalid};
use crate::Error;
use kuvo_store::{format::Fields, sqlite};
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

/// Delete `sessions` from the staged database through the historical schema, so
/// every table it keeps for one goes with it, then check they're gone.
pub(super) fn originals(
    data: &Path,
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
    database::leave_out(&database, &present)?;
    if !held(&sqlite::open_index(&database, Duration::from_secs(3))?)?.is_empty() {
        return Err(invalid(
            "The staged database kept a conversation whose move had already switched.",
        ));
    }
    Ok(())
}
