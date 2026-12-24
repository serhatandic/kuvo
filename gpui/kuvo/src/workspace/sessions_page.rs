//! The pages of sessions in the main view, opened from the column: those bots started in a project
//! (behind "2,342 started by bots"), and the archived ones (behind "Archived"). And Undo after
//! archiving a session.

use gpui::Hsla;
use kuvo_ui::{CouldntLoad, Empty, TextRole, small::LoadingLabel, theme::space};

use super::*;

/// A page of sessions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionsPage {
    /// Those bots started in a project, by its folder (Chats: [`sidebar::CHATS`]).
    BotsOf(String),
    Archived,
}

const BY_BOTS: &str = "by-bots:";

/// What a project's page of bots' sessions is read under, beside the projects' own lists.
pub(crate) fn page_key(project: &str) -> String {
    format!("{BY_BOTS}{project}")
}

/// The project whose bots' sessions are read under `key`.
pub(crate) fn by_bots_of(key: &str) -> Option<&str> {
    key.strip_prefix(BY_BOTS)
}

#[derive(Default)]
pub(super) struct Archive {
    /// How often "Show more" was pressed under each group.
    more: HashMap<String, u32>,
    just: Option<JustArchived>,
    /// Takes the word of it away.
    toast: Option<Task<()>>,
    toasts: usize,
}

/// The session just archived here, while it can be undone in place.
pub struct JustArchived {
    pub id: usize,
    pub session: String,
    pub title: String,
}

impl Archive {
    pub(super) fn forget(&mut self, session: &str) {
        if self.just.as_ref().is_some_and(|just| just.session == session) {
            (self.just, self.toast) = (None, None);
        }
    }
}

impl Workspace {
    /// The page of sessions open, wherever the window is now.
    pub fn sessions_page(&self) -> Option<&SessionsPage> {
        match &self.open {
            Open::List(page) => Some(page),
            _ => None,
        }
    }

    /// Whether `page` is what the main view shows.
    pub fn shows_page(&self, page: &SessionsPage) -> bool {
        self.area == Area::Sessions && self.sessions_page() == Some(page)
    }

    /// Opens a page of sessions, from its top. The keyboard goes to it: to its first row, where it
    /// was opened with the keyboard.
    pub fn open_sessions_page(&mut self, page: SessionsPage, window: &mut Window, cx: &mut Context<Self>) {
        let by_keys = window.last_input_was_keyboard();
        self.switch_area(Area::Sessions, window, cx);
        self.session_menu.active_popover = None;
        self.session_menu.action_error = None;
        self.card.hide();
        self.record(Nav::List(page.clone()), cx);
        if self.sessions_page() != Some(&page) {
            self.archive.more.clear();
            self.page_scroll.set_offset(Default::default());
        }
        self.open = Open::List(page.clone());
        self.show_composer(None, cx);
        self.place_panel(cx);
        if let SessionsPage::BotsOf(project) = &page {
            let key = page_key(project);
            let kept = self.pages.entry(key.clone()).or_default();
            kept.failed = None;
            self.read_page(&key, cx);
        }
        self.walked = by_keys.then(|| sidebar::page_lines(self, &page)).and_then(|lines| lines.iter().find(|line| line.walkable()).map(Line::key));
        window.focus(&self.page_focus, cx);
        cx.notify();
    }

    /// Unfolds what `session`'s row is under in the column, and brings it into view.
    pub(super) fn reveal(&mut self, session: &str, cx: &mut Context<Self>) {
        let under = match kuvo_box::sessions::place(self.listing.facts(session)) {
            Some(kuvo_box::sessions::Place::Project(project)) => project,
            _ => sidebar::CHATS.to_owned(),
        };
        if self.is_collapsed(&under) {
            self.toggle_project(&under, cx);
        }
        let lines = sidebar::lines(self);
        let over = if under == sidebar::CHATS { Line::Chats } else { Line::Project(under) };
        // (Past its project's "Show more", the project is.)
        let at = lines.iter().position(|line| matches!(line, Line::Session { id, .. } if id == session)).or_else(|| lines.iter().position(|line| *line == over));
        if let Some(at) = at {
            self.show_line(at);
        }
    }

    pub fn archived_more(&self, key: &str) -> u32 {
        self.archive.more.get(key).copied().unwrap_or(0)
    }

    /// "Show 10 more of 44" under archived sessions. The keyboard on it goes on from the first one
    /// it adds, which is where it was.
    pub fn show_more_archived(&mut self, key: &str, cx: &mut Context<Self>) {
        let lines = |this: &Self| sidebar::page_lines(this, &SessionsPage::Archived);
        let at = self.walked.as_ref().and_then(|walked| {
            lines(self).iter().position(|line| matches!(line, Line::MoreArchived { key: more, .. } if more == key) && &line.key() == walked)
        });
        *self.archive.more.entry(key.to_owned()).or_default() += 1;
        if let Some(at) = at {
            self.walked = lines(self).get(at).map(Line::key);
        }
        cx.notify();
    }

    /// On a page, the row the keyboard goes on from once `session`'s is gone: the one under it,
    /// else the one over it.
    pub(super) fn page_row_beside(&self, session: &str) -> Option<String> {
        let page = self.sessions_page()?;
        let rows: Vec<Line> = sidebar::page_lines(self, page).into_iter().filter(|line| line.session().is_some()).collect();
        let at = rows.iter().position(|line| line.session() == Some(session))?;
        rows.get(at + 1).or_else(|| rows.get(at.checked_sub(1)?)).map(Line::key)
    }

    /// The box archived `session`, or brought it back, as asked here.
    pub(super) fn archived(&mut self, session: &str, archived: bool, cx: &mut Context<Self>) {
        self.clear_row_target(session);
        self.session_menu.invalidate_session(session);
        self.archive.forget(session);
        if archived {
            let title = self.listing.facts(session).and_then(|facts| facts.title.clone()).filter(|title| !title.trim().is_empty());
            self.archive.toasts += 1;
            self.archive.just = Some(JustArchived { id: self.archive.toasts, session: session.to_owned(), title: title.unwrap_or_else(|| "Untitled".into()) });
            self.archive.toast = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(kuvo_ui::TOAST_STAYS).await;
                this.update(cx, |this, cx| {
                    this.archive.just = None;
                    cx.notify();
                })
                .ok();
            }));
        }
        self.refresh_list_after_action(cx);
        cx.notify();
    }

    pub fn just_archived(&self) -> Option<&JustArchived> {
        self.archive.just.as_ref()
    }

    /// Undo, where archiving one is said.
    pub fn undo_archive(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.archive.toast = None;
        if let Some(just) = self.archive.just.take() {
            self.archive_session(&just.session, false, window, cx);
        }
        cx.notify();
    }

    /// The page open, in the main view.
    pub(super) fn draw_sessions_page(&mut self, page: &SessionsPage, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let walks = self.marks_walked(&self.page_focus, window, cx);
        let c = cx.theme().colors.clone();
        let (title, about) = match page {
            SessionsPage::Archived => ("Archived", None),
            SessionsPage::BotsOf(project) => ("Started by bots", Some(if project == sidebar::CHATS { "Chats".to_owned() } else { self.project_name(project) })),
        };
        let lines = sidebar::page_lines(self, page);
        let body: Vec<AnyElement> = if lines.is_empty() {
            vec![self.empty_page(page, cx)]
        } else {
            // (Each session's line is one child of the scroll, with its hairline: `show_line`.)
            let ruled = |line: &Line, row| if line.session().is_some() { div().py(space::S0_5).border_b_1().border_color(c.border).child(row).into_any_element() } else { row };
            lines.iter().zip(sidebar::line_rows(self, &lines, walks, cx)).map(|(line, row)| ruled(line, row)).collect()
        };
        div()
            .id("sessions-page")
            .debug_selector(|| "sessions-page".into())
            .key_context(sidebar::CONTEXT)
            .role(gpui::Role::List)
            .aria_label(title)
            .track_focus(&self.page_focus)
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.page_scroll)
            .map(|page| Self::walks(page, cx))
            .px(PAGE_SIDE)
            .py(space::S5)
            // (The heading is the scroll's first child, so a line's own is one further.)
            .child(heading(title, about, c.text, c.text_faint))
            .children(body)
            .into_any_element()
    }

    /// What a page with no rows says: that they're on their way, why they couldn't be read, or
    /// that there are none.
    fn empty_page(&self, page: &SessionsPage, cx: &mut Context<Self>) -> AnyElement {
        let SessionsPage::BotsOf(project) = page else {
            return match &self.lists {
                Lists::Ready => Empty::new("archived-none", "Nothing archived.").then("Sessions you archive are kept here.").into_any_element(),
                Lists::Failed(why) if !self.listing.is_read() => CouldntLoad::new("sessions-failed", why.clone()).into_any_element(),
                _ if self.listing.is_read() => Empty::new("archived-none", "Nothing archived.").into_any_element(),
                _ => LoadingLabel::new("sessions-page-loading", "Loading sessions…").into_any_element(),
            };
        };
        let key = page_key(project);
        match self.paging(&key) {
            (_, Some(why)) => CouldntLoad::new("sessions-page-failed", "These sessions couldn’t be read.").then(why.to_owned())
                .on_retry(cx.listener(move |this, _, _, cx| {
                    if let Some(page) = this.pages.get_mut(&key) {
                        page.failed = None;
                    }
                    this.read_page(&key, cx);
                }))
                .into_any_element(),
            (false, None) if self.project_list(&key).is_some() => Empty::new("sessions-page-none", "No sessions started by bots.").into_any_element(),
            _ => LoadingLabel::new("sessions-page-loading", "Loading sessions…").into_any_element(),
        }
    }
}

const PAGE_SIDE: Pixels = px(28.);

fn heading(title: &'static str, about: Option<String>, color: Hsla, faint: Hsla) -> impl IntoElement {
    div()
        .flex()
        .items_baseline()
        .gap(space::S2)
        .pb(space::S3)
        .child(div().debug_selector(|| "sessions-page-title".into()).flex_none().text_role(TextRole::PaneTitle).text_color(color).child(title))
        .children(about.map(|about| div().min_w_0().truncate().text_role(TextRole::WindowContext).text_color(faint).child(about)))
}
