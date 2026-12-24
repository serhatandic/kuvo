//! The Sessions area's sidebar (Draft B): the search, then what's
//! waiting on you across projects ("Needs You"), then the box's sessions: each project with its
//! sessions nested under it (pinned raised to the top once and marked with a pin, then newest
//! first), and chats (pinned raised to top). Under the pointer (or while a row's menu/popover is
//! open), separated Pin and Archive buttons appear on the row (Unarchive and Delete… on an archived
//! one); right-click opens the full box-driven menu, and Rename / Delete confirm anchor as
//! popovers beneath the row. What's archived leaves the list but never the sidebar: "Archived", the
//! list's last line, opens it all, and the search finds it below the rest.


use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, InteractiveElement, IntoElement, KeyBinding, MouseButton,
    ParentElement, Pixels, SharedString, StatefulInteractiveElement, Styled, Window, actions, div,
    prelude::FluentBuilder as _, px,
};
use kuvo_box::search::SEARCHED_FROM;
use kuvo_box::session_actions::{Action, Actions};
use kuvo_box::sessions::{Facts, Listing, UNTITLED};
use kuvo_ui::{
    ActiveTheme, Button, ButtonSize, Icon, IconName, IconSize, StyledType, TextRole,
    menu::ContextMenuArea,
    row::{NAV_ROW_HEIGHT, NavRow, SectionHeader},
    small::status_dot,
    theme::{
        APCA_FAINT, APCA_MARK, ensure_minimum_contrast, radius, space,
    },
};

use crate::dots::Dot;
use crate::session_menu::{PopoverAnchor, row_anchored_popover};
use crate::time;
use crate::workspace::{Lists, Workspace};

actions!(sidebar, [WalkNext, WalkPrevious, WalkOpen, WalkLeave, WalkUnfold, WalkFold, FocusSearch]);

/// Default width of an area's sidebar.
pub const WIDTH: f32 = 272.;
pub const COMPACT_WIDTH: f32 = 64.;
const MAX_WIDTH: f32 = 440.;
const BOTS_COMPACT_BELOW: f32 = 216.;

pub(crate) fn preferred_width(saved: Option<f32>) -> Pixels {
    px(saved.filter(|width| width.is_finite()).unwrap_or(WIDTH).clamp(COMPACT_WIDTH, MAX_WIDTH))
}

pub(crate) fn fit_width(preferred: Pixels, viewport: Pixels, bots: bool) -> Pixels {
    let min = px(if bots { COMPACT_WIDTH } else { BOTS_COMPACT_BELOW });
    let room = viewport - crate::rail::WIDTH - px(1.) - crate::panel::CONVERSATION_NARROWEST;
    preferred.clamp(min, room.clamp(min, px(MAX_WIDTH)))
}

pub(crate) fn compact_bots(width: Pixels) -> bool {
    width < px(BOTS_COMPACT_BELOW)
}

pub(crate) fn visible_width(width: Pixels) -> Pixels {
    if compact_bots(width) { px(COMPACT_WIDTH) } else { width }
}

/// How many of a project's sessions show before "Show more", and of a session's sub-sessions
/// before "Show all".
pub const SHOWN: usize = 6;
/// What Chats' fold and "Show all" go by, beside the projects' folders (never a folder's path).
pub const CHATS: &str = "chats";
/// How many sessions "Needs You" shows before "N more", and what that row goes by.
pub const NEEDS_SHOWN: usize = 3;
pub const NEEDS: &str = "needs-you";
/// The one word that marks an archived session among others.
const ARCHIVED: &str = "Archived";
/// What "Show more" under the archived sessions a search found by name goes by.
pub const FOUND: &str = "found";
/// Where a row's words start past its mark: under the name of the folder over them.
const PAST_MARK: Pixels = px(24.);
/// The key context of the list while the keyboard walks it, and of the search around its field.
pub const CONTEXT: &str = "Sidebar";
pub const SEARCH: &str = "SidebarSearch";
pub(crate) const QUICK_SEARCH: &str = "SidebarQuickSearch";

/// The keys the sidebar takes: the list's while it has the keyboard, and the search field's arrows,
/// Return and Escape ahead of the field's own.
pub fn bind_keys(cx: &mut App) {
    let list = Some(CONTEXT);
    let search = format!("{SEARCH} > {}", kuvo_ui::text_field::CONTEXT);
    let search = Some(search.as_str());
    let quick = format!("{QUICK_SEARCH} > {}", kuvo_ui::text_field::CONTEXT);
    let quick = Some(quick.as_str());
    cx.bind_keys([
        KeyBinding::new("down", WalkNext, list),
        KeyBinding::new("up", WalkPrevious, list),
        KeyBinding::new("enter", WalkOpen, list),
        KeyBinding::new("escape", WalkLeave, list),
        KeyBinding::new("right", WalkUnfold, list),
        KeyBinding::new("left", WalkFold, list),
        KeyBinding::new("down", WalkNext, search),
        KeyBinding::new("up", WalkPrevious, search),
        KeyBinding::new("enter", WalkOpen, search),
        KeyBinding::new("escape", WalkLeave, search),
        KeyBinding::new("down", WalkNext, quick),
        KeyBinding::new("up", WalkPrevious, quick),
        KeyBinding::new("enter", WalkOpen, quick),
        KeyBinding::new("escape", WalkLeave, quick),
        KeyBinding::new("cmd-shift-f", FocusSearch, Some("Workspace")),
    ]);
}

/// One line of the sidebar's list, in the order it shows: what the keyboard walks, and what's
/// between (headers, quiet words).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Line {
    Header(&'static str),
    /// Quiet words: nothing matches, why a search couldn't be made.
    Quiet(String),
    /// A project with no sessions yet, under it.
    Empty(String),
    Project(String),
    /// The list's last line: opens the archived sessions.
    Archived,
    /// Over a project's archived sessions, or a computer's archived chats (`chats`), in that list.
    ArchivedGroup { key: String, title: String, chats: bool },
    /// "Show 10 more of 44" under archived sessions.
    MoreArchived { key: String, shown: usize, next: usize, total: usize },
    /// A session; `section` tells apart the section where it shows (`project`, `chat`, `found`,
    /// `archived-project`, `archived-chat`, `sub`: under the session it's a sub-session of),
    /// `nested`: under its project.
    Session { id: String, section: &'static str, nested: bool },
    /// "Show N more" under a project or Chats.
    More(String),
    /// "Show all N" under a session's first sub-sessions.
    AllSubs(String),
    /// "Show fewer" under a list "Show more" opened.
    Fewer(String),
    /// Why a list's next sessions couldn't be shown, under it.
    PageFailed { directory: String, why: String },
    /// A conversation whose words have the search, with the words around them.
    Found { id: String, snippet: String },
    /// The box is searching conversations.
    Searching,
    /// A session waiting on you, on top, with what it asks.
    Needs { id: String, asks: String },
}

impl Line {
    /// Whether the keyboard stops on it.
    pub fn walkable(&self) -> bool {
        // (Chats' header folds them, as a project's row does.)
        matches!(self, Line::Project(_) | Line::Header("Chats") | Line::Session { .. } | Line::AllSubs(_) | Line::More(_) | Line::Fewer(_) | Line::Found { .. } | Line::Needs { .. } | Line::Archived | Line::MoreArchived { .. })
    }

    /// What it's known by while the list changes under it.
    pub fn key(&self) -> String {
        match self {
            Line::Project(directory) => format!("project:{directory}"),
            Line::Archived => "archived".into(),
            Line::ArchivedGroup { key, .. } => format!("archived-group:{key}"),
            Line::MoreArchived { key, .. } => format!("more-archived:{key}"),
            Line::Session { id, section, .. } => format!("session-{section}:{id}"),
            Line::AllSubs(id) => format!("all-subs:{id}"),
            Line::More(directory) => format!("more:{directory}"),
            Line::Fewer(directory) => format!("fewer:{directory}"),
            Line::PageFailed { directory, .. } => format!("page-failed:{directory}"),
            Line::Found { id, .. } => format!("found:{id}"),
            Line::Header(title) => format!("header:{title}"),
            Line::Quiet(words) => format!("quiet:{words}"),
            Line::Empty(directory) => format!("empty:{directory}"),
            Line::Searching => "searching".into(),
            Line::Needs { id, .. } => format!("needs:{id}"),
        }
    }
}

/// The roots on the current page. Chats can still arrive without a page.
fn listed_roots(workspace: &Workspace, key: &str, all: &[String]) -> Vec<String> {
    if let Some(shown) = workspace.project_list(key) {
        return shown.to_vec();
    }
    if key != CHATS {
        return all.to_vec();
    }
    let ordered = raise_pinned(workspace.listing(), all);
    let shown = if workspace.shows_all_chats() { ordered.len() } else { ordered.len().min(SHOWN) };
    ordered[..shown].to_vec()
}

/// Whether a conversation the box counts unread (`unreadSessions`) is under a project (or Chats)
/// but not among the rows it shows: folded away, or past its "Show more". Its row then carries
/// the mark, so what the rail's dot counts can be found. (Not the open one: it's on screen.)
fn unread_hidden_under(workspace: &Workspace, key: &str) -> bool {
    let project = (key != CHATS).then_some(key);
    let opened = workspace.opened();
    let mut targets = workspace.listing().unread_under(project).filter(|target| opened != Some(target.session.as_str())).peekable();
    if targets.peek().is_none() {
        return false;
    }
    if workspace.is_collapsed(key) {
        return true;
    }
    let sidebar = workspace.listing().sidebar();
    let all = if key == CHATS { sidebar.chats.clone() } else { sidebar.projects.iter().find(|group| group.directory == key).map(|group| group.sessions.clone()).unwrap_or_default() };
    let shown = listed_roots(workspace, key, &all);
    // (One listed under a session that shows is there, or said by that one's own mark.)
    let listing = workspace.listing();
    targets.any(|target| !shown.iter().any(|root| *root == target.root || listing.sub_sessions(root).contains(&target.root)))
}

/// What `subs`, sub-sessions of `lead` that aren't listed under it now, have to say: one waiting on
/// you (unless that's said on top already), one at work, or a new reply. The row over them carries
/// it.
fn unlisted_mark(workspace: &Workspace, lead: &str, subs: &[String]) -> Option<(Dot, &'static str)> {
    let listing = workspace.listing();
    let any = |holds: &dyn Fn(&str, &Facts) -> bool| subs.iter().any(|id| listing.facts(id).is_some_and(|facts| holds(id, facts)));
    if !needs_you(workspace, lead) && any(&|id, facts| facts.asked.is_some() && !needs_you(workspace, id)) {
        Some((Dot::NeedsYou, "A sub-session is waiting on you"))
    } else if any(&|_, facts| facts.is_at_work() && facts.asked.is_none()) {
        Some((Dot::AtWork, "A sub-session is at work"))
    } else if any(&|id, _| listing.session_unread(id) && workspace.opened() != Some(id)) {
        Some((Dot::New, "A sub-session has a new reply"))
    } else {
        None
    }
}

/// Session `id`'s sub-sessions that aren't listed under it now: all of them while it's folded, and
/// those past "Show all" where it isn't.
fn unlisted_subs(workspace: &Workspace, id: &str) -> Vec<String> {
    let listing = workspace.listing();
    if !workspace.lists_sub_sessions() {
        let listed = subagent_lines(workspace, id);
        let subagents = listing.facts(id).and_then(|facts| facts.subagents.as_deref()).unwrap_or_default();
        return subagents.iter().filter(|sub| !listed.iter().any(|line| matches!(line, Line::Session { id, .. } if id == *sub))).cloned().collect();
    }
    let subs = listing.sub_sessions(id);
    let listed = if !workspace.is_unfolded(id) { 0 } else if workspace.shows_all_subs(id) { subs.len() } else { subs.len().min(SHOWN) };
    subs[listed..].to_vec()
}

/// The mark on a row that holds an unread conversation out of sight, as a session's own is drawn.
fn hidden_unread_mark(selector: String, cx: &App) -> AnyElement {
    div()
        .id(SharedString::from(format!("{selector}-mark")))
        .debug_selector(move || selector)
        .flex()
        .items_center()
        .justify_center()
        .w(px(16.))
        .tooltip(|_, cx| kuvo_ui::menu::Tooltip::new("New reply").build(cx))
        .child(Dot::New.row(cx))
        .into_any_element()
}

/// Reorders `ids` so pinned sessions come first (keeping their relative newest-first order).
fn raise_pinned(listing: &Listing, ids: &[String]) -> Vec<String> {
    let is_pinned = |id: &String| listing.facts(id).is_some_and(Facts::is_pinned);
    ids.iter().filter(|id| is_pinned(id)).chain(ids.iter().filter(|id| !is_pinned(id))).cloned().collect()
}

/// The sessions "Needs You" lists now: the first few, or all of them once "N more" is pressed.
fn shown_needs(workspace: &Workspace) -> impl Iterator<Item = &kuvo_box::sessions::NeedsYou> {
    let most = if workspace.shows_all_needs() { usize::MAX } else { NEEDS_SHOWN };
    workspace.listing().needs_you().iter().take(most)
}

/// How many of `lines` are pinned over the rest: "Needs You", which stays while the list scrolls.
pub(crate) fn pinned(lines: &[Line]) -> usize {
    if lines.first() != Some(&Line::Header("Needs You")) {
        return 0;
    }
    lines.iter().skip(1).position(|line| !(matches!(line, Line::Needs { .. }) || matches!(line, Line::More(key) | Line::Fewer(key) if key == NEEDS))).map_or(lines.len(), |ix| ix + 1)
}

/// Whether a session waiting on you in `directory` shows nowhere: not on top in "Needs You", nor
/// among the project's rows (folded away, or past "Show more"). The project's own row then says so.
fn waiting_hidden_under(workspace: &Workspace, directory: &str, asking: usize) -> bool {
    if asking == 0 {
        return false;
    }
    if workspace.is_collapsed(directory) {
        return true;
    }
    let listing = workspace.listing();
    let all = listing.sidebar().projects.iter().find(|group| group.directory == directory).map(|group| group.sessions.clone()).unwrap_or_default();
    let shown = listed_roots(workspace, directory, &all);
    let seen = listing.needs_you().iter().map(|needs| needs.session.as_str())
        .filter(|id| listing.facts(id).is_some_and(|facts| facts.project.as_deref() == Some(directory)))
        // (A sub-session's is on its session's row while it's folded.)
        .filter(|id| needs_you(workspace, id) || shown.iter().any(|root| root == id || listing.sub_sessions(root).iter().any(|sub| sub == id)))
        .count();
    asking > seen
}

/// The list's lines as it shows them now: active sessions, archived sessions, or what a search finds.
pub fn lines(workspace: &Workspace, cx: &App) -> Vec<Line> {
    let query = workspace.search_text(cx);
    if !query.trim().is_empty() {
        return found_lines(workspace, query.trim(), workspace.archived_filter());
    }
    if workspace.archived_filter() {
        return archived_lines(workspace);
    }
    let listing = workspace.listing();
    let sidebar = listing.sidebar();
    let mut lines = Vec::new();
    // The sessions waiting on you across projects, as the box's list says them (`needsYou`): its
    // order, and what each asks in its words.
    if !listing.needs_you().is_empty() {
        lines.push(Line::Header("Needs You"));
        lines.extend(shown_needs(workspace).map(|needs| Line::Needs { id: needs.session.clone(), asks: needs.asks.summary.clone() }));
        if listing.needs_you().len() > NEEDS_SHOWN {
            lines.push(if workspace.shows_all_needs() { Line::Fewer(NEEDS.to_owned()) } else { Line::More(NEEDS.to_owned()) });
        }
    }
    // Draft B: a pinned session keeps its place once inside its project (or Chats) and is raised to its top.
    // (Its heading shows with none too: its + adds the first.)
    lines.push(Line::Header("Projects"));
    for group in &sidebar.projects {
        lines.push(Line::Project(group.directory.clone()));
        if workspace.is_collapsed(&group.directory) {
            continue;
        }
        if group.sessions.is_empty() {
            lines.push(Line::Empty(group.directory.clone()));
            continue;
        }
        // The project’s page already puts pinned sessions first.
        let shown = listed_roots(workspace, &group.directory, &group.sessions);
        for id in &shown {
            lines.push(Line::Session { id: id.clone(), section: "project", nested: true });
            if workspace.lists_sub_sessions() {
                lines.extend(sub_lines(workspace, id));
            } else {
                lines.extend(subagent_lines(workspace, id));
            }
        }
        lines.extend(list_end(workspace, &group.directory));
    }
    // Chats fold and show their first few as a project's list does, in their box's order; their
    // header shows with none too, for its + (a first chat).
    {
        lines.push(Line::Header("Chats"));
        if !workspace.is_collapsed(CHATS) {
            for id in listed_roots(workspace, CHATS, &sidebar.chats) {
                let subs = sub_lines(workspace, &id);
                lines.push(Line::Session { id, section: "chat", nested: false });
                lines.extend(subs);
            }
            if workspace.project_list(CHATS).is_some() {
                lines.extend(list_end(workspace, CHATS));
            } else if sidebar.chats.len() > SHOWN {
                lines.push(Line::More(CHATS.to_owned()));
            }
        }
    }
    if listing.archived_yours().next().is_some() {
        lines.push(Line::Archived);
    }
    lines
}

/// What's under a list its box cuts: "Show more" while there's more, "Show fewer" once it's
/// opened, and why its next sessions couldn't be shown.
fn list_end(workspace: &Workspace, key: &str) -> Vec<Line> {
    let mut lines = Vec::new();
    if workspace.more_of(key).is_some() {
        lines.push(Line::More(key.to_owned()));
    }
    if workspace.shows_more(key) {
        lines.push(Line::Fewer(key.to_owned()));
    }
    if let (_, Some(why)) = workspace.paging(key) {
        lines.push(Line::PageFailed { directory: key.to_owned(), why: why.to_owned() });
    }
    lines
}

/// An unfolded session's sub-sessions, under it in its box's order: the first few, then "Show all".
fn sub_lines(workspace: &Workspace, id: &str) -> Vec<Line> {
    if !workspace.is_unfolded(id) {
        return Vec::new();
    }
    let subs = workspace.listing().sub_sessions(id);
    let all = workspace.shows_all_subs(id) || subs.len() <= SHOWN;
    let shown = if all { subs.len() } else { SHOWN };
    let mut lines: Vec<Line> = subs[..shown].iter().map(|sub| Line::Session { id: sub.clone(), section: "sub", nested: true }).collect();
    if !all {
        lines.push(Line::AllSubs(id.to_owned()));
    }
    lines
}

/// Where the session is that the sub-session (or "Show all") at `at` is under.
pub(crate) fn lead_line(lines: &[Line], at: usize) -> Option<usize> {
    let under = |line: &Line| matches!(line, Line::Session { section: "sub", .. } | Line::AllSubs(_));
    under(lines.get(at)?).then(|| lines[..at].iter().rposition(|line| !under(line))).flatten()
}

/// COMPAT(2027-06-22): A box before `sessions.sub-sessions` says only a session's subagents. They
/// show under it by themselves, as before: while it or one of them is open, each of them; else
/// those at work or waiting on you.
/// Goes when every supported box has `sessions.sub-sessions`.
fn subagent_lines(workspace: &Workspace, id: &str) -> Vec<Line> {
    let listing = workspace.listing();
    let Some(subagents) = listing.facts(id).and_then(|facts| facts.subagents.as_ref()) else { return Vec::new() };
    let opened = workspace.opened();
    let open = opened == Some(id) || opened.is_some_and(|open| subagents.iter().any(|sub| sub == open));
    subagents
        .iter()
        .filter(|sub| open || listing.facts(sub).is_some_and(Facts::is_ongoing))
        .map(|sub| Line::Session { id: sub.clone(), section: "sub", nested: true })
        .collect()
}

/// The archived sessions by project and Chats, in the box's order: the first few of each, then
/// "Show more". One named as another computer's is says which computer it's on.
fn archived_lines(workspace: &Workspace) -> Vec<Line> {
    let listing = workspace.listing();
    let groups: Vec<_> = listing.archived_yours().collect();
    let mut lines = Vec::new();
    for group in &groups {
        let chats = group.kind == "chat";
        let on = group.sessions.first().and_then(|id| listing.computer_of(id));
        let title = match on {
            Some(on) if groups.iter().filter(|each| each.title == group.title).count() > 1 => format!("{} · {}", group.title, on.name),
            _ => group.title.clone(),
        };
        let key = format!("{}:{}:{}", group.kind, on.map_or("", |on| on.id.as_str()), group.directory);
        lines.push(Line::ArchivedGroup { key: key.clone(), title, chats });
        lines.extend(first_archived(workspace, &key, &group.sessions, if chats { "archived-chat" } else { "archived-project" }));
    }
    lines
}

/// The first of `ids`, archived sessions, as far as "Show more" under them went, and that line
/// while there are more: thousands never draw at once, and what's under them stays near.
fn first_archived(workspace: &Workspace, key: &str, ids: &[String], section: &'static str) -> Vec<Line> {
    let steps = workspace.archived_more(key);
    // (As a project's list goes on: 10 more, then 20, then 40.)
    let step = 10usize << steps.min(16);
    let shown = (SHOWN + step - 10).min(ids.len());
    let mut lines: Vec<Line> = ids[..shown].iter().map(|id| Line::Session { id: id.clone(), section, nested: section == "archived-project" }).collect();
    if shown < ids.len() {
        lines.push(Line::MoreArchived { key: key.to_owned(), shown, next: step.min(ids.len() - shown), total: ids.len() });
    }
    lines
}

/// What a search finds: sessions by their names, then (from three characters) the conversations
/// the box found the words in, less those found by name. In each, archived ones are below the rest;
/// with `archived_only` (the archived list's own search) they're all there is.
fn found_lines(workspace: &Workspace, query: &str, archived_only: bool) -> Vec<Line> {
    let (listed, archived) = matched_sessions(workspace.listing(), query, workspace.finds());
    let listed = if archived_only { Matched::default() } else { listed };
    let named: Vec<Line> = listed.named.into_iter()
        .map(|id| Line::Session { id, section: "found", nested: false })
        .chain(first_archived(workspace, FOUND, &archived.named, "found"))
        .collect();
    let searched = query.chars().count() >= SEARCHED_FROM;
    let in_conversations: Vec<Line> = listed.said.into_iter().chain(archived.said)
        .map(|found| Line::Found { id: found.session.clone(), snippet: found.snippet.clone() })
        .collect();
    let mut lines = Vec::new();
    if !named.is_empty() || in_conversations.is_empty() {
        lines.push(Line::Header("Results"));
    }
    if named.is_empty() && in_conversations.is_empty() && !workspace.is_finding() {
        lines.push(Line::Quiet("Nothing matches.".into()));
    }
    lines.extend(named);
    let failed = workspace.find_failed();
    if searched && (workspace.is_finding() || !in_conversations.is_empty() || failed.is_some()) {
        lines.push(Line::Header("In Conversations"));
        if workspace.is_finding() {
            lines.push(Line::Searching);
        }
        lines.extend(in_conversations);
        if let Some(why) = failed {
            lines.push(Line::Quiet(format!("Conversations couldn’t be searched: {why}")));
        }
    }
    lines
}

/// What a search matched: sessions by title or project, and conversations by what was said in them.
#[derive(Default)]
pub(crate) struct Matched<'a> {
    pub named: Vec<String>,
    pub said: Vec<&'a kuvo_box::search::Found>,
}

/// The matches of both sidebar searches: the sessions in the lists, then the archived ones (not a
/// bot's, which stay with their bot).
pub(crate) fn matched_sessions<'a>(listing: &Listing, query: &str, finds: &'a [kuvo_box::search::Found]) -> (Matched<'a>, Matched<'a>) {
    let is_archived = |id: &str| listing.facts(id).is_some_and(Facts::is_archived);
    let (archived, listed): (Vec<_>, Vec<_>) = listing.named(query).into_iter().partition(|id| is_archived(id));
    let mut matched = (Matched { named: listed, said: Vec::new() }, Matched { named: archived, said: Vec::new() });
    for found in finds {
        let Some(facts) = listing.facts(&found.session) else { continue };
        let into = if !facts.is_archived() {
            &mut matched.0
        } else if facts.kind.is_project() || facts.kind.is_chat() {
            &mut matched.1
        } else {
            continue;
        };
        if !into.named.contains(&found.session) {
            into.said.push(found);
        }
    }
    matched
}

pub fn render(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) -> AnyElement {
    if workspace.client().gate().is_held() {
        return div().debug_selector(|| "held-sessions".into()).size_full().into_any_element();
    }
    let (needs, lists): (Vec<AnyElement>, Vec<AnyElement>) = match workspace.lists() {
        Lists::Loading => (Vec::new(), vec![loading("Loading sessions…".into())]),
        Lists::Waiting(why) => (Vec::new(), vec![loading(format!("Loading sessions… {why}"))]),
        Lists::Held => (Vec::new(), Vec::new()),
        Lists::Failed(why) if !workspace.listing().is_read() => (Vec::new(), vec![kuvo_ui::CouldntLoad::new("sessions-failed", why.clone()).dense().into_any_element()]),
        _ => sessions(workspace, window, cx),
    };
    let archived = workspace.archived_filter();
    let action_error = workspace.session_menu().action_error.clone();
    let toast = workspace.just_archived().map(|just| {
        kuvo_ui::Toast::new(format!("archived-toast-{}", just.id), format!("Archived “{}”", just.title))
            .action(Button::new("undo-archive", "Undo").on_click(cx.listener(|this, _, window, cx| this.undo_archive(window, cx))))
    });

    div()
        .id("sidebar")
        .relative()
        .on_action(cx.listener(|this, _: &WalkNext, window, cx| this.walk(1, window, cx)))
        .on_action(cx.listener(|this, _: &WalkPrevious, window, cx| this.walk(-1, window, cx)))
        .on_action(cx.listener(|this, _: &WalkOpen, window, cx| this.open_walked(window, cx)))
        .on_action(cx.listener(|this, _: &WalkLeave, window, cx| this.leave_walk(window, cx)))
        .on_action(cx.listener(|this, _: &WalkUnfold, _, cx| this.unfold_walked(cx)))
        .on_action(cx.listener(|this, _: &WalkFold, _, cx| this.fold_walked(cx)))
        .flex()
        .flex_col()
        .size_full()
        .child(
            div()
                .flex()
                .flex_col()
                .gap(space::S2)
                .px(space::S2)
                .pt(space::S2)
                .pb(space::S2)
                .child(search_field(workspace, cx))
                .when(archived, |d| {
                    d.child(kuvo_ui::summary::SummaryHeader::new("showing-archived", "Archived", "Back to Sessions", cx.listener(|this, _, window, cx| this.leave_archived(false, window, cx))))
                })
                .when_some(action_error, |d, error| {
                    let actions = div().flex().items_center().gap(space::S1)
                        .when(!error.failed_reads.is_empty(), |buttons| buttons.child(
                            Button::new("retry-session-error", "Try Again").ghost().size(ButtonSize::Small)
                                .on_click(cx.listener(move |this, _, _, cx| this.retry_read(error.failed_reads.clone(), cx))),
                        ))
                        .child(Button::new("dismiss-session-error", "Dismiss").ghost().size(ButtonSize::Small)
                            .on_click(cx.listener(|this, _, _, cx| this.clear_action_error(cx))));
                    d.child(div().px(space::S2).child(
                        kuvo_ui::Notice::said("session-action-error", kuvo_ui::Tone::Error, error.words).below(actions),
                    ))
                }),
        )
        // What waits on you stays put while the rest scrolls under it. (All of many scrolls in its
        // own room, so the list always keeps some.)
        .when(!needs.is_empty(), |d| {
            d.child(
                div()
                    .id("sidebar-needs-you")
                    .debug_selector(|| "sidebar-needs-you".into())
                    .track_scroll(workspace.needs_scroll())
                    .flex_none()
                    .max_h(gpui::relative(0.6))
                    .w_full()
                    .overflow_y_scroll()
                    .px(space::S2)
                    .children(needs),
            )
        })
        .child(
            div()
                .id("sidebar-lists")
                .debug_selector(|| "sidebar-lists".into())
                .key_context(CONTEXT)
                .track_focus(workspace.list_focus())
                .track_scroll(workspace.list_scroll())
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_y_scroll()
                .px(space::S2)
                .pb(space::S4)
                .children(lists),
        )
        .children(toast)
        .into_any_element()
}

/// The search: a field with its glass, and × to clear while it has words.
fn search_field(workspace: &Workspace, cx: &mut Context<Workspace>) -> AnyElement {
    div()
        .key_context(SEARCH)
        .child(kuvo_ui::SearchField::new("sidebar-search", workspace.search()).filled().on_clear(cx.listener(|this, _, window, cx| this.clear_search(window, cx))))
        .into_any_element()
}

/// The list's rows, one for each of its lines, so the keyboard can bring any into view: those
/// pinned over the list ("Needs You"), then the list's.
fn sessions(workspace: &mut Workspace, _window: &mut Window, cx: &mut Context<Workspace>) -> (Vec<AnyElement>, Vec<AnyElement>) {
    let lines = lines(workspace, cx);
    if lines.is_empty() {
        let message = if workspace.archived_filter() { "No archived sessions." } else { "No sessions yet." };
        return (Vec::new(), vec![kuvo_ui::Empty::new("sessions-none", message).dense().into_any_element()]);
    }
    if lines == [Line::Header("Projects")] {
        // (Nothing yet but the Projects heading, with its +.)
        return (Vec::new(), vec![line_row(workspace, &lines[0], false, cx), kuvo_ui::Empty::new("sessions-none", "No sessions yet.").dense().into_any_element()]);
    }
    let cursor = workspace.walked().map(str::to_owned);
    let mut rows: Vec<AnyElement> = lines
        .iter()
        .map(|line| line_row(workspace, line, cursor.as_deref() == Some(line.key().as_str()), cx))
        .collect();
    let list = rows.split_off(pinned(&lines));
    (rows, list)
}

/// What "Show more" under a project says: the whole list where its next page is the rest of it
/// ("Show all 16"), otherwise the next page and how many there are in all ("Show 10 more of 44").
fn more_words(shown: u64, count: u64, total: Option<u64>) -> String {
    match total {
        Some(total) if shown + count >= total => format!("Show all {total}"),
        Some(total) => format!("Show {count} more of {total}"),
        None => format!("Show {count} more"),
    }
}

/// The Projects header, as the row under the pointer and its menu's key.
const PROJECTS_ROW: &str = "header-projects";

fn line_row(workspace: &mut Workspace, line: &Line, cursor: bool, cx: &mut Context<Workspace>) -> AnyElement {
    let c = cx.theme().colors.clone();
    let row: AnyElement = match line {
        Line::Header("Needs You") => {
            let count = workspace.listing().needs_you().len();
            div()
                .debug_selector(|| "header-Needs You".into())
                .child(SectionHeader::new("header-Needs You", "Needs You").count(count.to_string()))
                .into_any_element()
        }
        Line::Header("Projects") => {
            // Create Project: its sheet, with folders on any one of your computers.
            let can = workspace.can_add_project();
            let add = Button::icon_only("add-project", IconName::Plus, "Create Project")
                .ghost()
                .size(ButtonSize::Small)
                .icon_size(IconSize::Medium)
                .tooltip("Create Project")
                .disabled(!can)
                .on_click(cx.listener(|this, _, window, cx| this.add_project(window, cx)));
            // Its menu, from a ••• under the pointer and from a right-click: Mark All as Read, on
            // every computer. (The ••• is there only under the pointer or while its menu is open,
            // as a session row's actions are: never pressed unseen.)
            let build = projects_menu(cx);
            let handle = workspace.session_menu_mut().row_menu_handle(PROJECTS_ROW);
            let hovered = workspace.session_menu().hovered_row.as_deref() == Some(PROJECTS_ROW);
            let hover = c.pressed;
            let more = (hovered || handle.is_open()).then(|| {
                let more = div()
                    .id("projects-more")
                    .debug_selector(|| "projects-more".into())
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(22.))
                    .rounded(radius::SMALL)
                    .hover(move |s| s.bg(hover))
                    .tooltip(|_, cx| kuvo_ui::menu::Tooltip::new("More actions").build(cx))
                    .child(Icon::new(IconName::More).color(c.icon));
                kuvo_ui::menu::PopoverMenu::new("projects-menu", more, build.clone()).with_handle(handle).align_right()
            });
            let actions = div().flex().items_center().gap(space::S0_5).children(more).child(div().debug_selector(|| "add-project".into()).child(add));
            let header = div()
                .id("header-projects")
                .group("header-projects")
                .debug_selector(|| "header-Projects".into())
                .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                    if *hovered {
                        this.set_hovered_row(Some(PROJECTS_ROW.to_owned()), cx);
                    } else if this.session_menu().hovered_row.as_deref() == Some(PROJECTS_ROW) {
                        this.set_hovered_row(None, cx);
                    }
                }))
                .child(SectionHeader::new("header-Projects", "Projects").action(actions));
            crate::shot_points::capture("header-projects".into(), div().child(ContextMenuArea::new("ctx-projects", header, build))).into_any_element()
        }
        // (Chats fold as a project does: its header opens and closes them.)
        Line::Header("Chats") => {
            let collapsed = workspace.is_collapsed(CHATS);
            let fold = kuvo_ui::Disclosure::new(!collapsed).nav().strong();
            // New Chat: a session in no project, as a project's + starts one in it.
            let add = Button::icon_only("new-chat", IconName::Plus, "New Chat")
                .ghost()
                .size(ButtonSize::Small)
                .icon_size(IconSize::Medium)
                .tooltip("New Chat")
                .disabled(workspace.client().gate().is_held())
                .on_click(cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    this.new_chat(window, cx);
                }));
            // (Its presses are its own, disabled too: Chats don't fold.)
            let add = div().id("new-chat-place").debug_selector(|| "new-chat".into())
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(|_, _, cx| cx.stop_propagation())
                .child(add);
            // (Folded with an unread chat in it: its mark, as a folded project's.)
            let unread = (collapsed && unread_hidden_under(workspace, CHATS)).then(|| hidden_unread_mark("chats-unread".into(), cx));
            let fold = div().flex().items_center().gap(space::S0_5).child(add).child(fold);
            div()
                .id("header-chats-fold")
                .debug_selector(|| "header-Chats".into())
                // (Where the keyboard is: a wash, without moving the rows under it.)
                .rounded(radius::NAV)
                .when(cursor, |d| d.bg(c.hover))
                .cursor_pointer()
                .on_click(cx.listener(|this, _, _, cx| this.toggle_project(CHATS, cx)))
                .child(SectionHeader::new("header-Chats", "Chats").action(fold).when_some(unread, |header, unread| header.mark(unread)))
                .into_any_element()
        }
        Line::Header(title) => {
            let selector = format!("header-{title}");
            div()
                .debug_selector(move || selector)
                .child(SectionHeader::new(SharedString::from(format!("header-{title}")), *title))
                .into_any_element()
        }
        Line::Quiet(words) => kuvo_ui::Empty::new("sessions-quiet", words.clone()).dense().into_any_element(),
        Line::Searching => kuvo_ui::small::LoadingLabel::new("session-search", "Searching conversations…").compact().into_any_element(),
        Line::Empty(directory) => kuvo_ui::Empty::new(SharedString::from(format!("project-empty-{directory}")), "No sessions yet.").dense().into_any_element(),
        // (Quiet, and only there while something's archived: no count, no mark.)
        Line::Archived => {
            let row = NavRow::new("archived", "Archived")
                .icon(IconName::Archive)
                .trailing(kuvo_ui::OpensMark::new())
                .muted(true)
                .cursor(cursor)
                .on_click(cx.listener(|this, _, window, cx| this.open_archived(false, window, cx)));
            div().debug_selector(|| "open-archived".into()).pt(space::S2).child(row).into_any_element()
        }
        Line::MoreArchived { key, shown, next, total } => {
            let (selector, more) = (format!("more-archived-{key}"), key.clone());
            let label = more_words(*shown as u64, *next as u64, Some(*total as u64));
            let row = NavRow::new(SharedString::from(selector.clone()), label)
                .leading(div())
                .muted(true)
                .cursor(cursor)
                .on_click(cx.listener(move |this, _, _, cx| this.show_more_archived(&more, cx)));
            div().debug_selector(move || selector).child(row).into_any_element()
        }
        Line::ArchivedGroup { key, title, chats: true } => {
            let selector = format!("header-{title}");
            div()
                .debug_selector(move || selector)
                .child(SectionHeader::new(SharedString::from(format!("header-{key}")), title.clone()))
                .into_any_element()
        }
        Line::ArchivedGroup { title, .. } => {
            let name = title.clone();
            let selector = format!("archived-project-{name}");
            div()
                .debug_selector(move || selector)
                .flex()
                .items_center()
                .gap(space::S2)
                .h(NAV_ROW_HEIGHT)
                .px(space::S2)
                .text_role(TextRole::RowLabel)
                .text_color(c.text)
                .child(Icon::new(IconName::Folder).size(IconSize::Nav).color(c.icon))
                .child(div().flex_1().min_w_0().truncate().child(name))
                .into_any_element()
        }
        Line::Project(directory) => {
            let listing = workspace.listing();
            let sidebar = listing.sidebar();
            let Some(group) = sidebar.projects.iter().find(|group| &group.directory == directory) else {
                return div().into_any_element();
            };
            let collapsed = workspace.is_collapsed(directory);
            // The project's sums are the box's (`projects[<dir>].{asking, working}`): how many of
            // its sessions wait on you, and how many are at work.
            let (asking, working) = listing.project(directory).map_or((0, 0), |project| (project.asking, project.working));
            let name = group.name.clone();
            // (Named with its computer only where another project has the same name.)
            let label = match &group.computer {
                Some(computer) => format!("{} · {computer}", group.name),
                None => group.name.clone(),
            };
            let elsewhere = group.elsewhere;
            // (Amber only for what isn't said already: on top, or on a row of its own under this.)
            let trailing: Option<AnyElement> = if waiting_hidden_under(workspace, directory, asking) {
                Some(Dot::NeedsYou.mark(format!("project-asking-{name}"), None, cx))
            // (Unread before at work: what the rail counts can be found, though one runs again.)
            } else if collapsed && unread_hidden_under(workspace, directory) {
                Some(hidden_unread_mark(format!("project-unread-{name}"), cx))
            } else if collapsed && working > 0 {
                Some(Dot::AtWork.mark(format!("project-working-{name}"), None, cx))
            } else {
                None
            };
            let (toggle, start_in) = (directory.clone(), directory.clone());
            let header = NavRow::new(SharedString::from(format!("project-{directory}")), label)
                .icon(project_icon(collapsed))
                .cursor(cursor);
            // Its menu, from a ••• under the pointer and from a right-click, on every computer's:
            // its box says what can't be done now (another computer away, say).
            let build = project_menu(directory.clone(), cx);
            let more_selector = format!("project-{}-more", group.name);
            let hover = c.pressed;
            let more = div()
                .id(SharedString::from(format!("project-more-{directory}")))
                .debug_selector(move || more_selector)
                .flex()
                .items_center()
                .justify_center()
                .size(px(22.))
                .rounded(radius::SMALL)
                .hover(move |s| s.bg(hover))
                // (Its press is its own: the project doesn't fold.)
                .on_click(|_, _, cx| cx.stop_propagation())
                .tooltip(|_, cx| kuvo_ui::menu::Tooltip::new("Project actions").build(cx))
                .child(Icon::new(IconName::More).color(c.icon));
            let more = kuvo_ui::menu::PopoverMenu::new(SharedString::from(format!("project-menu-{directory}")), more, build.clone()).align_right();
            // (Another computer's project: a new session runs there, so it's off while that
            // computer can't be picked in Runs on, saying why.)
            let unreachable = elsewhere.then(|| not_there_now(workspace, directory)).flatten();
            let add = Button::icon_only(SharedString::from(format!("new-in-{directory}")), IconName::Plus, format!("New session in {}", group.name))
                .disabled(workspace.client().gate().is_held() || unreachable.is_some())
                .when_some(unreachable, |button, why| button.tooltip(why))
                .size(ButtonSize::Small)
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.new_session(Some(start_in.clone()), window, cx);
                }));
            let mut header = header
                .hover_trailing(div().flex().items_center().gap(space::S0_5).child(more).child(add))
                .on_click(cx.listener(move |this, _, _, cx| this.toggle_project(&toggle, cx)));
            if let Some(trailing) = trailing {
                header = header.trailing(trailing);
            }
            let selector = format!("project-{}", group.name);
            let header: AnyElement = ContextMenuArea::new(SharedString::from(format!("ctx-project-{directory}")), header, build).into_any_element();
            crate::shot_points::capture(selector.clone(), div().debug_selector(move || selector).child(header)).into_any_element()
        }
        Line::Session { id, section, .. } => session_row(workspace, id, section, cursor, cx),
        Line::AllSubs(lead) => {
            let label = format!("Show all {}", workspace.listing().sub_sessions(lead).len());
            let mark = unlisted_mark(workspace, lead, &unlisted_subs(workspace, lead)).map(|(dot, words)| dot.mark(format!("all-subs-mark-{lead}"), Some(words.into()), cx));
            let selector = format!("all-subs-{lead}");
            let all = lead.clone();
            let mut row = NavRow::new(SharedString::from(selector.clone()), label)
                .leading(div())
                .muted(true)
                .cursor(cursor)
                .on_click(cx.listener(move |this, _, _, cx| this.show_all_subs(&all, cx)));
            if let Some(mark) = mark {
                row = row.trailing(mark);
            }
            div().debug_selector(move || selector).child(row).into_any_element()
        }
        Line::More(key) | Line::Fewer(key) if key == NEEDS => {
            let more = workspace.listing().needs_you().len().saturating_sub(NEEDS_SHOWN);
            let (selector, label) = match line {
                Line::More(_) => ("needs-more", format!("{more} more")),
                _ => ("needs-fewer", "Show fewer".to_owned()),
            };
            let said = format!("{selector}-{more}");
            let row = NavRow::new(selector, label).leading(div()).muted(true).cursor(cursor).on_click(cx.listener(|this, _, _, cx| this.toggle_all_needs(cx)));
            div().debug_selector(move || said).child(div().debug_selector(move || selector.into()).child(row)).into_any_element()
        }
        Line::More(directory) if workspace.project_list(directory).is_some() => {
            let count = workspace.more_of(directory).map_or(0, |more| more.count);
            let shown = workspace.project_list(directory).map_or(0, |list| list.len() as u64);
            let (asking, _) = workspace.paging(directory);
            let label = if asking { "Showing more…".to_owned() } else { more_words(shown, count, workspace.total_of(directory)) };
            let more = directory.clone();
            let selector = format!("more-{directory}");
            let said = format!("more-words-{label}");
            let unread = unread_hidden_under(workspace, directory).then(|| hidden_unread_mark(format!("more-unread-{directory}"), cx));
            let mut row = NavRow::new(SharedString::from(format!("more-{directory}")), label)
                .leading(div())
                .muted(true)
                .cursor(cursor)
                .on_click(cx.listener(move |this, _, _, cx| this.show_more(&more, cx)));
            if let Some(unread) = unread {
                row = row.trailing(unread);
            }
            div().debug_selector(move || said).child(div().debug_selector(move || selector).child(row)).into_any_element()
        }
        Line::Fewer(directory) => {
            let fewer = directory.clone();
            let selector = format!("fewer-{directory}");
            let row = NavRow::new(SharedString::from(format!("fewer-{directory}")), "Show fewer")
                .leading(div())
                .muted(true)
                .cursor(cursor)
                .on_click(cx.listener(move |this, _, _, cx| this.show_fewer(&fewer, cx)));
            div().debug_selector(move || selector).child(row).into_any_element()
        }
        Line::PageFailed { directory, why } => kuvo_ui::CouldntLoad::new(SharedString::from(format!("page-failed-{directory}")), format!("Couldn’t show more: {why}")).dense().into_any_element(),
        Line::More(directory) => {
            let count = workspace.listing().sidebar().chats.len();
            let label = if workspace.shows_all_chats() { "Show fewer".to_owned() } else { format!("Show all {count}") };
            let toggle = directory.clone();
            let selector = format!("more-{directory}");
            let unread = unread_hidden_under(workspace, directory).then(|| hidden_unread_mark(format!("more-unread-{directory}"), cx));
            let mut row = NavRow::new(SharedString::from(format!("more-{directory}")), label)
                .leading(div())
                .muted(true)
                .cursor(cursor)
                .on_click(cx.listener(move |this, _, _, cx| this.toggle_all(&toggle, cx)));
            if let Some(unread) = unread {
                row = row.trailing(unread);
            }
            div().debug_selector(move || selector).child(row).into_any_element()
        }
        Line::Found { id, snippet } => found_row(workspace, id, snippet, cursor, cx),
        Line::Needs { id, asks } => needs_row(workspace, id, asks, cursor, cx),
    };
    // Under a project, a row's mark sits below the folder and its words below the project's name.
    let words_only = matches!(line, Line::Empty(_) | Line::PageFailed { .. });
    // (A sub-session sits under its session, a step further in.)
    let sub = matches!(line, Line::Session { section: "sub", .. } | Line::AllSubs(_));
    div()
        .pb(space::S0_5)
        .child(div().when(sub, |d| d.pl(space::S4)).when(words_only, |d| d.pl(PAST_MARK)).child(row))
        .into_any_element()
}

fn active_row_popover(workspace: &Workspace, row_key: &str) -> Option<AnyElement> {
    let popover = workspace.session_menu().active_popover.as_ref()?;
    if !popover.is_at_row(row_key) {
        return None;
    }
    let content = match popover {
        crate::session_menu::ActivePopover::Rename { view, .. } => view.clone().into_any_element(),
        crate::session_menu::ActivePopover::Delete { view, .. } => view.clone().into_any_element(),
    };
    Some(row_anchored_popover(content))
}

fn hover_action_specs(actions: &Actions) -> Vec<Action> {
    if actions.held.is_some() {
        return Vec::new();
    }
    let has_archive = actions.actions.iter().any(|action| action.id == "archive");
    actions
        .actions
        .iter()
        .filter(|action| match action.id.as_str() {
            "pin" | "unpin" | "archive" | "unarchive" => true,
            "delete" => !has_archive,
            _ => false,
        })
        .cloned()
        .collect()
}

fn row_hover_actions(
    id: &str,
    row_key: &str,
    actions: &[Action],
    cx: &mut Context<Workspace>,
) -> AnyElement {
    let actions_id = SharedString::from(format!("actions-{row_key}"));
    let mut row = div()
        .id(actions_id)
        .flex()
        .flex_none()
        .items_center()
        .pl(space::S1)
        .gap(space::S2)
        // Keeping buttons strictly pointer-driven and stopping left mouse_down prevents a narrow-row
        // slip between buttons from opening the row or triggering adjacent actions.
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(|_, _, cx| cx.stop_propagation());

    for action in actions {
        let target_id = id.to_owned();
        let target_key = row_key.to_owned();
        let label = action.label.clone();
        match action.id.as_str() {
            "pin" | "unpin" => {
                let pinned = action.id == "unpin";
                row = row.child(
                    Button::icon_only(
                        SharedString::from(format!("pin-{row_key}")),
                        IconName::Pin,
                        label.clone(),
                    )
                    .ghost()
                    .size(ButtonSize::Small)
                    .selected(pinned)
                    .tooltip(label)
                    .on_click(cx.listener(move |this, _, _, cx| this.pin_session(&target_id, !pinned, cx))),
                );
            }
            "archive" => {
                row = row.child(
                    Button::icon_only(
                        SharedString::from(format!("archive-{row_key}")),
                        IconName::Archive,
                        label.clone(),
                    )
                    .ghost()
                    .size(ButtonSize::Small)
                    .tooltip(format!("{label} ⌘⌫"))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.archive_session(&target_id, true, window, cx)
                    })),
                );
            }
            "unarchive" => {
                row = row.child(
                    Button::icon_only(
                        SharedString::from(format!("unarchive-{row_key}")),
                        IconName::Undo,
                        label.clone(),
                    )
                    .ghost()
                    .size(ButtonSize::Small)
                    .tooltip(format!("{label} ⌘⌫"))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.archive_session(&target_id, false, window, cx)
                    })),
                );
            }
            "delete" => {
                let display_label = format!("{label}…");
                let confirm = action.confirm.clone();
                row = row.child(
                    Button::icon_only(
                        SharedString::from(format!("delete-{row_key}")),
                        IconName::Trash,
                        display_label.clone(),
                    )
                    .ghost()
                    .size(ButtonSize::Small)
                    .tooltip(format!("{display_label} ⇧⌘⌫"))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.run_delete_action(
                            &target_id,
                            confirm.clone(),
                            PopoverAnchor::Row(target_key.clone()),
                            window,
                            cx,
                        );
                    })),
                );
            }
            _ => {}
        }
    }

    row.into_any_element()
}

fn session_row(workspace: &mut Workspace, id: &str, section: &str, cursor: bool, cx: &mut Context<Workspace>) -> AnyElement {
    let c = cx.theme().colors.clone();
    let facts = workspace.listing().facts(id).cloned();
    let title = facts.as_ref().map_or(UNTITLED, Facts::shown_title).to_owned();
    // (At work as its box says: a subagent by its one rule, never for a command it only left running.)
    let running = facts.as_ref().is_some_and(Facts::is_at_work);
    let stalled = facts.as_ref().and_then(|facts| facts.stalled.as_ref());
    // (A quiet command may be working where its computer can't see: at work, saying how long.)
    let quiet = stalled.filter(|stalled| !stalled.warning).map(|stalled| {
        let since = time::relative(stalled.since, workspace.now(), time::Direction::Past).short;
        if since.is_empty() { stalled.words().to_owned() } else { format!("{} for {since}", stalled.words()) }
    });
    let stalled = stalled.filter(|stalled| stalled.warning);
    let asked = facts.as_ref().is_some_and(|facts| facts.asked.is_some());
    // Its sub-sessions, where it lists them under it (one level: never a sub-session's own), and
    // what those out of sight have to say.
    let folds = matches!(section, "project" | "chat");
    let subs = if folds { workspace.listing().sub_sessions(id).len() } else { 0 };
    let unfolded = subs > 0 && workspace.is_unfolded(id);
    let under = if folds { unlisted_mark(workspace, id, &unlisted_subs(workspace, id)) } else { None };
    // (What only a sub-session does is said by that one's own mark, or in `under`'s words.)
    let any_sub = |holds: fn(&Facts) -> bool| subs > 0 && workspace.listing().sub_sessions(id).iter().any(|sub| workspace.listing().facts(sub).is_some_and(holds));
    let asks = asked && !(facts.as_ref().is_some_and(|facts| facts.child_ask == Some(true)) && any_sub(|sub| sub.asked.is_some()));
    let works = running && !(facts.as_ref().is_some_and(|facts| facts.child_only == Some(true)) && any_sub(Facts::is_at_work));
    let unread = workspace.listing().session_unread(id);
    let pinned = facts.as_ref().is_some_and(Facts::is_pinned);
    let archived = facts.as_ref().is_some_and(Facts::is_archived);
    let unsent = workspace.is_unsent(id);
    // (Said on top, in "Needs You": no amber again here, and the open one is highlighted there only.)
    let on_top = needs_you(workspace, id);
    let selected = workspace.opened() == Some(id) && !on_top;

    let row_key = format!("session-{section}:{id}");
    let row_key_id = format!("session-{section}-{id}");
    let menu_handle = workspace.session_menu_mut().row_menu_handle(&row_key);
    let menu_open = menu_handle.is_open();
    let popover = active_row_popover(workspace, &row_key);
    let is_hovered = workspace.session_menu().hovered_row.as_deref() == Some(row_key.as_str());
    let gate_held = workspace.client().gate().is_held();
    let on = facts.as_ref().and_then(|facts| facts.on.clone());
    let hover_buttons = (!gate_held && on.as_ref().is_none_or(|on| on.manages()))
        .then(|| workspace.session_menu().cached_actions(id))
        .flatten()
        .map(hover_action_specs)
        .unwrap_or_default();
    let show_actions = (is_hovered || menu_open || popover.is_some()) && !hover_buttons.is_empty();
    let row_bg = if selected {
        Some(c.sidebar.blend(c.selected))
    } else if cursor || is_hovered || menu_open || popover.is_some() {
        Some(c.sidebar.blend(c.hover))
    } else {
        None
    };
    let on_row = |fg: gpui::Hsla, min: f32| match row_bg {
        Some(bg) => ensure_minimum_contrast(fg, bg, min),
        None => fg,
    };

    let dot = |dot: Dot, cx: &App| row_bg.map_or_else(|| dot.row(cx), |bg| dot.row_on(bg, cx));
    // (Each mark says what it means on hover, in the words the bots' marks use.)
    let (leading, means): (AnyElement, Option<SharedString>) = if unsent {
        (status_dot(on_row(c.danger, APCA_MARK)).into_any_element(), Some("Not sent yet".into()))
    } else if let Some(stalled) = stalled {
        (
            Icon::new(IconName::Warning).size(IconSize::Nav).color(on_row(c.warning, APCA_MARK)).into_any_element(),
            Some(SharedString::from(stalled.words().to_owned())),
        )
    } else if asks && !on_top {
        (dot(Dot::NeedsYou, cx), Some(Dot::NeedsYou.words().into()))
    } else if let Some((_, words)) = under.filter(|(under, _)| *under == Dot::NeedsYou) {
        (dot(Dot::NeedsYou, cx), Some(words.into()))
    } else if works && !asked {
        let means = quiet.map_or_else(|| SharedString::from(Dot::AtWork.words()), SharedString::from);
        let selector = format!("at-work-{section}-{id}");
        (div().debug_selector(move || selector).child(dot(Dot::AtWork, cx)).into_any_element(), Some(means))
    } else if let Some((_, words)) = under.filter(|(under, _)| *under == Dot::AtWork) {
        (dot(Dot::AtWork, cx), Some(words.into()))
    } else if unread && !selected && !asked {
        (dot(Dot::New, cx), Some("New reply".into()))
    } else if let Some((_, words)) = under {
        (dot(Dot::New, cx), Some(words.into()))
    } else if pinned {
        (Icon::new(IconName::Pin).size(IconSize::Nav).color(on_row(if selected { c.icon_on } else { c.text_faint }, APCA_FAINT)).into_any_element(), Some("Pinned".into()))
    } else {
        (div().into_any_element(), None)
    };
    // The arrow that folds its sub-sessions takes the mark's place under the pointer or the
    // keyboard. With no mark there, it rests on the open session's row and on an unfolded one.
    let pointed = is_hovered || menu_open || popover.is_some() || cursor;
    let fold = (subs > 0 && (pointed || (means.is_none() && (unfolded || workspace.opened() == Some(id))))).then(|| {
        let label = format!("{} {subs} sub-session{}", if unfolded { "Hide" } else { "Show" }, if subs == 1 { "" } else { "s" });
        // (The mark can't be pointed at while the arrow covers it: the arrow says it too.)
        let tooltip = match &means {
            Some(means) if means.as_ref() != "Pinned" => format!("{label} · {means}"),
            _ => label.clone(),
        };
        (label, tooltip)
    });
    let marked = under.filter(|(_, words)| fold.is_none() && means.as_ref().is_some_and(|means| means.as_ref() == *words)).map(|(dot, _)| format!("under-{dot:?}-{id}"));
    let leading: AnyElement = match means {
        Some(words) => div()
            .id(SharedString::from(format!("mark-{section}-{id}")))
            .when_some(marked, |d, selector| d.debug_selector(move || selector))
            .flex()
            .items_center()
            .tooltip(move |_, cx| kuvo_ui::menu::Tooltip::new(words.clone()).build(cx))
            .child(leading)
            .into_any_element(),
        None => leading,
    };
    // How long it's been still; at work it says no time (its dot says it works).
    // (Waiting on you, since it asked: the same time as on top.)
    let still = facts.as_ref().and_then(|facts| facts.asked.or_else(|| facts.still_since())).map(|since| time::relative(since, workspace.now(), time::Direction::Past).short);
    let when = match &on {
        Some(on) if on.updating => "Updating…".to_owned(),
        Some(on) if on.away => on.last_seen.map(|seen| format!("seen {}", time::relative(seen, workspace.now(), time::Direction::Past).short)).unwrap_or_default(),
        // (In Chats, where nothing else says which computer it's on.)
        Some(on) if matches!(section, "chat" | "archived-chat") => match still {
            Some(still) => format!("{} · {still}", on.name),
            None => on.name.clone(),
        },
        _ => still.unwrap_or_default(),
    };
    let when = match archived && section == "found" && !workspace.archived_filter() {
        true if when.is_empty() => ARCHIVED.to_owned(),
        true => format!("{ARCHIVED} · {when}"),
        false => when,
    };
    let opens = on.as_ref().is_none_or(|on| on.opens());
    let target = kuvo_box::moves::Target::new(kuvo_box::moves::Kind::Chat, id);
    let move_status = workspace.moves().read(cx).row_status(&target, cx);
    // Its pull request's one mark, before the time: a row with none gives its title the room.
    // Under the pointer, the row's buttons take the time's place and the mark stays beside them.
    let pull = facts.as_ref().and_then(|facts| facts.pull.as_ref());
    let slot = crate::session_card::slot(id, pull, row_bg, cx);
    let end: AnyElement = if let Some(status) = move_status {
        div().max_w(px(120.)).child(status).into_any_element()
    } else if show_actions {
        div().flex().flex_none().items_center().children(slot).child(row_hover_actions(id, &row_key, &hover_buttons, cx)).into_any_element()
    } else {
        let when_selector = format!("session-when-{section}-{id}");
        // (What it says, for tests: "Updating…", "seen 2h".)
        let said_selector = format!("session-said-{id}-{when}");
        let time = (!when.is_empty()).then(|| div()
            .debug_selector(move || when_selector)
            .child(div().debug_selector(move || said_selector))
            .flex()
            .flex_none()
            .justify_end()
            .min_w(px(crate::session_card::TIME_WIDTH))
            .text_role(TextRole::Meta)
            .text_color(on_row(c.text_faint, APCA_FAINT))
            .child(when));
        div().flex().flex_none().items_center().gap(space::S2).children(slot).children(time).into_any_element()
    };
    // The card the row shows once the pointer rests on it, beside the sidebar.
    let card = (opens && is_hovered && !menu_open && popover.is_none() && workspace.card().shows(&row_key)).then(|| {
        let folder = facts.as_ref().filter(|facts| !facts.kind.is_chat()).map(|facts| workspace.card().folder(on.as_ref().map(|on| on.id.as_str()), &facts.directory));
        let branch = facts.as_ref().and_then(|facts| facts.branch.clone().or_else(|| facts.pull.as_ref().and_then(|pull| pull.branch.clone())));
        let model = workspace.card().model(id).cloned();
        let computer = on.as_ref().map_or_else(|| workspace.box_name().to_string(), |on| on.name.clone());
        let updated = facts.as_ref().map(|facts| time::relative(facts.updated, workspace.now(), time::Direction::Past).words).filter(|words| !words.is_empty());
        let card = crate::session_card::card(
            crate::session_card::Seen {
                session: id,
                title: &title,
                computer: &computer,
                running,
                asked,
                folder: folder.as_deref(),
                branch: branch.as_deref(),
                pull,
                model: model.as_ref(),
                updated: updated.as_deref(),
            },
            cx,
        );
        crate::session_card::beside(id, card)
    });

    let open = id.to_owned();
    let hover_key = row_key.clone();
    let menu_session = id.to_owned();
    let menu_key = row_key.clone();
    let workspace_handle = cx.entity();

    let row = NavRow::new(SharedString::from(row_key.clone()), title)
        .leading(leading)
        .trailing(end)
        .selected(selected)
        .cursor(cursor)
        .hovered(is_hovered || menu_open || popover.is_some())
        .muted(archived)
        .tight_end(show_actions)
        .inert(!opens)
        .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
            if *hovered {
                this.set_hovered_row(Some(hover_key.clone()), cx);
            } else if this.session_menu().hovered_row.as_deref() == Some(hover_key.as_str()) {
                this.set_hovered_row(None, cx);
            }
        }))
        .on_click(cx.listener(move |this, _, window, cx| this.open_session(&open, window, cx)));
    let row = match fold {
        Some((label, tooltip)) => {
            let lead = id.to_owned();
            row.fold(unfolded, label, tooltip, cx.listener(move |this, _, _, cx| this.toggle_subs(&lead, cx)))
        }
        None => row,
    };

    let with_menu = ContextMenuArea::new(SharedString::from(format!("ctx-{row_key}")), row, move |window, cx| {
        workspace_handle.update(cx, |workspace, cx| workspace.open_row_menu(&menu_session, &menu_key, window, cx))
    })
    .with_handle(menu_handle);

    crate::shot_points::capture(row_key, div().relative())
        .debug_selector(move || row_key_id)
        .child(with_menu)
        .children(popover)
        .children(card)
        .into_any_element()
}

/// A conversation the search found words in: its title, and the words around them under it.
fn found_row(workspace: &mut Workspace, id: &str, snippet: &str, cursor: bool, cx: &mut Context<Workspace>) -> AnyElement {
    let facts = workspace.listing().facts(id).cloned();
    let title = facts.as_ref().map_or(UNTITLED, Facts::shown_title).to_owned();
    let archived = facts.as_ref().is_some_and(Facts::is_archived);
    // (In the archived list's own search every one is.)
    let marked = (archived && !workspace.archived_filter()).then(|| {
        let selector = format!("found-archived-{id}");
        div().debug_selector(move || selector).flex_none().text_role(TextRole::Meta).text_color(cx.theme().colors.text_faint).child(ARCHIVED)
    });
    let selected = workspace.opened() == Some(id);
    let open = id.to_owned();
    let row_key = format!("found:{id}");
    let selector = format!("found-{id}");
    let menu_handle = workspace.session_menu_mut().row_menu_handle(&row_key);
    let menu_open = menu_handle.is_open();
    let popover = active_row_popover(workspace, &row_key);
    let is_hovered = workspace.session_menu().hovered_row.as_deref() == Some(row_key.as_str());
    let hover_key = row_key.clone();
    let menu_session = id.to_owned();
    let menu_key = row_key.clone();
    let workspace_handle = cx.entity();

    let row = NavRow::new(SharedString::from(format!("found-{id}")), title)
        .detail(snippet.trim().to_owned(), 2)
        .selected(selected)
        .cursor(cursor)
        .hovered(is_hovered || menu_open || popover.is_some())
        .muted(archived)
        .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
            if *hovered {
                this.set_hovered_row(Some(hover_key.clone()), cx);
            } else if this.session_menu().hovered_row.as_deref() == Some(hover_key.as_str()) {
                this.set_hovered_row(None, cx);
            }
        }))
        .on_click(cx.listener(move |this, _, window, cx| this.open_session(&open, window, cx)));

    let row = match marked {
        Some(marked) => row.trailing(marked),
        None => row,
    };

    let with_menu = ContextMenuArea::new(SharedString::from(format!("ctx-{row_key}")), row, move |window, cx| {
        workspace_handle.update(cx, |workspace, cx| workspace.open_row_menu(&menu_session, &menu_key, window, cx))
    })
    .with_handle(menu_handle);

    div()
        .relative()
        .debug_selector(move || selector)
        .child(with_menu)
        .children(popover)
        .into_any_element()
}

/// The sessions still on their way: the loading line, at the rows' inset.
fn loading(words: String) -> AnyElement {
    div().px(space::S2).child(kuvo_ui::LoadingLabel::new("sessions-loading", words).compact()).into_any_element()
}

/// Whether `session` shows on top, in "Needs You".
fn needs_you(workspace: &Workspace, session: &str) -> bool {
    !workspace.archived_filter()
        && shown_needs(workspace).any(|needs| needs.session == session)
        && workspace.search_is_empty()
}

/// A session waiting on you, on top: its title, then its project and what it asks, in the box's words.
fn needs_row(workspace: &mut Workspace, id: &str, asks: &str, cursor: bool, cx: &mut Context<Workspace>) -> AnyElement {
    let c = cx.theme().colors.clone();
    let facts = workspace.listing().facts(id).cloned();
    let title = facts.as_ref().map_or(UNTITLED, Facts::shown_title).to_owned();
    let project = facts.as_ref().and_then(|facts| facts.project.clone()).map(|project| workspace.project_name(&project));
    let detail = match project {
        Some(project) if !asks.is_empty() => format!("{project} · {asks}"),
        Some(project) => project,
        None => asks.to_owned(),
    };
    let when = facts.as_ref().and_then(|facts| facts.asked).map(|asked| time::relative(asked, workspace.now(), time::Direction::Past).short).unwrap_or_default();
    let selected = workspace.opened() == Some(id);
    let (hover, selected_bg) = (c.hover, c.selected);
    let open = id.to_owned();
    let row_key = format!("needs:{id}");
    let selector = format!("needs-{id}");
    let menu_handle = workspace.session_menu_mut().row_menu_handle(&row_key);
    let menu_open = menu_handle.is_open();
    let popover = active_row_popover(workspace, &row_key);
    let is_hovered = workspace.session_menu().hovered_row.as_deref() == Some(row_key.as_str());
    let gate_held = workspace.client().gate().is_held();
    let hover_buttons = (!gate_held)
        .then(|| workspace.session_menu().cached_actions(id))
        .flatten()
        .map(hover_action_specs)
        .unwrap_or_default();
    let show_actions = (is_hovered || menu_open || popover.is_some()) && !hover_buttons.is_empty();
    let hover_key = row_key.clone();
    let menu_session = id.to_owned();
    let menu_key = row_key.clone();
    let workspace_handle = cx.entity();

    let row_bg = if selected {
        Some(c.sidebar.blend(selected_bg))
    } else if cursor || is_hovered || menu_open || popover.is_some() {
        Some(c.sidebar.blend(hover))
    } else {
        None
    };
    let when_color = row_bg.map_or(c.text_faint, |bg| ensure_minimum_contrast(c.text_faint, bg, APCA_FAINT));
    let end: AnyElement = if show_actions {
        row_hover_actions(id, &row_key, &hover_buttons, cx)
    } else {
        let said = format!("needs-when-{id}-{when}");
        div().debug_selector(move || said).flex_none().text_role(TextRole::Meta).text_color(when_color).child(when).into_any_element()
    };

    let mark = row_bg.map_or_else(|| Dot::NeedsYou.row(cx), |bg| Dot::NeedsYou.row_on(bg, cx));
    let row = NavRow::new(SharedString::from(format!("needs-{id}")), title)
        .detail(detail, 1)
        .leading(mark)
        .trailing(end)
        .selected(selected)
        .cursor(cursor)
        .hovered(is_hovered || menu_open || popover.is_some())
        .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
            if *hovered {
                this.set_hovered_row(Some(hover_key.clone()), cx);
            } else if this.session_menu().hovered_row.as_deref() == Some(hover_key.as_str()) {
                this.set_hovered_row(None, cx);
            }
        }))
        .on_click(cx.listener(move |this, _, window, cx| this.open_session(&open, window, cx)));

    let with_menu = ContextMenuArea::new(SharedString::from(format!("ctx-{row_key}")), row, move |window, cx| {
        workspace_handle.update(cx, |workspace, cx| workspace.open_row_menu(&menu_session, &menu_key, window, cx))
    })
    .with_handle(menu_handle);

    div()
        .relative()
        .debug_selector(move || selector)
        .child(with_menu)
        .children(popover)
        .into_any_element()
}

/// A project's menu, built as it opens: Mark as Read (its conversations only), and Remove
/// Project, which asks first.
fn project_menu(key: String, cx: &mut Context<Workspace>) -> impl Fn(&mut Window, &mut App) -> Entity<kuvo_ui::menu::Menu> + Clone + 'static {
    let workspace = cx.entity().downgrade();
    move |_: &mut Window, cx: &mut App| {
        let (workspace, key) = (workspace.clone(), key.clone());
        let (read, read_key) = (workspace.clone(), key.clone());
        cx.new(|cx| {
            kuvo_ui::menu::Menu::new(cx)
                .width(px(200.))
                .entry(kuvo_ui::menu::MenuEntry::new("Mark as Read").icon(IconName::Check).on_select(move |_, cx| {
                    read.update(cx, |workspace, cx| workspace.mark_project_read(&read_key, cx)).ok();
                }))
                .separator()
                .entry(kuvo_ui::menu::MenuEntry::new("Remove Project…").icon(IconName::Trash).destructive().on_select(move |window, cx| {
                    workspace.update(cx, |workspace, cx| workspace.ask_remove_project(&key, window, cx)).ok();
                }))
        })
    }
}

/// The Projects header's menu, for all your sessions: Mark All as Read, on every computer.
fn projects_menu(cx: &mut Context<Workspace>) -> impl Fn(&mut Window, &mut App) -> Entity<kuvo_ui::menu::Menu> + Clone + 'static {
    let workspace = cx.entity().downgrade();
    move |_: &mut Window, cx: &mut App| {
        let workspace = workspace.clone();
        cx.new(|cx| {
            kuvo_ui::menu::Menu::new(cx).width(px(200.)).entry(kuvo_ui::menu::MenuEntry::new("Mark All as Read").icon(IconName::Check).on_select(move |_, cx| {
                workspace.update(cx, |workspace, cx| workspace.mark_all_read(cx)).ok();
            }))
        })
    }
}

/// Why another computer's project can't have a new session now, in the words its conversations
/// use: its computer isn't answering (since when), is updating, or isn't one Runs on can reach.
/// None where it can.
fn not_there_now(workspace: &Workspace, directory: &str) -> Option<String> {
    let (key, _) = kuvo_box::sessions::project_elsewhere(directory)?;
    let row = workspace.runs_on().iter().find(|row| row.computer.id == key && !row.here);
    let name = row.map(|row| row.computer.name.clone())
        .or_else(|| workspace.listing().projects().get(directory).and_then(|project| project.on.as_ref()).map(|on| on.name.clone()))
        .unwrap_or_else(|| "Its computer".to_owned());
    match row {
        Some(row) if !row.away => None,
        Some(row) if row.updating => Some(format!("{name} is updating")),
        Some(row) => Some(match row.last_seen {
            Some(seen) => format!("{name} isn’t answering · seen {}", crate::time::relative(seen, workspace.now(), crate::time::Direction::Past).short),
            None => format!("{name} isn’t answering"),
        }),
        None => Some(format!("{name} can’t be reached now")),
    }
}

/// Keep the project recognizable as a folder in both disclosure states.
fn project_icon(collapsed: bool) -> IconName {
    if collapsed { IconName::Folder } else { IconName::FolderOpen }
}

#[cfg(test)]
mod project_icon_tests {
    use super::*;

    #[test]
    fn project_disclosure_keeps_a_folder_in_both_states() {
        assert_eq!(project_icon(true), IconName::Folder);
        assert_eq!(project_icon(false), IconName::FolderOpen);
    }
}
