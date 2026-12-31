//! Opening conversations and what follows the open one.

use super::*;
use crate::queue::marks::SessionOf;

impl Workspace {
    /// Whether `session` was started here and what was written didn't go while you were elsewhere.
    pub fn is_unsent(&self, session: &str) -> bool {
        self.unsent.contains(session)
    }

    /// The bot whose own conversation `session` is, as its box says (the session lists' kind, else
    /// the Bots list's own conversation): such a conversation belongs in Bots, never in Sessions.
    pub fn own_bot(&self, session: &str, cx: &App) -> Option<String> {
        if let Some(bot) = self.listing().facts(session).filter(|facts| facts.kind.0 == "bot").and_then(|facts| facts.bot.clone()) {
            return Some(bot);
        }
        match self.area_view(Area::Bots)?.read(cx).bots() {
            Reading::Ready(bots) => bots.bots.iter().find(|each| each.session == session).map(|each| each.id.clone()),
            _ => None,
        }
    }

    /// Whose `session` is, as the lists say, on whichever computer it is: a bot's own conversation,
    /// or a coding agent's. None: in none of them.
    fn session_of(&self, session: &str, cx: &App) -> Option<SessionOf> {
        let elsewhere = || match self.area_view(Area::Bots)?.read(cx).bots() {
            Reading::Ready(bots) => bots.elsewhere.iter().find(|each| each.session == session).map(|each| each.id.clone()),
            _ => None,
        };
        if let Some(id) = self.own_bot(session, cx).or_else(elsewhere) {
            let look = self.bot_look(&id, cx);
            return Some(SessionOf::Bot { id, look });
        }
        self.listing.facts(session).map(|facts| SessionOf::Agent(facts.agent.clone()))
    }

    /// Hands the Work Queue what the lists say of whom its items name.
    pub(super) fn wire_queue(&self, cx: &mut Context<Self>) {
        let Some(queue) = self.area_view(Area::Queue).and_then(|view| view.read(cx).queue_page().cloned()) else { return };
        let (whose, bots) = (cx.entity().downgrade(), cx.entity().downgrade());
        let known = crate::queue::Known {
            session: std::rc::Rc::new(move |session, cx| whose.read_with(cx, |workspace, cx| workspace.session_of(session, cx)).ok().flatten()),
            bot: std::rc::Rc::new(move |bot, cx| bots.read_with(cx, |workspace, cx| workspace.area_view(Area::Bots)?.read(cx).bot_seen(bot)).ok().flatten()),
        };
        queue.update(cx, |queue, _| queue.set_known(known));
    }

    /// The box a session's conversation, composer and panel use: the window's for this computer's,
    /// else that of the computer the setup's list says it's on (none: one this app doesn't reach
    /// now, or that computer is away and its row can't be opened).
    pub fn client_for(&self, session: &str) -> Option<BoxClient> {
        match self.listing.computer_of(session) {
            // (Started here on another computer, before the setup's list has it.)
            None if self.started_on.contains_key(session) => self.client.peer(&self.started_on[session]),
            None => Some(self.client.clone()),
            Some(on) => self.client_for_peer(on),
        }
    }

    fn client_for_peer(&self, on: &kuvo_box::sessions::OnComputer) -> Option<BoxClient> {
        // A rental on standby can open through the nearest computer even before
        // its direct connection arrives. The merged row still decides whether it opens.
        on.opens().then(|| self.client.peer(&on.id).unwrap_or_else(|| self.client.peer_for_owner(&on.id, &on.name)))
    }

    /// Opens a conversation where it belongs: a bot's own in Bots (that bot picked), any other in
    /// Sessions. Every "open this conversation" goes through here.
    pub fn open_session(&mut self, session: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.open_session_at(session, None, window, cx);
    }

    fn open_session_on(&mut self, session: &str, client: BoxClient, computer: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(bot) = self.own_bot(session, cx) {
            self.open_bot_chat(&bot, session, None, window, cx);
            return;
        }
        self.session_menu.active_popover = None;
        self.session_menu.action_error = None;
        if self.opened() == Some(session) && self.conversation().is_some_and(|view| view.read(cx).client().same_connection(&client)) {
            // A link back to the open conversation resumes its composer just like choosing Sessions.
            self.show_area(Area::Sessions, window, cx);
            return;
        }
        self.switch_area(Area::Sessions, window, cx);
        self.record(Nav::Session(session.to_owned()), cx);
        self.unsent.remove(session);
        let composer = self.composer_on(session, client.clone(), computer.clone(), window, cx);
        // Only the composer on screen asks again for what the box couldn't say.
        self.show_composer(Some(&composer), cx);
        let view = self.conversation_view(session, client, computer.as_deref(), composer, !self.restoring_now, window, cx);
        self.moved_session = None;
        self._open_reading = Some(self.follow_reading(&view, session, cx));
        window.focus(&view.focus_handle(cx), cx);
        self.open = Open::Conversation { view, session: session.to_owned() };
        self.show_refuses(cx);
        self.place_panel(cx);
        self.tell_read(cx);
        cx.notify();
    }

    /// `session`'s conversation, read from `computer` (none: this one), wired to this window.
    /// `by_user`: not where the window opens again where it was, or follows one that moved: only
    /// what the user opens wakes its computer.
    fn conversation_view(&mut self, session: &str, client: BoxClient, computer: Option<&str>, composer: Entity<Composer>, by_user: bool, window: &mut Window, cx: &mut Context<Self>) -> Entity<ConversationView> {
        let live = self.live;
        let view = cx.new(|cx| ConversationView::new(client, &self.client, computer, session.to_owned(), composer, live, cx));
        // (Not a bot's own, as far as the box has said yet: a bot's opens in Bots, above.)
        self.wire_bars(&view, None, cx);
        self.wire_worker(&view, session, false, cx);
        self.wire_conversation(&view, window, cx);
        let rentals = self.rentals();
        let workspace = cx.entity().downgrade();
        let bring_back: std::rc::Rc<dyn Fn(kuvo_box::plans::EndedDoes, &str, &mut Window, &mut App)> = std::rc::Rc::new(move |does: kuvo_box::plans::EndedDoes, sandbox: &str, window: &mut Window, cx: &mut App| {
            let does = match does { kuvo_box::plans::EndedDoes::Resubscribe => "resubscribe", kuvo_box::plans::EndedDoes::Billing => "pay" };
            workspace.update(cx, |workspace, cx| workspace.show_in_computers(&format!("{does}:{sandbox}"), window, cx)).ok();
        });
        let moves = self.moves.clone();
        view.update(cx, |view, cx| {
            view.set_rentals(rentals, cx);
            view.set_bring_back(bring_back);
            view.set_moves(moves, cx);
            if by_user {
                view.opened_by_user(cx);
            }
        });
        view
    }

    /// The open session went to another computer: read from there, with what's on screen staying
    /// until it's come, at the same place, the message box and its words as they were.
    pub(super) fn follow_moved_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Open::Conversation { view: before, session } = &self.open else { return };
        let (before, session) = (before.clone(), session.clone());
        if self.listing.facts(&session).is_none() {
            return;
        }
        let computer = self.listing.computer_of(&session).map(|on| on.id.clone());
        let read_on = |view: &Entity<ConversationView>, cx: &App| view.read(cx).computer().map(str::to_owned);
        if read_on(&before, cx) == computer || self.moved_session.as_ref().is_some_and(|(view, _)| read_on(view, cx) == computer) {
            return;
        }
        let Some(client) = self.client_for(&session) else { return };
        let composer = self.composer_on(&session, client.clone(), computer.clone(), window, cx);
        let view = self.conversation_view(&session, client, computer.as_deref(), composer, false, window, cx);
        before.update(cx, |view, _| view.stay_as_shown());
        let came = cx.observe_in(&view, window, |this, view, window, cx| this.moved_session_came(&view, window, cx));
        self.moved_session = Some((view.clone(), came));
        #[cfg(feature = "stand-in")]
        if !self.live {
            self.read_conversation_at_once(&view, &session, cx);
        }
        self.moved_session_came(&view, window, cx);
    }

    fn moved_session_came(&mut self, view: &Entity<ConversationView>, window: &mut Window, cx: &mut Context<Self>) {
        if !view.read(cx).has_answered() || self.moved_session.as_ref().is_none_or(|(moved, _)| moved != view) {
            return;
        }
        self.moved_session = None;
        let session = view.read(cx).session().to_owned();
        let Open::Conversation { view: before, session: open } = &self.open else { return };
        if *open != session {
            return;
        }
        let read = before.read(cx).read_at();
        let focused = before.focus_handle(cx).contains_focused(window, cx);
        if let Some(read) = read {
            view.update(cx, |view, cx| view.read_from(&read, cx));
        }
        self._open_reading = Some(self.follow_reading(view, &session, cx));
        self.open = Open::Conversation { view: view.clone(), session };
        if focused {
            window.focus(&view.focus_handle(cx), cx);
        }
        self.show_refuses(cx);
        self.place_panel(cx);
        self.tell_read(cx);
        cx.notify();
    }

    /// The conversation open in Sessions read on the computer it's on, as it opens and as each
    /// turn ends while it shows: what that clears, on every client, is its box's to say. One that
    /// couldn't be told is told again at the next change.
    pub(super) fn tell_read(&mut self, cx: &mut Context<Self>) {
        let Open::Conversation { session, .. } = &self.open else { return };
        // (Behind a panel that fills the window it isn't read: it is once it's in sight again.)
        if self.area != Area::Sessions || self.is_panel_filled() {
            return;
        }
        let Some(unread) = self.listing.facts(session).and_then(|facts| facts.unread) else { return };
        let computer = self.listing.computer_of(session).map(|on| on.id.clone());
        let told = (computer, session.clone(), unread);
        if self.read_told.as_ref() == Some(&told) {
            return;
        }
        let Some(client) = self.client_for(session) else { return };
        // (Asleep, it isn't woken for it: this computer's box counts it, and takes it along later.)
        let later = told.0.clone().filter(|_| client.asleep());
        let client = match &later {
            Some(_) if !self.keeps_reads() => return,
            Some(_) => self.client.clone(),
            None => client,
        };
        self.read_told = Some(told.clone());
        let id = told.1.clone();
        let read = move || later.as_deref().map_or_else(|| client.read_session(&id), |on| client.read_session_later(&id, on));
        let done = move |this: &mut Self, answer: kuvo_box::Result<bool>, _: &mut Context<Self>| {
            if answer.is_err() && this.read_told.as_ref() == Some(&told) {
                this.read_told = None;
            }
        };
        if !self.live {
            let answer = read();
            done(self, answer, cx);
            return;
        }
        cx.spawn(async move |this, cx| {
            let answer = cx.background_executor().spawn(async move { read() }).await;
            this.update(cx, |this, cx| done(this, answer, cx)).ok();
        })
        .detach();
    }

    /// Keeps where `session`'s conversation is read up to as it's scrolled: once it's moved on a
    /// row, or a stretch of a long one, from where it was last kept (not a write for each step of
    /// a scroll).
    pub(super) fn follow_reading(&self, view: &Entity<ConversationView>, session: &str, cx: &mut Context<Self>) -> Subscription {
        let session = session.to_owned();
        cx.observe(view, move |this, view, cx| {
            let now = view.read(cx).read_at();
            let moved = match (now.as_ref(), this.reading_kept.get(&session)) {
                (None, None) => false,
                (Some(now), Some(kept)) => now.row != kept.row || (now.offset - kept.offset).abs() >= READ_AT_STRETCH,
                _ => true,
            };
            if moved {
                this.keep_place(cx);
            }
        })
    }

    pub(super) fn open_integration(&mut self, id: &str, computer: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        self.marketplace.update(cx, |view, cx| view.open_integration(id, computer, window, cx));
        self.show_area(Area::Marketplace, window, cx);
    }

    /// What a card or its record names. `computer`: whose conversation it's in, where it isn't this one's.
    pub(super) fn open_place(&mut self, place: &crate::proposal::Opens, computer: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        use crate::proposal::Opens;
        match place {
            Opens::Skill(name) => {
                self.marketplace.update(cx, |view, cx| view.open_skill_page(name, window, cx));
                self.show_area(Area::Marketplace, window, cx);
            }
            // (Where a session in it starts. The lists name another computer's by its key too.)
            Opens::Project(directory) => {
                let project = match computer {
                    Some(computer) => format!("{computer}:{directory}"),
                    None => directory.clone(),
                };
                self.new_session(Some(project), window, cx);
            }
            Opens::Bot(bot) => {
                if let Some(session) = self.bot_session(bot, cx) {
                    self.open_bot_chat(bot, &session, None, window, cx);
                }
            }
            Opens::Service(id) => self.open_integration(id, None, window, cx),
            Opens::SignIn { computer, service } => self.open_integration(service, Some(computer).filter(|key| !key.is_empty()).map(String::as_str), window, cx),
            Opens::NewService(address) => {
                self.marketplace.update(cx, |view, cx| view.look_at(address.clone(), window, cx));
                self.show_area(Area::Marketplace, window, cx);
            }
        }
    }

    /// Open an integration or a file from a conversation in this window.
    pub(super) fn wire_conversation(&self, view: &Entity<ConversationView>, window: &mut Window, cx: &mut Context<Self>) {
        kuvo_ui::Pictures::leaving_page(window, cx);
        cx.subscribe_in(view, window, |this, _, open: &crate::conversation::OpenIntegration, window, cx| {
            this.open_integration(&open.id, Some(&open.computer), window, cx);
        }).detach();
        cx.subscribe_in(view, window, |this, _, _: &crate::conversation::OpenVault, window, cx| {
            this.show_setting("Vault", window, cx);
        }).detach();
        cx.subscribe_in(view, window, |this, view, open: &crate::conversation::OpenMade, window, cx| {
            let computer = view.read(cx).computer().map(str::to_owned);
            this.open_place(&open.0, computer, window, cx);
        }).detach();
        let computer_key = self.place_key.clone();
        let workspace = cx.entity().downgrade();
        let preview = std::rc::Rc::new(move |path: &str, window: &mut Window, cx: &mut App| {
            workspace.update(cx, |workspace, cx| workspace.preview_file(path, window, cx)).ok();
        });
        let workspace = cx.entity().downgrade();
        let show_changes = std::rc::Rc::new(move |_: &mut Window, cx: &mut App| {
            workspace.update(cx, |workspace, cx| workspace.show_panel(Kind::Changes, cx)).ok();
        });
        // What its agent shows in the side panel (`show_in_panel`, #5162), whichever computer runs
        // it: opened where the conversation is in view (else when it's read again, coming back).
        let workspace = cx.entity().downgrade();
        let session = view.read(cx).session().to_owned();
        let show_in_panel = std::rc::Rc::new(move |show: &kuvo_box::shown_files::PanelShow, cx: &mut App| {
            workspace.update(cx, |workspace, cx| {
                if workspace.panel_session() == Some(session.as_str()) {
                    if show.folder {
                        workspace.show_panel(Kind::Files, cx);
                        workspace.panel.update(cx, |panel, cx| panel.reveal_folder(&show.path, cx));
                    } else {
                        workspace.open_panel_file(&show.path, cx);
                    }
                } else {
                    let kind = if show.folder { Kind::Files } else { Kind::File(show.path.clone()) };
                    let folder = show.folder.then(|| show.path.clone());
                    workspace.panel_shown_later.insert(session.clone(), (kind, folder));
                }
            }).ok();
        });
        // A bot's changed job, beside the chat.
        let workspace = cx.entity().downgrade();
        let of = view.downgrade();
        let show_job = std::rc::Rc::new(move |id: &str, cx: &mut App| {
            let Some(change) = of.read_with(cx, |view, _| view.job_change(id)).ok().flatten() else { return };
            let of = of.clone();
            workspace.update(cx, |workspace, cx| {
                let bots = workspace.area_view(Area::Bots).cloned();
                let job = cx.new(|cx| panel::job::JobView::new(change, of, bots, cx));
                workspace.show_panel(Kind::Job, cx);
                workspace.panel.update(cx, |panel, cx| panel.open_job(job, cx));
            }).ok();
        });
        // Ask in Side Chat, over what's selected: a new side chat in the panel, the words quoted.
        let workspace = cx.entity().downgrade();
        let ask_aside = std::rc::Rc::new(move |quote: String, _: &mut Window, cx: &mut App| {
            workspace.update(cx, |workspace, cx| workspace.arrive(panel::Arrival::NewSideChat(quote), cx)).ok();
        });
        // The page a card asks for something on, in the panel beside it.
        let workspace = cx.entity().downgrade();
        let panel = self.panel.downgrade();
        view.read(cx).asks().clone().update(cx, |card, _| card.pages(
            move |page, ask, _, cx| { workspace.update(cx, |workspace, cx| workspace.show_asked_page(page, ask, cx)).ok(); },
            move |page, cx| panel.upgrade().is_some_and(|panel| panel.read(cx).shows_page(page, cx)),
        ));
        let now = self.now;
        view.update(cx, |view, cx| {
            view.set_computer_key(computer_key, cx);
            view.set_preview_file(preview);
            view.set_show_changes(show_changes);
            view.set_show_in_panel(show_in_panel);
            view.set_show_job(show_job);
            view.set_ask_aside(ask_aside);
            if let Some(now) = now {
                view.set_now(now, cx);
            }
        });
    }

    /// A conversation's Activity: the bot it is, and how a row
    /// opens its conversation (here, in Sessions).
    pub(super) fn wire_bars(&self, view: &Entity<ConversationView>, bot: Option<String>, cx: &mut Context<Self>) {
        let source = cx.entity().downgrade();
        let bot_look: crate::work_bars::BotLook = std::rc::Rc::new(move |session, cx| {
            source.read_with(cx, |workspace, cx| {
                let own_bot = workspace
                    .listing()
                    .facts(session)
                    .filter(|facts| facts.kind.0 == "bot")
                    .and_then(|facts| facts.bot.as_deref());
                let Reading::Ready(bots) = workspace.area_view(Area::Bots)?.read(cx).bots() else { return None };
                let bot = bots.bots.iter().find(|each| each.session == session || Some(each.id.as_str()) == own_bot)?;
                Some((bot.id.clone(), bot.look.clone()))
            }).ok().flatten()
        });
        let workspace = cx.entity().downgrade();
        let opener: crate::work_bars::Opener = std::rc::Rc::new(move |session: &str, computer: Option<&str>, window: &mut Window, cx: &mut App| {
            workspace.update(cx, |workspace, cx| {
                // (Another computer's too: it opens here, through that computer's box.)
                let _ = computer;
                workspace.open_session_now(session, window, cx);
            }).ok();
        });
        let workspace = cx.entity().downgrade();
        let panel: crate::work_bars::PanelOpener = std::rc::Rc::new(move |arrival: panel::Arrival, _: &mut Window, cx: &mut App| {
            workspace.update(cx, |workspace, cx| workspace.arrive(arrival, cx)).ok();
        });
        let workspace = cx.entity().downgrade();
        let toggle: crate::work_bars::ActivityToggle = std::rc::Rc::new(move |_: &mut Window, cx: &mut App| {
            workspace.update(cx, |workspace, cx| workspace.toggle_activity(cx)).ok();
        });
        let workspace = cx.entity().downgrade();
        let group_opener: crate::work_bars::GroupOpener = std::rc::Rc::new(move |group: &str, window: &mut Window, cx: &mut App| {
            workspace.update(cx, |workspace, cx| workspace.open_group(group, window, cx)).ok();
        });
        let group_chats = self.area_view(Area::Bots).and_then(|view| view.read(cx).group_chats()).cloned();
        let workspace = cx.entity().downgrade();
        view.read(cx).bars().clone().update(cx, |bars, cx| {
            if let Some(chats) = group_chats {
                bars.set_group_chats(chats, std::rc::Rc::new(move |chat, window, cx| {
                    workspace.update(cx, |workspace, cx| workspace.open_group_chat(chat, window, cx)).ok();
                }), cx);
            }
            bars.set_opener(opener);
            bars.set_group_opener(group_opener);
            bars.set_panel_opener(panel);
            bars.set_activity_toggle(toggle);
            bars.set_bot_look(bot_look);
            bars.set_bot(bot, cx);
        });
    }

    pub(crate) fn open_group_chat(&mut self, group_chat: &kuvo_box::group_chats::Reference, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.area_view(Area::Bots).cloned() else { return };
        self.restoring.bot = None;
        self.in_bot_chat = false;
        view.update(cx, |view, cx| view.select(Some(crate::group_chats::key(group_chat)), cx));
        self.show_area(Area::Bots, window, cx);
        if let Some(group_chats) = view.read(cx).group_chats() {
            window.focus(&group_chats.focus_handle(cx), cx);
        }
    }

    /// Opens the group chat that was `group` in 0.7.2 in Bots, its row picked (from a bot's answer posted
    /// there, or a notice). One no longer listed isn't opened.
    pub fn open_group(&mut self, group: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.area_view(Area::Bots).cloned() else { return };
        if view.read(cx).still_there(&format!("group:{group}"), cx) == Some(false) {
            return;
        }
        self.restoring.bot = None;
        self.in_bot_chat = false;
        view.update(cx, |view, cx| view.select(Some(format!("group:{group}")), cx));
        self.show_area(Area::Bots, window, cx);
    }

    /// Opens a session's conversation, read as the window reads (in tests and shots, at once).
    pub fn open_session_now(&mut self, session: &str, window: &mut Window, cx: &mut Context<Self>) {
        #[cfg(feature = "stand-in")]
        if !self.live {
            self.open_read_at_once(session, window, cx);
            return;
        }
        self.open_session(session, window, cx);
    }

    /// The Library's "Show in conversation": the conversation, brought to the message once it's there.
    pub fn open_session_at(&mut self, session: &str, message: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        self.opening_session = None;
        self.unfold_to(session);
        // A side chat (a notice of its ask, say) opens beside its conversation, in its tab.
        if let Some(main) = self.listing.facts(session).and_then(|facts| facts.side_of.clone()).filter(|main| main != session) {
            self.open_session_at(&main, None, window, cx);
            self.arrive(panel::Arrival::SideChat(session.to_owned()), cx);
            return;
        }
        // A row or a session just started here already has the box's address. Links can arrive
        // before the merged list, so ask the nearest box where to open one it hasn't listed yet.
        if self.live && self.listing.facts(session).is_none() && !self.started_on.contains_key(session) {
            let (session, message) = (session.to_owned(), message.map(str::to_owned));
            let nearest = self.client.clone();
            let id = session.clone();
            let read = cx.background_executor().spawn(async move { nearest.where_is(&id) });
            self.opening_session = Some(cx.spawn_in(window, async move |this, cx| {
                let located = read.await;
                this.update_in(cx, |this, window, cx| {
                    let (client, computer) = match located {
                        Ok(kuvo_box::messages::Location::Peer { on }) => {
                            let Some(client) = this.client_for_peer(&on) else { return };
                            (client, Some(on.id))
                        }
                        _ => (this.client.clone(), None),
                    };
                    this.open_session_on(&session, client, computer, window, cx);
                    this.reveal_in_session(&session, message.as_deref(), cx);
                }).ok();
            }));
            return;
        }
        let Some(client) = self.client_for(session) else { return };
        let computer = self.listing.computer_of(session).map(|on| on.id.clone()).or_else(|| self.started_on.get(session).cloned());
        self.open_session_on(session, client, computer, window, cx);
        self.reveal_in_session(session, message, cx);
    }

    fn reveal_in_session(&self, session: &str, message: Option<&str>, cx: &mut Context<Self>) {
        let view = self.bot_chat().map(|(_, view)| view).or_else(|| self.conversation());
        if let Some(message) = message
            && let Some(view) = view.filter(|view| view.read(cx).session() == session)
        {
            view.update(cx, |view, cx| view.reveal_message(message, cx));
        }
    }
}
