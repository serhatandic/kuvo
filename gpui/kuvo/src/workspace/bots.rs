//! Bots, their conversations, Chief and bringing bots over.

use super::*;
use crate::conversation::Whose;

/// How long a window that hasn't been anywhere yet waits for Chief at most.
const CHIEF_WAITS: std::time::Duration = std::time::Duration::from_secs(10);

impl Workspace {
    // MARK: A bot's conversation

    /// The bot whose conversation Bots shows now, and the conversation.
    pub fn bot_chat(&self) -> Option<(&str, &Entity<ConversationView>)> {
        self.bot_chat.as_ref().filter(|_| self.in_bot_chat && self.area == Area::Bots).map(|chat| (chat.bot.as_str(), &chat.view))
    }

    /// Opens a bot's own conversation in Bots, in its page's place, its row still picked; `draft`
    /// goes in its composer where nothing's written there (a new bot's job, to edit and send).
    pub fn open_bot_chat(&mut self, bot: &str, session: &str, draft: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        if !self.restoring_now {
            self.restoring.bot = None;
        }
        self.switch_area(Area::Bots, window, cx);
        let row = if self.elsewhere_bot(bot, cx).is_some() { format!("elsewhere:{bot}") } else { format!("bot:{bot}") };
        if let Some(view) = self.area_view(Area::Bots).cloned() {
            view.update(cx, |view, cx| view.select(Some(row), cx));
        }
        self.record(Nav::BotChat { bot: bot.to_owned() }, cx);
        self.in_bot_chat = true;
        let (client, computer) = self.bot_client(bot, session, cx);
        // Keep the owner's client for the lifetime of this chat: it resolves the current
        // connection when the computer becomes reachable again, without rebuilding the view.
        let client = self.newest_bot_chat()
            .filter(|chat| chat.session == session && chat.computer == computer)
            .map(|chat| chat.view.read(cx).client().clone()).unwrap_or(client);
        let composer = self.composer_on(session, client.clone(), computer.clone(), window, cx);
        if self.newest_bot_chat().is_none_or(|chat| chat.session != session || !chat.view.read(cx).client().same_connection(&client)) {
            let live = self.live;
            let view = cx.new(|cx| ConversationView::new(client, &self.client, computer.as_deref(), session.to_owned(), composer.clone(), live, cx));
            self.wire_bars(&view, Some(bot.to_owned()), cx);
            self.wire_worker(&view, session, true, cx);
            self.wire_conversation(&view, window, cx);
            self._bot_reading = Some(self.follow_reading(&view, session, cx));
            #[cfg(feature = "stand-in")]
            if !self.live {
                self.read_conversation_at_once(&view, session, cx);
            }
            self.show_or_await(BotChat { bot: bot.to_owned(), session: session.to_owned(), computer, view }, window, cx);
        } else if self.newest_bot_chat().is_some_and(|chat| chat.view.read(cx).has_answered()) {
            self.moved_chat_came();
        }
        if let Some(draft) = draft
            && composer.read(cx).field().read(cx).text().is_empty()
        {
            composer.update(cx, |composer, cx| composer.restore(draft, &[], cx));
        }
        self.show_chief_guide(cx);
        self.show_composer_on_screen(cx);
        self.refresh_bot_chat_reminder(cx);
        self.place_panel(cx);
        if let Some(chat) = &self.bot_chat {
            window.focus(&chat.view.focus_handle(cx), cx);
        }
        cx.notify();
    }

    /// A bot New Bot just made: told what it's for, in its conversation, which opens where you're
    /// still at New Bot. One that can't go says so there.
    pub(super) fn bot_made(&mut self, made: &crate::bots::BotMade, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        let crate::bots::BotMade { bot, session, computer, first } = made;
        if let Some(computer) = computer {
            self.started_on.insert(session.clone(), computer.clone());
        }
        if open {
            self.open_bot_chat(bot, session, None, window, cx);
        }
        let (client, computer) = self.bot_client(bot, session, cx);
        let composer = self.composer_on(session, client, computer, window, cx);
        composer.update(cx, |composer, cx| composer.queue_first(session, first.draft.clone(), first.files.clone(), cx));
    }

    /// Reads the open bot chat's import reminder from its owning computer and attaches the quiet
    /// 1-line bar above the composer if any Vault API key is still missing (draft 07).
    pub fn refresh_bot_chat_reminder(&mut self, cx: &mut Context<Self>) {
        let Some(chat) = &self.bot_chat else {
            self.bot_reminder_task = None;
            return;
        };
        let bot_id = chat.bot.clone();
        let view = chat.view.clone();
        let client = view.read(cx).client().clone();
        let computer_name = match &chat.computer {
            None => self.computer_asked().to_string(),
            Some(key) => self
                .computer_named(&chat.session, Some(key), cx)
                .unwrap_or_else(|| self.computer_asked().to_string()),
        };
        let client_for_apply = client.clone();
        let apply = move |this: &mut Workspace, read: kuvo_box::Result<Vec<kuvo_box::bot_import::Reminder>>, cx: &mut Context<Workspace>| {
            let Ok(reminders) = read else { return };
            let reminder = reminders
                .into_iter()
                .find(|r| r.bot == bot_id && r.items.iter().any(|n| !n.done() && n.kind == "key"));
            let bar = reminder.map(|reminder| {
                let ws_key = cx.entity().downgrade();
                let ws_dismiss = cx.entity().downgrade();
                let key_client = client_for_apply.clone();
                let key_computer = computer_name.clone();
                let dismiss_client = client_for_apply.clone();
                let dismiss_view = view.downgrade();
                let live = this.live;
                crate::conversation::ImportReminderBar {
                    reminder,
                    keys_usable: client_for_apply.bot_import_keys_usable(),
                    computer: computer_name.clone(),
                    on_key: std::rc::Rc::new(move |need, _, cx| {
                        let _ = ws_key.update(cx, |ws, cx| {
                            ws.open_chat_add_key(key_client.clone(), key_computer.clone(), need, cx);
                        });
                    }),
                    on_dismiss: std::rc::Rc::new(move |bot, _, cx| {
                        let _ = dismiss_view.update(cx, |view, cx| view.set_import_reminder(None, cx));
                        let dismiss_client = dismiss_client.clone();
                        let ws_dismiss = ws_dismiss.clone();
                        if !live {
                            let _ = dismiss_client.dismiss_bot_import_reminder(&bot);
                        } else {
                            let _ = ws_dismiss.update(cx, |ws, cx| {
                                ws.tasks.push(cx.spawn(async move |_, cx| {
                                    let _ = cx.background_executor().spawn(async move { dismiss_client.dismiss_bot_import_reminder(&bot) }).await;
                                }));
                            });
                        }
                    }),
                }
            });
            view.update(cx, |view, cx| view.set_import_reminder(bar, cx));
        };
        if !self.live {
            let read = client.bot_import_reminders();
            apply(self, read, cx);
            return;
        }
        let read_client = client.clone();
        self.bot_reminder_task = Some(cx.spawn(async move |this, cx| {
            let read = cx.background_executor().spawn(async move { read_client.bot_import_reminders() }).await;
            this.update(cx, |this, cx| apply(this, read, cx)).ok();
        }));
    }

    fn open_chat_add_key(
        &mut self,
        client: BoxClient,
        computer: String,
        need: kuvo_box::bot_import::Need,
        cx: &mut Context<Self>,
    ) {
        let live = self.live;
        let bots = if !need.bots.is_empty() {
            need.bots.clone()
        } else {
            self.bot_chat
                .as_ref()
                .and_then(|chat| self.bot_named_and_look(&chat.bot, cx))
                .into_iter()
                .collect()
        };
        let sheet = cx.new(|cx| crate::bot_import::AddKeySheet::new(client, live, computer, need.name, bots, cx));
        let sub = cx.subscribe(&sheet, |this: &mut Workspace, _, event: &crate::bot_import::AddKeyEvent, cx| {
            this.add_key = None;
            if matches!(event, crate::bot_import::AddKeyEvent::Saved) {
                this.refresh_bot_chat_reminder(cx);
                if let Some((page, ..)) = &this.bot_import {
                    page.update(cx, |page, cx| page.refresh_run(cx));
                }
            }
            cx.notify();
        });
        self.add_key = Some((sheet, sub));
        cx.notify();
    }

    fn bot_named_and_look(&self, bot_id: &str, cx: &App) -> Option<kuvo_box::bot_import::SharedBot> {
        let bots = self.area_view(Area::Bots)?.read(cx).bots();
        let Reading::Ready(said) = bots else { return None };
        if let Some(bot) = said.bots.iter().find(|b| b.id == bot_id) {
            return Some(kuvo_box::bot_import::SharedBot {
                id: Some(bot.id.clone()),
                name: bot.name.clone(),
                look: Some(bot.look.clone()),
            });
        }
        said.elsewhere.iter().find(|b| b.id == bot_id).map(|b| kuvo_box::bot_import::SharedBot {
            id: Some(b.id.clone()),
            name: b.name.clone().unwrap_or_else(|| bot_id.to_owned()),
            look: b.look.clone(),
        })
    }

    /// A bot's look, as the Bots list has it, on whichever computer it lives.
    pub(super) fn bot_look(&self, bot: &str, cx: &App) -> Option<kuvo_box::areas::Look> {
        self.bot_named_and_look(bot, cx)?.look
    }

    /// The inline Add Key sheet over bot chat, while open.
    pub fn add_key_sheet(&self) -> Option<&Entity<crate::bot_import::AddKeySheet>> {
        self.add_key.as_ref().map(|(sheet, _)| sheet)
    }

    /// The name a conversation's computer goes by (`key`: another of yours; none: this window's own
    /// box), as its model's chip says it: none for the window's own box where it's on this very
    /// computer ("here").
    pub(super) fn computer_named(&self, session: &str, key: Option<&str>, cx: &App) -> Option<String> {
        let Some(key) = key else {
            // (A window on another computer's box, before that box has said its name: never "here".)
            return (!self.client.here()).then(|| self.info.as_ref().map_or_else(|| "that computer".to_owned(), |info| info.name.clone()));
        };
        let bots = self.area_view(Area::Bots).map(|view| view.read(cx).bots());
        self.listing
            .computer_of(session)
            .filter(|on| on.id == key)
            .map(|on| on.name.clone())
            .or_else(|| match bots {
                Some(Reading::Ready(bots)) => bots.elsewhere.iter().find(|each| each.computer_key == key).map(|each| each.computer.clone()),
                _ => None,
            })
            .or_else(|| match &self.computers {
                Reading::Ready(computers) => computers.iter().find(|computer| computer.key == key).map(|computer| computer.name.clone()),
                _ => None,
            })
            // (Another computer's, not named yet: never "here".)
            .or_else(|| Some("that computer".to_owned()))
    }

    /// Each conversation's computer named again, as the box's name or its lists come: for its
    /// model's chip and the side chat of the one in view.
    pub(super) fn name_computers_again(&mut self, cx: &mut Context<Self>) {
        for (session, composer) in self.composers.iter().map(|(session, (composer, _))| (session.clone(), composer.clone())).collect::<Vec<_>>() {
            let key = composer.read(cx).session_on().map(str::to_owned);
            let named = self.computer_named(&session, key.as_deref(), cx);
            composer.update(cx, |composer, cx| composer.set_session_on(key, named, cx));
        }
        let view = self.bot_chat().map(|(_, view)| view).or_else(|| self.conversation());
        let on = view.and_then(|view| view.read(cx).composer().read(cx).session_on_name().map(str::to_owned));
        let key = view.and_then(|view| view.read(cx).composer().read(cx).session_on().map(str::to_owned));
        self.panel.update(cx, |panel, cx| panel.set_computer(key, on, cx));
    }

    /// The bot `bot` on another of your computers, as the box lists it.
    pub(super) fn elsewhere_bot(&self, bot: &str, cx: &App) -> Option<kuvo_box::bots::Elsewhere> {
        match self.area_view(Area::Bots)?.read(cx).bots() {
            Reading::Ready(bots) if !bots.bots.iter().any(|each| each.id == bot) => bots.elsewhere.iter().find(|each| each.id == bot && !each.unlisted).cloned(),
            _ => None,
        }
    }

    /// The box a bot's conversation goes to: its computer's, for a bot on another of yours.
    fn bot_client(&self, bot: &str, session: &str, cx: &App) -> (BoxClient, Option<String>) {
        if let Some(there) = self.elsewhere_bot(bot, cx) {
            return (self.client.peer_for_owner(&there.computer_key, &there.computer), Some(there.computer_key));
        }
        if matches!(self.area_view(Area::Bots).map(|view| view.read(cx).bots()), Some(Reading::Ready(bots)) if bots.bots.iter().any(|each| each.id == bot)) {
            return (self.client.clone(), None);
        }
        if let Some(on) = self.listing.computer_of(session) {
            return (self.client.peer_for_owner(&on.id, &on.name), Some(on.id.clone()));
        }
        if let Some(key) = self.started_on.get(session) {
            let name = match &self.computers {
                Reading::Ready(computers) => computers.iter().find(|computer| computer.key == *key).map(|computer| computer.name.as_str()),
                _ => None,
            };
            return (self.client.peer_for_owner(key, name.unwrap_or("That computer")), Some(key.clone()));
        }
        (self.client.clone(), None)
    }

    /// Whether the box's list says `bot` is gone: not here, not on another of your computers, and
    /// not one whose computer's first copy of its bots is still coming (not yet said). Before
    /// the list is read, nothing is gone.
    pub(super) fn bot_gone(&self, bot: &str, cx: &App) -> bool {
        let Some(view) = self.area_view(Area::Bots) else { return false };
        let Reading::Ready(bots) = view.read(cx).bots() else { return false };
        !bots.bots.iter().any(|each| each.id == bot)
            && !bots.elsewhere.iter().any(|each| each.id == bot && !each.unlisted)
            && !bots.held_unsaid
            && bots.pending_computers.is_empty()
    }

    /// The session the box lists as `bot`'s own conversation now.
    pub(super) fn bot_session(&self, bot: &str, cx: &App) -> Option<String> {
        match self.area_view(Area::Bots)?.read(cx).bots() {
            // (One whose making never finished has no chat to open: its page says so.)
            Reading::Ready(bots) => bots.bots.iter().find(|each| each.id == bot && !each.unfinished).map(|each| each.session.clone())
                .or_else(|| bots.elsewhere.iter().find(|each| each.id == bot && !each.unlisted && !each.unfinished && !each.session.is_empty()).map(|each| each.session.clone())),
            _ => None,
        }
    }

    // MARK: Chief

    /// Chief, your main bot, as the box names it (`primaryBot`).
    pub fn primary_bot(&self, cx: &App) -> Option<kuvo_box::bots::Primary> {
        match self.area_view(Area::Bots)?.read(cx).bots() {
            Reading::Ready(bots) => bots.primary.clone(),
            _ => None,
        }
    }

    /// Opens Chief's conversation (Bots' own, and ⇧⌘C); false where the box names none
    /// (yet), or it has no conversation to open.
    pub fn open_chief(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(primary) = self.primary_bot(cx) else { return false };
        let Some(session) = self.bot_session(&primary.bot, cx) else { return false };
        self.open_bot_chat(&primary.bot, &session, None, window, cx);
        true
    }

    /// Whether the window waits for Chief's conversation, to open on it. (A computer that can't be
    /// reached says so in its place.)
    pub(super) fn awaits_chief(&self) -> bool {
        self.chief_first && matches!(self.box_state, BoxState::Connected | BoxState::Connecting)
    }

    /// A window that hasn't been anywhere yet opens on Chief's conversation, before anything else
    /// is drawn. Where there's none to wait for, or it doesn't come, it's on Sessions' own view.
    /// `focused`: the landing composer has just been given the keyboard.
    pub(super) fn open_chief_first(&mut self, focused: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.chief_first {
            return;
        }
        let elsewhere = self.area != Area::Sessions || !self.is_landing();
        // (Where it opens isn't a step of yours, to go back from.)
        self.restoring_now = true;
        let opened = !elsewhere && self.open_chief(window, cx);
        self.restoring_now = false;
        let comes = match self.area_view(Area::Bots).map(|view| view.read(cx).bots()) {
            Some(Reading::Ready(bots)) => bots.primary_coming,
            Some(Reading::NotYet) => true,
            _ => false,
        };
        if elsewhere || opened || !comes {
            self.chief_first = false;
            self.chief_waits = None;
            return;
        }
        if focused {
            // (Its composer isn't on screen: nothing's typed into it unseen.)
            window.focus(&self.focus, cx);
        }
        if self.awaits_chief() && self.chief_waits.is_none() {
            self.chief_waits = Some(cx.spawn_in(window, async move |this, cx| {
                cx.background_executor().timer(CHIEF_WAITS).await;
                this.update_in(cx, |this, window, cx| this.stop_awaiting_chief(window, cx)).ok();
            }));
        }
    }

    /// Chief didn't come: Sessions' own view, with the keyboard in it.
    pub(super) fn stop_awaiting_chief(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.chief_first) && self.area == Area::Sessions && self.is_landing() {
            window.focus(&self.landing.focus_handle(cx), cx);
        }
        cx.notify();
    }

    /// The bot conversation kept for Bots, where it's Chief's: what its box says to draw around
    /// it (a checklist × put away here gone at once).
    fn show_chief_guide(&mut self, cx: &mut Context<Self>) {
        let Some(chat) = &self.bot_chat else { return };
        let (view, bot) = (chat.view.clone(), chat.bot.clone());
        let said = self.area_view(Area::Bots).and_then(|area| {
            let Reading::Ready(bots) = area.read(cx).bots() else { return None };
            bots.primary.clone().filter(|primary| primary.bot == bot).map(|primary| primary.guide)
        });
        let shown = said.map(|mut guide| {
            if self.chief_dismissed.contains(&bot) {
                guide.checklist = None;
            }
            let this = cx.entity().downgrade();
            crate::chief::Shown {
                guide,
                on_act: std::rc::Rc::new(move |act, window, cx| {
                    this.update(cx, |this, cx| this.chief_act(act, window, cx)).ok();
                }),
            }
        });
        view.update(cx, |view, cx| view.set_chief(shown, cx));
    }

    /// What's asked from around Chief's conversation.
    pub fn chief_act(&mut self, act: crate::chief::Act, window: &mut Window, cx: &mut Context<Self>) {
        use crate::chief::Act;
        match act {
            Act::SignIn { account, .. } => {
                // (On Chief's own computer, where it lives elsewhere.)
                let chiefs = self.primary_bot(cx).and_then(|primary| primary.guide.sign_in.and_then(|said| said.computer));
                self.show_setting(crate::settings::ACCOUNTS, window, cx);
                if let Some(settings) = self.area_view(Area::Settings).and_then(|view| view.read(cx).settings().cloned()) {
                    settings.update(cx, |settings, cx| settings.sign_in_to(&account, chiefs.as_deref(), cx));
                }
            }
            Act::MoreAgents => self.show_setting(crate::settings::ACCOUNTS, window, cx),
            Act::Starter(words) => {
                let Some(composer) = self.bot_chat().map(|(_, view)| view.read(cx).composer().clone()) else { return };
                composer.update(cx, |composer, cx| {
                    composer.restore(&words, &[], cx);
                    composer.send(cx);
                });
            }
            Act::Open(opens) => match opens.as_str() {
                "accounts" => self.show_setting(crate::settings::ACCOUNTS, window, cx),
                "session" => self.new_session(None, window, cx),
                "computer" => self.show_in_computers("add", window, cx),
                "bot" => {
                    self.restoring.bot = None;
                    self.in_bot_chat = false;
                    if let Some(view) = self.area_view(Area::Bots).cloned() {
                        view.update(cx, |view, cx| view.select(Some("new".into()), cx));
                    }
                    self.show_area(Area::Bots, window, cx);
                }
                // (One a newer box names: nowhere this app knows.)
                _ => {}
            },
            Act::Dismiss => self.dismiss_chief_checklist(cx),
        }
    }

    /// × on Chief's checklist: gone at once, and the box told once to put it away for good. Should
    /// the box not take it, it comes back.
    fn dismiss_chief_checklist(&mut self, cx: &mut Context<Self>) {
        let Some(primary) = self.primary_bot(cx) else { return };
        let bot = primary.bot;
        if !self.chief_dismissed.insert(bot.clone()) {
            return;
        }
        self.show_chief_guide(cx);
        let client = self.client.clone();
        let taken = |this: &mut Workspace, bot: &str, taken: bool, cx: &mut Context<Workspace>| {
            if !taken {
                this.chief_dismissed.remove(bot);
                this.show_chief_guide(cx);
            }
        };
        if !self.live {
            let done = client.dismiss_onboarding(&bot).is_ok();
            taken(self, &bot, done, cx);
            return;
        }
        self.tasks.push(cx.spawn(async move |this, cx| {
            let asked = bot.clone();
            let done = cx.background_executor().spawn(async move { client.dismiss_onboarding(&asked).is_ok() }).await;
            this.update(cx, |this, cx| taken(this, &bot, done, cx)).ok();
        }));
    }

    /// ⌃1: Bots opens on Chief's conversation, unless you were last at another
    /// of its places (a bot, a group chat, New Bot), which opens again. (Back, Forward and a move
    /// go to Bots as they say, never to Chief.)
    pub fn show_bots(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let unpicked = !self.in_bot_chat && self.area_view(Area::Bots).is_some_and(|view| view.read(cx).selected().is_none());
        if unpicked && self.open_chief(window, cx) {
            return;
        }
        self.show_area(Area::Bots, window, cx);
        // (Read as it came on screen, Chief opens now; still on its way, once it's read.)
        if unpicked && !self.open_chief(window, cx) {
            self.chief_when_listed = !self.bots_read(cx);
        }
    }

    /// ⇧⌘C: Chief's conversation, from anywhere.
    pub fn show_chief(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.open_chief(window, cx) {
            return;
        }
        self.show_area(Area::Bots, window, cx);
        if !self.open_chief(window, cx) {
            self.chief_when_listed = !self.bots_read(cx);
        }
    }

    /// Whether the box's bots have been read.
    pub(super) fn bots_read(&self, cx: &App) -> bool {
        self.area_view(Area::Bots).is_some_and(|view| matches!(view.read(cx).bots(), Reading::Ready(_)))
    }

    /// The box's bots were read again: follow a bot's new session or newly reported owner.
    pub(super) fn bots_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.wire_open_workers(cx);
        self.prune_session_popover(cx);
        self.show_chief_guide(cx);
        if self.chief_when_listed && self.bots_read(cx) {
            // (Read: Chief named or not, the wait is over.)
            self.chief_when_listed = false;
            let still = self.area == Area::Bots && self.bot_chat().is_none()
                && self.area_view(Area::Bots).is_some_and(|view| view.read(cx).selected().is_none());
            if still && self.open_chief(window, cx) {
                return;
            }
        }
        self.restore_bot(window, cx);
        self.name_computers_again(cx);
        let Some(chat) = self.newest_bot_chat() else { return };
        let (bot, session) = (chat.bot.clone(), chat.session.clone());
        let owner = self.elsewhere_bot(&bot, cx).map(|there| there.computer_key);
        let owner_changed = chat.computer != owner;
        match self.bot_session(&bot, cx) {
            Some(now) if now != session || owner_changed => {
                if self.bot_chat().is_some() {
                    self.open_bot_chat(&bot, &now, None, window, cx);
                } else {
                    // (Not on screen: made again the next time it's opened.)
                    self.moved_chat = None;
                    self.bot_chat = None;
                }
            }
            _ => {}
        }
    }

    /// Whose conversation it is, and where it runs. One opened as a bot's own (`bots`) is one
    /// before the bots are read too, and stays the one it was while they can't be.
    pub(super) fn wire_worker(&self, view: &Entity<ConversationView>, session: &str, bots: bool, cx: &mut Context<Self>) {
        let (listed, read) = match self.area_view(Area::Bots).map(|area| area.read(cx).bots()) {
            Some(Reading::Ready(bots)) => {
                let here = bots.bots.iter().find(|bot| bot.session == session).map(|bot| Whose { look: Some(bot.look.clone()), name: bot.name.clone(), job: bot.job.clone() });
                let there = || bots.elsewhere.iter().find(|bot| bot.session == session).map(|bot| Whose { look: bot.look.clone(), name: bot.name.clone().unwrap_or_default(), job: bot.job.clone() });
                (here.or_else(there), true)
            }
            _ => (None, false),
        };
        let bot = listed.or_else(|| (bots || !read).then(|| view.read(cx).whose().cloned()).flatten()).or_else(|| bots.then(Whose::default));
        let computer = self.info.as_ref().map(|info| info.name.clone()).unwrap_or_else(|| self.box_name().into());
        let place = self.computer_named(session, view.read(cx).computer(), cx).unwrap_or(computer);
        let made = self.area_view(Area::Bots).and_then(|area| match area.read(cx).bots() {
            Reading::Ready(bots) => Some(bots.bots.iter().filter(|bot| !bot.unfinished).map(|bot| (bot.id.clone(), bot.first.clone()))
                .chain(bots.elsewhere.iter().filter(|bot| !bot.unlisted && !bot.unfinished && !bot.session.is_empty()).map(|bot| (bot.id.clone(), bot.first.clone()))).collect()),
            _ => None,
        });
        view.update(cx, |view, cx| {
            view.set_worker(bot, Some(place), cx);
            if let Some(made) = made { view.set_made_bots(made, cx); }
        });
    }

    /// Whose the conversations in view are, as the bots were last read.
    fn wire_open_workers(&self, cx: &mut Context<Self>) {
        if let Open::Conversation { view, session } = &self.open {
            self.wire_worker(view, session, false, cx);
        }
        if let Some(chat) = &self.bot_chat {
            self.wire_worker(&chat.view, &chat.session, true, cx);
        }
    }

    pub(super) fn tick_wake_labels(&self, cx: &mut Context<Self>) {
        // The update's header turns still at the box's moment: draw it again once that has come.
        if let Some(waiting) = self.fleet_header().and_then(|summary| summary.waiting.as_ref()) {
            let (now, still) = (time::now_ms(), waiting.still as f64);
            if now >= still && now - 30_000. < still {
                cx.notify();
            }
        }
        if self.area == Area::Bots && let Some(area) = self.area_view(Area::Bots) {
            area.update(cx, |_, cx| cx.notify());
        }
    }

    /// The conversation opened last, on screen already or still being read from the computer its
    /// bot moved to.
    fn newest_bot_chat(&self) -> Option<&BotChat> {
        self.moved_chat.as_ref().map(|moved| &moved.chat).or(self.bot_chat.as_ref())
    }

    /// Shows `chat`; one on screen whose bot just moved stays as it is until `chat` was read.
    fn show_or_await(&mut self, chat: BotChat, window: &mut Window, cx: &mut Context<Self>) {
        self.moved_chat = None;
        let before = self.bot_chat.as_ref().filter(|before| {
            before.session == chat.session && before.computer != chat.computer && before.view.read(cx).is_read()
        });
        let Some(before) = before.filter(|_| !chat.view.read(cx).has_answered()) else {
            self.bot_chat = Some(chat);
            return;
        };
        before.view.clone().update(cx, |view, _| view.stay_as_shown());
        let came = cx.observe_in(&chat.view, window, |this, view, _, cx| {
            if view.read(cx).has_answered() {
                let read = this.bot_chat.as_ref().and_then(|before| before.view.read(cx).read_at());
                this.moved_chat_came();
                if let Some(read) = read {
                    view.update(cx, |view, cx| view.read_from(&read, cx));
                }
                this.show_chief_guide(cx);
                this.refresh_bot_chat_reminder(cx);
                this.place_panel(cx);
                cx.notify();
            }
        });
        self.moved_chat = Some(MovedChat { chat, _came: came });
    }

    fn moved_chat_came(&mut self) {
        if let Some(moved) = self.moved_chat.take() {
            self.bot_chat = Some(moved.chat);
        }
    }

    /// From a bot's conversation back to its page.
    pub fn close_bot_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(bot) = self.bot_chat().map(|(bot, _)| bot.to_owned()) else { return };
        self.restoring.bot = None;
        self.in_bot_chat = false;
        let key = if self.elsewhere_bot(&bot, cx).is_some() { format!("elsewhere:{bot}") } else { format!("bot:{bot}") };
        if let Some(page) = self.area_view(Area::Bots).and_then(|area| area.read(cx).page().cloned()) {
            page.update(cx, |page, cx| page.read(cx));
        }
        self.record(Nav::Area(Area::Bots, Some(key)), cx);
        self.show_composer_on_screen(cx);
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// The face of the bot whose conversation shows, for the title bar beside its name (still
    /// while it moves).
    pub fn bot_chat_face(&self, cx: &App) -> Option<AnyElement> {
        let (bot, _) = self.bot_chat()?;
        let target = kuvo_box::moves::Target::new(kuvo_box::moves::Kind::Bot, bot);
        let moving = self.moves.read(cx).row_status_words(&target).is_some();
        let Reading::Ready(bots) = self.area_view(Area::Bots)?.read(cx).bots() else { return None };
        let look = match bots.bots.iter().find(|each| each.id == bot) {
            Some(here) => here.look.clone(),
            None => bots.elsewhere.iter().find(|each| each.id == bot)?.look.clone()?,
        };
        Some(if moving { crate::bot_face::still_bot_face(bot, &look, px(22.)) } else { areas::bot_face(bot, &look, px(22.)) })
    }

    /// A bot's conversation in Bots, under the title bar, which says whose it is (as Sessions has
    /// it: one header).
    pub(super) fn bot_chat_view(&self, chat: &Entity<ConversationView>) -> AnyElement {
        div().debug_selector(|| "bot-chat".into()).size_full().flex().flex_col().child(div().flex_1().min_h_0().child(super::render::kept_view(chat))).into_any_element()
    }

    /// Bring Your Bots Over on the computer `computer` names (none: the window's): a page in Bots
    /// previewing the apps it found (or resuming the box's active / unseen run). Offered only where
    /// that computer brings bots over (`bots.import`).
    pub fn import_bots(&mut self, computer: Option<String>, preview: Option<(String, Option<String>)>, cx: &mut Context<Self>) {
        if self.bot_import.as_ref().is_some_and(|(.., on)| *on == computer) {
            let already_shown = self.import_page_shown(cx).is_some();
            if let Some((page, ..)) = &self.bot_import {
                page.update(cx, |page, cx| {
                    if already_shown {
                        page.shown(cx);
                    } else {
                        page.open_fresh(cx);
                    }
                });
            }
            self.show_import_page(cx);
            return;
        }
        let (client, name) = match &computer {
            None => (self.client.clone(), self.computer_asked().to_string()),
            Some(key) => match self.area_view(Area::Settings).and_then(|view| view.read(cx).settings()?.read(cx).computer_client(key)) {
                Some(found) => found,
                // (Runs on names a computer by its key too.)
                None => match self.client.peer(key) {
                    Some(client) => {
                        let name = match &self.computers {
                            Reading::Ready(computers) => computers.iter().find(|computer| computer.key == *key).map(|computer| computer.name.clone()),
                            _ => None,
                        };
                        (client, name.unwrap_or_else(|| key.clone()))
                    }
                    None => return,
                },
            },
        };
        if computer.is_none() && !client.imports_bots() {
            return;
        }
        let live = self.live;
        let first = preview.map(|(source, path)| kuvo_box::bot_import::Asked { source, path });
        let page = cx.new(|cx| crate::bot_import::BotImport::new(client, live, name, first, cx));
        let events = cx.subscribe(&page, |this: &mut Self, _, event: &crate::bot_import::ImportEvent, cx| this.bot_import_said(event.clone(), cx));
        self.bot_import = Some((page, events, computer));
        self.show_import_page(cx);
    }

    /// Bots, at Bring Your Bots Over.
    fn show_import_page(&mut self, cx: &mut Context<Self>) {
        let (this, handle) = (cx.entity().downgrade(), self.window_handle);
        App::defer(cx, move |cx| {
            handle
                .update(cx, |_, window, cx| {
                    this.update(cx, |this, cx| {
                        this.in_bot_chat = false;
                        if let Some(view) = this.area_view(Area::Bots).cloned() {
                            view.update(cx, |view, cx| view.select(Some(IMPORT_PAGE.into()), cx));
                        }
                        this.show_area(Area::Bots, window, cx);
                        if let Some((page, ..)) = &this.bot_import {
                            page.update(cx, |page, cx| page.shown(cx));
                        }
                    })
                })
                .ok();
        });
        cx.notify();
    }

    /// Bring Your Bots Over, while it's open.
    pub fn bot_import(&self) -> Option<&Entity<crate::bot_import::BotImport>> {
        self.bot_import.as_ref().map(|(page, ..)| page)
    }

    /// Bring Your Bots Over, where it's what shows in Bots.
    pub(super) fn import_page_shown(&self, cx: &App) -> Option<&Entity<crate::bot_import::BotImport>> {
        let shown = self.area == Area::Bots && self.bot_chat().is_none() && self.area_view(Area::Bots).is_some_and(|view| view.read(cx).selected() == Some(IMPORT_PAGE));
        self.bot_import().filter(|_| shown)
    }

    fn bot_import_said(&mut self, event: crate::bot_import::ImportEvent, cx: &mut Context<Self>) {
        // (What it brought over is in the bots list read again.)
        if let Some(bots) = self.area_view(Area::Bots).cloned() {
            bots.update(cx, |view, cx| view.shown(cx));
        }
        let Some((.., computer)) = self.bot_import.take() else { return };
        // (In the window, once this is done.)
        let (this, handle) = (cx.entity().downgrade(), self.window_handle);
        App::defer(cx, move |cx| {
            handle.update(cx, |_, window, cx| this.update(cx, |this, cx| this.after_import(event, computer, window, cx))).ok();
        });
        cx.notify();
    }

    fn after_import(&mut self, event: crate::bot_import::ImportEvent, computer: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        use crate::bot_import::ImportEvent;
        match event {
            ImportEvent::Close => {
                if let Some(view) = self.area_view(Area::Bots).cloned().filter(|view| view.read(cx).selected() == Some(IMPORT_PAGE)) {
                    self.back_from_page(&view, window, cx);
                }
            }
            ImportEvent::OpenBot { bot, session } => {
                let resolved = session.or_else(|| self.bot_session(&bot, cx));
                if let Some(session) = resolved {
                    self.open_bot_chat(&bot, &session, None, window, cx);
                } else if computer.is_none() {
                    self.show_bot_page(&bot, window, cx);
                } else {
                    self.in_bot_chat = false;
                    if let Some(view) = self.area_view(Area::Bots).cloned() {
                        view.update(cx, |view, cx| view.select(Some(format!("elsewhere:{bot}")), cx));
                    }
                    self.show_area(Area::Bots, window, cx);
                }
            }
        }
        // The import page was dropped. Neither Back from an imported bot nor
        // Forward after closing can show it again.
        let import = Nav::Area(Area::Bots, Some(IMPORT_PAGE.into()));
        self.at -= self.history[..self.at].iter().filter(|step| step.nav == import).count();
        self.history.retain(|step| step.nav != import);
    }

    /// A bot's page in Bots (its settings, where its reminder shows), not its conversation.
    pub fn show_bot_page(&mut self, bot: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.in_bot_chat = false;
        if let Some(view) = self.area_view(Area::Bots).cloned() {
            let key = if self.elsewhere_bot(bot, cx).is_some() { format!("elsewhere:{bot}") } else { format!("bot:{bot}") };
            view.update(cx, |view, cx| view.select(Some(key), cx));
        }
        self.show_area(Area::Bots, window, cx);
    }

    /// "Bot Settings" in its row's menu.
    pub(super) fn open_bot_settings(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.area_view(Area::Bots).cloned() else { return };
        let Some((_, bot)) = key.split_once(':') else { return };
        self.show_bot_page(bot, window, cx);
        if let Some(page) = view.read(cx).page().cloned() {
            page.update(cx, |page, cx| page.show_settings(cx));
        }
    }

    /// The + menu's New Bot and New Group Chat.
    pub(super) fn open_in_bots(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.area_view(Area::Bots).cloned() else { return };
        // (Not `show_area`: what was open there last isn't on the way, for Back either.)
        if self.area() != Area::Bots {
            self.switch_area(Area::Bots, window, cx);
            window.focus(&self.focus, cx);
            view.update(cx, |view, cx| view.shown(cx));
        }
        view.update(cx, |view, cx| view.pick(key.to_owned(), cx));
    }

    /// The pinned bot or group chat in place `at` from the start.
    pub(super) fn open_pin(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.area_view(Area::Bots).cloned() else { return };
        if let Some(key) = view.read(cx).pinned_key(at, cx) {
            self.open_in_bots(&key, window, cx);
        }
    }
}
