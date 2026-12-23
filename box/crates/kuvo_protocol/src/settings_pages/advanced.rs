//! Advanced: the computer's diagnostics to copy and its logs, Reset
//! to Defaults for what these pages keep for it alone, and how Kuvo leaves it: Remove Kuvo, or a
//! rented sandbox's Cancel Sandbox….

use serde_json::{Value, json};

use super::{in_words, page as made, titled};

/// The computer's names on the page and removal sheet, its diagnostics, why it
/// refused log access (if applicable), and whether it is a rented sandbox.
pub struct Advanced<'a> {
    pub title: &'a str,
    pub name: &'a str,
    pub diagnostics: &'a str,
    pub logs_denied: Option<&'a str>,
    pub rented: bool,
}

/// The page.
pub fn page(advanced: &Advanced) -> Value {
    let where_ = in_words(advanced.title);
    let mut show = json!({ "id": "show", "title": "Show Logs", "busyWords": "Reading logs…" });
    if let Some(why) = advanced.logs_denied {
        show["can"] = json!({ "why": why });
    }
    let diagnosis = titled("diagnostics", "When Something’s Wrong", vec![
        json!({ "id": "diagnostics", "title": "Diagnostics", "line": "Versions and what runs here, to send with a problem you report. Never your names, files or sessions.", "kind": "actions",
            "actions": [{ "id": "copy", "title": "Copy", "copies": advanced.diagnostics }] }),
        json!({ "id": "logs-folder", "title": "Logs", "line": "Recent Kuvo logs. Check for private details before sharing.", "kind": "actions", "actions": [show] }),
    ]);
    let reset = titled("reset", "Reset", vec![json!({ "id": "reset", "title": "Reset to defaults",
        "line": format!("What these pages keep for {where_} alone goes back to how it starts."), "kind": "actions",
        "actions": [{ "id": "reset", "title": "Reset to Defaults…", "style": "destructive", "confirm": {
            "title": format!("Reset {where_}’s settings to their defaults?"),
            "body": "New sessions’ agent, thinking and mode, when conversations are summarized, Clean Up’s age and whether coding agents update themselves go back to how they start. Your sessions, sign-ins, keys, projects, worktrees and what’s the same on all your computers stay.",
            "button": "Reset" } }] })]);
    made("advanced", "Advanced", vec![diagnosis, reset, leaving(advanced.name, advanced.rented)])
}

/// How Kuvo leaves the computer, last on the tab: Remove Kuvo (a sheet the client opens, which the
/// box describes: `kuvo/removal`, named as the sheet names it), or on a rented sandbox, which is
/// never removed, Cancel Sandbox… (its cancel and export, on its page in Computers).
fn leaving(name: &str, rented: bool) -> Value {
    if rented {
        return titled("cancel-sandbox", "Sandbox", vec![json!({ "id": "cancel-sandbox", "title": "Cancel Sandbox…",
            "line": "It keeps working until the end of what you paid for, then it and everything on it are deleted. You can export its data first.", "kind": "actions",
            "actions": [{ "id": "cancel-sandbox", "title": "Cancel Sandbox…", "style": "destructive", "sheet": "cancel-sandbox" }] })]);
    }
    titled("remove-kuvo", "Remove Kuvo", vec![json!({ "id": "remove-kuvo", "title": format!("Take Kuvo off {name}"),
        "line": "Keep its data for a reinstall, or erase it all. Your project folders and your own coding agents are never touched.", "kind": "actions",
        "actions": [{ "id": "remove-kuvo", "title": "Remove Kuvo…", "style": "destructive", "sheet": "remove-kuvo" }] })])
}

/// What an agent may do here by itself (`marks`). Anything not named asks the person.
pub const MARKS: &[super::marks::Marked] = &[
    super::marks::asks("reset", Some("reset")),
    super::marks::never("logs-folder", Some("show"), "Logs can hold private details, so only the person opens them: Settings › Advanced › Show Logs."),
    super::marks::never("remove-kuvo", Some("remove-kuvo"), "Only the person takes Kuvo off a computer: Settings › Advanced › Remove Kuvo."),
    super::marks::never("cancel-sandbox", Some("cancel-sandbox"), "Only the person cancels a computer they pay for: Settings › Advanced › Cancel Sandbox."),
];

#[cfg(test)]
mod tests {
    use super::*;

    /// A rented sandbox's tab offers Cancel Sandbox…, in exactly those words, and never Remove
    /// Kuvo; any other computer's offers Remove Kuvo.
    #[test]
    fn a_rented_sandbox_offers_cancel_sandbox_never_remove_kuvo() {
        let rented = leaving("Sandbox", true).to_string();
        assert!(rented.contains("\"sheet\":\"cancel-sandbox\"") && rented.contains("\"title\":\"Cancel Sandbox…\""), "{rented}");
        assert!(!rented.contains("remove-kuvo") && !rented.contains("Cancel Sandbox\"") && !rented.contains("Cancel Sandbox?"), "{rented}");
        let own = leaving("devbox", false).to_string();
        assert!(own.contains("\"sheet\":\"remove-kuvo\"") && !own.contains("cancel-sandbox"), "{own}");
    }

    /// Reset speaks of the computer as a sentence says it: "this Mac", never always "this Mac".
    #[test]
    fn reset_names_the_computer_the_page_is_for() {
        let made = |title| page(&Advanced { title, name: "devbox", diagnostics: "", logs_denied: None, rented: false }).to_string();
        assert!(made("This Mac").contains("Reset this Mac’s settings"));
        assert!(made("devbox").contains("Reset devbox’s settings") && !made("devbox").contains("this Mac"));
    }
}
