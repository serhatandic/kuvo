//! The sidebars of the areas past Sessions, beside the rail: Bots (its bots, with what each is
//! doing now, and group chats), the Work Queue (its statuses and labels, with the box's
//! counts), Computers (yours, as the box lists them) and Settings (its sections). Each is its own
//! view, kept while another area shows and drawn only while its own does; Bots and the Work Queue
//! ask the box as they open, and the window hands Computers the list its title bar draws too.
//!
//! Bots' main view is its own (`crate::bots`): a bot's page, New Bot; and a group chat's
//! (`crate::groups`): its conversation and its editor. So is the Work Queue's
//! (`crate::queue`): the queue and an item's page; and Computers' (`crate::computers`).

use gpui::{
    AnyElement, App, AppContext as _, Context, EventEmitter, Hsla, InteractiveElement, IntoElement, ParentElement, Pixels, Render, SharedString,
    StatefulInteractiveElement, Styled, Task, Window, div, prelude::FluentBuilder as _, px,
};
use kuvo_box::BoxClient;
use kuvo_box::bot_words::{self, Line};
use kuvo_box::moves::{Kind as MoveKind, Target as MoveTarget};
use kuvo_box::areas::{Bot, Computer, Group, Look};
use kuvo_ui::bot::State;
use kuvo_box::work_queue::QueueSaid;
use kuvo_box::bots::{BotsSaid, Elsewhere, Held, Refused};
use kuvo_ui::{
    ActiveTheme, Button, ButtonSize, CouldntLoad, Empty, Icon, LoadingLabel, IconSize, StyledType, TextRole,
    row::{NavRow, SectionHeader, bot_lines, bot_row},
    menu::{ContextMenuArea, Menu, MenuEntry, PopoverMenu, Tooltip},
    theme::{APCA_FAINT, APCA_MARK, APCA_MUTED, ensure_minimum_contrast, radius, space},
};

use crate::area::Area;
use crate::bot_face::SidebarMark;
use crate::bots::{BotsEvent, BotsView, There};
use crate::computers::{ComputersEvent, ComputersView};
use crate::group_chats::{self, GroupChats};
use crate::groups::{GroupsEvent, GroupsView};
use crate::moves::RemoteSource;
use crate::queue::marks::{label_dot, no_label_dot};
use crate::queue::{Act as QueueAct, QueueEvent, QueueView};
use crate::settings::{Opened, Pick, SettingsView};
use crate::time;
use kuvo_box::follow::Followed;


/// How an area's list stands.
#[derive(Clone, Debug, PartialEq)]
pub enum Reading<T> {
    NotYet,
    Ready(T),
    Failed(String),
}

impl<T> Reading<T> {
    pub fn ready(&self) -> Option<&T> {
        match self {
            Self::Ready(read) => Some(read),
            _ => None,
        }
    }
}

/// The latest answer from a source, independently of the data retained for display.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Reachability {
    #[default]
    Unanswered,
    Reached,
    Unreachable,
}

impl Reachability {
    pub(crate) fn of<T>(answer: &kuvo_box::Result<T>) -> Self {
        match answer {
            Ok(_) => Self::Reached,
            Err(_) => Self::Unreachable,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Bots {
    pub pending_computers: Vec<kuvo_box::areas::SetupComputer>,
    pub bots: Vec<Bot>,
    /// The bots that live on your other computers, as each last told the box (`kuvo/bots`).
    pub elsewhere: Vec<Elsewhere>,
    /// What the box holds for your other computers, and what they refused (`kuvo/bots`).
    pub held: Vec<Held>,
    pub refused: Vec<Refused>,
    /// The box couldn't say what it holds just now: what it last said is kept.
    pub held_unsaid: bool,
    pub groups: Vec<Group>,
    /// Why the group chats couldn't be read just now (those last read are kept meanwhile).
    pub groups_failed: Option<String>,
    /// The setup's main bot, Chief, where the box names one.
    pub primary: Option<kuvo_box::bots::Primary>,
}

impl Bots {
    /// Whether `id` is Chief's, the setup's main bot, as the box names it.
    pub fn is_chief(&self, id: &str) -> bool {
        self.primary.as_ref().is_some_and(|primary| primary.bot == id)
    }

    /// The bots here, Chief pinned first.
    pub fn chief_first(&self) -> impl Iterator<Item = &Bot> {
        let (first, rest): (Vec<&Bot>, Vec<&Bot>) = self.bots.iter().partition(|bot| self.is_chief(&bot.id));
        first.into_iter().chain(rest)
    }

    /// The bots on your other computers, Chief pinned first.
    pub fn elsewhere_chief_first(&self) -> impl Iterator<Item = &Elsewhere> {
        let (first, rest): (Vec<&Elsewhere>, Vec<&Elsewhere>) = self.elsewhere.iter().partition(|bot| self.is_chief(&bot.id));
        first.into_iter().chain(rest)
    }

    /// The bots that live on your other computers, as the box lists them, in its order.
    pub fn there(&self) -> Vec<There> {
        self.elsewhere.iter().map(There::of).collect()
    }
}

/// A row was picked: the window goes to its page.
pub struct Picked;

/// Somewhere the window is to go, asked from an area's page.
#[derive(Clone, Debug, PartialEq)]
pub enum Go {
    /// The Work Queue, with only what a bot (its id and name) is to do.
    BotItems { bot: String, name: String },
    BotItem(String),
    PairAgain,
    SearchBotsAndSessions,
    /// A bot's own conversation, with `draft` in its composer where the box gave one.
    BotChat { bot: String, session: String, draft: Option<String> },
    /// A file on a bot's computer, in the side panel of its own conversation.
    BotFile { bot: String, session: String, path: String },
    /// A bot's own conversation, with this sent in it.
    AskBot { bot: String, session: String, text: String },
    /// A session just started, with this to send as its first message.
    Started { started: Box<kuvo_box::models::Started>, text: String },
    /// The selected bot now appears under its new computer.
    BotRehomed,
    /// One of the box's sessions.
    Session(String),
    /// The Sessions area.
    Sessions,
    /// Help › Keyboard Shortcuts, with this searched for.
    Shortcuts(String),
    /// Your computers read again (something was done to them), where they aren't followed.
    ReadComputers,
    /// A place in Computers: Plans (`plans`), or a computer's page (`computer:<key>`).
    Computers(String),
    /// A row in Settings opened this: an address, or a permission's list in System Settings (open already).
    Opened(String),
    /// The box that lists your computers did something: its list read again.
    ReadList,
    /// Update Now for this Mac's own Kuvo (`now`, else once its work ends).
    /// Add a Computer on the box that lists your computers.
    AddComputer,
    /// This computer's last setup was wiped, and its Kuvo can be set up again.
    Reinstall,
    /// Back, as the window's Back button (New Bot's Cancel).
    Back,
    /// Marketplace with an integration's sheet open, by its id, at one computer's
    /// row (from its token's row in the Vault, #5638).
    Integration(String, Option<String>),
    /// A place in Settings or in a computer's settings (`yours/…`, `box/…`) picked from the other.
    Setting(String),
    /// Bring Your Bots Over, on a computer (its key; none: the window's).
    ImportBots(Option<String>),
}

#[derive(PartialEq, Eq)]
pub(crate) enum SidebarMode {
    Full,
    Avatars,
    SessionAvatars(Option<String>),
}

/// One area's sidebar.
pub struct AreaView {
    /// Computers' main view, in the Computers area.
    computers_page: Option<gpui::Entity<ComputersView>>,
    /// Machines still joining, as the box listed them beside your computers.
    joining: Vec<Computer>,
    _computers_page: Vec<gpui::Subscription>,
    area: Area,
    sidebar_mode: SidebarMode,
    client: BoxClient,
    moves: Option<gpui::Entity<crate::moves::MovesView>>,
    live: bool,
    bots: Reading<Bots>,
    sandbox_bots: crate::bot_face::SandboxBots,
    queue: Reading<QueueSaid>,
    /// Your computers, as the box lists them: the window's, handed here as it reads them.
    computers: Reading<Vec<Computer>>,
    /// The box this window shows, as the Computers list names it first.
    this_box: SharedString,
    /// What it is, as its `kuvo/info` said (`mac`, `machine`); none until it's read.
    this_kind: String,
    selected: Option<String>,
    now: Option<f64>,
    reading: Option<Task<()>>,
    /// Settings' own view: its sidebar drawn here, its pages as the main view.
    settings: Option<gpui::Entity<SettingsView>>,
    _settings_picks: Option<gpui::Subscription>,
    _settings_shows: Option<gpui::Subscription>,
    _settings_opens: Option<gpui::Subscription>,
    _settings_integrations: Option<gpui::Subscription>,
    _settings_shortcuts: Option<gpui::Subscription>,
    /// Settings' sidebar is drawn here: redrawn as Settings changes (a search, a reading, a sheet).
    _settings_changes: Option<gpui::Subscription>,
    /// Bots' main view: a bot's page and New Bot.
    page: Option<gpui::Entity<BotsView>>,
    _page: Vec<gpui::Subscription>,
    /// The group chats' main view, in Bots: a chat and its editor.
    group_chats: Option<gpui::Entity<GroupChats>>,
    groups: Option<gpui::Entity<GroupsView>>,
    _groups: Vec<gpui::Subscription>,
    /// The Work Queue's main view: the queue and an item's page.
    queue_page: Option<gpui::Entity<QueueView>>,
    _queue_page: Vec<gpui::Subscription>,
    /// The group chats followed, in Bots (the app): the list as it changes.
    _groups_follow: Option<(kuvo_box::Follow<kuvo_box::follow::Followed<kuvo_box::groups::Groups>>, Task<()>)>,
    /// The bots followed, in Bots (the app): what each is doing, as it changes.
    _bots_follow: Option<(kuvo_box::Follow<kuvo_box::follow::Followed<BotsSaid>>, Task<()>)>,
    reachability: Reachability,
    /// The Work Queue's computer can't say it now (`503`, as while it starts): its list shows as
    /// loading, never what was read before as if it were now, and it's read again after
    /// `queue_retry_after`. (Its words, "try again", aren't shown: it's tried again by itself.)
    queue_starting: bool,
    /// The window's waiting counts couldn't be read either (its computer starting again): a list
    /// kept from before isn't kept through a `503` then. Otherwise one failed read after a change
    /// keeps what the box last answered.
    counts_unconfirmed: bool,
    queue_retry: Option<Task<()>>,
    queue_retry_after: std::time::Duration,
    /// Whether this workspace is the one the window currently shows: background computers keep
    /// their workspaces alive, but only the shown workspace writes to global `bot_face` states.
    shown: bool,
    /// The bot whose conversation the window shows, and what the box was last told it saw there.
    chat_open: Option<String>,
    seen_told: Option<(String, Option<u64>)>,
    followed_meanwhile: Option<FollowedDuringRead>,
    /// Where its list is scrolled (full, and the compact strip of faces): kept while the area is hidden.
    list_scroll: gpui::ScrollHandle,
    strip_scroll: gpui::ScrollHandle,
}

struct FollowedDuringRead {
    said: BotsSaid,
    /// A line from before a replacement read is useful if that read fails.
    newer_than_read: bool,
}

impl EventEmitter<Picked> for AreaView {}
impl EventEmitter<Go> for AreaView {}

impl AreaView {
    pub fn new(area: Area, client: BoxClient, live: bool, cx: &mut Context<Self>) -> AreaView {
        let settings = (area == Area::Settings).then(|| cx.new(|cx| SettingsView::new(client.clone(), live, cx)));
        // Settings opens on your own, where its view starts.
        let selected = settings.as_ref().map(|settings| settings.read(cx).place());
        // A section picked in Settings' own sidebar is picked here, as any area's row is.
        let picks = settings.as_ref().map(|settings| {
            cx.subscribe(settings, |this: &mut AreaView, _, pick: &Pick, cx| {
                if pick.record {
                    this.pick(pick.place.clone(), cx);
                } else {
                    this.select(Some(pick.place.clone()), cx);
                }
            })
        });
        let shows = settings.as_ref().map(|settings| cx.subscribe(settings, |_: &mut AreaView, _, asked: &crate::settings::ShowInComputers, cx| cx.emit(Go::Computers(asked.0.clone()))));
        let opens = settings.as_ref().map(|settings| cx.subscribe(settings, |_: &mut AreaView, _, opened: &Opened, cx| cx.emit(Go::Opened(opened.what.clone()))));
        let shortcuts = settings.as_ref().map(|settings| cx.subscribe(settings, |_: &mut AreaView, _, asked: &crate::settings::ShowShortcuts, cx| cx.emit(Go::Shortcuts(asked.0.clone()))));
        let integrations = settings.as_ref().map(|settings| cx.subscribe(settings, |_: &mut AreaView, _, asked: &crate::settings::OpenIntegration, cx| cx.emit(Go::Integration(asked.id.clone(), asked.computer.clone()))));
        let changes = settings.as_ref().map(|settings| cx.observe(settings, |_, _, cx| cx.notify()));
        let page = (area == Area::Bots).then(|| cx.new(|cx| BotsView::new(client.clone(), live, cx)));
        let page_subscriptions = page
            .as_ref()
            .map(|page| {
                vec![
                    cx.subscribe(page, |this: &mut AreaView, _, event: &BotsEvent, cx| match event {
                        BotsEvent::Items { bot, name } => cx.emit(Go::BotItems { bot: bot.clone(), name: name.clone() }),
                        BotsEvent::Chat { bot, session, draft } => cx.emit(Go::BotChat { bot: bot.clone(), session: session.clone(), draft: draft.clone() }),
                        BotsEvent::File { bot, session, path } => cx.emit(Go::BotFile { bot: bot.clone(), session: session.clone(), path: path.clone() }),
                        BotsEvent::AskChief { bot, session, text } => cx.emit(Go::AskBot { bot: bot.clone(), session: session.clone(), text: text.clone() }),
                        BotsEvent::Started { started, text } => cx.emit(Go::Started { started: started.clone(), text: text.clone() }),
                        BotsEvent::Accounts => cx.emit(Go::Setting(crate::settings::ACCOUNTS.into())),
                        BotsEvent::Session(session) => cx.emit(Go::Session(session.clone())),
                        BotsEvent::Select(Some(key)) => this.pick(key.clone(), cx),
                        BotsEvent::Select(None) => {
                            this.select(None, cx);
                            cx.emit(Picked);
                        }
                        BotsEvent::Deleted(key) => this.pick_after_delete(key, cx),
                        // The list as the box says it now (what a change answered shows meanwhile).
                        BotsEvent::Changed => this.shown(cx),
                        BotsEvent::ImportBots(computer) => cx.emit(Go::ImportBots(computer.clone())),
                        BotsEvent::Back => cx.emit(Go::Back),
                    }),
                    // Its sheet dims the sidebar too: redrawn as it opens and closes.
                    cx.observe(page, |_, _, cx| cx.notify()),
                ]
            })
            .unwrap_or_default();
        let groups = (area == Area::Bots).then(|| cx.new(|cx| GroupsView::new(client.clone(), live, cx)));
        let groups_subscriptions = groups
            .as_ref()
            .map(|groups| {
                vec![
                    cx.subscribe(groups, |this: &mut AreaView, _, event: &GroupsEvent, cx| match event {
                        GroupsEvent::BotChat { bot, session } => cx.emit(Go::BotChat { bot: bot.clone(), session: session.clone(), draft: None }),
                        GroupsEvent::Select(Some(key)) => this.pick(key.clone(), cx),
                        GroupsEvent::Select(None) => {
                            this.select(None, cx);
                            cx.emit(Picked);
                        }
                        GroupsEvent::Deleted(key) => this.pick_after_delete(key, cx),
                        // The chats as the box lists them now (a change's answer shows meanwhile).
                        GroupsEvent::Changed => this.read_list(cx),
                    }),
                    cx.observe(groups, |_, _, cx| cx.notify()),
                ]
            })
            .unwrap_or_default();
        let queue_page = (area == Area::Queue).then(|| cx.new(|cx| QueueView::new(client.clone(), live, cx)));
        let queue_subscriptions = queue_page
            .as_ref()
            .map(|page| {
                vec![
                    cx.subscribe(page, |this: &mut AreaView, _, event: &QueueEvent, cx| match event {
                        QueueEvent::Session(session) => cx.emit(Go::Session(session.clone())),
                        QueueEvent::Select(Some(key)) => this.pick(key.clone(), cx),
                        QueueEvent::Select(None) => {
                            this.select(None, cx);
                            cx.emit(Picked);
                        }
                        // The view as the box says it now (what a change answered shows meanwhile).
                        QueueEvent::Changed => {
                            // What the box answered is what's known now: a read that fails after
                            // it keeps that, not what was read before the change.
                            if let Some(page) = &this.queue_page {
                                this.queue = page.read(cx).said().clone();
                            }
                            this.read_list(cx);
                        }
                        QueueEvent::ReadAgain => this.read_list(cx),
                    }),
                    cx.observe(page, |_, _, cx| cx.notify()),
                ]
            })
            .unwrap_or_default();
        let this_mac = client.here();
        // (Your computers are Settings': each one's Overview, Add a Computer and Plans.)
        let computers_page = (area == Area::Settings).then(|| cx.new(|cx| ComputersView::new(client.clone(), live, this_mac, cx)));
        if let (Some(settings), Some(page)) = (&settings, &computers_page) {
            let page = page.clone();
            settings.update(cx, |settings, cx| settings.set_computers_page(page, cx));
        }
        let computers_subscriptions = computers_page
            .as_ref()
            .map(|page| {
                vec![cx.subscribe(page, |this: &mut AreaView, _, event: &ComputersEvent, cx| match event {
                    // (A computer's settings are Settings'.)
                    ComputersEvent::Select(Some(key)) if key.starts_with("box/") => cx.emit(Go::Setting(key.clone())),
                    ComputersEvent::Select(Some(key)) => this.pick(key.clone(), cx),
                    // (Add a Computer left: the window's own computer.)
                    ComputersEvent::Select(None) => this.pick("this".into(), cx),
                    ComputersEvent::Sessions => cx.emit(Go::Sessions),
                    ComputersEvent::Open(session) => cx.emit(Go::Session(session.clone())),
                    ComputersEvent::PairAgain => cx.emit(Go::PairAgain),
                    ComputersEvent::ReadAgain => cx.emit(Go::ReadComputers),
                    ComputersEvent::ListerChanged => cx.emit(Go::ReadList),
                    ComputersEvent::Add => cx.emit(Go::AddComputer),
                    ComputersEvent::Reinstall => cx.emit(Go::Reinstall),
                })]
            })
            .unwrap_or_default();
        let groups_follow = (area == Area::Bots && live).then(|| {
            let follow = client.follow_groups();
            let updates = follow.updates().clone();
            let task = cx.spawn(async move |this, cx| {
                while let Ok(update) = updates.recv().await {
                    if let kuvo_box::follow::Followed::Now(list) = update
                        && this.update(cx, |this, cx| this.take_groups(list.groups, cx)).is_err()
                    {
                        break;
                    }
                }
            });
            (follow, task)
        });
        let bots_follow = (area == Area::Bots && live).then(|| {
            let follow = client.follow_bots();
            let updates = follow.updates().clone();
            let task = cx.spawn(async move |this, cx| {
                while let Ok(update) = updates.recv().await {
                    if this.update(cx, |this, cx| this.take_followed_bots(update, cx)).is_err() { break; }
                }
            });
            (follow, task)
        });
        let group_chats = (area == Area::Bots).then(|| cx.new(|cx| GroupChats::new(client.clone(), live, cx)));
        let mut groups_subscriptions: Vec<_> = groups_subscriptions;
        if let Some(view) = &group_chats {
            groups_subscriptions.push(cx.observe(view, |_, _, cx| cx.notify()));
            groups_subscriptions.push(cx.subscribe(view, |this: &mut Self, _, event: &group_chats::Event, cx| match event {
                group_chats::Event::Pick(key) => this.pick(key.clone(), cx),
                group_chats::Event::Back => cx.emit(Go::Back),
                group_chats::Event::Item(id) => cx.emit(Go::BotItem(id.clone())),
            }));
        }
        AreaView { group_chats, moves: None, _bots_follow: bots_follow, reachability: Reachability::Unanswered, queue_starting: false, counts_unconfirmed: false, queue_retry: None, queue_retry_after: QUEUE_RETRY_FIRST, shown: true, chat_open: None, seen_told: None, followed_meanwhile: None, _groups_follow: groups_follow, groups, _groups: groups_subscriptions, computers_page, joining: Vec::new(), _computers_page: computers_subscriptions, queue_page, _queue_page: queue_subscriptions, page, _page: page_subscriptions, area, sidebar_mode: SidebarMode::Full, client, live, bots: Reading::NotYet, sandbox_bots: Default::default(), queue: Reading::NotYet, computers: Reading::NotYet, this_box: crate::launch::HERE.into(), this_kind: String::new(), selected, now: None, reading: None, settings, _settings_picks: picks, _settings_shows: shows, _settings_opens: opens, _settings_integrations: integrations, _settings_shortcuts: shortcuts, _settings_changes: changes, list_scroll: gpui::ScrollHandle::new(), strip_scroll: gpui::ScrollHandle::new() }
    }

    /// Settings' view, in the Settings area; a computer's settings, in Computers while they're
    /// picked (`box/<key>/<section>`).
    pub fn settings(&self) -> Option<&gpui::Entity<SettingsView>> {
        self.settings.as_ref()
    }

    /// Bots' main view, in the Bots area.
    pub fn page(&self) -> Option<&gpui::Entity<BotsView>> {
        self.page.as_ref()
    }

    /// Runs on, as the nearest box says it: New Bot offers it.
    pub fn set_runs_on(&mut self, computers: Vec<kuvo_box::models::RunsOnComputer>, now: f64, cx: &mut Context<Self>) {
        if let Some(page) = &self.page {
            page.update(cx, |page, cx| page.set_runs_on(computers, now, cx));
        }
    }

    pub fn set_moves(&mut self, moves: gpui::Entity<crate::moves::MovesView>, cx: &mut Context<Self>) {
        self._page.push(cx.observe(&moves, |_, _, cx| cx.notify()));
        if let Some(page) = &self.page {
            page.update(cx, |page, cx| page.set_moves(moves.clone(), cx));
        }
        if let Some(groups) = &self.groups {
            groups.update(cx, |groups, cx| groups.set_moves(moves.clone(), cx));
        }
        self.moves = Some(moves);
    }

    fn move_menu(&self, key: &str, row: impl IntoElement, target: MoveTarget, source: Option<RemoteSource>) -> AnyElement {
        let Some(moves) = self.moves.clone() else { return row.into_any_element() };
        ContextMenuArea::new(SharedString::from(format!("move-menu-{key}")), row, move |window, cx| {
            crate::moves::MovesView::menu_from(&moves, target.clone(), source.clone(), window, cx)
        }).into_any_element()
    }

    /// The group chats' main view, in the Bots area.
    pub(crate) fn group_chats(&self) -> Option<&gpui::Entity<GroupChats>> { self.group_chats.as_ref() }

    pub fn groups(&self) -> Option<&gpui::Entity<GroupsView>> {
        self.groups.as_ref()
    }

    /// The group chats as the box lists them now (followed): drawn in the sidebar and handed to
    /// their view. Before the bots are read, they wait for the list's next read.
    fn take_groups(&mut self, groups: Vec<Group>, cx: &mut Context<Self>) {
        let Reading::Ready(bots) = &mut self.bots else { return };
        if bots.groups == groups && bots.groups_failed.is_none() {
            return;
        }
        bots.groups = groups.clone();
        bots.groups_failed = None;
        let all = bots.bots.clone();
        if let Some(view) = &self.groups {
            view.update(cx, |view, cx| view.set_listed(groups, all, &bots.elsewhere, cx));
        }
        cx.notify();
    }

    fn take_followed_bots(&mut self, update: Followed<BotsSaid>, cx: &mut Context<Self>) {
        let bots = match update {
            Followed::Now(said) => {
                if self.reading.is_some() {
                    self.followed_meanwhile = Some(FollowedDuringRead { said, newer_than_read: true });
                    return;
                }
                let before = ready(&self.bots);
                let groups = before.map(|bots| bots.groups.clone()).unwrap_or_default();
                let groups_failed = before.and_then(|bots| bots.groups_failed.clone());
                let bots = Bots { pending_computers: said.pending_computers, bots: said.bots, elsewhere: said.elsewhere, held: said.held, refused: said.refused, held_unsaid: said.held_unsaid, groups, groups_failed, primary: said.primary };
                if self.has_fresh_bots() && matches!(&self.bots, Reading::Ready(before) if before == &bots) {
                    return;
                }
                Ok(bots)
            }
            // Let a pending list read settle. Either route can supply a current snapshot.
            Followed::Failed(_) if self.reading.is_some() => return,
            Followed::Failed(error) => Err(error),
        };
        self.take(Read::Bots(bots), cx);
    }

    /// Either list can arrive first or change on its own. Use the owning computer's
    /// key, never its name or the time since it last answered.
    fn refresh_sandbox_bots(&mut self, cx: &mut Context<Self>) {
        let Some(page) = &self.page else { return };
        let mut statuses = std::collections::HashMap::new();
        if let (Some(bots), Some(computers)) = (ready(&self.bots), ready(&self.computers)) {
            for computer in computers {
                let Some(status) = computer.sandbox.as_ref().and_then(|rental| rental.bot_status.as_ref()) else { continue };
                for bot in &bots.elsewhere {
                    if bot.away && bot.computer_key == computer.key {
                        statuses.insert(bot.id.clone(), status.clone());
                    }
                }
            }
        }
        if *self.sandbox_bots != statuses {
            self.sandbox_bots = std::rc::Rc::new(statuses);
            page.update(cx, |page, cx| page.set_sandbox_bots(self.sandbox_bots.clone(), cx));
        }
    }

    /// Only the shown workspace writes to the window's shared bot faces.
    fn tell_faces(&mut self, cx: &mut Context<Self>) {
        if !self.shown {
            return;
        }
        let Reading::Ready(bots) = &self.bots else { return };
        crate::bot_face::faces(cx).borrow_mut().sandboxes = self.sandbox_bots.clone();
        for bot in &bots.bots {
            crate::bot_face::tell(&bot.id, self.bot_state(bot), self.held(bot.now.since), bot.now.long_work, cx);
        }
        for there in &bots.elsewhere {
            if !bots.bots.iter().any(|bot| bot.id == there.id) {
                let since = there.now.as_ref().and_then(|now| now.since);
                crate::bot_face::tell(&there.id, self.elsewhere_state(there), self.held(since), there.now.as_ref().is_some_and(|now| now.long_work), cx);
            }
        }
        self.tell_seen(cx);
    }

    /// How long it has been that way, for a time the box said.
    fn held(&self, since: Option<f64>) -> std::time::Duration {
        std::time::Duration::from_secs_f64(since.map_or(0., |since| ((self.now() - since) / 1000.).max(0.)))
    }

    fn bot_state(&self, bot: &Bot) -> State {
        if self.has_fresh_bots() { crate::bot_face::state_of(&bot.now) } else { State::Offline }
    }

    fn elsewhere_state(&self, listed: &Elsewhere) -> State {
        if let Some(status) = self.sandbox_bots.get(&listed.id) {
            if status.asleep { State::Asleep } else { State::Idle }
        } else if listed.away {
            State::Offline
        } else {
            listed.now.as_ref().map_or(State::Idle, crate::bot_face::state_of)
        }
    }

    /// While its computer is away, as the box says it with the row: when it was last heard from
    /// ("seen 2h"), drawn on its name; "Updating…" while it only switches to a new release (its row
    /// as it is, not away).
    fn away_words(&self, listed: &Elsewhere) -> Option<String> {
        if listed.updating && !listed.away {
            return Some("Updating…".into());
        }
        listed.away.then(|| listed.last_seen.map(|seen| format!("seen {}", crate::time::relative(seen, self.now(), crate::time::Direction::Past).short)).unwrap_or_default())
    }

    pub(crate) fn reachability(&self) -> Reachability {
        self.reachability
    }

    /// Whether the Work Queue's computer last said it's still starting.
    pub fn queue_starting(&self) -> bool {
        self.queue_starting
    }

    /// The window's waiting counts could (false) or couldn't (true) be read just now: the Work
    /// Queue is read again with them.
    pub fn counts_unconfirmed(&mut self, unconfirmed: bool, cx: &mut Context<Self>) {
        self.counts_unconfirmed = unconfirmed;
        self.read_list(cx);
    }

    /// Whether an active turn is backed by a current bot snapshot.
    pub(crate) fn has_fresh_bots(&self) -> bool {
        self.reachability == Reachability::Reached
    }

    /// Whether this workspace is the one the window currently shows: becoming shown immediately
    /// restores its bots' live states in `bot_face`.
    pub fn set_shown(&mut self, shown: bool, cx: &mut Context<Self>) {
        if self.shown != shown {
            self.shown = shown;
            if shown {
                self.tell_faces(cx);
                cx.notify();
            }
        }
    }

    /// The bot whose conversation the window shows now, if any: what it finished or stopped on is
    /// seen, and the box is told so (`POST kuvo/bots/<id>/seen`), for every client.
    pub fn set_chat_open(&mut self, bot: Option<String>, cx: &mut Context<Self>) {
        if self.chat_open != bot {
            self.chat_open = bot;
            // (Opened again later, it's told again.)
            self.seen_told = None;
            self.tell_seen(cx);
        }
    }

    /// The box told what you've seen of the bot whose conversation shows: as it opens, and again as
    /// it finishes or stops while you watch. What that clears is the box's to say: the box of the
    /// computer the bot lives on. One that couldn't be told is told again at the next chance.
    fn tell_seen(&mut self, cx: &mut Context<Self>) {
        let (Some(open), Reading::Ready(bots)) = (&self.chat_open, &self.bots) else { return };
        let (now, computer) = match bots.bots.iter().find(|bot| &bot.id == open) {
            Some(bot) => (Some(&bot.now), None),
            None => match bots.elsewhere.iter().find(|there| &there.id == open && !there.unlisted && !there.computer_key.is_empty()) {
                Some(there) => (there.now.as_ref(), Some(there.computer_key.as_str())),
                None => return,
            },
        };
        let told = (open.clone(), now.and_then(|now| now.since).map(|since| since as u64));
        let news = now.is_some_and(|now| matches!(now.state, kuvo_box::areas::BotState::Done | kuvo_box::areas::BotState::Blocked));
        match &self.seen_told {
            Some(before) if *before == told || (before.0 == told.0 && !news) => return,
            _ => {}
        }
        // (Another computer's bot, told on that computer: none while this app can't reach it.)
        let Some(client) = computer.map_or_else(|| Some(self.client.clone()), |key| self.client.peer(key)) else { return };
        self.seen_told = Some(told.clone());
        let id = open.clone();
        if !self.live {
            if client.bot_seen(&id).is_err() {
                self.seen_told = None;
            }
            return;
        }
        cx.spawn(async move |this, cx| {
            let answer = cx.background_executor().spawn(async move { client.bot_seen(&id) }).await;
            if answer.is_err() {
                this.update(cx, |this, _| {
                    if this.seen_told.as_ref() == Some(&told) {
                        this.seen_told = None;
                    }
                })
                .ok();
            }
        })
        .detach();
    }

    /// Whether Bots' main view is on screen (Bots shown, no bot's conversation over it): a group
    /// chat is followed and marked read only then.
    pub fn set_on_screen(&mut self, on: bool, cx: &mut Context<Self>) {
        if let Some(group_chats) = &self.group_chats {
            group_chats.update(cx, |group_chats, cx| group_chats.on_screen(on, cx));
        }
        if let Some(groups) = &self.groups {
            groups.update(cx, |groups, cx| groups.set_on_screen(on, cx));
        }
    }

    /// The Work Queue's main view, in the Work Queue area.
    pub fn queue_page(&self) -> Option<&gpui::Entity<QueueView>> {
        self.queue_page.as_ref()
    }

    /// Your computers' view: Settings draws it as a computer's Overview, Add a Computer and Plans.
    pub fn computers_page(&self) -> Option<&gpui::Entity<ComputersView>> {
        self.computers_page.as_ref()
    }

    /// The area's own main view, for what's picked: a bot's page or New Bot, a group chat, its
    /// editor or Create Group Chat, the Work Queue or one of its items, your computers or one of them.
    pub fn main(&self) -> Option<gpui::AnyView> {
        if let Some(page) = &self.queue_page {
            return Some(page.clone().into());
        }
        if self.selected.as_deref().is_some_and(group_chats::is_group_chat) {
            return self.group_chats.clone().map(Into::into);
        }
        if self.selected.as_deref().is_some_and(is_group_key)
            && let Some(groups) = &self.groups
        {
            return Some(groups.clone().into());
        }
        self.page.as_ref().map(|page| page.clone().into())
    }

    pub fn area(&self) -> Area {
        self.area
    }

    pub fn set_now(&mut self, now: f64, cx: &mut Context<Self>) {
        self.now = Some(now);
        for settings in self.settings.iter() {
            settings.update(cx, |settings, _| settings.set_now(now));
        }
        if let Some(page) = &self.page {
            page.update(cx, |page, _| page.set_now(now));
        }
        if let Some(page) = &self.computers_page {
            page.update(cx, |page, cx| page.set_now(now, cx));
        }
    }

    pub fn set_this_box(&mut self, name: SharedString, kind: &str, cx: &mut Context<Self>) {
        if let Some(page) = &self.computers_page {
            page.update(cx, |page, cx| page.set_this_box(&name, kind, cx));
        }
        if self.this_kind != kind {
            self.this_kind = kind.to_owned();
            cx.notify();
        }
        if self.this_box != name {
            for settings in self.settings.iter() {
                settings.update(cx, |settings, cx| settings.set_this_box(&name, cx));
            }
            if let Some(page) = &self.page {
                page.update(cx, |page, cx| page.set_this_box(&name, cx));
            }
            if let Some(groups) = &self.groups {
                groups.update(cx, |groups, cx| groups.set_this_box(&name, cx));
            }
            if let Some(page) = &self.queue_page {
                page.update(cx, |page, cx| page.set_this_box(&name, cx));
            }
            self.this_box = name;
            cx.notify();
        }
    }

    /// Machines still joining, as the box listed them: drawn after your computers until they're in.
    pub fn set_joining(&mut self, joining: Vec<Computer>, cx: &mut Context<Self>) {
        if self.joining != joining {
            if let Some(page) = &self.computers_page {
                let joining = joining.clone();
                page.update(cx, |page, cx| page.set_joining(joining, cx));
            }
            self.joining = joining;
            cx.notify();
        }
    }

    /// What the box said with your computers: the setup's one update.
    pub fn set_said(&mut self, update: Option<kuvo_box::areas::SetupUpdate>, cx: &mut Context<Self>) {
        if let Some(page) = &self.computers_page {
            page.update(cx, |page, cx| page.set_said(update, cx));
        }
    }

    /// The setup's account (#5112): Plans in Computers, Account in Settings.
    pub fn set_account(&mut self, account: gpui::Entity<crate::plans::Account>, cx: &mut Context<Self>) {
        if let Some(page) = &self.computers_page {
            let account = account.clone();
            page.update(cx, |page, cx| page.set_account(account, cx));
        }
        for settings in self.settings.iter() {
            let account = account.clone();
            settings.update(cx, |settings, cx| settings.set_account(account, cx));
        }
    }

    /// Your computers, as the window read them.
    pub fn set_computers(&mut self, computers: Reading<Vec<Computer>>, cx: &mut Context<Self>) {
        if self.computers != computers {
            if let Some(page) = &self.computers_page {
                let computers = computers.clone();
                page.update(cx, |page, cx| page.set_computers(computers, cx));
            }
            for settings in self.settings.iter() {
                let computers = computers.clone();
                settings.update(cx, |settings, cx| settings.set_computers(computers, cx));
            }
            self.computers = computers;
            self.refresh_sandbox_bots(cx);
            self.tell_faces(cx);
            cx.notify();
        }
    }

    /// It's shown: its list is read from the box (in the app, on another thread; in tests and
    /// shots, at once). What was read before stays on screen meanwhile.
    pub fn shown(&mut self, cx: &mut Context<Self>) {
        if let Some(settings) = self.settings().cloned() {
            settings.update(cx, |settings, cx| settings.shown(cx));
            if self.area == Area::Settings {
                return;
            }
        }
        // The page open reads what it's drawn from again, as the area comes on screen.
        if let Some(page) = &self.page {
            page.update(cx, |page, cx| page.read(cx));
        }
        if let Some(groups) = &self.groups {
            groups.update(cx, |groups, cx| groups.read(cx));
        }
        if let Some(page) = &self.queue_page {
            page.update(cx, |page, cx| page.read(cx));
        }
        self.read_list(cx);
    }

    pub fn refresh_after_move(&mut self, cx: &mut Context<Self>) {
        if self.reading.is_none() {
            self.read_list(cx);
        }
    }

    /// Reads the area's list from the box, what's on screen staying meanwhile.
    pub(crate) fn read_list(&mut self, cx: &mut Context<Self>) {
        if let Some(update) = &mut self.followed_meanwhile {
            update.newer_than_read = false;
        }
        let (area, client) = (self.area, self.client.clone());
        if !self.live {
            let read = read(area, &client);
            self.take(read, cx);
            return;
        }
        self.reading = Some(cx.spawn(async move |this, cx| {
            let read = cx.background_executor().spawn(async move { read(area, &client) }).await;
            this.update(cx, |this, cx| { this.reading = None; this.take(read, cx); }).ok();
        }));
    }

    fn take(&mut self, read: Read, cx: &mut Context<Self>) {
        match read {
            Read::Bots(bots) => {
                self.reachability = Reachability::of(&bots);
                let followed = self.followed_meanwhile.take()
                    .filter(|update| update.newer_than_read || bots.is_err());
                // What the box couldn't say it holds just now stays as it last said it.
                let bots = bots.map(|mut bots| {
                    // Chats that couldn't be read just now stay as they were last read.
                    if bots.groups_failed.is_some()
                        && let Reading::Ready(before) = &self.bots
                    {
                        bots.groups = before.groups.clone();
                    }
                    if bots.held_unsaid
                        && let Reading::Ready(before) = &self.bots
                    {
                        bots.held = before.held.clone();
                        bots.refused = before.refused.clone();
                        bots.elsewhere = before.elsewhere.clone();
                        if bots.primary.is_none() {
                            bots.primary = before.primary.clone();
                        }
                    }
                    bots
                });
                self.bots = reading(bots, &self.bots);
                // A line followed while this was read is newer than it.
                if let Some(FollowedDuringRead { said, .. }) = followed {
                    self.reachability = Reachability::Reached;
                    let before = ready(&self.bots);
                    let kept = before.map(|bots| BotsSaid { pending_computers: bots.pending_computers.clone(), bots: Vec::new(), elsewhere: bots.elsewhere.clone(), held: bots.held.clone(), refused: bots.refused.clone(), held_unsaid: false, primary: bots.primary.clone() });
                    let said = said.keeping(kept.as_ref());
                    self.bots = Reading::Ready(Bots {
                        pending_computers: said.pending_computers,
                        bots: said.bots, elsewhere: said.elsewhere, held: said.held, refused: said.refused,
                        held_unsaid: said.held_unsaid,
                        primary: said.primary,
                        groups: before.map(|bots| bots.groups.clone()).unwrap_or_default(),
                        groups_failed: before.and_then(|bots| bots.groups_failed.clone()),
                    });
                }
                let rehomed = match (self.selected.as_deref().and_then(|key| key.split_once(':')), &self.bots) {
                    (Some((kind, id)), Reading::Ready(bots)) => {
                        let here = bots.bots.iter().any(|bot| bot.id == id);
                        match kind {
                            "bot" if !here && bots.elsewhere.iter().any(|bot| bot.id == id && !bot.unlisted) => Some(format!("elsewhere:{id}")),
                            "elsewhere" if here => Some(format!("bot:{id}")),
                            _ => None,
                        }
                    }
                    _ => None,
                };
                self.refresh_sandbox_bots(cx);
                self.tell_faces(cx);
                // The same reading, handed to the page.
                let said = match &self.bots {
                    Reading::NotYet => Reading::NotYet,
                    Reading::Failed(why) => Reading::Failed(why.clone()),
                    Reading::Ready(bots) => Reading::Ready(BotsSaid { pending_computers: bots.pending_computers.clone(), bots: bots.bots.clone(), elsewhere: bots.elsewhere.clone(), held: bots.held.clone(), refused: bots.refused.clone(), held_unsaid: bots.held_unsaid, primary: bots.primary.clone() }),
                };
                if let Some(page) = &self.page {
                    page.update(cx, |page, cx| page.set_said(said, cx));
                }
                // (Chats that couldn't be read aren't said to be gone: what was there stays.)
                if let (Some(groups), Reading::Ready(bots)) = (&self.groups, &self.bots)
                    && bots.groups_failed.is_none()
                {
                    let (chats, all) = (bots.groups.clone(), bots.bots.clone());
                    groups.update(cx, |groups, cx| groups.set_listed(chats, all, &bots.elsewhere, cx));
                }
                if let Some(view) = &self.group_chats {
                    view.update(cx, |group_chats, cx| group_chats.refresh(self.selected(), self.has_fresh_bots(), cx));
                }
                if let Some(key) = rehomed {
                    self.select(Some(key), cx);
                    cx.emit(Go::BotRehomed);
                }
            }
            Read::Queue(queue) => {
                self.reachability = Reachability::of(&queue);
                // Its computer can't say it now (as while it starts): loading, what was read before
                // not shown as now (nor its counts), and read again in a moment; else what was
                // read, or kept.
                let kept = matches!(self.queue, Reading::Ready(_)) && !self.queue_starting && !self.counts_unconfirmed;
                let starting = queue.as_ref().as_ref().err().and_then(kuvo_box::Error::refusal).is_some_and(|refusal| refusal.status == 503 && !kept);
                self.queue = if starting { Reading::NotYet } else { reading(*queue, &self.queue) };
                self.queue_starting = starting;
                if !self.queue_starting {
                    self.queue_retry = None;
                    self.queue_retry_after = QUEUE_RETRY_FIRST;
                } else if self.live {
                    let after = self.queue_retry_after;
                    self.queue_retry_after = (after * 2).min(QUEUE_RETRY_MOST);
                    self.queue_retry = Some(cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(after).await;
                        this.update(cx, |this, cx| if this.queue_starting { this.read_list(cx) }).ok();
                    }));
                }
                // The same reading, handed to the page.
                if let Some(page) = &self.queue_page {
                    let said = self.queue.clone();
                    page.update(cx, |page, cx| page.set_said(said, cx));
                }
            }
            Read::Nothing => {}
        }
        cx.notify();
    }

    pub fn bots(&self) -> &Reading<Bots> {
        &self.bots
    }

    pub(crate) fn still_bot_avatar(&self, id: &str, size: Pixels) -> AnyElement {
        if let Some(bots) = ready(&self.bots) {
            if let Some(bot) = bots.bots.iter().find(|bot| bot.id == id) {
                return crate::bot_face::still_avatar(id, &bot.look, self.bot_state(bot), size);
            }
            if let Some(bot) = bots.elsewhere.iter().find(|bot| bot.id == id) {
                let state = self.elsewhere_state(bot);
                let look = bot.look.clone().unwrap_or_else(unknown_bot_look);
                return crate::bot_face::still_avatar(id, &look, state, size);
            }
        }
        crate::bot_face::still_avatar(id, &unknown_bot_look(), State::Offline, size)
    }

    pub fn selected(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    /// Whether the row `key` names is still in the area's list, as the box last said it (none:
    /// not read yet). One the list can't say of (a filter, this computer, a list that couldn't
    /// be read) counts as there.
    pub fn still_there(&self, key: &str) -> Option<bool> {
        let (kind, id) = key.split_once(':').unwrap_or((key, ""));
        match (self.area, kind) {
            (Area::Bots, "bot" | "elsewhere" | "group") => match &self.bots {
                Reading::NotYet => None,
                Reading::Failed(_) => Some(true),
                Reading::Ready(bots) => {
                    let listed = match kind {
                        "bot" => bots.bots.iter().any(|bot| bot.id == id) || bots.elsewhere.iter().any(|bot| bot.id == id),
                        "elsewhere" => bots.elsewhere.iter().any(|bot| bot.id == id) || bots.bots.iter().any(|bot| bot.id == id),
                        _ => bots.groups.iter().any(|group| group.id == id),
                    };
                    // (A bot not listed while another computer's first copy is still coming
                    // isn't known to be gone yet.)
                    if !listed && kind != "group" && !bots.pending_computers.is_empty() { None } else { Some(listed) }
                }
            },
            // (A status was a sidebar row before its chips: one picked then, kept from an earlier
            // launch, is dropped, back to All Items.)
            (Area::Queue, "status") => Some(false),
            (Area::Queue, "item" | "label") => match &self.queue {
                Reading::NotYet => None,
                Reading::Failed(_) => Some(true),
                Reading::Ready(said) => Some(match kind {
                    "item" => said.items.iter().chain(&said.removed).any(|item| item.id == id),
                    _ => said.labels.iter().any(|label| label.id == id),
                }),
            },
            _ => Some(true),
        }
    }

    /// Picks a row (or none: the area's own page), as going back or forward does.
    pub fn select(&mut self, key: Option<String>, cx: &mut Context<Self>) {
        self.selected = key;
        self.show_section(cx);
        cx.notify();
    }

    /// After the bot or group chat `key` names was deleted: the one below it in the sidebar's list
    /// (bots, or group chats), or the one above where it was the last; with none left, nothing
    /// picked, and the page's empty state.
    fn pick_after_delete(&mut self, key: &str, cx: &mut Context<Self>) {
        let keys: Vec<String> = match &self.bots {
            Reading::Ready(bots) if key.starts_with("group:") => bots.groups.iter().map(|group| format!("group:{}", group.id)).collect(),
            Reading::Ready(bots) => bots.bots.iter().map(|bot| format!("bot:{}", bot.id))
                .chain(bots.elsewhere.iter().map(|listed| format!("elsewhere:{}", There::of(listed).id)))
                .collect(),
            _ => Vec::new(),
        };
        // (Already gone from the list, read again before the delete's answer: its first.)
        let next = match keys.iter().position(|each| each == key) {
            Some(at) => keys.get(at + 1).or_else(|| at.checked_sub(1).and_then(|above| keys.get(above))),
            None => keys.first(),
        };
        match next.cloned() {
            Some(next) => self.pick(next, cx),
            None => {
                self.select(None, cx);
                cx.emit(Picked);
            }
        }
    }

    pub(crate) fn pick(&mut self, key: String, cx: &mut Context<Self>) {
        self.selected = Some(key);
        self.show_section(cx);
        cx.emit(Picked);
        cx.notify();
    }

    /// Settings shows the section picked (its first, Clock, for none); Bots, what's picked.
    fn show_section(&mut self, cx: &mut Context<Self>) {
        if let (Some(settings), Some(place)) = (&self.settings, self.selected.clone()) {
            // (A place in your computers' view, "add", "plans", "computer:<key>", is Settings'
            // own; a section named alone, "Accounts", is the window's computer's.)
            let place = match crate::settings::computers_place(&place) {
                Some(place) => place,
                None if place.starts_with("yours/") || place.starts_with("box/") => place,
                None => crate::settings::box_key("", &place.to_lowercase().replace(' ', "-")),
            };
            settings.update(cx, |settings, cx| settings.set_place(&place, cx));
            // (A section named alone, "Accounts", is kept as the place it came to.)
            self.selected = Some(settings.read(cx).place());
        }
        if let Some(page) = &self.page {
            let key = self.selected.clone().filter(|key| !is_group_key(key) && !group_chats::is_group_chat(key));
            page.update(cx, |page, cx| page.show(key.as_deref(), cx));
        }
        if let Some(view) = &self.group_chats {
            view.update(cx, |group_chats, cx| group_chats.show(self.selected(), cx));
        }
        if let Some(groups) = &self.groups {
            let key = self.selected.clone();
            groups.update(cx, |groups, cx| groups.show(key.as_deref(), cx));
        }
        if let Some(page) = &self.queue_page {
            let key = self.selected.clone();
            page.update(cx, |page, cx| page.show(key.as_deref(), cx));
        }
    }

    /// The page's title: what's picked, named as its row is.
    pub fn title(&self, cx: &App) -> SharedString {
        if let Some(settings) = self.settings() {
            return settings.read(cx).title();
        }
        let Some(key) = self.selected.as_deref() else { return self.area.name().into() };
        let (kind, id) = key.split_once(':').unwrap_or((key, ""));
        let named = match kind {
            "bot" => ready(&self.bots).and_then(|bots| bots.bots.iter().find(|bot| bot.id == id).map(|bot| bot.name.clone())),
            "elsewhere" => ready(&self.bots).and_then(|bots| bots.there().into_iter().find(|there| there.id == id).map(|there| there.name)),
            _ if key == "new" => Some("New Bot".into()),
            _ if key == crate::workspace::IMPORT_PAGE => Some("Bring Your Bots Over".into()),
            group_chats::NEW => Some("Create Group Chat".into()),
            "group_chat" => self.group_chats.as_ref().and_then(|v| v.read(cx).title(cx)).or_else(|| Some("Group Chat".into())),
            "edit-group" => ready(&self.bots).and_then(|bots| bots.groups.iter().find(|group| group.id == id).map(|group| format!("Edit {}", group.name))),
            _ if key == "add" => Some("Add a Computer".into()),
            "group" => ready(&self.bots).and_then(|bots| bots.groups.iter().find(|group| group.id == id).map(|group| group.name.clone())),
            "label" => ready(&self.queue).and_then(|queue| queue.labels.iter().find(|label| label.id == id).map(|label| label.name.clone())),
            _ if key == crate::queue::NO_LABEL_KEY => Some("No Label".into()),
            "computer" => ready(&self.computers).and_then(|computers| computers.iter().find(|computer| computer.key == id).map(|computer| computer.name.clone())),
            "item" => ready(&self.queue).and_then(|queue| queue.items.iter().chain(&queue.removed).find(|item| item.id == id).map(|item| item.title.clone())),
            "this" => Some(self.this_box.to_string()),
            _ => Some(key.to_owned()),
        };
        named.unwrap_or_else(|| self.area.name().to_owned()).into()
    }

    fn now(&self) -> f64 {
        self.now.unwrap_or_else(time::now_ms)
    }
}

enum Read {
    Bots(kuvo_box::Result<Bots>),
    Queue(Box<kuvo_box::Result<QueueSaid>>),
    Nothing,
}

fn read(area: Area, client: &BoxClient) -> Read {
    match area {
        Area::Bots => Read::Bots(client.bots_said().map(|said| {
            // Group chats come from the same box; a box whose chats can't be read still lists its bots.
            let (groups, groups_failed) = match client.groups() {
                Ok(groups) => (groups, None),
                Err(error) => (Vec::new(), Some(kuvo_box::accounts::said(&error))),
            };
            Bots { pending_computers: said.pending_computers, bots: said.bots, elsewhere: said.elsewhere, held: said.held, refused: said.refused, held_unsaid: said.held_unsaid, groups, groups_failed, primary: said.primary }
        })),
        Area::Queue => Read::Queue(Box::new(client.work_queue_view())),
        _ => Read::Nothing,
    }
}

/// What a read makes of the list: what it read, or (failing) what was there, else why.
pub fn reading<T: Clone + Default>(read: kuvo_box::Result<T>, before: &Reading<T>) -> Reading<T> {
    match (read, before) {
        (Ok(value), _) => Reading::Ready(value),
        (Err(_), Reading::Ready(value)) => Reading::Ready(value.clone()),
        (Err(kuvo_box::Error::NeedsUpdating { .. }), _) => Reading::Ready(T::default()),
        (Err(error), _) => Reading::Failed(error.to_string()),
    }
}

/// Whether a sidebar key picks one of the group chats' pages.
pub fn is_group_key(key: &str) -> bool {
    key.starts_with("group:") || key.starts_with("edit-group:")
}

fn ready<T>(reading: &Reading<T>) -> Option<&T> {
    match reading {
        Reading::Ready(value) => Some(value),
        _ => None,
    }
}

impl Render for AreaView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(settings) = self.settings().cloned() {
            return div().id("area-settings").size_full().child(settings.update(cx, |settings, cx| settings.sidebar(cx)));
        }
        if self.client.gate().is_held() {
            return div().id("area-frame").debug_selector(|| "held-area-sidebar".into()).size_full();
        }
        let compact = self.sidebar_mode != SidebarMode::Full;
        let rows = match self.area {
            Area::Bots if compact => self.bot_avatars(cx),
            Area::Bots => self.bots_rows(cx),
            Area::Queue => self.queue_rows(cx),
            Area::Settings | Area::Insights | Area::Library | Area::Marketplace => Vec::new(),
            Area::Sessions => Vec::new(),
        };
        div()
            .id("area-frame")
            .relative()
            .size_full()
            .child(
                div()
                    .id(SharedString::from(if compact { "bot-avatars".into() } else { format!("area-{}", self.area.slug()) }))
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(if compact { &self.strip_scroll } else { &self.list_scroll })
                    .px(if compact { space::S1 } else { space::S2 })
                    .pt(space::S2)
                    .pb(space::S4)
                    .when(compact, |d| d.flex().flex_col().items_center().gap(space::S1))
                    .children(rows),
            )
    }
}

#[derive(Clone, Copy)]
enum ChatRow<'a> {
    Led(&'a kuvo_box::group_chats::GroupChatSummary),
    Existing(&'a Group),
}

impl AreaView {
    pub(crate) fn set_sidebar_mode(&mut self, mode: SidebarMode, cx: &mut Context<Self>) {
        if self.sidebar_mode != mode {
            self.sidebar_mode = mode;
            cx.notify();
        }
    }

    fn row_click(&self, key: String, cx: &Context<Self>) -> impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static {
        cx.listener(move |this, _, _, cx| this.pick(key.clone(), cx))
    }

    fn is_selected(&self, key: &str) -> bool {
        self.selected.as_deref() == Some(key)
    }

    fn bot_avatars(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let c = cx.theme().colors.clone();
        let search = Button::icon_only("bot-avatar-search", kuvo_ui::IconName::Search, "Search bots and sessions")
            .icon_size(IconSize::Large)
            .on_click(cx.listener(|_, _, _, cx| cx.emit(Go::SearchBotsAndSessions)));
        let mut rows = vec![search.into_any_element()];
        let Some(bots) = ready(&self.bots) else { return rows };
        for bot in bots.chief_first() {
            let mark = SidebarMark::of(bot, self.has_fresh_bots());
            let tooltip = if let Some(reply) = bot.last_reply.as_deref().filter(|_| self.has_fresh_bots()) {
                format!("{} · {reply}", bot.name)
            } else {
                mark.as_ref().map_or_else(|| bot.name.clone(), |mark| mark.tooltip(&bot.name))
            };
            let gutter = mark.as_ref().map(|mark| mark.gutter(&c, cx));
            let face = bot_face(&bot.id, &bot.look, COMPACT_FACE);
            rows.push(self.avatar_row(format!("bot:{}", bot.id), &bot.id, tooltip, face, gutter, None, cx));
        }
        for listed in bots.elsewhere_chief_first() {
            let there = There::of(listed);
            let state = self.elsewhere_state(listed);
            let face = there.look.as_ref().map_or_else(
                || crate::bot_face::still_avatar(&there.id, &unknown_bot_look(), state, COMPACT_FACE),
                |look| bot_face(&there.id, look, COMPACT_FACE),
            );
            let status = self.sandbox_bots.get(&listed.id);
            let mark = SidebarMark::elsewhere(listed).filter(|_| status.is_none());
            let tooltip = if let Some(status) = status {
                format!("{} · {}", there.name, status.words)
            } else if let Some(reply) = listed.last_reply.as_deref().filter(|_| self.has_fresh_bots()) {
                format!("{} · {} · {reply}", there.name, there.computer)
            } else if there.waiting && state == State::Offline {
                format!("{} · Waiting for {}", there.name, there.computer)
            } else if there.refused && state == State::Offline {
                format!("{} · Change declined on {}", there.name, there.computer)
            } else {
                mark.as_ref().map_or_else(|| there.name.clone(), |mark| mark.tooltip(&there.name))
            };
            let gutter = mark.as_ref().map(|mark| mark.gutter(&c, cx));
            rows.push(self.avatar_row(format!("elsewhere:{}", there.id), &there.id, tooltip, face, gutter, RemoteSource::of(listed), cx));
        }
        rows.extend(self.group_chat_rows(bots, true, cx));
        rows
    }

    fn avatar_row(
        &self,
        key: String,
        bot: &str,
        tooltip: String,
        face: AnyElement,
        gutter: Option<AnyElement>,
        source: Option<RemoteSource>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let focus = crate::bot_face::focus_of(&key, cx);
        let c = &cx.theme().colors;
        let selected = match &self.sidebar_mode {
            SidebarMode::SessionAvatars(owner) => owner.as_deref() == Some(bot),
            _ => self.is_selected(&key),
        };
        let fill = if selected { c.selected } else { c.hover };
        let ring = c.focus_ring;
        let selector = format!("bot-avatar-{key}");
        let face_selector = format!("bot-avatar-face-{key}");
        let selected_selector = format!("{selector}-selected");
        let target = MoveTarget::new(MoveKind::Bot, bot);
        let tooltip = self.moves.as_ref()
            .and_then(|moves| moves.read(cx).row_status_words(&target))
            .map_or(tooltip.clone(), |words| format!("{tooltip} · {words}"));
        let row = div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector)
            .flex()
            .flex_none()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(3.))
            .w(px(48.))
            .h(px(54.))
            .rounded(radius::CARD)
            .when(selected, |d| d.bg(fill))
            .hover(move |d| d.bg(fill))
            .focus_visible(move |d| d.shadow(kuvo_ui::button::focus_ring(ring)))
            .cursor_pointer()
            .track_focus(&focus)
            .tab_index(0)
            .tooltip(move |_, cx| Tooltip::new(tooltip.clone()).build(cx))
            .on_click(self.row_click(key.clone(), cx))
            .child(
                div()
                    .flex_none()
                    .when(selected, |d| d.debug_selector(move || selected_selector))
                    .child(div().flex_none().debug_selector(move || face_selector).child(face)),
            )
            .child(
                div()
                    .h(px(10.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .children(gutter),
            );
        let row = crate::bot_face::wakes(row, bot, Some(focus));
        if source.is_some() || key.starts_with("bot:") {
            self.move_menu(&key, row, target, source)
        } else {
            row.into_any_element()
        }
    }

    fn failed_list(&self, id: &'static str, title: &'static str, why: &str, cx: &Context<Self>) -> AnyElement {
        CouldntLoad::new(id, title).then(why.to_owned()).dense()
            .on_retry(cx.listener(|this, _, _, cx| this.read_list(cx)))
            .retrying(self.reading.is_some())
            .into_any_element()
    }

    fn group_chat_rows(&self, bots: &Bots, compact: bool, cx: &mut Context<Self>) -> Vec<AnyElement> {
        use kuvo_ui::IconName as I;
        let mut rows = vec![];
        let mut header = SectionHeader::new("groups", "Group Chats");
        let enabled = self.client.advertises(kuvo_box::group_chats::FEATURE);
        if enabled {
            let mut create = Button::icon_only("new-group-chat", I::Plus, "Create Group Chat")
                .tooltip("Create Group Chat").ghost()
                .selected(self.is_selected(group_chats::NEW))
                .disabled(!self.has_fresh_bots() || self.client.gate().is_held())
                .on_click(self.row_click(group_chats::NEW.into(), cx));
            if !compact {
                create = create.size(ButtonSize::Small).icon_size(IconSize::Medium);
            }
            let action = div().debug_selector(|| "new-group-chat".into()).child(create);
            if compact {
                rows.push(action.into_any_element());
            } else {
                header = header.action(action);
            }
        }
        let chats = self.group_chats.as_ref().filter(|_| enabled).map(|view| view.read(cx));
        // (How another computer stands is said on its bots' rows and in Settings, not here.)
        if !compact && let Some(group_chats) = chats {
            if let Some(why) = &group_chats.problem {
                rows.push(self.failed_list("group-chats-error", "Couldn’t refresh group chats.", why, cx));
            } else if group_chats.list.is_none() {
                rows.push(loading("group-chats-loading", "Loading group chats…"));
            }
        }
        if !compact && bots.groups.is_empty() && let Some(why) = &bots.groups_failed {
            rows.push(self.failed_list("groups-failed", "Group chats couldn’t be read.", why, cx));
        }
        // (Its own copy: drawing a row takes the app, to give it the keyboard's focus.)
        let led = chats.and_then(|chats| chats.list.as_ref()).map(|list| list.group_chats.clone()).unwrap_or_default();
        for chat in led.iter().map(ChatRow::Led).chain(bots.groups.iter().map(ChatRow::Existing)) {
            rows.push(self.group_chat_row(chat, bots, compact, cx));
        }
        // With none, its heading stays for its + as Projects' and Chats' do; without a +, it goes
        // as On Other Computers' does.
        if !compact && (enabled || !rows.is_empty()) {
            rows.insert(0, div().debug_selector(|| "header-groups".into()).child(header).into_any_element());
        }
        rows
    }

    /// A group chat, in the bots' row: its members' faces, its name with when it last spoke, what
    /// was said last, and the same marks in the same place.
    fn group_chat_row(&self, chat: ChatRow<'_>, bots: &Bots, compact: bool, cx: &mut Context<Self>) -> AnyElement {
        use crate::groups::avatars;
        let fresh = self.has_fresh_bots();
        let (id, key, name, when, said, mark, target) = match chat {
            ChatRow::Led(chat) => (
                &chat.group_chat.id, group_chats::key(&chat.group_chat), &chat.name,
                chat.time_words.clone(), chat.activity.clone(), chat.mark(), None,
            ),
            ChatRow::Existing(group) => (
                &group.id, format!("group:{}", group.id), &group.name,
                group.last.as_ref().and_then(|last| last.time_short.clone()).unwrap_or_default(),
                // (Nothing said yet: what it's for.)
                group.last.as_ref().and_then(|last| last.line.clone()).or_else(|| group.purpose.clone()).unwrap_or_default(),
                group.mark(), Some(MoveTarget::new(MoveKind::Group, &group.id)),
            ),
        };
        let selected = self.is_selected(&key) || (target.is_some() && self.is_selected(&format!("edit-group:{id}")));
        let selector = format!("group-{id}");
        let mark = SidebarMark::chat(mark, fresh);
        let c = cx.theme().colors.clone();
        let places = match chat {
            ChatRow::Led(chat) => avatars::participants(chat, bots),
            ChatRow::Existing(group) => avatars::places(&group.members, bots),
        };
        let row_bg = if selected { c.sidebar.blend(c.selected) } else { c.sidebar };
        // (The compact strip has no names: a hover says the chat's, and what its mark means.)
        let tooltip = match &mark {
            Some(mark) => mark.tooltip(name),
            None if compact && !said.is_empty() => format!("{name} · {said}"),
            None => name.clone(),
        };
        if compact {
            let face = avatars::pair(id, places, COMPACT_FACE, row_bg, cx);
            let gutter = mark.as_ref().map(|mark| {
                let on = format!("{selector}-{}", mark.slug());
                div().debug_selector(move || on).child(mark.gutter(&c, cx)).into_any_element()
            });
            let row = self.avatar_row(key, id, tooltip, face, gutter, None, cx);
            return div().debug_selector(move || selector).child(row).into_any_element();
        }
        let face = avatars::pair(id, places, px(BOT_FACE), row_bg, cx);
        let avatar = div().id(SharedString::from(format!("{selector}-avatar"))).flex_none()
            .tooltip(move |_, cx| Tooltip::new(tooltip.clone()).build(cx)).child(face).into_any_element();
        let trailing = mark.as_ref().map(|mark| {
            let on = format!("{selector}-{}", mark.slug());
            div().debug_selector(move || on).child(mark.trailing(id, &c, selected.then_some(row_bg), cx)).into_any_element()
        });
        let moving = target.as_ref().and_then(|target| self.moves.as_ref()?.read(cx).row_status(target, cx));
        let detail = moving.unwrap_or_else(|| {
            // (What it says, for tests: "group-line-grp_launch-Mira: It passed.")
            let on = format!("group-line-{id}-{said}");
            // (While its box can't be heard: as last received, faint, as a bot's is.)
            let (color, least) = match &mark {
                _ if !fresh => (c.text_faint, APCA_FAINT),
                Some(mark) => (mark.detail_color(&c), APCA_MUTED),
                None => (c.text_muted, APCA_MUTED),
            };
            div().debug_selector(move || on).truncate().text_role(TextRole::RowDetail)
                .text_color(ensure_minimum_contrast(color, row_bg, least)).child(said).into_any_element()
        });
        let lines = bot_lines(name.clone(), Some((format!("{selector}-when-{when}"), when.as_str())), detail, trailing, selected, cx);
        let row = bot_row(selector, avatar, lines, selected, cx).on_click(self.row_click(key.clone(), cx));
        match target {
            Some(target) => self.move_menu(&key, row, target, None),
            None => row.into_any_element(),
        }
    }

    /// The + beside Bots: New Bot, and Bring Your Bots Over where this computer can. (Where it
    /// can't there's one thing to do, so the press does it.)
    fn new_bot_button(&self, cx: &mut Context<Self>) -> AnyElement {
        let imports = self.client.imports_bots();
        let on_page = self.is_selected("new") || self.is_selected(crate::workspace::IMPORT_PAGE);
        // (Each label is written where it's used: Help reads them from here.)
        let button = if imports {
            Button::icon_only("new-bot", kuvo_ui::IconName::Plus, "Add a Bot").tooltip("Add a Bot")
        } else {
            Button::icon_only("new-bot", kuvo_ui::IconName::Plus, "New Bot").tooltip("New Bot")
        };
        let button = button.ghost().size(ButtonSize::Small).icon_size(kuvo_ui::IconSize::Medium).selected(on_page);
        let held = self.client.gate().is_held();
        if held || !imports {
            return button.disabled(held).on_click(self.row_click("new".into(), cx)).into_any_element();
        }
        let view = cx.entity().downgrade();
        let menu = PopoverMenu::button("new-bot-menu", button, move |_, cx| {
            let (new, import) = (view.clone(), view.clone());
            cx.new(|cx| {
                Menu::new(cx)
                    .entry(MenuEntry::new("New Bot").icon(kuvo_ui::IconName::Plus).on_select(move |_, cx| {
                        new.update(cx, |this, cx| this.pick("new".into(), cx)).ok();
                    }))
                    .entry(MenuEntry::new("Bring Your Bots Over…").icon(kuvo_ui::IconName::Download).on_select(move |_, cx| {
                        import.update(cx, |_, cx| cx.emit(Go::ImportBots(None))).ok();
                    }))
            })
        });
        crate::shot_points::capture("new-bot-menu".into(), div().child(menu)).into_any_element()
    }

    fn bots_rows(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let c = cx.theme().colors.clone();
        // The area's name, with the ways to get a bot beside it.
        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .h(px(32.))
            .pl(space::S2)
            .pr(space::S1)
            .mb(space::S1)
            .child(div().text_role(TextRole::PaneTitle).text_color(c.text).child("Bots"))
            .child(self.new_bot_button(cx))
            .into_any_element();
        let bots = match &self.bots {
            Reading::NotYet => return vec![header, loading("bots-loading", "Loading bots…")],
            Reading::Failed(why) => return vec![header, self.failed_list("bots-failed", "Bots couldn’t be read.", why, cx)],
            Reading::Ready(bots) => bots,
        };
        let mut rows = vec![header];
        if bots.bots.is_empty() {
            rows.push(Empty::new("bots-none", "No bots on this computer yet.").dense().into_any_element());
        }
        for bot in bots.chief_first() {
            let main = bots.is_chief(&bot.id);
            let key = format!("bot:{}", bot.id);
            let selected = self.is_selected(&key);
            let row_bg = selected.then(|| c.sidebar.blend(c.selected));
            let fresh = self.has_fresh_bots();
            let status = SidebarMark::of(bot, fresh);
            let detail_color = status.as_ref().map_or(c.text_muted, |mark| mark.detail_color(&c));
            let reply = bot.last_reply.as_deref().filter(|_| fresh);
            let line = said_line(bot.line.as_ref(), bot.row(), fresh, self.now());
            let detail = if let Some(line) = line.as_ref().filter(|line| line.waking && reply.is_none()) {
                let muted = row_bg.map_or(c.text_muted, |bg| ensure_minimum_contrast(c.text_muted, bg, APCA_MUTED));
                let dot = row_bg.map_or(c.accent, |bg| ensure_minimum_contrast(c.accent, bg, APCA_MARK));
                div().flex().items_center().gap(space::S1).text_role(TextRole::RowDetail)
                    .text_color(muted)
                    .child(kuvo_ui::StatusDot::new(dot).size(kuvo_ui::DotSize::XSmall))
                    .child(line.words.clone())
            } else {
                // What it's doing as the box last said, while the box can't be heard (restarting,
                // reconnecting): kept, faint as last received, never swapped for its job and back.
                let words = match (reply, line.map(|line| line.words)) {
                    (Some(reply), _) => reply.to_owned(),
                    // (Chief, your main bot: "Main" says what it is, its long job left to its page.)
                    (_, line) if main => main_words(line.unwrap_or_default()),
                    (_, Some(words)) => words,
                    (_, None) => bot.job.clone(),
                };
                let detail_color = if fresh {
                    row_bg.map_or(detail_color, |bg| ensure_minimum_contrast(detail_color, bg, APCA_MUTED))
                } else {
                    row_bg.map_or(c.text_faint, |bg| ensure_minimum_contrast(c.text_faint, bg, APCA_FAINT))
                };
                // (What it says, for tests: "bot-line-bot_mira-2 at work".)
                let said = format!("bot-line-{}-{words}", bot.id);
                div().debug_selector(move || said).truncate().text_role(TextRole::RowDetail).text_color(detail_color).child(words)
            };
            let selector = format!("bot-{}", bot.id);
            let target = MoveTarget::new(MoveKind::Bot, &bot.id);
            let move_status = self.moves.as_ref().and_then(|moves| moves.read(cx).row_status(&target, cx));
            let face = if move_status.is_some() {
                crate::bot_face::still_bot_face(&bot.id, &bot.look, px(BOT_FACE))
            } else {
                bot_face(&bot.id, &bot.look, px(BOT_FACE))
            };
            let avatar = crate::bot_face::sidebar_avatar(&bot.id, &bot.name, face, status.as_ref());
            let trailing = status.as_ref().map(|mark| mark.trailing(&bot.id, &c, row_bg, cx));
            let computer = bot_location(bot.machine.as_deref(), main && reply.is_some());
            let detail = move_status.unwrap_or_else(|| detail.into_any_element());
            let beside = computer.as_deref().map(|name| (format!("bot-computer-{}-{name}", bot.id), name));
            let lines = bot_lines(bot.name.clone(), beside, detail, trailing, selected, cx);
            let row = bot_row(selector, avatar, lines, selected, cx).on_click(self.row_click(key.clone(), cx));
            let row = crate::bot_face::wakes(row, &bot.id, None);
            // (One whose making never finished only goes: it doesn't move.)
            rows.push(if bot.unfinished { row.into_any_element() } else { self.move_menu(&key, row, target, None) });
        }
        // The bots that live on your other computers, as the box says each last told it.
        if !bots.elsewhere.is_empty() {
            rows.push(SectionHeader::new("elsewhere", "On Other Computers").into_any_element());
            for listed in bots.elsewhere_chief_first() {
                let there = There::of(listed);
                let key = format!("elsewhere:{}", there.id);
                let selected = self.is_selected(&key);
                let selector = format!("elsewhere-{}", there.id);
                // What waits for it or was refused; else what it's doing, as its computer last
                // said, with where it lives after it ("1 at work · lab").
                let status = self.sandbox_bots.get(&listed.id);
                let reply = listed.last_reply.as_deref().filter(|_| self.has_fresh_bots() && status.is_none());
                let mark = SidebarMark::elsewhere(listed).filter(|_| status.is_none());
                let offline = mark.as_ref().filter(|_| listed.away && !there.waiting && !there.refused);
                let location = (reply.is_some() || offline.is_some()).then_some(there.computer.as_str());
                let computer = bot_location(location, location.is_some() && bots.is_chief(&there.id));
                let (line, away) = if let Some(offline) = offline {
                    (offline.words().to_owned(), self.away_words(listed).filter(|s| !s.is_empty()))
                } else if let Some(reply) = reply {
                    (reply.to_owned(), None)
                } else if let Some(status) = status {
                    (status.words.clone(), None)
                } else {
                    let line = said_line(listed.line.as_ref(), listed.row(), self.has_fresh_bots(), self.now()).map(|line| line.words).unwrap_or_default();
                    let line = if bots.is_chief(&there.id) { main_words(line) } else { line };
                    let away = self.away_words(listed).filter(|words| !words.is_empty() && !there.waiting && !there.refused);
                    (line, away)
                };
                let target = MoveTarget::new(MoveKind::Bot, &there.id);
                let move_status = self.moves.as_ref().and_then(|moves| moves.read(cx).row_status(&target, cx));
                let face = match &there.look {
                    Some(look) if move_status.is_some() => crate::bot_face::still_bot_face(&there.id, look, px(BOT_FACE)),
                    Some(look) => bot_face(&there.id, look, px(BOT_FACE)),
                    None => kuvo_ui::AvatarFrame::blank(px(BOT_FACE)).into_any_element(),
                };
                let raw_detail_color = mark.as_ref().map_or(c.text_muted, |mark| mark.detail_color(&c));
                let there_row_bg = selected.then(|| c.sidebar.blend(c.selected));
                let detail_color = there_row_bg.map_or(raw_detail_color, |bg| ensure_minimum_contrast(raw_detail_color, bg, APCA_MUTED));
                let tooltip = status.map(|status| format!("{} · {}", there.name, status.words));
                let avatar = crate::bot_face::sidebar_avatar(&there.id, tooltip.as_deref().unwrap_or(&there.name), face, mark.as_ref());
                let trailing = mark.as_ref().map(|mark| mark.trailing(&there.id, &c, there_row_bg, cx));
                let detail = move_status.unwrap_or_else(|| {
                    div().min_w_0().flex().items_center().gap(px(4.))
                        .child({
                            // (What it says, for tests: "bot-line-bot_wren-On lab".)
                            let said = format!("bot-line-{}-{line}", there.id);
                            div().debug_selector(move || said).min_w_0().truncate().text_role(TextRole::RowDetail).text_color(detail_color).child(line)
                        })
                        .children(away.map(|words| {
                            // (What it says, for tests: "seen 2h".)
                            let said = format!("bot-said-{}-{words}", there.id);
                            div().debug_selector(move || said).child(kuvo_ui::notice::on_name(words, cx))
                        }))
                        .into_any_element()
                });
                let beside = computer.as_deref().map(|name| (format!("bot-computer-{}-{name}", there.id), name));
                let lines = bot_lines(there.name.clone(), beside, detail, trailing, selected, cx);
                let row = bot_row(selector, avatar, lines, selected, cx).on_click(self.row_click(key.clone(), cx));
                let row = crate::bot_face::wakes(row, &there.id, None);
                let row = match RemoteSource::of(listed).filter(|_| !there.unfinished) {
                    Some(source) => self.move_menu(&key, row, target, Some(source)),
                    None => row.into_any_element(),
                };
                rows.push(row);
            }
        }
        rows.extend(self.group_chat_rows(bots, false, cx));
        rows
    }

    fn queue_rows(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let c = cx.theme().colors.clone();
        // (Not read yet, or its computer can't say it now: the page beside says it's loading, once.
        // Nothing here meanwhile: no rows, counts or none.)
        let queue = match &self.queue {
            Reading::NotYet => return Vec::new(),
            Reading::Failed(why) => return vec![self.failed_list("queue-failed", "The Work Queue couldn’t be read.", why, cx)],
            Reading::Ready(queue) => queue,
        };
        // Counts cover the whole queue even when filters narrow the list.
        let counts = &queue.counts;
        let faint_on = |selected: bool| {
            if selected {
                ensure_minimum_contrast(c.text_faint, c.sidebar.blend(c.selected), APCA_FAINT)
            } else {
                c.text_faint
            }
        };
        let open = |selector: String, n: Option<usize>, selected: bool| {
            div().children(n.map(|n| div().debug_selector(move || format!("{selector}-open-{n}")).text_role(TextRole::Meta).text_color(faint_on(selected)).child(format!("{n} open"))))
        };
        let mut rows = Vec::new();
        let all_selected = self.selected.is_none();
        let all = NavRow::new("queue-all", "All Items").icon(kuvo_ui::IconName::Queue).trailing(open("queue-all".into(), counts.open_total, all_selected)).selected(all_selected).on_click(cx.listener(|this, _, _, cx| {
            this.select(None, cx);
            cx.emit(Picked);
        }));
        rows.push(div().debug_selector(|| "queue-all".into()).pb(space::S0_5).child(all).into_any_element());
        // Labels are the box's, and all yours: made from here, and each changed or removed from
        // its own menu (a right-click), through the box's route.
        let page = self.queue_page.clone();
        let new_label = Button::icon_only("new-label", kuvo_ui::IconName::Plus, "New Label").ghost().size(ButtonSize::Small).icon_size(kuvo_ui::IconSize::Medium).tooltip("New Label").disabled(self.client.gate().is_held()).on_click(move |_, _, cx| {
            if let Some(page) = &page {
                page.update(cx, |page, cx| page.act(QueueAct::NewLabel, cx));
            }
        });
        rows.push(SectionHeader::new("labels", "Labels").action(div().debug_selector(|| "new-label".into()).child(new_label)).into_any_element());
        if queue.labels.is_empty() {
            rows.push(Empty::new("labels-none", "No labels yet.").then("Make one with +, to say what kind of work an item is.").dense().into_any_element());
        }
        for label in &queue.labels {
            let key = format!("label:{}", label.id);
            let selector = format!("label-{}", label.id);
            let counted = counts.labels_open.as_ref().map(|open| open.get(&label.id).copied().unwrap_or(0));
            let selected = self.is_selected(&key);
            let row = NavRow::new(SharedString::from(selector.clone()), label.name.clone())
                .leading(div().flex().items_center().justify_center().size(px(16.)).child(label_dot(&label.color)))
                .trailing(open(selector.clone(), counted, selected))
                .selected(selected)
                .on_click(self.row_click(key, cx));
            // Its menu: from a ••• that shows under the pointer, and from a right-click.
            let (page, id) = (self.queue_page.clone(), label.id.clone());
            let build = move |_: &mut Window, cx: &mut App| {
                let (page, id) = (page.clone(), id.clone());
                cx.new(|cx| {
                    let act = |act: QueueAct| {
                        let page = page.clone();
                        move |_: &mut Window, cx: &mut App| {
                            if let Some(page) = &page {
                                page.update(cx, |page, cx| page.act(act.clone(), cx));
                            }
                        }
                    };
                    Menu::new(cx)
                        .width(px(200.))
                        .entry(MenuEntry::new("Edit Label…").icon(kuvo_ui::IconName::Pencil).on_select(act(QueueAct::EditLabel(id.clone()))))
                        .entry(MenuEntry::new("Remove Label…").icon(kuvo_ui::IconName::Trash).destructive().on_select(act(QueueAct::RemoveLabel(id.clone()))))
                })
            };
            let more_selector = format!("label-{}-more", label.id);
            let hover = c.pressed;
            let trigger = div()
                .id(SharedString::from(more_selector.clone()))
                .debug_selector(move || more_selector)
                .flex()
                .items_center()
                .justify_center()
                .size(px(22.))
                .rounded(radius::SMALL)
                .hover(move |s| s.bg(hover))
                // (Its press is its own: the row under it isn't picked.)
                .on_click(|_, _, cx| cx.stop_propagation())
                .tooltip(|_, cx| kuvo_ui::menu::Tooltip::new("Label actions").build(cx))
                .child(Icon::new(kuvo_ui::IconName::More).color(c.icon));
            let more = PopoverMenu::new(SharedString::from(format!("label-more-{}", label.id)), trigger, build.clone()).align_right();
            let row = row.hover_trailing(more);
            let menu = ContextMenuArea::new(SharedString::from(format!("label-menu-{}", label.id)), row, build);
            rows.push(div().debug_selector(move || selector).pb(space::S0_5).child(menu).into_any_element());
        }
        // The open items without a label, last: in none of the rows above, they have one of their
        // own while there are any (or it's open). Its count is the box's; a box that doesn't send
        // it has no row. It's no label: nothing to edit or remove.
        let key = crate::queue::NO_LABEL_KEY;
        let selected = self.is_selected(key);
        if let Some(n) = counts.no_label_open.filter(|n| *n > 0 || selected) {
            let row = NavRow::new("label-none", "No Label")
                .leading(div().flex().items_center().justify_center().size(px(16.)).child(no_label_dot(cx)))
                .trailing(open("label-none".into(), Some(n), selected))
                .selected(selected)
                .on_click(self.row_click(key.into(), cx));
            rows.push(div().debug_selector(|| "label-none".into()).pb(space::S0_5).child(row).into_any_element());
        }
        rows
    }
}

/// A computer's line under its name, from the box's facts: the one this window shows says so; one
/// that isn't reached says that, one the box only knows of through another says through which; else its system, or Kuvo's version there, as it said them.
pub fn computer_line(computer: &Computer) -> String {
    if computer.here {
        return computer.system.clone().unwrap_or_else(|| computer.title.clone());
    }
    if computer.is_older() {
        return computer.reach_title("held");
    }
    if computer.reach == "connected" {
        computer.system.clone().or_else(|| computer.kuvo_version().map(|version| format!("Kuvo {version}"))).unwrap_or_else(|| computer.title.clone())
    } else {
        computer.title.clone()
    }
}

/// What a bot's row says under its name, in its box's words. None: its job.
///
/// While the box can't be heard (not `fresh`), the same rule words what it last said, so "Last
/// active 3h ago" keeps counting and a wake-up isn't said to be starting one still.
fn said_line(said: Option<&Line>, row: bot_words::Row<'_>, fresh: bool, at: f64) -> Option<Line> {
    if fresh {
        // COMPAT(2027-03-11): a box from before `line` leaves it out. Goes with the app's other old-box fallbacks.
        return said.cloned().or_else(|| row.line(at).0);
    }
    let last = row.line(at).0?;
    if last.waking { last.kept.map(|words| Line { words, ..Line::default() }) } else { Some(last) }
}

/// Keep Chief's role beside its computer when the reply fills the second line.
fn bot_location(computer: Option<&str>, main: bool) -> Option<String> {
    if main {
        Some(main_words(computer.unwrap_or_default().to_owned()))
    } else {
        computer.map(str::to_owned)
    }
}

/// Chief's row's line: "Main", before what it's doing where there's anything to say.
fn main_words(words: String) -> String {
    if words.is_empty() { "Main".to_owned() } else { format!("Main · {words}") }
}

/// How soon a Work Queue still starting is read again, and the longest it waits between reads.
const QUEUE_RETRY_FIRST: std::time::Duration = std::time::Duration::from_secs(2);
const QUEUE_RETRY_MOST: std::time::Duration = std::time::Duration::from_secs(30);
/// A bot's face in the Bots sidebar, in points: its rows are this plus even padding above and
/// below. Other places keep their own sizes (the header's 22, a mention's 16).
const BOT_FACE: f32 = 40.;
const COMPACT_FACE: Pixels = px(36.);

pub(crate) fn unknown_bot_look() -> Look {
    Look { color: "graphite".into(), shape: "round".into(), face: "calm".into() }
}

/// A look's colour, by its name (graphite for one this doesn't know).
pub fn look_tint(color: &str) -> Hsla {
    kuvo_ui::theme::look_tint(color)
}

/// A bot's face, live (`bot_face`): the creature of the bot `id` in `look`.
pub fn bot_face(id: &str, look: &Look, size: Pixels) -> AnyElement {
    crate::bot_face::bot_face(id, look, size)
}

/// A sidebar's list still on its way: the loading line, at its rows' inset.
fn loading(id: &'static str, words: &'static str) -> AnyElement {
    div().px(space::S2).child(LoadingLabel::new(id, words).compact()).into_any_element()
}

/// The main view of an area whose pages aren't in the app yet: what was picked, and that.
pub fn placeholder(area: Area, title: SharedString) -> AnyElement {
    Empty::new("placeholder", title).icon(area.icon()).then("Coming to the desktop app.").fill().into_any_element()
}

/// A new view for each area past Sessions.
pub fn views(client: &BoxClient, live: bool, cx: &mut App) -> Vec<(Area, gpui::Entity<AreaView>)> {
    [Area::Bots, Area::Queue, Area::Settings].into_iter().map(|area| (area, cx.new(|cx| AreaView::new(area, client.clone(), live, cx)))).collect()
}

#[cfg(test)]
mod tests {
    use super::{computer_line, said_line};
    use kuvo_box::areas::Bot;

    #[test]
    fn a_held_read_is_empty_without_an_area_error() {
        let read = super::reading::<super::Bots>(Err(kuvo_box::Error::NeedsUpdating { missing: vec!["typed".into()] }), &super::Reading::NotYet);
        assert!(matches!(read, super::Reading::Ready(bots) if bots.bots.is_empty()));
    }

    #[cfg(feature = "stand-in")]
    #[gpui::test]
    fn a_bots_answer_survives_an_overlapping_failure(cx: &mut gpui::TestAppContext) {
        use gpui::AppContext as _;

        use super::{Area, AreaView, Bots, BoxClient, Followed, Read, State};
        use crate::stand_in::{Replies, StandIn};

        let stand_in = StandIn::at(Replies::Never, 1_794_650_000_000.);
        let client = BoxClient::new(stand_in.clone());
        let said = client.bots_said().unwrap();
        let failure = || kuvo_box::Error::Unreachable("offline".into());
        cx.update(|cx| {
            let view = cx.new(|cx| AreaView::new(Area::Bots, client, false, cx));
            view.update(cx, |view, cx| {
                // The stream answers while a list request is in flight. Reopening Bots
                // must keep that answer even if the request itself fails.
                view.reading = Some(cx.spawn(async |_, _| std::future::pending().await));
                view.take_followed_bots(Followed::Now(said.clone()), cx);
                stand_in.bots_readable(false);
                view.shown(cx);
                view.reading = None;
                assert_eq!(crate::bot_face::faces(cx).borrow().shown("bot_docs"), Some(State::Done));

                // Conversely, an in-flight list that succeeds can replace a stream failure.
                view.reading = Some(cx.spawn(async |_, _| std::future::pending().await));
                view.take_followed_bots(Followed::Failed(failure()), cx);
                view.reading = None;
                view.take(Read::Bots(Ok(Bots { pending_computers: said.pending_computers, bots: said.bots, ..Bots::default() })), cx);
                assert_eq!(crate::bot_face::faces(cx).borrow().shown("bot_docs"), Some(State::Done));
            });
        });
    }

    /// A computer’s line uses its box’s reach and system details.
    #[test]
    fn a_computers_line_says_how_the_box_reaches_it() {
        let computer = |json: &str| serde_json::from_str::<kuvo_box::areas::Computer>(json).unwrap();
        let line = |json: &str| computer_line(&computer(json));
        assert_eq!(line(r#"{"key":"a","name":"devbox","kind":"machine","reach":"connected","system":"Ubuntu 24.04.1 LTS","via":"relay","working":0,"limits":[]}"#), "Ubuntu 24.04.1 LTS");
        assert_eq!(line(r#"{"key":"a","name":"devbox","kind":"machine","reach":"connecting","title":"Connecting","via":"relay","working":0,"limits":[]}"#), "Connecting");
        assert_eq!(line(r#"{"key":"a","name":"devbox","kind":"machine","reach":"away","title":"Can’t be reached","via":"relay","working":0,"limits":[]}"#), "Can’t be reached");
    }

    const HOUR: f64 = 3_600_000.;

    fn bot(more: serde_json::Value) -> Bot {
        let mut row = serde_json::json!({ "id": "bot_mira", "session": "ses_mira", "name": "Mira", "look": { "color": "sky", "shape": "round", "face": "calm" } });
        row.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        serde_json::from_value(row).unwrap()
    }

    /// Its words, and the part of them that waits on you.
    fn line(bot: &Bot, fresh: bool) -> Option<(String, Option<String>)> {
        said_line(bot.line.as_ref(), bot.row(), fresh, 4. * HOUR).map(|line| (line.words, line.waiting))
    }

    #[test]
    fn a_bots_line_is_the_one_its_box_sends() {
        let said = bot(serde_json::json!({
            "now": { "working": 2, "asking": 0, "state": "working" },
            "line": { "words": "3 at work, 2 waiting on you", "waiting": "2 waiting on you" },
        }));
        assert_eq!(line(&said, true), Some(("3 at work, 2 waiting on you".into(), Some("2 waiting on you".into()))), "never counted here");
    }

    /// COMPAT(2027-03-11): a box from before `line`.
    #[test]
    fn an_older_boxs_bot_is_worded_from_its_facts() {
        let says = |now| line(&bot(serde_json::json!({ "now": now })), true);
        assert_eq!(says(serde_json::json!({ "working": 1, "asking": 1, "state": "needsYou" })), Some(("1 waiting on you · 1 at work".into(), Some("1 waiting on you".into()))));
        assert_eq!(says(serde_json::json!({ "working": 2, "asking": 0, "state": "working" })), Some(("2 at work".into(), None)));
        assert_eq!(says(serde_json::json!({ "working": 0, "asking": 0, "finished": HOUR })), Some(("Last active 3h ago".into(), None)));
        assert_eq!(says(serde_json::json!({ "working": 0, "asking": 0 })), None, "a bot with no session listed shows its job");
    }

    #[test]
    fn a_line_its_box_cant_renew_keeps_counting_and_drops_its_wake_up() {
        let quiet = bot(serde_json::json!({ "now": { "working": 0, "asking": 0, "finished": HOUR }, "line": { "words": "Last active 1h ago" } }));
        assert_eq!(line(&quiet, true).unwrap().0, "Last active 1h ago");
        assert_eq!(line(&quiet, false).unwrap().0, "Last active 3h ago");
        let woken = bot(serde_json::json!({
            "now": { "working": 1, "asking": 0, "state": "working", "waking": true },
            "line": { "words": "Waking up…", "waking": true, "kept": "1 at work" },
        }));
        assert_eq!(line(&woken, true).unwrap().0, "Waking up…");
        assert_eq!(line(&woken, false).unwrap().0, "1 at work");
    }
}
