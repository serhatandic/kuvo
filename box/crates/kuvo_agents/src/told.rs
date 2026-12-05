//! What a conversation was last told of Kuvo Code's instructions. Claude Code and Codex take them
//! only as a conversation starts, and a conversation it goes on with keeps the ones it started with: so when they
//! changed (it moved to another computer, its worktree or project's folders changed), the next
//! message says what changed, once, ahead of yours.

/// How every agent is told its instructions changed: then what holds now (whole, or what's new),
/// and what no longer does.
pub(crate) const CHANGED: &str =
    "Kuvo Code changed your instructions. Where they differ from what you were told before, these hold:";
const PART: &str = "Only what changed follows; the rest still holds.";
const DROPPED: &str = "These no longer hold:";

/// What to say ahead of a message, when the instructions are `now` and the conversation was told
/// `before` (none: not known, so they're all said). Nothing when nothing changed.
pub(crate) fn instructions_note(before: Option<&str>, now: &str) -> Option<String> {
    if before == Some(now) {
        return None;
    }
    let Some(before) = before else {
        if now.trim().is_empty() {
            return None;
        }
        return Some(format!(
            "<system-reminder>\n{CHANGED}\n\n{}\n</system-reminder>",
            now.trim()
        ));
    };
    let was = paragraphs(before);
    let is = paragraphs(now);
    let added = is
        .iter()
        .filter(|part| !was.contains(part))
        .copied()
        .collect::<Vec<_>>();
    let removed = was
        .iter()
        .filter(|part| !is.contains(part))
        .copied()
        .collect::<Vec<_>>();
    // (Only their spacing or order changed.)
    if added.is_empty() && removed.is_empty() {
        return None;
    }
    let mut parts = Vec::new();
    if !added.is_empty() {
        parts.push(format!("{CHANGED} ({PART})\n\n{}", added.join("\n\n")));
    } else {
        parts.push(format!("Kuvo Code changed your instructions. {PART}"));
    }
    if !removed.is_empty() {
        parts.push(format!("{DROPPED}\n\n{}", removed.join("\n\n")));
    }
    Some(format!(
        "<system-reminder>\n{}\n</system-reminder>",
        parts.join("\n\n")
    ))
}

/// Paragraphs, as the instructions' entries are joined (an entry may hold several).
fn paragraphs(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find("\n\n") {
        parts.push(&rest[..at]);
        rest = rest[at..].trim_start_matches('\n');
    }
    parts.push(rest);
    parts
        .into_iter()
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_what_changed_once() {
        let old = "You work in the worktree at /old.\n\nYou moved here.";
        let new = "You work in the worktree at /new.\n\nYou moved here.";
        let note = instructions_note(Some(old), new).unwrap();
        assert!(note.contains(&format!("{CHANGED} ({PART})\n\nYou work in the worktree at /new.")));
        let dropped = instructions_note(Some(old), "You moved here.").unwrap();
        assert!(dropped.starts_with("<system-reminder>\nKuvo Code changed your instructions."), "{dropped}");
        assert!(note.contains("These no longer hold:\n\nYou work in the worktree at /old."));
        assert_eq!(instructions_note(Some(new), new), None);
        assert_eq!(instructions_note(Some("a\n\nb"), "b\n\n\na"), None);
        assert!(
            instructions_note(None, "a")
                .unwrap()
                .contains(&format!("{CHANGED}\n\na"))
        );
        assert_eq!(instructions_note(None, " "), None);
    }
}
