//! What's New in every state (`whats-new-*`): the page after a big release, over several versions,
//! after fixes and with a computer behind, and the note over the sidebar's foot. Versions after
//! 0.8.0 and all days are samples.

use gpui::{Context, Window};
use kuvo::Workspace;
use kuvo::stand_in::StandIn;
use serde_json::json;

const CHANGELOG: &str = include_str!("../../../../../CHANGELOG.md");
const FIXES: &str = "## 0.8.1 - 2027-01-12\n\n### Also\n\n- A wake-up set for midnight comes at midnight.\n- Pasting a very long text no longer freezes the message box.\n\n";
const MUTE: &str = "## 0.8.2 - 2027-01-25\n\n### New\n\n- **Mute one chat.** Right-click a bot or group chat to hear nothing from it.\n\n### Also\n\n- The Work Queue keeps its place when you come back to it.\n\n";
const NOTHING: &str = "## 0.8.3 - 2027-02-02\n\nNothing you’d notice.\n\n";
const FILES: &str = "## 0.8.4 - 2027-02-09\n\n### New\n\n- **Files in group chats.** Drop a file into a group chat and every bot in it can read it.\n\n### Also\n\n- Archiving a session no longer scrolls the list.\n- A bot’s page opens at once on a slow connection.\n\n";

pub fn stand_in(stand_in: &StandIn, slug: &str, now: f64) {
    super::column::stand_in(stand_in, "column", now);
    let from = CHANGELOG.find("## ").expect("a version");
    let of = |newer: &[&str]| format!("{}{}", newer.concat(), CHANGELOG[from..].replacen("## 0.8.0\n", if newer.is_empty() { "## 0.8.0\n" } else { "## 0.8.0 - 2027-01-04\n" }, 1));
    let behind = "studio-mini still has 0.8.1. What’s new works there once it has updated.";
    let several = &[FILES, NOTHING, MUTE, FIXES][..];
    let (newer, more) = match slug {
        "whats-new-several" => (several, json!({ "had": "0.8.1" })),
        "whats-new-behind" => (several, json!({ "behind": behind })),
        "whats-new-fixes" => (&[FIXES][..], json!({})),
        "whats-new-nothing" => (&several[1..], json!({})),
        "whats-new-note-several" => (several, json!({ "due": { "page": false, "note": "New in Kuvo 0.8.4: Files in group chats, Mute one chat" } })),
        slug if slug.starts_with("whats-new-note") => (several, json!({ "due": { "page": false, "note": "New in Kuvo 0.8.4: Files in group chats" } })),
        _ => (&[][..], json!({})),
    };
    stand_in.whats_new(&of(newer), more);
}

pub fn open(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    workspace.read_bots_at_once(cx);
    workspace.show_whats_new(window, cx);
}

/// The note as it comes, whether or not the pictures' window is in front.
pub fn note(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    workspace.read_bots_at_once(cx);
    workspace.say_whats_new(window, cx);
}

pub fn note_hidden(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    note(workspace, window, cx);
    workspace.toggle_sidebar(window, cx);
}
