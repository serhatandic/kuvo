//! The same durable reservation governs the box queue and the agent's own line.
//! Neither a completed turn nor a restart may give the next message to the old owner.

use crate::format::read_move_journal;
use serde::Deserialize;
use std::{fs, io, path::Path};

#[derive(Clone, Copy)]
pub enum Admission<'a> {
    Prompt { activating: Option<&'a str>, queue_hold: bool },
    AgentLine,
}

#[derive(Deserialize)]
struct Fence {
    #[serde(rename = "toolDestination")]
    tool_destination: Option<String>,
    reservation: Option<serde::de::IgnoredAny>,
    phase: Option<String>,
    id: String,
    thing: String,
    role: String,
    stage: Option<String>,
    sessions: Vec<String>,
    step: Option<String>,
    failed: Option<String>,
    activation: Option<serde::de::IgnoredAny>,
    #[serde(default, rename = "queueSettled")]
    queue_settled: bool,
}

pub fn held(
    run: &Path,
    session: &str,
    admission: Admission<'_>,
) -> io::Result<bool> {
    let root = run.join("moves");
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        if !name
            .to_str()
            .and_then(|name| name.strip_prefix("mov_")?.strip_suffix(".json"))
            .is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric()))
        {
            continue;
        }
        let Some(stored) = read_move_journal(&entry.path()).map_err(io::Error::other)? else {
            continue;
        };
        let row: Fence = serde_json::from_value(stored.fields.into())?;
        if !matches!(row.role.as_str(), "from" | "to") {
            return Err(io::Error::other("An ownership record could not be read"));
        }
        if row.failed.as_deref().is_some_and(|text| !text.is_empty()) { continue; }
        // Older journals opened the fence at the first cut. New moves own
        // the line as soon as approval was recorded, including during wake.
        let reserved = row.role == "from" && (row.reservation.is_some() || row.tool_destination.is_some());
        if !reserved && (row.step.as_deref() == Some("check") || row.phase.as_deref() == Some("copying")) {
            continue;
        }
        let member = row.sessions.iter().any(|id| id == session);
        if !member && row.thing != session { continue; }
        let Admission::Prompt { activating, queue_hold } = admission else {
            if reserved { return Ok(true); }
            continue;
        };
        let own_activation = activating == Some(row.id.as_str())
            && row.role == "to"
            && row.activation.is_some()
            && member;
        let settling = queue_hold
            && row.role == "from"
            && row.stage.as_deref() == Some("holding")
            && !row.queue_settled;
        if !own_activation && !settling {
            return Ok(true);
        }
    }
    Ok(false)
}
