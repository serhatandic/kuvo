//! What a bot's or a conversation's folder may be called, and what's in one.

use std::path::Path;

/// A conversation's id as a folder may be named for it.
pub fn folder_name(session: &str) -> bool {
    (1..=100).contains(&session.len())
        && session
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

/// A conversation's id the engine gives (`ses_…`).
pub fn session_id(session: &str) -> bool {
    session
        .strip_prefix("ses_")
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_alphanumeric()))
}

/// Letters that name a wake-up or watch for good.
pub fn letters(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_alphanumeric())
}

/// A folder's entries by name, sorted, dot-files left out; none when it isn't there.
pub fn names(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = kuvo_store::files::list_checked(folder)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|name| name.into_string().ok())
        .filter(|name| !name.starts_with('.'))
        .collect();
    names.sort();
    names
}

/// A file's text, empty when it can't be read.
pub fn text(file: &Path) -> String {
    kuvo_store::files::text_of(file).unwrap_or_default()
}
