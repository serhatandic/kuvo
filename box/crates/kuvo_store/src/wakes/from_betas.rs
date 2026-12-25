//! What only the betas of 0.8.0 kept beside their wake-ups' files: what was sent and cancelled, and
//! commands on their way in from a sandbox (`inbox`, then `.taking` or `.took`).
//!
//! COMPAT(0.8.1): Goes with 0.8.1, when every computer on a beta has 0.8.0.

use std::{io, path::{Path, PathBuf}};

use serde::Deserialize;

use super::{Alert, Sent, from_files::{letters, names, parsed, text, written}};

/// The last delivery of a wake-up, by its letters (`.occurrences`).
#[derive(Deserialize)]
struct Completion {
    name: String,
    next: Option<String>,
    delivery: Option<String>,
    delivery_session: Option<String>,
    made: Option<i64>,
}

fn completion(folder: &Path, key: &str) -> io::Result<Option<Completion>> {
    // (One that can't be read is as none: what it told of is delivered again by the same name.)
    Ok(text(&folder.join(".occurrences").join(key))?.and_then(|text| serde_json::from_str(&text).ok()))
}

/// Where a folder's wake-ups and watches may be, those in use first.
pub(super) fn roots(folder: &Path) -> Vec<PathBuf> {
    ["", ".took", ".taking", "inbox"].iter().map(|name| folder.join(name)).collect()
}

pub(super) fn cancelled(folder: &Path, key: &str) -> io::Result<bool> {
    for place in [".cancelled", "inbox/cancel", ".took/cancel", ".taking/cancel"] {
        if folder.join(place).join(key).try_exists()? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The name a wake-up's file should have: its next one where the file is still of a time that went,
/// none where it went for good.
pub(super) fn still_due(folder: &Path, name: &str, key: &str) -> io::Result<Option<String>> {
    let Some(sent) = completion(folder, key)? else { return Ok(Some(name.to_owned())) };
    let due = |name: &str| parsed(name).map(|parsed| parsed.0);
    Ok(if due(&sent.name) < due(name) {
        Some(name.to_owned())
    } else {
        sent.next.filter(|_| sent.name == name)
    })
}

pub(super) fn sent(folder: &Path, session: &str) -> io::Result<Vec<Sent>> {
    let mut all = Vec::new();
    for key in names(&folder.join(".occurrences"))? {
        if let Some(sent) = completion(folder, &key)?.filter(|_| letters(&key)) {
            let at = written(&folder.join(".occurrences").join(&key));
            all.push(Sent {
                delivery: sent.delivery.unwrap_or_else(|| sent.name.clone()),
                session: sent.delivery_session.unwrap_or_else(|| session.to_owned()),
                made: sent.made.unwrap_or(at),
                name: sent.name, letters: key, at,
            });
        }
    }
    Ok(all)
}

/// A watch's change on its way, and when its check runs after it.
pub(super) fn alert(watch: &Path) -> io::Result<Option<(Alert, i64)>> {
    #[derive(Deserialize)]
    struct Pending {
        next: i64,
        #[serde(flatten)]
        alert: Alert,
    }
    let pending = text(&watch.join("pending-v1.json"))?.and_then(|text| serde_json::from_str::<Pending>(&text).ok());
    Ok(pending.map(|pending| (pending.alert, pending.next)))
}
