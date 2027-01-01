//! The sessions of the one column, under the bots: first what waits on you, then each project with
//! its sessions nested under it (those you pinned on top, then newest first), Chats, and "Archived"
//! as the last line. What bots started is one line per project ("2,342 started by bots"), which
//! opens their page; the archived sessions have a page too ([`page_lines`]).
//!
//! Under the pointer, or while a row's menu or popover is open, a row shows Pin and Archive
//! (Unarchive and Delete… on an archived one); right-click opens the box's full menu.

use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, InteractiveElement, IntoElement, KeyBinding, MouseButton,
    ParentElement, Pixels, SharedString, StatefulInteractiveElement, Styled, Window, actions, div,
    prelude::FluentBuilder as _, px,
};
use kuvo_box::session_actions::{Action, Actions};
use kuvo_box::sessions::{Facts, Listing, UNTITLED};
use kuvo_ui::{
    ActiveTheme, Button, ButtonSize, Icon, IconName, IconSize, Raised as _, StyledType, TextRole,
    menu::ContextMenuArea,
    icon::Mark,
    row::{NAV_ROW_HEIGHT, NavRow},
    small::status_dot,
    theme::{
        APCA_FAINT, APCA_MARK, ensure_minimum_contrast, space,
    },
};

use crate::dots::Dot;
use crate::session_menu::{PopoverAnchor, row_anchored_popover};
use crate::time;
use crate::workspace::{Lists, SessionsPage, Workspace, by_bots_of, page_key};

actions!(sidebar, [WalkNext, WalkPrevious, WalkOpen, WalkLeave, WalkUnfold, WalkFold]);

/// The column's width, until it's dragged.
pub const WIDTH: f32 = 280.;
pub const COMPACT_WIDTH: f32 = 64.;
const MAX_WIDTH: f32 = 440.;
const BOTS_COMPACT_BELOW: f32 = 216.;

pub(crate) fn preferred_width(saved: Option<f32>) -> Pixels {
    px(saved.filter(|width| width.is_finite()).unwrap_or(WIDTH).clamp(COMPACT_WIDTH, MAX_WIDTH))
}

pub(crate) fn fit_width(preferred: Pixels, viewport: Pixels, bots: bool) -> Pixels {
    let min = px(if bots { COMPACT_WIDTH } else { BOTS_COMPACT_BELOW });
    let room = viewport - crate::panel::CONVERSATION_NARROWEST;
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
/// How many of the sessions waiting on you show on top before "N more", and what that row goes by.
pub const NEEDS_SHOWN: usize = 3;
pub const NEEDS: &str = "needs-you";
/// Where a row's words start past its mark: under the name of the folder over them.
const PAST_MARK: Pixels = px(24.);
/// The key context of a list the keyboard walks: the column's, and a page of sessions'.
pub const CONTEXT: &str = "Sidebar";

/// The keys of a list while it has the keyboard.
pub fn bind_keys(cx: &mut App) {
    let list = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new("down", WalkNext, list),
        KeyBinding::new("up", WalkPrevious, list),
        KeyBinding::new("enter", WalkOpen, list),
        KeyBinding::new("escape", WalkLeave, list),
        KeyBinding::new("right", WalkUnfold, list),
        KeyBinding::new("left", WalkFold, list),
    ]);
}

/// One line of a list of sessions, in the order it shows: what the keyboard walks, and the words
/// between.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Line {
    /// A session waiting on you, on top, with what it asks.
    Needs { id: String, asks: String },
    /// Nothing here yet: starts the first one.
    NewSession,
    Project(String),
    Chats,
    /// A project with no sessions yet, under it.
    Empty(String),
    /// A session; `section` is where it shows: under its `project` or Chats (`chat`), under the
    /// session it's a sub-session of (`sub`), or on a page (`by-bots`, `archived-project`,
    /// `archived-chat`).
    Session { id: String, section: &'static str },
    /// "Show N more" under a project or Chats.
    More(String),
    /// "Show all N" under a session's first sub-sessions.
    AllSubs(String),
    /// "Show fewer" under a list "Show more" opened.
    Fewer(String),
    /// Why a list's next sessions couldn't be shown, under it.
    PageFailed { directory: String, why: String },
    /// "2,342 started by bots" under a project or Chats: opens their page.
    ByBots(String),
    /// The column's last line: opens the archived sessions.
    Archived,
    /// Over a project's archived sessions, or a computer's archived chats (`chats`).
    ArchivedGroup { key: String, title: String, chats: bool },
    /// "Show 10 more of 44" under archived sessions.
    MoreArchived { key: String, shown: usize, next: usize, total: usize },
}

impl Line {
    /// Whether the keyboard stops on it.
    pub fn walkable(&self) -> bool {
        !matches!(self, Line::Empty(_) | Line::PageFailed { .. } | Line::ArchivedGroup { .. })
    }

    /// What it's known by while the list changes under it.
    pub fn key(&self) -> String {
        match self {
            Line::Needs { id, .. } => format!("needs:{id}"),
            Line::NewSession => "new-session".into(),
            Line::Project(directory) => format!("project:{directory}"),
            Line::Chats => "header:Chats".into(),
            Line::Empty(directory) => format!("empty:{directory}"),
            Line::Session { id, section } => format!("session-{section}:{id}"),
            Line::More(directory) => format!("more:{directory}"),
            Line::AllSubs(id) => format!("all-subs:{id}"),
            Line::Fewer(directory) => format!("fewer:{directory}"),
            Line::PageFailed { directory, .. } => format!("page-failed:{directory}"),
            Line::ByBots(project) => format!("by-bots:{project}"),
            Line::Archived => "archived".into(),
            Line::ArchivedGroup { key, .. } => format!("archived-group:{key}"),
            Line::MoreArchived { key, .. } => format!("more-archived:{key}"),
        }
    }

    /// The session it's a row of.
    pub fn session(&self) -> Option<&str> {
        match self {
            Line::Session { id, .. } | Line::Needs { id, .. } => Some(id),
            _ => None,
        }
    }

    /// Whether it's a session waiting on you on top, or the line that shows more of them.
    pub(crate) fn is_on_top(&self) -> bool {
        matches!(self, Line::Needs { .. }) || matches!(self, Line::More(key) | Line::Fewer(key) if key == NEEDS)
    }
}

/// The sessions bots started in a project or Chats, where the box keeps them apart from yours.
pub(crate) fn by_bots(workspace: &Workspace, key: &str) -> kuvo_box::sessions::ByBots {
    workspace.listing().by_bots((key != CHATS).then_some(key)).unwrap_or_default()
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
/// the mark. (Not the one on screen.)
fn unread_hidden_under(workspace: &Workspace, key: &str) -> bool {
    let project = (key != CHATS).then_some(key);
    let opened = workspace.in_sight();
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
    } else if any(&|id, _| listing.session_unread(id) && workspace.in_sight() != Some(id)) {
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

/// The sessions waiting on you that show on top: the first few, or all of them once "N more" is pressed.
fn shown_needs(workspace: &Workspace) -> impl Iterator<Item = &kuvo_box::sessions::NeedsYou> {
    let most = if workspace.shows_all_needs() { usize::MAX } else { NEEDS_SHOWN };
    workspace.listing().needs_you().iter().take(most)
}

/// Whether a session waiting on you in `directory` shows nowhere: not on top, nor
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

/// The column's lines as they show now: none while the list is on its way, or couldn't be read.
pub fn lines(workspace: &Workspace) -> Vec<Line> {
    let listing = workspace.listing();
    match workspace.lists() {
        Lists::Loading | Lists::Waiting(_) | Lists::Held => return Vec::new(),
        Lists::Failed(_) if !listing.is_read() => return Vec::new(),
        _ => {}
    }
    let sidebar = listing.sidebar();
    let mut lines = Vec::new();
    // Across projects, in the box's order, with what each asks in its words.
    lines.extend(shown_needs(workspace).map(|needs| Line::Needs { id: needs.session.clone(), asks: needs.asks.summary.clone() }));
    if listing.needs_you().len() > NEEDS_SHOWN {
        lines.push(if workspace.shows_all_needs() { Line::Fewer(NEEDS.to_owned()) } else { Line::More(NEEDS.to_owned()) });
    }
    let on_top = lines.len();
    for group in &sidebar.projects {
        lines.push(Line::Project(group.directory.clone()));
        if workspace.is_collapsed(&group.directory) {
            continue;
        }
        // The project’s page already puts pinned sessions first.
        let shown = listed_roots(workspace, &group.directory, &group.sessions);
        for id in &shown {
            lines.push(Line::Session { id: id.clone(), section: "project" });
            if workspace.lists_sub_sessions() {
                lines.extend(sub_lines(workspace, id));
            } else {
                lines.extend(subagent_lines(workspace, id));
            }
        }
        lines.extend(list_end(workspace, &group.directory));
        if by_bots(workspace, &group.directory).total > 0 {
            lines.push(Line::ByBots(group.directory.clone()));
        } else if shown.is_empty() {
            lines.push(Line::Empty(group.directory.clone()));
        }
    }
    let chats = listed_roots(workspace, CHATS, &sidebar.chats);
    let by_bots = by_bots(workspace, CHATS).total > 0;
    if !chats.is_empty() || by_bots {
        lines.push(Line::Chats);
        if !workspace.is_collapsed(CHATS) {
            for id in chats {
                let subs = sub_lines(workspace, &id);
                lines.push(Line::Session { id, section: "chat" });
                lines.extend(subs);
            }
            if workspace.project_list(CHATS).is_some() {
                lines.extend(list_end(workspace, CHATS));
            } else if sidebar.chats.len() > SHOWN {
                lines.push(Line::More(CHATS.to_owned()));
            }
            if by_bots {
                lines.push(Line::ByBots(CHATS.to_owned()));
            }
        }
    }
    if lines.len() == on_top {
        lines.push(Line::NewSession);
    }
    if listing.archived_yours().next().is_some() {
        lines.push(Line::Archived);
    }
    lines
}

/// The lines of a page of sessions.
pub fn page_lines(workspace: &Workspace, page: &SessionsPage) -> Vec<Line> {
    match page {
        SessionsPage::Archived => archived_lines(workspace),
        SessionsPage::BotsOf(project) => {
            let key = page_key(project);
            let mut lines: Vec<Line> = workspace.project_list(&key).unwrap_or_default().iter().map(|id| Line::Session { id: id.clone(), section: "by-bots" }).collect();
            if workspace.more_of(&key).is_some() {
                lines.push(Line::More(key.clone()));
            }
            // (Nothing read at all is the page's to say.)
            if let (_, Some(why)) = workspace.paging(&key)
                && !lines.is_empty()
            {
                lines.push(Line::PageFailed { directory: key, why: why.to_owned() });
            }
            lines
        }
    }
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
    let mut lines: Vec<Line> = subs[..shown].iter().map(|sub| Line::Session { id: sub.clone(), section: "sub" }).collect();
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
        .map(|sub| Line::Session { id: sub.clone(), section: "sub" })
        .collect()
}

/// The archived sessions by project and Chats, in the box's order: the first few of each, then
/// "Show more". Another computer's chats say which computer they're on, over them once, and so does
/// a project named as another is.
fn archived_lines(workspace: &Workspace) -> Vec<Line> {
    let listing = workspace.listing();
    let groups: Vec<_> = listing.archived_yours().collect();
    let mut lines = Vec::new();
    for group in &groups {
        let chats = group.kind == "chat";
        let on = group.sessions.first().and_then(|id| listing.computer_of(id));
        let title = match on {
            Some(on) if chats || groups.iter().filter(|each| each.title == group.title).count() > 1 => format!("{} · {}", group.title, on.name),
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
    let mut lines: Vec<Line> = ids[..shown].iter().map(|id| Line::Session { id: id.clone(), section }).collect();
    if shown < ids.len() {
        lines.push(Line::MoreArchived { key: key.to_owned(), shown, next: step.min(ids.len() - shown), total: ids.len() });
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

/// What the column shows under the bots: one element for each of its lines, so the keyboard can
/// bring any into view; or how the list stands while there's none.
pub(crate) fn rows(workspace: &mut Workspace, walks: bool, cx: &mut Context<Workspace>) -> Vec<AnyElement> {
    match workspace.lists() {
        Lists::Loading => return vec![loading("Loading sessions…".into())],
        Lists::Waiting(why) => return vec![loading(format!("Loading sessions… {why}"))],
        Lists::Held => return Vec::new(),
        Lists::Failed(why) if !workspace.listing().is_read() => return vec![kuvo_ui::CouldntLoad::new("sessions-failed", why.clone()).dense().into_any_element()],
        _ => {}
    }
    let lines = lines(workspace);
    let on_top = lines.iter().take_while(|line| line.is_on_top()).count();
    let mut rows = line_rows(workspace, &lines, walks, cx);
    // (A little room between what waits on you and the projects.)
    if on_top > 0 && let Some(last) = rows.get_mut(on_top - 1) {
        *last = div().pb(space::S1_5).child(std::mem::replace(last, gpui::Empty.into_any_element())).into_any_element();
    }
    rows
}

/// The rows of `lines`; the one the arrows are on is marked while the keyboard is there (`walks`).
pub(crate) fn line_rows(workspace: &mut Workspace, lines: &[Line], walks: bool, cx: &mut Context<Workspace>) -> Vec<AnyElement> {
    let cursor = workspace.walked().filter(|_| walks).map(str::to_owned);
    lines.iter().map(|line| line_row(workspace, line, cursor.as_deref() == Some(line.key().as_str()), cx)).collect()
}

/// What a session couldn't do as asked from its row: why, with Try Again where it can be. In the
/// column (`over_page` false), or over the foot of the page where the column has no room for it.
pub(crate) fn action_error(workspace: &Workspace, over_page: bool, cx: &mut Context<Workspace>) -> Option<AnyElement> {
    let error = workspace.session_menu().action_error.clone()?;
    let actions = div().flex().items_center().gap(space::S1)
        .when(!error.failed_reads.is_empty(), |buttons| buttons.child(
            Button::new("retry-session-error", "Try Again").ghost().size(ButtonSize::Small)
                .on_click(cx.listener(move |this, _, _, cx| this.retry_read(error.failed_reads.clone(), cx))),
        ))
        .child(Button::new("dismiss-session-error", "Dismiss").ghost().size(ButtonSize::Small)
            .on_click(cx.listener(|this, _, _, cx| this.clear_action_error(cx))));
    let notice = kuvo_ui::Notice::said("session-action-error", kuvo_ui::Tone::Error, error.words).below(actions);
    if !over_page {
        return Some(div().flex_none().px(space::S2).pt(space::S2).child(notice).into_any_element());
    }
    let card = div().occlude().w(px(360.)).max_w_full().popover_shell(cx).px(space::S3).py(space::S1).child(notice);
    Some(gpui::deferred(div().absolute().bottom(space::S5).left_0().right_0().px(space::S6).flex().justify_center().child(card)).into_any_element())
}

/// The word that a session was archived, with Undo.
pub(crate) fn archived_toast(workspace: &Workspace, cx: &mut Context<Workspace>) -> Option<kuvo_ui::Toast> {
    workspace.just_archived().map(|just| {
        kuvo_ui::Toast::new(format!("archived-toast-{}", just.id), format!("Archived “{}”", just.title))
            .action(Button::new("undo-archive", "Undo").on_click(cx.listener(|this, _, window, cx| this.undo_archive(window, cx))))
    })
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

fn line_row(workspace: &mut Workspace, line: &Line, cursor: bool, cx: &mut Context<Workspace>) -> AnyElement {
    let c = cx.theme().colors.clone();
    let row: AnyElement = match line {
        Line::NewSession => {
            let row = NavRow::new("new-session", "New Session")
                .icon(IconName::Compose)
                .muted(true)
                .cursor(cursor)
                .disabled(workspace.client().gate().is_held())
                .on_click(cx.listener(|this, _, window, cx| this.new_session(None, window, cx)));
            div().debug_selector(|| "new-session".into()).child(row).into_any_element()
        }
        // (Chats fold as a project does.)
        Line::Chats => {
            let collapsed = workspace.is_collapsed(CHATS);
            let build = all_menu(cx);
            let more = more_button("chats-menu", "chats-more".into(), "Chats actions", cursor, build.clone());
            // New Chat: a session in no project, as a project's + starts one in it.
            let add = Button::icon_only("new-chat", IconName::Plus, "New Chat")
                .tab_stop(cursor)
                .size(ButtonSize::Small)
                .tooltip("New Chat")
                .disabled(workspace.client().gate().is_held())
                .on_click(cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    this.new_chat(window, cx);
                }));
            let add = own_presses("new-chat-place", add).debug_selector(|| "new-chat".into());
            let mut header = NavRow::new("header-chats-fold", "Chats")
                .icon(IconName::Message)
                .strong()
                .unfolded(!collapsed)
                .cursor(cursor)
                .hover_trailing(div().flex().items_center().gap(space::S0_5).child(more).child(add))
                .on_click(cx.listener(|this, _, _, cx| this.toggle_project(CHATS, cx)));
            // (Folded with an unread chat in it: its mark, as a folded project's.)
            if collapsed && unread_hidden_under(workspace, CHATS) {
                header = header.said("New reply").trailing(hidden_unread_mark("chats-unread".into(), cx));
            }
            let handle = workspace.session_menu_mut().row_menu_handle(&line.key());
            let header = ContextMenuArea::new("ctx-chats", header, build).with_handle(handle);
            crate::shot_points::capture("header-chats".into(), div().debug_selector(|| "header-Chats".into()).child(header)).into_any_element()
        }
        Line::Empty(directory) => kuvo_ui::Empty::new(SharedString::from(format!("project-empty-{directory}")), "No sessions yet.").dense().into_any_element(),
        // (Quiet, with no mark of its own: one that waits on you shows on top.)
        Line::ByBots(project) => {
            let total = by_bots(workspace, project).total;
            let (selector, open) = (format!("by-bots-{project}"), project.clone());
            let page = SessionsPage::BotsOf(project.clone());
            let row = NavRow::new(SharedString::from(selector.clone()), format!("{} started by bots", crate::insights::grouped(total as u64)))
                .indent(1)
                .muted(true)
                .selected(workspace.shows_page(&page))
                .cursor(cursor)
                .on_click(cx.listener(move |this, _, window, cx| this.open_sessions_page(SessionsPage::BotsOf(open.clone()), window, cx)));
            div().debug_selector(move || selector).child(row).into_any_element()
        }
        // (Quiet, and only there while something's archived: no count, no mark.)
        Line::Archived => {
            let row = NavRow::new("archived", "Archived")
                .icon(IconName::Archive)
                .muted(true)
                .selected(workspace.shows_page(&SessionsPage::Archived))
                .cursor(cursor)
                .on_click(cx.listener(|this, _, window, cx| this.open_sessions_page(SessionsPage::Archived, window, cx)));
            div().debug_selector(|| "open-archived".into()).child(row).into_any_element()
        }
        Line::MoreArchived { key, shown, next, total } => {
            let (selector, more) = (format!("more-archived-{key}"), key.clone());
            let label = more_words(*shown as u64, *next as u64, Some(*total as u64));
            let row = NavRow::new(SharedString::from(selector.clone()), label)
                .leading(div())
                .surface(c.surface)
                .muted(true)
                .cursor(cursor)
                .on_click(cx.listener(move |this, _, _, cx| this.show_more_archived(&more, cx)));
            div().debug_selector(move || selector).child(row).into_any_element()
        }
        Line::ArchivedGroup { title, chats, .. } => {
            let name = title.clone();
            let selector = if *chats { format!("header-{name}") } else { format!("archived-project-{name}") };
            div()
                .debug_selector(move || selector)
                .flex()
                .items_center()
                .gap(space::S2)
                .h(NAV_ROW_HEIGHT)
                .px(space::S2)
                .text_role(TextRole::RowLabel)
                .medium()
                .text_color(c.text)
                .child(Icon::new(if *chats { IconName::Message } else { IconName::Folder }).size(IconSize::Nav).color(c.icon))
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
            // (At work for a bot: that bot's row says it.)
            let working = working.saturating_sub(by_bots(workspace, directory).working);
            let name = group.name.clone();
            // (Named with its computer only where another project has the same name.)
            let label = match &group.computer {
                Some(computer) => format!("{} · {computer}", group.name),
                None => group.name.clone(),
            };
            let elsewhere = group.elsewhere;
            // (Amber only for what isn't said already: on top, or on a row of its own under this.)
            let trailing: Option<(AnyElement, &'static str)> = if waiting_hidden_under(workspace, directory, asking) {
                Some((Dot::NeedsYou.mark(format!("project-asking-{name}"), None, cx), Dot::NeedsYou.words()))
            // (Unread before at work: a new reply can be found, though one runs again.)
            } else if collapsed && unread_hidden_under(workspace, directory) {
                Some((hidden_unread_mark(format!("project-unread-{name}"), cx), "New reply"))
            } else if collapsed && working > 0 {
                Some((Dot::AtWork.mark(format!("project-working-{name}"), None, cx), Dot::AtWork.words()))
            } else {
                None
            };
            let (toggle, start_in) = (directory.clone(), directory.clone());
            let header = NavRow::new(SharedString::from(format!("project-{directory}")), label)
                .icon(project_icon(collapsed))
                .strong()
                .unfolded(!collapsed)
                .cursor(cursor);
            // Its menu, from a ••• under the pointer and from a right-click, on every computer's:
            // its box says what can't be done now (another computer away, say).
            let build = project_menu(directory.clone(), cx);
            let more = more_button(SharedString::from(format!("project-menu-{directory}")), format!("project-{}-more", group.name), format!("{} actions", group.name), cursor, build.clone());
            // (Another computer's project: a new session runs there, so it's off while that
            // computer can't be picked in Runs on, saying why.)
            let unreachable = elsewhere.then(|| not_there_now(workspace, directory)).flatten();
            let add = Button::icon_only(SharedString::from(format!("new-in-{directory}")), IconName::Plus, format!("New session in {}", group.name))
                .disabled(workspace.client().gate().is_held() || unreachable.is_some())
                .when_some(unreachable, |button, why| button.tooltip(why))
                .size(ButtonSize::Small)
                .tab_stop(cursor)
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.new_session(Some(start_in.clone()), window, cx);
                }));
            let mut header = header
                .hover_trailing(div().flex().items_center().gap(space::S0_5).child(more).child(add))
                .on_click(cx.listener(move |this, _, _, cx| this.toggle_project(&toggle, cx)));
            if let Some((trailing, words)) = trailing {
                header = header.said(words).trailing(trailing);
            }
            let selector = format!("project-{}", group.name);
            let handle = workspace.session_menu_mut().row_menu_handle(&line.key());
            let header: AnyElement = ContextMenuArea::new(SharedString::from(format!("ctx-project-{directory}")), header, build).with_handle(handle).into_any_element();
            crate::shot_points::capture(selector.clone(), div().debug_selector(move || selector).child(header)).into_any_element()
        }
        Line::Session { id, section } => session_row(workspace, id, section, cursor, cx),
        Line::AllSubs(lead) => {
            let label = format!("Show all {}", workspace.listing().sub_sessions(lead).len());
            let mark = unlisted_mark(workspace, lead, &unlisted_subs(workspace, lead)).map(|(dot, words)| dot.mark(format!("all-subs-mark-{lead}"), Some(words.into()), cx));
            let selector = format!("all-subs-{lead}");
            let all = lead.clone();
            let mut row = NavRow::new(SharedString::from(selector.clone()), label)
                .indent(2)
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
            let row = NavRow::new(selector, label).indent(1).muted(true).cursor(cursor).on_click(cx.listener(|this, _, _, cx| this.toggle_all_needs(cx)));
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
            // (On a page of sessions, at the list's edge.)
            let on_page = by_bots_of(directory).is_some();
            let unread = unread_hidden_under(workspace, directory).then(|| hidden_unread_mark(format!("more-unread-{directory}"), cx));
            let mut row = NavRow::new(SharedString::from(format!("more-{directory}")), label)
                .indent(if on_page { 0 } else { 1 })
                .surface(if on_page { c.surface } else { c.sidebar })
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
                .indent(1)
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
                .indent(1)
                .muted(true)
                .cursor(cursor)
                .on_click(cx.listener(move |this, _, _, cx| this.toggle_all(&toggle, cx)));
            if let Some(unread) = unread {
                row = row.trailing(unread);
            }
            div().debug_selector(move || selector).child(row).into_any_element()
        }
        Line::Needs { id, asks } => needs_row(workspace, id, asks, cursor, cx),
    };
    let words_only = matches!(line, Line::Empty(_) | Line::PageFailed { .. });
    div()
        .pb(space::S0_5)
        .child(div().when(words_only, |d| d.pl(PAST_MARK)).child(row))
        .into_any_element()
}

/// The ••• of a project's row, or Chats', with its menu. Its press is its own: the row doesn't fold.
/// (Tab reaches it, and the + beside it, from the row the keyboard is on.)
fn more_button(id: impl Into<SharedString>, selector: String, label: impl Into<SharedString>, cursor: bool, menu: impl Fn(&mut Window, &mut App) -> Entity<kuvo_ui::menu::Menu> + 'static) -> gpui::Stateful<gpui::Div> {
    let (id, label) = (id.into(), label.into());
    let button = Button::icon_only(SharedString::from(format!("{id}-button")), IconName::More, label.clone()).ghost().size(ButtonSize::Small).tooltip(label).tab_stop(cursor);
    div()
        .id(SharedString::from(format!("{id}-place")))
        .debug_selector(move || selector)
        .on_click(|_, _, cx| cx.stop_propagation())
        .child(kuvo_ui::menu::PopoverMenu::button(id, button, menu).align_right())
}

/// Presses on `button` are its own, disabled too: the row under it does nothing.
fn own_presses(id: &'static str, button: Button) -> gpui::Stateful<gpui::Div> {
    div().id(id).on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()).on_click(|_, _, cx| cx.stop_propagation()).child(button)
}

/// The mark of the coding agent a session runs on, in a row's leading place; a quiet speech bubble
/// where its computer doesn't say which.
fn agent_mark(id: &str, facts: Option<&Facts>, quiet: bool, color: gpui::Hsla) -> AnyElement {
    let known = facts.and_then(|facts| facts.agent.as_deref()).and_then(crate::work_bars::session_mark);
    let selector = format!("agent-{id}-{}", known.map_or("unknown", |(service, ..)| service));
    let mark: AnyElement = match known {
        Some((_, path, tint)) => Mark::new(path).color(tint.unwrap_or(color)).into_any_element(),
        None => Icon::new(IconName::Message).size(IconSize::Nav).color(color).into_any_element(),
    };
    div().debug_selector(move || selector).flex_none().when(quiet, |d| d.opacity(0.6)).child(mark).into_any_element()
}

fn active_row_popover(workspace: &Workspace, row_key: &str) -> Option<AnyElement> {
    let popover = workspace.session_menu().active_popover.as_ref()?;
    if !popover.is_at_row(row_key) {
        return None;
    }
    Some(row_anchored_popover(popover.view().into_any_element()))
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

/// Whether a session's row in `section` is on a page of the main view, as wide as it is, and not
/// in the narrow column.
pub(crate) fn on_page(section: &str) -> bool {
    matches!(section, "by-bots" | "archived-project" | "archived-chat")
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
    let on_page = on_page(section);
    let base = if on_page { c.surface } else { c.sidebar };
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
    // (Said on top: no amber again here, and the open one is highlighted there only.)
    let on_top = !on_page && needs_you(workspace, id);
    let selected = workspace.opened_here() == Some(id) && !on_top;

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
        Some(base.blend(c.selected))
    } else if cursor || is_hovered || menu_open || popover.is_some() {
        Some(base.blend(c.hover))
    } else {
        None
    };
    let on_row = |fg: gpui::Hsla, min: f32| match row_bg {
        Some(bg) => ensure_minimum_contrast(fg, bg, min),
        None => fg,
    };

    let dot = |dot: Dot, cx: &App| row_bg.map_or_else(|| dot.row(cx), |bg| dot.row_on(bg, cx));
    // (Each mark says what it means on hover, in the words the bots' marks use.)
    let state: Option<(AnyElement, SharedString)> = if unsent {
        Some((status_dot(on_row(c.danger, APCA_MARK)).into_any_element(), "Not sent yet".into()))
    } else if let Some(stalled) = stalled {
        Some((
            Icon::new(IconName::Warning).size(IconSize::Nav).color(on_row(c.warning, APCA_MARK)).into_any_element(),
            SharedString::from(stalled.words().to_owned()),
        ))
    } else if asks && !on_top {
        Some((dot(Dot::NeedsYou, cx), Dot::NeedsYou.words().into()))
    } else if let Some((_, words)) = under.filter(|(under, _)| *under == Dot::NeedsYou) {
        Some((dot(Dot::NeedsYou, cx), words.into()))
    } else if works && !asked {
        let means = quiet.map_or_else(|| SharedString::from(Dot::AtWork.words()), SharedString::from);
        let selector = format!("at-work-{section}-{id}");
        Some((div().debug_selector(move || selector).child(dot(Dot::AtWork, cx)).into_any_element(), means))
    } else if let Some((_, words)) = under.filter(|(under, _)| *under == Dot::AtWork) {
        Some((dot(Dot::AtWork, cx), words.into()))
    } else if unread && workspace.in_sight() != Some(id) && !asked {
        let selector = format!("session-unread-{section}-{id}");
        Some((div().debug_selector(move || selector).child(dot(Dot::New, cx)).into_any_element(), "New reply".into()))
    } else {
        under.map(|(_, words)| (dot(Dot::New, cx), words.into()))
    };
    let means = state.as_ref().map(|(_, means)| means.clone());
    let marked = under.filter(|(_, words)| means.as_ref().is_some_and(|means| means.as_ref() == *words)).map(|(dot, _)| format!("under-{dot:?}-{id}"));
    let state = state.map(|(mark, words)| div()
        .id(SharedString::from(format!("mark-{section}-{id}")))
        .when_some(marked, |d, selector| d.debug_selector(move || selector))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(IconSize::Nav.pixels())
        .tooltip(move |_, cx| kuvo_ui::menu::Tooltip::new(words.clone()).build(cx))
        .child(mark));
    // The arrow that folds its sub-sessions takes its agent's place under the pointer or the
    // keyboard, and stays while they show.
    let pointed = is_hovered || menu_open || popover.is_some() || cursor;
    let fold = (subs > 0 && (pointed || unfolded)).then(|| format!("{} {subs} sub-session{}", if unfolded { "Hide" } else { "Show" }, if subs == 1 { "" } else { "s" }));
    let leading = agent_mark(id, facts.as_ref(), archived || !opens_now(facts.as_ref()), on_row(if selected { c.icon_on } else { c.icon }, APCA_FAINT));
    // How long it's been still, where its state's mark isn't in the time's place.
    let still = facts.as_ref().and_then(|facts| facts.asked.or_else(|| facts.still_since())).map(|since| time::relative(since, workspace.now(), time::Direction::Past).short).filter(|_| state.is_none());
    let when = match &on {
        Some(on) if on.updating => "Updating…".to_owned(),
        Some(on) if on.away => on.last_seen.map(|seen| format!("seen {}", time::relative(seen, workspace.now(), time::Direction::Past).short)).unwrap_or_default(),
        // (Away from its project's computer, in its place there: where it is.)
        Some(on) if facts.as_ref().is_some_and(|facts| facts.home.is_some()) => on.name.clone(),
        // (In Chats, where nothing else says which computer it's on. Archived chats' heading does.)
        Some(on) if section == "chat" || section == "by-bots" && facts.as_ref().is_some_and(|facts| facts.kind.is_chat()) => match still {
            Some(still) => format!("{} · {still}", on.name),
            None => on.name.clone(),
        },
        _ => still.unwrap_or_default(),
    };
    // (Which bot started it, on their page.)
    let bot = (section == "by-bots").then(|| facts.as_ref().and_then(|facts| facts.bot.as_deref()).and_then(|bot| workspace.bot_name(bot, cx))).flatten();
    let opens = on.as_ref().is_none_or(|on| on.opens());
    let target = kuvo_box::moves::Target::new(kuvo_box::moves::Kind::Chat, id);
    let move_status = workspace.moves().read(cx).row_status(&target, cx).or_else(|| {
        // (Its computer woken for what was picked in its menu.)
        let words = workspace.session_menu().waking.get(id)?.clone();
        Some(div().truncate().text_role(TextRole::RowDetail).text_color(cx.theme().colors.text_muted).child(words).into_any_element())
    });
    // Its pull request's one mark, a small pin, then its state or its time. Under the pointer the
    // row's buttons take the time's place, and the marks stay beside them.
    let pull = facts.as_ref().and_then(|facts| facts.pull.as_ref());
    let slot = crate::session_card::slot(id, pull, row_bg, cx);
    let pin = (pinned && !show_actions).then(|| {
        let selector = format!("pinned-{section}-{id}");
        div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector)
            .flex_none()
            .tooltip(|_, cx| kuvo_ui::menu::Tooltip::new("Pinned").build(cx))
            .child(Icon::new(IconName::Pin).size(IconSize::XSmall).color(on_row(if selected { c.icon_on } else { c.text_faint }, APCA_FAINT)))
    });
    let said = [means.map(|means| means.to_string()), pinned.then(|| "Pinned".to_owned()), bot.clone(), Some(when.clone())]
        .into_iter()
        .flatten()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(", ");
    let end = div().flex().flex_none().items_center().gap(space::S2);
    let end: AnyElement = if let Some(status) = move_status {
        div().max_w(px(120.)).child(status).into_any_element()
    } else if show_actions {
        end.gap(space::S1).children(slot).children(state).child(row_hover_actions(id, &row_key, &hover_buttons, cx)).into_any_element()
    } else {
        let when_selector = format!("session-when-{section}-{id}");
        // (What it says, for tests: "Updating…", "seen 2h".)
        let said_selector = format!("session-said-{id}-{when}");
        let quiet = on_row(c.text_faint, APCA_FAINT);
        let time = (!when.is_empty()).then(|| div()
            .debug_selector(move || when_selector)
            .child(div().debug_selector(move || said_selector))
            .flex()
            .flex_none()
            .justify_end()
            .min_w(px(crate::session_card::TIME_WIDTH))
            .text_role(TextRole::Meta)
            .text_color(quiet)
            .child(when));
        let bot = bot.map(|bot| {
            let selector = format!("session-bot-{id}-{bot}");
            div().debug_selector(move || selector).max_w(px(180.)).truncate().text_role(TextRole::Meta).text_color(quiet).child(bot)
        });
        end.children(bot).children(slot).children(pin).children(time).children(state).into_any_element()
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
        .indent(match section {
            "project" | "chat" => 1,
            "sub" => 2,
            _ => 0,
        })
        .surface(base)
        .said(said)
        .trailing(end)
        .selected(selected)
        .cursor(cursor)
        .hovered(is_hovered || menu_open || popover.is_some())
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
        Some(label) => {
            let lead = id.to_owned();
            row.fold(unfolded, label.clone(), label, cx.listener(move |this, _, _, cx| this.toggle_subs(&lead, cx)))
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

/// The sessions still on their way: the loading line, at the rows' inset.
fn loading(words: String) -> AnyElement {
    div().px(space::S2).child(kuvo_ui::LoadingLabel::new("sessions-loading", words).compact()).into_any_element()
}

/// Whether a press on its row opens it now.
fn opens_now(facts: Option<&Facts>) -> bool {
    facts.and_then(|facts| facts.on.as_ref()).is_none_or(|on| on.opens())
}

/// Whether `session` shows on top, waiting on you.
fn needs_you(workspace: &Workspace, session: &str) -> bool {
    shown_needs(workspace).any(|needs| needs.session == session)
}

/// A session waiting on you, on top: its title, then its project and what it asks, in the box's words.
fn needs_row(workspace: &mut Workspace, id: &str, asks: &str, cursor: bool, cx: &mut Context<Workspace>) -> AnyElement {
    let c = cx.theme().colors.clone();
    let facts = workspace.listing().facts(id).cloned();
    let title = facts.as_ref().map_or(UNTITLED, Facts::shown_title).to_owned();
    let project = facts.as_ref().and_then(|facts| facts.project.clone()).map(|project| workspace.project_name(&project));
    let detail = match project {
        Some(project) if !asks.is_empty() => format!("{project}: {asks}"),
        Some(project) => project,
        None => asks.to_owned(),
    };
    let when = facts.as_ref().and_then(|facts| facts.asked).map(|asked| time::relative(asked, workspace.now(), time::Direction::Past).short).unwrap_or_default();
    let selected = workspace.opened_here() == Some(id);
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
    let mark = row_bg.map_or_else(|| Dot::NeedsYou.row(cx), |bg| Dot::NeedsYou.row_on(bg, cx));
    let mark = div()
        .id(SharedString::from(format!("needs-mark-{id}")))
        .debug_selector({ let said = format!("needs-when-{id}-{when}"); move || said })
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(IconSize::Nav.pixels())
        .tooltip({ let when = when.clone(); move |_, cx| kuvo_ui::menu::Tooltip::new(Dot::NeedsYou.words()).detail(when.clone()).build(cx) })
        .child(mark);
    let end: AnyElement = if show_actions {
        div().flex().flex_none().items_center().gap(space::S1).child(mark).child(row_hover_actions(id, &row_key, &hover_buttons, cx)).into_any_element()
    } else {
        mark.into_any_element()
    };
    let said = format!("{detail}, {}, {when}", Dot::NeedsYou.words());
    let leading = agent_mark(id, facts.as_ref(), false, row_bg.map_or(c.icon, |bg| ensure_minimum_contrast(c.icon, bg, APCA_FAINT)));
    let row = NavRow::new(SharedString::from(format!("needs-{id}")), title)
        .detail(detail, 1)
        .leading(leading)
        .said(said)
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

/// A project's menu offers both Mark Project as Read and Mark Everything as Read.
/// Remove Project asks first.
fn project_menu(key: String, cx: &mut Context<Workspace>) -> impl Fn(&mut Window, &mut App) -> Entity<kuvo_ui::menu::Menu> + Clone + 'static {
    let workspace = cx.entity().downgrade();
    move |_: &mut Window, cx: &mut App| {
        let (workspace, key) = (workspace.clone(), key.clone());
        let (read, read_key) = (workspace.clone(), key.clone());
        cx.new(|cx| {
            kuvo_ui::menu::Menu::new(cx)
                .width(px(200.))
                .entry(kuvo_ui::menu::MenuEntry::new("Mark Project as Read").icon(IconName::Check).on_select(move |_, cx| {
                    read.update(cx, |workspace, cx| workspace.mark_project_read(&read_key, cx)).ok();
                }))
                .entry(mark_all_read(workspace.clone()))
                .separator()
                .entry(kuvo_ui::menu::MenuEntry::new("Remove Project…").icon(IconName::Trash).destructive().on_select(move |window, cx| {
                    workspace.update(cx, |workspace, cx| workspace.ask_remove_project(&key, window, cx)).ok();
                }))
        })
    }
}

/// The menu of the row the keyboard is on, for the menu key (none: it has no menu).
pub(crate) fn menu_by_key(workspace: &mut Workspace, line: &Line, window: &mut Window, cx: &mut Context<Workspace>) -> Option<Entity<kuvo_ui::menu::Menu>> {
    match line {
        Line::Project(directory) => Some(project_menu(directory.clone(), cx)(window, cx)),
        Line::Chats => Some(all_menu(cx)(window, cx)),
        line => {
            let session = line.session()?.to_owned();
            Some(workspace.open_row_menu(&session, &line.key(), window, cx))
        }
    }
}

/// The menu on Chats: what's there for all your sessions.
fn all_menu(cx: &mut Context<Workspace>) -> impl Fn(&mut Window, &mut App) -> Entity<kuvo_ui::menu::Menu> + Clone + 'static {
    let workspace = cx.entity().downgrade();
    move |_: &mut Window, cx: &mut App| {
        let workspace = workspace.clone();
        cx.new(|cx| kuvo_ui::menu::Menu::new(cx).width(px(200.)).entry(mark_all_read(workspace)))
    }
}

/// Mark Everything as Read: on every computer.
fn mark_all_read(workspace: gpui::WeakEntity<Workspace>) -> kuvo_ui::menu::MenuEntry {
    kuvo_ui::menu::MenuEntry::new("Mark Everything as Read").icon(IconName::Check).on_select(move |_, cx| {
        workspace.update(cx, |workspace, cx| workspace.mark_all_read(cx)).ok();
    })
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
