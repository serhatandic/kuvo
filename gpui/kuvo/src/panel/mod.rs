//! The side panel beside the conversation (#796). It follows the conversation you're in: each
//! conversation has its own strip of tabs, and every tool opens as one (a file, the changes, a
//! process's output, the subagents, a side chat, a terminal, a page); `+` opens the New tab page.
//! It opens and closes (⌘⌥0, the title bar's button, or its own ×), keeps each conversation's
//! width and selected tab, and is resized by its edge; in a window too narrow for it
//! beside the conversation, it slides over the conversation instead. Expanded (⌘⌥↩, or its button
//! beside the ×), it fills the window.
//!
//! Which tabs are open is the window's; what each shows it reads from the box, and changes through
//! the box's routes.

pub mod branches;
pub mod changes;
pub mod file;
mod file_preview;
pub mod files;
pub mod job;
mod new_tab;
pub mod process;
pub mod side_chat;
pub mod subagents;
pub mod tabs;

use std::collections::{HashMap, HashSet};

use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable, InteractiveElement, IntoElement,
    ParentElement, Pixels, Render, SharedString, StatefulInteractiveElement, Styled, Subscription, Window, div, prelude::FluentBuilder as _,
    px,
};
use kuvo_box::BoxClient;

use crate::yours::PanelTab;
use kuvo_ui::menu::{ContextMenuArea, Menu, MenuEntry};
use kuvo_ui::{ActiveTheme, Button, ButtonSize, Icon, IconName, IconSize, ScrollsSideways as _, StyledType, TextField, TypeSize, theme::{radius, space}};

pub use branches::BranchesView;
pub use changes::ChangesView;
pub use file::FileView;
pub use files::FilesView;
pub use process::ProcessView;
pub use side_chat::SideChatView;
pub use subagents::SubagentsView;
pub use tabs::{Kind, Strip, Tab};

/// The panel's width when it first opens, and the narrowest and widest it's dragged to.
pub const WIDTH: Pixels = px(480.);
pub(crate) const NARROWEST: Pixels = px(320.);
pub(crate) const WIDEST: Pixels = px(900.);
/// The conversation's narrowest beside it: in a window with less room, the panel slides over it.
pub(crate) const CONVERSATION_NARROWEST: Pixels = px(360.);
/// The tab strip's height.
pub(crate) const STRIP_HEIGHT: Pixels = px(40.);
/// The widest a tab goes, its name in full up to it.
const TAB_WIDEST: f32 = 200.;

/// The folder the panel shows: the session's own (a worktree's, for a session in one), and the
/// session in view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub directory: String,
    pub session: Option<String>,
}

/// What a view has of the box: on its way, read, or why it couldn't be.
#[derive(Clone, Debug, PartialEq)]
pub enum Load<T> {
    Loading,
    Ready(T),
    Failed(String),
}

impl<T> Load<T> {
    pub fn ready(&self) -> Option<&T> {
        match self {
            Load::Ready(value) => Some(value),
            _ => None,
        }
    }
}

pub(crate) use crate::live::run;

/// Where the conversation sends you in the panel, from its Outputs.
#[derive(Clone, Debug, PartialEq)]
pub enum Arrival {
    /// What a command it left running prints.
    Process { session: String, command: kuvo_box::background::Command },
    /// Its subagents, one of them open.
    Subagents(Option<String>),
    /// A side chat, by its session.
    SideChat(String),
    /// A new side chat, asking about the words quoted (Ask in Side Chat over a selection).
    NewSideChat(String),
}

/// What the panel asks of the window around it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PanelEvent {
    /// Its × was pressed.
    Close,
    /// Its button to fill the window, or to go back to its place, was pressed.
    Fill,
    /// Open this session's conversation in the window (a subagent's, to talk to it).
    OpenSession(String),
    /// A side chat's model's Sign In (or Install, Add Key): your accounts.
    Accounts(Option<crate::rings::Accounts>),
    /// The plans of one of your computers, over the app.
    Plans(crate::plan_list::PlansAsked),
    Integration { id: String, computer: String },
}

/// A tab's own view, kept while the tab's open.
#[derive(Clone)]
enum View {
    File(Entity<FileView>),
    Process(Entity<ProcessView>),
    Subagents(Entity<SubagentsView>),
    SideChat(Entity<SideChatView>),
    Terminal(Entity<crate::terminal::TerminalView>),
    Browser(Entity<crate::browser_view::BrowserView>),
    Changes(Entity<ChangesView>),
    Branches(Entity<BranchesView>),
    Job(Entity<job::JobView>),
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) enum Selection {
    Tab(Kind),
    Browser(BrowserPage),
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) enum BrowserPage {
    Personal(Option<String>),
    Agent(String),
}

/// One conversation's side of the panel: its tabs, its folder, and their views.
struct Conversation {
    strip: Strip,
    /// A bot's own conversation: its panel starts on Files, not Changes.
    bot: bool,
    /// Its panel has shown, or been asked for something.
    started: bool,
    place: Option<Place>,
    /// The box of the computer its session is on, where that's another of yours (none: the
    /// window's): its files, terminals, browser and Changes are that computer's.
    client: Option<BoxClient>,
    /// The key of the computer its session is on, where it's another of yours (none: this
    /// window's own), and its name as a side chat's model chip says it (none: this one, "here").
    on_key: Option<String>,
    on: Option<String>,
    /// The folder's files, shared by its Files and file tabs.
    files: Option<Entity<FilesView>>,
    views: HashMap<u64, View>,
    /// Each tab's subscriptions end with its view. The file tree (None) is shared.
    subscriptions: HashMap<Option<u64>, Vec<Subscription>>,
    browser_discovered: bool,
    browser_discovering: bool,
    closed_during_discovery: HashSet<String>,
    /// The first list of side chats arrived and its tabs were restored.
    sides_discovered: bool,
    /// Its side chats put away (their tabs closed), as its box last said.
    sides_archived: HashSet<String>,
    /// Each side chat's title as its box words it ("Side chat" until it has one), for its tab.
    side_titles: HashMap<String, String>,
    /// Its side chats, followed as they change: their titles come as their box sets them.
    sides_follow: Option<(kuvo_box::Follow<kuvo_box::follow::Followed<kuvo_box::side_chats::SideChats>>, gpui::Task<()>)>,
}

impl Conversation {
    fn remove_view(&mut self, id: u64) -> Option<View> {
        self.subscriptions.remove(&Some(id));
        if self.files.is_some() && !self.strip.tabs().iter().any(|tab| matches!(tab.kind, Kind::Files | Kind::File(_))) {
            self.subscriptions.remove(&None);
            self.files = None;
        }
        self.views.remove(&id)
    }
}

pub struct SidePanel {
    client: BoxClient,
    live: bool,
    /// Each conversation's, by its session (none: a session not started yet).
    conversations: HashMap<Option<String>, Conversation>,
    /// The conversation in view.
    key: Option<String>,
    visible: bool,
    shown: bool,
    /// It fills the window: what the conversation behind it has to say meanwhile, and how wide what's
    /// in it is laid out while its edge moves.
    filled: bool,
    behind: Option<crate::dots::Dot>,
    room: Option<Pixels>,
    /// The last tab number given.
    next: u64,
    /// How far the strip's tabs are scrolled.
    tab_scroll: gpui::ScrollHandle,
    /// Commands as the Outputs popover had them, for their tabs (by their ids).
    commands: HashMap<String, kuvo_box::background::Command>,
    /// The New tab page's search, and what the box found for it.
    search: Entity<TextField>,
    found: Option<(String, Load<kuvo_box::find::Found>)>,
    focus_search: bool,
    focus: FocusHandle,
    _search: Subscription,
    /// The conversation in view's rented computer being woken: said in its tabs that work there as
    /// over its composer (#5065); how it stood, to read again once it's back.
    waking: Option<(Entity<crate::waking::Waking>, Stood, Subscription)>,
    /// The computer of the conversation named being woken for a tab opened here, or why it couldn't
    /// be.
    opening: Option<(Option<String>, Opening)>,
    /// The tab being opened is from last time: nobody asks for it, so it wakes nothing.
    from_last_time: bool,
    /// It was woken while the panel was hidden: what couldn't be read is read as it shows.
    woke_hidden: bool,
    /// The kind of tab last open in any conversation's panel.
    last: PanelTab,
}

impl EventEmitter<PanelEvent> for SidePanel {}

impl SidePanel {
    pub fn new(client: BoxClient, live: bool, cx: &mut Context<Self>) -> SidePanel {
        let words = if client.advertises(kuvo_box::browser_view::PANEL_TABS) { "Search the web or type an address" } else { "Search files" };
        let search = cx.new(|cx| TextField::new(cx).in_frame().placeholder(words));
        let watch = cx.subscribe(&search, |this: &mut SidePanel, _, event, cx| this.searched(event, cx));
        let mut panel = SidePanel {
            client,
            live,
            conversations: HashMap::new(),
            key: None,
            visible: true,
            shown: false,
            filled: false,
            behind: None,
            room: None,
            next: 0,
            tab_scroll: gpui::ScrollHandle::new(),
            commands: HashMap::new(),
            search,
            found: None,
            focus_search: false,
            focus: cx.focus_handle(),
            _search: watch,
            waking: None,
            opening: None,
            from_last_time: false,
            woke_hidden: false,
            last: crate::yours::place(cx).panel,
        };
        panel.conversation(cx);
        panel
    }

    /// The conversation in view's strip, made as the panel first shows it.
    fn conversation(&mut self, _cx: &mut Context<Self>) -> &mut Conversation {
        if !self.conversations.contains_key(&self.key) {
            let strip = Strip::new(&mut self.next);
            self.conversations.insert(self.key.clone(), Conversation { strip, bot: false, started: false, place: None, client: None, on_key: None, on: None, files: None, views: HashMap::new(), subscriptions: HashMap::new(), browser_discovered: false, browser_discovering: false, closed_during_discovery: HashSet::new(), sides_discovered: false, sides_archived: HashSet::new(), side_titles: HashMap::new(), sides_follow: None });
        }
        self.conversations.get_mut(&self.key).expect("made above")
    }

    /// The conversation in view's panel showing for the first time, nothing asked for: it starts on
    /// the kind of tab last open anywhere.
    fn start(&mut self) {
        if !self.shown {
            return;
        }
        let last = self.last;
        let next = &mut self.next;
        let conversation = self.conversations.entry(self.key.clone()).or_insert_with(|| Conversation { strip: Strip::new(next), bot: false, started: false, place: None, client: None, on_key: None, on: None, files: None, views: HashMap::new(), subscriptions: HashMap::new(), browser_discovered: false, browser_discovering: false, closed_during_discovery: HashSet::new(), sides_discovered: false, sides_archived: HashSet::new(), side_titles: HashMap::new(), sides_follow: None });
        if std::mem::replace(&mut conversation.started, true) || !conversation.strip.is_fresh() {
            return;
        }
        let kind = match last {
            PanelTab::New => return,
            // (A bot's work isn't a project's changes: its files, #5162.)
            PanelTab::Changes if conversation.bot => Kind::Files,
            PanelTab::Changes => Kind::Changes,
            PanelTab::Files => Kind::Files,
            PanelTab::Branches => Kind::Branches,
        };
        conversation.strip.open(kind, &mut self.next);
    }

    // Personal tabs live on the computer. The discovery socket doesn't start
    // Chrome just because the panel was opened on a conversation.
    fn discover_browser_tabs(&mut self, cx: &mut Context<Self>) {
        if !self.shown { return; }
        self.discover_side_chats(cx);
        let key = self.key.clone();
        let group = key.clone().unwrap_or_default();
        let client = self.current().and_then(|c| c.client.clone()).unwrap_or_else(|| self.client.clone());
        if client.advertises(kuvo_box::browser_view::OVERVIEW) || !client.advertises(kuvo_box::browser_view::PANEL_TABS) { return; }
        let conversation = self.conversation(cx);
        if conversation.browser_discovered || conversation.browser_discovering { return; }
        conversation.browser_discovering = true;
        let live = self.live;
        cx.spawn(async move |this, cx| {
            let opening = client.clone();
            let opened = if live {
                cx.background_executor().spawn(async move { opening.open_panel_tabs(&group) }).await
            } else {
                opening.open_panel_tabs(&group)
            };
            let targets = match opened {
                Ok(socket) => {
                    let mut targets = None;
                    while let Some(messages) = socket.next().await {
                        if let Some(found) = messages.into_iter().find_map(|message| match message {
                            kuvo_box::browser_view::ViewMessage::PanelTabs(targets) => Some(targets),
                            _ => None,
                        }) {
                            targets = Some(found);
                            break;
                        }
                    }
                    socket.close();
                    targets
                }
                Err(_) => None,
            };
            let _ = this.update(cx, |this, cx| {
                let Some(conversation) = this.conversations.get_mut(&key) else { return };
                let current = conversation.client.as_ref().unwrap_or(&this.client);
                if !current.same_connection(&client) { return; }
                conversation.browser_discovering = false;
                conversation.browser_discovered = targets.is_some();
                let targets = targets.unwrap_or_default();
                let active = conversation.strip.active().id;
                let fresh = conversation.strip.is_fresh();
                for target in targets {
                    if conversation.closed_during_discovery.contains(&target)
                        || conversation.views.values().any(|view| matches!(view, View::Browser(view) if view.read(cx).panel_id() == Some(target.as_str()))) {
                        continue;
                    }
                    let id = if fresh {
                        conversation.strip.open(Kind::Browser(0), &mut this.next)
                    } else {
                        conversation.strip.append(Kind::Browser(0), &mut this.next)
                    };
                    Self::make_browser_view(conversation, id, key.clone(), client.clone(), this.live, BrowserPage::Personal(Some(target)), cx);
                }
                conversation.closed_during_discovery.clear();
                if !fresh { conversation.strip.select(active); }
                if this.key == key {
                    this.after_move(cx);
                }
            });
        }).detach();
    }

    fn session(&self) -> Option<&str> {
        self.key.as_deref()
    }

    /// The conversation in view's side chats, as its box lists them: each one's tab comes back
    /// beside the others, the tab showing left as it is. Restored once per conversation and
    /// computer, so a tab closed since stays closed.
    fn discover_side_chats(&mut self, cx: &mut Context<Self>) {
        if !self.visible { return; }
        let Some(main) = self.session().map(str::to_owned) else { return };
        let client = self.current().and_then(|conversation| conversation.client.clone()).unwrap_or_else(|| self.client.clone());
        if !client.gate().has(kuvo_box::side_chats::SIDE_CHATS) {
            return;
        }
        let live = self.live;
        let conversation = self.conversation(cx);
        if conversation.sides_follow.is_some() || (!live && conversation.sides_discovered) { return; }
        let key = self.key.clone();
        if !live {
            let read = client.side_chats(&main);
            self.take_side_chats(key, read, cx);
            return;
        }
        let follow = client.follow_side_chats(&main);
        let updates = follow.updates().clone();
        let task = cx.spawn(async move |this, cx| {
            while let Ok(update) = updates.recv().await {
                let read = match update {
                    kuvo_box::follow::Followed::Now(sides) => Ok(sides),
                    kuvo_box::follow::Followed::Failed(error) => Err(error),
                };
                let taken = this.update(cx, |this, cx| this.take_side_chats(key.clone(), read, cx));
                if taken.is_err() {
                    break;
                }
            }
        });
        self.conversation(cx).sides_follow = Some((follow, task));
    }

    /// The first list we actually receive restores the tabs, even if an earlier follow was
    /// cancelled when the panel hid. Later lists only update titles, leaving closed tabs closed.
    fn take_side_chats(&mut self, key: Option<String>, read: kuvo_box::Result<kuvo_box::side_chats::SideChats>, cx: &mut Context<Self>) {
        let Some(conversation) = self.conversations.get_mut(&key) else { return };
        let Ok(read) = read else {
            // (Asked again the next time it shows.)
            if !conversation.sides_discovered {
                conversation.sides_follow = None;
            }
            return;
        };
        let titles = read.sides.iter().map(|side| (side.session.clone(), side.title.clone())).collect::<HashMap<_, _>>();
        if conversation.side_titles != titles {
            conversation.side_titles = titles;
            cx.notify();
        }
        if std::mem::replace(&mut conversation.sides_discovered, true) {
            return;
        }
        let active = conversation.strip.active().id;
        let mut added = false;
        // (The latest first, as its box lists them: each after the tabs there are; one put away
        // stays away.)
        conversation.sides_archived = read.sides.iter().filter(|side| side.archived).map(|side| side.session.clone()).collect();
        for side in read.sides.into_iter().filter(|side| !side.archived) {
            let kind = Kind::SideChat(Some(side.session));
            if conversation.strip.tabs().iter().any(|tab| tab.kind == kind) {
                continue;
            }
            conversation.strip.append(kind, &mut self.next);
            added = true;
        }
        conversation.strip.select(active);
        if added && self.key == key {
            self.after_move(cx);
        }
    }

    /// Marks the conversation in view's panel as asked for: what you open is what it starts on.
    fn asked(&mut self, cx: &mut Context<Self>) {
        self.conversation(cx).started = true;
    }

    fn current(&self) -> Option<&Conversation> {
        self.conversations.get(&self.key)
    }

    /// The box of the computer the conversation in view runs on (this window's without one).
    fn computer(&self) -> &BoxClient {
        self.current().and_then(|conversation| conversation.client.as_ref()).unwrap_or(&self.client)
    }

    /// The conversation in view's tabs.
    pub fn strip(&self) -> Option<&Strip> {
        self.current().map(|conversation| &conversation.strip)
    }

    pub(crate) fn selection(&self, cx: &App) -> Option<Selection> {
        let conversation = self.current().filter(|c| c.started)?;
        if let Some(browser) = self.browser() {
            let view = browser.read(cx);
            let page = match view.agent_target() {
                Some(target) => BrowserPage::Agent(target.to_owned()),
                None => BrowserPage::Personal(view.panel_id().map(str::to_owned)),
            };
            return Some(Selection::Browser(page));
        }
        // (A changed job is opened from its line.)
        Some(Selection::Tab(conversation.strip.active().kind.clone())).filter(|selection| *selection != Selection::Tab(Kind::Job))
    }

    /// Seed a fresh strip once. Existing tabs and their live views win on later visits.
    pub(crate) fn restore_selection(&mut self, selection: &Selection, cx: &mut Context<Self>) {
        if self.conversation(cx).started { return; }
        self.asked(cx);
        self.from_last_time = true;
        match selection {
            Selection::Tab(kind) => self.open(kind.clone(), cx),
            Selection::Browser(page) => self.show_browser_page(page.clone(), cx),
        }
        self.from_last_time = false;
    }

    /// The tab showing as it was last time (shots).
    #[cfg(feature = "stand-in")]
    pub fn restore_tab(&mut self, kind: Kind, cx: &mut Context<Self>) {
        self.restore_selection(&Selection::Tab(kind), cx);
    }

    /// The tab showing.
    pub fn active(&self) -> Option<&Tab> {
        self.strip().map(Strip::active)
    }

    /// The name tab `id` of the conversation in view goes by, as its strip draws it.
    pub fn tab_title(&self, id: u64, cx: &App) -> Option<SharedString> {
        let conversation = self.current()?;
        let tab = conversation.strip.tabs().iter().find(|tab| tab.id == id)?;
        Some(Self::title(conversation, tab, cx))
    }

    /// The folder the conversation in view works in.
    pub fn place(&self) -> Option<&Place> {
        self.current().and_then(|conversation| conversation.place.as_ref())
    }

    pub fn is_shown(&self) -> bool {
        self.shown
    }

    /// The conversation in view's Changes, while its tab's open.
    pub fn changes(&self) -> Option<Entity<ChangesView>> {
        self.current()?.views.values().find_map(|view| match view {
            View::Changes(view) => Some(view.clone()),
            _ => None,
        })
    }

    /// The conversation in view's Branches, while its tab's open.
    pub fn branches(&self) -> Option<Entity<BranchesView>> {
        self.current()?.views.values().find_map(|view| match view {
            View::Branches(view) => Some(view.clone()),
            _ => None,
        })
    }

    /// The conversation in view's files, once a Files or file tab has opened.
    pub fn files(&self) -> Option<Entity<FilesView>> {
        self.current()?.files.clone()
    }

    /// The file tab showing.
    pub fn file(&self) -> Option<Entity<FileView>> {
        let conversation = self.current()?;
        match conversation.views.get(&conversation.strip.active().id) {
            Some(View::File(view)) => Some(view.clone()),
            _ => None,
        }
    }

    /// What the New tab page's search found.
    pub fn found(&self) -> Option<&(String, Load<kuvo_box::find::Found>)> {
        self.found.as_ref()
    }

    pub fn search(&self) -> &Entity<TextField> {
        &self.search
    }

    /// The conversation in view, and its folder (none: a session with no folder, or none open),
    /// on whichever of your computers it is: its tabs use `client`, that computer's box (none:
    /// this window's own); `bot`: a bot's own conversation.
    pub fn set_conversation_on(&mut self, key: Option<String>, place: Option<Place>, client: Option<BoxClient>, bot: bool, cx: &mut Context<Self>) {
        let same_client = |conversation: Option<&Conversation>| match (conversation.and_then(|conversation| conversation.client.as_ref()), client.as_ref()) {
            (None, None) => true,
            (Some(was), Some(now)) => was.same_connection(now),
            _ => false,
        };
        if self.key == key && self.place() == place.as_ref() && same_client(self.current()) {
            self.update_search_placeholder(cx);
            self.discover_browser_tabs(cx);
            return;
        }
        if !same_client(self.conversations.get(&key)) {
            // (Its computer changed: its tabs' views were the other box's, made again.)
            if let Some(conversation) = self.conversations.get_mut(&key) {
                conversation.views.clear();
                conversation.files = None;
                conversation.subscriptions.clear();
                conversation.browser_discovered = false;
                conversation.browser_discovering = false;
                conversation.sides_discovered = false;
                conversation.sides_follow = None;
                conversation.closed_during_discovery.clear();
                let browser_ids: Vec<_> = conversation.strip.tabs().iter().filter(|tab| matches!(tab.kind, Kind::Browser(_))).map(|tab| tab.id).collect();
                for id in browser_ids { conversation.strip.close(id, &mut self.next); }
            }
        }
        // A conversation whose panel was never opened has no tab state to restore.
        if self.key != key && self.current().is_some_and(|panel| !panel.started && panel.strip.is_fresh()) {
            self.conversations.remove(&self.key);
        }
        self.key = key;
        // (What that computer can do, read where it isn't yet: the New tab page offers it.)
        if let Some(client) = client.clone().filter(|client| client.gate() == kuvo_box::gate::Gate::Unknown) {
            if self.live {
                let read = cx.background_executor().spawn(async move { client.connect().is_ok() });
                cx.spawn(async move |this, cx| {
                    if read.await {
                        this.update(cx, |this, cx| { this.update_search_placeholder(cx); this.discover_browser_tabs(cx); cx.notify(); }).ok();
                    }
                })
                .detach();
            } else {
                let _ = client.connect();
            }
        }
        self.conversation(cx).client = client;
        self.conversation(cx).bot = bot;
        self.conversation(cx).place = place;
        self.update_search_placeholder(cx);
        self.search.update(cx, |field, cx| field.set_text("", cx));
        self.found = None;
        self.start();
        self.discover_browser_tabs(cx);
        self.reveal_active();
        self.tell(cx);
        cx.notify();
    }

    /// The computer the conversation in view is on, by its key where it's another of yours (none:
    /// this window's own) and by name (none: this one), for its side chats' model chips and
    /// delivery.
    pub fn set_computer(&mut self, key: Option<String>, on: Option<String>, cx: &mut Context<Self>) {
        let conversation = self.conversation(cx);
        if (&conversation.on_key, &conversation.on) == (&key, &on) {
            return;
        }
        conversation.on_key = key.clone();
        conversation.on = on.clone();
        for view in conversation.views.values() {
            if let View::SideChat(view) = view {
                view.update(cx, |view, cx| view.set_on(key.clone(), on.clone(), cx));
            }
        }
    }

    /// The conversation in view's rented computer being woken (its view's): its tabs that work there
    /// say so too, and read again once it's back.
    pub fn set_waking(&mut self, waking: Option<Entity<crate::waking::Waking>>, cx: &mut Context<Self>) {
        if self.waking.as_ref().map(|(shown, ..)| shown.entity_id()) == waking.as_ref().map(|waking| waking.entity_id()) {
            return;
        }
        self.waking = waking.map(|waking| {
            let stood = Stood::of(waking.read(cx));
            let watch = cx.observe(&waking, |this: &mut SidePanel, waking, cx| {
                let now = Stood::of(waking.read(cx));
                let was = this.waking.as_mut().map(|(_, was, _)| std::mem::replace(was, now)).unwrap_or(now);
                this.tell_waking(cx);
                if was.waking && !now.waking || !was.up && now.up {
                    this.woke(cx);
                }
                cx.notify();
            });
            (waking, stood, watch)
        });
        self.tell_waking(cx);
        cx.notify();
    }

    /// The conversation in view's computer is on its way: what it's woken for only waits.
    fn is_coming(&self, cx: &App) -> bool {
        self.waking.as_ref().is_some_and(|(waking, ..)| waking.read(cx).is_coming())
            || matches!(&self.opening, Some((key, Opening::Waking { .. })) if *key == self.key)
    }

    /// Its views that show what they have meanwhile, told: that it wakes is said once, over them.
    fn tell_waking(&mut self, cx: &mut Context<Self>) {
        let coming = self.is_coming(cx);
        let Some(conversation) = self.current() else { return };
        if let Some(files) = &conversation.files {
            files.update(cx, |files, cx| files.set_waking(coming, cx));
        }
        for view in conversation.views.values() {
            match view {
                View::Changes(view) => view.update(cx, |view, cx| view.set_waking(coming, cx)),
                View::Branches(view) => view.update(cx, |view, _| view.set_waking(coming)),
                _ => {}
            }
        }
    }

    /// Whether the tab showing works on the conversation's computer and has nothing to show yet.
    fn waits(&self, conversation: &Conversation, cx: &App) -> bool {
        let tab = conversation.strip.active();
        if tab.kind == Kind::Files {
            return conversation.place.is_some() && conversation.files.as_ref().is_some_and(|files| !files.read(cx).has_read());
        }
        match conversation.views.get(&tab.id) {
            Some(View::File(view)) => view.read(cx).read().ready().is_none(),
            Some(View::Changes(view)) => conversation.place.is_some() && view.read(cx).files().ready().is_none(),
            Some(View::Branches(view)) => conversation.place.is_some() && view.read(cx).branches().ready().is_none(),
            Some(View::Process(view)) => !view.read(cx).has_read(),
            Some(View::Subagents(view)) => !view.read(cx).has_read(cx),
            Some(View::Terminal(view)) => !view.read(cx).has_run(),
            Some(View::Browser(view)) => view.read(cx).state() != crate::browser_view::BrowserState::Open,
            Some(View::SideChat(_) | View::Job(_)) | None => false,
        }
    }

    /// Wakes the conversation's computer for the tab showing, which reads or starts what it waits
    /// for once it's up.
    fn wake_for_tab(&mut self, cx: &mut Context<Self>) {
        let (client, key) = (self.computer().clone(), self.key.clone());
        let task = cx.spawn({
            let key = key.clone();
            async move |this, cx| {
                let up = client.wake().await;
                this.update(cx, |this, cx| {
                    if !matches!(&this.opening, Some((at, Opening::Waking { .. })) if *at == key) {
                        return;
                    }
                    let there = this.key == key;
                    match up {
                        Ok(()) => {
                            this.opening = None;
                            this.tell_waking(cx);
                            // (Another conversation in view: its tabs are read as it shows again.)
                            if there {
                                this.woke(cx);
                            }
                        }
                        Err(error) => {
                            this.opening = Some((key, Opening::Failed(error.to_string())));
                            this.tell_waking(cx);
                        }
                    }
                    cx.notify();
                })
                .ok();
            }
        });
        self.opening = Some((key, Opening::Waking { _task: task }));
        self.tell_waking(cx);
        cx.notify();
    }

    /// The user opened the tab showing: where its computer sleeps and nothing of it is kept here,
    /// it's woken for it. (A terminal and a file ask for it themselves.)
    fn opened_by_user(&mut self, cx: &mut Context<Self>) {
        if self.from_last_time || !self.computer().asleep() || self.waking.as_ref().is_some_and(|(waking, ..)| waking.read(cx).wake().is_some()) {
            return;
        }
        if self.current().is_some_and(|conversation| self.waits(conversation, cx)) {
            self.wake_for_tab(cx);
        }
    }

    /// Its rented computer is back: what couldn't be read or started on it, again (once it shows:
    /// what's hidden asks the box nothing).
    fn woke(&mut self, cx: &mut Context<Self>) {
        if !self.shown {
            self.woke_hidden = true;
            return;
        }
        self.opening = None;
        let up = self.waking.as_ref().is_some_and(|(waking, ..)| waking.read(cx).is_up());
        let Some(conversation) = self.conversations.get(&self.key) else { return };
        if let Some(files) = &conversation.files {
            files.update(cx, |files, cx| files.retry_unread(cx));
        }
        for view in conversation.views.values() {
            match view {
                View::File(view) if matches!(view.read(cx).read(), Load::Failed(_)) => view.update(cx, |view, cx| view.reload(cx)),
                View::Terminal(view) => view.update(cx, |view, cx| view.start_if_never_started(up, cx)),
                View::Changes(view) => view.update(cx, |view, cx| view.retry_unread(cx)),
                View::Branches(view) if view.read(cx).branches().ready().is_none() => view.update(cx, |view, cx| view.read_again(cx)),
                View::Process(view) => view.update(cx, |view, cx| view.retry_unread(cx)),
                View::Subagents(view) => view.update(cx, |view, cx| view.retry_unread(cx)),
                View::Browser(view) => view.update(cx, |view, cx| view.retry_unconnected(cx)),
                // (A side chat follows its conversation, which says its own.)
                View::File(_) | View::Branches(_) | View::SideChat(_) | View::Job(_) => {}
            }
        }
        if matches!(self.found, Some((_, Load::Failed(_)))) {
            self.find(cx);
        }
    }

    /// Whether it's on screen: what's hidden asks the box nothing.
    pub(crate) fn set_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        if self.visible == visible { return; }
        self.visible = visible;
        self.tell(cx);
    }

    pub fn set_shown(&mut self, shown: bool, cx: &mut Context<Self>) {
        if self.shown == shown {
            return;
        }
        self.shown = shown;
        if shown && std::mem::take(&mut self.woke_hidden) {
            self.woke(cx);
        }
        self.update_search_placeholder(cx);
        self.start();
        self.discover_browser_tabs(cx);
        self.tell(cx);
        cx.notify();
    }

    fn existing_browser(&self, kind: &Kind) -> Option<u64> {
        if !matches!(kind, Kind::Browser(_)) {
            return None;
        }
        let current = self.current()?;
        if !current
            .client
            .as_ref()
            .unwrap_or(&self.client)
            .advertises(kuvo_box::browser_view::OVERVIEW)
        {
            return None;
        }
        current
            .strip
            .tabs()
            .iter()
            .find(|tab| matches!(tab.kind, Kind::Browser(_)))
            .map(|tab| tab.id)
    }

    /// Shows `kind` in the conversation in view: its tab, or a new one.
    pub fn open(&mut self, kind: Kind, cx: &mut Context<Self>) {
        self.asked(cx);
        if let Some(id) = self.existing_browser(&kind) {
            self.select(id, cx);
            return;
        }
        let next = &mut self.next;
        self.conversations.get_mut(&self.key).expect("made above").strip.open(kind, next);
        self.after_move(cx);
        self.opened_by_user(cx);
    }

    /// Shows the page an ask is about in the conversation's browser: the tab it has, or a new one.
    pub fn show_asked_page(&mut self, page: &str, ask: &str, cx: &mut Context<Self>) {
        self.open(Kind::Browser(0), cx);
        if let Some(view) = self.browser() {
            view.update(cx, |view, cx| view.show_for_ask(page, ask, cx));
        }
    }

    /// Whether the browser page `target` is what's on screen here.
    pub fn shows_page(&self, target: &str, cx: &App) -> bool {
        self.shown && self.browser().is_some_and(|view| view.read(cx).page().is_some_and(|page| page.target_id == target))
    }

    /// Shows a bot's job as a change of it left it, in the place of the one shown before.
    pub fn open_job(&mut self, view: Entity<job::JobView>, cx: &mut Context<Self>) {
        self.open(Kind::Job, cx);
        let conversation = self.conversations.get_mut(&self.key).expect("open");
        let id = conversation.strip.active().id;
        conversation.views.insert(id, View::Job(view));
        cx.notify();
    }

    /// The changed job showing.
    pub fn job(&self) -> Option<Entity<job::JobView>> {
        let conversation = self.current()?;
        match conversation.views.get(&conversation.strip.active().id) {
            Some(View::Job(view)) => Some(view.clone()),
            _ => None,
        }
    }

    /// Opens `path` from a conversation: a local `.html` or `.htm` regular file in the conversation
    /// computer's isolated Browser preview tab where it has one, any other file in its file viewer.
    pub fn open_file(&mut self, path: &str, cx: &mut Context<Self>) {
        if kuvo_box::shown_files::is_page(path) {
            // (One there already is told before it's on screen: nothing else shows on the way.)
            let view = self.existing_browser(&Kind::Browser(0)).and_then(|id| match self.current()?.views.get(&id)? {
                View::Browser(view) => Some(view.clone()),
                _ => None,
            });
            if let Some(view) = &view {
                view.update(cx, |view, cx| view.show_open_page(path, false, cx));
            }
            self.open(Kind::Browser(0), cx);
            if let Some(view) = self.browser().filter(|_| view.is_none()) {
                view.update(cx, |view, cx| view.show_open_page(path, true, cx));
            }
            return;
        }
        let client = self.current().and_then(|conversation| conversation.client.clone()).unwrap_or_else(|| self.client.clone());
        let preview = client.advertises(kuvo_box::browser_view::FEATURE)
            && client.advertises(kuvo_box::browser_view::PREVIEW_TABS)
            && client.advertises(kuvo_box::browser_view::OVERVIEW);
        if opens_as_page(path, preview) {
            let uri = kuvo_box::pictures::file_uri(path);
            let path = path.to_owned();
            let key = self.key.clone();
            run(
                self,
                self.live,
                cx,
                move || client.file_info(&uri).is_ok(),
                move |this, regular, cx| {
                    if this.key != key {
                        return;
                    }
                    if regular {
                        this.open_preview_page(&path, cx);
                    } else {
                        this.open(Kind::File(path), cx);
                    }
                },
            );
            return;
        }
        self.open(Kind::File(path.to_owned()), cx);
    }

    fn open_preview_page(&mut self, path: &str, cx: &mut Context<Self>) {
        self.open(Kind::Browser(0), cx);
        if let Some(browser) = self.browser() {
            browser.update(cx, |view, cx| view.open_preview(path.to_owned(), cx));
        }
    }

    /// Shows Files at a folder an agent showed (#5544): opened down to it and selected.
    pub fn reveal_folder(&mut self, folder: &str, cx: &mut Context<Self>) {
        self.open(Kind::Files, cx);
        if let Some(files) = self.files() {
            files.update(cx, |files, cx| files.reveal(folder, cx));
        }
    }

    /// Puts `kind` in the showing tab's place (a tile on the New tab page, a file picked in Files).
    pub fn replace_active(&mut self, kind: Kind, cx: &mut Context<Self>) {
        if let Some(id) = self.existing_browser(&kind) {
            if let Some(new) = self.active().filter(|tab| tab.kind == Kind::New).map(|tab| tab.id) {
                self.close(new, cx);
            }
            self.select(id, cx);
            return;
        }
        let next = &mut self.next;
        let conversation = self.conversations.get_mut(&self.key).expect("a strip shows");
        let was = conversation.strip.active().id;
        conversation.strip.replace_active(kind, next);
        if conversation.strip.active().id != was {
            if let Some(View::Browser(view)) = conversation.remove_view(was) {
                if conversation.browser_discovering && let Some(id) = view.read(cx).panel_id() {
                    conversation.closed_during_discovery.insert(id.to_owned());
                }
                view.update(cx, |view, cx| view.close_tab(cx));
            }
        }
        self.after_move(cx);
        self.opened_by_user(cx);
    }

    /// Shows what the conversation sent you to.
    pub fn arrive(&mut self, arrival: Arrival, cx: &mut Context<Self>) {
        match arrival {
            Arrival::Process { session, command } => {
                let id = command.id.clone();
                self.commands.insert(id.clone(), command);
                self.open(Kind::Process { session, command: id }, cx);
            }
            Arrival::SideChat(session) => {
                // (One put away comes back: its tab comes back with the conversation again.)
                if self.conversations.get_mut(&self.key).is_some_and(|conversation| conversation.sides_archived.remove(&session)) {
                    self.put_away_side_chat(&session, false, cx);
                }
                self.open(Kind::SideChat(Some(session)), cx);
            }
            Arrival::NewSideChat(quote) => {
                self.open(Kind::SideChat(None), cx);
                if let Some(view) = self.side_chat() {
                    view.update(cx, |view, cx| view.quote(&quote, cx));
                }
            }
            Arrival::Subagents(open) => {
                self.open(Kind::Subagents, cx);
                if let Some(view) = self.subagents() {
                    view.update(cx, |view, cx| match &open {
                        Some(session) => view.open(session, cx),
                        None => view.back(cx),
                    });
                }
            }
        }
    }

    /// The conversation in view's Subagents, while its tab's open.
    pub fn subagents(&self) -> Option<Entity<SubagentsView>> {
        self.current()?.views.values().find_map(|view| match view {
            View::Subagents(view) => Some(view.clone()),
            _ => None,
        })
    }

    /// The browser tab showing.
    pub fn browser(&self) -> Option<Entity<crate::browser_view::BrowserView>> {
        let conversation = self.current()?;
        match conversation.views.get(&conversation.strip.active().id) {
            Some(View::Browser(view)) => Some(view.clone()),
            _ => None,
        }
    }

    /// The terminal tab showing.
    pub fn terminal(&self) -> Option<Entity<crate::terminal::TerminalView>> {
        let conversation = self.current()?;
        match conversation.views.get(&conversation.strip.active().id) {
            Some(View::Terminal(view)) => Some(view.clone()),
            _ => None,
        }
    }

    /// The side chat tab showing.
    pub fn side_chat(&self) -> Option<Entity<SideChatView>> {
        let conversation = self.current()?;
        match conversation.views.get(&conversation.strip.active().id) {
            Some(View::SideChat(view)) => Some(view.clone()),
            _ => None,
        }
    }

    /// The process tab showing.
    pub fn process(&self) -> Option<Entity<ProcessView>> {
        let conversation = self.current()?;
        match conversation.views.get(&conversation.strip.active().id) {
            Some(View::Process(view)) => Some(view.clone()),
            _ => None,
        }
    }

    /// Opens the New tab page.
    pub fn open_new(&mut self, cx: &mut Context<Self>) {
        let next = &mut self.next;
        self.conversations.get_mut(&self.key).expect("a strip shows").strip.open_new(next);
        self.after_move(cx);
    }

    /// Shows the tab numbered `id`.
    pub fn select(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.conversations.get_mut(&self.key).is_some_and(|conversation| conversation.strip.select(id)) {
            self.after_move(cx);
        }
    }

    /// Closes every tab but the one numbered `id`, which shows.
    pub fn close_others(&mut self, id: u64, cx: &mut Context<Self>) {
        // (Shown first: closing those beside it then opens none of them.)
        self.select(id, cx);
        self.close_each(|tab| tab.id != id, cx);
    }

    /// Closes every tab: the New tab page is left.
    pub fn close_all(&mut self, cx: &mut Context<Self>) {
        let Some(active) = self.active().map(|tab| tab.id) else { return };
        self.close_each(|tab| tab.id != active, cx);
        self.close(active, cx);
    }

    fn close_each(&mut self, which: impl Fn(&Tab) -> bool, cx: &mut Context<Self>) {
        let ids: Vec<u64> = self.current().map(|conversation| conversation.strip.tabs().iter().filter(|tab| which(tab)).map(|tab| tab.id).collect()).unwrap_or_default();
        for id in ids {
            self.close(id, cx);
        }
    }

    /// The window says how it's drawn (`workspace::fill`).
    pub(crate) fn set_filled(&mut self, filled: bool, behind: Option<crate::dots::Dot>, room: Option<Pixels>, cx: &mut Context<Self>) {
        if (self.filled, self.behind, self.room) != (filled, behind, room) {
            (self.filled, self.behind, self.room) = (filled, behind, room);
            cx.notify();
        }
    }

    /// Where the keyboard goes as the panel takes the window: the tab's own place for it, where it
    /// has one.
    pub(crate) fn keyboard(&self, cx: &App) -> FocusHandle {
        let view = self.current().and_then(|conversation| conversation.views.get(&conversation.strip.active().id));
        match view {
            Some(View::Terminal(view)) => view.focus_handle(cx),
            Some(View::Browser(view)) => view.focus_handle(cx),
            _ => self.focus.clone(),
        }
    }

    /// What a right click on a tab offers.
    fn tab_menu(this: &gpui::WeakEntity<Self>, id: u64, alone: bool, cx: &mut App) -> Entity<Menu> {
        let entry = |words: &'static str, close: fn(&mut Self, u64, &mut Context<Self>)| {
            let this = this.clone();
            MenuEntry::new(words).on_select(move |_, cx| {
                this.update(cx, |this, cx| close(this, id, cx)).ok();
            })
        };
        let entries = [
            entry("Close", Self::close),
            entry("Close Others", Self::close_others).disabled(alone),
            entry("Close All", |this, _, cx| this.close_all(cx)),
        ];
        cx.new(|cx| entries.into_iter().fold(Menu::new(cx), Menu::entry))
    }

    /// Closes the tab numbered `id`, and what it had open.
    pub fn close(&mut self, id: u64, cx: &mut Context<Self>) {
        let next = &mut self.next;
        let Some(conversation) = self.conversations.get_mut(&self.key) else { return };
        if let Some(closed) = conversation.strip.close(id, next) {
            // A side chat's tab closed: put away on its box, so it doesn't come back by itself.
            let side = match &closed.kind { Kind::SideChat(Some(side)) => Some(side.clone()), _ => None };
            if let Some(side) = &side {
                conversation.sides_archived.insert(side.clone());
            }
            if let Some(View::Browser(view)) = conversation.remove_view(id) {
                if conversation.browser_discovering && let Some(id) = view.read(cx).panel_id() {
                    conversation.closed_during_discovery.insert(id.to_owned());
                }
                view.update(cx, |view, cx| view.close_tab(cx));
            }
            if let Some(side) = side {
                self.put_away_side_chat(&side, true, cx);
            }
            self.after_move(cx);
        }
    }

    /// Puts a side chat away on its box (`archived`: its tab closed), or brings it back.
    fn put_away_side_chat(&mut self, side: &str, archived: bool, cx: &mut Context<Self>) {
        let client = self.current().and_then(|conversation| conversation.client.clone()).unwrap_or_else(|| self.client.clone());
        let side = side.to_owned();
        if !self.live {
            let _ = client.archive_session(&side, archived);
            return;
        }
        cx.background_executor().spawn(async move { client.archive_session(&side, archived) }).detach();
    }

    /// The showing tab moved: its view made where it's new, each told whether it's on screen, and
    /// what it needs read.
    /// The tab showing, in view in the strip.
    fn reveal_active(&self) {
        if let Some(conversation) = self.current() {
            let strip = &conversation.strip;
            if strip.active().kind != Kind::New {
                let at = strip.tabs().iter().filter(|tab| tab.kind != Kind::New).position(|tab| tab.id == strip.active().id);
                if let Some(at) = at {
                    self.tab_scroll.scroll_to_item(at);
                }
            }
        }
    }

    fn after_move(&mut self, cx: &mut Context<Self>) {
        self.reveal_active();
        self.keep_last(cx);
        self.ensure_view(cx);
        self.tell(cx);
        // The New tab page takes the keyboard as it shows (once drawn).
        self.focus_search = self.current().is_some_and(|conversation| conversation.strip.active().kind == Kind::New);
        if self.focus_search { self.update_search_placeholder(cx); }
        cx.notify();
    }

    /// The kind of tab showing is the one the next conversation's panel starts on, now and the next
    /// time Kuvo opens. One that has to be made (a terminal, a page, a side chat) changes nothing.
    fn keep_last(&mut self, cx: &mut Context<Self>) {
        let tab = match self.current().map(|conversation| &conversation.strip.active().kind) {
            Some(Kind::Changes) => PanelTab::Changes,
            Some(Kind::Files | Kind::File(_)) => PanelTab::Files,
            Some(Kind::Branches) => PanelTab::Branches,
            _ => return,
        };
        self.last = tab;
        crate::yours::keep(crate::yours::Moved::Panel(tab), cx);
    }

    /// Makes the showing tab's view, where it has none yet.
    fn ensure_view(&mut self, cx: &mut Context<Self>) {
        let client = self.current().and_then(|conversation| conversation.client.clone()).unwrap_or_else(|| self.client.clone());
        let (live, last_time, asleep) = (self.live, self.from_last_time, client.asleep());
        let commands = self.commands.clone();
        let key = self.key.clone();
        let Some(conversation) = self.conversations.get_mut(&self.key) else { return };
        let tab = conversation.strip.active().clone();
        if matches!(tab.kind, Kind::Files | Kind::File(_)) && conversation.files.is_none() {
            let tree = cx.new(|cx| FilesView::new(client.clone(), live, cx));
            // A file picked: its own tab (in the Files tab's place, from there).
            conversation.subscriptions.entry(None).or_default().push(cx.subscribe(&tree, |this: &mut SidePanel, _, picked: &files::OpenFile, cx| {
                let kind = Kind::File(picked.0.clone());
                if this.active().is_some_and(|tab| tab.kind == Kind::Files) {
                    this.replace_active(kind, cx);
                } else {
                    this.open(kind, cx);
                }
            }));
            conversation.files = Some(tree);
        }
        match tab.kind {
            Kind::File(path) if !conversation.views.contains_key(&tab.id) => {
                let tree = conversation.files.clone().expect("made above");
                conversation.views.insert(tab.id, View::File(cx.new(|cx| {
                    let view = FileView::new(client, live, path, tree, cx);
                    if last_time || asleep { view.only_read() } else { view }
                })));
            }
            Kind::Process { session, command } if !conversation.views.contains_key(&tab.id) => {
                let known = commands.get(&command).cloned();
                let view = cx.new(|cx| ProcessView::new(client, live, session, command, known, cx));
                conversation.subscriptions.entry(Some(tab.id)).or_default().push(cx.observe(&view, |_, _, cx| cx.notify()));
                conversation.views.insert(tab.id, View::Process(view));
            }
            Kind::Subagents if !conversation.views.contains_key(&tab.id) => {
                let Some(session) = key else { return };
                let view = cx.new(|cx| SubagentsView::new(client, live, session, cx));
                conversation.subscriptions.entry(Some(tab.id)).or_default().push(cx.subscribe(&view, |_, _, event: &subagents::SubagentsEvent, cx| match event {
                    subagents::SubagentsEvent::OpenConversation(session) => cx.emit(PanelEvent::OpenSession(session.clone())),
                }));
                conversation.views.insert(tab.id, View::Subagents(view));
            }
            Kind::Browser(_) if !conversation.views.contains_key(&tab.id) => {
                Self::make_browser_view(conversation, tab.id, key, client, live, BrowserPage::Personal(None), cx);
            }
            Kind::Terminal(_) if !conversation.views.contains_key(&tab.id) => {
                let directory = conversation.place.as_ref().map(|place| place.directory.clone());
                let view = cx.new(|cx| if last_time || asleep { crate::terminal::TerminalView::not_started(client, live, directory, cx) } else { crate::terminal::TerminalView::new(client, live, directory, cx) });
                let id = tab.id;
                conversation.subscriptions.entry(Some(tab.id)).or_default().push(cx.subscribe(&view, move |this: &mut SidePanel, _, event: &crate::terminal::TerminalEvent, cx| match event {
                    // A new terminal in the ended one's place.
                    crate::terminal::TerminalEvent::Restart => {
                        let next = &mut this.next;
                        if let Some(conversation) = this.conversations.get_mut(&this.key)
                            && conversation.strip.select(id)
                        {
                            let kind = Kind::Terminal(*next + 1);
                            conversation.strip.replace_active(kind, next);
                            conversation.remove_view(id);
                        }
                        this.after_move(cx);
                        this.opened_by_user(cx);
                    }
                    crate::terminal::TerminalEvent::Changed => cx.notify(),
                }));
                conversation.views.insert(tab.id, View::Terminal(view));
            }
            Kind::SideChat(session) if !conversation.views.contains_key(&tab.id) => {
                let Some(main) = key.clone() else { return };
                let (on_key, on, home) = (conversation.on_key.clone(), conversation.on.clone(), self.client.clone());
                let view = cx.new(|cx| SideChatView::new(client, home, live, main, session, (on_key, on), cx));
                let id = tab.id;
                // The start can arrive after another conversation has taken the panel.
                conversation.subscriptions.entry(Some(tab.id)).or_default().push(cx.subscribe(&view, move |this: &mut SidePanel, _, event: &side_chat::SideChatEvent, cx| match event {
                    side_chat::SideChatEvent::Started(session) => {
                        if let Some(conversation) = this.conversations.get_mut(&key) {
                            conversation.strip.set_kind(id, Kind::SideChat(Some(session.clone())));
                        }
                        cx.notify();
                    }
                    side_chat::SideChatEvent::Integration { id, computer } => cx.emit(PanelEvent::Integration { id: id.clone(), computer: computer.clone() }),
                    side_chat::SideChatEvent::Plans(asked) => cx.emit(PanelEvent::Plans(asked.clone())),
                    side_chat::SideChatEvent::Accounts(at) => cx.emit(PanelEvent::Accounts(at.clone())),
                }));
                conversation.subscriptions.entry(Some(tab.id)).or_default().push(cx.observe(&view, |_, _, cx| cx.notify()));
                conversation.views.insert(tab.id, View::SideChat(view));
            }
            Kind::Changes if !conversation.views.contains_key(&tab.id) => {
                let view = cx.new(|cx| ChangesView::new(client, live, cx));
                conversation.subscriptions.entry(Some(tab.id)).or_default().push(cx.subscribe(&view, |this: &mut SidePanel, _, event: &changes::ChangesEvent, cx| match event {
                    changes::ChangesEvent::ShowBranches => this.open(Kind::Branches, cx),
                }));
                conversation.views.insert(tab.id, View::Changes(view));
            }
            Kind::Branches if !conversation.views.contains_key(&tab.id) => {
                conversation.views.insert(tab.id, View::Branches(cx.new(|cx| BranchesView::new(client, live, cx))));
            }
            _ => {}
        }
    }

    // Bind each browser view to its own page before it can be selected. Agent pages
    // selected from the existing page chooser get a non-owning view of their own.
    fn make_browser_view(conversation: &mut Conversation, id: u64, key: Option<String>, client: BoxClient, live: bool, page: BrowserPage, cx: &mut Context<Self>) {
        use crate::browser_view::{BrowserEvent, BrowserView};
        let group = key.clone().unwrap_or_default();
        let managed = client.advertises(kuvo_box::browser_view::PANEL_TABS);
        let overview = client.advertises(kuvo_box::browser_view::OVERVIEW);
        let view = cx.new(|cx| match page {
            _ if overview => BrowserView::for_conversation(client, live, key.clone(), cx),
            BrowserPage::Agent(target) => BrowserView::new_agent_page(client, live, group, target, cx),
            BrowserPage::Personal(tab) if managed => BrowserView::new_panel(client, live, group, tab, cx),
            BrowserPage::Personal(_) => BrowserView::new(client, live, cx),
        });
        if !overview {view.update(cx, |view, cx| view.set_shown(false, cx));}
        conversation.subscriptions.entry(Some(id)).or_default().push(cx.subscribe(&view, move |this: &mut SidePanel, _, event: &BrowserEvent, cx| {
            match event {
                BrowserEvent::Changed => cx.notify(),
                BrowserEvent::SelectPanelTab(id) if this.key == key => this.show_browser_page(BrowserPage::Personal(Some(id.clone())), cx),
                BrowserEvent::SelectAgentTab(target) if this.key == key => this.show_browser_page(BrowserPage::Agent(target.clone()), cx),
                BrowserEvent::PreviewFailed(path) if this.key == key => this.open(Kind::File(path.clone()), cx),
                _ => {}
            }
        }));
        conversation.views.insert(id, View::Browser(view));
    }

    fn show_browser_page(&mut self, page: BrowserPage, cx: &mut Context<Self>) {
        let client = self.current().and_then(|c| c.client.clone()).unwrap_or_else(|| self.client.clone());
        let Some(conversation) = self.conversations.get_mut(&self.key) else { return };
        let known = conversation.views.iter().find_map(|(id, view)| {
            let View::Browser(view) = view else { return None };
            let view = view.read(cx);
            match &page {
                BrowserPage::Personal(Some(tab)) if view.panel_id() == Some(tab.as_str()) => Some(*id),
                BrowserPage::Agent(target) if view.agent_target() == Some(target.as_str()) => Some(*id),
                _ => None,
            }
        });
        if let Some(id) = known {
            conversation.strip.select(id);
        } else {
            let id = conversation.strip.open(Kind::Browser(0), &mut self.next);
            Self::make_browser_view(conversation, id, self.key.clone(), client, self.live, page, cx);
        }
        self.after_move(cx);
    }

    /// Hands each view its conversation's folder, and whether it's the one on screen.
    fn tell(&mut self, cx: &mut Context<Self>) {
        self.ensure_view(cx);
        let key = self.key.clone();
        let shown = self.shown && self.visible;
        if shown { self.discover_side_chats(cx); }
        for (at, conversation) in &mut self.conversations {
            let here = shown && *at == key;
            if !here { conversation.sides_follow = None; }
            let active = conversation.strip.active();
            let mut tree = here && matches!(active.kind, Kind::Files);
            for (id, view) in &conversation.views {
                let on = here && *id == active.id;
                match view {
                    View::Job(_) => {}
                    View::File(view) => view.update(cx, |view, cx| {
                        view.set_place(conversation.place.clone(), on, cx);
                        if on { tree = view.tree_shown(); }
                    }),
                    View::Process(view) => view.update(cx, |view, cx| view.set_shown(on, cx)),
                    View::Subagents(view) => view.update(cx, |view, cx| view.set_shown(on, cx)),
                    View::SideChat(view) => view.update(cx, |view, cx| view.set_shown(on, cx)),
                    View::Terminal(view) => view.update(cx, |view, cx| view.set_shown(on, cx)),
                    View::Browser(view) => view.update(cx, |view, cx| view.set_shown(on, cx)),
                    View::Changes(view) => view.update(cx, |view, cx| view.set_place(conversation.place.clone(), on, cx)),
                    View::Branches(view) => view.update(cx, |view, cx| view.set_place(conversation.place.clone(), on, cx)),
                }
            }
            if let Some(files) = &conversation.files {
                files.update(cx, |view, cx| view.set_place(conversation.place.clone(), tree, cx));
            }
        }
        self.tell_waking(cx);
    }

    fn web_search_available(&self) -> bool {
        self.current().and_then(|conversation| conversation.client.as_ref()).unwrap_or(&self.client)
            .advertises(kuvo_box::browser_view::PANEL_TABS)
    }

    fn update_search_placeholder(&mut self, cx: &mut Context<Self>) {
        let web = self.web_search_available();
        if web { self.found = None; }
        self.search.update(cx, |field, cx| {
            let words = if web { "Search the web or type an address" } else { "Search files" };
            if field.placeholder_text() != words {
                field.set_placeholder(words);
                cx.notify();
            }
        });
    }

    /// A new tab's field sends an address or search to its new personal browser tab.
    /// COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
    /// Older computers without personal browser tabs keep their previous file search.
    fn searched(&mut self, event: &kuvo_ui::text_field::TextFieldEvent, cx: &mut Context<Self>) {
        use kuvo_ui::text_field::TextFieldEvent;
        if self.web_search_available() {
            match event {
                TextFieldEvent::Submit(input) if !input.trim().is_empty() && self.active().is_some_and(|tab| tab.kind == Kind::New) => {
                    self.replace_active(Kind::Browser(0), cx);
                    if let Some(view) = self.browser() {
                        view.update(cx, |view, cx| view.open_address(input.trim().to_owned(), cx));
                    }
                    self.search.update(cx, |field, cx| field.set_text("", cx));
                }
                TextFieldEvent::Cancel => self.search.update(cx, |field, cx| field.set_text("", cx)),
                _ => {}
            }
            return;
        }
        match event {
            TextFieldEvent::Changed => self.find(cx),
            TextFieldEvent::Submit(_) => {
                let first = self.found.as_ref().and_then(|(_, found)| found.ready()).and_then(|found| found.files.first()).map(|file| file.path.clone());
                if let Some(path) = first {
                    self.replace_active(Kind::File(path), cx);
                }
            }
            TextFieldEvent::Cancel => self.search.update(cx, |field, cx| field.set_text("", cx)),
        }
    }

    fn find(&mut self, cx: &mut Context<Self>) {
        let query = self.search.read(cx).text().trim().to_owned();
        let place = self.place().cloned();
        let (Some(place), false) = (place, query.is_empty()) else {
            self.found = None;
            cx.notify();
            return;
        };
        let client = self.current().and_then(|conversation| conversation.client.clone()).unwrap_or_else(|| self.client.clone());
        if !client.gate().has(kuvo_box::find::FILES_FIND) {
            return;
        }
        self.found = Some((query.clone(), Load::Loading));
        let asked = query.clone();
        run(self, self.live, cx, move || client.find_files(&place.directory, &asked), move |this, found, cx| {
            if this.found.as_ref().map(|(at, _)| at) != Some(&query) {
                return;
            }
            this.found = Some((query, match found {
                Ok(found) => Load::Ready(found),
                Err(error) => Load::Failed(error.to_string()),
            }));
            cx.notify();
        });
        cx.notify();
    }

    /// A tab's title: the file's name, the command, or what the tool's called.
    fn title(conversation: &Conversation, tab: &Tab, cx: &App) -> SharedString {
        match (&tab.kind, conversation.views.get(&tab.id)) {
            (_, Some(View::Process(view))) => view.read(cx).title(),
            (_, Some(View::Terminal(view))) => view.read(cx).title(),
            (_, Some(View::Browser(view))) => view.read(cx).title(),
            // A side chat: its session's title as its box words it ("Side chat" until it has one).
            (Kind::SideChat(Some(side)), _) => conversation.side_titles.get(side).filter(|title| !title.is_empty()).map_or_else(|| Self::named(tab), |title| title.clone().into()),
            _ => Self::named(tab),
        }
    }

    fn named(tab: &Tab) -> SharedString {
        match &tab.kind {
            Kind::New => "New tab".into(),
            Kind::Job => "Job".into(),
            Kind::Files => "Files".into(),
            Kind::File(path) => path.rsplit('/').next().unwrap_or(path).to_owned().into(),
            Kind::Changes => "Changes".into(),
            Kind::Branches => "Branches".into(),
            Kind::Process { .. } => "Output".into(),
            Kind::Subagents => "Subagents".into(),
            Kind::SideChat(_) => "Side chat".into(),
            Kind::Terminal(_) => "Terminal".into(),
            Kind::Browser(_) => "Browser".into(),
        }
    }

    fn icon(kind: &Kind) -> IconName {
        match kind {
            Kind::New => IconName::Plus,
            Kind::Job => IconName::Pencil,
            Kind::Files => IconName::Folder,
            Kind::File(_) => IconName::File,
            Kind::Changes | Kind::Branches => IconName::Branch,
            Kind::Process { .. } => IconName::Activity,
            Kind::Subagents => IconName::Bot,
            Kind::SideChat(_) => IconName::Message,
            Kind::Terminal(_) => IconName::TerminalWindow,
            Kind::Browser(_) => IconName::Globe,
        }
    }

    /// The strip: each open tab (the showing one a soft glass pill), the tab-like `+` that opens
    /// the New tab page, and the panel's ×.
    fn strip_bar(&self, conversation: &Conversation, cx: &mut Context<Self>) -> AnyElement {
        let strip = &conversation.strip;
        let c = cx.theme().colors.clone();
        let (pill, pill_edge) = { let c = &cx.theme().colors; (c.element, c.border) };
        let fresh = strip.is_fresh();
        let active = strip.active().id;
        let on_new = strip.active().kind == Kind::New;
        let this = cx.entity().downgrade();
        let alone = strip.tabs().iter().filter(|tab| tab.kind != Kind::New).count() < 2;
        // (The New tab page is where `+` goes, not a tab of its own.)
        let tabs = strip.tabs().iter().filter(|tab| tab.kind != Kind::New).map(|tab| {
            let selected = tab.id == active;
            let id = tab.id;
            let closes = !fresh;
            let group = SharedString::from(format!("panel-tab-{id}"));
            let accent = c.accent;
            let drawn = div()
                .id(SharedString::from(format!("panel-tab-{id}")))
                .debug_selector(move || format!("panel-tab-{id}"))
                .group(group.clone())
                .cursor_pointer()
                .flex()
                .items_center()
                .gap(space::S1_5)
                .h(px(28.))
                .pl(space::S2)
                .pr(if closes { space::S1 } else { px(10.) })
                .rounded(radius::NAV)
                .border_1()
                .border_color(gpui::transparent_black())
                // (As wide as its name needs, up to a limit: never squeezed to
                // an icon; where they don't all fit, the strip scrolls, the one showing in view.)
                .flex_none()
                .max_w(px(TAB_WIDEST))
                .when(selected, |d| d.bg(pill).border_color(pill_edge))
                .when(!selected, |d| d.hover(|s| s.bg(c.hover)))
                .tab_index(0)
                .focus_visible(move |s| s.border_color(accent))
                .on_click(cx.listener(move |this, _, _, cx| this.select(id, cx)))
                .on_mouse_down(gpui::MouseButton::Middle, cx.listener(move |this, _, _, cx| {
                    if closes {
                        this.close(id, cx);
                    }
                }))
                .children(match conversation.views.get(&tab.id) {
                    // A process still running: a calm dot in its icon's place.
                    Some(View::Process(view)) if view.read(cx).running() => Some(div().w(px(12.)).flex_none().flex().items_center().justify_center().child(kuvo_ui::small::status_dot(c.success)).into_any_element()),
                    _ => Some(Icon::new(Self::icon(&tab.kind)).size(IconSize::XSmall).color(if selected { c.icon_on } else { c.text_faint }).into_any_element()),
                })
                .child(
                    // (Its name's own width while there's room: it truncates only as the tab narrows.)
                    div()
                        .flex_shrink_1()
                        .min_w_0()
                        .truncate()
                        .text_ui(TypeSize::Caption)
                        .when(selected, |d| d.medium())
                        .text_color(if selected { c.text } else { c.text_muted })
                        .child(Self::title(conversation, tab, cx)),
                )
                .when(closes, |d| {
                    d.child(
                        div()
                            .id(SharedString::from(format!("panel-tab-close-{id}")))
                            .debug_selector(move || format!("panel-tab-close-{id}"))
                            .cursor_pointer()
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .size(px(18.))
                            .rounded(radius::SMALL)
                            .when(!selected, |d| d.opacity(0.).group_hover(group.clone(), |s| s.opacity(1.)))
                            .hover(|s| s.bg(c.hover))
                            .tooltip(|_, cx| kuvo_ui::menu::Tooltip::new("Close Tab").build(cx))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.close(id, cx);
                            }))
                            .child(Icon::new(IconName::Close).size(IconSize::Indicator).color(c.text_faint)),
                    )
                });
            let this = this.clone();
            let menu = ContextMenuArea::new(SharedString::from(format!("panel-tab-menu-{id}")), drawn, move |_, cx| Self::tab_menu(&this, id, alone, cx));
            crate::shot_points::capture(if selected { "panel-tab-showing".into() } else { format!("panel-tab-{id}") }, div().flex_none().child(menu))
        });
        let button = |id: &'static str, icon: IconName, size: IconSize, tip: &'static str| {
            div()
                .id(id)
                .debug_selector(move || id.into())
                .cursor_pointer()
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(26.))
                .rounded(radius::NAV)
                .hover(|s| s.bg(c.hover))
                .tooltip(move |_, cx| kuvo_ui::menu::Tooltip::new(tip).build(cx))
                .child(Icon::new(icon).size(size).color(c.icon))
        };
        div()
            .id("panel-strip")
            .debug_selector(|| "panel-strip".into())
            .flex()
            .flex_none()
            .items_center()
            .gap(space::S1_5)
            .h(STRIP_HEIGHT)
            .px(space::S2)
            .border_b_1()
            .border_color(c.border)
            .child(
                // (Many tabs scroll sideways rather than lose their names; the one showing stays
                // in view.)
                div()
                    .id("panel-tabs")
                    .flex()
                    .flex_shrink_1()
                    .min_w_0()
                    .items_center()
                    .gap(px(2.))
                    .children(tabs)
                    .sideways()
                    .track_scroll(&self.tab_scroll)
                    .with_wheel(),
            )
            .when(!fresh, |d| {
                d.child(
                    div()
                        .id("panel-new-tab")
                        .debug_selector(|| "panel-new-tab".into())
                        .cursor_pointer()
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .size(px(28.))
                        .rounded(radius::NAV)
                        .border_1()
                        .border_color(if on_new { pill_edge } else { gpui::transparent_black() })
                        .when(on_new, |d| d.bg(pill))
                        .when(!on_new, |d| d.hover(|s| s.bg(c.hover)))
                        .tooltip(|_, cx| kuvo_ui::menu::Tooltip::new("New Tab").build(cx))
                        .on_click(cx.listener(|this, _, _, cx| this.open_new(cx)))
                        .child(Icon::new(IconName::Plus).size(IconSize::Nav).color(if on_new { c.icon_on } else { c.text_muted })),
                )
            })
            .child(div().flex_1())
            .child(crate::shot_points::capture("panel-fill".into(), div().flex_none().child(self.fill_button(cx))))
            .child(button("panel-close", IconName::Close, IconSize::XSmall, "Close Panel").on_click(cx.listener(|_, _, _, cx| cx.emit(PanelEvent::Close))))
            .into_any_element()
    }

    /// Fills the window with the panel, or takes it back to its place. What the conversation behind it
    /// has to say meanwhile is on it, as what waits in a hidden sidebar is on its button.
    fn fill_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (icon, words) = if self.filled { (IconName::CollapseEditor, "Shrink Panel") } else { (IconName::ExpandEditor, "Expand Panel") };
        let words = match self.behind {
            Some(crate::dots::Dot::NeedsYou) => "Shrink Panel, the conversation is waiting on you",
            Some(_) => "Shrink Panel, the conversation has a new reply",
            None => words,
        };
        Button::icon_only("panel-fill", icon, words)
            .size(ButtonSize::Small)
            .icon_size(IconSize::XSmall)
            .tooltip_keys("⌥⌘↩")
            .when_some(self.behind, |button, dot| button.dot(dot.color(cx)))
            .on_click(cx.listener(|_, _, _, cx| cx.emit(PanelEvent::Fill)))
    }

    fn body(&self, conversation: &Conversation, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        // (Its computer being woken is said once: in the tab's place while it has nothing to show,
        // else over what it shows. What it couldn't read meanwhile isn't an error.)
        let waits = self.waits(conversation, cx);
        if waits && let Some(page) = self.waking.as_ref().and_then(|(waking, ..)| crate::waking::page(waking, WAKE, cx)).or_else(|| self.asleep(conversation, cx)) {
            return div().flex().flex_col().size_full().child(page).into_any_element();
        }
        let body = self.tab_body(conversation, window, cx);
        let on_computer = matches!(conversation.strip.active().kind, Kind::Files | Kind::File(_) | Kind::Changes | Kind::Branches | Kind::Process { .. } | Kind::Subagents | Kind::Terminal(_) | Kind::Browser(_));
        let said = self.waking.as_ref().filter(|_| on_computer).and_then(|(waking, ..)| crate::waking::said(waking, WAKE, cx));
        let Some(said) = said else { return body };
        let c = cx.theme().colors.clone();
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_none()
                    .h(px(32.))
                    .px(space::S3)
                    .flex()
                    .items_center()
                    .border_b_1()
                    .border_color(c.border)
                    .child(kuvo_ui::NoticeSlot::new("panel-notices", vec![said]).line()),
            )
            .child(div().flex().flex_col().flex_1().min_h_0().child(body))
            .into_any_element()
    }

    /// In the place of a tab whose computer sleeps, with nothing of it kept here: that it does, and
    /// Open, which wakes it.
    fn asleep(&self, conversation: &Conversation, cx: &mut Context<Self>) -> Option<AnyElement> {
        let tab = conversation.strip.active();
        let then = match &tab.kind {
            Kind::Terminal(_) => "A terminal opens here once it’s awake.",
            Kind::File(_) => "The file shows here once it’s awake.",
            Kind::Files => "Its files show here once it’s awake.",
            Kind::Changes => "Its changes show here once it’s awake.",
            Kind::Branches => "Its branches show here once it’s awake.",
            Kind::Process { .. } => "The output shows here once it’s awake.",
            Kind::Subagents => "Its subagents show here once it’s awake.",
            Kind::Browser(_) => "Its browser shows here once it’s awake.",
            Kind::New | Kind::SideChat(_) | Kind::Job => return None,
        };
        let computer = self.computer();
        let wake = cx.listener(|this: &mut SidePanel, _: &gpui::ClickEvent, _: &mut Window, cx: &mut Context<SidePanel>| this.wake_for_tab(cx));
        match self.opening.as_ref().filter(|(key, _)| *key == self.key) {
            Some((_, Opening::Waking { .. })) => Some(kuvo_ui::small::LoadingLabel::new(WAKE, format!("Waking {}…", computer.describe())).fill().into_any_element()),
            _ if !computer.asleep() => None,
            Some((_, Opening::Failed(why))) => Some(kuvo_ui::CouldntLoad::new(WAKE, why.trim_end_matches('.').to_owned()).on_retry(wake).quiet().into_any_element()),
            None => Some(kuvo_ui::CouldntLoad::new("panel-asleep", format!("{} Is on Standby", computer.describe())).then(then).on_retry(wake).retry_label("Open").quiet().into_any_element()),
        }
    }

    fn tab_body(&self, conversation: &Conversation, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let tab = conversation.strip.active();
        let computer = self.computer();
        match (&tab.kind, conversation.views.get(&tab.id)) {
            (Kind::New, _) => new_tab::render(self, computer, conversation.place.as_ref(), window, cx),
            (Kind::Files, _) => match (&conversation.place, &conversation.files) {
                (Some(_), Some(files)) => files.clone().into_any_element(),
                _ => no_folder(),
            },
            (_, Some(View::Job(view))) => view.clone().into_any_element(),
            (_, Some(View::File(view))) => view.clone().into_any_element(),
            (_, Some(View::Process(view))) => view.clone().into_any_element(),
            (_, Some(View::Subagents(view))) => view.clone().into_any_element(),
            (_, Some(View::SideChat(view))) => view.clone().into_any_element(),
            (_, Some(View::Terminal(view))) => div().size_full().pl(space::S3).pt(space::S2).child(view.clone()).into_any_element(),
            (_, Some(View::Browser(view))) => view.clone().into_any_element(),
            (Kind::Changes | Kind::Branches, _) if conversation.place.is_none() => no_folder(),
            (_, Some(View::Changes(view))) => view.clone().into_any_element(),
            (_, Some(View::Branches(view))) => view.clone().into_any_element(),
            _ => new_tab::render(self, computer, conversation.place.as_ref(), window, cx),
        }
    }
}

/// Where a tab says its computer is being woken.
const WAKE: &str = "panel-rental-wake";

/// How the conversation's computer stood when it was last said: being woken, and up.
#[derive(Clone, Copy)]
struct Stood {
    waking: bool,
    up: bool,
}

impl Stood {
    fn of(waking: &crate::waking::Waking) -> Self {
        Self { waking: waking.wake().is_some(), up: waking.is_up() }
    }
}

/// A computer being woken for a tab opened on it.
enum Opening {
    Waking { _task: gpui::Task<()> },
    Failed(String),
}

/// Whether `path` is a local `.html` or `.htm` page that the conversation computer's Browser tab
/// can show. Network paths (Windows UNC and `//` shares) are never local files.
fn opens_as_page(path: &str, has_preview: bool) -> bool {
    if !has_preview {
        return false;
    }
    if matches!(path.as_bytes(), [b'/' | b'\\', b'/' | b'\\', ..]) {
        return false;
    }
    let local = path.starts_with('/')
        || matches!(path.as_bytes(), [drive, b':', b'/' | b'\\', ..] if drive.is_ascii_alphabetic());
    if !local {
        return false;
    }
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let Some((stem, extension)) = name.rsplit_once('.') else { return false };
    !stem.is_empty() && (extension.eq_ignore_ascii_case("html") || extension.eq_ignore_ascii_case("htm"))
}

/// A conversation with no folder, on a tab that shows one's (nothing reaches it there today).
fn no_folder() -> AnyElement {
    kuvo_ui::Empty::new("panel-no-folder", "No Folder Here").then("This conversation doesn’t work in a folder, so it has no files or changes to show.").quiet().into_any_element()
}

impl Focusable for SidePanel {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for SidePanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.conversation(cx);
        if std::mem::take(&mut self.focus_search) {
            window.focus(&self.search.focus_handle(cx), cx);
        }
        let c = cx.theme().colors.clone();
        let conversation = self.conversations.get(&self.key).expect("made above");
        let strip = self.strip_bar(conversation, cx);
        let body = self.body(conversation, window, cx);
        div()
            .id("side-panel")
            .debug_selector(|| "side-panel".into())
            .key_context("SidePanel")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(c.surface)
            .text_ui(TypeSize::Small)
            .text_color(c.text)
            .child(strip)
            // (While its edge moves, what's in it is laid out once, at its widest.)
            .child(div().flex_1().min_h_0().overflow_hidden().child(div().flex().flex_col().h_full().map(|d| match self.room {
                Some(room) => d.w(room),
                None => d.w_full(),
            }).child(body)))
    }
}

#[cfg(all(test, feature = "stand-in"))]
mod memory_tests {
    use super::*;
    use crate::stand_in::{Replies, StandIn};
    use gpui::TestAppContext;
    use kuvo_ui::{Appearance, Theme};

    fn panel(cx: &mut TestAppContext) -> Entity<SidePanel> {
        cx.update(|cx| {
            Theme::init(Appearance::Light, cx);
            crate::bind_keys(cx);
            let client = BoxClient::new(StandIn::at(Replies::Never, 1_794_650_000_000.));
            cx.new(|cx| SidePanel::new(client, false, cx))
        })
    }

    #[gpui::test]
    fn panels_never_opened_leave_no_strips(cx: &mut TestAppContext) {
        let panel = panel(cx);
        panel.update(cx, |panel, cx| {
            for n in 0..30 {
                panel.set_conversation_on(Some(format!("ses_{n}")), None, None, false, cx);
            }
            assert_eq!(panel.conversations.len(), 1);
        });
    }

    #[gpui::test]
    fn closing_panel_tabs_releases_their_observers_and_file_tree(cx: &mut TestAppContext) {
        let panel = panel(cx);
        let tree = panel.update(cx, |panel, cx| {
            panel.open(Kind::Files, cx);
            let tree = panel.files().unwrap().downgrade();
            panel.close(panel.active().unwrap().id, cx);
            for _ in 0..10 {
                panel.open(Kind::Changes, cx);
                panel.close(panel.active().unwrap().id, cx);
            }
            tree
        });
        cx.run_until_parked();
        assert!(tree.upgrade().is_none());
        panel.read_with(cx, |panel, _| assert_eq!(panel.current().unwrap().subscriptions.len(), 0));
    }

    #[gpui::test]
    fn the_file_tree_lives_until_the_last_file_is_replaced(cx: &mut TestAppContext) {
        let panel = panel(cx);
        let (tree, file) = panel.update(cx, |panel, cx| {
            panel.open(Kind::Files, cx);
            let tree = panel.files().unwrap();
            panel.replace_active(Kind::File("src/main.rs".into()), cx);
            assert_eq!(panel.files().unwrap().entity_id(), tree.entity_id());
            let file = panel.file().unwrap().downgrade();
            panel.replace_active(Kind::Changes, cx);
            (tree.downgrade(), file)
        });
        cx.run_until_parked();
        assert!(tree.upgrade().is_none());
        assert!(file.upgrade().is_none());
        panel.read_with(cx, |panel, _| assert_eq!(panel.current().unwrap().subscriptions.len(), 1));
    }
}
