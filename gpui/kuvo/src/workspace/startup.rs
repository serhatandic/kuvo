//! Reading the box and the session lists as they come, and whether the app's first minutes were had.

use super::*;

impl Workspace {
    /// The session list, read once (shots and tests, against a stand-in).
    #[cfg(feature = "stand-in")]
    pub(super) fn read_list_at_once(&self) -> ListUpdate {
        let line = if self.client.advertises(kuvo_box::sessions::MERGED_SESSIONS) {
            self.client.merged_sessions_at_once()
        } else {
            self.client.session_list(None)
        };
        match line {
            Ok(line) => {
                let mut listing = Listing::new();
                listing.take(line);
                ListUpdate::Listing(listing)
            }
            Err(kuvo_box::Error::NeedsUpdating { missing }) => ListUpdate::Held { missing },
            Err(error) => ListUpdate::Failed(error),
        }
    }

    /// Reads the box at once, on this thread, as the follows would hand it: what it is, its lists,
    /// and the landing composer's chips (shots and tests, against a stand-in).
    #[cfg(feature = "stand-in")]
    pub fn read_at_once(&mut self, cx: &mut Context<Self>) {
        self.read_but_bots_at_once(cx);
        // (The column lists the bots whichever place is open.)
        if !matches!(self.client.gate(), kuvo_box::Gate::Held { .. }) {
            self.read_bots_at_once(cx);
        }
    }

    /// The same, with the bots still to come.
    #[cfg(feature = "stand-in")]
    pub fn read_but_bots_at_once(&mut self, cx: &mut Context<Self>) {
        let info = self.client.connect();
        self.connected(info, cx);
        // (As the follow does: a box that says it's held shows its update, not its sessions.)
        let update = match self.client.gate() {
            kuvo_box::Gate::Held { missing } => ListUpdate::Held { missing },
            _ => self.read_list_at_once(),
        };
        self.take_list(update, cx);
        self.landing.update(cx, |composer, cx| composer.read_at_once(cx));
        #[cfg(feature = "stand-in")]
        {
            let rows = self.client.runs_on_at_once().map(|said| said.computers).unwrap_or_default();
            self.take_runs_on(rows, cx);
        }
        self.rings.update(cx, |rings, cx| rings.read_at_once(cx));
        self.read_computers(cx);
        if self.opening.is_none() {
            self.welcome = Welcome::Unknown;
            self.ask_welcomed(cx);
        }
        self.ask_help(cx);
    }

    /// Opens `session` and reads it at once, on this thread (shots and tests, against a stand-in).
    #[cfg(feature = "stand-in")]
    pub fn open_read_at_once(&mut self, session: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.open_session(session, window, cx);
        if self.bot_chat().is_some() {
            // (A bot's: Bots read it at once as it opened.)
            return;
        }
        if let Some(view) = self.conversation().cloned() {
            self.read_conversation_at_once(&view, session, cx);
        }
    }

    /// Reads the bots at once, as their follow hands them over whichever area is open (shots and
    /// tests, against a stand-in).
    #[cfg(feature = "stand-in")]
    pub fn read_bots_at_once(&mut self, cx: &mut Context<Self>) {
        if let Some(bots) = self.area_view(Area::Bots).cloned() {
            bots.update(cx, |bots, cx| bots.read_list(cx));
        }
    }

    /// Reads the conversation open again at once, into the same view (shots: one that's changed).
    #[cfg(feature = "stand-in")]
    pub fn read_open_at_once(&mut self, session: &str, cx: &mut Context<Self>) {
        if let Some(view) = self.conversation().cloned().or_else(|| self.bot_chat().map(|(_, view)| view.clone())) {
            self.read_conversation_at_once(&view, session, cx);
        }
    }

    /// Reads `session` into `view` at once, on this thread, as its follows would hand it.
    #[cfg(feature = "stand-in")]
    pub(super) fn read_conversation_at_once(&self, view: &Entity<ConversationView>, session: &str, cx: &mut Context<Self>) {
        // (Its own computer's box: another computer's conversation is read there.)
        let client = view.read(cx).client().clone();
        {
            // (Through this computer's box, as its follow reads it: another computer's last copy
            // while that computer's away.)
            let nearest = view.read(cx).nearest().clone();
            let update = match crate::conversation::read_now(&nearest, session) {
                Ok(conversation) => kuvo_box::ConversationUpdate::Conversation(conversation),
                Err(kuvo_box::Error::Refused(refusal)) if refusal.status == 404 => kuvo_box::ConversationUpdate::Gone(refusal),
                Err(error) => kuvo_box::ConversationUpdate::Failed(error),
            };
            let asks = client.asks(session).unwrap_or_default();
            let queue = view.read(cx).composer().read(cx).delivery_box().queue(session).unwrap_or_default();
            view.update(cx, |view, cx| {
                view.take(update, cx);
                view.take_asks(asks, cx);
                view.take_queue(queue, cx);
                view.composer().clone().update(cx, |composer, cx| composer.read_at_once(cx));
                view.bars().clone().update(cx, |bars, cx| bars.read_at_once(cx));
            });
        }
    }

    /// What `kuvo/info` said, or why it couldn't be read.
    pub fn connected(&mut self, result: kuvo_box::Result<BoxInfo>, cx: &mut Context<Self>) {
        self.update_reads.forget_requests();
        let was_held = matches!(self.box_state, BoxState::Held);
        self.gate_seen = self.client.gate();
        match result {
            Ok(info) => {
                self.info = Some(info);
                self.box_state = if self.client.gate().is_held() { BoxState::Held } else { BoxState::Connected };
                let name = self.box_name();
                let asked = self.computer_asked();
                for composer in self.composers.values().map(|(composer, _)| composer.clone()).chain([self.landing.clone()]).collect::<Vec<_>>() {
                    composer.update(cx, |composer, cx| composer.set_computer(asked.clone(), cx));
                }
                self.name_computers_again(cx);
                self.permissions.update(cx, |permissions, cx| permissions.read(cx));
                // Keep the frequently opened Insights page ready before the user visits it.
                self.insights.update(cx, |view, cx| view.read_again(cx));
                // The setup's account, where the box holds it: the sidebar's offer says its price.
                self.account.update(cx, |account, cx| account.refresh(cx));
                let kind = self.info.as_ref().map(|info| info.kind.clone()).unwrap_or_default();
                for (_, view) in self.areas.clone() {
                    view.update(cx, |view, cx| {
                        view.set_this_box(name.clone(), &kind, cx);
                    });
                }
                if was_held {
                    self.read_once_usable(cx);
                }
                // Reached (perhaps updated since): what it says of its accounts is asked again, and
                // of your computers where they aren't followed.
                if self.live {
                    self.rings.update(cx, |rings, cx| rings.read_again(cx));
                    if self._computers_follow.is_none() {
                        self.read_computers(cx);
                    }
                }
            }
            Err(kuvo_box::Error::NeedsUpdating { .. }) => self.box_state = BoxState::Held,
            Err(error) => {
                self.box_state = BoxState::Unreachable(error.to_string());
                // A connection probe can fail after the open area last answered. Ask
                // that area again so it can distinguish a dropped box from a failed probe.
                match self.area {
                    Area::Bots | Area::Queue => {
                        if let Some(view) = self.area_view(self.area).cloned() {
                            view.update(cx, |view, cx| view.read_list(cx));
                        }
                    }
                    Area::Insights => self.insights.update(cx, |view, cx| view.read_again(cx)),
                    Area::Library => self.library.update(cx, |view, cx| view.read_again(cx)),
                    Area::Marketplace => self.marketplace.update(cx, |view, cx| view.read_again(cx)),
                    _ => {}
                }
            }
        }
        self.box_changed(cx);
        cx.notify();
    }

    /// A computer that was held can be used: what's on screen is read, the bots in the column with it.
    fn read_once_usable(&mut self, cx: &mut Context<Self>) {
        if self.client.gate().is_held() {
            return;
        }
        for area in [Some(Area::Bots), Some(self.area).filter(|area| *area != Area::Bots)].into_iter().flatten() {
            if let Some(view) = self.area_view(area).cloned() {
                view.update(cx, |view, cx| view.shown(cx));
            }
        }
    }

    // MARK: Whether the first minutes were had

    /// How the box stands changed: the opening is told, and a box just reached is asked whether
    /// it's been had, where that isn't known yet.
    fn box_changed(&mut self, cx: &mut Context<Self>) {
        if self.box_state == BoxState::Held {
            self.opening_is_held(cx);
        }
        self.tell_opening(cx);
        if self.box_state == BoxState::Connected {
            self.ask_welcomed(cx);
            self.ask_help(cx);
        } else {
            self.help_left();
        }
    }

    /// As the app's window starts: the box not reached yet, and not asked whether the first minutes
    /// were had (tests, which otherwise start on a box that says so).
    #[cfg(feature = "stand-in")]
    pub fn await_box(&mut self, cx: &mut Context<Self>) {
        self.welcome = Welcome::Unknown;
        self.welcome_answered = false;
        self.welcome_why = None;
        self.box_state = BoxState::Connecting;
        cx.notify();
    }

    /// Whether the window still waits to hear if the first minutes were had: the box hasn't answered
    /// that yet, and they aren't over it already. One held for its update can't say: the window shows
    /// that instead.
    pub fn awaits_box(&self) -> bool {
        self.opening.is_none() && !self.welcome_answered && matches!(self.welcome, Welcome::Unknown | Welcome::Asking) && self.box_state != BoxState::Held
    }

    /// Asks the initial box for migration from older desktop releases, once.
    // COMPAT(2027-03-11): the user's betas from before the device's welcomed flag: asked once so an
    // update from one doesn't welcome them again. Goes once none is updated from.
    fn ask_welcomed(&mut self, cx: &mut Context<Self>) {
        if self.onboarding_suppressed || crate::yours::now(cx).welcomed {
            self.welcome = Welcome::Known;
            self.welcome_answered = true;
            return;
        }
        if !matches!(self.welcome, Welcome::Unknown) {
            return;
        }
        let client = self.client.clone();
        if !self.live {
            let said = client.welcomed();
            self.take_welcomed(said, cx);
            return;
        }
        self.welcome = Welcome::Asking;
        self.tasks.push(cx.spawn(async move |this, cx| {
            let said = cx.background_executor().spawn(async move { client.welcomed() }).await;
            this.update(cx, |this, cx| this.take_welcomed(said, cx)).ok();
        }));
    }

    /// What the box said: not had yet, they're over the window from here on (unless whoever opened it
    /// had them there before). A box that couldn't say (held for its update, or not answering) is asked
    /// again once it's reached; until then the window is as it would be, saying how the box stands.
    fn take_welcomed(&mut self, said: kuvo_box::Result<bool>, cx: &mut Context<Self>) {
        if self.onboarding_suppressed || crate::yours::now(cx).welcomed {
            self.welcome = Welcome::Known;
            self.welcome_answered = true;
            cx.notify();
            return;
        }
        // Only its word counts as an answer: a box that couldn't say (not answering just now, or
        // held for its update, which never got the question) is asked again, the window still
        // waiting, saying why, rather than showing the app its first minutes would then cover.
        self.welcome_answered |= said.is_ok();
        self.welcome_why = match &said {
            Err(kuvo_box::Error::NeedsUpdating { .. }) | Ok(_) => None,
            Err(error) => Some(kuvo_box::accounts::said(error)),
        };
        if self.live && self.welcome_why.is_some() {
            self.tasks.push(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(WELCOME_AGAIN).await;
                this.update(cx, |this, cx| this.ask_welcomed(cx)).ok();
            }));
        }
        match said {
            Ok(false) => {
                self.welcome = Welcome::Known;
                if self.opening.is_none() {
                    let (live, at) = (self.live, crate::yours::now(cx).first_minutes.unwrap_or(crate::yours::FirstMinutes::Hello));
                    let view = cx.new(|cx| crate::opening::Opening::left_at(at, live, cx));
                    self.take_opening(view, cx);
                }
            }
            Ok(true) => {
                self.welcome = Welcome::Known;
                // (Kept on this device as whoever's there goes on to the app.)
                match self.opening().cloned() {
                    Some(opening) => opening.update(cx, |opening, cx| opening.they_know_app(cx)),
                    None => crate::yours::change(crate::yours::Change::Welcomed, cx),
                }
            }
            Err(_) => self.welcome = Welcome::Unknown,
        }
        cx.notify();
    }

    /// What the box's session lists say, shown.
    pub fn take_list(&mut self, update: ListUpdate, cx: &mut Context<Self>) {
        if !matches!((&self.lists, &update), (Lists::Ready, ListUpdate::Listing(_))) {
            self.update_reads.forget_requests();
        }
        match update {
            ListUpdate::Listing(listing) => {
                // (The box updated meanwhile, its server new: what it is now, read again.)
                // (Not before the first read is back: that one's still on its way.)
                if self.gate_seen != kuvo_box::gate::Gate::Unknown && self.client.gate() != self.gate_seen && self.client.gate() != kuvo_box::gate::Gate::Unknown {
                    self.read_info_again(cx);
                }
                let was_held = matches!(self.box_state, BoxState::Held);
                let previous_listing = std::mem::replace(&mut self.listing, listing);
                self.lists = Lists::Ready;
                self.prune_project_folds(cx);
                // A list "Show more" opened, read again as far as it was as its project (or Chats)
                // changes (its order, a session come or gone); gone with its project.
                let changed: Vec<String> = self
                    .pages
                    .keys()
                    .filter(|key| match key.as_str() {
                        crate::sidebar::CHATS => previous_listing.chats() != self.listing.chats(),
                        // (What bots started, while it's the page open: opened again, it's read again.)
                        key if by_bots_of(key).is_some() => {
                            self.sessions_page().is_some_and(|page| matches!(page, SessionsPage::BotsOf(of) if by_bots_of(key) == Some(of)))
                                && {
                                    let of = by_bots_of(key).filter(|of| *of != crate::sidebar::CHATS);
                                    previous_listing.by_bots(of) != self.listing.by_bots(of)
                                }
                        }
                        project => previous_listing.projects().get(project) != self.listing.projects().get(project),
                    })
                    .cloned()
                    .collect();
                for project in changed {
                    let of = by_bots_of(&project).unwrap_or(&project);
                    let listed = if of == crate::sidebar::CHATS { self.listing.chats().is_some() } else { self.listing.projects().contains_key(of) };
                    if listed {
                        self.read_page(&project, cx);
                    } else {
                        self.pages.remove(&project);
                    }
                }
                if matches!(self.box_state, BoxState::Connecting | BoxState::Unreachable(_) | BoxState::Held) {
                    self.box_state = BoxState::Connected;
                }
                if was_held {
                    self.read_once_usable(cx);
                }
                // Where a new one starts: set once, as the list is first read.
                if self.landing_place.is_none() {
                    let on = self.landing.read(cx).runs_on().map(str::to_owned);
                    let place = self.default_place_on(on.as_deref());
                    self.landing_place = Some(place.clone());
                    self.landing.update(cx, |composer, cx| composer.set_start(place, cx));
                }
                self.show_refuses(cx);
                // (A session Chief started for one of the first jobs says how that stands.)
                if self.first_jobs().is_some() {
                    self.follow_first_jobs(cx);
                }
                // The conversation open is a bot's, as the list says now (it may not have known it
                // as the conversation opened): its sessions' bar follows the bot's work.
                if let Open::Conversation { view, session } = &self.open {
                    let bot = self.listing.facts(session).filter(|facts| facts.kind.0 == "bot").and_then(|facts| facts.bot.clone());
                    if bot.is_some() {
                        view.read(cx).bars().clone().update(cx, |bars, cx| bars.set_bot(bot, cx));
                    }
                }
                // The open one came back from the archive (written in, or taken back): the column shows it.
                if let Some(session) = self.opened().map(str::to_owned)
                    && previous_listing.facts(&session).is_some_and(|facts| facts.is_archived())
                    && self.listing.facts(&session).is_some_and(|facts| !facts.is_archived())
                {
                    self.reveal(&session, cx);
                }
                // Sessions started here are in the list now: what their box said of them goes.
                let listing = &self.listing;
                self.started.retain(|session, _| listing.facts(session).is_none());
                self.begun.retain(|session, _| listing.facts(session).is_none());
                // A composer opened before the list knew its conversation's folder (or since it
                // moved): what's offered is read there now.
                let moved: Vec<_> = self
                    .composers
                    .iter()
                    .filter_map(|(session, (composer, _))| {
                        let folder = self.listing.facts(session)?.directory.clone();
                        (composer.read(cx).folder() != Some(folder.as_str())).then(|| (composer.clone(), folder))
                    })
                    .collect();
                for (composer, folder) in moved {
                    composer.update(cx, |composer, cx| composer.set_folder(Some(folder), cx));
                }
                // (And where each can go from the computer it's on now.)
                for (session, composer) in self.composers.iter().map(|(session, (composer, _))| (session.clone(), composer.clone())).collect::<Vec<_>>() {
                    let goes = self.goes(&session);
                    composer.update(cx, |composer, cx| composer.set_goes(goes, cx));
                }
                // The panel's folder, as the list says it now (a session opened before the list had
                // it, a worktree's folder said later).
                self.place_panel(cx);
                // What waits on you may have changed with it: asked again where it isn't followed.
                if self._waiting_follow.is_none() {
                    self.read_waiting(cx);
                }
                // The conversation open last time, opened again now the list says whether it's
                // there (in the window, once this is done).
                if self.restoring.session.is_some() {
                    let (this, handle) = (cx.entity().downgrade(), self.window_handle);
                    App::defer(cx, move |cx| {
                        handle.update(cx, |_, window, cx| this.update(cx, |this, cx| this.restore_session(window, cx))).ok();
                    });
                }
                // (The open session is on another computer now: read from there, once this is done.)
                if self.opened().is_some_and(|open| previous_listing.computer_of(open).map(|on| &on.id) != self.listing.computer_of(open).map(|on| &on.id)) {
                    let (this, handle) = (cx.entity().downgrade(), self.window_handle);
                    App::defer(cx, move |cx| {
                        handle.update(cx, |_, window, cx| this.update(cx, |this, cx| this.follow_moved_session(window, cx))).ok();
                    });
                }
                self.session_menu.mark_changed_actions(&previous_listing, &self.listing);
                self.prune_session_popover(cx);
                self.refresh_active_row_actions(cx);
                self.tell_read(cx);
            }
            ListUpdate::Waiting(why) => {
                // (Its engine isn't answering yet: Sessions' own view meanwhile, not nothing.)
                self.restoring.session = None;
                self.lists = Lists::Waiting(why);
            }
            ListUpdate::Held { .. } => {
                // (Held for its update: the held view, not last time's conversation.)
                self.restoring.session = None;
                self.lists = Lists::Held;
                self.box_state = BoxState::Held;
                self.session_menu.clear_actions();
                self.session_menu.active_popover = None;
            }
            ListUpdate::Failed(error) => {
                // Not reached: the list it would have been in, quietly.
                self.restoring.session = None;
                self.lists = Lists::Failed(error.to_string());
            }
        }
        self.box_changed(cx);
        cx.notify();
    }
}
