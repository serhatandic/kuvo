//! Walking the column with the keyboard, the places it opens, and where the window was.

use super::*;

/// Where the keyboard is in the column.
enum Walking {
    /// On a bot or group chat, by its row's key.
    Bot(String),
    /// Among the sessions under them.
    Sessions,
    /// On a page of sessions.
    Page(SessionsPage),
}

/// How far an arrow goes.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Way {
    Down,
    Up,
    Left,
    Right,
}

/// How many pinned faces stand beside each other.
const ACROSS: usize = 3;

/// The row an arrow goes to from the bot `key`: the pinned faces stand three across (`narrow`: one
/// under the other, as the rest). None past the last one.
fn bot_beside(pinned: &[String], rest: &[String], key: &str, way: Way, narrow: bool) -> Option<String> {
    let all = || pinned.iter().chain(rest);
    let at = all().position(|each| each == key)?;
    let to = if at < pinned.len() && !narrow {
        let last = pinned.len() - 1;
        match way {
            Way::Down if at / ACROSS < last / ACROSS => (at + ACROSS).min(last),
            Way::Down => pinned.len(),
            Way::Up => at.checked_sub(ACROSS).unwrap_or(at),
            Way::Left => at.saturating_sub(1),
            Way::Right => (at + 1).min(last),
        }
    } else {
        match way {
            Way::Down => at + 1,
            Way::Up => at.saturating_sub(1),
            Way::Left | Way::Right => at,
        }
    };
    all().nth(to).cloned()
}

impl Workspace {
    // MARK: Walking the column

    /// Where the keyboard is among the sessions, or on a page of them: a line's key.
    pub fn walked(&self) -> Option<&str> {
        self.walked.as_deref()
    }

    pub fn list_focus(&self) -> &FocusHandle {
        &self.list_focus
    }

    pub fn list_scroll(&self) -> &ScrollHandle {
        &self.list_scroll
    }

    /// Brings one of the column's sessions into view. (The bots over them are the scroll's first child.)
    pub(super) fn show_line(&self, ix: usize) {
        self.list_scroll.scroll_to_item(ix + 1);
    }

    /// A session opened while Sessions shows it: marked in the column.
    pub fn opened_here(&self) -> Option<&str> {
        self.opened().filter(|_| self.area == Area::Sessions)
    }

    /// The keys that walk a list of sessions: the column's, and a page's.
    pub(super) fn walks<E: InteractiveElement>(list: E, cx: &mut Context<Self>) -> E {
        // (A press goes where it's pressed: the keyboard isn't on the row it was on. What takes its
        // own press, a row's fold arrow say, leaves it there.)
        list.on_any_mouse_down(cx.listener(|this, _, _, cx| {
                if this.walked.take().is_some() {
                    cx.notify();
                }
            }))
            // (The keyboard is on the list, not on its row, which would hear this itself.)
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                if kuvo_ui::menu::asks_for_menu(event)
                    && let Some(line) = this.walked_here(window, cx)
                    && let Some(menu) = sidebar::menu_by_key(this, &line, window, cx)
                {
                    this.session_menu.row_menu_handle(&line.key()).open(menu, window, cx);
                    cx.stop_propagation();
                }
            }))
            .on_action(cx.listener(|this, _: &sidebar::WalkNext, window, cx| this.walk_way(Way::Down, window, cx)))
            .on_action(cx.listener(|this, _: &sidebar::WalkPrevious, window, cx| this.walk_way(Way::Up, window, cx)))
            .on_action(cx.listener(|this, _: &sidebar::WalkUnfold, window, cx| this.walk_way(Way::Right, window, cx)))
            .on_action(cx.listener(|this, _: &sidebar::WalkFold, window, cx| this.walk_way(Way::Left, window, cx)))
            .on_action(cx.listener(|this, _: &sidebar::WalkOpen, window, cx| {
                // (A bot's row, or a button on the row the arrows are on, is pressed by it itself.)
                let on_list = this.list_focus.is_focused(window) || this.page_focus.is_focused(window);
                if !on_list || !this.open_walked(window, cx) {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &sidebar::WalkLeave, window, cx| this.leave_walk(window, cx)))
    }

    fn walking(&self, window: &Window, cx: &mut Context<Self>) -> Walking {
        if let Some(page) = self.sessions_page().filter(|page| self.shows_page(page) && self.page_focus.is_focused(window)) {
            return Walking::Page(page.clone());
        }
        let (pinned, rest) = self.walked_bots(cx);
        match pinned.into_iter().chain(rest).find(|key| crate::bot_face::focus_of(key, cx).is_focused(window)) {
            Some(key) => Walking::Bot(key),
            None => Walking::Sessions,
        }
    }

    /// The bots and group chats in the column: those pinned, then the rest.
    fn walked_bots(&self, cx: &App) -> (Vec<String>, Vec<String>) {
        self.area_view(Area::Bots).filter(|_| !self.settings_in_column()).map(|view| view.read(cx).walked_keys(cx)).unwrap_or_default()
    }

    fn walk_to_first_bot(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (pinned, rest) = self.walked_bots(cx);
        if let Some(first) = pinned.first().or(rest.first()) {
            self.walk_to_bot(first, window, cx);
        }
    }

    /// The keyboard on a bot's row, in view.
    fn walk_to_bot(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.walked = None;
        window.focus(&crate::bot_face::focus_of(key, cx), cx);
        if let Some(row) = self.area_view(Area::Bots).and_then(|view| view.read(cx).row_bounds(key)) {
            let (list, mut offset) = (self.list_scroll.bounds(), self.list_scroll.offset());
            if row.top() < list.top() {
                offset.y += list.top() - row.top();
            } else if row.bottom() > list.bottom() {
                offset.y -= row.bottom() - list.bottom();
            }
            self.list_scroll.set_offset(offset);
        }
        cx.notify();
    }

    /// An arrow: from bot to bot, on to the sessions under them, and along a page of sessions.
    pub(crate) fn walk_way(&mut self, way: Way, window: &mut Window, cx: &mut Context<Self>) {
        let page = match self.walking(window, cx) {
            Walking::Bot(key) => {
                let (pinned, rest) = self.walked_bots(cx);
                match bot_beside(&pinned, &rest, &key, way, self.layout.compact) {
                    Some(to) => self.walk_to_bot(&to, window, cx),
                    None => {
                        self.walked = None;
                        self.walk_lines(1, None, window, cx);
                    }
                }
                return;
            }
            // (The strip lists only bots.)
            Walking::Sessions if self.layout.compact => return self.walk_to_first_bot(window, cx),
            Walking::Sessions => None,
            Walking::Page(page) => Some(page),
        };
        match way {
            Way::Down => self.walk_lines(1, page, window, cx),
            Way::Up => self.walk_lines(-1, page, window, cx),
            Way::Right => self.unfold_walked(cx),
            Way::Left => self.fold_walked(cx),
        }
    }

    /// Along the column's sessions, `by` rows down (or up).
    pub fn walk(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        self.walk_lines(by, None, window, cx);
    }

    fn walk_lines(&mut self, by: isize, page: Option<SessionsPage>, window: &mut Window, cx: &mut Context<Self>) {
        // (Dragged narrow, or with Settings in its place, there are none.)
        if page.is_none() && (self.layout.compact || self.settings_in_column()) {
            return;
        }
        let lines = page.as_ref().map_or_else(|| sidebar::lines(self), |page| sidebar::page_lines(self, page));
        let walkable: Vec<usize> = lines.iter().enumerate().filter(|(_, line)| line.walkable()).map(|(ix, _)| ix).collect();
        let at = self.walked.as_ref().and_then(|key| walkable.iter().position(|ix| &lines[*ix].key() == key));
        let next = match (at, by > 0) {
            (None, true) => 0,
            (None, false) => walkable.len().saturating_sub(1),
            (Some(at), true) => (at + 1).min(walkable.len() - 1),
            // (Up from the first: back to the bots.)
            (Some(0), false) if page.is_none() => {
                let (pinned, rest) = self.walked_bots(cx);
                if let Some(last) = rest.last().or(pinned.last()) {
                    self.walk_to_bot(last, window, cx);
                }
                return;
            }
            (Some(at), false) => at.saturating_sub(1),
        };
        let Some(ix) = walkable.get(next).copied() else { return };
        self.walked = Some(lines[ix].key());
        match page {
            Some(_) => {
                self.page_scroll.scroll_to_item(ix + 1);
                window.focus(&self.page_focus, cx);
            }
            None => {
                self.show_line(ix);
                window.focus(&self.list_focus, cx);
            }
        }
        cx.notify();
    }

    /// Whether the row the arrows are on is marked in the list `focus`: while the keyboard is there,
    /// or in what opened at that row.
    pub(super) fn marks_walked(&self, focus: &gpui::FocusHandle, window: &Window, cx: &App) -> bool {
        focus.contains_focused(window, cx) || self.session_menu.active_popover.as_ref().is_some_and(|popover| matches!(popover.anchor(), PopoverAnchor::Row(key) if self.walked.as_ref() == Some(key)))
    }

    /// The group chat whose row has the keyboard, by that row's key.
    pub(super) fn walked_group_chat(&self, window: &Window, cx: &mut Context<Self>) -> Option<String> {
        match self.walking(window, cx) {
            Walking::Bot(key) => crate::group_chats::reference(&key).map(|_| key),
            _ => None,
        }
    }

    /// The session the arrows are on, while the keyboard is there: its row, and it.
    pub(super) fn walked_session(&self, window: &Window, cx: &mut Context<Self>) -> Option<(String, String)> {
        let line = self.walked_here(window, cx)?;
        Some((line.key(), line.session()?.to_owned()))
    }

    /// The row the arrows are on, while the keyboard is there.
    fn walked_here(&self, window: &Window, cx: &mut Context<Self>) -> Option<Line> {
        let on_page = self.page_focus.contains_focused(window, cx);
        if !on_page && (!self.list_focus.contains_focused(window, cx) || matches!(self.walking(window, cx), Walking::Bot(_))) {
            return None;
        }
        let key = self.walked.as_ref()?;
        self.walked_lines().into_iter().find(|line| &line.key() == key)
    }

    /// Tab in the column's list: from the bots to the sessions under them, then on to what's below
    /// the list; Shift-Tab the other way.
    pub(super) fn tab_in_column(&mut self, event: &gpui::KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keys = event.keystroke.modifiers;
        if event.keystroke.key != "tab" || keys.platform || keys.alt || keys.control || keys.function {
            return;
        }
        let on_bot = matches!(self.walking(window, cx), Walking::Bot(_));
        if !on_bot && (!keys.shift || !self.list_focus.is_focused(window)) {
            return;
        }
        if on_bot != keys.shift {
            self.walked = None;
            let from = window.focused(cx);
            if on_bot {
                self.walk_lines(1, None, window, cx);
            } else if let (pinned, rest) = self.walked_bots(cx) && let Some(last) = rest.last().or(pinned.last()) {
                self.walk_to_bot(last, window, cx);
            }
            if window.focused(cx) != from {
                return cx.stop_propagation();
            }
        }
        // (On from the list itself: its rows aren't stops of their own.)
        window.focus(&self.list_focus, cx);
        if keys.shift { window.focus_prev(cx) } else { window.focus_next(cx) }
        cx.stop_propagation();
    }

    /// Tab reached the column's list, or a page of sessions: the keyboard is on its first row.
    pub(super) fn walk_from_top(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if window.last_input_was_keyboard() && self.walked.is_none() {
            let page = match self.walking(window, cx) {
                Walking::Page(page) => Some(page),
                _ if self.walked_bots(cx) != Default::default() => return self.walk_to_first_bot(window, cx),
                _ => None,
            };
            self.walk_lines(1, page, window, cx);
        }
    }

    /// The lines the keyboard walks now.
    pub(super) fn walked_lines(&self) -> Vec<Line> {
        let key = self.walked.as_deref();
        let on = |lines: &Vec<Line>| lines.iter().any(|line| Some(line.key().as_str()) == key);
        self.sessions_page().map(|page| sidebar::page_lines(self, page)).filter(on).unwrap_or_else(|| sidebar::lines(self))
    }

    /// Return: opens the session or page under the keyboard, folds a project, or shows more of one.
    /// Whether the keyboard was on a line.
    pub fn open_walked(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let lines = self.walked_lines();
        let Some(line) = self.walked.as_ref().and_then(|key| lines.into_iter().find(|line| &line.key() == key)) else { return false };
        match line {
            Line::Project(directory) => self.toggle_project(&directory, cx),
            Line::Chats => self.toggle_project(sidebar::CHATS, cx),
            Line::NewSession => self.new_session(None, window, cx),
            Line::More(key) | Line::Fewer(key) if key == sidebar::NEEDS => self.toggle_all_needs(cx),
            Line::More(directory) if self.project_list(&directory).is_some() => self.show_more(&directory, cx),
            Line::More(directory) => self.toggle_all(&directory, cx),
            Line::Fewer(directory) => self.show_fewer(&directory, cx),
            Line::ByBots(project) => self.open_sessions_page(SessionsPage::BotsOf(project), window, cx),
            Line::Archived => self.open_sessions_page(SessionsPage::Archived, window, cx),
            Line::MoreArchived { key, .. } => self.show_more_archived(&key, cx),
            Line::AllSubs(id) => {
                // (The keyboard goes on from the first one it adds, where this row was.)
                self.walked = self.listing.sub_sessions(&id).get(sidebar::SHOWN).map(|sub| Line::Session { id: sub.clone(), section: "sub" }.key());
                self.show_all_subs(&id, cx);
            }
            Line::Session { id, .. } | Line::Needs { id, .. } => {
                self.walked = None;
                self.open_session(&id, window, cx);
                // (One already open: the keyboard goes back to it all the same.)
                if let Some(view) = self.conversation() {
                    window.focus(&view.focus_handle(cx), cx);
                }
            }
            Line::Empty(_) | Line::PageFailed { .. } | Line::ArchivedGroup { .. } => {}
        }
        cx.notify();
        true
    }

    /// →: shows what's folded under the row the keyboard is on (a session's sub-sessions, a
    /// project's sessions, Chats).
    fn unfold_walked(&mut self, cx: &mut Context<Self>) {
        match self.walked_line() {
            Some((Line::Session { id, section: "project" | "chat" }, _)) if !self.is_unfolded(&id) && !self.listing.sub_sessions(&id).is_empty() => self.toggle_subs(&id, cx),
            Some((Line::Project(directory), _)) if self.is_collapsed(&directory) => self.toggle_project(&directory, cx),
            Some((Line::Chats, _)) if self.is_collapsed(sidebar::CHATS) => self.toggle_project(sidebar::CHATS, cx),
            _ => {}
        }
    }

    /// ←: folds what → shows; on a sub-session, goes up to its session.
    fn fold_walked(&mut self, cx: &mut Context<Self>) {
        match self.walked_line() {
            Some((Line::Session { id, section: "project" | "chat" }, _)) if self.is_unfolded(&id) => self.toggle_subs(&id, cx),
            Some((Line::Session { section: "sub", .. }, Some((ix, lead)))) => {
                self.walked = Some(lead.key());
                self.show_line(ix);
                cx.notify();
            }
            Some((Line::AllSubs(id), _)) => self.toggle_subs(&id, cx),
            Some((Line::Project(directory), _)) if !self.is_collapsed(&directory) => self.toggle_project(&directory, cx),
            Some((Line::Chats, _)) if !self.is_collapsed(sidebar::CHATS) => self.toggle_project(sidebar::CHATS, cx),
            _ => {}
        }
    }

    /// The row the keyboard is on, with the session it's under (a sub-session's) and where that
    /// one is in the list.
    fn walked_line(&self) -> Option<(Line, Option<(usize, Line)>)> {
        let key = self.walked.as_ref()?;
        let lines = self.walked_lines();
        let at = lines.iter().position(|line| &line.key() == key)?;
        let lead = sidebar::lead_line(&lines, at).map(|ix| (ix, lines[ix].clone()));
        Some((lines[at].clone(), lead))
    }

    /// Escape: from the column to what's open; from a page of sessions, back to where you were.
    /// What's dragged is let go of first.
    pub fn leave_walk(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if cx.stop_active_drag(window) {
            return;
        }
        let on_page = matches!(self.walking(window, cx), Walking::Page(_));
        self.walked = None;
        if on_page {
            self.go_back(window, cx);
        } else {
            window.focus(&self.main_focus(cx), cx);
        }
        cx.notify();
    }

    // MARK: The places the column opens

    pub fn area(&self) -> Area {
        self.area
    }

    pub fn rings(&self) -> &Entity<Rings> {
        &self.rings
    }

    /// How many things wait on you in each area, as the box counts them.
    pub fn waiting(&self) -> Waiting {
        self.waiting.clone()
    }

    /// Whether what waits on you in an area is only as last checked: the box couldn't say it now
    /// (counts kept from before a computer started again), or the Work Queue is still starting.
    pub fn waiting_unconfirmed(&self, area: Area, cx: &App) -> bool {
        match area {
            Area::Queue => self.waiting_unconfirmed || self.area_view(Area::Queue).is_some_and(|view| view.read(cx).queue_starting()),
            _ => self.waiting_unconfirmed,
        }
    }

    /// Your computers as this app reaches them, for the switcher.
    pub fn switching(&self) -> Option<&crate::home::Switching> {
        self.switching.as_ref()
    }

    /// Whether this workspace is the one the window currently shows: background computers keep
    /// their workspaces alive, while only the shown one updates shared bot faces (`bot_face`).
    pub fn set_shown(&mut self, shown: bool, cx: &mut Context<Self>) {
        self.front = shown;
        self.update_content_visibility(cx);
        if !shown { self.update_reads = Default::default(); }
        self.image_viewer.update(cx, |viewer, cx| viewer.set_shown(shown, cx));
        if let Some(view) = self.area_view(Area::Bots).cloned() {
            view.update(cx, |view, cx| view.set_shown(shown, cx));
        }
    }

    pub fn set_switching(&mut self, switching: Option<crate::home::Switching>, cx: &mut Context<Self>) {
        if self.switching != switching {
            // Why this app isn't paired, whole, on the Computers pages (the switcher's line is short).
            let pairing = switching.as_ref().and_then(|switching| {
                use kuvo_box::boxes::{Pairing, Reach};
                match &switching.pairing {
                    Pairing::Paired => switching.rows.iter().find_map(|row| match &row.reach {
                        Reach::Readd(refusal) => Some(Pairing::Readd(refusal.clone())),
                        Reach::Waiting(message) => Some(Pairing::Checking(message.clone())),
                        _ => None,
                    }),
                    state => Some(state.clone()),
                }
            });
            if let Some(page) = self.area_view(Area::Settings).and_then(|view| view.read(cx).computers_page().cloned()) {
                page.update(cx, |page, cx| page.set_pairing(pairing, cx));
            }
            self.switching = switching;
            // (Gone with the header, the card doesn't open by itself with the next release.)
            if self.fleet_header().is_none() && self.fleet_card.retrying.is_none() && self.kuvo_stands(cx).words(false).is_none() {
                self.fleet_card = FleetCard::default();
            }
            cx.notify();
        }
        // (The box that lists them may have changed with them, `set_lister`: handed on each time.)
        self.sync_offers(cx);
    }

    /// Your computers, as the box lists them.
    pub fn computers(&self) -> &Reading<Vec<Computer>> {
        &self.computers
    }

    /// What an area keeps (none for Sessions, which the workspace draws itself).
    pub fn area_view(&self, area: Area) -> Option<&Entity<AreaView>> {
        self.areas.iter().find(|(of, _)| *of == area).map(|(_, view)| view)
    }

    /// Whether the sidebar shows now: in a wide window unless folded by its button, in a
    /// narrow one only once brought out.
    pub fn sidebar_shown(&self) -> bool {
        if self.narrow { self.shown_narrow } else { !self.folded }
    }

    pub(crate) fn sidebar_toggle_focus(&self) -> &FocusHandle {
        &self.sidebar_toggle_focus
    }

    /// Tell the box the queue opened, then read its count again.
    fn queue_opened(&mut self, cx: &mut Context<Self>) {
        self.queue_badge_open_pending = true;
        self.queue_seen_telling += 1;
        let client = self.client.clone();
        if !self.live {
            client.work_queue_seen().ok();
            self.queue_seen_telling -= 1;
            self.read_queue_badge(cx);
            return;
        }
        cx.spawn(async move |this, cx| {
            let told = client.clone();
            cx.background_executor().spawn(async move { told.work_queue_seen() }).await.ok();
            this.update(cx, |this, cx| {
                this.queue_seen_telling -= 1;
                this.read_queue_badge(cx);
            })
            .ok();
        })
        .detach();
    }

    fn take_queue_badge(&mut self, said: kuvo_box::work_queue::QueueSaid, cx: &mut Context<Self>) {
        // The box's count, from the reads made for it alone: a list read from before the box was told
        // the Work Queue was opened would bring back what it no longer counts.
        if self.queue_seen_telling == 0 {
            self.queue_badge_said = said.counts.badge;
            self.queue_badge_open_pending = false;
            cx.notify();
        }
    }

    pub fn queue_badge(&self) -> usize {
        if self.queue_badge_open_pending { return 0; }
        self.queue_badge_said.unwrap_or_default()
    }

    pub(crate) fn open_queue_reference(&mut self, item: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(queue) = self.area_view(Area::Queue).cloned() {
            queue.update(cx, |queue, cx| queue.select(Some(format!("item:{item}")), cx));
            self.show_area(Area::Queue, window, cx);
        }
    }

    pub fn open_insights(&mut self, filter: Option<crate::area::UsageFilter>, window: &mut Window, cx: &mut Context<Self>) {
        self.insights.update(cx, |insights, cx| insights.ring(filter, cx));
        self.show_area(Area::Insights, window, cx);
    }

    pub fn library(&self) -> &Entity<crate::library::LibraryView> {
        &self.library
    }

    #[cfg(feature = "stand-in")]
    pub fn library_sample(&mut self, slug: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.library.update(cx, |view, cx| view.sample(slug, window, cx));
        self.show_area(Area::Library, window, cx);
    }

    pub fn marketplace(&self) -> &Entity<crate::marketplace::MarketplaceView> {
        &self.marketplace
    }

    /// The Marketplace, at one of its halves.
    pub fn show_marketplace(&mut self, half: crate::marketplace::Half, window: &mut Window, cx: &mut Context<Self>) {
        self.marketplace.update(cx, |view, cx| view.show_half(half, cx));
        self.show_area(Area::Marketplace, window, cx);
    }

    #[cfg(feature = "stand-in")]
    pub fn marketplace_sample(&mut self, slug: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.show_area(Area::Marketplace, window, cx);
        self.marketplace.update(cx, |view, cx| view.sample(slug, window, cx));
    }

    #[cfg(feature = "stand-in")]
    pub fn insights_sample(&mut self, slug: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.insights.update(cx, |view, cx| view.sample(slug, cx));
        self.show_area(Area::Insights, window, cx);
    }

    /// The Marketplace opened one of its pages, or left it: a step to go back through, or back to
    /// the one before.
    pub(super) fn market_moved(&mut self, place: Option<String>, cx: &mut Context<Self>) {
        let nav = Nav::Area(Area::Marketplace, place);
        let here = self.history.get(self.at).map(|step| &step.nav);
        if self.area != Area::Marketplace || here == Some(&nav) || !matches!(here, Some(Nav::Area(Area::Marketplace, _))) {
            return;
        }
        if self.at > 0 && self.history[self.at - 1].nav == nav {
            self.at -= 1;
        } else {
            self.record(nav, cx);
        }
    }

    /// Every way to another place comes through here. (A page hidden by navigation won't see the
    /// keyboard leave its editor.)
    pub(super) fn switch_area(&mut self, area: Area, window: &Window, cx: &mut Context<Self>) {
        if self.area == Area::Queue && area != Area::Queue
            && let Some(page) = self.area_view(Area::Queue).and_then(|view| view.read(cx).queue_page().cloned())
        {
            page.update(cx, |page, cx| page.leave_writing(cx));
        }
        // (Asked for by name, what's there is shown.)
        if area == self.area { self.fill_panel(false, cx) } else { self.end_fill() }
        self.area = area;
        self.walked = None;
        self.sidebar_for_area(window);
        // (Settings takes the rings' place, so none hears the pointer leave it.)
        if area == Area::Settings {
            self.rings.update(cx, |rings, cx| rings.gone(cx));
        }
    }

    pub fn show_area(&mut self, area: Area, window: &mut Window, cx: &mut Context<Self>) {
        if area == Area::Queue { self.queue_opened(cx); }
        self.switch_area(area, window, cx);
        if matches!(area, Area::Insights | Area::Library | Area::WhatsNew) {
            self.record(Nav::Area(area, None), cx);
        }
        if area == Area::Marketplace {
            self.record(Nav::Area(area, self.marketplace.read(cx).place()), cx);
        }
        // The Library's sidebar lists every bot, as the Bots list has them: read it, if it isn't yet.
        if area == Area::Library
            && let Some(bots) = self.area_view(Area::Bots).cloned()
            && !matches!(bots.read(cx).bots(), Reading::Ready(_))
        {
            bots.update(cx, |view, cx| view.read_list(cx));
        }
        match area {
            Area::Sessions => {
                let nav = match &self.open {
                    Open::Landing => Nav::Landing,
                    Open::List(page) => Nav::List(page.clone()),
                    Open::Conversation { session, .. } => Nav::Session(session.clone()),
                };
                self.record(nav, cx);
                self.tell_read(cx);
                window.focus(&self.main_focus(cx), cx);
            }
            _ => {
                if let Some(view) = self.area_view(area).cloned() {
                    let picked = view.read(cx).selected().map(str::to_owned);
                    // (Bots comes back to the conversation it showed, as Sessions does.)
                    match self.bot_chat().map(|(bot, _)| bot.to_owned()) {
                        Some(bot) => self.record(Nav::BotChat { bot }, cx),
                        None => self.record(Nav::Area(area, picked), cx),
                    }
                    view.update(cx, |view, cx| view.shown(cx));
                }
                // Settings opens on your computers as they are now, where they aren't followed. (Asked,
                // the box also looks whether one that's to erase itself did: not by itself.)
                if area == Area::Settings && (self._computers_follow.is_none() || self.erasing) {
                    self.read_computers(cx);
                }
                // The keyboard stays in the window, where the areas' keys are (in a bot's
                // conversation, in it).
                match self.bot_chat() {
                    Some((_, view)) => {
                        window.focus(&view.focus_handle(cx), cx);
                        self.refresh_bot_chat_reminder(cx);
                    }
                    None => {
                        window.focus(&self.focus, cx);
                        if let Some(page) = self.import_page_shown(cx).cloned() {
                            page.update(cx, |page, cx| page.shown(cx));
                        }
                    }
                }
            }
        }
        self.prune_session_popover(cx);
        self.show_composer_on_screen(cx);
        if area == Area::Settings {
            self.note_settings_place(cx);
        }
        cx.notify();
    }

    /// The column as another place opens: it stays as you left it. (A window too narrow to keep it
    /// brings it out for Settings, whose pages are listed there, and only while you're in it.)
    fn sidebar_for_area(&mut self, window: &Window) {
        self.narrow = self.narrow_at(window.viewport_size().width);
        if !self.narrow {
            return;
        }
        if self.settings_in_column() {
            self.out_for_settings |= !self.shown_narrow;
            self.shown_narrow = true;
        } else if std::mem::take(&mut self.out_for_settings) {
            self.shown_narrow = false;
        }
    }

    /// Whether the keyboard is somewhere in the column.
    pub(super) fn column_focused(&self, window: &Window, cx: &App) -> bool {
        self.column_focus.contains_focused(window, cx)
    }

    /// Whether Settings' own list is in the column now, in place of the bots and sessions.
    pub(crate) fn settings_in_column(&self) -> bool {
        self.area == Area::Settings
    }

    /// Settings' "← Settings", over its list: back to where you were before it.
    pub fn leave_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let before = self.history[..self.at.min(self.history.len())].iter().rposition(|step| !matches!(step.nav, Nav::Area(Area::Settings, _)) && !self.place_gone(&step.nav, cx));
        match before {
            Some(at) => self.go(at, window, cx),
            None => self.show_area(Area::Sessions, window, cx),
        }
    }

    /// An area opened by its name: from the column, ⋯, its keys, the View menu, the search, What's
    /// New, or the word before a page's title. Open already, that leads up from its page to its front
    /// page. From elsewhere it opens as it was left, but for the Marketplace: its front page, unless
    /// something is half done on the page that was open. A way to one page doesn't come through here.
    pub fn open_by_name(&mut self, area: Area, window: &mut Window, cx: &mut Context<Self>) {
        let here = self.area == area;
        match area {
            Area::Marketplace if here => self.marketplace.update(cx, |view, cx| view.go_to(None, window, cx)),
            Area::Marketplace => self.marketplace.update(cx, |view, cx| view.open_front(window, cx)),
            Area::Insights if here => self.insights.update(cx, |view, cx| view.show_all_usage(cx)),
            Area::Library if here => self.library.update(cx, |view, cx| view.show_everyones(cx)),
            Area::Queue if here => {
                if let Some(queue) = self.area_view(Area::Queue).cloned() {
                    queue.update(cx, |queue, cx| queue.select(None, cx));
                }
            }
            _ => {}
        }
        self.show_area(area, window, cx);
    }

    /// Where the page open leads up to: its area's front page, or for a Work Queue item the list it
    /// was opened from. The title bar says it before the page's title, and a press on it goes there
    /// ([`Self::go_up`]). None on a front page, and in the areas without one: their pages are in the
    /// column (Bots, Sessions, Settings).
    pub fn up(&self, cx: &App) -> Option<Up> {
        let (name, front) = match self.area {
            Area::Queue => self.area_view(Area::Queue)?.read(cx).queue_page()?.read(cx).up()?,
            Area::Marketplace | Area::Library | Area::Insights if self.title(cx).1.is_some() => (self.area.name().to_owned(), true),
            _ => return None,
        };
        Some(Up { area: self.area, name: name.into(), front })
    }

    pub fn go_up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(page) = self.area_view(Area::Queue).filter(|_| self.area == Area::Queue).and_then(|view| view.read(cx).queue_page().cloned()) else {
            return self.open_by_name(self.area, window, cx);
        };
        page.update(cx, |page, cx| page.go_up(cx));
        // (What was pressed goes with the page: the keyboard stays in the window.)
        window.focus(&self.focus, cx);
    }

    /// Folds the column away, or brings it back (its button in the title bar, or View › Show Sidebar).
    pub fn toggle_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // (The window as it is now, should it have changed since it was last drawn.)
        self.narrow = self.narrow_at(window.viewport_size().width);
        if self.narrow {
            self.shown_narrow = !self.shown_narrow;
            self.out_for_settings = false;
        } else {
            self.folded = !self.folded;
            self.keep_place(cx);
        }
        self.prune_session_popover(cx);
        if !self.sidebar_shown() {
            self.rings.update(cx, |rings, cx| rings.gone(cx));
            self.end_sidebar_resize(cx);
        }
        // Folded with the keyboard in it: the keyboard goes to the main view.
        if !self.sidebar_shown() && self.column_focused(window, cx) {
            self.walked = None;
            window.focus(&self.main_focus(cx), cx);
        }
        cx.notify();
    }

    /// The main view's keyboard focus.
    pub(super) fn main_focus(&self, cx: &App) -> FocusHandle {
        match self.conversation() {
            Some(view) if self.area == Area::Sessions => view.focus_handle(cx),
            None if self.area == Area::Sessions && self.sessions_page().is_some() => self.page_focus.clone(),
            None if self.area == Area::Sessions => self.landing.focus_handle(cx),
            _ => self.focus.clone(),
        }
    }

    /// Settings, on a place there (its key; a section's name alone is the computer shown's).
    pub fn show_setting(&mut self, section: &str, window: &mut Window, cx: &mut Context<Self>) {
        // (A section named alone is this computer's.)
        let area = Area::Settings;
        let place = match section {
            place if place.starts_with("yours/") || place.starts_with("box/") => place.to_owned(),
            named => crate::settings::box_key("", &named.to_lowercase().replace(' ', "-")),
        };
        if let Some(view) = self.area_view(area).cloned() {
            view.update(cx, |view, cx| view.select(Some(place), cx));
        }
        self.show_area(area, window, cx);
        self.note_settings_place(cx);
    }

    /// Accounts: at one of them, where it's known which.
    pub(super) fn show_accounts(&mut self, at: Option<&crate::rings::Accounts>, window: &mut Window, cx: &mut Context<Self>) {
        self.show_setting(crate::settings::ACCOUNTS, window, cx);
        if let (Some(at), Some(settings)) = (at, self.area_view(Area::Settings).and_then(|view| view.read(cx).settings()).cloned()) {
            settings.update(cx, |settings, cx| settings.reveal_account(&at.account, &at.computer, cx));
        }
    }

    /// The Settings button and ⌘,: Settings, where it was left.
    pub fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_area(Area::Settings, window, cx);
    }

    /// The settings place on screen now, where Settings is.
    fn settings_place_shown(&self, cx: &App) -> Option<String> {
        (self.area == Area::Settings).then(|| self.area_view(Area::Settings).and_then(|view| view.read(cx).selected().map(str::to_owned))).flatten()
    }

    /// Notes the settings place on screen as the last shown.
    fn note_settings_place(&mut self, cx: &mut Context<Self>) {
        let Some(place) = self.settings_place_shown(cx) else { return };
        if self.last_settings_place.as_deref() == Some(place.as_str()) {
            return;
        }
        self.last_settings_place = Some(place);
        self.keep_place(cx);
    }

    pub(super) fn area_picked(&mut self, view: &Entity<AreaView>, window: &mut Window, cx: &mut Context<Self>) {
        let (area, picked) = view.read_with(cx, |view, _| (view.area(), view.selected().map(str::to_owned)));
        // (The bots are in the column whatever is open.)
        if area == Area::Bots {
            self.switch_area(Area::Bots, window, cx);
        }
        if area == Area::Bots {
            self.restoring.bot = None;
        }
        if area == Area::Bots {
            if let Some(bot) = picked.as_deref().and_then(|key| key.strip_prefix("bot:")) {
                if let Some(session) = self.bot_session(bot, cx) {
                    self.open_bot_chat(bot, &session, None, window, cx);
                    return;
                }
            }
            // A bot on another of your computers opens into its chat as one here does, through
            // that computer's box.
            if let Some(there) = picked.as_deref().and_then(|key| key.strip_prefix("elsewhere:")).and_then(|bot| self.elsewhere_bot(bot, cx))
                && !there.session.is_empty()
                && !there.unfinished
                && self.client.peer(&there.computer_key).is_some()
            {
                self.open_bot_chat(&there.id, &there.session, None, window, cx);
                return;
            }
        }
        // Non-bot rows in Bots show their page.
        if area == Area::Bots {
            self.in_bot_chat = false;
            self.show_composer_on_screen(cx);
        }
        self.record(Nav::Area(area, picked), cx);
        self.note_settings_place(cx);
        cx.notify();
    }

    /// Asks the box what waits on you.
    pub(super) fn read_waiting(&mut self, cx: &mut Context<Self>) {
        let client = self.client.clone();
        if !self.live {
            let read = client.waiting();
            self.take_waiting(read, cx);
            return;
        }
        // One read at a time: changes meanwhile make one more once it's back.
        if self.waiting_task.is_some() {
            self.waiting_again = true;
            return;
        }
        self.waiting_task = Some(cx.spawn(async move |this, cx| {
            let read = cx.background_executor().spawn(async move { client.waiting() }).await;
            this.update(cx, |this, cx| {
                this.waiting_task = None;
                this.take_waiting(read, cx);
                if std::mem::take(&mut this.waiting_again) {
                    this.read_waiting(cx);
                }
            })
            .ok();
        }));
    }

    fn read_queue_badge(&mut self, cx: &mut Context<Self>) {
        let client = self.client.clone();
        if !self.live {
            match client.work_queue_view() {
                Ok(said) => self.take_queue_badge(said, cx),
                Err(_) => self.queue_badge_open_pending = false,
            }
        } else {
            self.queue_badge_task = Some(cx.spawn(async move |this, cx| {
                let read = cx.background_executor().spawn(async move { client.work_queue_view() }).await;
                this.update(cx, |this, cx| {
                    match read {
                        Ok(said) => this.take_queue_badge(said, cx),
                        Err(_) => this.queue_badge_open_pending = false,
                    }
                }).ok();
            }));
        }
    }

    pub(super) fn take_waiting(&mut self, read: kuvo_box::Result<Waiting>, cx: &mut Context<Self>) {
        // Couldn't be read now (a computer still starting): what was said stands, as last checked,
        // never as confirmed, until the box says the counts again. (One that turns the route down,
        // an older one without it, says nothing more each time: nothing to mark.)
        let unconfirmed = match &read {
            Ok(_) => false,
            Err(error) => error.refusal().is_none_or(|refusal| refusal.status >= 500),
        };
        let was = std::mem::replace(&mut self.waiting_unconfirmed, unconfirmed);
        let recovered = was && !unconfirmed;
        if was != unconfirmed {
            // (The Work Queue is read again with it: what it showed isn't drawn as now while its
            // computer starts, and comes back once it answers.)
            if let Some(queue) = self.area_view(Area::Queue).cloned() {
                queue.update(cx, |view, cx| view.counts_unconfirmed(unconfirmed, cx));
            }
            cx.notify();
        }
        if let Ok(waiting) = &read {
            let previous = self.queue_waiting.replace(waiting.queue);
            if previous != Some(waiting.queue) || recovered {
                self.read_queue_badge(cx);
            }
        }
        if let Ok(waiting) = read
            && self.waiting != waiting
        {
            self.waiting = waiting;
            cx.notify();
        }
    }

    // MARK: Where the window was

    /// Opens where this computer's window was last time, as kept under `key` in your settings
    /// (`yours::Place`), and keeps where it goes from now on. Called once, as the window makes it.
    pub fn restore(&mut self, key: String, window: &mut Window, cx: &mut Context<Self>) {
        let mut place = crate::yours::place(cx);
        self.collapsed = place.sidebar_folds.remove(&key).unwrap_or_default();
        let kept = place.computers.remove(&key);
        self.chief_first = kept.is_none();
        let spot = kept.unwrap_or_default();
        self.landing.update(cx, |landing, cx| landing.set_new_on(&key, cx));
        self.place_key = Some(key);
        self.prune_project_folds(cx);
        self.folded = spot.sidebar_folded;
        self.kept_area = spot.area.clone();
        self.restoring_now = true;
        for area in [Area::Bots, Area::Queue, Area::Settings] {
            let (Some(picked), Some(view)) = (spot.picked.get(area.slug()), self.area_view(area).cloned()) else { continue };
            view.update(cx, |view, cx| view.select_kept(Some(picked.clone()), cx));
            self.restoring.picks.push((area, picked.clone()));
        }
        self.last_settings_place = spot.settings.clone();
        self.restoring.session = spot.session;
        self.restoring.bot = spot.bot;
        self.restoring.reading = spot.reading;
        // (Opened as it was, not toggled: that would keep a place before this one's restored.)
        self.panels = spot.panels;
        let area = spot.area.as_deref().and_then(|slug| Area::ALL.into_iter().find(|area| area.slug() == slug && *area != Area::Sessions));
        if let Some(area) = area {
            self.show_area_as_kept(area, window, cx);
        }
        self.restoring_now = false;
        if self.listing.is_read() || matches!(self.lists, Lists::Failed(_) | Lists::Held) {
            self.restore_session(window, cx);
        }
        self.restore_bot(window, cx);
        self.check_picks(cx);
        cx.notify();
    }

    /// Shows `area` with the sidebar as it was (restoring isn't you asking for it).
    fn show_area_as_kept(&mut self, area: Area, window: &mut Window, cx: &mut Context<Self>) {
        let (folded, shown_narrow) = (self.folded, self.shown_narrow);
        self.show_area(area, window, cx);
        (self.folded, self.shown_narrow) = (folded, shown_narrow || self.out_for_settings);
    }

    /// The session list is read (or can't be): last time's conversation opens again where it's
    /// still there, behind whichever area is in front now; gone, or its box not reached, Sessions
    /// stays on its own view.
    pub(super) fn restore_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.restoring.session.take() else { return };
        if !self.listing.is_read() {
            return cx.notify();
        }
        // (Archived, or a bot's, it's still there: only one the list no longer has is gone.)
        if self.listing.facts(&session).is_none() {
            // (Gone for good: no longer kept.)
            self.keep_place(cx);
            return cx.notify();
        }
        // Behind another area, or with the keyboard somewhere of yours meanwhile (a search), it
        // opens without taking the keyboard or the window from you.
        let (area, folded, shown_narrow, out_for_settings) = (self.area, self.folded, self.shown_narrow, self.out_for_settings);
        let yours = window.focused(cx).filter(|focused| *focused != self.focus && *focused != self.landing.focus_handle(cx));
        let history = (area != Area::Sessions).then(|| (self.history.clone(), self.at));
        self.restoring_now = true;
        self.open_session_now(&session, window, cx);
        self.restoring_now = false;
        self.read_from_kept(&session, cx);
        if let Some((history, at)) = history {
            (self.history, self.at) = (history, at);
            self.area = area;
            self.show_composer_on_screen(cx);
            match self.bot_chat() {
                Some((_, view)) => window.focus(&view.focus_handle(cx), cx),
                None => window.focus(&self.focus, cx),
            }
        }
        (self.folded, self.shown_narrow, self.out_for_settings) = (folded, shown_narrow, out_for_settings);
        if let Some(yours) = yours {
            window.focus(&yours, cx);
        }
        cx.notify();
    }

    /// Bots' list is read: last time's bot conversation opens again where Bots is in front and
    /// the bot's still there; gone, Bots shows its own page. Until the list can say (its box not
    /// answering yet, as while it starts, or its other computers' bots not said yet), it waits:
    /// a bot not read yet isn't gone, and its page isn't where the window was. One on a computer
    /// whose first copy is still coming (`pendingComputers`) is waited for the same way.
    pub(super) fn restore_bot(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(bot) = self.restoring.bot.clone() else { return };
        let Some(view) = self.area_view(Area::Bots).cloned() else { return };
        let session = self.bot_session(&bot, cx);
        match view.read(cx).bots() {
            Reading::NotYet | Reading::Failed(_) => return,
            Reading::Ready(_) if self.area != Area::Bots => return,
            Reading::Ready(_) if session.is_none() && !self.bot_gone(&bot, cx) => return,
            Reading::Ready(_) => {}
        }
        self.restoring.bot = None;
        match session {
            Some(session) => {
                let yours = window.focused(cx).filter(|focused| *focused != self.focus && *focused != self.landing.focus_handle(cx));
                self.restoring_now = true;
                let (folded, shown_narrow) = (self.folded, self.shown_narrow);
                self.open_bot_chat(&bot, &session, None, window, cx);
                (self.folded, self.shown_narrow) = (folded, shown_narrow);
                self.restoring_now = false;
                self.read_from_kept(&session, cx);
                if let Some(yours) = yours {
                    window.focus(&yours, cx);
                }
            }
            None => {
                let key = format!("bot:{bot}");
                if view.read(cx).selected() == Some(key.as_str()) {
                    view.update(cx, |view, cx| view.select(None, cx));
                }
                self.keep_place(cx);
            }
        }
        cx.notify();
    }

    /// The conversation of `session` just opened again goes to where it was read up to last time.
    fn read_from_kept(&mut self, session: &str, cx: &mut Context<Self>) {
        let Some(at) = self.restoring.reading.remove(session) else { return };
        let view = match &self.bot_chat {
            Some(chat) if chat.session == session => Some(chat.view.clone()),
            _ => self.conversation().filter(|_| self.opened() == Some(session)).cloned(),
        };
        if let Some(view) = view {
            view.update(cx, |view, cx| view.read_from(&at, cx));
        }
    }

    /// Rows picked again as the window opened: one its list no longer has is unpicked (the list
    /// shows instead of a page saying it's gone). One picked anew since is left as it is.
    pub(super) fn check_picks(&mut self, cx: &mut Context<Self>) {
        if self.restoring.picks.is_empty() {
            return;
        }
        let mut left = Vec::new();
        let mut unpicked = false;
        for (area, key) in std::mem::take(&mut self.restoring.picks) {
            let Some(view) = self.area_view(area).cloned() else { continue };
            if view.read(cx).selected() != Some(key.as_str()) {
                continue;
            }
            match view.read(cx).still_there(&key, cx) {
                None => left.push((area, key)),
                Some(true) => {}
                Some(false) => {
                    view.update(cx, |view, cx| view.select(None, cx));
                    unpicked = true;
                }
            }
        }
        self.restoring.picks = left;
        if unpicked {
            self.keep_place(cx);
            cx.notify();
        }
    }

    /// Keeps where the window is now in your settings, for the next time it opens: what's still
    /// to be restored is kept as it was.
    pub(super) fn keep_place(&mut self, cx: &mut Context<Self>) {
        // (Still on its way to where it opens first: closed now, it goes there the next time.)
        let Some(key) = self.place_key.clone().filter(|_| !self.chief_first) else { return };
        // (What's New is read once: the window opens where you were before it.)
        if self.area != Area::WhatsNew {
            self.kept_area = Some(self.area.slug().to_owned());
        }
        // (What only lasts while it's open isn't a place to open on: New Bot, Add a Machine.)
        let keeps = |key: &str| !matches!(key, "new" | "add" | crate::group_chats::NEW);
        let mut picked = std::collections::BTreeMap::new();
        for area in [Area::Bots, Area::Queue, Area::Settings] {
            if let Some(selected) = self.area_view(area).and_then(|view| view.read(cx).selected()).filter(|key| keeps(key)) {
                picked.insert(area.slug().to_owned(), selected.to_owned());
            }
        }
        let session = self.restoring.session.clone().or_else(|| self.opened().map(str::to_owned));
        let bot = self.restoring.bot.clone().or_else(|| self.bot_chat.as_ref().filter(|_| self.in_bot_chat).map(|chat| chat.bot.clone()));
        // Where each conversation open is read up to; what's still to open, as it was kept.
        let mut reading = std::collections::BTreeMap::new();
        if self.restoring.session.is_some() || self.restoring.bot.is_some() {
            reading = self.restoring.reading.clone();
        }
        let open = self.conversation().zip(self.opened()).map(|(view, session)| (session.to_owned(), view.clone()));
        let bots = self.bot_chat.as_ref().map(|chat| (chat.session.clone(), chat.view.clone()));
        for (session, view) in open.into_iter().chain(bots) {
            match view.read(cx).read_at() {
                Some(at) => reading.insert(session, at),
                None => reading.remove(&session),
            };
        }
        self.reading_kept = reading.clone();
        self.remember_panel(cx);
        let spot = crate::yours::Spot { sidebar_folded: self.folded, area: self.kept_area.clone(), session, bot, picked, reading, panels: self.panels.clone(), settings: self.last_settings_place.clone() };
        crate::yours::keep(crate::yours::Moved::Spot(key, spot), cx);
    }

    /// Whether last time's conversation is still to open (nothing's drawn in its place meanwhile).
    pub fn is_restoring(&self) -> bool {
        self.restoring.session.is_some()
    }

    // MARK: Back and forward

    /// Notes going to `nav`, unless that's where the window is (or it's going back or forward).
    /// Where the window is now is kept as it settles (`keep_place`).
    pub(super) fn record(&mut self, nav: Nav, cx: &mut Context<Self>) {
        self.opening_session = None;
        self.chief_first = false;
        // A move of yours in Sessions: the conversation it was to open again goes unopened.
        if !self.restoring_now && matches!(nav, Nav::Session(_) | Nav::List(_) | Nav::Landing) {
            self.restoring.session = None;
        }
        let this = cx.entity().downgrade();
        cx.defer(move |cx| drop(this.update(cx, |this, cx| this.keep_place(cx))));
        // (Opening where the window was isn't steps of yours to go back through.)
        if self.restoring_now {
            self.history = vec![Step::new(nav)];
            self.at = 0;
            return;
        }
        if self.history.get(self.at).is_some_and(|step| step.nav == nav) {
            return;
        }
        self.been(&nav, cx);
        self.note_reading(cx);
        self.history.truncate(self.at + 1);
        self.history.push(Step::new(nav));
        if self.history.len() > HISTORY {
            self.history.remove(0);
        }
        self.at = self.history.len() - 1;
    }

    /// The conversation drawn for `nav` now, where it's one and still open.
    fn conversation_of(&self, nav: &Nav) -> Option<&Entity<ConversationView>> {
        match nav {
            Nav::Session(session) => self.conversation().filter(|_| self.opened() == Some(session.as_str())),
            Nav::BotChat { bot } => self.bot_chat.as_ref().filter(|chat| chat.bot == *bot).map(|chat| &chat.view),
            Nav::Landing | Nav::List(_) | Nav::Area(..) => None,
        }
    }

    /// Notes, on the place the window is leaving, how far down its conversation is read.
    fn note_reading(&mut self, cx: &App) {
        let Some(step) = self.history.get(self.at) else { return };
        let Some(view) = self.conversation_of(&step.nav).map(|view| view.read(cx)) else { return };
        self.history[self.at].read = view.read_at();
        let folds = view.open_folds();
        self.history[self.at].folds = (!folds.is_empty()).then(|| (view.session().to_owned(), folds));
    }

    pub fn can_go_back(&self) -> bool {
        self.at > 0
    }

    pub fn can_go_forward(&self) -> bool {
        self.at + 1 < self.history.len()
    }

    /// Release the page and return to where it opened. If that place is gone and
    /// there's nowhere else to go back to, show the area's own list.
    pub(super) fn back_from_page(&mut self, view: &Entity<AreaView>, window: &mut Window, cx: &mut Context<Self>) {
        let place = |this: &Self| this.history.get(this.at).map(|step| step.nav.clone());
        let here = place(self);
        self.go_back(window, cx);
        // A return within the area has already selected the page to keep.
        let stayed = place(self) == here;
        if stayed || self.area != view.read(cx).area() {
            view.update(cx, |view, cx| view.select(None, cx));
        }
        if stayed {
            self.area_picked(view, window, cx);
        }
    }

    pub fn go_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.can_go_back() {
            self.go(self.at - 1, window, cx);
        }
    }

    pub fn go_forward(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.can_go_forward() {
            self.go(self.at + 1, window, cx);
        }
    }

    /// Whether there's no going back to `nav`: a session deleted, or no longer shown, as an archived
    /// one; a bot's conversation or page, with its bot.
    fn place_gone(&self, nav: &Nav, cx: &App) -> bool {
        match nav {
            Nav::Session(session) => self.listing.is_read() && kuvo_box::sessions::place(self.listing.facts(session)).is_none() && !self.started.contains_key(session),
            Nav::BotChat { bot } => self.bot_gone(bot, cx),
            Nav::Area(Area::Bots, Some(key)) if crate::group_chats::reference(key).is_some() => {
                self.area_view(Area::Bots).is_some_and(|view| view.read(cx).still_there(key, cx) == Some(false))
            }
            Nav::Area(Area::Bots, Some(key)) => key.strip_prefix("bot:").or_else(|| key.strip_prefix("elsewhere:")).is_some_and(|bot| self.bot_gone(bot, cx)),
            _ => false,
        }
    }

    /// Goes to the place noted at `at` without noting it again. A session gone from the list
    /// since is passed over, as a way back to nothing.
    fn go(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        // Sessions gone from the list since are dropped from the history (and the places that
        // then repeat), so the press goes on to the next place there still is.
        let forward = at > self.at;
        self.note_reading(cx);
        let here = self.history[self.at].nav.clone();
        let mut kept: Vec<Step> = Vec::with_capacity(self.history.len());
        let mut target = None;
        let mut current = 0;
        for (ix, step) in self.history.iter().enumerate() {
            if ix != self.at && self.place_gone(&step.nav, cx) {
                continue;
            }
            if kept.last().is_some_and(|last| last.nav == step.nav) {
                if ix == self.at {
                    current = kept.len() - 1;
                }
                if ix == at {
                    target = Some(kept.len() - 1);
                }
                continue;
            }
            if ix == self.at {
                current = kept.len();
            }
            if ix == at {
                target = Some(kept.len());
            }
            kept.push(step.clone());
        }
        self.history = kept;
        self.at = current;
        let at = match target {
            Some(at) if at != current => at,
            // The place asked for went: the next one on that side, if any.
            _ if forward && current + 1 < self.history.len() => current + 1,
            _ if !forward && current > 0 => current - 1,
            _ => {
                cx.notify();
                return;
            }
        };
        debug_assert!(self.history[current].nav == here);
        let Step { nav, read, folds } = self.history[at].clone();
        let existing = self.conversation_of(&nav).map(|view| view.entity_id());
        let history = std::mem::take(&mut self.history);
        match &nav {
            Nav::Landing => self.new_session(None, window, cx),
            Nav::Session(session) => self.open_session(session, window, cx),
            Nav::List(page) => self.open_sessions_page(page.clone(), window, cx),
            Nav::Area(area, picked) => {
                if *area == Area::Bots {
                    self.in_bot_chat = false;
                }
                if *area == Area::Marketplace {
                    self.marketplace.update(cx, |view, cx| view.go_to(picked.as_deref(), window, cx));
                }
                if let Some(view) = self.area_view(*area).cloned() {
                    view.update(cx, |view, cx| view.select(picked.clone(), cx));
                }
                self.show_area(*area, window, cx);
            }
            // Its conversation as the box lists it now (a change of model may have given it a new one).
            Nav::BotChat { bot } => match self.bot_session(bot, cx) {
                Some(session) => self.open_bot_chat(bot, &session, None, window, cx),
                None => {
                    self.in_bot_chat = false;
                    if let Some(view) = self.area_view(Area::Bots).cloned() {
                        let key = if self.elsewhere_bot(bot, cx).is_some() { format!("elsewhere:{bot}") } else { format!("bot:{bot}") };
                        view.update(cx, |view, cx| view.select(Some(key), cx));
                    }
                    self.show_area(Area::Bots, window, cx);
                }
            },
        }
        self.history = history;
        self.at = at;
        // Read as far down as it was when it was left (a conversation opened anew starts at its latest).
        if let Some(view) = self.conversation_of(&nav).cloned() {
            let new = Some(view.entity_id()) != existing;
            view.update(cx, |view, cx| {
                if new && let Some((session, folds)) = folds && session == view.session() {
                    view.restore_folds(&folds, cx);
                }
                if let Some(read) = read {
                    view.read_from(&read, cx);
                }
            });
        }
        cx.notify();
    }
}
