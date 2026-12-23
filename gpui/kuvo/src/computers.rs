//! The Computers area's main view (#5368, the user's pick 2A): your computers as one quiet list, the
//! setup's update said once over them, a computer's page (how it stands, what's at work there, which
//! opens it, its plan where it's a rented sandbox, Settings and a folded Details, then a few quiet
//! actions), Plans (#5112, `crate::plans`), and Add a Computer. Every fact is its box's
//! (`kuvo/computers`, PROTOCOL.md "Computers"), and so is what can be done with each (`actions`:
//! connecting again, renaming, removing, each with the box's words), done by the box, never here
//! instead; and who leads your setup (`kuvo/setup`), changed through its routes (`manage`).
//! Adding a machine is the box's too (`kuvo/computers/add`, "Adding one"): this takes the
//! address, and draws the box's steps, its question and its words.
//!
//! Picked by the area's sidebar: nothing (all of them), `this` (the computer this window shows),
//! `computer:<key>` (another), `plans` (or `plans:<subscription>`, changing a sandbox's plan), or
//! `add` (Add a Computer).

use std::collections::HashMap;

use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Hsla, InteractiveElement, IntoElement, ListAlignment, ListState, ParentElement, Render, SharedString, StatefulInteractiveElement, Styled,
    Task, Window, div, list, prelude::FluentBuilder as _, px,
};
use kuvo_box::BoxClient;
use kuvo_box::accounts::{Confirm, said};
use kuvo_box::areas::{AddTry, Adding, Computer, SetupUpdate};
use kuvo_box::boxes::Pairing;
use kuvo_box::follow::{Follow, Followed};
use kuvo_ui::{
    ActiveTheme, Card, Icon, IconName, IconSize, ListHeader, ListRow, Notice, Segment, Segmented, StyledType, Tone as NoticeTone, TypeSize,
    button::{Button, ButtonSize},
    menu::Tooltip,
    small::spinner,
    text_field::{TextField, TextFieldEvent},
    theme::{radius, space},
};

use crate::areas::{Reading, reading};
use crate::join_setup::{JoinEvent, JoinSetup};
use crate::settings::page::sheet;
use crate::this_kuvo::{Stands, ThisKuvo, Unchecked};
use crate::workspace::{HeldUpdate, UpdateDoes, behind_words, held_words};

#[path = "computers_joining.rs"]
pub(crate) mod joining;
#[path = "computers_manage.rs"]
mod manage;
#[path = "computers_rental.rs"]
pub mod rental;
#[path = "computers_setup_code.rs"]
mod setup_code;
use manage::Sheet;

/// How Add a Computer adds one: with a setup code (the default), or over SSH.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AddWay {
    Code,
    Ssh,
}

/// The widest the page's cards grow (Settings' width).
const PAGE_WIDTH: f32 = 720.;

/// What the page shows.
#[derive(Clone, Debug, PartialEq)]
pub enum Shown {
    /// The computer this window shows.
    This,
    /// Another, by its box's key.
    Computer(String),
    /// Plans: a new purchase, or (a subscription) changing a sandbox's plan.
    Plans(Option<String>),
    Add,
}

impl Shown {
    pub fn from_key(key: Option<&str>) -> Shown {
        match key {
            None | Some("this") => Shown::This,
            Some("add") => Shown::Add,
            Some("plans") => Shown::Plans(None),
            Some(key) if key.starts_with("plans:") => Shown::Plans(key.strip_prefix("plans:").map(str::to_owned)),
            Some(key) => key.strip_prefix("computer:").map(|key| Shown::Computer(key.to_owned())).unwrap_or(Shown::This),
        }
    }
}

pub enum ComputersEvent {
    PairAgain,
    /// A row picked: `this`, `computer:<key>`, `add`, or none (all of them).
    Select(Option<String>),
    /// The Sessions area, where this window's own sessions at work are.
    Sessions,
    /// A conversation at work on one of your computers (a bot's opens in Bots).
    Open(String),
    /// The box did something to your computers: the list is read again where it isn't followed.
    ReadAgain,
    /// The box that lists your computers was asked to do something (Update Now on another's
    /// behalf): its list is read again where it isn't followed.
    ListerChanged,
    /// Update Now for this Mac's own Kuvo first (`now`, else once its work ends), by the installer
    /// this app carries.
    /// Add a Machine on the box that lists your computers, at this address.
    AddAt(Option<String>),
    /// The box wiped this computer's last setup and offers to set Kuvo up here again: the app
    /// asks this computer's installer, which says so, and draws its offer.
    Reinstall,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Tone {
    /// Waiting on something that comes by itself.
    Waiting,
    /// Something to do about it (an update).
    Attention,
    /// Just so.
    Info,
    /// Its Kuvo is older, and it updates by itself.
    Older,
    /// It goes with the row over it: no mark of its own.
    Plain,
    /// Under way now (a spinner).
    Busy,
}

#[derive(Clone, Debug, PartialEq)]
enum Item {
    Title { title: String, line: String, add: bool },
    Group(String),
    /// This computer's own Kuvo stopped, is being started, or couldn't start: what's said of it,
    /// with the one way on.
    Stopped { stands: Stands, title: String, words: String },
    /// A machine still joining, in its box's words.
    Row { computer: Box<Computer>, first: bool, last: bool },
    /// A computer's page head, which Settings draws ([`ComputersView::head`]): kept among them so the
    /// page is drawn again as it changes.
    Head(Box<Head>),
    /// What's true now, in words, and the one action that moves it on (where there's one).
    Notice { key: String, tone: Tone, title: String, words: String, action: Option<NoticeAction> },
    PairingCheck(String),
    /// A rented sandbox's plan: its price, renewal, and Change Plan (its subscription).
    Plan { title: String, words: String, change: Option<String> },
    /// A rented sandbox whose plan ended: when it deletes, in its box's words, with Export Data
    /// (or how its export stands) and Resubscribe where its box offers them; `here`: this app is
    /// on the computer that exports it.
    Ended { rental: String, banner: kuvo_box::plans::Banner, export: Option<kuvo_box::plans::Export>, here: bool },
    Note { key: String, words: String, busy: bool },
    /// A computer joining now, over Add a Computer's two ways: its name and the step it's on,
    /// opening its steps.
    Joining { id: String, name: String, step: String, first: bool, last: bool },
    /// Add a Computer's two ways, side by side: your own computer, or one from Kuvo (`from`: the
    /// lowest price, where it's known).
    Ways { from: Option<String> },
    /// The address field; `can`: the box adds computers.
    AddForm { can: bool },
    /// The hosts the box suggests, those that go with what's typed.
    Hosts(Vec<String>),
    /// Cancel and Add Machine; `ready`: there's an address to add.
    AddFoot { ready: bool, busy: bool },
    /// A try at adding, setting up again or uninstalling, as its box says it.
    Try(Box<AddTry>),
    End,
}

/// A notice's button: its words, what it does (or why it can't be done now, in the box's words),
/// and its words while it's under way.
#[derive(Clone, Debug, PartialEq)]
struct NoticeAction {
    /// The Manage row it stands for (not drawn there too).
    row: &'static str,
    label: String,
    act: Result<Manage, String>,
    busy: Option<String>,
}

/// What a computer's head says under its name, as it stands now.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Head {
    /// What it runs, or how it stands where that's what matters ("Not answering since 14:05. …").
    pub words: String,
    /// In red (a sandbox's last days, as its row says them).
    pub urgent: bool,
    /// It's being asked: said with a spinner, after what's known of it.
    pub asking: Option<String>,
    /// What's at work there now, and whether that opens your sessions.
    pub work: Option<(String, bool)>,
}

/// One of a computer's "…" menu, as its box offers it.
#[derive(Clone, Debug, PartialEq)]
pub struct HeadAction {
    pub id: &'static str,
    pub label: String,
    /// Why it can't be done now, in the box's words.
    pub why: Option<String>,
    /// It takes the computer away: last, in red.
    pub removes: bool,
    act: Option<Manage>,
}

impl HeadAction {
    /// It can be done now.
    pub fn offered(&self) -> bool {
        self.act.is_some()
    }
}

/// What a button the box offered does: `manage`, unless the box says why it can't be done now.
/// (A button is only drawn as the box offers it, so a disabled one always says why.)
fn as_offered(why: &Option<String>, manage: impl FnOnce() -> Manage) -> Result<Manage, String> {
    match why {
        Some(why) => Err(why.clone()),
        None => Ok(manage()),
    }
}

/// What the box is asked to do, off this thread.
type Work = Box<dyn FnOnce(&BoxClient) -> kuvo_box::Result<()> + Send>;

/// What one of Manage's buttons does, as the box offered it for a computer (by its key), asked
/// first where the box gives a confirm.
#[derive(Clone, Debug, PartialEq)]
struct Manage {
    what: What,
    key: String,
    confirm: Option<Confirm>,
    /// What an offer from the box that lists your computers does (`What::Offer`).
    does: Option<UpdateDoes>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum What {
    PairAgain,
    /// Its name, edited in place on its page.
    Rename,
    Connect,
    Remove,
    SetUp,
    Update,
    /// This box takes the release waiting for it now (its own row's `update-here`).
    UpdateHere,
    /// COMPAT(2027-03-11): what the user's betas kept or wrote, read so updating from one loses nothing.
    /// Add a Machine, its address typed in: an older machine this box didn't set up over SSH
    /// (`add`), to set it up from here.
    AddMachine,
    /// What the box that lists your computers offers for one whose Kuvo is older, where the box
    /// this window shows can't bring it up itself (`Workspace::update_offer`).
    Offer,
    /// Update Now for the setup's release (`POST kuvo/update/retry`), asked of that computer's own
    /// box.
    FleetRetry,
    /// Try Again on a machine still joining (by its name): its next try at once.
    JoiningRetry,
    /// Cancel a rented sandbox at the end of what's paid for (its subscription, `key`).
    CancelSandbox,
    /// Its billing, in the browser (a sandbox whose renewal didn't go through).
    Billing,
}

impl What {
    /// Its row on the page.
    fn row(self) -> &'static str {
        match self {
            What::PairAgain => "action-pair-again",
            What::Rename => "action-rename",
            What::Connect => "action-reconnect",
            What::Remove => "action-remove",
            What::SetUp => "action-setup",
            What::Update => "action-update",
            What::UpdateHere => "action-update-here",
            What::AddMachine => "action-add",
            What::Offer => "action-offer",
            What::FleetRetry => "fleet-update",
            What::JoiningRetry => "joining-retry",
            What::CancelSandbox => "action-cancel-sandbox",
            What::Billing => "action-billing",
        }
    }
}

pub struct ComputersView {
    client: BoxClient,
    /// Run against a live box (off this thread), else at once (tests and shots).
    live: bool,
    computers: Reading<Vec<Computer>>,
    /// Machines still joining, as the box listed them beside your computers.
    joining: Vec<Computer>,
    /// What the box says about this app's pairing.
    pairing: Option<Item>,
    /// The actions under way, by computer and row: their words meanwhile, and the work.
    busy: HashMap<(String, &'static str), (String, Task<()>)>,
    /// What the box last refused, in its words, over the page it was asked on.
    problem: Option<(Shown, String)>,
    /// What brings each of your other computers up to date from here, by its key, where the box
    /// that lists your computers offers it (`Workspace::update_offer`), and that box, which does it.
    offers: HashMap<String, HeldUpdate>,
    lister: Option<BoxClient>,
    /// Each computer's update, from the box that lists your computers: the setup's one summary.
    fleet_rows: HashMap<String, Computer>,
    now: Option<f64>,
    /// The confirm open: its words, and what going ahead does.
    confirm: Option<(Confirm, Manage)>,
    confirm_focus: FocusHandle,
    focus_confirm: bool,
    this_box: String,
    this_kind: String,
    /// The window shows this Mac's own box (as `held_words` takes it).
    this_mac: bool,
    shown: Shown,
    host: Entity<TextField>,
    /// Adding computers, as the box says it: whether it does, its hosts, its tries.
    adding: Reading<Adding>,
    /// Something asked of the box about a try, under way.
    add_busy: Option<Task<()>>,
    /// What the box last refused about adding, in its words.
    add_problem: Option<String>,
    _adding_follow: Option<Follow<Followed<Adding>>>,
    /// Your setup as the box says it (`kuvo/setup`): who leads it. None while it isn't read, or
    /// from a box that doesn't say.
    setup: Option<kuvo_box::setup::SetupView>,
    _setup_read: Option<Task<()>>,
    /// A computer's name being edited in place: its key, the field, and the save under way.
    renaming: Option<(String, Entity<TextField>)>,
    rename_busy: Option<Task<()>>,
    _rename_typed: Option<gpui::Subscription>,
    /// The sheet open over the page (a change of who leads, a removal), what it's doing, and what
    /// the box refused there, in its words.
    sheet: Option<Sheet>,
    sheet_busy: Option<Task<()>>,
    sheet_problem: Option<String>,
    sheet_focus: FocusHandle,
    focus_sheet: bool,
    /// The name field takes the keyboard as it opens.
    focus_rename: bool,
    /// What the box said of a removal, over all your computers: its title, words and tone.
    removed: Option<(String, String, Tone)>,
    /// The setup's one update, as the box said it with your computers.
    setup_update: Option<SetupUpdate>,
    /// Add a Computer: your own computer was picked over a computer from Kuvo, so its form shows.
    connecting: bool,
    add_entry: Option<Entity<JoinSetup>>,
    /// Add a Computer's way picked: a setup code or SSH.
    add_way: AddWay,
    /// Add a Computer with a setup code (`computers_setup_code.rs`).
    setup_code: setup_code::Code,
    /// The sandbox whose page is shown: its key then, and its id, kept across the key it joins as.
    shown_sandbox: Option<(String, String)>,
    /// Where billing opens, as the box said it, until it's opened.
    portal: std::sync::Arc<std::sync::Mutex<Option<String>>>,
    /// The address last opened in the browser (tests read it).
    pub opened: Option<String>,
    /// The setup's account (#5112), and Plans drawn from it.
    account: Option<Entity<crate::plans::Account>>,
    plans: Option<Entity<crate::plans::page::PlansView>>,
    _tasks: Vec<Task<()>>,
    _subscriptions: Vec<gpui::Subscription>,
    items: Vec<Item>,
    list: ListState,
    /// The box's quiet line for each computer it knows is away, by key (#994).
    stale: HashMap<String, crate::stale::Line>,
    _stale_read: Option<Task<()>>,
    /// Everything known of your computers is only what the box last said, and how its Kuvo stands.
    unchecked: Option<Unchecked>,
    /// This computer's own Kuvo, to start it again.
    this_kuvo: Option<Entity<ThisKuvo>>,
}

impl EventEmitter<ComputersEvent> for ComputersView {}

impl ComputersView {
    /// Add a Computer's form for joining this one, once it's open.
    pub fn join_form(&self) -> Option<&Entity<JoinSetup>> {
        self.add_entry.as_ref()
    }

    pub fn new(client: BoxClient, live: bool, this_mac: bool, cx: &mut Context<Self>) -> ComputersView {
        let host = cx.new(|cx| TextField::new(cx).placeholder("my-server or user@host"));
        let typed = cx.subscribe(&host, |this: &mut ComputersView, _, event: &TextFieldEvent, cx| match event {
            TextFieldEvent::Submit(_) => this.add(cx),
            TextFieldEvent::Cancel => cx.emit(ComputersEvent::Select(None)),
            _ => {
                this.add_problem = None;
                this.rebuild(cx);
            }
        });
        let mut view = ComputersView {
            client,
            live,
            computers: Reading::NotYet,
            joining: Vec::new(),
            pairing: None,
            busy: HashMap::new(),
            problem: None,
            offers: HashMap::new(),
            lister: None,
            fleet_rows: HashMap::new(),
            now: None,
            confirm: None,
            confirm_focus: cx.focus_handle(),
            focus_confirm: false,
            this_box: crate::launch::HERE.into(),
            this_kind: String::new(),
            this_mac,
            shown: Shown::This,
            host,
            adding: Reading::NotYet,
            add_busy: None,
            add_problem: None,
            _adding_follow: None,
            setup: None,
            _setup_read: None,
            renaming: None,
            rename_busy: None,
            _rename_typed: None,
            sheet: None,
            sheet_busy: None,
            sheet_problem: None,
            sheet_focus: cx.focus_handle(),
            focus_sheet: false,
            focus_rename: false,
            removed: None,
            setup_update: None,
            connecting: false,
            add_entry: None,
            add_way: AddWay::Code,
            setup_code: setup_code::Code::new(),
            shown_sandbox: None,
            portal: Default::default(),
            opened: None,
            account: None,
            plans: None,
            _tasks: Vec::new(),
            _subscriptions: vec![typed],
            items: Vec::new(),
            list: ListState::new(0, ListAlignment::Top, px(400.)),
            stale: HashMap::new(),
            _stale_read: None,
            unchecked: None,
            this_kuvo: None,
        };
        let sized = kuvo_ui::theme::remeasure_on_text_size(&view.list, cx);
        view._subscriptions.push(sized);
        // The box's tries, followed as they go; in tests and shots, read as each thing is asked.
        if live {
            let follow = view.client.follow_adding();
            let updates = follow.updates().clone();
            view._adding_follow = Some(follow);
            view._tasks.push(cx.spawn(async move |this, cx| {
                while let Ok(update) = updates.recv().await {
                    let read = match update {
                        Followed::Now(said) => Ok(said),
                        Followed::Failed(error) => Err(error),
                    };
                    if this.update(cx, |this, cx| this.take_adding(read, cx)).is_err() {
                        break;
                    }
                }
            }));
        } else {
            view.adding = reading(view.client.adding(), &Reading::NotYet);
            view.fit_field(cx);
        }
        view.rebuild(cx);
        view
    }

    pub fn shown(&self) -> &Shown {
        &self.shown
    }

    /// The key of what's shown, as [`Shown::from_key`] reads it.
    pub fn shown_key(&self) -> String {
        match &self.shown {
            Shown::This => "this".into(),
            Shown::Computer(key) => format!("computer:{key}"),
            Shown::Plans(None) => "plans".into(),
            Shown::Plans(Some(subscription)) => format!("plans:{subscription}"),
            Shown::Add => "add".into(),
        }
    }

    /// The computer whose page is shown.
    fn shown_computer(&self) -> Option<Computer> {
        match &self.shown {
            Shown::This => Some(self.this()),
            Shown::Computer(key) => self.listed(key),
            _ => None,
        }
    }

    /// What the head of `key` (none: the window's own computer) says under its name.
    pub fn head(&self, key: Option<&str>) -> Head {
        let computer = match key {
            Some(key) => self.other(key).or_else(|| self.paired(key)).unwrap_or_default(),
            None => self.this(),
        };
        self.head_of(&computer)
    }

    /// The shown computer's "…" menu: its name, and taking it away, as its box offers them.
    pub fn head_menu(&self) -> Vec<HeadAction> {
        let Some(computer) = self.shown_computer().filter(|_| self.unchecked.is_none()) else { return Vec::new() };
        let mut menu: Vec<HeadAction> = computer
            .actions
            .iter()
            .filter_map(|action| {
                let (what, label, removes) = match action.id.as_str() {
                    "rename" => (What::Rename, "Rename…", false),
                    "remove" if action.removal.is_some() || action.why.is_some() => (What::Remove, "Remove…", true),
                    _ => return None,
                };
                let act = action.why.is_none().then(|| Manage { what, key: computer.key.clone(), confirm: None, does: None });
                Some(HeadAction { id: what.row(), label: label.into(), why: action.why.clone(), removes, act })
            })
            .collect();
        menu.extend(self.cancels(&computer));
        menu.sort_by_key(|action| action.removes);
        menu
    }

    /// Does what the "…" menu's `id` does.
    pub fn press_menu(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(act) = self.head_menu().into_iter().find(|action| action.id == id).and_then(|action| action.act) {
            self.manage(act, cx);
        }
    }

    /// A rented sandbox is cancelled, not removed, a granted one too (an ended one has nothing left
    /// to cancel). The box offers it where it can be.
    fn cancels(&self, computer: &Computer) -> Option<HeadAction> {
        let sandbox = computer.sandbox.as_ref().filter(|sandbox| sandbox.banner.is_none())?;
        let (subscription, cancel) = (sandbox.subscription_id.clone()?, sandbox.cancel.clone()?);
        let confirm = Confirm { title: cancel.title, message: cancel.message, label: cancel.label.clone(), named: None };
        let cancelling = self.busy.contains_key(&(subscription.clone(), What::CancelSandbox.row()));
        let act = (!cancelling).then_some(Manage { what: What::CancelSandbox, key: subscription, confirm: Some(confirm), does: None });
        Some(HeadAction { id: What::CancelSandbox.row(), label: format!("{}…", cancel.label), why: None, removes: true, act })
    }

    /// The box said the shown computer is away, so its page says that itself, over what was read.
    pub fn says_away(&self) -> bool {
        self.shown_computer().is_some_and(|computer| self.away_line(&computer).is_some())
    }

    /// The Sessions area, where what's at work is.
    pub fn show_sessions(&mut self, cx: &mut Context<Self>) {
        cx.emit(ComputersEvent::Sessions);
    }

    /// Its name's field while it's being renamed, and whether the new name is on its way.
    pub fn renaming_field(&self) -> Option<(Entity<TextField>, bool)> {
        let computer = self.shown_computer()?;
        self.renaming.as_ref().filter(|(key, _)| *key == computer.key).map(|(_, field)| (field.clone(), self.rename_busy.is_some()))
    }

    /// What the page says under `key`, as it draws it: a notice's title and words, a fact's value, a
    /// note's words (the title alone).
    /// The line under the shown computer's name (tests).
    pub fn shown_line(&self) -> Option<String> {
        self.items.iter().find_map(|item| match item {
            Item::Head(head) => Some(head.words.clone()),
            _ => None,
        })
    }

    /// Whether the page's line under its name is red (tests).
    pub fn shown_line_urgent(&self) -> bool {
        self.items.iter().any(|item| matches!(item, Item::Head(head) if head.urgent))
    }

    pub fn said(&self, key: &str) -> Option<(String, String)> {
        self.items.iter().find_map(|item| match item {
            Item::Notice { key: at, title, words, .. } if at == key => Some((title.clone(), words.clone())),
            Item::Stopped { title, words, .. } if key == "kuvo-stopped" => Some((title.clone(), words.clone())),
            Item::Note { key: at, words, .. } if at == key => Some((words.clone(), String::new())),
            Item::Head(head) if key == "computer-head-line" => Some((head.words.clone(), head.work.as_ref().map(|(words, _)| words.clone()).or(head.asking.clone()).unwrap_or_default())),
            Item::Plan { title, words, .. } if key == "sandbox-plan" => Some((title.clone(), words.clone())),
            _ => None,
        })
    }

    /// The confirm open, as drawn: its question, what it comes to, and its button.
    pub fn confirm_words(&self) -> Option<(String, String, String)> {
        self.confirm.as_ref().map(|(confirm, _)| (confirm.title.clone(), confirm.message.clone(), confirm.label.clone()))
    }

    /// The tries the page draws now, in its order, as the box says them.
    pub fn tries_drawn(&self) -> Vec<AddTry> {
        self.items.iter().filter_map(|item| if let Item::Try(tried) = item { Some((**tried).clone()) } else { None }).collect()
    }

    /// What's typed for a machine's address.
    pub fn typed_host(&self, cx: &App) -> String {
        self.host.read(cx).text().to_owned()
    }

    /// Types `address` for a machine to add (a machine to set up over SSH once more, from the
    /// update chip), left for you to add.
    pub fn type_host(&mut self, address: &str, cx: &mut Context<Self>) {
        self.host.update(cx, |host, cx| host.set_text(address, cx));
        self.add_way = AddWay::Ssh;
        if self.shown == Shown::Add {
            self.add_entry = None;
            self.connect_own(cx);
        } else {
            self.rebuild(cx);
        }
    }

    /// The box's tries may have changed (something was asked of it elsewhere): read again where
    /// they aren't followed.
    pub fn tries_changed(&mut self, cx: &mut Context<Self>) {
        if self._adding_follow.is_none() {
            self.read_adding(cx);
        }
    }

    /// Reads the box's tries again (where they aren't followed).
    pub fn read_adding(&mut self, cx: &mut Context<Self>) {
        let read = self.client.adding();
        self.take_adding(read, cx);
    }

    fn take_adding(&mut self, read: kuvo_box::Result<Adding>, cx: &mut Context<Self>) {
        let adding = reading(read, &self.adding);
        if self.adding != adding {
            // A try that came to a computer: the list has it now.
            let came = |adding: &Reading<Adding>| match adding {
                Reading::Ready(adding) => adding.tries.iter().filter(|tried| tried.state == "done").count(),
                _ => 0,
            };
            let more = came(&adding) != came(&self.adding);
            self.adding = adding;
            self.fit_field(cx);
            if self.shown == Shown::Add {
                self.open_setup_code(cx);
            }
            if more {
                cx.emit(ComputersEvent::ReadAgain);
            }
            self.rebuild(cx);
        }
    }

    /// The address field as the box's word leaves it: taking typing only where the box adds
    /// computers, and clear once what was typed is being added (refused, it stays to be mended).
    /// Add a Computer: your own computer picked, so its form (and a joining one's steps) shows.
    fn connect_own(&mut self, cx: &mut Context<Self>) {
        self.connecting = true;
        self.fit_field(cx);
        self.open_setup_code(cx);
        self.rebuild(cx);
    }

    fn fit_field(&mut self, cx: &mut Context<Self>) {
        let Reading::Ready(adding) = &self.adding else { return };
        let (can, typed) = (adding.can, self.host.read(cx).text().trim().to_owned());
        let begun = !typed.is_empty() && adding.tries.iter().any(|tried| tried.kind == "add" && tried.under_way() && tried.destination == typed);
        self.host.update(cx, |host, cx| {
            host.set_disabled(!can, cx);
            if begun {
                host.set_text("", cx);
            }
        });
    }

    /// Asks the box something about adding (off this thread in the app); a refusal is shown in
    /// its words where it was asked (Add a Machine, a computer's page, your computers), and its
    /// tries are read again where they aren't followed.
    fn ask_adding(&mut self, work: Work, cx: &mut Context<Self>) {
        if self.add_busy.is_some() {
            return;
        }
        self.add_problem = None;
        let on = self.shown.clone();
        if on != Shown::Add {
            self.problem = None;
        }
        let client = self.client.clone();
        let then = move |this: &mut ComputersView, done: kuvo_box::Result<()>, cx: &mut Context<ComputersView>| {
            this.add_busy = None;
            if let Err(error) = done {
                if on == Shown::Add {
                    this.add_problem = Some(said(&error));
                } else {
                    this.problem = Some((on, said(&error)));
                }
            }
            if this._adding_follow.is_none() {
                this.read_adding(cx);
            }
            this.rebuild(cx);
        };
        if !self.live {
            let done = work(&client);
            return then(self, done, cx);
        }
        self.add_busy = Some(cx.spawn(async move |this, cx| {
            let done = cx.background_executor().spawn(async move { work(&client) }).await;
            this.update(cx, |this, cx| then(this, done, cx)).ok();
        }));
        self.rebuild(cx);
    }

    /// Asks the box to add the machine at the address typed. Whether it's an address is the box's to say.
    fn add(&mut self, cx: &mut Context<Self>) {
        let destination = self.host.read(cx).text().trim().to_owned();
        if destination.is_empty() {
            return;
        }
        self.add_to(destination, cx);
    }

    fn add_to(&mut self, destination: String, cx: &mut Context<Self>) {
        self.ask_adding(Box::new(move |client| client.add_computer(&destination).map(|_| ())), cx);
    }

    fn answer(&mut self, id: String, at: u64, answer: String, cx: &mut Context<Self>) {
        self.ask_adding(Box::new(move |client| client.answer_add(&id, at, &answer).map(|_| ())), cx);
    }

    /// Stops a try under way, or forgets one that's over.
    fn end(&mut self, id: String, cx: &mut Context<Self>) {
        self.ask_adding(Box::new(move |client| client.end_add(&id)), cx);
    }

    /// Tries again what failed: the same asked of the box anew.
    fn again(&mut self, tried: &AddTry, cx: &mut Context<Self>) {
        let (kind, destination, key) = (tried.kind.clone(), tried.destination.clone(), tried.retry_key.clone());
        self.ask_adding(
            Box::new(move |client| match (kind.as_str(), key) {
                ("setup", Some(key)) => client.setup_computer(&key).map(|_| ()),
                ("uninstall", Some(key)) => client.uninstall_computer(&key).map(|_| ()),
                ("update", Some(key)) => client.update_computer(&key).map(|_| ()),
                ("add", _) => client.add_computer(&destination).map(|_| ()),
                // (A computer that's gone from the list since: nothing to ask again.)
                _ => Ok(()),
            }),
            cx,
        );
    }

    /// The box's tries about `computer`: it's being set up again or uninstalled, or that failed.
    /// COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
    /// One that names no computer (a box from before `retryKey`) is tried again for this one.
    fn tries_of(&self, computer: &Computer) -> Vec<AddTry> {
        match &self.adding {
            Reading::Ready(adding) if !computer.here => adding
                .tries
                .iter()
                .filter(|tried| Self::about(tried, computer) && (tried.kind != "add" || tried.under_way()))
                .map(|tried| AddTry { retry_key: tried.retry_key.clone().or_else(|| Some(computer.key.clone()).filter(|key| !key.is_empty())), ..tried.clone() })
                .collect(),
            _ => Vec::new(),
        }
    }

    /// Whether `tried` is about `computer`: the computer its `retryKey` names; without one, the
    /// computer whose `id` is its destination.
    fn about(tried: &AddTry, computer: &Computer) -> bool {
        match &tried.retry_key {
            Some(key) => *key == computer.key,
            None => computer.id.as_deref() == Some(tried.destination.as_str()),
        }
    }

    /// Add a Computer: what one is; the box's tries at adding one, those under way first; the
    /// address to give, with the hosts the box suggests, unless one is being added now; and renting
    /// a sandbox instead, where the box holds the account.
    fn add_items(&self, cx: &App) -> Vec<Item> {
        let this = &self.this_box;
        let mut items = vec![Item::Title { title: "Add a Computer".into(), line: format!("Add a Mac, Windows or Linux computer with a setup code or over SSH. Its sessions, bots and agents run there, and show here beside {this}’s."), add: false }];
        let adding = match &self.adding {
            Reading::NotYet => {
                items.push(Item::Note { key: "add-loading".into(), words: format!("Asking {this}…"), busy: true });
                items.push(Item::End);
                return items;
            }
            Reading::Failed(why) => {
                items.push(Item::Notice { key: "add-failed".into(), tone: Tone::Attention, title: format!("{this} couldn’t be asked about adding computers"), words: why.clone() , action: None });
                items.push(Item::End);
                return items;
            }
            Reading::Ready(adding) => adding,
        };
        let tries: Vec<&AddTry> = adding.tries.iter().filter(|tried| tried.kind == "add").collect();
        // First the two ways, where the box can also rent one: a computer joining shows over both,
        // so it's never hidden; picking your own brings its form (and a joining one's steps).
        let account = self.account.as_ref().map(|account| account.read(cx)).filter(|account| account.supported);
        if let Some(account) = account.filter(|_| !self.connecting) {
            items[0] = Item::Title { title: "Add a Computer".into(), line: format!("Run sessions and bots on another computer. Everything it does shows up here, beside {this}’s."), add: false };
            let joining: Vec<&&AddTry> = tries.iter().filter(|tried| tried.under_way()).collect();
            if !joining.is_empty() {
                items.push(Item::Group("Joining".into()));
            }
            let total = joining.len();
            items.extend(joining.into_iter().enumerate().map(|(at, tried)| {
                let step = tried.steps.iter().find(|step| step.state == "now").map(|step| step.title.clone()).unwrap_or_else(|| tried.title.clone());
                let name = if tried.name.is_empty() { tried.destination.clone() } else { tried.name.clone() };
                Item::Joining { id: tried.id.clone(), name, step, first: at == 0, last: at + 1 == total }
            }));
            items.push(Item::Ways { from: account.from_price() });
            items.push(Item::End);
            return items;
        }
        items.extend(tries.iter().filter(|tried| tried.under_way()).map(|tried| Item::Try(Box::new((*tried).clone()))));
        // One at a time on this page: while one is being added, its steps are the page.
        if !tries.iter().any(|tried| tried.under_way()) {
            // How the last ones ended, first: what you were waiting for, then the form for another.
            items.extend(tries.iter().filter(|tried| !tried.under_way()).map(|tried| Item::Try(Box::new((*tried).clone()))));
            items.push(Item::AddForm { can: adding.can });
            if let Some(why) = adding.why.as_ref().filter(|_| !adding.can) {
                items.push(Item::Notice { key: "add-cannot".into(), tone: Tone::Info, title: format!("Computers aren’t added from {this}"), words: why.clone() , action: None });
            } else if self.add_way == AddWay::Ssh {
                let typed = self.host.read(cx).text().trim().to_lowercase();
                let hosts: Vec<String> = adding.hosts.iter().filter(|host| host.to_lowercase() != typed && host.to_lowercase().contains(&typed)).take(6).cloned().collect();
                if !hosts.is_empty() {
                    items.push(Item::Hosts(hosts));
                }
            }
            if let Some(problem) = self.add_problem.as_ref().filter(|_| self.add_way == AddWay::Ssh) {
                items.push(Item::Notice { key: "add-problem".into(), tone: Tone::Attention, title: "That can’t be added".into(), words: problem.clone() , action: None });
            }
            items.push(Item::AddFoot { ready: adding.can && !self.host.read(cx).text().trim().is_empty(), busy: self.add_busy.is_some() });
        } else if let Some(problem) = &self.add_problem {
            items.push(Item::Notice { key: "add-problem".into(), tone: Tone::Attention, title: "That couldn’t be done".into(), words: problem.clone() , action: None });
        }
        items.push(Item::End);
        items
    }

    pub fn show(&mut self, key: Option<&str>, cx: &mut Context<Self>) {
        let shown = Shown::from_key(key);
        if self.shown != shown {
            self.add_problem = None;
            if shown == Shown::Add && self._adding_follow.is_none() {
                self.adding = reading(self.client.adding(), &self.adding);
                self.fit_field(cx);
            }
            if let (Shown::Plans(changing), Some(plans)) = (&shown, &self.plans) {
                let changing = changing.clone();
                plans.update(cx, |plans, cx| plans.open_for(changing, cx));
            }
            // (What waits for a computer that's away grows while its page is closed.)
            if matches!(&shown, Shown::Computer(key) if self.other(key).is_some_and(|computer| computer.reach == "away")) {
                self.read_stale(cx);
            }
            self.shown = shown;
            self.connecting = false;
            self.add_entry = None;
            self.confirm = None;
            self.sheet = None;
            self.sheet_problem = None;
            self.renaming = None;
            if self.shown == Shown::Add {
                if self.add_way == AddWay::Ssh {
                    self.connect_own(cx);
                } else {
                    let entry = cx.new(|cx| JoinSetup::settings(self.client.clone(), self.live, cx));
                    cx.subscribe(&entry, |this, _, event, cx| match event {
                        JoinEvent::AddAnother => {
                            this.add_entry = None;
                            this.restart_finished_setup_code();
                            this.open_setup_code(cx);
                            this.rebuild(cx);
                        }
                        JoinEvent::ShowComputers => {
                            cx.emit(ComputersEvent::ReadAgain);
                            cx.emit(ComputersEvent::Select(None));
                        }
                        JoinEvent::Back => {}
                    }).detach();
                    self.add_entry = Some(entry);
                }
            } else {
                // Only an explicit SSH shortcut skips the two choices on the next visit.
                self.add_way = AddWay::Code;
                self.close_setup_code();
            }
            // (What the box said of a removal is said once, on this computer's Overview.)
            if self.shown != Shown::This {
                self.removed = None;
            }
            // Each page opens at its top.
            self.list.scroll_to(gpui::ListOffset::default());
            self.rebuild(cx);
        }
    }

    /// How this app's pairing stands, where it isn't paired: said over All and This Computer.
    pub fn set_pairing(&mut self, pairing: Option<Pairing>, cx: &mut Context<Self>) {
        let notice = |title, words, action| Item::Notice { key: "notice-pairing".into(), tone: Tone::Attention, title, words, action };
        let pairing = match pairing {
            Some(Pairing::Checking(message)) => Some(Item::PairingCheck(message)),
            Some(Pairing::Readd(said)) => {
                let action = said.pair_again_label().map(|label| NoticeAction {
                    row: What::PairAgain.row(), label: label.into(),
                    act: Ok(Manage { what: What::PairAgain, key: String::new(), confirm: None, does: None }), busy: None,
                });
                Some(notice(said.title.unwrap_or_default(), said.message, action))
            }
            Some(Pairing::Waiting(why) | Pairing::Refused(why)) => Some(notice("This app doesn’t reach your other computers yet".into(), why, None)),
            Some(Pairing::Removed(why)) => Some(notice("This app was removed from your devices".into(), format!("{why} To add it again, choose Connect This App Again in the computer menu at the top."), None)),
            _ => None,
        };
        if self.pairing != pairing {
            self.pairing = pairing;
            self.rebuild(cx);
        }
    }

    /// What brings your other computers up to date from here (by key), and the box that does it.
    pub fn set_offers(&mut self, offers: HashMap<String, HeldUpdate>, lister: Option<BoxClient>, cx: &mut Context<Self>) {
        self.lister = lister;
        if self.offers != offers {
            self.offers = offers;
            self.rebuild(cx);
        }
    }

    /// While what's known of your computers is only what the box last said (none: it's current), and
    /// this computer's own Kuvo, to start it again.
    pub fn set_unchecked(&mut self, unchecked: Option<Unchecked>, this_kuvo: Option<Entity<ThisKuvo>>, cx: &mut Context<Self>) {
        self.this_kuvo = this_kuvo;
        if self.unchecked != unchecked {
            self.unchecked = unchecked;
            self.rebuild(cx);
        }
    }

    pub fn unchecked(&self) -> Option<&Unchecked> {
        self.unchecked.as_ref()
    }

    pub fn set_fleet(&mut self, rows: HashMap<String, Computer>, cx: &mut Context<Self>) {
        if self.fleet_rows != rows {
            self.fleet_rows = rows;
            self.rebuild(cx);
        }
    }

    /// Counts when a failed update retries from `now` (shots, so they read the same each time).
    pub fn set_now(&mut self, now: f64, cx: &mut Context<Self>) {
        if self.now != Some(now) {
            self.now = Some(now);
            if !self.live && self.shown == Shown::Add {
                if let Some(entry) = &self.add_entry {
                    entry.update(cx, |form, cx| form.tick(cx));
                } else {
                    self.poll_setup_request(cx);
                }
            }
            self.rebuild(cx);
        }
    }

    /// How a computer's update stands, as its row and page draw it: from the setup's one update
    /// summary, the list of the box that lists your computers (as the row itself says, until that's read).
    fn fleet(&self, computer: &Computer) -> Option<crate::fleet::Standing> {
        crate::fleet::standing(self.fleet_rows.get(&computer.key).unwrap_or(computer))
    }

    pub fn set_computers(&mut self, computers: Reading<Vec<Computer>>, cx: &mut Context<Self>) {
        if self.computers != computers {
            self.computers = computers;
            self.note_setup_code_joined();
            // (Who leads your setup changes with who's in it: read again with the list.)
            self.read_setup(cx);
            self.read_stale(cx);
            self.rebuild(cx);
        }
    }

    /// The box's quiet line for each computer it knows is away (#994), read again with the list
    /// COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
    /// (an older box without it: none, and the rows say what they did).
    fn read_stale(&mut self, cx: &mut Context<Self>) {
        let away = matches!(&self.computers, Reading::Ready(computers) if computers.iter().any(|computer| !computer.here && computer.reach == "away"));
        if !away {
            self._stale_read = None;
            self.stale.clear();
            return;
        }
        let client = self.client.clone();
        let zone = crate::stale::zone();
        let take = |this: &mut ComputersView, read: kuvo_box::Result<Vec<crate::stale::Line>>| {
            this.stale = read.unwrap_or_default().into_iter().map(|line| (line.computer.clone(), line)).collect();
        };
        if !self.live {
            take(self, client.stale_lines(&zone));
            return;
        }
        self._stale_read = Some(cx.spawn(async move |this, cx| {
            let read = cx.background_executor().spawn(async move { client.stale_lines(&zone) }).await;
            this.update(cx, |this, cx| {
                take(this, read);
                this.rebuild(cx);
            })
            .ok();
        }));
    }

    /// What the box said with your computers: the setup's one update.
    pub fn set_said(&mut self, update: Option<SetupUpdate>, cx: &mut Context<Self>) {
        if self.setup_update != update {
            self.setup_update = update;
            self.rebuild(cx);
        }
    }

    /// The setup's account: Plans, and a sandbox's plan on its page.
    pub fn set_account(&mut self, account: Entity<crate::plans::Account>, cx: &mut Context<Self>) {
        let plans = cx.new(|cx| crate::plans::page::PlansView::new(account.clone(), cx));
        self._subscriptions.push(cx.subscribe(&plans, |this: &mut ComputersView, _, event: &crate::plans::page::PlansEvent, cx| {
            cx.emit(ComputersEvent::ReadAgain);
            match event {
                // (A new sandbox shows among your computers, getting ready; a licence, where it was.)
                crate::plans::page::PlansEvent::Paid { sandbox: true } => cx.emit(ComputersEvent::Select(None)),
                crate::plans::page::PlansEvent::Paid { sandbox: false } => {}
                crate::plans::page::PlansEvent::Changed => {
                    let back = this.changing_key(cx);
                    cx.emit(ComputersEvent::Select(back));
                }
            }
        }));
        self._subscriptions.push(cx.observe(&account, |this, _, cx| this.rebuild(cx)));
        self.account = Some(account);
        self.plans = Some(plans);
        self.rebuild(cx);
    }

    /// Plans as this page draws it (tests and shots).
    pub fn plans(&self) -> Option<&Entity<crate::plans::page::PlansView>> {
        self.plans.as_ref()
    }

    /// The page of the sandbox whose plan Plans is changing.
    fn changing_key(&self, cx: &App) -> Option<String> {
        let Shown::Plans(Some(subscription)) = &self.shown else { return None };
        let account = self.account.as_ref()?.read(cx);
        let sandbox = account.subscription(subscription)?.sandbox.as_ref()?;
        Some(format!("computer:{}", sandbox.computer_key.clone().unwrap_or_else(|| format!("sandbox:{}", sandbox.id))))
    }

    /// Machines still joining, drawn after your computers until they're in.
    pub fn set_joining(&mut self, joining: Vec<Computer>, cx: &mut Context<Self>) {
        if self.joining != joining {
            self.joining = joining;
            self.rebuild(cx);
        }
    }

    pub fn set_this_box(&mut self, name: &str, kind: &str, cx: &mut Context<Self>) {
        if self.this_box != name || self.this_kind != kind {
            self.this_box = name.to_owned();
            self.this_kind = kind.to_owned();
            self.rebuild(cx);
        }
    }

    /// The computer this window shows, as the box lists it; while the list isn't read, what the
    /// window knows of it (its name and kind), with no claim of how it stands.
    fn this(&self) -> Computer {
        let listed = match &self.computers {
            Reading::Ready(computers) => computers.iter().find(|computer| computer.here).cloned(),
            _ => None,
        };
        let mut this = listed.unwrap_or_else(|| Computer { kind: self.this_kind.clone(), here: true, ..Default::default() });
        // (Its own name, as the box says it; the window's while it isn't listed.)
        if this.name.is_empty() {
            this.name = self.this_box.clone();
        }
        this
    }

    /// A rented sandbox picked by the key it had before it joined (`sandbox:<id>`), or by the key
    /// of a sandbox shown before, listed now under the key it joined as (the contract: selection
    /// is kept by the sandbox's id across that change).
    fn paired(&self, key: &str) -> Option<Computer> {
        let id = key.strip_prefix("sandbox:").map(str::to_owned).or_else(|| self.shown_sandbox.clone().filter(|(was, _)| was == key).map(|(_, id)| id))?;
        match &self.computers {
            Reading::Ready(computers) => computers.iter().find(|computer| computer.sandbox.as_ref().is_some_and(|sandbox| sandbox.id == id)).cloned(),
            _ => None,
        }
    }

    /// Update Payment on an ended sandbox whose subscription is unpaid or paused: billing in the
    /// browser.
    pub(crate) fn open_billing(&mut self, rental: String, cx: &mut Context<Self>) {
        self.manage(Manage { what: What::Billing, key: rental, confirm: None, does: None }, cx);
    }

    /// Resubscribe on an ended sandbox (its page, or the banner over its conversations): Plans,
    /// paying to bring that same sandbox back on its plan. (Plans alone where this list doesn't
    /// have it yet.)
    pub(crate) fn resubscribe(&mut self, rental: String, cx: &mut Context<Self>) {
        cx.emit(ComputersEvent::Select(Some("plans".into())));
        let Reading::Ready(computers) = &self.computers else { return };
        let Some(sandbox) = computers.iter().filter_map(|computer| computer.sandbox.as_ref()).find(|sandbox| sandbox.id == rental).cloned() else { return };
        if let Some(plans) = self.plans.clone() {
            plans.update(cx, |plans, cx| plans.resubscribe(sandbox.id, sandbox.plan, sandbox.billing, cx));
        }
    }

    fn other(&self, key: &str) -> Option<Computer> {
        match &self.computers {
            Reading::Ready(computers) => computers.iter().find(|computer| !computer.here && computer.key == key).cloned(),
            _ => None,
        }
    }

    fn rebuild(&mut self, cx: &mut Context<Self>) {
        let mut items = match self.shown.clone() {
            // (The window's own computer's Overview also says what's about all of them.)
            Shown::This => {
                let mut items = self.page_items(self.this());
                let setup = if self.unchecked.is_some() { Vec::new() } else { self.setup_items() };
                items.splice(1.min(items.len())..1.min(items.len()), setup);
                items
            }
            Shown::Computer(key) => match self.other(&key).or_else(|| self.paired(&key)) {
                // (A sandbox that joined since: the page follows it to its new key.)
                Some(computer) if computer.key != key => {
                    cx.emit(ComputersEvent::Select(Some(format!("computer:{}", computer.key))));
                    self.page_items(computer)
                }
                Some(computer) => self.page_items(computer),
                None => self.missing_items(),
            },
            Shown::Add => self.add_items(cx),
            Shown::Plans(_) => Vec::new(),
        };
        if let (Some(pairing), Shown::This) = (&self.pairing, &self.shown) {
            items.insert(1.min(items.len()), pairing.clone());
        }
        // Only the items that changed are laid out again; the rest keep their places and the page
        // keeps its scroll.
        if items != self.items {
            let start = self.items.iter().zip(&items).take_while(|(old, new)| old == new).count();
            let tail = self.items[start..].iter().rev().zip(items[start..].iter().rev()).take_while(|(old, new)| old == new).count();
            self.list.splice(start..self.items.len() - tail, items.len() - tail - start);
            self.items = items;
        }
        cx.notify();
    }

    /// Notices about all your computers on the window's own computer's Overview:
    /// what this box did with a machine no longer listed, what the box said of a
    /// removal just asked, and where the main computer can't do its part.
    fn setup_items(&self) -> Vec<Item> {
        let mut items = Vec::new();
        if let (Reading::Ready(adding), Reading::Ready(computers)) = (&self.adding, &self.computers) {
            let gone = adding.tries.iter().filter(|tried| tried.kind != "add" && !tried.under_way() && !computers.iter().any(|computer| !computer.here && Self::about(tried, computer)));
            items.extend(gone.map(|tried| Item::Try(Box::new(tried.clone()))));
        }
        if let Some((title, words, tone)) = &self.removed {
            items.push(Item::Notice { key: "removed".into(), tone: *tone, title: title.clone(), words: words.clone(), action: None });
        }
        if let Some(warning) = self.leadership_warning() {
            items.push(Item::Notice { key: "notice-leadership".into(), tone: Tone::Attention, title: warning, words: String::new(), action: None });
        }
        // Machines still joining, each in the box's words, with Try Again where it offers it.
        if !self.joining.is_empty() {
            items.push(Item::Group("Joining".into()));
            let count = self.joining.len();
            items.extend(self.joining.iter().enumerate().map(|(ix, machine)| Item::Row { computer: Box::new(machine.clone()), first: ix == 0, last: ix + 1 == count }));
        }
        items
    }

    /// Machines still joining, as the box said them.
    pub fn joining(&self) -> &[Computer] {
        &self.joining
    }

    /// Whether it's behind: the setup's update names it, or its own update can't go on by itself
    /// (it can be tried again, or the box says why it can't).
    fn behind(&self, computer: &Computer) -> bool {
        let named = self.setup_update.as_ref().is_some_and(|update| update.behind.iter().any(|behind| behind.key == computer.key) && !update.away.iter().any(|away| away.key == computer.key));
        let stuck = (computer.here || computer.reach == "connected") && self.fleet(computer).is_some_and(|standing| standing.can_update || matches!(standing.line.tone, crate::fleet::Tone::Warning | crate::fleet::Tone::Blocked));
        named || stuck
    }

    /// The computer whose box answers here, as a title: the one you're on as its box words it
    /// ("This PC"); another's window has only its kind to go by, never this computer's own.
    fn here_title(&self, computer: &Computer) -> String {
        if self.this_mac && self.this_box.starts_with("This ") {
            self.this_box.clone()
        } else if system(computer) == "mac" {
            "This Mac".into()
        } else {
            "This computer".into()
        }
    }

    /// A computer's one line under its name.
    fn head_line(&self, computer: &Computer) -> String {
        // (The answering computer's line is for a window open on it: from another, only its kind
        // is said, as its tag does, never "the PC you're on".)
        if let Some(line) = computer.line.as_ref().filter(|_| !computer.here || self.this_mac) {
            return line.clone();
        }
        // COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
        if computer.sandbox.as_ref().is_some_and(|sandbox| sandbox.getting_ready()) {
            return "Getting ready…".into();
        }
        // A sandbox's own line, as its box says it: on standby. Once its plan ended, its banner says
        // it under this: only what its box puts under its name (its last days).
        if let Some(sandbox) = &computer.sandbox {
            if let Some(banner) = &sandbox.banner {
                return banner.heading.clone().unwrap_or_default();
            }
            if let Some(line) = &sandbox.line {
                return line.words.clone();
            }
            if let Some(standby) = &sandbox.standby {
                return standby.words.clone();
            }
        }
        if computer.here {
            let title = self.here_title(computer);
            return format!("Connected · the {} you’re on", title.strip_prefix("This ").unwrap_or(&title));
        }
        let words = if computer.title.is_empty() { computer.reach_title(&computer.reach) } else { computer.title.clone() };
        match (computer.reach.as_str(), &computer.last_seen_words) {
            ("away", Some(seen)) => format!("{words} · last seen {seen}"),
            _ => words,
        }
    }

    /// The box's line for a computer it knows is away, as its page says it.
    fn away_line(&self, computer: &Computer) -> Option<&crate::stale::Away> {
        self.stale.get(&computer.key).filter(|_| !computer.here && computer.reach == "away")?.away.as_ref()
    }

    /// What a computer's head says under its name: what it runs and what's at work there; where it
    /// can't be asked, how it stands and that what's under it is from before.
    fn head_of(&self, computer: &Computer) -> Head {
        let name = &computer.name;
        if let Some(unchecked) = &self.unchecked {
            let was = unchecked.checked.map(|at| format!("This is how it was at {}.", crate::time::when(at, self.now.unwrap_or_else(crate::time::now_ms))));
            return Head { words: was.or_else(|| computer.system.clone()).unwrap_or_default(), ..Head::default() };
        }
        if let Some(away) = self.away_line(computer) {
            return Head { words: away.line.clone(), ..Head::default() };
        }
        let urgent = computer.sandbox.as_ref().and_then(|sandbox| sandbox.banner.as_ref()).is_some_and(|banner| banner.heading.is_some());
        if computer.sandbox.is_some() {
            return Head { words: self.head_line(computer), urgent, ..Head::default() };
        }
        let words = computer.system.clone().unwrap_or_else(|| computer.os_label().to_owned());
        let listed = matches!(&self.computers, Reading::Ready(computers) if computer.here && computers.iter().any(|computer| computer.here) || !computer.key.is_empty());
        if !listed || computer.reach == "connecting" {
            // (A list that couldn't be read isn't being asked for: nothing of it is said.)
            let asking = (!matches!(self.computers, Reading::Failed(_)) && !name.is_empty()).then(|| format!("Asking {name}…"));
            return Head { words, asking, ..Head::default() };
        }
        if computer.reach == "away" && !computer.here {
            return Head { words: self.head_line(computer), ..Head::default() };
        }
        let work = computer.working.map(|working| match working {
            0 => ("Nothing at work".to_owned(), false),
            _ => (computer.working_title.clone().filter(|title| !title.is_empty()).unwrap_or_else(|| format!("{working} at work")), true),
        });
        Head { words, work, ..Head::default() }
    }

    /// One computer's page over what its own box says of it: who it is and how it stands, then only
    /// what needs you, each with the one way on, and its plan where it's rented.
    fn page_items(&mut self, computer: Computer) -> Vec<Item> {
        self.shown_sandbox = computer.sandbox.as_ref().map(|sandbox| (computer.key.clone(), sandbox.id.clone()));
        let mut items = vec![Item::Head(Box::new(self.head_of(&computer)))];
        if let Some(unchecked) = self.unchecked.clone() {
            items.extend(self.unchecked_items(&computer, &unchecked));
            return items;
        }
        // One card for how it stands: what this box is doing with it over SSH now (set up again,
        // updated), with how far it's got; else its update in the box's words, with its one way on;
        // else how the last thing done with it ended; else that it isn't answering.
        let behind = self.behind(&computer) && computer.reach != "away";
        let tries = self.tries_of(&computer);
        let notice = self.notice(&computer).filter(|notice| !(behind && matches!(notice, Item::Notice { key, .. } if key == "notice-behind")));
        let updating = matches!(&notice, Some(Item::Notice { key, .. }) if key == "notice-update");
        if let Some(under) = tries.iter().find(|tried| tried.under_way()) {
            items.push(Item::Try(Box::new(under.clone())));
        } else if updating || tries.is_empty() {
            items.extend(notice.filter(|_| !behind || updating));
        } else if let Some(last) = tries.into_iter().next() {
            items.push(Item::Try(Box::new(last)));
        }
        if !self.tries_of(&computer).iter().any(AddTry::under_way) {
            items.extend(self.away_items(&computer));
        }
        if behind && !updating {
            items.push(self.behind_notice(&computer));
        }
        if let Some((on, problem)) = &self.problem
            && *on == self.shown
        {
            items.push(Item::Notice { key: "manage-problem".into(), tone: Tone::Attention, title: "That couldn’t be done".into(), words: problem.clone(), action: None });
        }
        // Keep a sandbox's billing warning with its plan. An ended plan has its own
        // export and resubscribe actions in place of the renewal row.
        let warning = self.sandbox_notice(&computer);
        let plan = self.ended_item(&computer).or_else(|| self.plan_item(&computer));
        if warning.is_some() || plan.is_some() {
            items.push(Item::Group("Plan".into()));
            items.extend(warning);
            items.extend(plan);
        }
        items.push(Item::End);
        items
    }

    /// One that isn't answering: what to check, that Kuvo goes on trying and what waits for it; and
    /// where its box can set it up again from here, that way in.
    fn away_items(&self, computer: &Computer) -> Vec<Item> {
        let Some(check) = self.away_line(computer).and_then(|away| away.check.clone()) else { return Vec::new() };
        let action = |what: What, label: String, act: Result<Manage, String>| NoticeAction {
            row: what.row(),
            label,
            act,
            busy: self.busy.get(&(computer.key.clone(), what.row())).map(|(words, _)| words.clone()),
        };
        let connect = Manage { what: What::Connect, key: computer.key.clone(), confirm: None, does: None };
        let mut items = vec![Item::Notice { key: "notice-away".into(), tone: Tone::Attention, title: check.title, words: check.words, action: Some(action(What::Connect, check.retry, Ok(connect))) }];
        if let Some(again) = computer.action("setup") {
            let act = as_offered(&again.why, || Manage { what: What::SetUp, key: computer.key.clone(), confirm: again.confirm.clone(), does: None });
            let label = if again.confirm.is_some() { format!("{}…", again.label) } else { again.label.clone() };
            items.push(Item::Notice {
                key: "notice-set-up-again".into(),
                tone: Tone::Plain,
                title: "It’s on, and still not here?".into(),
                words: "Kuvo can set itself up again there over SSH. Nothing on it is lost.".into(),
                action: Some(action(What::SetUp, label, act)),
            });
        }
        items
    }

    /// A computer's page while this one's own Kuvo doesn't answer: how that stands, with its one way
    /// on; on another's, that it can't be asked.
    fn unchecked_items(&self, computer: &Computer, unchecked: &Unchecked) -> Vec<Item> {
        let others = matches!(&self.computers, Reading::Ready(computers) if computers.iter().any(|computer| !computer.here));
        let said = match unchecked.stands.words(others).filter(|_| computer.here) {
            Some(words) => Item::Stopped { title: words.title, words: unchecked.stands.why().or(words.detail).unwrap_or_default(), stands: unchecked.stands.clone() },
            None => Item::Notice { key: "notice-unchecked".into(), tone: Tone::Waiting, title: unchecked.line(self.now.unwrap_or_else(crate::time::now_ms)), words: String::new(), action: None },
        };
        vec![said, Item::End]
    }

    /// A computer that's behind, said plainly: it couldn't update, with why (the box's words) and Try
    /// Again where the box offers it; or it's just older, and updates by itself.
    fn behind_notice(&self, computer: &Computer) -> Item {
        let name = &computer.name;
        let standing = self.fleet(computer);
        let said = self.setup_update.as_ref().and_then(|update| update.behind_reasons.get(&computer.key)).filter(|reason| !reason.trim().is_empty()).cloned();
        let stuck = standing.as_ref().is_some_and(|standing| standing.can_update || matches!(standing.line.tone, crate::fleet::Tone::Warning | crate::fleet::Tone::Blocked));
        let action = standing.as_ref().filter(|standing| standing.can_update).map(|_| NoticeAction {
            row: What::FleetRetry.row(),
            label: "Try Again".into(),
            act: Ok(Manage { what: What::FleetRetry, key: computer.key.clone(), confirm: None, does: None }),
            busy: self.busy.get(&(computer.key.clone(), What::FleetRetry.row())).map(|(words, _)| words.clone()),
        });
        if stuck {
            let why = said.or_else(|| standing.map(|standing| standing.line.words)).unwrap_or_default();
            return Item::Notice { key: "notice-behind".into(), tone: Tone::Attention, title: format!("{name} couldn’t update"), words: why, action };
        }
        Item::Notice { key: "notice-behind".into(), tone: Tone::Older, title: format!("{name} has an older Kuvo"), words: said.unwrap_or_else(|| "It works as before, and updates when its agents are done.".into()), action }
    }

    /// A rented sandbox that needs something: its renewal unpaid, paused, or never made.
    fn sandbox_notice(&self, computer: &Computer) -> Option<Item> {
        let sandbox = computer.sandbox.as_ref()?;
        let notice = sandbox.notice.as_ref()?;
        let action = notice.billing_label.as_ref().map(|label| NoticeAction { row: What::Billing.row(), label: label.clone(), act: Ok(Manage { what: What::Billing, key: computer.key.clone(), confirm: None, does: None }), busy: self.busy.get(&(computer.key.clone(), What::Billing.row())).map(|(words, _)| words.clone()) });
        Some(Item::Notice { key: format!("notice-sandbox-{}", sandbox.state), tone: Tone::Attention, title: notice.title.clone(), words: notice.words.clone(), action })
    }

    /// A rented sandbox whose plan ended: its banner, as its box says it, with its export.
    fn ended_item(&self, computer: &Computer) -> Option<Item> {
        let sandbox = computer.sandbox.as_ref()?;
        let banner = sandbox.banner.clone()?;
        Some(Item::Ended { rental: sandbox.id.clone(), banner, export: sandbox.export.clone(), here: self.client.here() || !self.live })
    }

    /// A rented sandbox's plan: its price and renewal, and Change Plan; a granted one, its one
    /// plain line in their place; an ended one, none (its banner says it).
    fn plan_item(&self, computer: &Computer) -> Option<Item> {
        let sandbox = computer.sandbox.as_ref()?;
        if sandbox.banner.is_some() {
            return None;
        }
        if let Some(grant) = &sandbox.grant {
            return Some(Item::Plan { title: grant.title.clone(), words: grant.words.clone(), change: None });
        }
        let line = sandbox.plan_line.as_ref()?;
        Some(Item::Plan { title: line.title.clone(), words: line.words.clone(), change: sandbox.subscription_id.clone().filter(|_| !sandbox.getting_ready()) })
    }

    /// Does what a Manage button offers: asked first where the box says to, then done by the box;
    /// the list is read again (followed, it comes by itself). A refusal is shown in the box's words.
    fn manage(&mut self, act: Manage, cx: &mut Context<Self>) {
        match act.what {
            What::Rename => return self.start_rename(&act.key, cx),
            What::Remove => return self.open_removal(&act.key, cx),
            _ => {}
        }
        if let Some(confirm) = act.confirm.clone() {
            self.focus_confirm = true;
            self.confirm = Some((confirm, act));
            return self.rebuild(cx);
        }
        if act.what == What::AddMachine {
            let Some(UpdateDoes::AddMachine { address }) = act.does else { return };
            self.type_host(&address.unwrap_or_default(), cx);
            return cx.emit(ComputersEvent::Select(Some("add".into())));
        }
        if act.what == What::Offer && let Some(UpdateDoes::AddMachine { address }) = &act.does {
            return cx.emit(ComputersEvent::AddAt(address.clone()));
        }
        let row = act.what.row();
        let busy = (act.key.clone(), row);
        if self.busy.contains_key(&busy) {
            return;
        }
        let (words, work): (&str, Work) = match act.what {
            What::Rename | What::Remove => return,
            What::CancelSandbox => ("Cancelling…", Box::new(move |client| client.cancel_subscription(&act.key).map(drop))),
            What::Billing => {
                let portal = self.portal.clone();
                ("Opening…", Box::new(move |client: &BoxClient| {
                    let url = client.billing_portal()?;
                    *portal.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(url);
                    Ok(())
                }))
            }
            What::Connect => ("Connecting…", Box::new(move |client| client.connect_computer(&act.key))),
            What::SetUp => ("Starting…", Box::new(move |client| client.setup_computer(&act.key).map(|_| ()))),
            What::Update => ("Updating…", Box::new(move |client| client.update_computer(&act.key).map(|_| ()))),
            What::UpdateHere => ("Updating…", Box::new(|client| client.update_here())),
            What::PairAgain => return cx.emit(ComputersEvent::PairAgain),
            What::AddMachine => return,
            What::JoiningRetry => ("Trying again…", Box::new(move |client| client.retry_joining(&act.key))),
            // Asked of the box that lists your computers, which passes it on to that one.
            What::FleetRetry => {
                let computer = if act.key == self.this().key || act.key.is_empty() { Some(self.this()) } else { self.other(&act.key) };
                let Some((computer, standing)) = computer.and_then(|computer| self.fleet(&computer).map(|standing| (computer, standing))) else { return };
                let Some(lister) = self.lister.clone() else {
                    self.problem = Some((self.shown.clone(), "Your computers’ list isn’t reachable right now. Try again in a moment.".into()));
                    return self.rebuild(cx);
                };
                let (key, target, sha256) = (computer.key, standing.target, standing.target_sha256);
                ("Updating…", Box::new(move |_: &BoxClient| lister.retry_fleet_release(&key, &target, sha256.as_deref()).map(|_| ())))
            }
            // Asked of the box that lists your computers, which brings that one up.
            What::Offer => {
                let Some(lister) = self.lister.clone() else {
                    self.problem = Some((self.shown.clone(), "Your computers’ list isn’t reachable right now. Try again in a moment.".into()));
                    return self.rebuild(cx);
                };
                match act.does.clone() {
                    Some(UpdateDoes::Update(key)) => ("Updating…", Box::new(move |_: &BoxClient| lister.update_computer(&key).map(|_| ()))),
                    Some(UpdateDoes::Here) => ("Updating…", Box::new(move |_: &BoxClient| lister.update_here())),
                    // (Asked first, then what only this app does.)
                    Some(UpdateDoes::AddMachine { .. }) => return,
                    None => return,
                }
            }
        };
        let tries = matches!(act.what, What::SetUp | What::Update);
        // (Your computers' list says how it goes, as the box that lists them reads it again.)
        let offered = matches!(act.what, What::Offer | What::FleetRetry);
        self.problem = None;
        let on = self.shown.clone();
        let done_with = busy.clone();
        let then = move |this: &mut ComputersView, done: kuvo_box::Result<()>, cx: &mut Context<ComputersView>| {
            this.busy.remove(&done_with);
            match done {
                Ok(()) => {
                cx.emit(if offered { ComputersEvent::ListerChanged } else { ComputersEvent::ReadAgain });
                let portal = this.portal.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
                if let Some(url) = portal {
                    this.opened = Some(url.clone());
                    if this.live {
                        kuvo_ui::links::open(&url, kuvo_ui::links::Place::SignIn, cx);
                    }
                }
                if let Some(account) = this.account.clone() {
                    account.update(cx, |account, cx| account.refresh(cx));
                }
            }
                Err(error) => this.problem = Some((on, said(&error))),
            }
            // (What it began is one of the box's tries: read where they aren't followed.)
            if tries && this._adding_follow.is_none() {
                this.read_adding(cx);
            }
        };
        let client = self.client.clone();
        if !self.live {
            let done = work(&client);
            then(self, done, cx);
            return self.rebuild(cx);
        }
        let task = cx.spawn(async move |this, cx| {
            let done = cx.background_executor().spawn(async move { work(&client) }).await;
            this.update(cx, |this, cx| {
                then(this, done, cx);
                this.rebuild(cx);
            })
            .ok();
        });
        self.busy.insert(busy, (words.to_owned(), task));
        self.rebuild(cx);
    }

    /// Why a computer stands as it does, where that's more than "connected", with the one action
    /// that moves it on. Its Kuvo's update first (`notice-update`): in the words of the box this
    /// window shows where that box brings it up (`computers.update`), else as the box that lists
    /// your computers offers it (`Workspace::update_offer`: this Mac's Kuvo updated first, or set up
    /// COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
    /// again over SSH from there), so an older computer's card always has a way on where one exists.
    fn notice(&self, computer: &Computer) -> Option<Item> {
        let name = &computer.name;
        let busy = |row: &'static str| self.busy.get(&(computer.key.clone(), row)).map(|(words, _)| words.clone());
        // (The window's box's words, unless it offers nothing to press and the box that lists your
        // computers does: that one brings it up.)
        let offered = (!computer.here).then(|| self.offers.get(&computer.key)).flatten().filter(|offer| offer.action.is_some() || offer.updating);
        let actionable = computer.update_action().is_some_and(|action| action.why.is_none());
        if let Some(update) = computer.update.as_ref().filter(|update| actionable || update.is_updating() || offered.is_none()) {
            let tone = if update.is_updating() { Tone::Busy } else if update.state == "failed" || update.long { Tone::Attention } else { Tone::Waiting };
            let action = computer.update_action()
                .and_then(|action| {
                    let what = match action.id.as_str() {
                        "update-here" => What::UpdateHere,
                        "add" => What::AddMachine,
                        "update" => What::Update,
                        _ => return None,
                    };
                    let does = (what == What::AddMachine).then(|| UpdateDoes::AddMachine { address: action.address.clone() });
                    Some(NoticeAction {
                        row: what.row(),
                        label: if action.confirm.is_some() { format!("{}…", action.label) } else { action.label.clone() },
                        act: as_offered(&action.why, || Manage { what, key: computer.key.clone(), confirm: action.confirm.clone(), does }),
                        busy: busy(what.row()),
                    })
                });
            return Some(Item::Notice { key: "notice-update".into(), tone, title: update.title.clone(), words: update.detail.clone(), action });
        }
        if let Some(offer) = offered {
            let tone = if offer.updating { Tone::Busy } else if offer.attention { Tone::Attention } else { Tone::Waiting };
            // (It stands for the row of Manage's that does the same: not drawn there too.)
            let row = match &offer.does {
                Some(UpdateDoes::AddMachine { .. }) => What::AddMachine.row(),
                Some(UpdateDoes::Update(_)) => What::Update.row(),
                Some(UpdateDoes::Here) => What::UpdateHere.row(),
                _ => What::Offer.row(),
            };
            let action = offer.action.as_ref().map(|action| NoticeAction {
                row,
                label: if action.confirm.is_some() { format!("{}…", action.label) } else { action.label.clone() },
                act: as_offered(&action.why, || Manage { what: What::Offer, key: computer.key.clone(), confirm: action.confirm.clone(), does: offer.does.clone() }),
                busy: busy(What::Offer.row()),
            });
            return Some(Item::Notice { key: "notice-update".into(), tone, title: offer.title.clone(), words: offer.detail.clone(), action });
        }
        if computer.is_older() {
            let (title, words) = older_words(computer, || held_words(Some(name), computer.here && self.this_mac));
            return Some(Item::Notice { key: "notice-older".into(), tone: Tone::Attention, title, words, action: None });
        }
        // (Only behind, and reached: used as it is, what it lacks not drawn there. Away or being
        // reached, that comes first, with its way on.)
        if computer.is_behind() && computer.reach == "connected" {
            let (title, words) = older_words(computer, || (held_words(Some(name), false).0, behind_words().into()));
            return Some(Item::Notice { key: "notice-behind".into(), tone: Tone::Info, title, words, action: None });
        }
        // (Not reached: Try Again, where the box offers to reach it again.)
        let connect = computer.action("connect").map(|action| NoticeAction {
            row: What::Connect.row(),
            label: action.label.clone(),
            act: as_offered(&action.why, || Manage { what: What::Connect, key: computer.key.clone(), confirm: action.confirm.clone(), does: None }),
            busy: busy(What::Connect.row()),
        });
        // (Away, with the box's words for its page: they're its card, with Try Now. Being reached, its
        // head says so.)
        if self.away_line(computer).is_some() || computer.reach == "connecting" {
            return None;
        }
        // (Away, its head says it can't be reached: the card says why, in the box's words, once.)
        let away = computer.reach == "away" && !notice_detail(computer).is_empty();
        computer.notice.as_ref().map(|notice| Item::Notice {
            key: format!("notice-{}", computer.reach),
            tone: Tone::Waiting,
            title: if away { notice.detail.clone() } else { notice.title.clone() },
            words: if away { String::new() } else { notice.detail.clone() },
            action: connect,
        })
    }

    /// A computer picked that the list doesn't have (gone since, or not read yet).
    fn missing_items(&self) -> Vec<Item> {
        let words = match &self.computers {
            Reading::NotYet => return vec![Item::Note { key: "computers-loading".into(), words: "Loading your computers…".into(), busy: true }, Item::End],
            Reading::Failed(why) => format!("Your computers couldn’t be read: {why}"),
            Reading::Ready(_) => "This computer isn’t among yours any more.".into(),
        };
        vec![Item::Note { key: "computer-missing".into(), words, busy: false }, Item::End]
    }

    fn item(&mut self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let body = self.item_body(ix, cx);
        // Each item in a column as wide as a page's cards, in the middle.
        div().w_full().flex().justify_center().px(space::S8).child(div().w_full().max_w(px(PAGE_WIDTH)).child(body)).into_any_element()
    }

    /// A computer's page, as Settings draws it on its Overview: over what its own box says of it.
    pub fn page(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let shown: Vec<usize> = (0..self.items.len()).filter(|ix| !matches!(self.items[*ix], Item::End | Item::Head(_))).collect();
        div().debug_selector(|| "computer-page".into()).flex().flex_col().children(shown.into_iter().map(|ix| self.item_body(ix, cx))).into_any_element()
    }

    fn item_body(&mut self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let Some(item) = self.items.get(ix).cloned() else { return div().into_any_element() };
        let overview = matches!(self.shown, Shown::This | Shown::Computer(_));
        // A header or space separates Overview cards. Adjacent notices share their edges
        // with one another and the plan that follows.
        let continues = |item: &Item| matches!(item, Item::Notice { .. } | Item::Plan { .. } | Item::Ended { .. });
        let previous = ix.checked_sub(1).and_then(|i| self.items.get(i));
        let first = !previous.is_some_and(continues);
        let last = !self.items.get(ix + 1).is_some_and(continues);
        match item {
            Item::Title { title, line, add } => div()
                .debug_selector(|| "computers-title".into())
                .pt(space::S8)
                .pb(space::S2)
                .flex()
                .items_center()
                .gap(space::S4)
                .child(div().flex_1().min_w_0().flex().flex_col().gap(space::S1).child(div().text_ui(TypeSize::Title).medium().text_color(c.text).child(title)).child(div().text_ui(TypeSize::Body).text_color(c.text_muted).child(line)))
                .when(add, |d| d.child(div().flex_none().child(Button::new("computers-add", "Add a Computer…").icon(IconName::Plus).on_click(cx.listener(|_, _, _, cx| cx.emit(ComputersEvent::Select(Some("add".into()))))))))
                .into_any_element(),
            Item::Group(label) => ListHeader::new(("computers-group", ix), label).selector(format!("computers-group-{ix}")).into_any_element(),
            Item::Stopped { stands, title, words } => {
                let mark: AnyElement = match stands {
                    ref stands if stands.at_work() => spinner("kuvo-stopped-spin", IconSize::Nav, c.text_muted).into_any_element(),
                    _ => Icon::new(IconName::Warning).size(IconSize::Nav).color(c.warning).into_any_element(),
                };
                let button = stands.button().map(|label| {
                    Button::new("kuvo-stopped-start", label).size(ButtonSize::Row).primary().on_click(cx.listener(|this, _, window, cx| {
                        if let Some(this_kuvo) = this.this_kuvo.clone() {
                            this_kuvo.update(cx, |this_kuvo, cx| this_kuvo.start(window, cx));
                        }
                    }))
                });
                let row = ListRow::new("kuvo-stopped", title).wrap_title().description(words).in_card(true, true).status_mark(mark).when_some(button, |row, button| row.end_slot(button));
                div().pt(space::S4).child(row).into_any_element()
            }
            Item::Row { computer, first, last } => self.joining_row(&computer, first, last, cx),
            // (Settings draws a computer's head and its tabs over its page; a computer that's fine
            // says nothing more.)
            Item::Head(_) => div().into_any_element(),
            Item::PairingCheck(message) => div().debug_selector(|| "pairing-check".into())
                .pt(space::S4).flex().items_center().gap(space::S2)
                .text_ui(TypeSize::Small).text_color(c.text_muted)
                .child(spinner("pairing-check-spin", IconSize::Nav, c.text_muted))
                .child(message).into_any_element(),
            Item::Notice { key, tone, title, words, action } => {
                // (Where it's away, the head says so: the card says why, in a line, no mark.)
                let plain = key == "notice-away" && words.is_empty();
                // Its one button, beside what it says: what moves it on.
                let button = action.map(|action| {
                    let id = SharedString::from(format!("{key}-button"));
                    let busy = action.busy.is_some();
                    let button = Button::new(id, action.busy.clone().unwrap_or(action.label)).size(ButtonSize::Small);
                    let button = if overview { button.outlined().size(ButtonSize::Row) } else { button };
                    let button = match action.act {
                        Ok(act) if !busy => button.on_click(cx.listener(move |this, _, _, cx| this.manage(act.clone(), cx))),
                        Ok(_) => button.disabled(true).loading(true),
                        Err(why) => button.disabled(true).tooltip(why),
                    };
                    let selector = format!("{key}-action");
                    div().debug_selector(move || selector).flex_none().child(button)
                });
                if overview {
                    let row = ListRow::new(SharedString::from(key.clone()), title)
                        .wrap_title().description(words).in_card(first, last)
                        .when_some(button, |row, button| row.end_slot(button));
                    let row = match tone {
                        _ if plain => row,
                        Tone::Attention => row.status_mark(Icon::new(IconName::Warning).size(IconSize::Nav).color(c.warning)),
                        Tone::Info => row.status_mark(Icon::new(IconName::Info).size(IconSize::Nav).color(c.icon)),
                        Tone::Older => row.status_mark(Icon::new(IconName::Refresh).size(IconSize::Nav).color(c.icon)),
                        Tone::Plain => row.status_mark(div().size(IconSize::Nav.pixels())),
                        Tone::Waiting => row.status_mark(Icon::new(IconName::Clock).size(IconSize::Nav).color(c.icon)),
                        Tone::Busy => row.status_mark(spinner(SharedString::from(format!("{key}-spin")), IconSize::Nav, c.text_muted)),
                    };
                    if first && !matches!(previous, Some(Item::Group(_))) {
                        return div().pt(space::S4).child(row).into_any_element();
                    }
                    return row.into_any_element();
                }
                let drawn: AnyElement = if plain {
                    let title_selector = format!("{key}-title");
                    Card::new()
                        .selector(key)
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(space::S3)
                                .child(div().debug_selector(move || title_selector).flex_1().min_w_0().text_ui(TypeSize::Body).text_color(c.text).child(title))
                                .children(button),
                        )
                        .into_any_element()
                } else {
                    let notice = match tone {
                        Tone::Attention => Notice::inline(key.clone(), NoticeTone::Warning, title),
                        Tone::Info | Tone::Older | Tone::Plain => Notice::inline(key.clone(), NoticeTone::Info, title),
                        // (Waiting is quiet: a grey clock, never an alert's colour.)
                        Tone::Waiting => Notice::inline(key.clone(), NoticeTone::Info, title).leading(Icon::new(IconName::Clock).size(IconSize::Nav).color(c.icon)),
                        Tone::Busy => Notice::inline(key.clone(), NoticeTone::Info, title).leading(spinner(SharedString::from(format!("{key}-spin")), IconSize::Nav, c.text_muted)),
                    };
                    let notice = notice.detail(words).callout();
                    match button {
                        Some(button) => notice.trailing(button).into_any_element(),
                        None => notice.into_any_element(),
                    }
                };
                div().pt(space::S4).child(drawn).into_any_element()
            }
            Item::Joining { id, name, step, first, last } => ListRow::new(SharedString::from(format!("add-joining-{id}")), name)
                .selector(format!("add-joining-{id}"))
                .in_card(first, last)
                .start_slot(div().flex().items_center().justify_center().size(px(20.)).child(spinner(SharedString::from(format!("add-joining-{id}-spin")), IconSize::Nav, c.text_muted)))
                .description(step)
                .opens(cx.listener(|this, _, _, cx| this.connect_own(cx)))
                .into_any_element(),
            Item::Ways { from } => {
                let here = self.this_box.clone();
                let way = |id: &'static str, title: &'static str, line: String, points: Vec<String>, button: Button, raised: bool, cx: &App| {
                    div().min_w_0().flex().flex_col().child(
                        Card::new()
                            .when(raised, |card| card.raised())
                            .fills()
                            .selector(id)
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(space::S1)
                                    .child(div().text_ui(TypeSize::Body).medium().text_color(cx.theme().colors.text).child(title))
                                    .child(div().text_ui(TypeSize::Small).text_color(cx.theme().colors.text_muted).child(line)),
                            )
                            .child(div().flex().flex_col().gap(space::S2).children(points.into_iter().map(|words| kuvo_ui::small::point(words, false, cx))))
                            .child(div().debug_selector(move || format!("{id}-go")).child(button.size(ButtonSize::Medium).full_width())),
                    )
                };
                let own = way(
                    "add-own",
                    "Your own computer",
                    "Connect a Mac, Linux or Windows computer you already have.".into(),
                    vec!["Free, always".into(), "Connect with a setup code or SSH".into(), "A Mac mini, a desktop or a server".into()],
                    Button::new("add-own-go", "Connect Your Computer").outlined().opens().on_click(cx.listener(|this, _, _, cx| this.connect_own(cx))),
                    false,
                    cx,
                );
                let ready = match from {
                    Some(from) => format!("Ready in about a minute, from {from}"),
                    None => "Ready in about a minute".into(),
                };
                let rented = way(
                    "add-kuvo",
                    "A computer from Kuvo",
                    format!("Bots keep working while {here} sleeps, and heavy work runs off it."),
                    vec!["Bots that never stop".into(), "A full Linux computer with the whole web".into(), ready],
                    Button::new("add-kuvo-go", "See Plans").accent().opens().on_click(cx.listener(|_, _, _, cx| cx.emit(ComputersEvent::Select(Some("plans".into()))))),
                    true,
                    cx,
                );
                div().pt(space::S4).grid().grid_cols(2).gap(space::S4).child(own).child(rented).into_any_element()
            }
            Item::Plan { title, words, change } => ListRow::new("sandbox-plan", title)
                .selector("sandbox-plan")
                .wrap_title()
                .in_card(first, true)
                .description(words)
                .when_some(change, |row, subscription| {
                    row.end_slot(div().debug_selector(|| "sandbox-change-plan".into()).child(Button::new("sandbox-change-plan", "Change Plan").outlined().size(ButtonSize::Row).on_click(cx.listener(move |_, _, _, cx| cx.emit(ComputersEvent::Select(Some(format!("plans:{subscription}"))))))))
                })
                .into_any_element(),
            Item::Ended { rental, banner, export, here } => self.ended_card(rental, banner, export, here, first, cx),
            Item::Note { key, words, busy: true } => kuvo_ui::small::LoadingLabel::new(gpui::SharedString::from(key), words).into_any_element(),
            Item::Note { key, words, .. } => kuvo_ui::Empty::new(gpui::SharedString::from(key), words).line().into_any_element(),
            // (Its area reads the list again.)

            Item::AddForm { .. } => self.add_form(cx),
            Item::Hosts(hosts) => div()
                .debug_selector(|| "add-hosts".into())
                .pt(space::S3)
                .flex()
                .flex_wrap()
                .items_center()
                .gap(space::S2)
                .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child("From your SSH config"))
                .children(hosts.into_iter().map(|host| {
                    let picked = host.clone();
                    let selector = format!("add-host-{host}");
                    div().debug_selector(move || selector).child(Button::new(SharedString::from(format!("add-host-{host}")), host).size(ButtonSize::Small).pill().on_click(cx.listener(move |this, _, _, cx| {
                        this.host.update(cx, |field, cx| field.set_text(picked.clone(), cx));
                        this.add_problem = None;
                        this.rebuild(cx);
                    })))
                }))
                .into_any_element(),
            Item::AddFoot { ready, busy } => div()
                .pt(space::S5)
                .flex()
                .items_center()
                .justify_end()
                .gap(space::S3)
                .child(Button::new("add-cancel", if self.setup_code.joined() { "Done" } else { "Cancel" }).on_click(cx.listener(|_, _, _, cx| cx.emit(ComputersEvent::Select(None)))))
                .when(self.add_way == AddWay::Ssh, |d| {
                    d.child(div().debug_selector(|| "add-machine".into()).child(Button::new("add-machine", "Add Computer").primary().disabled(!ready || busy).loading(busy).on_click(cx.listener(|this, _, _, cx| this.add(cx)))))
                })
                .into_any_element(),
            Item::Try(tried) => self.try_card(&tried, cx),
            Item::End => div().h(space::S10).into_any_element(),
        }
    }

    /// A machine still joining: its name and what it is, the box's line under it (a spinner while
    /// it's at it, a clock while it waits), and Try Again while it waits. It has no page yet.
    fn joining_row(&mut self, machine: &Computer, first: bool, last: bool, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let id = machine.name.clone();
        let busy = self.busy.contains_key(&(id.clone(), What::JoiningRetry.row()));
        let retry = machine.joining_waits().then(|| {
            let act = Manage { what: What::JoiningRetry, key: id.clone(), confirm: None, does: None };
            joining::retry_button(&id, busy, cx.listener(move |this, _, _, cx| this.manage(act.clone(), cx)))
        });
        let what = machine.system.clone().unwrap_or_else(|| "Computer".into());
        let line = machine.detail.clone().unwrap_or_else(|| machine.title.clone());
        let selector = format!("computers-joining-{id}");
        ListRow::new(SharedString::from(selector.clone()), machine.name.clone())
            .selector(selector)
            .in_card(first, last)
            .start_slot(quiet_tile(machine, px(32.), cx))
            .title_extra(div().text_ui(TypeSize::Caption).text_color(c.text_faint).child(what))
            .description_element(joining::status_line(&id, line, machine.joining_waits() && !busy, cx))
            .when_some(retry, |row, retry| row.end_slot(retry))
            .into_any_element()
    }

    /// A try as its box says it: its title and how it stands, its steps, what it asks or how it
    /// ended, and what can be done about it. Every word is the box's but the buttons that stop,
    /// retry and dismiss.
    fn try_card(&mut self, tried: &AddTry, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let id = tried.id.clone();
        let busy = self.add_busy.is_some();
        let (icon, color): (Option<IconName>, Hsla) = match tried.state.as_str() {
            "done" => (Some(IconName::Check), c.success),
            "failed" => (Some(IconName::Warning), c.warning),
            _ => (None, c.text_muted),
        };
        let head = div()
            .flex()
            .items_center()
            .gap(space::S3)
            .px(space::S5)
            .py(space::S4)
            .child(div().flex().flex_none().items_center().justify_center().size(px(20.)).map(|d| match icon {
                Some(icon) => d.child(Icon::new(icon).color(color)),
                None => d.child(spinner(SharedString::from(format!("add-try-spin-{id}")), IconSize::Nav, color)),
            }))
            .child(div().debug_selector(|| "add-try-title".into()).flex_1().min_w_0().text_ui(TypeSize::Body).medium().text_color(c.text).child(tried.title.clone()))
            .when(tried.state == "working", |d| {
                let id = id.clone();
                d.child(div().debug_selector(|| "add-try-cancel".into()).child(Button::new(SharedString::from(format!("add-try-cancel-{id}")), "Cancel").size(ButtonSize::Small).disabled(busy).on_click(cx.listener(move |this, _, _, cx| this.end(id.clone(), cx)))))
            });
        let steps = tried.steps.iter().map(|step| {
            let selector = format!("add-step-{}", step.id);
            let mark: AnyElement = match step.state.as_str() {
                "done" => Icon::new(IconName::Check).color(c.text_muted).into_any_element(),
                "now" => spinner(SharedString::from(format!("add-step-spin-{}-{}", tried.id, step.id)), IconSize::Nav, c.text_muted).into_any_element(),
                "failed" => Icon::new(IconName::Warning).color(c.warning).into_any_element(),
                _ => kuvo_ui::StatusDot::new(c.border).size(kuvo_ui::DotSize::Small).into_any_element(),
            };
            // What the step says beside it (how far a copy has got, in the box's words).
            let detail = step.detail.clone();
            let waiting = step.state == "waiting";
            div()
                .debug_selector(move || selector)
                .w_full()
                .min_w_0()
                .overflow_hidden()
                .flex()
                .items_center()
                .gap(space::S3)
                .px(space::S5)
                .py(space::S2)
                .child(div().flex().flex_none().items_center().justify_center().size(px(20.)).child(mark))
                .child(div().flex_1().min_w_0().truncate().text_ui(TypeSize::Body).text_color(if waiting { c.text_muted } else { c.text }).child(step.title.clone()))
                .children(detail.map(|detail| div().min_w_0().max_w(px(380.)).truncate().text_ui(TypeSize::Small).text_color(c.text_muted).child(detail)))
        });
        // What it asks: the box's question, its facts (a fingerprint in the code font), its answers.
        let question = tried.question.as_ref().map(|question| {
            let answers = question.answers.iter().map(|answer| {
                let (try_id, at, answer_id) = (tried.id.clone(), question.at, answer.id.clone());
                let selector = format!("add-answer-{}", answer.id);
                let button = Button::new(SharedString::from(format!("add-answer-{}-{}", tried.id, answer.id)), answer.label.clone()).disabled(busy);
                let button = match answer.kind.as_str() {
                    "primary" => button.primary(),
                    "danger" => button.destructive(),
                    _ => button,
                };
                div().debug_selector(move || selector).child(button.on_click(cx.listener(move |this, _, _, cx| this.answer(try_id.clone(), at, answer_id.clone(), cx))))
            });
            div()
                .debug_selector(|| "add-question".into())
                .px(space::S5)
                .py(space::S4)
                .flex()
                .flex_col()
                .gap(space::S3)
                .child(div().flex().flex_col().gap(space::S0_5).child(div().text_ui(TypeSize::Body).medium().text_color(c.text).child(question.title.clone())).child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child(question.message.clone())))
                .when(!question.facts.is_empty(), |d| {
                    d.child(div().rounded(radius::NAV).bg(c.surface).px(space::S4).py(space::S3).flex().flex_col().gap(space::S2).children(question.facts.iter().map(|fact| {
                        let value = div().flex_1().min_w_0().text_color(c.text);
                        let value = if fact.code { value.text_mono(TypeSize::Body) } else { value.text_ui(TypeSize::Body) };
                        div().flex().items_start().gap(space::S4).child(div().w(px(170.)).flex_none().text_ui(TypeSize::Small).text_color(c.text_muted).child(fact.label.clone())).child(value.child(fact.value.clone()))
                    })))
                })
                .child(div().flex().items_center().justify_end().gap(space::S3).children(answers))
        });
        // How it ended: why it failed, with trying again; or the computer it came to.
        let failure = tried.failure.as_ref().map(|failure| {
            let (again, dismissed) = (tried.clone(), tried.id.clone());
            div()
                .debug_selector(|| "add-failure".into())
                .px(space::S5)
                .py(space::S4)
                .flex()
                .flex_col()
                .gap(space::S3)
                .child(div().flex().flex_col().gap(space::S0_5).when(failure.title != tried.title, |d| d.child(div().text_ui(TypeSize::Body).medium().text_color(c.text).child(failure.title.clone()))).child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child(failure.message.clone())))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_end()
                        .gap(space::S3)
                        .child(div().debug_selector(|| "add-try-dismiss".into()).child(Button::new(SharedString::from(format!("add-try-dismiss-{}", tried.id)), "Dismiss").size(ButtonSize::Small).disabled(busy).on_click(cx.listener(move |this, _, _, cx| this.end(dismissed.clone(), cx)))))
                        .when(failure.again, |d| d.child(div().debug_selector(|| "add-try-again".into()).child(Button::new(SharedString::from(format!("add-try-again-{}", tried.id)), "Try Again").size(ButtonSize::Small).disabled(busy).on_click(cx.listener(move |this, _, _, cx| this.again(&again, cx)))))),
                )
        });
        let done = (tried.state == "done").then(|| {
            let dismissed = tried.id.clone();
            let show = tried.computer.clone().filter(|_| tried.kind != "uninstall");
            div()
                .px(space::S5)
                .py(space::S3)
                .flex()
                .items_center()
                .justify_end()
                .gap(space::S3)
                .child(div().debug_selector(|| "add-try-dismiss".into()).child(Button::new(SharedString::from(format!("add-try-done-{}", tried.id)), "Dismiss").size(ButtonSize::Small).disabled(busy).on_click(cx.listener(move |this, _, _, cx| this.end(dismissed.clone(), cx)))))
                .children(show.map(|computer| {
                    let key = format!("computer:{}", computer.key);
                    div().debug_selector(|| "add-try-show".into()).child(Button::new(SharedString::from(format!("add-try-show-{}", tried.id)), format!("Show {}", computer.name)).size(ButtonSize::Small).primary().on_click(cx.listener(move |_, _, _, cx| cx.emit(ComputersEvent::Select(Some(key.clone()))))))
                }))
        });
        let selector = format!("add-try-{}", tried.id);
        // (Its head and steps one part; what it asks, how it ended, or that it's done, the next.)
        let top = div()
            .flex()
            .flex_col()
            .child(head)
            // (One that's done says so in a line: its steps are all behind it.)
            .when(tried.state != "done", |d| d.child(div().pb(space::S3).flex().flex_col().children(steps)));
        div()
            .pt(space::S4)
            .child(Card::new().selector(selector).flush().child(top).children(question).children(failure).children(done))
            .into_any_element()
    }

    fn add_form(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let ways = Segmented::new("add-way")
            .segment(Segment::new("With a setup code").id("add-way-code").selected(self.add_way == AddWay::Code).on_click(cx.listener(|this, _, _, cx| this.show_add_way(AddWay::Code, cx))))
            .segment(Segment::new("SSH host").id("add-way-ssh").selected(self.add_way == AddWay::Ssh).on_click(cx.listener(|this, _, _, cx| this.show_add_way(AddWay::Ssh, cx))));
        let body: AnyElement = match self.add_way {
            AddWay::Ssh => div()
                .debug_selector(|| "add-form".into())
                .flex()
                .flex_col()
                .gap(space::S2)
                .child(
                    Card::new().child(
                        div()
                            .flex()
                            .items_center()
                            .gap(space::S3)
                            .child(Icon::new(IconName::Terminal).color(c.icon))
                            .child(div().flex_none().text_ui(TypeSize::Body).text_color(c.text).child("SSH host"))
                            .child(div().flex_1().min_w_0().child(self.host.clone())),
                    ),
                )
                .into_any_element(),
            AddWay::Code => self.setup_code_view(cx),
        };
        div()
            .debug_selector(|| "add-ways".into())
            .pt(space::S4)
            .flex()
            .flex_col()
            .gap(space::S4)
            .child(ways)
            .child(body)
            .into_any_element()
    }
}

/// A computer's system, as its box says it (`systemType`): `mac`, `linux`, `windows`; from a box
/// before it said, a Mac where it says it's one, else unknown. A rented sandbox is a Linux computer.
pub fn system(computer: &Computer) -> &str {
    match computer.system_type.as_deref() {
        Some(system) => system,
        None if computer.sandbox.is_some() => "linux",
        None if computer.is_mac() => "mac",
        None => "unknown",
    }
}

/// A computer's icon: a cloud for a rented sandbox, else its system's (a monitor for a Mac, a
/// server for Linux, a window for Windows).
pub fn system_icon(computer: &Computer) -> IconName {
    if computer.sandbox.is_some() {
        return IconName::Cloud;
    }
    match system(computer) {
        "linux" => IconName::Server,
        "windows" => IconName::Windows,
        _ => IconName::Computer,
    }
}

/// What's said of a computer whose Kuvo is older than this app: its title and what follows, as the
/// box says them; `unsaid`: this app's own, for a box that doesn't.
/// COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
fn older_words(computer: &Computer, unsaid: impl FnOnce() -> (String, String)) -> (String, String) {
    computer.compatibility_notice.as_ref().map_or_else(unsaid, |notice| (notice.title.clone(), notice.detail.clone()))
}

/// What a computer's notice says beyond its title, in the box's words.
fn notice_detail(computer: &Computer) -> &str {
    computer.notice.as_ref().map_or("", |notice| notice.detail.as_str())
}

/// The box's short word for a computer that's away, beside its name in a sidebar ("Offline").
pub(crate) fn offline_word(computer: &Computer) -> String {
    [computer.reach_title("away"), computer.title.clone()].into_iter().find(|words| !words.is_empty()).unwrap_or_else(|| "Offline".into())
}

/// How a computer that isn't reached stands, in the box's short word ("Offline", "Connecting…").
pub(crate) fn state_word(computer: &Computer) -> String {
    if computer.reach == "away" {
        return offline_word(computer);
    }
    [computer.reach_title(&computer.reach), computer.title.clone()].into_iter().find(|words| !words.is_empty()).unwrap_or_else(|| "Offline".into())
}

/// How far something has got, as a thin bar `width` wide.
fn progress_bar(fraction: f32, width: gpui::Pixels, cx: &App) -> AnyElement {
    kuvo_ui::Meter::new(fraction).width(width).color(cx.theme().colors.text_muted).into_any_element()
}

/// How a computer stands, in a word or two.
fn state_words(computer: &Computer) -> &str {
    if computer.is_older() { return computer.reach_titles.get("held").map(String::as_str).unwrap_or_default(); }
    &computer.title
}

/// How a computer's reach is drawn: green connected, amber connecting or older, red away, faint
/// where this box can't say. None while the list isn't read (no claim).
pub fn reach_color(computer: &Computer, cx: &App) -> Option<Hsla> {
    let c = &cx.theme().colors;
    if computer.reach.is_empty() {
        return None;
    }
    if computer.is_older() {
        return Some(c.warning);
    }
    // A sandbox on standby is available: it wakes when used. One whose plan ended is quiet.
    if let Some(sandbox) = &computer.sandbox {
        if sandbox.banner.is_some() {
            return Some(c.text_faint);
        }
        // (Being woken it's available too: quietly, never an alert's amber.)
        if sandbox.standby.is_some() || computer.reach == "connecting" && sandbox.ready() {
            return Some(c.success);
        }
    }
    Some(match computer.reach.as_str() {
        "connected" => c.success,
        "connecting" => c.warning,
        // (Offline is quiet: grey, never an alarm's red, #994.)
        "away" => c.text_faint,
        _ => c.text_faint,
    })
}

/// The dot on a computer's tile, by the tile's size: a small one on a tile of 32 px and up.
fn tile_dot(size: gpui::Pixels) -> kuvo_ui::DotSize {
    if size >= px(32.) { kuvo_ui::DotSize::Small } else { kuvo_ui::DotSize::XSmall }
}

/// A machine's tile with a calm neutral dot (no alarm colours), while it's still joining.
pub fn quiet_tile(computer: &Computer, size: gpui::Pixels, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let dot = tile_dot(size);
    div()
        .relative()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(size)
        .rounded(radius::NAV)
        .bg(c.sunken)
        .border_1()
        .border_color(c.border)
        .child(Icon::new(system_icon(computer)).size(if size > px(40.) { IconSize::Card } else { IconSize::Nav }).color(c.icon))
        .child(div().absolute().bottom(px(-2.)).right(px(-2.)).child(kuvo_ui::StatusDot::new(c.border_strong).size(dot).cut(c.surface, px(2.))))
        .into_any_element()
}

/// A computer's tile: a Mac or a machine, with a dot for how it stands.
pub fn tile(computer: &Computer, size: gpui::Pixels, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let id = if computer.here { "this".to_owned() } else { computer.key.clone() };
    let dot_selector = format!("computer-dot-{id}");
    let shot_name = dot_selector.clone();
    let dot = tile_dot(size);
    // (Reached, its update says more where it's behind or failed: amber, red.)
    let reached = computer.here || computer.reach == "connected";
    let standing = reached.then(|| crate::fleet::standing(computer)).flatten();
    let update = standing.as_ref().and_then(|standing| crate::fleet::dot(&standing.line, cx));
    // (What the dot means on hover: its update's words where they colour it, else how it stands.)
    let words = standing
        .as_ref()
        .filter(|_| update.is_some())
        .map(|standing| crate::fleet::short_words(&standing.line).map_or_else(|| crate::fleet::words(&standing.line), str::to_owned))
        .unwrap_or_else(|| dot_words(computer));
    let tile = div()
        .relative()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(size)
        .rounded(radius::NAV)
        .bg(c.sunken)
        .border_1()
        .border_color(c.border)
        .child(Icon::new(system_icon(computer)).size(if size > px(40.) { IconSize::Card } else { IconSize::Nav }).color(c.icon))
        .children(update.or_else(|| reach_color(computer, cx)).map(|color| {
            div()
                .id(SharedString::from(format!("{dot_selector}-mark")))
                .debug_selector(move || dot_selector)
                .absolute()
                .bottom(px(-2.))
                .right(px(-2.))
                .child(kuvo_ui::StatusDot::new(color).size(dot).cut(c.surface, px(2.)))
                .when(!words.is_empty(), |dot| dot.tooltip(move |_, cx| Tooltip::new(words.clone()).build(cx)))
        }));
    crate::shot_points::capture(shot_name, tile).into_any_element()
}

/// The mark beside how a computer stands in Settings' sidebar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    /// Under way: a spinner (getting ready, updating).
    Busy,
    Dot(DotTone),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DotTone {
    /// Not answering, or a plan that ended: quiet.
    Away,
    /// Something new for it (its update).
    Accent,
    /// Something for you to do (a payment).
    Warning,
}

/// How a computer stands beside its name in Settings' sidebar, as its box says it, and its mark:
/// none for one that's fine (what's at work there isn't a standing).
pub fn standing_mark(computer: &Computer) -> Option<(String, Mark)> {
    // (A rented computer whose plan ended: its own line, its days.)
    if let Some(sandbox) = computer.sandbox.as_ref().filter(|sandbox| sandbox.banner.is_some()) {
        let words = sandbox.line.as_ref().map(|line| line.words.clone()).filter(|words| !words.is_empty())?;
        return Some((words, Mark::Dot(DotTone::Away)));
    }
    // (On standby a sandbox is available: it wakes when it's used.)
    if computer.sandbox.as_ref().is_some_and(|sandbox| sandbox.standby.is_some()) && !computer.status.as_ref().is_some_and(|status| status.tone == "busy") {
        return None;
    }
    let Some(status) = &computer.status else {
        // COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
        if computer.joining.is_some() || computer.sandbox.as_ref().is_some_and(|sandbox| sandbox.state == "starting") {
            return Some(("Getting ready…".into(), Mark::Busy));
        }
        let reached = computer.here || computer.reach == "connected" && !computer.is_older();
        return (!reached).then(|| (state_word(computer), Mark::Dot(DotTone::Away)));
    };
    let working = computer.working.filter(|working| *working > 0).map(|working| format!("{working} at work"));
    match status.tone.as_str() {
        "quiet" => None,
        "busy" => Some((status.words.clone(), Mark::Busy)),
        "away" => Some((state_word(computer), Mark::Dot(DotTone::Away))),
        _ if status.words.is_empty() || Some(&status.words) == working.as_ref() => None,
        _ if computer.sandbox.is_some() => Some((status.words.clone(), Mark::Dot(DotTone::Warning))),
        _ if computer.reach == "connected" || computer.here => Some((status.words.clone(), Mark::Dot(DotTone::Accent))),
        _ => Some((status.words.clone(), Mark::Dot(DotTone::Away))),
    }
}

/// What a computer's dot says on hover: how it stands, in the box's words ("Connected",
/// "Can’t be reached"), or none where the box says none.
pub(crate) fn dot_words(computer: &Computer) -> String {
    let words = state_words(computer);
    if !words.is_empty() {
        return words.to_owned();
    }
    let reach = if computer.here { "connected" } else { computer.reach.as_str() };
    computer.reach_titles.get(reach).cloned().unwrap_or_default()
}

impl Render for ComputersView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = cx.theme().colors.clone();
        if let Some(entry) = &self.add_entry {
            return div().id("computers-page").debug_selector(|| "add-machine-page".into()).relative().size_full().bg(c.sidebar).child(entry.clone());
        }
        if let (Shown::Plans(_), Some(plans)) = (&self.shown, &self.plans) {
            return div().id("computers-page").debug_selector(|| "plans-shown".into()).relative().size_full().bg(c.sidebar).child(plans.clone());
        }
        if std::mem::take(&mut self.focus_confirm) && self.confirm.is_some() {
            window.focus(&self.confirm_focus, cx);
        }
        if std::mem::take(&mut self.focus_rename)
            && let Some((_, field)) = &self.renaming
        {
            let handle = gpui::Focusable::focus_handle(field.read(cx), cx);
            window.focus(&handle, cx);
        }
        // The box's confirm, as Settings draws one: its question, what it comes to, its button.
        let confirm = self.confirm.clone().map(|(confirm, act)| {
            let card = kuvo_ui::ConfirmDialog::new("computers-confirm", confirm.title, confirm.label)
                .message(confirm.message)
                .button_ids("computers-confirm-cancel", "computers-confirm-go")
                .track_focus(&self.confirm_focus)
                .on_cancel(crate::overlay::closing(cx, |this: &mut Self, _, cx| {
                    this.confirm = None;
                    cx.notify();
                }))
                .on_confirm(crate::overlay::closing(cx, move |this: &mut Self, _, cx| {
                    this.confirm = None;
                    this.manage(Manage { confirm: None, ..act.clone() }, cx);
                }))
                .into_any_element();
            sheet(card, crate::overlay::closing(cx, |this: &mut Self, _, cx| {
                this.confirm = None;
                cx.notify();
            }), cx)
        });
        // A computer's page is drawn in Settings, on its Overview: here only its confirm and sheets.
        if matches!(self.shown, Shown::This | Shown::Computer(_)) {
            let over: Vec<AnyElement> = confirm.into_iter().chain(self.sheet_view(window, cx)).collect();
            return div().id("computers-over").when(!over.is_empty(), |d| d.absolute().inset_0()).children(over);
        }
        let loading = self.items.iter().all(|item| matches!(item, Item::Title { .. } | Item::End | Item::Note { busy: true, .. }))
            .then(|| self.items.iter().find_map(|item| match item { Item::Note { words, busy: true, .. } => Some(words.clone()), _ => None })).flatten();
        let page = match loading {
            Some(words) => div().size_full().flex().items_center().justify_center().child(kuvo_ui::small::LoadingLabel::new("computers-loading", words)).into_any_element(),
            None => list(self.list.clone(), cx.processor(|this, ix, _, cx| this.item(ix, cx))).size_full().into_any_element(),
        };
        let selector = match self.shown {
            Shown::Add => "add-machine-page",
            _ => "computer-page",
        };
        div()
            .id("computers-page")
            .debug_selector(move || selector.into())
            .relative()
            .size_full()
            .bg(c.sidebar)
            .child(page)
            .children(confirm)
            .children(self.sheet_view(window, cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_picks_what_the_page_shows() {
        assert_eq!(Shown::from_key(None), Shown::This);
        assert_eq!(Shown::from_key(Some("this")), Shown::This);
        assert_eq!(Shown::from_key(Some("add")), Shown::Add);
        assert_eq!(Shown::from_key(Some("computer:key_devbox")), Shown::Computer("key_devbox".into()));
        assert_eq!(Shown::from_key(Some("plans")), Shown::Plans(None));
        assert_eq!(Shown::from_key(Some("plans:sub_1")), Shown::Plans(Some("sub_1".into())));
    }
}
