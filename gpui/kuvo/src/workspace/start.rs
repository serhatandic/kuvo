//! The sidebar session lists and the landing view where a new session starts.

use super::*;

/// Where new sessions started, whether it was picked, and on which computer (none: this one).
pub(super) struct Before {
    place: Option<StartIn>,
    picked: bool,
    on: Option<String>,
}

impl Workspace {
    pub fn is_landing(&self) -> bool {
        matches!(self.open, Open::Landing)
    }

    pub fn landing(&self) -> &Entity<Composer> {
        &self.landing
    }

    /// The session open, if one is.
    pub fn opened(&self) -> Option<&str> {
        match &self.open {
            Open::Conversation { session, .. } => Some(session),
            Open::Landing | Open::List(_) => None,
        }
    }

    /// Whether the window shows what a notice leads to: that very session, bot's conversation or
    /// group chat.
    pub(crate) fn shows(&self, destination: &crate::notifications::Destination, cx: &App) -> bool {
        use crate::notifications::Destination;
        let picked = |key: String| self.area == Area::Bots && !self.in_bot_chat && self.area_view(Area::Bots).is_some_and(|view| view.read(cx).selected() == Some(key.as_str()));
        match destination {
            // (Behind a panel that fills the window, a conversation isn't seen.)
            Destination::Session(_) if self.is_panel_filled() => false,
            Destination::Session(id) => (self.area == Area::Sessions && self.opened() == Some(*id)) || self.bot_chat().is_some_and(|(_, view)| view.read(cx).session() == *id),
            Destination::Group(id) => self.area_view(Area::Bots).and_then(|view| view.read(cx).group_chats()?.read(cx).earlier(id)).is_some_and(picked),
            Destination::GroupChat(group_chat) => picked(crate::group_chats::key(group_chat)),
            _ => false,
        }
    }

    pub fn conversation(&self) -> Option<&Entity<ConversationView>> {
        match &self.open {
            Open::Conversation { view, .. } => Some(view),
            Open::Landing | Open::List(_) => None,
        }
    }

    pub fn is_collapsed(&self, project: &str) -> bool {
        self.collapsed.contains(project)
    }

    pub fn toggle_project(&mut self, project: &str, cx: &mut Context<Self>) {
        if !self.collapsed.remove(project) {
            self.collapsed.insert(project.to_owned());
        }
        self.keep_project_folds(cx);
        self.prune_session_popover(cx);
        cx.notify();
    }

    fn keep_project_folds(&self, cx: &App) {
        if let Some(key) = &self.place_key {
            crate::yours::keep(crate::yours::Moved::SidebarFolds(key.clone(), self.collapsed.clone()), cx);
        }
    }

    /// A confirmed removal also covers the last project on an otherwise empty computer.
    pub(crate) fn forget_project_fold(&mut self, project: &str, cx: &App) {
        if self.collapsed.remove(project) {
            self.keep_project_folds(cx);
        }
    }

    /// A missing computer can be offline without being listed as pending. Only its own
    /// rows can tell us that its list is here. Chats can be empty and come back later.
    pub(super) fn prune_project_folds(&mut self, cx: &App) {
        let list = &self.listing;
        // The merged list can arrive with just the other computers, before this one's list.
        if !list.is_read() || list.at() == Some("peers") || !list.pending().is_empty() {
            return;
        }
        if self.collapsed.iter().all(|key| key == crate::sidebar::CHATS || list.project(key).is_some()) {
            return;
        }
        // A session can supply its folder even when there's no project record.
        let sidebar = list.sidebar();
        let folders: HashSet<_> = sidebar.projects.iter().map(|group| group.directory.as_str()).collect();
        let mut heard: HashSet<_> = list.projects().values().filter_map(|project| project.on.as_ref())
            .chain(list.sessions().values().filter_map(|session| session.on.as_ref()))
            .filter(|on| !on.away)
            .map(|on| on.id.as_str())
            .collect();
        for pending in list.pending_computers() {
            heard.remove(pending.id.as_str());
        }
        let before = self.collapsed.len();
        self.collapsed.retain(|key| {
            key == crate::sidebar::CHATS || folders.contains(key.as_str())
                || kuvo_box::sessions::project_elsewhere(key).is_some_and(|(owner, _)| !heard.contains(owner))
        });
        if self.collapsed.len() != before {
            self.keep_project_folds(cx);
        }
    }

    /// Whether the box says each session's sub-sessions; an older one says only its subagents.
    pub(crate) fn lists_sub_sessions(&self) -> bool {
        self.info.as_ref().is_some_and(|info| info.has(kuvo_box::sessions::SUB_SESSIONS))
    }

    /// Whether session `id`'s sub-sessions show under it.
    pub fn is_unfolded(&self, id: &str) -> bool {
        self.unfolded.contains_key(id)
    }

    pub(crate) fn shows_all_subs(&self, id: &str) -> bool {
        self.unfolded.get(id) == Some(&true)
    }

    /// The arrow on a session's row: shows its sub-sessions under it, or folds them away again.
    /// The keyboard, on one of them, goes up to it.
    pub fn toggle_subs(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.unfolded.contains_key(id) {
            let lines = crate::sidebar::lines(self);
            if let Some(at) = self.walked.as_ref().and_then(|key| lines.iter().position(|line| &line.key() == key))
                && let Some(lead) = crate::sidebar::lead_line(&lines, at)
                && matches!(&lines[lead], crate::sidebar::Line::Session { id: over, .. } if over == id)
            {
                self.walked = Some(lines[lead].key());
            }
            self.unfolded.remove(id);
        } else {
            self.unfolded.insert(id.to_owned(), false);
        }
        self.prune_session_popover(cx);
        cx.notify();
    }

    /// "Show all" under a session's first sub-sessions. Folding it goes back to the first ones.
    pub fn show_all_subs(&mut self, id: &str, cx: &mut Context<Self>) {
        self.unfolded.insert(id.to_owned(), true);
        cx.notify();
    }

    /// A sub-session about to open, from anywhere: its session unfolds, so its row shows. One with
    /// a row of its own in the list (pinned, or in another project than its starter) shows already.
    pub(super) fn unfold_to(&mut self, session: &str) {
        let list = match kuvo_box::sessions::place(self.listing.facts(session)) {
            Some(kuvo_box::sessions::Place::Project(project)) => self.project_list(&project),
            Some(kuvo_box::sessions::Place::Chat) => self.project_list(crate::sidebar::CHATS),
            None => None,
        };
        if list.is_some_and(|list| list.iter().any(|id| id == session)) {
            return;
        }
        let Some(lead) = self.listing.lead_of(session).map(str::to_owned) else { return };
        let past = self.listing.sub_sessions(&lead).iter().position(|sub| sub == session).is_some_and(|at| at >= crate::sidebar::SHOWN);
        *self.unfolded.entry(lead).or_insert(false) |= past;
    }

    pub fn shows_all_needs(&self) -> bool {
        self.all_needs
    }

    /// "N more" and "Show fewer" under "Needs You".
    pub(crate) fn toggle_all_needs(&mut self, cx: &mut Context<Self>) {
        self.all_needs = !self.all_needs;
        self.prune_session_popover(cx);
        cx.notify();
    }

    pub fn shows_all_chats(&self) -> bool {
        self.all_chats
    }

    /// "Show more" under a project's list, or "Show fewer" where it's opened.
    pub fn toggle_all(&mut self, project: &str, cx: &mut Context<Self>) {
        if project != crate::sidebar::CHATS || self.listing.chats().is_some() {
            return if self.pages.contains_key(project) && self.more_of(project).is_none() { self.show_fewer(project, cx) } else { self.show_more(project, cx) };
        }
        self.all_chats = !self.all_chats;
        self.prune_session_popover(cx);
        cx.notify();
    }

    /// The conversation open, a subagent that takes no messages as its box says: its note in the
    /// composer's place, with the way to the conversation that started it.
    pub(super) fn show_refuses(&self, cx: &mut Context<Self>) {
        let Open::Conversation { view, session } = &self.open else { return };
        let facts = self.listing.facts(session);
        let refuses = facts.and_then(|facts| facts.messages.as_ref()).filter(|messages| messages.refused()).map(|messages| {
            let parent = facts.and_then(|facts| facts.parent.clone()).map(|parent| {
                let title = self.listing.facts(&parent).map_or(kuvo_box::sessions::UNTITLED, |facts| facts.shown_title()).to_owned();
                let short = if title.chars().count() > 32 { format!("{}…", title.chars().take(31).collect::<String>().trim_end()) } else { title };
                (parent, format!("“{short}”"))
            });
            crate::conversation::Refuses { note: messages.note.clone().unwrap_or_else(|| "This subagent takes no messages.".into()), parent }
        });
        view.update(cx, |view, cx| view.set_refuses(refuses, cx));
    }

    /// The current page of a project or Chats. A project row can still be in flight.
    pub fn project_list(&self, project: &str) -> Option<&[String]> {
        if let Some(page) = self.pages.get(project).and_then(|page| page.page.as_ref()) {
            return Some(&page.sessions);
        }
        if project == crate::sidebar::CHATS {
            return self.listing.chats().map(|list| list.shown.as_slice());
        }
        self.listing.projects().get(project).map(|listed| listed.shown.as_slice())
    }

    /// What "Show more" under a project adds next, as its box says; none once all show.
    pub fn more_of(&self, project: &str) -> Option<&kuvo_box::sessions::ShowMore> {
        match self.pages.get(project).and_then(|page| page.page.as_ref()) {
            Some(page) => page.more.as_ref(),
            None if project == crate::sidebar::CHATS => self.listing.chats().and_then(|list| list.more.as_ref()),
            None => self.listing.projects().get(project).and_then(|listed| listed.more.as_ref()),
        }
    }

    /// The size of the whole list, once its row has arrived.
    pub fn total_of(&self, project: &str) -> Option<u64> {
        match self.pages.get(project).and_then(|page| page.page.as_ref()) {
            Some(page) => Some(page.total).filter(|total| *total > 0),
            None if project == crate::sidebar::CHATS => self.listing.chats().map(|list| list.total),
            None => self.listing.projects().get(project).map(|listed| listed.total),
        }
    }

    /// Whether "Show more" opened a project's list further than it shows first.
    pub fn shows_more(&self, project: &str) -> bool {
        self.pages.contains_key(project)
    }

    /// Whether "Show more" under a project is on its way, and why the last one couldn't be shown.
    pub fn paging(&self, project: &str) -> (bool, Option<&str>) {
        self.pages.get(project).map_or((false, None), |page| (page.asking, page.failed.as_deref()))
    }

    /// "Show more": its list as far as the box's next page goes.
    pub fn show_more(&mut self, project: &str, cx: &mut Context<Self>) {
        let Some(more) = self.more_of(project).cloned() else { return };
        let page = self.pages.entry(project.to_owned()).or_default();
        if page.asking {
            return;
        }
        page.cursor = more.cursor;
        page.failed = None;
        self.read_page(project, cx);
    }

    /// "Show fewer": its first sessions again.
    pub fn show_fewer(&mut self, project: &str, cx: &mut Context<Self>) {
        self.pages.remove(project);
        self.prune_session_popover(cx);
        cx.notify();
    }

    /// A project's page read from its box, with the cursor it was asked with (again as its list
    /// changes); one asked again while it's on its way is read once more after it.
    pub(super) fn read_page(&mut self, project: &str, cx: &mut Context<Self>) {
        let Some(page) = self.pages.get_mut(project) else { return };
        if page.asking {
            page.again = true;
            return;
        }
        page.asking = true;
        page.again = false;
        let key = project.to_owned();
        let (client, cursor, project) = (self.client.clone(), page.cursor.clone(), project.to_owned());
        let asked = (project.clone(), cursor.clone());
        let work = move || match by_bots_of(&asked.0) {
            Some(project) => client.sessions_by_bots(project, Some(asked.1.as_str()).filter(|cursor| !cursor.is_empty())),
            None => client.session_page(&asked.0, &asked.1),
        };
        let done = move |this: &mut Self, result: kuvo_box::Result<kuvo_box::sessions::Page>, cx: &mut Context<Self>| {
            let Some(page) = this.pages.get_mut(&project) else { return };
            // (Asked with a cursor since given up: what it brought goes.)
            if page.cursor != cursor {
                page.asking = false;
                return this.read_page(&project, cx);
            }
            page.asking = false;
            match result {
                Ok(read) => page.page = Some(read),
                Err(error) => page.failed = Some(kuvo_box::accounts::said(&error)),
            }
            if page.again {
                this.read_page(&project, cx);
            }
            this.prune_session_popover(cx);
            cx.notify();
        };
        cx.notify();
        if !self.live {
            let result = work();
            return done(self, result, cx);
        }
        let task = cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { work() }).await;
            this.update(cx, |this, cx| done(this, result, cx)).ok();
        });
        if let Some(page) = self.pages.get_mut(&key) {
            page._task = Some(task);
        }
    }

    pub(super) fn workspace_visible(&self, cx: &App) -> bool {
        self.front && self.window_visible
            && cx.try_global::<crate::at_computer::Screen>().is_none_or(|screen| screen.visible)
    }

    /// The workspace, its page and its window all have to be visible. A
    /// hidden window may never render again, so visibility observers call this too.
    pub(super) fn update_content_visibility(&mut self, cx: &mut Context<Self>) {
        let visible = self.workspace_visible(cx);
        if visible {
            self.hide_pages = None;
            if std::mem::take(&mut self.pages_paused) {
                self.page_feeds(cx);
            }
        } else if self.live && self.hide_pages.is_none() && !self.pages_paused {
            let wait = cx.background_executor().timer(crate::conversation::HIDE_AFTER);
            self.hide_pages = Some(cx.spawn(async move |this, cx| {
                wait.await;
                this.update(cx, |this, cx| {
                    this.pages_paused = true;
                    this.page_feeds(cx);
                }).ok();
            }));
        }
        let visible = visible && !self.client.gate().is_held() && self.sidebar_available() && !self.holds_app_back(cx);
        // The panel can stay open in Sessions while Settings is in front. In
        // a narrow window the sheet covers the conversation and Activity, and in any where it fills it.
        let panel = visible && self.panel_shown();
        self.panel.update(cx, |view, cx| view.set_visible(panel, cx));
        let visible = visible && (!panel || self.layout.docks && !self.is_panel_filled());
        if let Some(view) = self.conversation() {
            let on = visible && self.area == Area::Sessions && self.sessions_page().is_none();
            view.update(cx, |view, cx| view.set_visible(on, cx));
        }
        if let Some(chat) = &self.bot_chat {
            let on = visible && self.bot_chat().is_some();
            chat.view.update(cx, |view, cx| view.set_visible(on, cx));
        }
        if self.content_visible != visible {
            self.content_visible = visible;
            self.show_composer_on_screen(cx);
            if let Some((_, card)) = &self.activity {
                card.update(cx, |card, cx| card.set_shown(visible, cx));
            }
        }
    }

    /// Simulate the visibility observer and elapsed hide delay in a stand-in window.
    #[cfg(feature = "stand-in")]
    pub fn cover_window(&mut self, covered: bool, cx: &mut Context<Self>) {
        self.window_visible = !covered;
        self.pages_paused = covered;
        self.page_feeds(cx);
    }

    /// A covered window need not draw another frame. The timer and the next
    /// visible frame use the same conditions as moving to a different area.
    pub(super) fn page_feeds(&mut self, cx: &mut Context<Self>) {
        let covered = self.pages_paused || self.holds_app_back(cx);
        let on = !covered && self.sidebar_available();
        let import = on && self.import_page_shown(cx).is_some() && !self.client.gate().is_held();
        if self.import_on_screen != import {
            self.import_on_screen = import;
            if let Some((page, ..)) = &self.bot_import {
                page.update(cx, |page, cx| {
                    if import {
                        page.shown(cx);
                    } else {
                        page.hidden();
                    }
                });
            }
        }
        let library = on && self.area == Area::Library && self.client.drawn_gate().has("library");
        self.library.update(cx, |view, cx| view.shown(library, cx));
        let insights = on && self.area == Area::Insights && self.client.drawn_gate().has("usage.insights");
        self.insights.update(cx, |view, cx| view.shown(insights, cx));
        self.marketplace.update(cx, |view, cx| view.set_covered(covered, cx));
        if let Some(settings) = self.area_view(Area::Settings).and_then(|view| view.read(cx).settings()).cloned() {
            settings.update(cx, |view, cx| view.set_covered(covered, cx));
        }
    }

    /// Marks the composer on screen now as the one shown: a bot's conversation's in Bots, the open
    /// conversation's or the landing view's in Sessions, none elsewhere.
    pub(super) fn show_composer_on_screen(&mut self, cx: &mut Context<Self>) {
        let shown = match self.area {
            Area::Bots => self.bot_chat().map(|(_, view)| view.read(cx).composer().clone()),
            Area::Sessions if self.sessions_page().is_some() => None,
            Area::Sessions => Some(self.conversation().map_or_else(|| self.landing.clone(), |view| view.read(cx).composer().clone())),
            _ => None,
        };
        self.show_composer(shown.as_ref(), cx);
    }

    /// Runs on in a conversation: a project's session or a chat of yours can go to another
    /// computer. (A bot's goes with its bot; what another session started goes with that one.)
    pub(super) fn goes(&self, session: &str) -> Option<crate::composer::Goes> {
        let facts = self.listing.facts(session)?;
        let own = facts.parent.is_none() && facts.side_of.is_none();
        (own && (facts.kind.is_project() || facts.kind.is_chat())).then(|| crate::composer::Goes {
            moves: self.moves.clone(),
            source: self.listing.computer_of(session).map(crate::moves::RemoteSource::session),
            project: facts.kind.is_project(),
        })
    }

    /// Keep the last few editors warm for Back. Sessions and Bots can both own
    /// a view, even when another area is in front. Recheck older sends as they finish.
    fn keep_recent_composers(&mut self, session: &str, cx: &App) {
        const RECENT: usize = 8;
        self.recent_composers.retain(|id| id != session);
        self.recent_composers.insert(0, session.to_owned());
        self.recent_composers.truncate(RECENT);
        let open = match &self.open {
            Open::Conversation { session, .. } => Some(session),
            _ => None,
        };
        self.composers.retain(|id, (editor, _)| {
            let keep = self.recent_composers.contains(id)
                || open == Some(id)
                || self.bot_chat.as_ref().is_some_and(|chat| chat.session == *id)
                || self.moved_chat.as_ref().is_some_and(|moved| moved.chat.session == *id)
                || !editor.read(cx).idle(cx);
            if !keep && let Some(answer) = editor.read(cx).dismissed_suggestion() {
                self.dismissed_suggestions.insert(id.clone(), answer.to_owned());
            }
            keep
        });
    }

    /// A session's composer reads its settings from the owner and sends through this box.
    pub(super) fn composer_on(&mut self, session: &str, client: BoxClient, computer: Option<String>, window: &mut Window, cx: &mut Context<Self>) -> Entity<Composer> {
        self.keep_recent_composers(session, cx);
        let named = self.computer_named(session, computer.as_deref(), cx);
        let delivery = kuvo_box::queue::DeliveryBox::new(self.client.clone(), computer.clone());
        // Its folder, where its project's own settings may add models to what's offered.
        let folder = self.listing.facts(session).map(|facts| facts.directory.clone());
        let (goes, runs_on, now) = (self.goes(session), self.runs_on.clone(), self.now());
        if let Some((composer, _)) = self.composers.get(session) {
            let composer = composer.clone();
            composer.update(cx, |composer, cx| {
                composer.set_session_client(client, delivery);
                composer.set_session_on(computer, named, cx);
                composer.set_goes(goes, cx);
                composer.set_runs_on(runs_on, now, cx);
                if self.live && !composer.set_folder(folder, cx) {
                    composer.read_models(cx);
                }
            });
            return composer;
        }
        let live = self.live;
        let composer = cx.new(|cx| Composer::in_folder(client, Target::Session { id: session.to_owned(), place: Where::Engine }, folder, live, cx));
        let subscription = cx.subscribe_in(&composer, window, |this, _, event: &ComposerEvent, window, cx| this.composer_event(event, window, cx));
        // Not on screen until its conversation opens.
        let asked = self.computer_asked();
        composer.update(cx, |composer, cx| {
            composer.restore_dismissal(self.dismissed_suggestions.remove(session));
            composer.set_delivery_box(delivery);
            composer.set_shown(false, cx);
            composer.set_computer(asked, cx);
            composer.set_session_on(computer, named, cx);
            composer.set_goes(goes, cx);
            composer.set_runs_on(runs_on, now, cx);
        });
        self.composers.insert(session.to_owned(), (composer.clone(), subscription));
        composer
    }

    /// A new chat, in no project (the + at Chats): the new session's page, set to start there.
    pub fn new_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.client.gate().is_held() {
            return;
        }
        self.landing_before = None;
        self.landing_place = Some(StartIn::Chat);
        self.landing_picked = true;
        self.new_session(None, window, cx);
    }

    /// The landing's place again as it was before something was begun there in no project
    /// (`draft_chat`), once that's sent or cleared.
    fn place_as_before(&mut self, cx: &App) {
        let landing = self.landing.read(cx);
        if !landing.field().read(cx).text().trim().is_empty() || !landing.attached().is_empty() {
            return;
        }
        let on = landing.runs_on().map(str::to_owned);
        let Some(before) = self.landing_before.take() else { return };
        (self.landing_place, self.landing_picked) = (before.place, before.picked);
        // (Another computer picked meanwhile: that project there, else that computer's own.)
        if before.on != on {
            self.landing_place = self.landing_place.take().and_then(|place| self.same_place_on(&place, on.as_deref()));
            self.landing_picked &= self.landing_place.is_some();
        }
    }

    /// The landing view, for a new conversation in `project` (or the one picked last). A project's
    /// sessions run on its computer: Runs on is set to it first (another computer's from its key in
    /// the lists), and where that computer can't be picked now, nothing opens.
    pub fn new_session(&mut self, project: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        if self.client.gate().is_held() {
            return;
        }
        if let Some(project) = &project {
            let computer = kuvo_box::sessions::project_elsewhere(project).map(|(on, _)| on.to_owned());
            self.landing.update(cx, |composer, cx| composer.pick_computer(computer.clone(), cx));
            if self.landing.read(cx).runs_on() != computer.as_deref() {
                return;
            }
        }
        self.switch_area(Area::Sessions, window, cx);
        self.session_menu.active_popover = None;
        self.session_menu.action_error = None;
        self.record(Nav::Landing, cx);
        if project.is_some() {
            self.landing_before = None;
        } else {
            self.place_as_before(cx);
        }
        if let Some(project) = project {
            self.landing_place = Some(StartIn::Project(project));
            self.landing_picked = true;
        } else if !self.landing_picked {
            // The newest project's of the computer it runs on, as it opens; it stays put while you write.
            let on = self.landing.read(cx).runs_on().map(str::to_owned);
            self.landing_place = Some(self.default_place_on(on.as_deref()));
        }
        let place = self.landing_place();
        self.landing.update(cx, |composer, cx| composer.set_start(place, cx));
        let landing = self.landing.clone();
        self.show_composer(Some(&landing), cx);
        // What's offered may have changed since it was last open (an account signed in elsewhere),
        // or (another project) a new one there starts on another: read again, once.
        // (And this computer's mode for a new one: the last picked, Full Access confirmed since.)
        landing.update(cx, |composer, cx| {
            composer.read_models(cx);
            if composer.reads() {
                composer.read_approval(cx);
            }
        });
        self.open = Open::Landing;
        self.place_panel(cx);
        window.focus(&self.landing.focus_handle(cx), cx);
        cx.notify();
    }

    /// `draft_session` in no project. One can still be picked for it, and new sessions after it
    /// start where they did (`landing_before`).
    pub fn draft_chat(&mut self, words: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.client.gate().is_held() {
            return;
        }
        self.draft_session(words, window, cx);
        let on = self.landing.read(cx).runs_on().map(str::to_owned);
        self.landing_before.get_or_insert(Before { place: self.landing_place.clone(), picked: self.landing_picked, on });
        self.pick_place(StartIn::Chat, cx);
    }

    /// A new session with `words` typed and the cursor after them, nothing sent. What was already
    /// written there stays, over them.
    pub fn draft_session(&mut self, words: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.new_session(None, window, cx);
        let field = self.landing.read(cx).field().clone();
        field.update(cx, |field, cx| {
            let had = field.text().trim_end().to_owned();
            let text = if had.is_empty() || had == words.trim_end() { words.to_owned() } else { format!("{had}\n\n{words}") };
            field.set_text(text, cx);
        });
    }

    /// A chat the box began, with `words` typed and the cursor after them. Nothing is sent.
    pub fn open_begun(&mut self, session: &str, title: Option<String>, words: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.started.insert(session.to_owned(), None);
        if let Some(title) = title {
            self.begun.insert(session.to_owned(), title);
        }
        let composer = self.composer_on(session, self.client.clone(), None, window, cx);
        let field = composer.read(cx).field().clone();
        // (Begun before and not sent: what's typed there stays.)
        if field.read(cx).text().trim().is_empty() {
            field.update(cx, |field, cx| field.set_text(words.to_owned(), cx));
        }
        self.open_session_now(session, window, cx);
    }

    /// Marks `shown` as the composer on screen, and every other as not.
    pub(super) fn show_composer(&mut self, shown: Option<&Entity<Composer>>, cx: &mut Context<Self>) {
        let open = shown.and_then(|composer| match composer.read(cx).target() {
            Target::Session { id, .. } => Some(kuvo_box::moves::Target::new(kuvo_box::moves::Kind::Chat, id.clone())),
            _ => None,
        });
        self.moves.update(cx, |moves, cx| moves.set_open(open, cx));
        let all: Vec<Entity<Composer>> = self.composers.values().map(|(composer, _)| composer.clone()).chain([self.landing.clone()]).collect();
        for composer in all {
            let on = self.content_visible && shown == Some(&composer);
            // A retained page owns its grace period, including the suggestion
            // and project subscriptions. Removed pages release them immediately.
            let retained = self.conversation().into_iter().chain(self.bot_chat.as_ref().map(|chat| &chat.view))
                .any(|view| view.read(cx).composer() == &composer);
            if on || !retained || (self.content_visible && shown.is_some()) {
                composer.update(cx, |composer, cx| composer.set_shown(on, cx));
            }
        }
    }

    /// Where a new conversation starts before one's picked: the newest project's, else a chat.
    fn default_place(&self) -> StartIn {
        match self.listing.start_project() {
            Some(Some(project)) => StartIn::Project(project.to_owned()),
            Some(None) => StartIn::Chat,
            None if self.listing.is_read() => self.listing.sidebar().projects.first().map_or(StartIn::Chat, |group| StartIn::Project(group.directory.clone())),
            None => StartIn::Chat,
        }
    }

    /// Where a new one starts on a computer (none: this one) before one's picked: its newest
    /// project as the lists have it, else a chat.
    pub(super) fn default_place_on(&self, computer: Option<&str>) -> StartIn {
        let Some(computer) = computer else { return self.default_place() };
        self.landing_projects(Some(computer)).into_iter().next().map_or(StartIn::Chat, |(directory, _)| StartIn::Project(directory))
    }

    /// Where a new one set to start at `place` starts once `computer` (none: this one) is picked in
    /// Runs on, where it can carry over: the same project where it's that computer's, else that
    /// computer's project of the same name; a chat picked stays a chat. Never a folder of another
    /// computer than the one it runs on.
    fn same_place_on(&self, place: &StartIn, computer: Option<&str>) -> Option<StartIn> {
        match place {
            StartIn::Project(directory) => {
                // (By its key, not by what's listed: one just made isn't in the lists yet.)
                if kuvo_box::sessions::project_elsewhere(directory).map(|(on, _)| on) == computer {
                    return Some(place.clone());
                }
                let projects = self.landing_projects(computer);
                let name = self.project_name(directory);
                projects.into_iter().find(|(_, other)| *other == name).map(|(key, _)| StartIn::Project(key))
            }
            // (One put there as it starts, back on the computer it's on: its own folder there.)
            StartIn::Placed(placed) => (computer.is_none() && self.here_key() == Some(placed.from.as_str())).then(|| StartIn::Project(placed.source.clone())),
            StartIn::Chat => self.landing_picked.then_some(StartIn::Chat),
            StartIn::Side(_) => None,
        }
    }

    /// This computer's key, as Runs on says it.
    pub(super) fn here_key(&self) -> Option<&str> {
        self.runs_on.iter().find(|row| row.here).map(|row| row.computer.id.as_str())
    }

    /// Every project a new one can start in, by computer: this one's first, then the others' in Runs
    /// on's order. One that isn't answering keeps its projects, saying why none can be picked; one
    /// with none isn't there.
    pub fn start_groups(&self, cx: &App) -> Vec<StartGroup> {
        let landing = self.landing.read(cx);
        let mut by_computer: HashMap<Option<String>, Vec<StartProject>> = HashMap::new();
        for group in self.listing.sidebar().projects.iter().cloned() {
            let computer = kuvo_box::sessions::project_elsewhere(&group.directory).map(|(on, _)| on.to_owned());
            if computer.is_some() != group.elsewhere {
                continue;
            }
            by_computer.entry(computer).or_default().push(StartProject { key: group.directory, name: group.name, folder: None });
        }
        for projects in by_computer.values_mut() {
            tell_apart(projects);
        }
        let mut groups = vec![StartGroup {
            computer: None,
            name: landing.runs_on_name(None),
            away: None,
            reading: !self.listing.is_read(),
            projects: by_computer.remove(&None).unwrap_or_default(),
        }];
        groups.extend(self.runs_on.iter().filter(|row| !row.here).map(|row| {
            let key = row.computer.id.clone();
            let away = row.away.then(|| match row.last_seen {
                _ if row.updating => "updating".to_owned(),
                Some(seen) => format!("offline · seen {}", crate::time::relative(seen, self.now(), crate::time::Direction::Past).short),
                None => "offline".to_owned(),
            });
            StartGroup {
                name: landing.runs_on_name(Some(&key)),
                away,
                reading: self.listing.pending_computers().iter().any(|pending| pending.id == key),
                projects: by_computer.remove(&Some(key.clone())).unwrap_or_default(),
                computer: Some(key),
            }
        }));
        groups.retain(|group| group.reading || !group.projects.is_empty());
        groups
    }

    /// The project a new one starts in, by its key in the lists: one put on another computer as it
    /// starts, where it is now.
    pub fn start_project(&self) -> Option<String> {
        match self.landing_place() {
            StartIn::Project(key) => Some(key),
            StartIn::Placed(placed) if self.here_key().is_none_or(|here| here == placed.from) => Some(placed.source),
            StartIn::Placed(placed) => Some(format!("{}:{}", placed.from, placed.source)),
            StartIn::Chat | StartIn::Side(_) => None,
        }
    }

    /// Starts a new one in `project` (its key in the lists), on that project's computer: Runs on
    /// goes there with it. Whether it could: not while that computer isn't answering.
    pub fn pick_project(&mut self, project: &str, cx: &mut Context<Self>) -> bool {
        // (Where it starts already, also put on another computer as it starts: it stays so, and as
        // your pick from here on.)
        if self.start_project().as_deref() == Some(project) && self.landing_place.is_some() {
            self.landing_picked = true;
            return true;
        }
        let computer = kuvo_box::sessions::project_elsewhere(project).map(|(on, _)| on.to_owned());
        let place = StartIn::Project(project.to_owned());
        if self.landing.read(cx).runs_on() == computer.as_deref() {
            self.pick_place(place, cx);
            return true;
        }
        self.landing.update(cx, |composer, cx| composer.pick_computer(computer.clone(), cx));
        if self.landing.read(cx).runs_on() != computer.as_deref() {
            return false;
        }
        // (What the change of computer brings, `ComposerEvent::RunsOn`, keeps it and reads what it
        // offers there.)
        self.landing_place = Some(place);
        self.landing_picked = true;
        cx.notify();
        true
    }

    /// The name of where a new one starts, as the landing's project chip says it.
    pub fn place_name(&self, place: &StartIn) -> String {
        match place {
            StartIn::Project(directory) => self.project_name(directory),
            StartIn::Placed(placed) => self
                .startable
                .iter()
                .flat_map(|(_, rows)| rows)
                .find(|row| matches!(&row.start, kuvo_box::project_place::Start::Placed(listed) if listed == placed))
                .map_or_else(|| self.project_name(&placed.source), |row| row.name.clone()),
            StartIn::Chat | StartIn::Side(_) => "No project".to_owned(),
        }
    }

    /// Reads what a new one can start in on `computer` (none: this one, whose lists say it).
    fn read_startable(&mut self, computer: Option<String>, cx: &mut Context<Self>) {
        self.startable = None;
        self.startable_read = None;
        let Some(computer) = computer else { return };
        let client = self.client.clone();
        if !self.live {
            let read = client.startable(&computer).ok().flatten();
            return self.take_startable(computer, read, cx);
        }
        let task = cx.background_executor().spawn({
            let computer = computer.clone();
            async move { client.startable(&computer).ok().flatten() }
        });
        self.startable_read = Some(cx.spawn(async move |this, cx| {
            let read = task.await;
            this.update(cx, |this, cx| this.take_startable(computer, read, cx)).ok();
        }));
    }

    /// What a new one can start in on `computer`, as read: the project set before it was picked,
    /// which it has none of, put there as it starts where it can be (and nothing else picked since).
    fn take_startable(&mut self, computer: String, read: Option<Vec<Startable>>, cx: &mut Context<Self>) {
        self.startable_read = None;
        if self.landing.read(cx).runs_on() != Some(computer.as_str()) {
            return;
        }
        let carry = self.carry.take().filter(|_| !self.landing_picked);
        let place = carry.and_then(|(source, picked)| {
            read.iter().flatten().find(|row| matches!(&row.start, kuvo_box::project_place::Start::Placed(placed) if placed.source == source)).map(|row| (row.start_in(&computer), picked))
        });
        let answered = read.is_some();
        self.startable = read.map(|rows| (computer, rows));
        // (Its box answers once the computer does, one asleep on standby woken for it: what it
        // offers, not read while it slept, is read now rather than at the next try.)
        if answered && place.is_none() {
            self.landing.update(cx, |composer, cx| {
                if composer.models_unsaid() {
                    if composer.reads() {
                        composer.read_models(cx);
                    } else {
                        #[cfg(feature = "stand-in")]
                        composer.read_at_once(cx);
                    }
                }
            });
        }
        if let Some((place, picked)) = place {
            self.landing_place = Some(place.clone());
            self.landing_picked = picked;
            self.place_panel(cx);
            self.landing.update(cx, |composer, cx| {
                composer.set_start(place, cx);
                if composer.reads() {
                    composer.read_models(cx);
                } else {
                    #[cfg(feature = "stand-in")]
                    composer.read_at_once(cx);
                }
            });
        }
        cx.notify();
    }

    /// The projects a new one can start in on a computer (none: this one), newest first, by
    /// their key in the lists and name.
    pub fn landing_projects(&self, computer: Option<&str>) -> Vec<(String, String)> {
        self.listing
            .sidebar()
            .projects
            .iter()
            .filter(|group| match (computer, kuvo_box::sessions::project_elsewhere(&group.directory)) {
                (None, None) => !group.elsewhere,
                (Some(computer), Some((on, _))) => group.elsewhere && on == computer,
                _ => false,
            })
            .map(|group| (group.directory.clone(), group.name.clone()))
            .collect()
    }

    /// Runs on, as the nearest box says it: the landing composer and New Bot offer it.
    pub(super) fn take_runs_on(&mut self, rows: Vec<kuvo_box::models::RunsOnComputer>, cx: &mut Context<Self>) {
        self.runs_on = rows.clone();
        let now = self.now();
        for composer in self.composers.values().map(|(composer, _)| composer.clone()).chain([self.landing.clone()]).collect::<Vec<_>>() {
            composer.update(cx, |composer, cx| composer.set_runs_on(rows.clone(), now, cx));
        }
        if let Some(view) = self.area_view(Area::Bots).cloned() {
            view.update(cx, |view, cx| view.set_runs_on(rows, now, cx));
        }
        cx.notify();
    }

    /// Runs on, as the nearest box last said it.
    pub fn runs_on(&self) -> &[kuvo_box::models::RunsOnComputer] {
        &self.runs_on
    }

    pub fn landing_place(&self) -> StartIn {
        self.landing_place.clone().unwrap_or_else(|| self.default_place())
    }

    pub fn pick_place(&mut self, place: StartIn, cx: &mut Context<Self>) {
        self.landing_place = Some(place.clone());
        self.landing_picked = true;
        self.place_panel(cx);
        self.landing.update(cx, |composer, cx| {
            composer.set_start(place, cx);
            composer.read_models(cx);
        });
        cx.notify();
    }

    /// A project's name, as the lists name it.
    pub fn project_name(&self, directory: &str) -> String {
        project_name(directory, self.listing.projects())
    }

    pub(super) fn composer_event(&mut self, event: &ComposerEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            ComposerEvent::Started(start) => {
                let (session, project, computer) = (&start.session, &start.project, &start.computer);
                self.started.insert(session.clone(), project.clone());
                if let Some(computer) = computer {
                    self.started_on.insert(session.clone(), computer.clone());
                }
                let client = self.client_for(session).unwrap_or_else(|| self.client.clone());
                let composer = self.composer_on(session, client, computer.clone(), window, cx);
                composer.update(cx, |composer, cx| composer.queue_started(start, cx));
                // Opened, unless you've gone to another conversation meanwhile, or started
                // writing the next one.
                let writing_next = !self.landing.read(cx).field().read(cx).text().trim().is_empty() || !self.landing.read(cx).attached().is_empty();
                if self.is_landing() && !writing_next {
                    self.open_session(session, window, cx);
                } else if self.opened() != Some(session.as_str())
                    && (composer.read(cx).field().read(cx).error().is_some()
                        || !composer.read(cx).field().read(cx).text().is_empty()
                        || !composer.read(cx).attached().is_empty())
                {
                    // You're elsewhere: what didn't go waits there, marked in the sidebar.
                    self.unsent.insert(session.clone());
                }
            }
            // Another computer picked in Runs on: a new one starts in that computer's own project
            // of the one set (the same one, from a project's +, or the one of the same name), else
            // where its lists say (its newest project, else a chat), with what it offers read there.
            // One of this computer's projects that computer has none of is put there as it starts,
            // once its list says it can be.
            ComposerEvent::RunsOn(computer) => {
                let was = self.landing_place();
                self.carry = None;
                let place = match self.same_place_on(&was, computer.as_deref()) {
                    Some(place) => place,
                    None => {
                        let picked = std::mem::replace(&mut self.landing_picked, false);
                        self.carry = match was {
                            StartIn::Project(directory) if computer.is_some() && kuvo_box::sessions::project_elsewhere(&directory).is_none() => Some((directory, picked)),
                            StartIn::Placed(placed) if computer.is_some() => Some((placed.source, picked)),
                            _ => None,
                        };
                        self.default_place_on(computer.as_deref())
                    }
                };
                self.landing_place = Some(place.clone());
                self.place_panel(cx);
                self.landing.update(cx, |composer, cx| {
                    composer.set_start(place, cx);
                    if composer.reads() {
                        composer.read_models(cx);
                        composer.read_approval(cx);
                    } else {
                        // (Tests and shots: read at once, as the app's reads would hand it.)
                        #[cfg(feature = "stand-in")]
                        composer.read_at_once(cx);
                    }
                });
                self.read_startable(computer.clone(), cx);
                cx.notify();
            }
            // Its model's Sign In (or Install, Add Key): your accounts, on every computer.
            ComposerEvent::Accounts(at) => self.show_accounts(at.as_ref(), window, cx),
            ComposerEvent::Plans(asked) => self.open_plans_on(asked, cx),
            // (A group chat's composer is its chat's; what's on its way, its conversation's.)
            // (Written on: that it arrived has been read.)
            ComposerEvent::Submitted => {
                if let Some(session) = self.opened().map(str::to_owned) {
                    let target = kuvo_box::moves::Target::new(kuvo_box::moves::Kind::Chat, session);
                    self.moves.update(cx, |moves, cx| moves.read_arrival(&target, cx));
                }
            }
            ComposerEvent::StopRequested | ComposerEvent::Resume | ComposerEvent::Outgoing => {}
        }
    }

}

/// Projects of one computer with the same name each say the end of their folder's path, as much of
/// it as tells them apart ("work/website", "old/website").
fn tell_apart(projects: &mut [StartProject]) {
    let mut named: HashMap<String, Vec<usize>> = HashMap::new();
    for (at, project) in projects.iter().enumerate() {
        named.entry(project.name.clone()).or_default().push(at);
    }
    for same in named.into_values().filter(|same| same.len() > 1) {
        let paths: Vec<Vec<String>> = same
            .iter()
            .map(|at| {
                let key = &projects[*at].key;
                let folder = kuvo_box::sessions::project_elsewhere(key).map_or(key.as_str(), |(_, folder)| folder);
                folder.split(['/', '\\']).filter(|part| !part.is_empty()).map(str::to_owned).collect()
            })
            .collect();
        let end = |path: &[String], parts: usize| path[path.len().saturating_sub(parts)..].join("/");
        let longest = paths.iter().map(Vec::len).max().unwrap_or(1);
        let parts = (1..=longest).find(|parts| paths.iter().map(|path| end(path, *parts)).collect::<std::collections::HashSet<_>>().len() == paths.len()).unwrap_or(longest);
        for (at, path) in same.into_iter().zip(&paths) {
            projects[at].folder = Some(end(path, parts));
        }
    }
}
