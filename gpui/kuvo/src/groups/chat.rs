//! One group chat's conversation: its messages in the app's chat list, each bot's marked by who
//! wrote it (its still face and name, a wrap-up or a report said so), yours in your bubble, the
//! chat's own notes and meetings as quiet lines; who's talking and what they're doing at the end;
//! and the composer, whose "@" offers the chat's bots. Everything is the box's (`kuvo/groups/<id>`,
//! followed): the app draws it, and sends what you write, Stop and Keep Going to its routes.
//!
//! Its messages are drawn as a session's are (`entries::message_body`): your words as your
//! bubble, a bot's steps and words as an agent's. One selection runs over all of them.

use std::collections::HashSet;
use std::rc::Rc;

use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable, InteractiveElement, IntoElement, ParentElement, Render,
    SharedString, StatefulInteractiveElement, Styled, Subscription, Task, Window, div, prelude::FluentBuilder as _, px,
};
use kuvo_box::BoxClient;
use kuvo_box::areas::{Bot, Look};
use kuvo_box::asks::Asks;
use kuvo_box::follow::{Follow, Followed};
use kuvo_box::groups::{Activity, Chat, Group, GroupMessage, GroupTask};
use kuvo_box::messages::{Content, Message, Step, Time, UserMessage};
use kuvo_box::parts::Parts;
use kuvo_ui::{
    ActiveTheme, Button, ButtonSize, Icon, IconName, IconSize, LineWords, ListRow, RowSpacing, StyledType, TypeSize, Worker, WorkingLine,
    bot::{Look as Gaze, Shape},
    chat_list::{ChatListState, chat_list},
    row::{CardCorners as _, card_piece},
    menu::{Menu, MenuEntry},
    selection::{self, SelectionState},
    small::spinner,
    theme::space,
};

use crate::areas::bot_face;
use crate::ask_card::AskCard;
use crate::composer::{Composer, ComposerEvent};
use crate::entries::{self, COLUMN, Fold};

/// How far a bot's words sit in from its face, so its messages line up under its name.
const INDENT: f32 = 34.;

/// What the chat asks of the window around it.
#[derive(Clone, Debug, PartialEq)]
pub enum ChatEvent {
    /// Open a bot's own conversation.
    BotChat { bot: String, session: String },
    /// The chat changed (read, written to): the list is to be read again.
    Changed,
}

/// Who wrote a bot's message, as the box's lists say it: one of the chat's bots, a bot of the
/// box's that has left the chat, or one that's gone (none lists it).
#[derive(Clone, Debug, PartialEq)]
pub enum Author {
    Member { id: String, name: String, look: Option<Look>, session: Option<String> },
    Left { name: String, look: Look },
    Gone,
}

/// One row of the chat.
#[derive(Clone, Debug, PartialEq)]
pub enum Row {
    /// A message, and how a session's conversation draws it.
    Message { said: Box<GroupMessage>, drawn: Box<Message> },
    /// Who's talking, and what they're doing.
    Talking,
}

impl Row {
    fn reference_text(&self) -> Vec<&str> {
        match self {
            Row::Message { drawn, .. } => crate::queue::chat_references::message_text(drawn),
            Row::Talking => Vec::new(),
        }
    }

    pub fn key(&self) -> &str {
        match self {
            Row::Message { said, .. } => &said.id,
            Row::Talking => "talking",
        }
    }
}

/// One of the chat's bots asking you in the chat's turns: the same card as in its own conversation,
/// fed only what its computer says this chat's turns ask, and answered there.
struct Asking {
    bot: String,
    card: Entity<AskCard>,
    _follow: Option<Follow<Followed<Asks>>>,
    _task: Option<Task<()>>,
}

pub struct GroupChatView {
    client: BoxClient,
    /// What its bots ask you in its turns, each bot's followed while it's on screen.
    asking: Vec<Asking>,
    chat_references: crate::queue::chat_references::ChatReferences,
    live: bool,
    id: String,
    /// The chat as the box lists it (its name, purpose, bots), and the box's bots (who a bot that
    /// left the chat was).
    group: Option<Group>,
    bots: Vec<Bot>,
    read: bool,
    problem: Option<String>,
    chat: Chat,
    messages: Vec<GroupMessage>,
    rows: Vec<Row>,
    list: ChatListState,
    open: HashSet<Fold>,
    selection: SelectionState,
    transcript: FocusHandle,
    focus: FocusHandle,
    composer: Entity<Composer>,
    /// Quote over a selection, and its reply box.
    quoting: crate::quote_reply::Quoting,
    /// Whether it's on screen: only then is what's in it marked read.
    shown: bool,
    /// The last message there was when it was last marked read.
    viewed: Option<Option<String>>,
    /// Why Keep Going or handing out the work didn't go, until the next change.
    act_failed: Option<String>,
    follow: Option<Rc<Follow<Followed<Chat>>>>,
    follow_task: Option<Task<()>>,
    beside: crate::ask_card::Beside,
    /// What the chat itself asks: its split of the work.
    split: Entity<AskCard>,
    /// Which of its own and its bots' asks shows.
    several: crate::ask_card::Several,
    tasks: Vec<Task<()>>,
    _composer: Subscription,
}

impl EventEmitter<ChatEvent> for GroupChatView {}

impl Focusable for GroupChatView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.composer.focus_handle(cx)
    }
}

impl GroupChatView {
    /// Chat `id` of `client`'s box. `live`: follow it there (the app); else it's read at once as
    /// it opens and after each change (tests and shots).
    pub fn new(client: BoxClient, id: String, group: Option<Group>, live: bool, cx: &mut Context<Self>) -> GroupChatView {
        let name = group.as_ref().map(|group| group.name.clone()).unwrap_or_default();
        let composer = cx.new(|cx| Composer::for_group(client.clone(), id.clone(), &name, live, cx));
        // (Its notices are said with the chat's, in one slot: #5103.)
        composer.update(cx, |composer, cx| composer.set_docked(true, cx));
        if let Some(group) = &group {
            let members = group.members.clone();
            composer.update(cx, |composer, cx| composer.set_members(members, cx));
        }
        let subscription = cx.subscribe(&composer, |this: &mut GroupChatView, _, event: &ComposerEvent, cx| {
            if matches!(event, ComposerEvent::Submitted) {
                this.list.jump_to_latest();
                cx.notify();
            } else if matches!(event, ComposerEvent::Wrote) {
                this.act_failed = None;
                this.refresh(cx);
            }
        });
        let split = cx.new(|cx| AskCard::new(client.clone(), id.clone(), None, cx).beside("group-ask-split").of_chat(id.clone()));
        let mut view = GroupChatView {
            client: client.clone(),
            asking: Vec::new(),
            chat_references: Default::default(),
            live,
            id: id.clone(),
            group,
            bots: Vec::new(),
            read: false,
            problem: None,
            chat: Chat::default(),
            messages: Vec::new(),
            rows: Vec::new(),
            list: ChatListState::new(0, cx),
            open: HashSet::new(),
            selection: SelectionState::new(),
            transcript: cx.focus_handle(),
            focus: cx.focus_handle(),
            composer,
            quoting: Default::default(),
            shown: false,
            viewed: None,
            act_failed: None,
            follow: None,
            follow_task: None,
            beside: Default::default(),
            split,
            several: Default::default(),
            tasks: Vec::new(),
            _composer: subscription,
        };
        // (The app follows it while it's on screen: `set_shown`.)
        if !live {
            view.refresh(cx);
            view.follow_asks(cx);
        }
        view
    }

    fn retry_chat(&mut self, cx: &mut Context<Self>) {
        self.problem = None;
        if self.live {
            self.follow_task = None;
            self.follow = None;
            self.follow(cx);
            cx.notify();
        } else {
            self.refresh(cx);
        }
    }

    /// Follows the chat on its box, as it comes on screen.
    fn follow(&mut self, cx: &mut Context<Self>) {
        if !self.live || self.follow.is_some() {
            return;
        }
        let follow = Rc::new(self.client.follow_group(&self.id));
        let updates = follow.updates().clone();
        self.follow = Some(follow);
        self.follow_task = Some(cx.spawn(async move |this, cx| {
            while let Ok(update) = updates.recv().await {
                if this.update(cx, |this, cx| this.take(update, cx)).is_err() {
                    break;
                }
            }
        }));
    }

    /// Follows what each of its bots asks you in its turns, on the bot's own computer (through this
    /// one's box, as its conversation is), answered there: none until the chat's bots are known.
    fn follow_asks(&mut self, cx: &mut Context<Self>) {
        let Some(group) = self.group.clone().filter(|_| self.asking.is_empty()) else { return };
        for member in group.members.iter().filter(|member| !member.session.is_empty()) {
            // A bot on another computer: asked through this one's box, and answered on its own
            // computer, reached by its key (one that's away says so when an answer can't go).
            let owner = member.key.as_deref();
            let answers = match owner {
                Some(key) => self.client.peer_for_owner(key, member.computer.as_deref().unwrap_or(key)),
                None if member.computer.is_some() => continue, // Waiting for the bot list to name the key.
                None => self.client.clone(),
            };
            let card = cx.new(|cx| AskCard::new(answers.clone(), member.session.clone(), owner, cx).beside(format!("group-ask-{}", member.id)));
            let computer = member.computer.clone();
            card.update(cx, |card, cx| card.on_computer(computer, None, cx));
            let (follow, task) = if self.live {
                let follow = match owner {
                    Some(key) => self.client.follow_peer_asks(&member.session, key),
                    None => self.client.follow_asks(&member.session),
                };
                let (updates, chat, shown) = (follow.updates().clone(), self.id.clone(), card.clone());
                let task = cx.spawn(async move |this, cx| {
                    while let Ok(update) = updates.recv().await {
                        // (What couldn't be read leaves what was shown: its conversation says why.)
                        let Followed::Now(asks) = update else { continue };
                        let taken = this.update(cx, |_, cx| {
                            shown.update(cx, |card, cx| card.take_for(asks, Some(&chat), cx));
                            cx.notify();
                        });
                        if taken.is_err() {
                            break;
                        }
                    }
                });
                (Some(follow), Some(task))
            } else {
                // (Tests and shots: read once, as the chat is.)
                if let Ok(asks) = answers.asks(&member.session) {
                    let chat = self.id.clone();
                    card.update(cx, |card, cx| card.take_for(asks, Some(&chat), cx));
                }
                (None, None)
            };
            self.asking.push(Asking { bot: member.id.clone(), card, _follow: follow, _task: task });
        }
    }

    /// The bots asking you now, each with its card, in the chat's order.
    pub fn asking_cards(&self, cx: &App) -> Vec<(String, Entity<AskCard>)> {
        self.asking.iter().filter(|asking| asking.card.read(cx).is_asking()).map(|asking| (asking.bot.clone(), asking.card.clone())).collect()
    }

    fn cards(&self) -> Vec<Entity<AskCard>> {
        self.asking.iter().map(|asking| asking.card.clone()).chain([self.split.clone()]).collect()
    }

    fn look_of(&self, bot: &str) -> Option<Look> {
        match self.author(bot) {
            Author::Member { look, .. } => look,
            Author::Left { look, .. } => Some(look),
            Author::Gone => None,
        }
    }

    /// What it and its bots ask you, over the composer: one card, with the face and name of whoever asks
    /// and the way to the others.
    fn asks_over(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let cards = self.cards();
        let view = cx.entity().downgrade();
        let shown = self.several.current(&cards, move |index, cx| {
            view.update(cx, |this, cx| {
                this.several.show(index);
                cx.notify();
            }).ok();
        }, cx)?;
        let bot = match self.asking.iter().find(|asking| asking.card == shown) {
            Some(asking) => asking.bot.clone(),
            None => {
                let looks: std::collections::HashMap<_, _> = self.chat.messages.iter().flatten().chain(&self.messages).flat_map(|said| &said.tasks).map(|task| task.bot.clone()).map(|bot| {
                    let look = self.look_of(&bot);
                    (bot, look)
                }).collect();
                shown.update(cx, |card, _| card.set_faces(move |bot, size, _| looks.get(bot).map(|look| face(bot, look.as_ref(), size).into_any_element())));
                // (Its box says who leads.)
                self.split.read(cx).shown()?.shown().from?.bot?
            }
        };
        let (name, look) = match self.author(&bot) {
            Author::Member { name, look, .. } => (name, look),
            Author::Left { name, look } => (name, Some(look)),
            Author::Gone => ("A bot".into(), None),
        };
        let selector = format!("group-ask-{bot}");
        shown.update(cx, |card, _| card.set_asker(Some(crate::ask_card::Asker { name: Some(name.into()), face: Some(std::rc::Rc::new(move |size| face(&bot, look.as_ref(), size).into_any_element())) })));
        Some(div().debug_selector(move || selector).min_h_0().flex().flex_col().child(crate::ask_card::over(&shown, cx)?).into_any_element())
    }

    /// Lets it go, off screen: it's followed again as it comes back.
    fn unfollow(&mut self) {
        if let Some(follow) = self.follow.take() {
            follow.stop();
        }
        self.follow_task = None;
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn composer(&self) -> &Entity<Composer> {
        &self.composer
    }

    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    /// Its messages' list, scrolled as it's drawn.
    pub fn list(&self) -> &ChatListState {
        &self.list
    }

    pub fn chat(&self) -> &Chat {
        &self.chat
    }

    pub fn group(&self) -> Option<&Group> {
        self.group.as_ref()
    }

    pub fn problem(&self) -> Option<&str> {
        self.problem.as_deref()
    }

    /// The chat as the box lists it now, and the box's bots.
    pub fn set_listed(&mut self, group: Option<Group>, bots: Vec<Bot>, cx: &mut Context<Self>) {
        if let Some(group) = &group {
            let (name, members) = (group.name.clone(), group.members.clone());
            self.composer.update(cx, |composer, cx| {
                composer.set_group_name(&name, cx);
                composer.set_members(members, cx);
            });
        }
        // Who wrote each message is drawn from these: every row again where any of them changed,
        // the reader kept where they are.
        // Not read yet (it couldn't be): asked again now it's listed (the app's follow retries).
        if !self.live && !self.read {
            let read = match self.client.group_chat(&self.id) {
                Ok(chat) => Followed::Now(chat),
                Err(error) => Followed::Failed(error),
            };
            self.take(read, cx);
        }
        let redraw = authors(self.group.as_ref(), &self.bots) != authors(group.as_ref(), &bots);
        let sessions = |group: Option<&Group>| group.map(|group| group.members.iter().map(|member| (member.session.clone(), member.key.clone(), member.computer.clone())).collect::<Vec<_>>());
        let refollow = sessions(self.group.as_ref()) != sessions(group.as_ref());
        self.group = group;
        self.bots = bots;
        // (Its bots changed, or became known: what each asks is followed again.)
        if refollow && (self.shown || !self.live) {
            self.asking.clear();
            self.follow_asks(cx);
        }
        if redraw {
            for ix in 0..self.rows.len() {
                self.list.changed(ix);
            }
        }
        cx.notify();
    }

    /// Whether it's on screen: what's in it is marked read only then.
    pub fn set_shown(&mut self, shown: bool, cx: &mut Context<Self>) {
        if self.shown == shown {
            return;
        }
        self.shown = shown;
        self.composer.update(cx, |composer, cx| composer.set_shown(shown, cx));
        if shown {
            self.follow(cx);
            self.follow_asks(cx);
            self.mark_viewed(cx);
        } else {
            self.unfollow();
            self.asking.clear();
        }
    }

    pub fn is_shown(&self) -> bool {
        self.shown
    }

    /// Reads it again at once (tests and shots; the app follows it).
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.live {
            // (Its follow says what changed in it; the list of chats is read again.)
            cx.emit(ChatEvent::Changed);
            return;
        }
        let read = match self.client.group_chat(&self.id) {
            Ok(chat) => Followed::Now(chat),
            Err(error) => Followed::Failed(error),
        };
        self.take(read, cx);
        cx.emit(ChatEvent::Changed);
    }

    /// What the box says of it now.
    pub fn take(&mut self, update: Followed<Chat>, cx: &mut Context<Self>) {
        match update {
            Followed::Now(chat) => {
                self.problem = None;
                self.read = true;
                // A line whose messages are as they were leaves them out: those shown stay.
                if let Some(messages) = &chat.messages {
                    self.messages = messages.clone();
                }
                self.chat = chat;
                let asks = Asks { asks: self.chat.asks.clone(), unreadable: None, undos: Vec::new() };
                self.split.update(cx, |card, cx| card.take(asks, cx));
                self.composer.update(cx, |composer, cx| composer.set_running(self.chat.discussing, cx));
                self.show_rows();
                self.mark_viewed(cx);
            }
            Followed::Failed(error) => self.problem = Some(kuvo_box::accounts::said(&error)),
        }
        cx.notify();
    }

    /// The rows for what's said now, the list kept where the reader is: new ones added at the
    /// end (followed while the reader's at the bottom), changed ones measured again.
    fn show_rows(&mut self) {
        let mut rows: Vec<Row> = self.messages.iter().map(|said| Row::Message { drawn: Box::new(drawn(said)), said: Box::new(said.clone()) }).collect();
        if self.chat.speaking.is_some() {
            rows.push(Row::Talking);
        }
        let old = std::mem::replace(&mut self.rows, rows);
        self.selection.set_rows(self.rows.iter().map(Row::key));
        self.list.sync_rows(&old, &self.rows, Row::key, |before, after| old[before] != self.rows[after]);
    }

    /// Says it's been read, once for each message come while it's on screen.
    fn mark_viewed(&mut self, cx: &mut Context<Self>) {
        let unread = self.group.as_ref().is_some_and(|group| group.unread);
        let last = self.messages.last().map(|message| message.id.clone());
        if !self.shown || !self.read || (self.viewed.as_ref() == Some(&last) && !unread) {
            return;
        }
        self.viewed = Some(last);
        let (client, id) = (self.client.clone(), self.id.clone());
        if !self.live {
            let _ = client.group_viewed(&id);
            if unread {
                cx.emit(ChatEvent::Changed);
            }
            return;
        }
        let task = cx.background_executor().spawn(async move { client.group_viewed(&id) });
        self.tasks.retain(|task| !task.is_ready());
        self.tasks.push(cx.spawn(async move |this, cx| {
            if task.await.is_ok() && unread {
                this.update(cx, |_, cx| cx.emit(ChatEvent::Changed)).ok();
            }
        }));
    }

    /// Runs `work` against the box, then reads the chat again (or says why it didn't go).
    fn act(&mut self, cx: &mut Context<Self>, work: impl FnOnce(&BoxClient, &str) -> kuvo_box::Result<()> + Send + 'static) {
        let (client, id) = (self.client.clone(), self.id.clone());
        if !self.live {
            let result = work(&client, &id);
            self.acted(result, cx);
            return;
        }
        let task = cx.background_executor().spawn(async move { work(&client, &id) });
        self.tasks.retain(|task| !task.is_ready());
        self.tasks.push(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| this.acted(result, cx)).ok();
        }));
    }

    fn acted(&mut self, result: kuvo_box::Result<()>, cx: &mut Context<Self>) {
        match result {
            Ok(()) => {
                self.act_failed = None;
                self.refresh(cx);
            }
            Err(error) => self.act_failed = Some(kuvo_box::accounts::said(&error)),
        }
        cx.notify();
    }

    pub fn keep_going(&mut self, cx: &mut Context<Self>) {
        self.act(cx, |client, id| client.keep_going(id));
    }

    /// Resumes a bot's own conversation, which its part waits on.
    pub fn resume(&mut self, session: String, cx: &mut Context<Self>) {
        self.act(cx, move |client, _| client.resume_queue(&session));
    }

    pub fn start_work(&mut self, message: String, cx: &mut Context<Self>) {
        self.act(cx, move |client, id| client.start_work(id, &message));
    }

    /// Opens or closes a bot's step.
    pub fn toggle(&mut self, fold: Fold, cx: &mut Context<Self>) {
        let step = fold.step().to_owned();
        let above = matches!(fold, Fold::Turn(_) | Fold::Earlier(_));
        match &fold {
            Fold::Step(step, n) | Fold::Thinking(step, n) | Fold::Whole(step, n, _) if !self.open.contains(&fold) => self.list.open_under(format!("{step}:{n}")),
            Fold::Step(..) | Fold::Thinking(..) | Fold::Whole(..) => self.list.hold_above(),
            _ => {}
        }
        if matches!(fold, Fold::Turn(_)) {
            // (Opened again, it's to the latest of them.)
            self.open.remove(&Fold::Earlier(step.clone()));
        }
        if !self.open.remove(&fold) {
            self.open.insert(fold);
        }
        // (A message line in a bot's message is keyed by that message's id and where it is.)
        if let Some(ix) = self.rows.iter().position(|row| row.key() == step || step.strip_prefix(row.key()).is_some_and(|rest| rest.starts_with(':'))) {
            // (Its steps open above their line, at its end.)
            if above {
                self.list.hold(ix);
            }
            self.list.changed(ix);
        }
        cx.notify();
    }

    /// Who wrote a bot's message, as the box's lists say.
    pub fn author(&self, bot: &str) -> Author {
        if let Some(member) = self.group.as_ref().and_then(|group| group.member(bot)) {
            return Author::Member { id: member.id.clone(), name: member.name.clone(), look: member.look.clone(), session: member.openable_session().map(str::to_owned) };
        }
        match self.bots.iter().find(|each| each.id == bot) {
            Some(bot) => Author::Left { name: bot.name.clone(), look: bot.look.clone() },
            None => Author::Gone,
        }
    }

    /// A bot's name, as the chat or the box lists it.
    fn name_of(&self, bot: &str) -> Option<String> {
        match self.author(bot) {
            Author::Member { name, .. } | Author::Left { name, .. } => Some(name),
            Author::Gone => None,
        }
    }

    // MARK: Selecting

    fn units(&self) -> Vec<(SharedString, Vec<selection::Unit>)> {
        let items = self.chat_references.items();
        self.rows.iter().map(|row| (SharedString::from(row.key().to_owned()), row_units(row, &self.open, items.as_deref()))).collect()
    }

    /// Brings what the keyboard reaches in its rows into view.
    fn reach(&self) -> kuvo_ui::chat_list::OnReach {
        let list = self.list.clone();
        Rc::new(move |bounds, _| list.show(bounds))
    }

    /// How its rows draw what they show: the Work Queue items they name, as chips.
    fn looks(&self) -> crate::pictures::Looks<'static> {
        crate::pictures::Looks { items: self.chat_references.items(), reach: Some(self.reach()), list: Some(self.list.clone()), ..crate::pictures::Looks::none() }
    }

    /// What's selected, as it's copied.
    pub fn selected_text(&self) -> String {
        let items = self.chat_references.items();
        self.selection.text(&self.rows, Row::key, |row| row_units(row, &self.open, items.as_deref()), false)
    }

    fn clipboard_text(&self) -> String {
        let items = self.chat_references.items();
        self.selection.clipboard_text(&self.rows, Row::key, |row| row_units(row, &self.open, items.as_deref()))
    }

    /// Selects from the first `from` to the end of the first `to` after it (for shots and tests).
    pub fn select_text(&mut self, from: &str, to: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let found = self.selection.select_text(&self.units(), from, to);
        window.focus(&self.transcript, cx);
        cx.notify();
        found
    }

    fn copy(&mut self, _: &selection::Copy, _: &mut Window, cx: &mut Context<Self>) {
        selection::copy_to_clipboard(self.clipboard_text(), cx);
    }

    /// Quote, over what's selected: a reply box opens under it; what's written there joins the
    /// message with the quote, as in a conversation.
    pub fn quote_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.selected_text();
        self.quoting.open(&self.selection, &self.composer, &text, window, cx);
        cx.notify();
    }

    fn select_all(&mut self, _: &selection::SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        let rows: Vec<&str> = self.rows.iter().filter(|row| !row_units(row, &self.open, None).is_empty()).map(Row::key).collect();
        if let (Some(first), Some(last)) = (rows.first(), rows.last()) {
            self.selection.select_all(first, last);
            cx.notify();
        }
    }

    fn transcript_menu(view: &Entity<GroupChatView>, window: &mut Window, cx: &mut App) -> Entity<Menu> {
        let selection = view.read(cx).selection.clone();
        let link = selection.link_at(window.mouse_position());
        let has_selection = !selection.is_empty();
        let (copy_view, all_view, quote_view) = (view.clone(), view.clone(), view.clone());
        cx.new(|cx| {
            let mut menu = Menu::new(cx);
            if let Some(link) = link {
                menu = menu.entry(MenuEntry::new("Copy Link").on_select(move |_, cx| selection::copy_to_clipboard(link.clone(), cx))).separator();
            }
            menu.entry(MenuEntry::new("Copy").shortcut(selection::COPY_KEYS).disabled(!has_selection).on_select(move |_, cx| {
                let text = copy_view.read(cx).clipboard_text();
                selection::copy_to_clipboard(text, cx);
            }))
            .entry(MenuEntry::new("Quote").disabled(!has_selection).on_select(move |window, cx| quote_view.update(cx, |this, cx| this.quote_selection(window, cx))))
            .entry(MenuEntry::new("Select All").shortcut(selection::SELECT_ALL_KEYS).on_select(move |window, cx| {
                all_view.update(cx, |this, cx| this.select_all(&selection::SelectAll, window, cx));
            }))
        })
    }
}

/// What names a message's author: the chat's bots and the box's, each by id, name and look.
fn authors(group: Option<&Group>, bots: &[Bot]) -> Vec<(String, String, Option<Look>)> {
    let members = group.into_iter().flat_map(|group| group.members.iter().map(|member| (member.id.clone(), member.name.clone(), member.look.clone())));
    members.chain(bots.iter().map(|bot| (bot.id.clone(), bot.name.clone(), Some(bot.look.clone())))).collect()
}

/// A group message as a session's conversation draws it: yours as your message, a bot's as an
/// agent's step (its tool calls, then its words), the chat's own as a quiet line.
pub fn drawn(said: &GroupMessage) -> Message {
    let time = Time { created: said.at_ms(), completed: None };
    match (&said.author, said.kind.as_str()) {
        // (What was pasted in it is drawn apart, as in a session's: its box says where it is.)
        (None, "message") => {
            let read_parts = (!said.pasted.is_empty()).then(|| Parts { pasted: said.pasted.clone(), ..Parts::words(said.text.clone()) });
            Message::User(UserMessage { id: said.id.clone(), time, text: said.text.clone(), files: Vec::new(), metadata: None, read_parts, can_edit: false, attachments: None })
        }
        (Some(_), _) => {
            let mut content: Vec<Content> = said.steps.iter().filter_map(|step| serde_json::from_value(step.clone()).ok()).filter(|step| matches!(step, Content::Tool { .. })).collect();
            content.push(Content::Text(said.text.clone()));
            Message::Assistant(Step { id: said.id.clone(), time, agent: None, model: None, content, finish: None, error: None, metadata: None })
        }
        // A note, a meeting, or a kind a newer box adds: its words, quietly.
        (None, _) => Message::System(kuvo_box::messages::Note { id: said.id.clone(), time, text: said.text.clone(), description: None, metadata: None }),
    }
}

fn row_units(row: &Row, open: &HashSet<Fold>, items: Option<&crate::queue::chat_references::Items>) -> Vec<selection::Unit> {
    match row {
        Row::Message { said, drawn } if said.author.is_some() || said.kind == "message" => entries::message_units(drawn, open, items),
        _ => Vec::new(),
    }
}

/// Names joined as a sentence: "Mira", "Mira and Bo", "Mira, Bo and Cy".
pub fn joined(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// A face for a bot no list knows: a quiet circle with a bot in it.
pub fn blank_face(size: gpui::Pixels) -> AnyElement {
    kuvo_ui::AvatarFrame::blank(size).into_any_element()
}

/// A member's face (the bot `id`'s creature), or the blank one when its look isn't known.
pub fn face(id: &str, look: Option<&Look>, size: gpui::Pixels) -> AnyElement {
    match look {
        Some(look) => bot_face(id, look, size),
        None => blank_face(size),
    }
}

impl GroupChatView {
    fn row(&self, ix: usize, view: &Entity<GroupChatView>, cx: &App) -> AnyElement {
        let Some(row) = self.rows.get(ix) else { return div().into_any_element() };
        let toggle_view = view.clone();
        let toggle = move |fold: Fold, cx: &mut App| toggle_view.update(cx, |this, cx| this.toggle(fold, cx));
        let c = &cx.theme().colors;
        let body: AnyElement = match row {
            Row::Talking => self.talking(),
            Row::Message { said, drawn } => match (&said.author, said.kind.as_str()) {
                (None, "message") => entries::message_body(ix, &said.id, drawn, &self.open, toggle, &self.selection, &self.looks(), cx),
                (None, "meeting") => div()
                    .flex()
                    .justify_center()
                    .items_center()
                    .gap(space::S1_5)
                    .text_ui(TypeSize::Small)
                    .child(Icon::new(IconName::Clock).size(IconSize::Nav).color(c.icon))
                    .child(div().medium().text_color(c.text).child("Meeting"))
                    .child(div().text_color(c.text_muted).child(said.text.clone()))
                    .into_any_element(),
                (None, _) => div()
                    .flex()
                    .justify_center()
                    .items_center()
                    .gap(space::S1_5)
                    .text_ui(TypeSize::Caption)
                    .text_color(c.text_faint)
                    .child(Icon::new(IconName::Info).size(IconSize::Nav).color(c.text_faint))
                    .child(said.text.clone())
                    .into_any_element(),
                (Some(bot), _) => self.bot_message(ix, bot, said, drawn, view, toggle, cx),
            },
        };
        entries::frame(ix, row.key(), body, matches!(row, Row::Talking))
    }

    /// A bot's message: who wrote it (face, name, a wrap-up or a report said so, when), then its
    /// steps and words under its name, and a wrap-up's parts.
    #[allow(clippy::too_many_arguments)]
    fn bot_message(&self, ix: usize, bot: &str, said: &GroupMessage, drawn: &Message, view: &Entity<GroupChatView>, toggle: impl Fn(Fold, &mut App) + Clone + 'static, cx: &App) -> AnyElement {
        let c = &cx.theme().colors;
        let author = self.author(bot);
        let (face, name, note, opens): (AnyElement, String, Option<&str>, Option<(String, String)>) = match &author {
            Author::Member { id, name, look, session } => (face(id, look.as_ref(), px(24.)), name.clone(), None, session.clone().map(|session| (id.clone(), session))),
            Author::Left { name, look } => (bot_face(bot, look, px(24.)), name.clone(), Some("Left the chat"), None),
            Author::Gone => (blank_face(px(24.)), "A bot that left".into(), None, None),
        };
        let kind = match (said.kind.as_str(), &said.report) {
            ("wrapUp", _) => Some((IconName::Queue, "Wrap-Up")),
            (_, Some(_)) => Some((IconName::Check, "Report")),
            _ => None,
        };
        let selector = format!("author-{}", said.id);
        let name_selector = format!("author-{}-{}", said.id, name);
        let mut head = div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector)
            .flex()
            .items_center()
            .gap(space::S2)
            .h(px(24.))
            .child(face)
            .child(div().debug_selector(move || name_selector).flex_none().text_ui(TypeSize::Small).medium().text_color(if matches!(author, Author::Gone) { c.text_muted } else { c.text }).child(name.clone()))
            .children(note.map(|note| div().flex_none().text_ui(TypeSize::Caption).text_color(c.text_faint).child(note)))
            .children(kind.map(|(icon, label)| kuvo_ui::Chip::new(("said-kind", ix), label).small().pill().quiet().icon(icon)))
            .children(said.time_words.clone().map(|when| div().flex_none().text_ui(TypeSize::Caption).text_color(c.text_faint).child(when)));
        // Its face and name open its own conversation, where the box can open it from here.
        if let Some((id, session)) = opens {
            let view = view.clone();
            head = head.cursor_pointer().on_click(move |_, _, cx| view.update(cx, |_, cx| cx.emit(ChatEvent::BotChat { bot: id.clone(), session: session.clone() })));
        }
        let body = entries::message_body(ix, &said.id, drawn, &self.open, toggle, &self.selection, &self.looks(), cx);
        div()
            .flex()
            .flex_col()
            .gap(space::S1_5)
            .child(head)
            .child(div().pl(px(INDENT)).child(body))
            // (Asked over the message box, it lands here once it's answered.)
            .when(!said.tasks.is_empty() && !self.chat.asks_split(&said.id), |d| d.child(div().pl(px(INDENT)).pt(space::S1).child(self.tasks_card(said, view, cx))))
            .into_any_element()
    }

    /// A wrap-up's parts: each bot, its part and how it's going; Hand Out the Work while any waits
    /// for you.
    fn tasks_card(&self, said: &GroupMessage, view: &Entity<GroupChatView>, cx: &App) -> AnyElement {
        let c = &cx.theme().colors;
        let row = |task: &GroupTask, first: bool, last: bool| {
            let (look, name, session) = match self.author(&task.bot) {
                Author::Member { name, look, session, .. } => (look, name, session),
                Author::Left { name, look } => (Some(look), name, None),
                Author::Gone => (None, "A bot that left".into(), None),
            };
            let after: Vec<String> = task.after.iter().filter_map(|bot| self.name_of(bot)).collect();
            let stopped = task.state == "working" && self.chat.stopped.contains(&task.bot);
            let state = task.title.clone();
            let tone = match task.state.as_str() {
                "done" => c.success,
                "failed" => c.danger,
                _ if stopped => c.warning_text,
                _ => c.text_muted,
            };
            let selector = format!("task-{}", task.id);
            ListRow::new(SharedString::from(selector.clone()), name)
                .selector(selector)
                .start_slot(face(&task.bot, look.as_ref(), px(18.)))
                .description(task.task.clone())
                .when(!after.is_empty(), |row| row.below(div().text_ui(TypeSize::Caption).text_color(c.text_faint).child(format!("After {}", joined(&after)))))
                .spacing(RowSpacing::Dense)
                .in_card(first, last)
                .end_slot(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(space::S1)
                        .text_ui(TypeSize::Caption)
                        .text_color(tone)
                        .when(task.state == "working" && !stopped, |d| d.child(spinner(SharedString::from(format!("task-spin-{}", task.id)), IconSize::Nav, c.text_muted)))
                        .child(state)
                        // Its conversation resumed on this box (one on another computer can't be from here yet).
                        .when_some(session.filter(|_| stopped), |d, session| {
                            let view = view.clone();
                            let selector = format!("resume-{}", task.id);
                            d.child(div().debug_selector(move || selector).pl(space::S1).child(Button::new(SharedString::from(format!("resume-{}", task.id)), "Resume").size(ButtonSize::Small).disabled(self.client.gate().is_held()).on_click(move |_, _, cx| {
                                view.update(cx, |this, cx| this.resume(session.clone(), cx));
                            })))
                        }),
                )
        };
        let count = said.tasks.len();
        let proposed = said.tasks.iter().any(|task| task.state == "proposed");
        let message = said.id.clone();
        let view = view.clone();
        div()
            .debug_selector(|| "tasks".into())
            .flex()
            .flex_col()
            .children(said.tasks.iter().enumerate().map(|(n, task)| row(task, n == 0, n + 1 == count && !proposed)))
            .when(proposed, |d| {
                // (The card's foot, under a hairline: Hand Out the Work.)
                d.child(
                    card_piece(count == 0, true, cx).card_corners(count == 0, true).px(space::S5).child(
                        div()
                            .flex()
                            .items_center()
                            .gap(space::S3)
                            .py(space::S2)
                            .child(div().flex_1().text_ui(TypeSize::Caption).text_color(c.text_muted).child("Each bot does its part in its own conversation, and reports back here."))
                            .child(div().debug_selector(|| "start-work".into()).child(Button::new("start-work", "Hand Out the Work").size(ButtonSize::Small).primary().disabled(self.client.gate().is_held()).on_click(move |_, _, cx| {
                                view.update(cx, |this, cx| this.start_work(message.clone(), cx));
                            }))),
                    ),
                )
            })
            .into_any_element()
    }

    /// What the bot talking now (`name`) is doing: waiting on its own conversation you stopped,
    /// still finishing something of its own (it answers after that), writing its reply, or
    /// working on it, by its last step. Where its computer says its conversation's own line, that's
    /// drawn instead ([`Self::said`]).
    pub fn talking_line(&self, name: &str) -> String {
        if self.talker_stopped() {
            return format!("Waiting: {name}’s conversation is stopped");
        }
        match self.chat.activity.last().map(|doing| &doing.step) {
            _ if self.chat.busy => format!("{name} is busy · answers after its current task"),
            Some(Activity::Writing) => format!("{name} is writing"),
            Some(Activity::Tool { words: Some(words), .. }) => format!("{name} · {words}"),
            _ => format!("{name} is working"),
        }
    }

    /// Its own conversation's line, once it's answering: the same one that conversation shows.
    pub fn said(&self) -> Option<(LineWords, Gaze, u32)> {
        let said = self.chat.activity.last()?.said.clone().filter(|said| said.line.is_some())?;
        (!self.chat.busy && !self.talker_stopped()).then(|| crate::entries::said_line(said, None))
    }

    fn talker_stopped(&self) -> bool {
        self.chat.speaking.as_ref().is_some_and(|bot| self.chat.stopped.contains(bot))
    }

    /// Where its face looks as it does.
    fn talking_look(&self) -> Gaze {
        match self.chat.activity.last().map(|doing| &doing.step) {
            _ if self.talker_stopped() => Gaze::You,
            Some(Activity::Thinking(_)) => Gaze::Think,
            Some(Activity::Tool { .. } | Activity::Writing) => Gaze::Work,
            _ if self.chat.busy => Gaze::Work,
            _ => Gaze::Start,
        }
    }

    /// Who's talking now, and what they're doing, as a conversation's own working line.
    fn talking(&self) -> AnyElement {
        let Some(bot) = self.chat.speaking.as_deref() else { return div().into_any_element() };
        let (look, name) = match self.author(bot) {
            Author::Member { name, look, .. } => (look, name),
            Author::Left { name, look } => (Some(look), name),
            Author::Gone => (None, "A bot".into()),
        };
        let worker = look.map_or(Worker::Agent("".into()), |look| Worker::Bot { shape: Shape::of(&look.shape), color: look.color.into() });
        let line = match self.said() {
            Some((words, look, nods)) => WorkingLine::new("working-row", worker, look, words).named(Some(name.into())).nods(nods),
            None => {
                let words = LineWords { running: !self.talker_stopped(), ..LineWords::plain(self.talking_line(&name)) };
                WorkingLine::new("working-row", worker, self.talking_look(), words)
            }
        };
        // (A line for each who speaks: another's steps are no news of this one's.)
        div().id(SharedString::from(format!("talking-{bot}"))).debug_selector(|| "talking".into()).child(line).into_any_element()
    }

    /// Before anything's been said: who's here, and how it goes.
    fn intro(&self, cx: &App) -> AnyElement {
        let c = &cx.theme().colors;
        let Some(group) = &self.group else { return kuvo_ui::Empty::new("group-empty", "Nothing’s Been Said Here Yet").quiet().into_any_element() };
        let names: Vec<String> = group.members.iter().map(|member| member.name.clone()).collect();
        let line = group.purpose.clone().filter(|purpose| !purpose.trim().is_empty()).unwrap_or_else(|| joined(&names));
        div()
            .debug_selector(|| "group-intro".into())
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(space::S3)
            .px(space::S8)
            .pb(px(80.))
            .child(faces(group, px(44.), cx))
            .child(div().pt(space::S2).text_ui(TypeSize::Title).medium().text_color(c.text).child(group.name.clone()))
            .child(div().max_w(px(420.)).text_center().text_ui(TypeSize::Body).text_color(c.text_muted).child(line))
            .child(
                div()
                    .max_w(px(380.))
                    .pt(space::S2)
                    .text_center()
                    .text_ui(TypeSize::Small)
                    .text_color(c.text_faint)
                    .child("Bring them something to talk through, and they’ll weigh in and answer each other. Write & and a name to ask one of them directly."),
            )
            .into_any_element()
    }

    /// Over the composer, once a discussion paused after its turns: carry on, or leave it.
    fn paused_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.chat.paused || self.chat.discussing {
            return None;
        }
        let keep_going = div().debug_selector(|| "keep-going".into()).child(Button::new("keep-going", "Keep Going").size(ButtonSize::Small).disabled(self.client.gate().is_held()).on_click(cx.listener(|this, _, _, cx| this.keep_going(cx))));
        Some(
            div()
                .w_full()
                .max_w(px(COLUMN))
                .mb(space::S2)
                .child(kuvo_ui::Notice::inline("paused-bar", kuvo_ui::Tone::Info, "Paused after a good few turns, so it doesn’t run on.").icon(IconName::Clock).callout().trailing(keep_going))
                .into_any_element(),
        )
    }
}

/// A chat's bots' faces side by side, overlapping a little (a few, then how many more).
pub fn faces(group: &Group, size: gpui::Pixels, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    const SHOWN: usize = 4;
    let more = group.members.len().saturating_sub(SHOWN);
    div()
        .flex()
        .flex_none()
        .items_center()
        .children(group.members.iter().take(SHOWN).enumerate().map(|(n, member)| {
            div().when(n > 0, |d| d.ml(-(size * 0.28))).child(kuvo_ui::AvatarFrame::new(size).ring(c.surface).child(face(&member.id, member.look.as_ref(), size)))
        }))
        .when(more > 0, |d| d.child(div().pl(space::S1).text_ui(TypeSize::Caption).text_color(c.text_faint).child(format!("+{more}"))))
        .into_any_element()
}

impl Render for GroupChatView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.chat_references.refresh(self.rows.iter().rev().flat_map(Row::reference_text).map(std::borrow::Cow::Borrowed), &self.id, &self.client, self.live, self.list.clone(), cx);
        let cards = self.cards();
        self.beside.keep(&cards, &self.composer, window, cx);
        let view = cx.entity();
        let body: AnyElement = if !self.read {
            match &self.problem {
                Some(why) => kuvo_ui::CouldntLoad::new("group-failed", "Couldn’t Read This Chat").then(why.clone()).quiet().on_retry(cx.listener(|this, _, _, cx| this.retry_chat(cx))).into_any_element(),
                None => kuvo_ui::LoadingLabel::new("group-loading", "Loading the chat…").fill().into_any_element(),
            }
        } else if self.rows.is_empty() {
            self.intro(cx)
        } else {
            let list_view = view.clone();
            let list = chat_list(&self.list, move |ix, _window, cx| {
                let cx: &App = cx;
                list_view.read(cx).row(ix, &list_view, cx)
            });
            let scroller = self.list.clone();
            let transcript = self.transcript.clone();
            crate::composer::dock::transcript("group-transcript-menu", &self.selection, &transcript, list, move |by| scroller.scroll_by(by), cx)
        };
        // A problem while it's shown: said above the composer; it's tried again meanwhile.
        let banner = self.problem.clone().filter(|_| self.read).or_else(|| self.act_failed.clone());
        // (Words in the list's place sit centred above the composer.)
        let (listed, inset) = (self.read && !self.rows.is_empty(), self.list.bottom_inset());
        div()
            .debug_selector(|| "group-chat".into())
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                let cards: Vec<_> = this.asking.iter().map(|asking| asking.card.clone()).collect();
                crate::composer::dock::tab(&this.composer, &cards, event, window, cx);
            }))
            .size_full()
            .flex()
            .flex_col()
            // The transcript fills the height and scrolls under the composer, which floats over
            // its bottom; the list's end is padded by the composer's height, as it's measured.
            .child(div().relative().flex_1().min_h_0().child(div().size_full().when(!listed, |d| d.pb(inset)).child(body)).child({
                // The chat's notices with its composer's, in the one slot; its pause over the box.
                let notices: Vec<kuvo_ui::Said> = banner.map(|why| kuvo_ui::Said::new("group-problem", kuvo_ui::Tone::Warning, why)).into_iter().chain(self.composer.read(cx).notices()).collect();
                let mut over: Vec<AnyElement> = self.paused_bar(cx).into_iter().map(IntoElement::into_any_element).collect();
                over.extend(self.asks_over(cx));
                let row = self.composer.update(cx, |composer, cx| composer.row(notices, window, cx));
                crate::composer::dock::dock("group-composer-stack", &self.list, over, crate::composer::dock::with_row(self.composer.clone(), row), cx)
            }))
            .children(self.quoting.bar(&self.selection, &self.composer, None, Some(std::rc::Rc::new(|this: &mut Self, window: &mut Window, cx: &mut Context<Self>| this.quote_selection(window, cx))), None, cx))
            .children(self.quoting.reply_box(&self.selection, &self.composer, cx))
    }
}

impl crate::composer::dock::Transcript for GroupChatView {
    fn selection(&self) -> &SelectionState {
        &self.selection
    }

    fn copy(&mut self, action: &selection::Copy, window: &mut Window, cx: &mut Context<Self>) {
        GroupChatView::copy(self, action, window, cx)
    }

    fn select_all(&mut self, action: &selection::SelectAll, window: &mut Window, cx: &mut Context<Self>) {
        GroupChatView::select_all(self, action, window, cx)
    }

    fn menu(view: &Entity<Self>, window: &mut Window, cx: &mut App) -> Entity<Menu> {
        GroupChatView::transcript_menu(view, window, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_bots_message_is_drawn_as_an_agents_its_steps_then_its_words_and_yours_as_yours() {
        let said: GroupMessage = serde_json::from_value(json!({ "id": "m1", "author": "bot_a", "text": "Done.", "time": 10.0, "kind": "message", "steps": [{ "type": "tool", "id": "t1", "name": "read", "state": { "status": "completed", "input": {} } }] })).unwrap();
        let Message::Assistant(step) = drawn(&said) else { panic!("an agent's step") };
        assert!(matches!(step.content.as_slice(), [Content::Tool { name, .. }, Content::Text(text)] if name == "read" && text == "Done."));
        assert_eq!(step.time.created, 10_000.0, "the box's seconds, as the app's ms");
        let yours: GroupMessage = serde_json::from_value(json!({ "id": "m2", "text": "Go", "time": 1.0, "kind": "message" })).unwrap();
        assert!(matches!(drawn(&yours), Message::User(user) if user.text == "Go"));
        let note: GroupMessage = serde_json::from_value(json!({ "id": "m3", "text": "Quill left the chat.", "time": 1.0, "kind": "note" })).unwrap();
        assert!(matches!(drawn(&note), Message::System(_)));
    }

    #[test]
    fn names_are_joined_as_a_sentence() {
        let names = |names: &[&str]| joined(&names.iter().map(|name| (*name).to_owned()).collect::<Vec<_>>());
        assert_eq!(names(&["Mira"]), "Mira");
        assert_eq!(names(&["Mira", "Bo"]), "Mira and Bo");
        assert_eq!(names(&["Mira", "Bo", "Cy"]), "Mira, Bo and Cy");
    }
}
