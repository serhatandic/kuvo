//! Searching and walking the sidebar, the rail and its areas, and where the window was.

use super::*;

impl Workspace {
    // MARK: Search and walking the sidebar

    pub fn search(&self) -> &Entity<TextField> {
        &self.search
    }

    /// Whether nothing's typed in the search (cheaply, as the sidebar's rows ask while drawn).
    pub fn search_is_empty(&self) -> bool {
        self.finds_for.is_empty()
    }

    pub fn search_text(&self, cx: &App) -> String {
        self.search.read(cx).text().to_owned()
    }

    /// What the box found in conversations for the search as it is now.
    pub fn finds(&self) -> &[Found] {
        &self.finds
    }

    pub fn is_finding(&self) -> bool {
        self.finding
    }

    pub fn find_failed(&self) -> Option<&str> {
        self.find_failed.as_deref()
    }

    /// Where the keyboard is in the sidebar's list: a line's key.
    pub fn walked(&self) -> Option<&str> {
        self.walked.as_deref()
    }

    pub fn list_focus(&self) -> &FocusHandle {
        &self.list_focus
    }

    pub fn list_scroll(&self) -> &ScrollHandle {
        &self.list_scroll
    }

    pub(crate) fn needs_scroll(&self) -> &ScrollHandle {
        &self.needs_scroll
    }

    /// The search changed: names match at once; conversations once typing pauses, from three
    /// characters (the box searches them).
    pub(super) fn search_changed(&mut self, cx: &mut Context<Self>) {
        self.walked = None;
        let query = self.search_text(cx).trim().to_owned();
        if query == self.finds_for {
            self.prune_session_popover(cx);
            cx.notify();
            return;
        }
        self.finds.clear();
        self.find_failed = None;
        self.finds_for = query.clone();
        self.found_afresh();
        self.find_task = None;
        self.finding = query.chars().count() >= SEARCHED_FROM;
        if self.finding {
            self.find_task = self.search_conversations(query, Self::found, cx);
        }
        self.prune_session_popover(cx);
        cx.notify();
    }

    pub(super) fn search_conversations(
        &mut self,
        query: String,
        done: fn(&mut Self, &str, kuvo_box::Result<Vec<Found>>, &mut Context<Self>),
        cx: &mut Context<Self>,
    ) -> Option<Task<()>> {
        let client = self.client.clone();
        if self.live {
            Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(SEARCH_PAUSE).await;
                let asked = query.clone();
                let found = cx.background_executor().spawn(async move { client.search(&asked, SEARCH_MOST) }).await;
                this.update(cx, |this, cx| done(this, &query, found, cx)).ok();
            }))
        } else {
            // Tests and shots receive the stand-in's answer immediately.
            let found = client.search(&query, SEARCH_MOST);
            done(self, &query, found, cx);
            None
        }
    }

    /// What the box found for `query`, unless the search has changed since.
    fn found(&mut self, query: &str, found: kuvo_box::Result<Vec<Found>>, cx: &mut Context<Self>) {
        if query != self.finds_for {
            return;
        }
        self.finding = false;
        match found {
            Ok(finds) => self.finds = finds,
            Err(error) => self.find_failed = Some(error.to_string()),
        }
        self.prune_session_popover(cx);
        cx.notify();
    }

    pub fn clear_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search.update(cx, |field, cx| field.set_text("", cx));
        self.walked = None;
        self.prune_session_popover(cx);
        window.focus(&self.search.focus_handle(cx), cx);
        cx.notify();
    }

    /// Puts the keyboard in the sidebar's search.
    pub fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.sidebar_available(cx) {
            return;
        }
        self.bring_out_sidebar(window);
        if self.compact_sidebar_visible(window.viewport_size().width, cx) && self.open_quick_search(window, cx).is_some() {
            self.keep_place(cx);
            return;
        }
        if self.area != Area::Sessions {
            self.show_area(Area::Sessions, window, cx);
        }
        self.keep_place(cx);
        self.walked = None;
        window.focus(&self.search.focus_handle(cx), cx);
        cx.notify();
    }

    /// Steps the keyboard through the sidebar's list, `by` one down or up. Up from its first row
    /// goes back to the search.
    pub fn walk(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        let lines = sidebar::lines(self, cx);
        let walkable: Vec<usize> = lines.iter().enumerate().filter(|(_, line)| line.walkable()).map(|(ix, _)| ix).collect();
        if walkable.is_empty() {
            return;
        }
        let at = self.walked.as_ref().and_then(|key| walkable.iter().position(|ix| &lines[*ix].key() == key));
        let next = match (at, by > 0) {
            (None, true) => Some(0),
            (None, false) => Some(walkable.len() - 1),
            (Some(at), true) => Some((at + 1).min(walkable.len() - 1)),
            (Some(0), false) => None,
            (Some(at), false) => Some(at - 1),
        };
        match next {
            Some(next) => {
                let ix = walkable[next];
                self.walked = Some(lines[ix].key());
                // (What's pinned on top scrolls apart from the list under it.)
                match ix.checked_sub(sidebar::pinned(&lines)) {
                    Some(ix) => self.list_scroll.scroll_to_item(ix),
                    None => self.needs_scroll.scroll_to_item(ix),
                }
                window.focus(&self.list_focus, cx);
            }
            None => {
                self.walked = None;
                window.focus(&self.search.focus_handle(cx), cx);
            }
        }
        cx.notify();
    }

    /// Return: opens the session under the keyboard (from the search, the first one found), folds
    /// a project, or shows more of one.
    pub fn open_walked(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let lines = sidebar::lines(self, cx);
        let line = match &self.walked {
            Some(key) => lines.iter().find(|line| &line.key() == key),
            // From the search: the first found, once something's searched for.
            None if !self.search_text(cx).trim().is_empty() => lines.iter().find(|line| line.walkable()),
            None => None,
        };
        match line.cloned() {
            Some(Line::Project(directory)) => {
                self.walked = Some(Line::Project(directory.clone()).key());
                self.toggle_project(&directory, cx);
            }
            // (Chats fold as a project does, from their header.)
            Some(Line::Header("Chats")) => self.toggle_project(sidebar::CHATS, cx),
            Some(Line::More(key) | Line::Fewer(key)) if key == sidebar::NEEDS => self.toggle_all_needs(cx),
            Some(Line::More(directory)) if self.project_list(&directory).is_some() => self.show_more(&directory, cx),
            Some(Line::More(directory)) => self.toggle_all(&directory, cx),
            Some(Line::Fewer(directory)) => self.show_fewer(&directory, cx),
            Some(Line::Archived) => self.open_archived(true, window, cx),
            Some(Line::MoreArchived { key, .. }) => self.show_more_archived(&key, cx),
            Some(Line::AllSubs(id)) => {
                // (The keyboard goes on from the first one it adds, where this row was.)
                self.walked = self.listing.sub_sessions(&id).get(sidebar::SHOWN).map(|sub| Line::Session { id: sub.clone(), section: "sub", nested: true }.key());
                self.show_all_subs(&id, cx);
            }
            Some(Line::Session { id, .. }) | Some(Line::Found { id, .. }) | Some(Line::Needs { id, .. }) => {
                self.walked = None;
                self.open_session(&id, window, cx);
                // (One already open: the keyboard goes back to it all the same.)
                if let Some(view) = self.conversation() {
                    window.focus(&view.focus_handle(cx), cx);
                }
            }
            _ => {}
        }
        cx.notify();
    }

    /// →: shows what's folded under the row the keyboard is on (a session's sub-sessions, a
    /// project's sessions, Chats).
    pub fn unfold_walked(&mut self, cx: &mut Context<Self>) {
        match self.walked_line(cx) {
            Some((Line::Session { id, section: "project" | "chat", .. }, _)) if !self.is_unfolded(&id) && !self.listing.sub_sessions(&id).is_empty() => self.toggle_subs(&id, cx),
            Some((Line::Project(directory), _)) if self.is_collapsed(&directory) => self.toggle_project(&directory, cx),
            Some((Line::Header("Chats"), _)) if self.is_collapsed(sidebar::CHATS) => self.toggle_project(sidebar::CHATS, cx),
            _ => {}
        }
    }

    /// ←: folds what → shows; on a sub-session, goes up to its session.
    pub fn fold_walked(&mut self, cx: &mut Context<Self>) {
        match self.walked_line(cx) {
            Some((Line::Session { id, section: "project" | "chat", .. }, _)) if self.is_unfolded(&id) => self.toggle_subs(&id, cx),
            Some((Line::Session { section: "sub", .. }, Some((ix, lead)))) => {
                self.walked = Some(lead.key());
                self.list_scroll.scroll_to_item(ix);
                cx.notify();
            }
            Some((Line::AllSubs(id), _)) => self.toggle_subs(&id, cx),
            Some((Line::Project(directory), _)) if !self.is_collapsed(&directory) => self.toggle_project(&directory, cx),
            Some((Line::Header("Chats"), _)) if !self.is_collapsed(sidebar::CHATS) => self.toggle_project(sidebar::CHATS, cx),
            _ => {}
        }
    }

    /// The row the keyboard is on, with the session it's under (a sub-session's) and where that
    /// one is in the scrolled list.
    fn walked_line(&self, cx: &App) -> Option<(Line, Option<(usize, Line)>)> {
        let key = self.walked.as_ref()?;
        let lines = sidebar::lines(self, cx);
        let at = lines.iter().position(|line| &line.key() == key)?;
        let lead = sidebar::lead_line(&lines, at).map(|ix| (ix.saturating_sub(sidebar::pinned(&lines)), lines[ix].clone()));
        Some((lines[at].clone(), lead))
    }

    /// Escape: out of the list, to the search; in the search, its words cleared, or (with none) back
    /// to the conversation or the landing view. Out of what's archived first, back to the sessions.
    pub fn leave_walk(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.archived_filter() && self.search_is_empty() {
            self.leave_archived(true, window, cx);
        } else if self.walked.take().is_some() {
            window.focus(&self.search.focus_handle(cx), cx);
        } else if !self.search_text(cx).is_empty() {
            self.search.update(cx, |field, cx| field.set_text("", cx));
        } else {
            match self.conversation() {
                Some(view) => window.focus(&view.focus_handle(cx), cx),
                None => window.focus(&self.landing.focus_handle(cx), cx),
            }
        }
        cx.notify();
    }

    // MARK: The rail and its areas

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
            self.help_for_release(cx);
            cx.notify();
        }
        // (The box that lists them may have changed with them, `set_lister`: handed on each time.)
        self.sync_offers(cx);
    }

    /// Your computers, as the box lists them.
    pub fn computers(&self) -> &Reading<Vec<Computer>> {
        &self.computers
    }

    /// An area's sidebar view (none for Sessions, which the workspace draws itself).
    pub fn area_view(&self, area: Area) -> Option<&Entity<AreaView>> {
        self.areas.iter().find(|(of, _)| *of == area).map(|(_, view)| view)
    }

    /// Whether the area's sidebar shows now: in a wide window unless folded by its button, in a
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
        // The box's count, from the rail's own reads alone: a list read from before the box was told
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

    /// The rail's button: the Marketplace as it was left, or its home from one of its pages.
    pub(super) fn press_marketplace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.area == Area::Marketplace {
            self.marketplace.update(cx, |view, cx| view.go_to(None, window, cx));
        }
        self.show_area(Area::Marketplace, window, cx);
    }

    /// A page hidden by navigation won't see the keyboard leave its editor.
    pub(super) fn switch_area(&mut self, area: Area, cx: &mut Context<Self>) {
        if self.area == Area::Queue && area != Area::Queue
            && let Some(page) = self.area_view(Area::Queue).and_then(|view| view.read(cx).queue_page().cloned())
        {
            page.update(cx, |page, cx| page.leave_writing(cx));
        }
        self.area = area;
    }

    pub fn show_area(&mut self, area: Area, window: &mut Window, cx: &mut Context<Self>) {
        self.session_with_bot_strip = false;
        if area == Area::Queue { self.queue_opened(cx); }
        self.switch_area(area, cx);
        self.sidebar_for_area(window);
        if area == Area::Insights || area == Area::Library {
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
                let nav = self.opened().map_or(Nav::Landing, |session| Nav::Session(session.to_owned()));
                self.record(nav, cx);
                self.tell_read(cx);
                match self.conversation() {
                    Some(view) => window.focus(&view.focus_handle(cx), cx),
                    None => window.focus(&self.landing.focus_handle(cx), cx),
                }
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
                // Settings opens on your computers as they are now, where they aren't followed.
                if area == Area::Settings && self._computers_follow.is_none() {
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

    /// Shows the area's sidebar: unfolded in a wide window, brought out in a narrow one (where it
    /// folds again once the window changes width class).
    fn bring_out_sidebar(&mut self, window: &Window) {
        self.narrow = self.narrow_at(window.viewport_size().width);
        if self.narrow {
            self.shown_narrow = true;
        } else {
            self.folded = false;
        }
    }

    /// The sidebar as another area opens: a wide window's stays as you left it (folded or not,
    /// one state for every area), a narrow one's comes out with the area's list, as it starts
    /// folded there.
    pub(super) fn sidebar_for_area(&mut self, window: &Window) {
        self.narrow = self.narrow_at(window.viewport_size().width);
        if self.narrow {
            self.shown_narrow = true;
        }
    }

    /// The areas the rail may show, in its order: the Library and Marketplace only where this
    /// computer's Kuvo has them.
    pub fn rail_areas(&self) -> Vec<Area> {
        let gate = self.client.drawn_gate();
        Area::HIDEABLE.into_iter().filter(|area| match area {
            Area::Library => gate.has("library"),
            Area::Marketplace => gate.has("marketplace"),
            _ => true,
        }).collect()
    }

    /// Shows an area in the rail, or hides it (kept in your settings on this device). Hiding the
    /// one open moves to the first that shows.
    pub fn show_in_sidebar(&mut self, area: Area, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        crate::yours::change(crate::yours::Change::ShowInSidebar(area.slug().to_owned(), on), cx);
        if !on && self.area == area {
            let appearance = crate::yours::now(cx).appearance;
            let next = self.rail_areas().into_iter().find(|each| appearance.shows_area(each.slug())).unwrap_or(Area::Settings);
            if next == Area::Settings {
                self.open_settings(window, cx);
            } else {
                self.show_area(next, window, cx);
            }
        }
        cx.notify();
    }

    /// A press on an area's rail button: the area open folds its sidebar away (or brings it back);
    /// another opens. (Marketplace has no sidebar: it goes back to its first page.)
    pub fn rail_pressed(&mut self, area: Area, window: &mut Window, cx: &mut Context<Self>) {
        if self.area == Area::Insights && area == Area::Insights { return; }
        if area == Area::Settings && self.area != Area::Settings {
            self.open_settings(window, cx);
            return;
        }
        // When the Sessions rail is pressed again with unread work but none of its rows show a
        // new-reply mark (folded, paged out, or filtered), use the first target named by the box.
        // (Coming back from another area, Sessions shows the conversation that was open.)
        if area == Area::Sessions && self.area == Area::Sessions && self.waiting().sessions == 0 && self.open_hidden_unread(window, cx) {
            return;
        }
        if area != self.area {
            if area == Area::Bots {
                return self.show_bots(window, cx);
            }
            self.show_area(area, window, cx);
            return;
        }
        if area == Area::Marketplace {
            return self.press_marketplace(window, cx);
        }
        if area == Area::Queue { self.queue_opened(cx); }
        self.toggle_sidebar(window, cx);
    }

    /// The first new reply that no row on screen marks: its project is folded, it's past the rows
    /// shown, or the list is away. What the Sessions icon's blue dot stands for while Sessions is
    /// open, and what a press on it opens.
    pub(crate) fn hidden_unread(&self, cx: &App) -> Option<kuvo_box::sessions::UnreadTarget> {
        let first = self.listing.unread_sessions().iter().find(|target| self.opened() != Some(target.session.as_str()))?;
        let marked = self.area == Area::Sessions && self.sidebar_shown() && sidebar::lines(self, cx).iter().any(|line| match line {
            sidebar::Line::Session { id, .. } => self.listing.session_unread(id)
                && self.opened() != Some(id.as_str())
                && !self.is_unsent(id)
                && self.listing.facts(id).is_some_and(|facts| !facts.is_at_work() && facts.asked.is_none()),
            _ => false,
        });
        (!marked).then(|| first.clone())
    }

    fn open_hidden_unread(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(first) = self.hidden_unread(cx) else { return false };
        if self.area != Area::Sessions {
            self.show_area(Area::Sessions, window, cx);
        }
        self.bring_out_sidebar(window);
        if let Some(project) = first.project.as_deref() {
            if self.is_collapsed(project) {
                self.toggle_project(project, cx);
            }
        } else if self.is_collapsed(sidebar::CHATS) {
            self.toggle_project(sidebar::CHATS, cx);
        }
        self.open_session(&first.session, window, cx);
        true
    }

    /// Folds the open area's sidebar away, or brings it back (its rail button pressed again, or
    /// View › Show Sidebar).
    pub fn toggle_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // (The window as it is now, should it have changed since it was last drawn.)
        self.narrow = self.narrow_at(window.viewport_size().width);
        if self.narrow {
            self.shown_narrow = !self.shown_narrow;
        } else {
            self.folded = !self.folded;
            self.keep_place(cx);
        }
        self.prune_session_popover(cx);
        if !self.sidebar_shown() {
            self.end_sidebar_resize(cx);
        }
        // Folded with the keyboard in it (its search, its list): the keyboard goes to the main view.
        if !self.sidebar_shown() && (self.search.focus_handle(cx).is_focused(window) || self.list_focus.is_focused(window)) {
            self.walked = None;
            window.focus(&self.main_focus(cx), cx);
        }
        cx.notify();
    }

    /// The main view's keyboard focus.
    pub(super) fn main_focus(&self, cx: &App) -> FocusHandle {
        match self.conversation() {
            Some(view) if self.area == Area::Sessions => view.focus_handle(cx),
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
        if area == Area::Bots && self.area == Area::Sessions && self.session_with_bot_strip {
            self.area = Area::Bots;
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
        let spot = crate::yours::place(cx).computers.get(&key).cloned().unwrap_or_default();
        self.landing.update(cx, |landing, cx| landing.set_new_on(&key, cx));
        self.place_key = Some(key);
        self.folded = spot.sidebar_folded;
        self.kept_area = spot.area.clone();
        self.restoring_now = true;
        for area in [Area::Bots, Area::Queue, Area::Settings] {
            let (Some(picked), Some(view)) = (spot.picked.get(area.slug()), self.area_view(area).cloned()) else { continue };
            view.update(cx, |view, cx| view.select(Some(picked.clone()), cx));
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
        (self.folded, self.shown_narrow) = (folded, shown_narrow);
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
        let (area, folded, shown_narrow) = (self.area, self.folded, self.shown_narrow);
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
        (self.folded, self.shown_narrow) = (folded, shown_narrow);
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
            match view.read(cx).still_there(&key) {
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
        let Some(key) = self.place_key.clone() else { return };
        self.kept_area = Some(self.area.slug().to_owned());
        // (What only lasts while it's open isn't a place to open on: New Bot, Add a Machine.)
        let keeps = |key: &str| !matches!(key, "new" | "add" | crate::group_chats::NEW) && !key.starts_with("edit-group:");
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
        // A move of yours in Sessions: the conversation it was to open again goes unopened.
        if !self.restoring_now && matches!(nav, Nav::Session(_) | Nav::Landing) {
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
            Nav::Landing | Nav::Area(..) => None,
        }
    }

    /// Notes, on the place the window is leaving, how far down its conversation is read.
    fn note_reading(&mut self, cx: &App) {
        let Some(step) = self.history.get(self.at) else { return };
        let read = self.conversation_of(&step.nav).and_then(|view| view.read(cx).read_at());
        self.history[self.at].read = read;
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

    /// Goes to the place noted at `at` without noting it again. A session gone from the list
    /// since is passed over, as a way back to nothing.
    fn go(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        // Sessions gone from the list since are dropped from the history (and the places that
        // then repeat), so the press goes on to the next place there still is.
        let forward = at > self.at;
        self.note_reading(cx);
        let here = self.history[self.at].nav.clone();
        // (Gone: deleted, or no longer shown, as an archived one.)
        // (A bot's conversation goes with its bot, and its page too.)
        let gone = |nav: &Nav, this: &Self| match nav {
            Nav::Session(session) => this.listing.is_read() && kuvo_box::sessions::place(this.listing.facts(session)).is_none() && !this.started.contains_key(session),
            Nav::BotChat { bot } => this.bot_gone(bot, cx),
            Nav::Area(Area::Bots, Some(key)) => key.strip_prefix("bot:").or_else(|| key.strip_prefix("elsewhere:")).is_some_and(|bot| this.bot_gone(bot, cx)),
            _ => false,
        };
        let mut kept: Vec<Step> = Vec::with_capacity(self.history.len());
        let mut target = None;
        let mut current = 0;
        for (ix, step) in self.history.iter().enumerate() {
            if ix != self.at && gone(&step.nav, self) {
                continue;
            }
            if kept.last().is_some_and(|last| last.nav == step.nav) {
                if ix == self.at {
                    current = kept.len() - 1;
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
        let Step { nav, read } = self.history[at].clone();
        let history = std::mem::take(&mut self.history);
        match &nav {
            Nav::Landing => self.new_session(None, window, cx),
            Nav::Session(session) => self.open_session(session, window, cx),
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
        if let (Some(read), Some(view)) = (read, self.conversation_of(&nav).cloned()) {
            view.update(cx, |view, cx| view.read_from(&read, cx));
        }
        cx.notify();
    }
}
