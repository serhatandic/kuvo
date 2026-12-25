//! Help: what the column's menu offers under Help, as this computer's release has it (`kuvo/help`).

use gpui::{App, WeakEntity, Window};
use kuvo_box::help::Help;
use kuvo_ui::menu::{MenuEntry, MenuItem};

use crate::workspace::Workspace;

/// The mark after an item that opens the browser.
const OPENS_BROWSER: &str = "↗";

/// What Help offers, in the column's menu of the other places: text only, a mark on what opens the
/// browser, the version at its foot. Its links wait for the box's answer; until then (or from a box
/// without one) they're left out.
pub fn items(help: Option<&Help>, workspace: WeakEntity<Workspace>) -> Vec<MenuItem> {
    let open = |link: &str| {
        let link = link.to_owned();
        move |_: &mut Window, cx: &mut App| kuvo_ui::links::open(&link, kuvo_ui::links::Place::HelpMenu, cx)
    };
    let mut items = Vec::new();
    if let Some(help) = help {
        let whats_new = workspace.clone();
        // (A box from before the page has none.)
        if !help.news.releases.is_empty() {
            items.push(MenuItem::Entry(MenuEntry::new("What’s New").on_select(move |window, cx| {
                whats_new.update(cx, |workspace, cx| workspace.show_whats_new(window, cx)).ok();
            })));
        }
        items.extend([
            MenuItem::Entry(MenuEntry::new("Documentation").shortcut(OPENS_BROWSER).on_select(open(&help.links.docs))),
            MenuItem::Separator,
        ]);
    }
    let feedback = workspace.clone();
    items.push(MenuItem::Entry(MenuEntry::new("Keyboard Shortcuts").on_select(move |window, cx| {
        workspace.update(cx, |workspace, cx| workspace.show_shortcuts("", window, cx)).ok();
    })));
    if let Some(help) = help {
        items.push(MenuItem::Separator);
        if help.feedback_form {
            items.push(MenuItem::Entry(MenuEntry::new("Send Feedback").on_select(move |window, cx| {
                feedback.update(cx, |workspace, cx| workspace.show_feedback(window, cx)).ok();
            })));
        }
        items.extend([
            MenuItem::Entry(MenuEntry::new("Report an Issue on GitHub").shortcut(OPENS_BROWSER).on_select(open(&help.links.feedback))),
            MenuItem::Separator,
            MenuItem::Header(format!("Kuvo {}", help.version).into()),
        ]);
    }
    items
}
