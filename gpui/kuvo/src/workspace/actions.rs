//! Session rows, their menus and actions, moving, projects and shortcuts.

use super::*;

impl Workspace {
    /// Whether `session` is marked archived in the box's list.
    pub fn session_is_archived(&self, session: &str) -> bool {
        self.listing.facts(session).is_some_and(Facts::is_archived)
    }

    /// Whether the currently open session is archived.
    pub fn opened_is_archived(&self) -> bool {
        self.opened().is_some_and(|session| self.session_is_archived(session))
    }

    pub fn session_menu(&self) -> &SessionMenu {
        &self.session_menu
    }

    pub fn session_menu_mut(&mut self) -> &mut SessionMenu {
        &mut self.session_menu
    }

    pub fn card(&self) -> &crate::session_card::Card {
        &self.card
    }

    pub fn card_mut(&mut self) -> &mut crate::session_card::Card {
        &mut self.card
    }

    pub fn set_hovered_row(&mut self, key: Option<String>, cx: &mut Context<Self>) {
        if self.session_menu.hovered_row != key {
            self.session_menu.hovered_row = key.clone();
            if let Some(id) = key.as_deref().and_then(session_menu::session_from_row_key) {
                self.ensure_row_actions(id, true, cx);
            }
            crate::session_card::rest_on_row(self, key.as_deref(), cx);
            cx.notify();
        }
    }

    /// Keep the computer from the row through the menu or shortcut lookup. A late
    /// answer must never become permission to act on a different computer.
    pub(crate) fn action_owner(&self, session: &str) -> Option<&str> {
        match self.listing.sessions().get(session) {
            Some(facts) => facts.on.as_ref().map(|on| on.id.as_str()),
            None => self.started_on.get(session).map(String::as_str),
        }
    }

    fn action_client(&self, session: &str) -> kuvo_box::Result<BoxClient> {
        // (This computer passes on what's asked of another's group chat.)
        if crate::group_chats::reference(session).is_some() {
            return Ok(self.client.clone());
        }
        if let Some(facts) = self.listing.sessions().get(session) {
            let Some(on) = &facts.on else { return Ok(self.client.clone()) };
            if !on.manages() {
                return Err(kuvo_box::Error::Unreachable(session_menu::unavailable(on)));
            }
            return Ok(self.client.peer_for_owner(&on.id, &on.name));
        }
        // A missing row can be a remote session whose list hasn't arrived yet.
        if !self.started.contains_key(session) {
            return Err(kuvo_box::Error::Unreachable("This conversation isn’t listed yet. Try again in a moment.".into()));
        }
        self.client_for(session).ok_or_else(|| kuvo_box::Error::Unreachable("That computer isn’t answering.".into()))
    }

    /// Who says what `session`'s menu offers.
    fn offers(&self, session: &str) -> kuvo_box::Result<session_menu::Offers> {
        let client = self.action_client(session)?;
        let from = self.action_owner(session).filter(|_| client.asleep() && self.client.advertises(kuvo_box::boxes::WAITS_FOR_WORK)).map(str::to_owned);
        Ok(session_menu::Offers { client: if from.is_some() { self.client.clone() } else { client }, from })
    }

    /// `session`'s row says that its computer is woken for what goes to `client` now.
    fn says_waking(&mut self, session: &str, client: &BoxClient, cx: &mut Context<Self>) {
        if let Some(words) = crate::waking::words(client) {
            self.session_menu.waking.insert(session.to_owned(), words);
            cx.notify();
        }
    }

    fn begin_session_action(&mut self, session: &str, cx: &mut Context<Self>) -> Option<BoxClient> {
        self.session_menu.action_error = None;
        match self.action_client(session) {
            Ok(client) => Some(client),
            Err(error) => {
                self.session_menu.action_error = Some(error.to_string().into());
                cx.notify();
                None
            }
        }
    }

    pub(crate) fn check_action_owner(&mut self, session: &str, owner: Option<&str>, cx: &mut Context<Self>) -> bool {
        if self.action_owner(session) == owner {
            return true;
        }
        self.session_menu.action_error = Some("This conversation changed computers. Try again.".to_owned().into());
        cx.notify();
        false
    }

    fn ensure_row_actions(&mut self, session: &str, retry_failed: bool, cx: &mut Context<Self>) {
        if self.client.gate().is_held() {
            return;
        }
        if let Some(entry) = self.session_menu.row_actions.get(session) {
            if entry.fetching.is_some() {
                return;
            }
            if entry.failed && !retry_failed && !entry.stale {
                return;
            }
            if entry.actions.is_some() && !entry.stale && !entry.failed {
                return;
            }
        }
        let Ok(offers) = self.offers(session) else { return };
        if !self.live {
            let result = session_menu::read_actions(&offers, session);
            let seq = self.session_menu.begin_fetch(session);
            self.session_menu.finish_fetch(session, seq, result);
            return;
        }
        let id = session.to_owned();
        let seq = self.session_menu.begin_fetch(&id);
        self.session_menu.action_tasks.push(cx.spawn(async move |this, cx| {
            let fetch_id = id.clone();
            let result = cx
                .background_executor()
                .spawn(async move { session_menu::read_actions(&offers, &fetch_id) })
                .await;
            this.update(cx, |this, cx| {
                if this.session_menu.finish_fetch(&id, seq, result) {
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    pub(super) fn refresh_active_row_actions(&mut self, cx: &mut Context<Self>) {
        let mut refresh_ids: Vec<String> = Vec::new();
        if let Some(id) = self
            .session_menu
            .hovered_row
            .as_deref()
            .and_then(session_menu::session_from_row_key)
        {
            refresh_ids.push(id.to_owned());
        }
        for (key, handle) in &self.session_menu.row_menus {
            if handle.is_open()
                && let Some(id) = session_menu::session_from_row_key(key)
                && !refresh_ids.iter().any(|existing| existing == id)
            {
                refresh_ids.push(id.to_owned());
            }
        }
        if let Some(popover) = &self.session_menu.active_popover
            && matches!(popover.anchor(), PopoverAnchor::Row(_))
        {
            let id = popover.session();
            if !refresh_ids.iter().any(|existing| existing == id) {
                refresh_ids.push(id.to_owned());
            }
        }
        for id in refresh_ids {
            self.ensure_row_actions(&id, false, cx);
        }
    }

    pub(super) fn prune_session_popover(&mut self, cx: &App) {
        let Some(popover) = &self.session_menu.active_popover else {
            return;
        };
        let keep = !self.client.gate().is_held() && {
            match popover.anchor() {
                PopoverAnchor::TitleBar if crate::group_chats::reference(popover.session()).is_some() => {
                    self.group_chat_here(cx) == Some(popover.session()) && self.lists_group_chat(popover.session(), cx)
                }
                PopoverAnchor::Row(key) if crate::group_chats::reference(key).is_some() => {
                    self.sidebar_shown() && !self.settings_in_column()
                        && self.area_view(Area::Bots).is_some_and(|view| view.read(cx).listed_group_chat(key, cx).is_some())
                }
                PopoverAnchor::TitleBar => self.opened_here().is_some_and(|open| {
                    open == popover.session() && self.listing.facts(open).is_some()
                }),
                PopoverAnchor::Row(row_key) => {
                    let has = |lines: Vec<Line>| lines.iter().any(|line| &line.key() == row_key);
                    self.sidebar_shown() && !self.settings_in_column() && has(sidebar::lines(self))
                        || self.sessions_page().is_some_and(|page| self.shows_page(page) && has(sidebar::page_lines(self, page)))
                }
            }
        };
        if !keep {
            self.session_menu.active_popover = None;
        }
    }

    pub(super) fn clear_row_target(&mut self, session: &str) {
        if self
            .walked
            .as_deref()
            .and_then(session_menu::session_from_row_key)
            == Some(session)
        {
            self.walked = self.page_row_beside(session);
        }
        if self
            .session_menu
            .hovered_row
            .as_deref()
            .and_then(session_menu::session_from_row_key)
            == Some(session)
        {
            self.session_menu.hovered_row = None;
            self.card.hide();
        }
    }

    pub fn clear_action_error(&mut self, cx: &mut Context<Self>) {
        if self.session_menu.action_error.take().is_some() {
            cx.notify();
        }
    }

    pub fn moves(&self) -> &Entity<crate::moves::MovesView> {
        &self.moves
    }

    /// What a move is of, as it's called now (none: it isn't listed).
    pub(crate) fn name_of(&self, target: &kuvo_box::moves::Target, cx: &App) -> Option<String> {
        match target.kind {
            kuvo_box::moves::Kind::Bot => self.bot_name(&target.id, cx),
            _ => self.listing().facts(&target.id).map(|facts| facts.shown_title().to_owned()),
        }
        .filter(|name| !name.trim().is_empty())
    }

    /// The moves that failed as the notifications say them: what couldn't move, and why.
    pub fn failed_moves(&self, cx: &App) -> Vec<(String, String)> {
        self.moves.read(cx).failures(&|target| self.name_of(target, cx)).collect()
    }

    pub fn move_chat_menu(&mut self, session: &str, anchor: &PopoverAnchor, window: &mut Window, cx: &mut Context<Self>) {
        let handle = match anchor {
            PopoverAnchor::TitleBar => self.session_menu.title_menu.clone(),
            PopoverAnchor::Row(key) => self.session_menu.row_menu_handle(key),
        };
        let target = kuvo_box::moves::Target::new(kuvo_box::moves::Kind::Chat, session);
        let moves = self.moves.clone();
        let source = self.listing.computer_of(session).map(crate::moves::RemoteSource::session);
        window.defer(cx, move |window, cx| {
            handle.open(crate::moves::MovesView::menu_from(&moves, target, source, window, cx), window, cx);
        });
    }

    /// Move to Project…: projects on the chat's computer, in a menu where the chat's
    /// menu was; the one picked takes it in (`POST kuvo/sessions/<id>/move`).
    pub fn move_to_project_menu(&mut self, session: &str, anchor: &PopoverAnchor, window: &mut Window, cx: &mut Context<Self>) {
        let handle = match anchor {
            PopoverAnchor::TitleBar => self.session_menu.title_menu.clone(),
            PopoverAnchor::Row(key) => self.session_menu.row_menu_handle(key),
        };
        let owner = self.action_owner(session).map(str::to_owned);
        let projects: Vec<_> = self.listing().sidebar().projects.iter().cloned().filter_map(|group| {
            match kuvo_box::sessions::project_elsewhere(&group.directory) {
                Some((key, directory)) if Some(key) == owner.as_deref() => Some((directory.to_owned(), group.name)),
                None if owner.is_none() && !group.elsewhere => Some((group.directory, group.name)),
                _ => None,
            }
        }).collect();
        let (workspace, session) = (cx.entity().downgrade(), session.to_owned());
        window.defer(cx, move |window, cx| {
            let menu = cx.new(|cx| {
                let mut menu = Menu::new(cx).width(px(240.)).header("Move to Project");
                if projects.is_empty() {
                    menu = menu.empty("No projects on this computer yet.");
                }
                for (directory, name) in projects {
                    let (workspace, session, owner) = (workspace.clone(), session.clone(), owner.clone());
                    menu = menu.entry(kuvo_ui::menu::MenuEntry::new(name).icon(kuvo_ui::IconName::Folder).on_select(move |_, cx| {
                        workspace.update(cx, |workspace, cx| {
                            if workspace.check_action_owner(&session, owner.as_deref(), cx) {
                                workspace.move_to_project(&session, &directory, cx);
                            }
                        }).ok();
                    }));
                }
                menu
            });
            handle.open(menu, window, cx);
        });
    }

    /// Moves a chat into the project `directory` names, on its computer; the lists follow the box.
    pub fn move_to_project(&mut self, session: &str, directory: &str, cx: &mut Context<Self>) {
        let Some(client) = self.begin_session_action(session, cx) else { return };
        let (session, directory) = (session.to_owned(), directory.to_owned());
        let done = |this: &mut Self, result: kuvo_box::Result<()>, cx: &mut Context<Self>| {
            match result {
                Ok(()) => this.refresh_list_after_action(cx),
                Err(error) => this.session_menu.action_error = Some(error.to_string().into()),
            }
            cx.notify();
        };
        if !self.live && !client.asleep() {
            let result = client.move_session(&session, &directory);
            done(self, result, cx);
            return;
        }
        self.says_waking(&session, &client, cx);
        self.tasks.push(cx.spawn(async move |this, cx| {
            let id = session.clone();
            let result = match client.wake().await {
                Ok(()) => cx.background_executor().spawn(async move { client.move_session(&session, &directory) }).await,
                Err(error) => Err(error),
            };
            this.update(cx, |this, cx| {
                this.session_menu.waking.remove(&id);
                done(this, result, cx);
            }).ok();
        }));
    }

    pub fn open_moved(&mut self, target: &kuvo_box::moves::Target, window: &mut Window, cx: &mut Context<Self>) {
        use kuvo_box::moves::Kind;
        if target.kind == Kind::Chat {
            self.open_session(&target.id, window, cx);
            return;
        }
        self.show_area(Area::Bots, window, cx);
        let kind = if target.kind == Kind::Bot { "bot" } else { "group" };
        if let Some(bots) = self.area_view(Area::Bots).cloned() {
            bots.update(cx, |bots, cx| bots.select(Some(format!("{kind}:{}", target.id)), cx));
            self.area_picked(&bots, window, cx);
        }
    }

    pub fn open_row_menu(&mut self, session: &str, key: &str, window: &mut Window, cx: &mut Context<Self>) -> Entity<Menu> {
        self.open_session_menu(session, PopoverAnchor::Row(key.to_owned()), window, cx)
    }

    pub fn open_title_menu(&mut self, session: &str, window: &mut Window, cx: &mut Context<Self>) -> Entity<Menu> {
        self.open_session_menu(session, PopoverAnchor::TitleBar, window, cx)
    }

    /// The group chat open in Bots, by its row's key.
    pub(crate) fn group_chat_here<'a>(&'a self, cx: &'a App) -> Option<&'a str> {
        let view = self.area_view(Area::Bots).filter(|_| self.area == Area::Bots && !self.in_bot_chat)?;
        view.read(cx).selected().filter(|key| crate::group_chats::reference(key).is_some())
    }

    /// The one open, where its title has a menu: while it's listed, and there's something to do.
    pub(crate) fn group_chat_with_menu<'a>(&'a self, cx: &'a App) -> Option<&'a str> {
        let key = self.group_chat_here(cx).filter(|key| !self.client.gate().is_held() && self.lists_group_chat(key, cx))?;
        let view = self.area_view(Area::Bots)?;
        (self.client.advertises(kuvo_box::group_chats::MANAGE_FEATURE) || !view.read(cx).group_chat_pin(key, view, cx).is_empty()).then_some(key)
    }

    fn lists_group_chat(&self, key: &str, cx: &App) -> bool {
        self.area_view(Area::Bots).is_some_and(|view| view.read(cx).group_chat_row(key, cx).is_some())
    }

    /// Whether what `anchor` stands at still shows `of`: the title bar has one open conversation.
    fn stands(&self, of: &str, anchor: &PopoverAnchor, cx: &App) -> bool {
        *anchor != PopoverAnchor::TitleBar || self.opened() == Some(of) || self.group_chat_here(cx) == Some(of)
    }

    /// The menu of a group chat's row, or of its title: its pin, then what its computer offers.
    pub(crate) fn open_group_chat_menu(&mut self, key: &str, anchor: PopoverAnchor, window: &mut Window, cx: &mut Context<Self>) -> Entity<Menu> {
        let Some(view) = self.area_view(Area::Bots).cloned() else { return cx.new(Menu::new) };
        let above: session_menu::Above = {
            let key = key.to_owned();
            std::rc::Rc::new(move |cx| view.read(cx).group_chat_pin(&key, &view, cx))
        };
        if !self.client.advertises(kuvo_box::group_chats::MANAGE_FEATURE) {
            let items = above(cx);
            return crate::areas::pins::pin_menu(items, cx);
        }
        self.open_menu(key, anchor, Some(above), window, cx)
    }

    fn open_session_menu(&mut self, session: &str, anchor: PopoverAnchor, window: &mut Window, cx: &mut Context<Self>) -> Entity<Menu> {
        self.open_menu(session, anchor, None, window, cx)
    }

    fn open_menu(&mut self, session: &str, anchor: PopoverAnchor, above: Option<session_menu::Above>, window: &mut Window, cx: &mut Context<Self>) -> Entity<Menu> {
        let options = session_menu::MenuOptions {
            elsewhere: matches!(anchor, PopoverAnchor::Row(_)) && self.listing.facts(session).is_some_and(|facts| facts.kind.is_chat()),
            owner: self.action_owner(session).map(str::to_owned),
        };
        let workspace = cx.entity().downgrade();
        let offers = self.offers(session);
        if self.live && let Ok(offers) = offers {
            return session_menu::open_actions_menu(offers, session.to_owned(), anchor, workspace, options, above, window, cx);
        }
        let result = offers.and_then(|offers| session_menu::read_actions(&offers, session));
        if let Ok(actions) = &result {
            self.session_menu.cache_actions(session, actions.clone());
        }
        session_menu::menu_from_actions(result, session.to_owned(), anchor, workspace, options, above, cx)
    }

    #[cfg(not(feature = "stand-in"))]
    fn refresh_list_now(&mut self, cx: &mut Context<Self>) {
        if let Ok(line) = self.client.session_list(None) {
            let mut listing = Listing::new();
            listing.take(line);
            self.take_list(ListUpdate::Listing(listing), cx);
        }
    }

    /// New Project (the + in the sidebar, File › New Project…, Start in): its sheet, with the
    /// project's name and its folders, all on one computer (see [`crate::create_project`]); made,
    /// the list shows it as the box says, and the new session on screen starts in it.
    pub fn add_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_add_project() || self.create_project.is_some() {
            return;
        }
        let (client, live, computers) = (self.client.clone(), self.live, self.runs_on.clone());
        let sheet = cx.new(|cx| crate::create_project::CreateProject::new(client, live, computers, cx));
        let events = cx.subscribe_in(&sheet, window, |this: &mut Self, _, event: &crate::create_project::CreateProjectEvent, window, cx| {
            this.create_project = None;
            let starting = this.area == Area::Sessions && this.is_landing();
            if let crate::create_project::CreateProjectEvent::Created(project) = event {
                this.refresh_list_after_action(cx);
                if starting {
                    this.pick_project(project, cx);
                }
            }
            if starting {
                window.focus(&this.landing.focus_handle(cx), cx);
            }
            cx.notify();
        });
        self.create_project = Some((sheet, events));
        cx.notify();
    }

    /// New Project's sheet, while it's open.
    pub fn create_project(&self) -> Option<&Entity<crate::create_project::CreateProject>> {
        self.create_project.as_ref().map(|(sheet, _)| sheet)
    }

    /// Whether New Project can open: while the window's box takes changes.
    pub fn can_add_project(&self) -> bool {
        !self.client.gate().is_held()
    }

    pub(crate) fn refresh_list_after_action(&mut self, cx: &mut Context<Self>) {
        if !self.live {
            #[cfg(feature = "stand-in")]
            {
                let update = self.read_list_at_once();
                self.take_list(update, cx);
            }
            #[cfg(not(feature = "stand-in"))]
            self.refresh_list_now(cx);
            return;
        }
        if !self.client.streams() {
            let client = self.client.clone();
            self.tasks.push(cx.spawn(async move |this, cx| {
                let line = cx.background_executor().spawn(async move { client.session_list(None) }).await;
                if let Ok(line) = line {
                    this.update(cx, |this, cx| {
                        let mut listing = Listing::new();
                        listing.take(line);
                        this.take_list(ListUpdate::Listing(listing), cx);
                    })
                    .ok();
                }
            }));
        }
    }

    pub fn pin_session(&mut self, session: &str, pinned: bool, cx: &mut Context<Self>) {
        let Some(client) = self.begin_session_action(session, cx) else { return };
        let id = session.to_owned();
        if !self.live && !client.asleep() {
            match client.pin_session(&id, pinned) {
                Ok(_) => {
                    self.session_menu.invalidate_session(&id);
                    self.refresh_list_after_action(cx);
                    self.refresh_active_row_actions(cx);
                }
                Err(error) => {
                    self.session_menu.action_error = Some(error.to_string().into());
                    cx.notify();
                }
            }
            return;
        }
        self.says_waking(&id, &client, cx);
        self.session_menu.action_tasks.push(cx.spawn(async move |this, cx| {
            let pin_id = id.clone();
            let result = match client.wake().await {
                Ok(()) => cx.background_executor().spawn(async move { client.pin_session(&pin_id, pinned) }).await,
                Err(error) => Err(error),
            };
            this.update(cx, |this, cx| {
                this.session_menu.waking.remove(&id);
                match result {
                    Ok(_) => {
                        this.session_menu.invalidate_session(&id);
                        this.refresh_list_after_action(cx);
                        this.refresh_active_row_actions(cx);
                    }
                    Err(error) => {
                        this.session_menu.action_error = Some(error.to_string().into());
                        cx.notify();
                    }
                }
            })
            .ok();
        }));
    }

    pub fn archive_session(&mut self, session: &str, archived: bool, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(client) = self.begin_session_action(session, cx) else { return };
        self.session_menu.active_popover = None;
        let id = session.to_owned();
        if !self.live && !client.asleep() {
            match client.archive_session(&id, archived) {
                Ok(_) => self.archived(&id, archived, cx),
                Err(error) => {
                    self.session_menu.action_error = Some(error.to_string().into());
                    cx.notify();
                }
            }
            return;
        }
        self.says_waking(&id, &client, cx);
        self.session_menu.action_tasks.push(cx.spawn(async move |this, cx| {
            let archive_id = id.clone();
            let result = match client.wake().await {
                Ok(()) => cx.background_executor().spawn(async move { client.archive_session(&archive_id, archived) }).await,
                Err(error) => Err(error),
            };
            this.update(cx, |this, cx| {
                this.session_menu.waking.remove(&id);
                match result {
                    Ok(_) => this.archived(&id, archived, cx),
                    Err(error) => {
                        this.session_menu.action_error = Some(error.to_string().into());
                        cx.notify();
                    }
                }
            })
            .ok();
        }));
    }

    pub fn start_rename(&mut self, session: &str, anchor: PopoverAnchor, window: &mut Window, cx: &mut Context<Self>) {
        if !self.stands(session, &anchor, cx) {
            return;
        }
        let Some(client) = self.begin_session_action(session, cx) else { return };
        if matches!(anchor, PopoverAnchor::Row(_)) {
            self.ensure_row_actions(session, false, cx);
        }
        let original = self.action_name(session, cx);
        let target = session_menu::PopoverTarget {
            session: session.to_owned(),
            client,
            live: self.live,
            return_to: window.focused(cx),
            workspace: cx.entity().downgrade(),
        };
        let view = cx.new(|cx| RenamePopover::new(target, original, window, cx));
        self.session_menu.active_popover = Some(ActivePopover::Rename {
            session: session.to_owned(),
            anchor,
            view,
        });
        cx.notify();
    }

    /// What the session or group chat is called in the lists.
    fn action_name(&self, session: &str, cx: &App) -> String {
        self.area_view(Area::Bots)
            .and_then(|view| view.read(cx).group_chat_row(session, cx))
            .map(|chat| chat.name)
            .or_else(|| self.listing.facts(session).and_then(|facts| facts.title.clone()))
            .filter(|title| !title.trim().is_empty())
            .unwrap_or_default()
    }

    pub fn run_delete_action(
        &mut self,
        session: &str,
        confirm: Option<Confirm>,
        anchor: PopoverAnchor,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.stands(session, &anchor, cx) {
            return;
        }
        let Some(client) = self.begin_session_action(session, cx) else { return };
        if matches!(anchor, PopoverAnchor::Row(_)) {
            self.ensure_row_actions(session, false, cx);
        }
        // (Confirmed already, and waiting for its computer: its row says so.)
        if self.session_menu.deleting.contains(session) {
            return;
        }
        let Some(confirm) = confirm else {
            self.session_menu.active_popover = None;
            self.session_menu.action_error = Some(
                kuvo_box::Error::BadAnswer("Kuvo didn’t say what deleting comes to.".into()).to_string().into(),
            );
            cx.notify();
            return;
        };
        let name = self.action_name(session, cx);
        let target = session_menu::PopoverTarget {
            session: session.to_owned(),
            client,
            live: self.live,
            return_to: window.focused(cx),
            workspace: cx.entity().downgrade(),
        };
        let view = cx.new(|cx| ConfirmDeletePopover::new(target, name, confirm, window, cx));
        self.session_menu.active_popover = Some(ActivePopover::Delete {
            session: session.to_owned(),
            anchor,
            view,
        });
        cx.notify();
    }

    pub fn close_session_popover(&mut self, return_to: Option<FocusHandle>, window: &mut Window, cx: &mut Context<Self>) {
        self.session_menu.active_popover = None;
        if let Some(target) = return_to {
            window.focus(&target, cx);
        }
        cx.notify();
    }

    pub fn close_session_popover_no_focus(&mut self, cx: &mut Context<Self>) {
        self.session_menu.active_popover = None;
        cx.notify();
    }

    pub fn finish_rename(&mut self, return_to: Option<FocusHandle>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(session) = self.session_menu.active_popover.as_ref().map(|p| p.session().to_owned()) {
            self.session_menu.invalidate_session(&session);
        }
        self.session_menu.active_popover = None;
        self.reread_group_chats(cx);
        self.refresh_list_after_action(cx);
        self.refresh_active_row_actions(cx);
        if let Some(target) = return_to {
            window.focus(&target, cx);
        }
        cx.notify();
    }

    pub fn finish_rename_no_focus(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = self.session_menu.active_popover.as_ref().map(|p| p.session().to_owned()) {
            self.session_menu.invalidate_session(&session);
        }
        self.session_menu.active_popover = None;
        self.reread_group_chats(cx);
        self.refresh_list_after_action(cx);
        self.refresh_active_row_actions(cx);
        cx.notify();
    }

    /// (Followed while live.)
    fn reread_group_chats(&mut self, cx: &mut Context<Self>) {
        if let Some(view) = self.area_view(Area::Bots).filter(|_| !self.live).cloned() {
            view.update(cx, |view, cx| view.reread_group_chats(cx));
        }
    }

    /// How deleting one on a computer that slept ended: said where it was asked, or, once that was
    /// put away, in the sidebar.
    pub(crate) fn deletion_ended(&mut self, session: &str, name: &str, popover: &gpui::WeakEntity<ConfirmDeletePopover>, ended: session_menu::Ended, return_to: Option<FocusHandle>, window: &mut Window, cx: &mut Context<Self>) {
        self.session_menu.deleting.remove(session);
        self.session_menu.waking.remove(session);
        let open = matches!(&self.session_menu.active_popover, Some(ActivePopover::Delete { view, .. }) if view.entity_id() == popover.entity_id());
        match ended {
            session_menu::Ended::Deleted => {
                // (Another's may be open by now: it stays.)
                let other = self.session_menu.active_popover.take().filter(|active| !open && active.session() != session);
                self.finish_delete(session, return_to.filter(|_| open), window, cx);
                self.session_menu.active_popover = other;
            }
            ended if open => {
                popover.update(cx, |popover, cx| popover.take(ended, cx)).ok();
            }
            session_menu::Ended::Asks(_) => self.session_menu.action_error = Some(format!("“{name}” isn’t deleted yet. Choose Delete again to see what would be lost.").into()),
            session_menu::Ended::Failed(why) => self.session_menu.action_error = Some(format!("Couldn’t delete “{name}”. {why}").into()),
        }
        cx.notify();
    }

    pub fn finish_delete(&mut self, session: &str, return_to: Option<FocusHandle>, window: &mut Window, cx: &mut Context<Self>) {
        self.session_menu.active_popover = None;
        if crate::group_chats::reference(session).is_some() {
            self.session_menu.remove_actions(session);
            // (The next one takes the keyboard, as a press on its row gives it.)
            let picks = self.area_view(Area::Bots).cloned().is_some_and(|view| view.update(cx, |view, cx| view.group_chat_deleted(session, cx)));
            if let Some(target) = return_to.filter(|_| !picks) {
                window.focus(&target, cx);
            }
            cx.notify();
            return;
        }
        self.clear_row_target(session);
        self.archive.forget(session);
        self.session_menu.remove_actions(session);
        self.composers.remove(session);
        self.dismissed_suggestions.remove(session);
        self.started.remove(session);
        self.begun.remove(session);
        self.unsent.remove(session);
        let was_open = self.opened() == Some(session);
        if was_open {
            self.open = Open::Landing;
            let landing = self.landing.clone();
            self.show_composer(Some(&landing), cx);
            self.place_panel(cx);
            window.focus(&self.landing.focus_handle(cx), cx);
        } else if let Some(target) = return_to {
            window.focus(&target, cx);
        }
        self.refresh_list_after_action(cx);
        cx.notify();
    }

    fn shortcut_target(&self, window: &Window, cx: &mut Context<Self>) -> Option<(String, PopoverAnchor)> {
        if self.client.gate().is_held() {
            return None;
        }
        if let Some(key) = self.walked_group_chat(window, cx) {
            return self.client.advertises(kuvo_box::group_chats::MANAGE_FEATURE).then(|| (key.clone(), PopoverAnchor::Row(key)));
        }
        if let Some((key, session)) = self.walked_session(window, cx) {
            return Some((session, PopoverAnchor::Row(key)));
        }
        if self.column_focused(window, cx) {
            return None;
        }
        if let Some(session) = self.opened_here() {
            return Some((session.to_owned(), PopoverAnchor::TitleBar));
        }
        let chat = self.group_chat_here(cx).filter(|key| self.client.advertises(kuvo_box::group_chats::MANAGE_FEATURE) && self.lists_group_chat(key, cx))?.to_owned();
        let listed = self.area_view(Area::Bots).is_some_and(|view| view.read(cx).listed_group_chat(&chat, cx).is_some());
        let anchor = if self.session_menu.title_crowded && listed { PopoverAnchor::Row(chat.clone()) } else { PopoverAnchor::TitleBar };
        Some((chat, anchor))
    }

    pub(super) fn run_shortcut(&mut self, kind: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        if self.session_menu.active_popover.is_some() {
            return;
        }
        let Some((session, anchor)) = self.shortcut_target(window, cx) else {
            return;
        };
        self.trigger_session_action(&session, kind, anchor, window, cx);
    }

    pub fn trigger_session_action(
        &mut self,
        session: &str,
        kind: &'static str,
        anchor: PopoverAnchor,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.session_menu.shortcut_read = None;
        if self.begin_session_action(session, cx).is_none() { return }
        let Ok(offers) = self.offers(session) else { return };
        let session = session.to_owned();
        if !self.live {
            match session_menu::read_actions(&offers, &session) {
                Ok(actions) => {
                    self.session_menu.cache_actions(&session, actions.clone());
                    self.apply_shortcut(kind, &session, anchor, actions, window, cx);
                }
                Err(error) => {
                    self.session_menu.action_error = Some(error.to_string().into());
                    cx.notify();
                }
            }
            return;
        }
        let window_handle: AnyWindowHandle = window.window_handle();
        let owner = self.action_owner(&session).map(str::to_owned);
        let target_session = session.clone();
        self.session_menu.shortcut_read = Some(cx.spawn(async move |this, cx| {
            let fetch_session = target_session.clone();
            let result = cx.background_executor().spawn(async move { session_menu::read_actions(&offers, &fetch_session) }).await;
            let _ = window_handle.update(cx, |_, window, cx| {
                this.update(cx, |this, cx| match result {
                    Ok(actions) => {
                        if !this.check_action_owner(&session, owner.as_deref(), cx) { return; }
                        this.session_menu.cache_actions(&session, actions.clone());
                        this.apply_shortcut(kind, &session, anchor, actions, window, cx);
                    }
                    Err(error) => {
                        this.session_menu.action_error = Some(error.to_string().into());
                        cx.notify();
                    }
                })
                .ok();
            });
        }));
    }

    fn apply_shortcut(
        &mut self,
        kind: &str,
        session: &str,
        anchor: PopoverAnchor,
        actions: kuvo_box::session_actions::Actions,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // (Asked of the one open: only while it still shows.)
        if anchor == PopoverAnchor::TitleBar && self.opened_here() != Some(session) && self.group_chat_here(cx) != Some(session) || self.session_menu.active_popover.is_some() {
            return;
        }
        if let Some(held) = actions.held {
            self.session_menu.action_error = Some(held.into());
            cx.notify();
            return;
        }
        match kind {
            "rename" if actions.actions.iter().any(|action| action.id == "rename") => {
                self.start_rename(session, anchor, window, cx);
            }
            "archive" if actions.actions.iter().any(|action| action.id == "archive") => {
                self.archive_session(session, true, window, cx);
            }
            // (The same keys take an archived one back.)
            "archive" if actions.actions.iter().any(|action| action.id == "unarchive") => {
                self.archive_session(session, false, window, cx);
            }
            "delete" => {
                if let Some(delete) = actions.actions.into_iter().find(|action| action.id == "delete") {
                    self.run_delete_action(session, delete.confirm, anchor, window, cx);
                }
            }
            _ => {}
        }
    }
}
