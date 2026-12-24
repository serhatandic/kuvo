//! Whether sessions work from the Work Queue: this computer's kept copy of the setup-wide switch.

use crate::{files, format::ObjectFormat};
use serde_json::{Map, Value};
use std::{io, path::Path};

pub const FILE: &str = "box/work-queue-preferences.json";
const FORMAT: ObjectFormat = ObjectFormat::additive("Work Queue preferences");
const FIELD: &str = "useWorkQueue";

const DISABLED_INSTRUCTIONS: &str =
    "The user has turned off the Work Queue. Use it only when the user asks you to.";
/// The one Work Queue text an agent gets while it's on (its tools say the rest).
const ENABLED_INSTRUCTIONS: &str = "Unless the user says otherwise, work from the Work Queue's items and file what you find there. Set working: true on an item, keep its status true, and note your fix before Done. Use #243 in chat, not in commits. If the user asks to stop or resume using it, call queue_use.";

/// The setup-wide switch, as this computer has it now. Defaults to on.
pub fn read_use_work_queue(home: &Path) -> io::Result<bool> {
    let fields = FORMAT.read(&home.join(FILE)).map_err(io::Error::other)?;
    match fields.as_ref().and_then(|record| record.fields.get(FIELD)) {
        None => Ok(true),
        Some(Value::Bool(enabled)) => Ok(*enabled),
        Some(_) => Err(io::Error::other("Invalid Work Queue preference.")),
    }
}

/// Called by the setup actor when the main's choice reaches this computer. Preserves any additional
/// fields from a newer compatible reader.
pub fn write_use_work_queue(home: &Path, enabled: bool) -> io::Result<()> {
    let path = home.join(FILE);
    files::create_private_dirs(&home.join("box"))?;
    let _lock = crate::locks::file_lock(&home.join("box/.work-queue-preferences.lock"))?;
    let mut fields: Map<String, Value> = FORMAT
        .read(&path)
        .map_err(io::Error::other)?
        .map(|record| record.fields)
        .unwrap_or_default();
    fields.insert(FIELD.into(), enabled.into());
    files::write_atomic(&path, &serde_json::to_vec(&FORMAT.encode(fields))?)
}

/// Whether agents are told to use it. If the saved choice can't be read, don't encourage new
/// queue work.
pub fn enabled(home: &Path) -> bool {
    read_use_work_queue(home).unwrap_or_else(|error| {
        eprintln!("Kuvo couldn't read Work Queue preferences: {error}");
        false
    })
}

/// Explicit on either side of a change so a running agent whose MCP
/// initialization was cached can also learn that the user turned it on again.
pub fn instructions(home: &Path) -> &'static str {
    if enabled(home) { ENABLED_INSTRUCTIONS } else { DISABLED_INSTRUCTIONS }
}
