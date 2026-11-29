//! Your instructions for every session, as this computer keeps them (`box/instructions.json`):
//! the setup's, where it's in one, kept here as they reach it, so every agent's turn reads them
//! without asking anything.

use std::{io, path::Path};

use serde_json::{Value, json};

/// Where they're kept, under Kuvo's home.
pub const FILE: &str = "box/instructions.json";

/// The longest they may be, in characters.
pub const MOST: usize = 20_000;

/// Your instructions as kept here (none: an empty text).
pub fn read(home: &Path) -> String {
    super::files::text_of(&home.join(FILE))
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|kept| kept["text"].as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// Keeps `text` as your instructions here (an empty one takes the file away).
pub fn write(home: &Path, text: &str) -> io::Result<()> {
    let file = home.join(FILE);
    if text.trim().is_empty() {
        return match std::fs::remove_file(&file) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        };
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
    }
}
