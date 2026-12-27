//! Your instructions for every session, as this computer keeps them (`box/instructions.json`):
//! the setup's, where it's in one, kept here as they reach it, so every agent's turn reads them
//! without asking anything.

use std::{io, path::Path};

use serde_json::{Value, json};

/// Where they're kept, under Kuvo's home.
pub const FILE: &str = "box/instructions.json";

/// A damaged one, the last of them.
const UNREADABLE: &str = "box/instructions-unreadable.json";

/// The longest they may be, in characters.
pub const MOST: usize = 20_000;

/// Your instructions as kept here (none: an empty text).
pub fn read(home: &Path) -> String {
    read_for_change(home).unwrap_or_default()
}

pub fn read_for_change(home: &Path) -> io::Result<String> {
    let Some(bytes) = super::files::read(&home.join(FILE))? else { return Ok(String::new()) };
    let kept: Value = serde_json::from_slice(&bytes)?;
    kept["text"].as_str().map(str::to_owned)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Invalid saved instructions"))
}

/// Yours as a computer takes another's in their place. A damaged file is kept beside it: what's in it is
/// for its person to look at, and holds up nothing.
pub fn read_to_replace(home: &Path) -> io::Result<String> {
    match read_for_change(home) {
        Err(error) if matches!(error.kind(), io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof) => {
            super::files::replace_synced(&home.join(FILE), &home.join(UNREADABLE))?;
            Ok(String::new())
        }
        read => read,
    }
}

/// Keeps `text` as your instructions here (an empty one takes the file away).
pub fn write(home: &Path, text: &str) -> io::Result<()> {
    let file = home.join(FILE);
    if text.trim().is_empty() {
        return super::files::remove_file_synced(&file);
    }
    super::files::write_atomic(&file, &serde_json::to_vec(&json!({ "text": text }))?)
}

/// What an agent is told of them, ahead of Kuvo's own instructions for its conversation.
pub fn told(text: &str) -> Option<String> {
    let text = text.trim();
    (!text.is_empty()).then(|| format!("The user's instructions for every session:\n{text}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kept_read_and_taken_away() {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(read(home.path()), "");
        write(home.path(), "Use pnpm.").unwrap();
        assert_eq!(read(home.path()), "Use pnpm.");
        assert_eq!(told(&read(home.path())).as_deref(), Some("The user's instructions for every session:\nUse pnpm."));
        write(home.path(), "  ").unwrap();
        assert!(!home.path().join(FILE).exists());
        assert_eq!(told(""), None);
        assert_eq!(read_to_replace(home.path()).unwrap(), "");
        for damaged in ["{\"text\": \"Use", "{}"] {
            std::fs::write(home.path().join(FILE), damaged).unwrap();
            assert_eq!(read_to_replace(home.path()).unwrap(), "");
            assert!(!home.path().join(FILE).exists());
            assert_eq!(std::fs::read_to_string(home.path().join(UNREADABLE)).unwrap(), damaged);
        }
    }
}
