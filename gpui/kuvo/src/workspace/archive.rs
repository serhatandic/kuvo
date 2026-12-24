//! The archived sessions in the sidebar: their list behind its last line, back out of it, a session
//! that comes back while it shows, and Undo after archiving one.

use super::*;

#[derive(Default)]
pub(super) struct Archive {
    /// How often "Show more" was pressed under each group.
    more: HashMap<String, u32>,
    /// Where the sessions list was scrolled to as the archived ones opened.
    left_at: Option<gpui::Point<gpui::Pixels>>,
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
    /// Whether the sidebar lists what's archived.
    pub fn archived_filter(&self) -> bool {
        self.archived_filter
    }

    pub fn set_archived_filter(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.archived_filter == on {
            return;
        }
        self.archived_filter = on;
        self.archive.more.clear();
        self.walked = None;
        self.session_menu.hovered_row = None;
        self.card.hide();
        self.session_menu.action_error = None;
        self.session_menu.active_popover = None;
        let placeholder = if on { "Search archived" } else { "Search" };
        self.search.update(cx, |field, cx| {
            field.set_placeholder(placeholder);
            if !field.text().is_empty() {
                field.set_text("", cx);
            }
            cx.notify();
        });
        cx.notify();
    }

    /// "Archived", the sessions list's last line: what's archived in the list's place, from its
    /// top. Opened with the keyboard, its first row has it.
    pub fn open_archived(&mut self, by_keys: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.archive.left_at = Some(self.list_scroll.offset());
        self.set_archived_filter(true, cx);
        self.list_scroll.set_offset(Default::default());
        window.focus(&self.list_focus, cx);
        if by_keys {
            self.walk(1, window, cx);
        }
    }

    /// Back to the sessions list, where it was left: with the keyboard, on the line that opened it.
    pub fn leave_archived(&mut self, by_keys: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.set_archived_filter(false, cx);
        self.list_scroll.set_offset(self.archive.left_at.take().unwrap_or_default());
        if by_keys {
            self.walked = Some(Line::Archived.key()).filter(|key| sidebar::lines(self, cx).iter().any(|line| &line.key() == key));
        }
        window.focus(&self.list_focus, cx);
    }

    /// Back to the sessions list for `session`, which is in it (again): its project unfolded, and
    /// its row in view.
    pub(super) fn show_listed(&mut self, session: &str, cx: &mut Context<Self>) {
        self.set_archived_filter(false, cx);
        self.archive.left_at = None;
        let under = match kuvo_box::sessions::place(self.listing.facts(session)) {
            Some(kuvo_box::sessions::Place::Project(project)) => project,
            _ => sidebar::CHATS.to_owned(),
        };
        if self.is_collapsed(&under) {
            self.toggle_project(&under, cx);
        }
        let lines = sidebar::lines(self, cx);
        let over = if under == sidebar::CHATS { Line::Header("Chats") } else { Line::Project(under) };
        // (Past its project's "Show more", the project is.)
        let at = lines.iter().position(|line| matches!(line, Line::Session { id, .. } if id == session)).or_else(|| lines.iter().position(|line| *line == over));
        if let Some(at) = at.and_then(|at| at.checked_sub(sidebar::pinned(&lines))) {
            self.list_scroll.scroll_to_item(at);
        }
    }

    pub fn archived_more(&self, key: &str) -> u32 {
        self.archive.more.get(key).copied().unwrap_or(0)
    }

    /// "Show 10 more of 44" under archived sessions. The keyboard on it goes on from the first one
    /// it adds, which is where it was.
    pub fn show_more_archived(&mut self, key: &str, cx: &mut Context<Self>) {
        let at = self.walked.as_ref().and_then(|walked| {
            sidebar::lines(self, cx).iter().position(|line| matches!(line, Line::MoreArchived { key: more, .. } if more == key) && &line.key() == walked)
        });
        *self.archive.more.entry(key.to_owned()).or_default() += 1;
        if let Some(at) = at {
            self.walked = sidebar::lines(self, cx).get(at).map(Line::key);
        }
        cx.notify();
    }

    /// A search's "Show more" is for its own words.
    pub(super) fn found_afresh(&mut self) {
        self.archive.more.remove(sidebar::FOUND);
    }

    /// In the archived list, the row the keyboard goes on from once `session`'s is gone: the one
    /// under it, else the one over it.
    pub(super) fn archived_beside(&self, session: &str, cx: &App) -> Option<String> {
        if !self.archived_filter {
            return None;
        }
        let rows: Vec<(String, String)> = sidebar::lines(self, cx)
            .into_iter()
            .filter_map(|line| match &line {
                Line::Session { id, .. } | Line::Found { id, .. } => Some((id.clone(), line.key())),
                _ => None,
            })
            .collect();
        let at = rows.iter().position(|(id, _)| id == session)?;
        rows.get(at + 1).or_else(|| rows.get(at.checked_sub(1)?)).map(|(_, key)| key.clone())
    }

    /// The box archived `session`, or brought it back, as asked here.
    pub(super) fn archived(&mut self, session: &str, archived: bool, cx: &mut Context<Self>) {
        self.clear_row_target(session, cx);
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
}
