//! Where Settings draws each section (the user's pick, 2026-11-29): one sidebar of topics, this
//! app's own, then your computers by name. A computer's page has tabs, each drawn from one or more
//! of its box's sections. A box section that's the same on all your computers is drawn on a topic
//! instead, marked so.

use kuvo_box::settings_pages::Section;
use kuvo_ui::IconName;

/// One of a computer's tabs: its id, its name, and the sections it's drawn from, in order.
pub struct Tab {
    pub id: &'static str,
    pub title: &'static str,
    pub icon: IconName,
    pub sections: &'static [&'static str],
    /// What search finds it by besides its name and its sections'.
    pub keywords: &'static str,
}

const fn tab(id: &'static str, title: &'static str, icon: IconName, sections: &'static [&'static str], keywords: &'static str) -> Tab {
    Tab { id, title, icon, sections, keywords }
}

/// A computer's tabs, in order. A section a newer box describes that no tab names is drawn on
/// Advanced, so nothing it says is lost.
pub(crate) const TABS: &[Tab] = &[
    tab("overview", "Overview", IconName::Computer, &["computer"], "running restart version devices connect macos allows helper"),
    tab("projects", "Projects", IconName::Folder, &["worktrees"], "new projects folder"),
    tab("storage", "Storage", IconName::Drive, &["storage"], "disk full free space make room clean up worktrees put away worktree folder older versions downloads"),
    tab("advanced", "Advanced", IconName::Sliders, &[], ""),
];

/// The topic with your subagents, a page behind Sessions' row for them.
pub(crate) const SUBAGENTS: &str = "subagents";

/// The topic that `topic` is a page behind: it has no row of its own in the sidebar, and leads back.
pub(crate) fn behind(topic: &str) -> Option<&'static str> {
    (topic == SUBAGENTS).then_some("agents")
}

/// The tab a computer opens on.
pub(crate) const FIRST_TAB: &str = "overview";

/// A computer's box sections drawn on one of the topics instead: the same on all your
/// computers (the topic, then the section), in the topic's order.
pub const SHARED: &[(&str, &str)] = &[
    ("general", "clock"),
    ("general", "browser"),
    ("updates", "updates"),
    ("accounts", EVERY_ACCOUNT),
    ("agents", "instructions"),
    ("agents", "new-sessions"),
    ("agents", "models"),
    ("subagents", "agents"),
    ("permissions", "permissions"),
    ("vault", "vault"),
];

/// A computer's box sections drawn elsewhere in the app, not in Settings: archived sessions
/// are behind the sessions list's last line, and its search finds them; skills and servers are in Marketplace (the Agents tab points there).
/// What the Activity card shows is chosen on the card itself, and when a conversation is summarized
/// on its Context line.
/// The usage switches in older Accounts pages are superseded by Notifications. What computers that
/// are away keep for themselves is on each one's own Overview. A computer's own Accounts, which its
/// box still tells older apps, is on `EVERY_ACCOUNT` with every other's.
pub const ELSEWHERE: &[&str] = &["activity", "conversations", "archived", "skills", "mcp", "usage", AWAY, OWN_ACCOUNTS];

/// The section with one computer's own accounts: what names it (a computer's row, a place kept from
/// before) opens the Accounts topic.
const OWN_ACCOUNTS: &str = "accounts";

/// The section with your accounts on all your computers, each once.
pub const EVERY_ACCOUNT: &str = "every-account";

/// The section with what each computer that's away keeps for itself: drawn on that computer's own
/// Overview, from the window's computer, while it can't answer for itself.
pub(crate) const AWAY: &str = "away";

/// The tab that draws `section`, one its box lists (a tab's own id is its own): the one its box
/// names (`given`), else this table's, and Advanced for one it can't place. What only names a
/// section (a row, a place) goes by `tab_for`.
pub fn tab_of(section: &str, given: Option<&str>) -> &'static Tab {
    let advanced = &TABS[TABS.len() - 1];
    if let Some(given) = given {
        return TABS.iter().find(|tab| tab.id == given).unwrap_or(advanced);
    }
    TABS.iter()
        .find(|tab| tab.id == section || tab.sections.contains(&section))
        .unwrap_or(advanced)
}

/// Whether Settings draws `section` anywhere (on a tab, a topic, or Advanced for one it can't
/// place): a row may open only such a section, never one drawn elsewhere in the app.
pub fn drawn_in_settings(section: &str) -> bool {
    !ELSEWHERE.contains(&section) || shared_topic(section).is_some()
}

/// Whether `section` is drawn on one of the topics or elsewhere, rather than on a tab.
pub(crate) fn off_tabs(section: &str) -> bool {
    ELSEWHERE.contains(&section) || shared_topic(section).is_some()
}

/// The topic that opens for `section`, where what it's about is the same on all your computers.
pub(crate) fn shared_topic(section: &str) -> Option<&'static str> {
    let section = if section == OWN_ACCOUNTS { EVERY_ACCOUNT } else { section };
    SHARED.iter().find(|(_, shared)| *shared == section).map(|(topic, _)| *topic)
}

/// The topic that a place on a computer by the name `place` opens instead. (One of its tabs' own
/// name is that tab, though a shared section has it too.)
pub fn topic_of(place: &str) -> Option<&'static str> {
    shared_topic(place).filter(|_| tab_called(place).is_none())
}

/// The tab whose own name is `id`.
pub fn tab_called(id: &str) -> Option<&'static Tab> {
    TABS.iter().find(|tab| tab.id == id)
}

/// The topic that draws `row` of a shared `section` (no row: the section by its name). What the
/// browser asks about sign-ins is on Vault; a page that became rows of a topic has no name there.
pub(crate) fn topic_with(section: &str, row: Option<&str>) -> Option<&'static str> {
    let topic = shared_topic(section)?;
    match (section, row) {
        ("browser" | "clock", None) => None,
        ("browser", Some(row)) if row != "search-engine" => Some("vault"),
        _ => Some(topic),
    }
}

/// The shared sections drawn on `topic`.
pub(crate) fn shared_on(topic: &str) -> impl Iterator<Item = &'static str> + '_ {
    SHARED.iter().filter(move |(on, _)| *on == topic).map(|(_, section)| *section)
}

/// The tab that naming `section` opens on a computer whose box lists `listed` (nothing while it
/// isn't read): none where no tab draws it. Only one its box lists is ever on Advanced for want
/// of a tab; any other would land there with nothing about it.
pub fn tab_for(section: &str, listed: &[Section]) -> Option<&'static Tab> {
    if off_tabs(section) {
        return None;
    }
    match listed.iter().find(|each| each.id == section) {
        Some(each) => Some(tab_of(section, each.tab.as_deref())),
        None => TABS.iter().find(|tab| tab.id == section || tab.sections.contains(&section)),
    }
}

/// Whether a row may open `section` on a computer whose box lists `listed` (none: not read yet,
/// so by this app's table): it's drawn there, on a tab or a topic.
pub(crate) fn leads_to(section: &str, listed: Option<&[Section]>) -> bool {
    drawn_in_settings(section)
        && match listed {
            Some(listed) => listed.iter().any(|each| each.id == section),
            None => off_tabs(section) || tab_for(section, &[]).is_some(),
        }
}
