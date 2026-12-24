//! What the areas past Sessions keep and show: Bots (its bots, with what each is doing now, and
//! group chats, listed in the sidebar), the Work Queue, Computers (yours, as the box lists them) and
//! Settings (its sections, in the sidebar while it's open). Each is its own view, kept while another
//! area shows; Bots and the Work Queue ask the box as they open, and the window hands Computers the
//! list its title bar draws too.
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
    ActiveTheme, Button, ButtonSize, CouldntLoad, Empty, LoadingLabel, StyledType, TextRole,
    row::{bot_lines, bot_row},
    menu::{ContextMenuArea, Menu, MenuEntry, MenuItem, Tooltip},
    theme::{APCA_FAINT, APCA_MARK, APCA_MUTED, ensure_minimum_contrast, radius, space},
};

use crate::area::Area;
use crate::bot_face::SidebarMark;
use crate::bots::{BotsEvent, BotsView, There};
use crate::computers::{ComputersEvent, ComputersView};
use crate::group_chats::{self, GroupChats};
use crate::groups::{GroupsEvent, GroupsView};
use crate::moves::RemoteSource;
use crate::queue::{QueueEvent, QueueView};
use crate::settings::{Opened, Pick, SettingsView};
use crate::time;
use kuvo_box::follow::Followed;

mod bot_list;
pub mod pins;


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
    /// What's pinned on top; none: it couldn't be read, or an older box keeps none.
    pub pins: Option<kuvo_box::bots::Pins>,
    /// The bots by id, in the order to list them in.
    pub order: Vec<String>,
}

impl Bots {
    fn of(said: BotsSaid, groups: Vec<Group>, groups_failed: Option<String>) -> Bots {
        let BotsSaid { pending_computers, bots, elsewhere, held, refused, held_unsaid, primary, pins, order } = said;
        Bots { pending_computers, bots, elsewhere, held, refused, held_unsaid, groups, groups_failed, primary, pins, order }
    }

    /// The bots' part of it, as the box says it.
    fn said(&self) -> BotsSaid {
        let Bots { pending_computers, bots, elsewhere, held, refused, held_unsaid, primary, pins, order, .. } = self.clone();
        BotsSaid { pending_computers, bots, elsewhere, held, refused, held_unsaid, primary, pins, order }
    }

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

/// What was picked is deleted, and another is picked in its place: its page shows if the window is
/// still there. (The delete's answer can come once you've gone elsewhere.)
pub struct PickedAfterDelete;

/// Somewhere the window is to go, asked from an area's page.
#[derive(Clone, Debug, PartialEq)]
pub enum Go {
    /// The Work Queue, with only what a bot (its id and name) is to do.
    BotItems { bot: String, name: String },
    BotItem(String),
    PairAgain,
    /// The settings of a bot or a group chat of the list, by its row's key.
    BotSettings(String),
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

/// How the column shows the bots: as rows or, dragged narrow, as faces; and which is marked.
#[derive(Default, PartialEq, Eq)]
pub(crate) struct InColumn {
    pub narrow: bool,
    pub marked: Marked,
}

#[derive(Default, PartialEq, Eq)]
pub(crate) enum Marked {
    /// The one picked: Bots is open.
    #[default]
    Picked,
    /// Only this bot, whose session is open. (None: nothing of a bot's is.)
    Bot(Option<String>),
}

/// One area: what's picked in it, and its pages.
pub struct AreaView {
    /// Computers' main view, in the Computers area.
    computers_page: Option<gpui::Entity<ComputersView>>,
    /// Machines still joining, as the box listed them beside your computers.
    joining: Vec<Computer>,
    _computers_page: Vec<gpui::Subscription>,
    area: Area,
    in_column: InColumn,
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
    /// The window is in the background: what comes to an open chat then isn't seen before it's back.
    window_away: bool,
    /// When you came to the open chat (ms), where its box doesn't know yet.
    arrived: Option<f64>,
    /// When you last left each bot's chat here (ms), since its box was last told.
    left: std::collections::HashMap<String, f64>,
    followed_meanwhile: Option<FollowedDuringRead>,
    /// Where the column drew each bot's row last, by its key: the keyboard brings one into view by it.
    row_bounds: std::rc::Rc<std::cell::RefCell<std::collections::HashMap<String, gpui::Bounds<gpui::Pixels>>>>,
    pins: pins::PinChanges,
}

struct FollowedDuringRead {
    said: BotsSaid,
    /// A line from before a replacement read is useful if that read fails.
    newer_than_read: bool,
}

impl EventEmitter<Picked> for AreaView {}
impl EventEmitter<PickedAfterDelete> for AreaView {}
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
        AreaView { group_chats, moves: None, _bots_follow: bots_follow, reachability: Reachability::Unanswered, queue_starting: false, counts_unconfirmed: false, queue_retry: None, queue_retry_after: QUEUE_RETRY_FIRST, shown: true, chat_open: None, seen_told: None, window_away: false, arrived: None, left: Default::default(), followed_meanwhile: None, _groups_follow: groups_follow, groups, _groups: groups_subscriptions, computers_page, joining: Vec::new(), _computers_page: computers_subscriptions, queue_page, _queue_page: queue_subscriptions, page, _page: page_subscriptions, area, in_column: InColumn::default(), client, live, bots: Reading::NotYet, sandbox_bots: Default::default(), queue: Reading::NotYet, computers: Reading::NotYet, this_box: crate::launch::HERE.into(), this_kind: String::new(), selected, now: None, reading: None, settings, _settings_picks: picks, _settings_shows: shows, _settings_opens: opens, _settings_integrations: integrations, _settings_shortcuts: shortcuts, _settings_changes: changes, row_bounds: Default::default(), pins: Default::default() }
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
                let bots = Bots::of(said, groups, groups_failed);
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
            self.leave_chat();
            self.chat_open = bot;
            self.arrived = Some(self.now());
            // (Opened again later, it's told again.)
            self.seen_told = None;
            self.tell_seen(cx);
        }
    }

    /// The window went to the background, or is back. Nothing is told for that alone: what an open
    /// chat said meanwhile is seen as it's back, all of it at once.
    pub fn set_window_away(&mut self, away: bool, cx: &mut Context<Self>) {
        if self.window_away == away { return; }
        if away {
            self.leave_chat();
        } else {
            self.arrived = Some(self.now());
        }
        self.window_away = away;
        self.tell_seen(cx);
    }

    fn leave_chat(&mut self) {
        if let Some(bot) = self.chat_open.clone().filter(|_| !self.window_away) {
            self.left.insert(bot, self.now());
        }
    }

    /// The box told what you've seen of the bot whose conversation shows: as it opens, and again as
    /// it finishes or stops while you watch. With it goes when you left it before, which its Activity
    /// lists what ended since by. What that clears is the box's to say: the box of the
    /// computer the bot lives on. One that couldn't be told is told again at the next chance.
    fn tell_seen(&mut self, cx: &mut Context<Self>) {
        let (Some(open), Reading::Ready(bots)) = (self.chat_open.as_ref().filter(|_| !self.window_away), &self.bots) else { return };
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
        let ago = |at: f64| (self.now() - at).max(0.) as u64;
        let visit = kuvo_box::bots::Visit { arrived: self.arrived.map(ago), left: self.left.get(&id).filter(|_| self.arrived.is_some()).map(|left| ago(*left)) };
        if !self.live {
            let answer = client.bot_seen(&id, visit);
            self.seen_answered(&told, answer.is_ok());
            return;
        }
        cx.spawn(async move |this, cx| {
            let answer = cx.background_executor().spawn(async move { client.bot_seen(&id, visit) }).await;
            this.update(cx, |this, _| this.seen_answered(&told, answer.is_ok()))
            .ok();
        })
        .detach();
    }

    /// Its box knows what was `told`, or couldn't be told: then it is at the next chance.
    fn seen_answered(&mut self, told: &(String, Option<u64>), heard: bool) {
        if self.seen_told.as_ref() != Some(told) { return; }
        if heard {
            self.arrived = None;
            self.left.remove(&told.0);
        } else {
            self.seen_told = None;
        }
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
                    let kept = before.map(|bots| BotsSaid { held_unsaid: false, ..bots.said() });
                    let groups = before.map(|bots| bots.groups.clone()).unwrap_or_default();
                    let groups_failed = before.and_then(|bots| bots.groups_failed.clone());
                    self.bots = Reading::Ready(Bots::of(said.keeping(kept.as_ref()), groups, groups_failed));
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
                self.pins_heard();
                self.refresh_sandbox_bots(cx);
                self.tell_faces(cx);
                // The same reading, handed to the page.
                let said = match &self.bots {
                    Reading::NotYet => Reading::NotYet,
                    Reading::Failed(why) => Reading::Failed(why.clone()),
                    Reading::Ready(bots) => Reading::Ready(bots.said()),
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

    /// A bot's look and how it is now, as its row here has them (none: in no list, or not read yet).
    pub(crate) fn bot_seen(&self, id: &str) -> Option<(Option<Look>, State)> {
        let bots = ready(&self.bots)?;
        if let Some(bot) = bots.bots.iter().find(|bot| bot.id == id) {
            return Some((Some(bot.look.clone()), self.bot_state(bot)));
        }
        bots.elsewhere.iter().find(|bot| bot.id == id).map(|bot| (bot.look.clone(), self.elsewhere_state(bot)))
    }

    pub(crate) fn still_bot_avatar(&self, id: &str, size: Pixels) -> AnyElement {
        let (look, state) = self.bot_seen(id).unwrap_or((None, State::Offline));
        crate::bot_face::still_avatar(id, &look.unwrap_or_else(unknown_bot_look), state, size)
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
    /// as it's drawn, or the one above where it was the last; with none left, nothing
    /// picked, and the page's empty state.
    fn pick_after_delete(&mut self, key: &str, cx: &mut Context<Self>) {
        let keys = self.listed_keys(cx);
        // (Already gone from the list, read again before the delete's answer: its first.)
        let next = match keys.iter().position(|each| each == key) {
            Some(at) => keys.get(at + 1).or_else(|| at.checked_sub(1).and_then(|above| keys.get(above))),
            None => keys.first(),
        };
        self.select(next.cloned(), cx);
        cx.emit(PickedAfterDelete);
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
            Bots::of(said, groups, groups_failed)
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
            return div().id("area-frame").size_full();
        }
        // (The column scrolls: this is as tall as its rows.)
        let narrow = self.in_column.narrow;
        let rows = match self.area {
            Area::Bots if narrow => self.narrow_rows(cx),
            Area::Bots => self.list_rows(cx),
            _ => Vec::new(),
        };
        div()
            .id("area-frame")
            .debug_selector(move || if narrow { "bot-avatars".into() } else { "area-bots".into() })
            .w_full()
            .when(narrow, |d| d.flex().flex_col().items_center().gap(space::S1))
            .children(rows)
    }
}

impl AreaView {
    pub(crate) fn set_in_column(&mut self, how: InColumn, cx: &mut Context<Self>) {
        if self.in_column != how {
            self.in_column = how;
            cx.notify();
        }
    }

    /// Where a bot's row was drawn last.
    pub(crate) fn row_bounds(&self, key: &str) -> Option<gpui::Bounds<gpui::Pixels>> {
        self.row_bounds.borrow().get(key).copied()
    }

    fn row_click(&self, key: String, cx: &Context<Self>) -> impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static {
        cx.listener(move |this, _, _, cx| this.pick(key.clone(), cx))
    }

    fn is_selected(&self, key: &str) -> bool {
        self.in_column.marked == Marked::Picked && self.selected.as_deref() == Some(key)
    }

    fn failed_list(&self, id: &'static str, title: &'static str, why: &str, cx: &Context<Self>) -> AnyElement {
        CouldntLoad::new(id, title).then(why.to_owned()).dense()
            .on_retry(cx.listener(|this, _, _, cx| this.read_list(cx)))
            .retrying(self.reading.is_some())
            .into_any_element()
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

/// How soon a Work Queue still starting is read again, and the longest it waits between reads.
const QUEUE_RETRY_FIRST: std::time::Duration = std::time::Duration::from_secs(2);
const QUEUE_RETRY_MOST: std::time::Duration = std::time::Duration::from_secs(30);
/// A bot's face in the Bots sidebar, in points: its rows are this plus even padding above and
/// below. Other places keep their own sizes (the header's 22, a mention's 16).
const BOT_FACE: f32 = 40.;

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
