//! Work Queue preferences: the local rail visibility and a kept copy of the setup-wide switch.

use crate::{files, format::ObjectFormat};
use serde_json::{Map, Value};
use std::{io, path::Path};

pub const FILE: &str = "box/work-queue-preferences.json";
const FORMAT: ObjectFormat = ObjectFormat::additive("Work Queue preferences");

pub(crate) const HIDDEN_INSTRUCTIONS: &str =
    "The user has hidden the Work Queue on this computer. Use it only when the user asks you to.";
pub(crate) const DISABLED_INSTRUCTIONS: &str =
    "The user has turned off the Work Queue. Use it only when the user asks you to.";
/// The one Work Queue text an agent gets while it's on (its tools say the rest).
const VISIBLE_INSTRUCTIONS: &str = "The Work Queue is shown on this computer. Unless the user says otherwise, work from its items and file what you find there. Set working: true on an item, keep its status true, and note your fix before Done. Use #243 in chat, not in commits. If the user asks to stop or resume using it, call queue_use.";

/// The choice is local to this computer; new installations show the Work Queue.
pub fn read(home: &Path) -> io::Result<bool> {
    read_field(home, "visible")
}

/// The setup-wide switch, as this computer has it now. Defaults to on.
pub fn read_use_work_queue(home: &Path) -> io::Result<bool> {
    read_field(home, "useWorkQueue")
}

fn read_field(home: &Path, field: &str) -> io::Result<bool> {
    let fields = FORMAT.read(&home.join(FILE)).map_err(io::Error::other)?;
    match fields.as_ref().and_then(|record| record.fields.get(field)) {
        None => Ok(true),
        Some(Value::Bool(visible)) => Ok(*visible),
        Some(_) => Err(io::Error::other("Invalid Work Queue preference.")),
    }
}

/// Preserve any additional fields from a newer compatible reader.
pub fn write(home: &Path, visible: bool) -> io::Result<()> {
    write_field(home, "visible", visible)
}

/// Called by the setup actor when the main's choice reaches this computer.
pub fn write_use_work_queue(home: &Path, enabled: bool) -> io::Result<()> {
    write_field(home, "useWorkQueue", enabled)
}

fn write_field(home: &Path, field: &str, value: bool) -> io::Result<()> {
    let path = home.join(FILE);
    files::create_private_dirs(&home.join("box"))?;
    let _lock = crate::locks::file_lock(&home.join("box/.work-queue-preferences.lock"))?;
    let mut fields: Map<String, Value> = FORMAT
        .read(&path)
        .map_err(io::Error::other)?
        .map(|record| record.fields)
        .unwrap_or_default();
    fields.insert(field.into(), value.into());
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

/// Automatic queue activity is allowed only while both preferences permit it.
pub fn enabled(home: &Path) -> bool {
    visible(home) && read_use_work_queue(home).unwrap_or(false)
}

/// Explicit on either side of a change so a running agent whose MCP
/// initialization was cached can also learn that the user showed it again.
pub fn instructions(home: &Path) -> &'static str {
    if !visible(home) {
        HIDDEN_INSTRUCTIONS
    } else if !read_use_work_queue(home).unwrap_or(false) {
        DISABLED_INSTRUCTIONS
    } else {
        VISIBLE_INSTRUCTIONS
    }
}
