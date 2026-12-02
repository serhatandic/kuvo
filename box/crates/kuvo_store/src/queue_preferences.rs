//! This computer's own rail preference, not shared Work Queue state.

use crate::{files, format::ObjectFormat};
use serde_json::{Map, Value};
use std::{io, path::Path};

pub const FILE: &str = "box/work-queue-preferences.json";
const FORMAT: ObjectFormat = ObjectFormat::additive("Work Queue preferences");

pub const HIDDEN_INSTRUCTIONS: &str =
    "The user has hidden the Work Queue on this computer. Use it only when the user asks you to.";
const VISIBLE_INSTRUCTIONS: &str = "The Work Queue is shown on this computer. Unless the user instructs otherwise, keep work items in it.";

/// The choice is local to this computer; new installations show the Work Queue.
pub fn read(home: &Path) -> io::Result<bool> {
    let fields = FORMAT.read(&home.join(FILE)).map_err(io::Error::other)?;
    match fields
        .as_ref()
        .and_then(|record| record.fields.get("visible"))
    {
        None => Ok(true),
        Some(Value::Bool(visible)) => Ok(*visible),
        Some(_) => Err(io::Error::other("Invalid Work Queue visibility.")),
    }
}

/// Preserve any additional fields from a newer compatible reader.
pub fn write(home: &Path, visible: bool) -> io::Result<()> {
    let path = home.join(FILE);
    files::create_private_dirs(&home.join("box"))?;
    let _lock = crate::locks::file_lock(&home.join("box/.work-queue-preferences.lock"))?;
    let mut fields: Map<String, Value> = FORMAT
        .read(&path)
        .map_err(io::Error::other)?
        .map(|record| record.fields)
        .unwrap_or_default();
    fields.insert("visible".into(), visible.into());
    files::write_atomic(&path, &serde_json::to_vec(&FORMAT.encode(fields))?)
}

/// If a saved setting can't be read, don't encourage new queue work.
pub fn visible(home: &Path) -> bool {
    match read(home) {
        Ok(visible) => visible,
        Err(error) => {
            eprintln!("Kuvo couldn't read Work Queue preferences: {error}");
            false
        }
    }
}

/// Explicit on either side of a change so a running agent whose MCP
/// initialization was cached can also learn that the user showed it again.
pub fn instructions(home: &Path) -> &'static str {
    if visible(home) {
        VISIBLE_INSTRUCTIONS
    } else {
        HIDDEN_INSTRUCTIONS
    }
}
