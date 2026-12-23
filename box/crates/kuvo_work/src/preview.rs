//! A message as a list shows it (`kuvo_engine::preview`), with who said it.
pub(crate) use kuvo_engine::preview::{line, start};

/// [`line`] with who said it before it, as a group chat's row has it: "Mira: The build passed."
pub(crate) fn said_by(name: Option<&str>, text: &str) -> Option<String> {
    let line = line(text)?;
    Some(match name.map(str::trim).filter(|name| !name.is_empty()) {
        Some(name) => format!("{name}: {line}"),
        None => line,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_is_one_plain_line_after_who_said_it() {
        assert_eq!(said_by(Some("Mira"), "## **Ready**\n\nSee `notes`.").as_deref(), Some("Mira: Ready See notes."));
        assert_eq!(said_by(None, "Mira added Neon.").as_deref(), Some("Mira added Neon."));
        assert_eq!(said_by(Some("Mira"), "  \n"), None);
    }
}
