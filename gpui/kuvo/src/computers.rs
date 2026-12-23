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
use kuvo_box::areas::{AddTry, Adding, Computer, NamedComputer, SetupUpdate};
use kuvo_box::boxes::Pairing;
use kuvo_box::follow::{Follow, Followed};
use kuvo_ui::{
    ActiveTheme, Card, Icon, IconName, IconSize, ListHeader, ListRow, Notice, RowSpacing, Segment, Segmented, StyledType, Tone as NoticeTone, TypeSize,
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
    /// All your computers.
    All,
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
            None => Shown::All,
            Some("this") => Shown::This,
            Some("add") => Shown::Add,
            Some("plans") => Shown::Plans(None),
            Some(key) if key.starts_with("plans:") => Shown::Plans(key.strip_prefix("plans:").map(str::to_owned)),
            Some(key) => key.strip_prefix("computer:").map(|key| Shown::Computer(key.to_owned())).unwrap_or(Shown::All),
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
    /// Under way now (a spinner).
    Busy,
}

#[derive(Clone, Debug, PartialEq)]
enum Item {
    Title { title: String, line: String, add: bool },
    Group(String),
    /// Space before an untitled card or at the page's top.
    Top,
    /// The setup's one update, said once over all your computers: its title, its words, whether it's
    /// under way, and Update All where it's ready.
    Update { title: String, words: String, busy: bool, update_all: bool },
    /// This computer's own Kuvo stopped, is being started, or couldn't start: what's said of it,
    /// with the one way on.
    Stopped { stands: Stands, title: String, words: String },
    /// Installed version when there is no update message for the card.
    Version(String),
    /// One of your computers in the list: a quiet tag after its name ("This Mac", a sandbox's plan),
    /// and how it stands at the right.
    Row { computer: Box<Computer>, tag: Option<String>, status: Status, first: bool, last: bool, line: Option<crate::stale::Line> },
    /// A computer's page head, its one line under its name; `renaming`: its name is being edited.
    /// `urgent`: its line in red (a sandbox's last days, as its row says them).
    Head { computer: Box<Computer>, line: String, urgent: bool, renaming: bool },
    /// It isn't answering: the box's quiet line under its head, with Try Again (#994).
    Stale { key: String, line: crate::stale::Line },
    /// What's true now, in words, and the one action that moves it on (where there's one).
    Notice { key: String, tone: Tone, title: String, words: String, action: Option<NoticeAction> },
    PairingCheck(String),
    Fact { key: String, title: String, value: String, first: bool, last: bool },
    /// Something at work there (or waiting for it, where it's away), which opens it.
    Work { key: String, session: String, title: String, line: String, waiting: bool, first: bool, last: bool },
    /// A sandbox wakes by itself for work: said once, on an away computer that has work waiting.
    Offer { words: String },
    /// A rented sandbox's plan: its price, renewal, and Change Plan (its subscription).
    Plan { title: String, words: String, change: Option<String> },
    /// A rented sandbox whose plan ended: when it deletes, in its box's words, with Export Data
    /// (or how its export stands) and Resubscribe where its box offers them; `here`: this app is
    /// on the computer that exports it.
    Ended { rental: String, banner: kuvo_box::plans::Banner, export: Option<kuvo_box::plans::Export>, here: bool },
    /// A few quiet buttons at the foot of a computer's page.
    Foot(Vec<Quiet>),
    Note { key: String, words: String, busy: bool },
    /// What couldn't be read, and why: [`kuvo_ui::CouldntLoad`], in a page's line.
    Failed { key: String, words: String },
    /// Its settings, kept on it by its box: the row that opens them (`place`, the settings' key),
    /// over Details.
    Settings { place: String },
    /// Details, folded by default: what it is in a line, which computer is main.
    Details { open: bool, line: String },
    /// Running Here's first row: what's at work there in a line, with Show in Sessions where
    /// they're this window's; `busy`: something is; `last`: nothing listed under it.
    Summary { words: String, busy: bool, open: bool, last: bool },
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

/// How a computer in the list stands, at its row's right.
#[derive(Clone, Debug, PartialEq)]
enum Status {
    Quiet,
    Working(usize),
    Away,
    Connecting(String),
    /// Under way, in its words: a sandbox being made, or one that's joining.
    Busy(String),
    /// Its Kuvo is older than the setup's.
    Behind,
    /// The box's words for how it stands ("2 at work", "Paused").
    Said(String),
}

/// What of a computer's page Settings draws where: its page, or what can be done with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Page,
    Manage,
}

/// A quiet button at the foot of a computer's page: its key, words, what it does (or why it can't
/// be done now, in the box's words), and its words while it's under way.
#[derive(Clone, Debug, PartialEq)]
struct Quiet {
    key: &'static str,
    /// Its row: what it's about, and what it does.
    title: String,
    line: Option<String>,
    /// It takes the computer away: last, in a card of its own.
    removes: bool,
    label: String,
    act: Result<Manage, String>,
    busy: Option<String>,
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
    Uninstall,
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
    /// Make Main: the hand-over sheet, this computer picked.
    MakeMain,
    /// Update All: the setup takes the release that's ready (`POST kuvo/update {now}`).
    UpdateAll,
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
            What::Uninstall => "action-uninstall",
            What::Update => "action-update",
            What::UpdateHere => "action-update-here",
            What::AddMachine => "action-add",
            What::Offer => "action-offer",
            What::FleetRetry => "fleet-update",
            What::JoiningRetry => "joining-retry",
            What::MakeMain => "role-main",
            What::UpdateAll => "update-all",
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
    /// The setup's one update, the main computer's key, and whether the quiet sandbox offer
    /// applies, as the box said them with your computers.
    setup_update: Option<SetupUpdate>,
    main_key: Option<String>,
    offer_sandbox: bool,
    /// Details open on a computer's page.
    details: bool,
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
            shown: Shown::All,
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
            main_key: None,
            offer_sandbox: false,
            details: false,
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
            Shown::All => String::new(),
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

    /// The shown computer's key, where its box offers renaming it now.
    pub fn rename_offered(&self) -> Option<String> {
        let computer = self.shown_computer()?;
        computer.actions.iter().any(|action| action.id == "rename" && action.why.is_none()).then_some(computer.key)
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
            Item::Head { line, .. } => Some(line.clone()),
            _ => None,
        })
    }

    /// Whether the page's line under its name is red (tests).
    pub fn shown_line_urgent(&self) -> bool {
        self.items.iter().any(|item| matches!(item, Item::Head { urgent: true, .. }))
    }

    pub fn said(&self, key: &str) -> Option<(String, String)> {
        self.items.iter().find_map(|item| match item {
            Item::Notice { key: at, title, words, .. } if at == key => Some((title.clone(), words.clone())),
            Item::Stopped { title, words, .. } if key == "kuvo-stopped" => Some((title.clone(), words.clone())),
            Item::Fact { key: at, title, value, .. } if at == key => Some((title.clone(), value.clone())),
            Item::Note { key: at, words, .. } if at == key => Some((words.clone(), String::new())),
            Item::Failed { key: at, words } if at == key => Some((words.clone(), String::new())),
            Item::Work { key: at, title, line, .. } if at == key => Some((title.clone(), line.clone())),
            Item::Head { line, .. } if key == "computer-head-line" => Some((line.clone(), String::new())),
            Item::Update { title, words, .. } if key == "setup-update" => Some((title.clone(), words.clone())),
            Item::Version(title) if key == "computer-version" => Some((title.clone(), String::new())),
            Item::Plan { title, words, .. } if key == "sandbox-plan" => Some((title.clone(), words.clone())),
            Item::Offer { words } if key == "sandbox-offer" => Some((words.clone(), String::new())),
            Item::Row { computer, tag, status, .. } if key == format!("computers-row-{}", computer.key) => Some((tag.clone().unwrap_or_default(), format!("{status:?}"))),
            Item::Row { computer, line: Some(line), .. } if key == format!("computers-stale-{}", computer.key) => Some((line.short_words().to_owned(), String::new())),
            Item::Stale { line, .. } if key == "computer-stale" => Some((line.words.clone(), String::new())),
            Item::Details { line, .. } if key == "computer-details" => Some(("Details".into(), line.clone())),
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
            self.shown = shown;
            self.details = false;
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
            if !matches!(self.shown, Shown::All | Shown::This) {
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
    /// summary, the list of the box that lists your computers.
    fn fleet(&self, computer: &Computer) -> Option<crate::fleet::Standing> {
        crate::fleet::standing(self.fleet_rows.get(&computer.key)?)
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

    /// What the box said with your computers: the setup's one update, its main computer, and
    /// whether the quiet sandbox offer applies.
    pub fn set_said(&mut self, update: Option<SetupUpdate>, main: Option<String>, offer: bool, cx: &mut Context<Self>) {
        if self.setup_update != update || self.main_key != main || self.offer_sandbox != offer {
            self.setup_update = update;
            self.main_key = main;
            self.offer_sandbox = offer;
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
            Shown::All => self.all_items(cx),
            // (The window's own computer's Overview also says what's about all of them.)
            Shown::This => {
                let mut items = self.page_items(self.this(), cx);
                let setup = if self.unchecked.is_some() { Vec::new() } else { self.setup_items() };
                items.splice(1.min(items.len())..1.min(items.len()), setup);
                items
            }
            Shown::Computer(key) => match self.other(&key).or_else(|| self.paired(&key)) {
                // (A sandbox that joined since: the page follows it to its new key.)
                Some(computer) if computer.key != key => {
                    cx.emit(ComputersEvent::Select(Some(format!("computer:{}", computer.key))));
                    self.page_items(computer, cx)
                }
                Some(computer) => self.page_items(computer, cx),
                None => self.missing_items(),
            },
            Shown::Add => self.add_items(cx),
            Shown::Plans(_) => Vec::new(),
        };
        if let (Some(pairing), Shown::All | Shown::This) = (&self.pairing, &self.shown) {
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

    /// All your computers: the setup's update said once, then one quiet list (sandboxes among
    /// them, a plan tag on their row). Each opens its page.
    fn all_items(&self, cx: &App) -> Vec<Item> {
        let mut items = Vec::new();
        let computers = match &self.computers {
            Reading::NotYet => {
                items.push(Item::Note { key: "computers-loading".into(), words: "Loading your computers…".into(), busy: true });
                items.push(Item::End);
                return items;
            }
            Reading::Failed(why) => {
                items.push(Item::Top);
                items.push(Item::Failed { key: "computers-failed".into(), words: format!("Your computers couldn’t be read: {why}") });
                items.push(Item::End);
                return items;
            }
            Reading::Ready(computers) => computers,
        };
        // (The computer this window shows is known without the list.)
        let yours: Vec<Computer> = if computers.iter().any(|computer| computer.here) { computers.clone() } else { std::iter::once(self.this()).chain(computers.iter().cloned()).collect() };
        match self.update_item() {
            Some(update) => items.push(update),
            None => items.push(Item::Top),
        }
        // What this box did with a machine that's no longer listed (uninstalled, or it failed and
        // the machine is gone since), where its own page can't say it.
        if let Reading::Ready(adding) = &self.adding {
            let gone = adding.tries.iter().filter(|tried| tried.kind != "add" && !tried.under_way() && !computers.iter().any(|computer| !computer.here && Self::about(tried, computer)));
            items.extend(gone.map(|tried| Item::Try(Box::new(tried.clone()))));
        }
        // What the box said of a removal just asked, above the rest.
        if let Some((title, words, tone)) = &self.removed {
            items.push(Item::Notice { key: "removed".into(), tone: *tone, title: title.clone(), words: words.clone(), action: None });
        }
        // Where the main computer can't do its part now, in the box's words.
        if let Some(warning) = self.leadership_warning() {
            items.push(Item::Notice { key: "notice-leadership".into(), tone: Tone::Attention, title: warning, words: String::new(), action: None });
        }
        let count = yours.len() + self.joining.len();
        items.extend(yours.into_iter().chain(self.joining.iter().cloned()).enumerate().map(|(ix, computer)| {
            let (tag, status) = (self.tag(&computer, cx), self.status(&computer));
            let line = (!computer.here).then(|| self.stale.get(&computer.key).cloned()).flatten();
            Item::Row { computer: Box::new(computer), tag, status, first: ix == 0, last: ix + 1 == count, line }
        }));
        // What the box refused (Update All), in its words, under the rows.
        if let Some((Shown::All, problem)) = &self.problem {
            items.push(Item::Notice { key: "manage-problem".into(), tone: Tone::Attention, title: "That couldn’t be done".into(), words: problem.clone(), action: None });
        }
        if yours_alone(computers) {
            items.push(Item::Note { key: "computers-alone".into(), words: "Add a computer (a Mac or a Linux server you reach with SSH) to run sessions and bots there too.".into(), busy: false });
        }
        items.push(Item::End);
        items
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
            items.extend(self.joining.iter().enumerate().map(|(ix, machine)| Item::Row { computer: Box::new(machine.clone()), tag: None, status: self.status(machine), first: ix == 0, last: ix + 1 == count, line: None }));
        }
        items
    }

    /// Machines still joining, as the box said them.
    pub fn joining(&self) -> &[Computer] {
        &self.joining
    }

    /// The setup's one update, said once: where it stands, and the computers that are behind or
    /// away, by name. None where there's nothing to say.
    fn update_item(&self) -> Option<Item> {
        let update = self.setup_update.as_ref()?;
        if let Some(title) = update.title.clone() {
            return Some(Item::Update { title, words: update.words.clone().unwrap_or_default(), busy: update.state == "updating", update_all: update.state == "ready" });
        }
        // COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
        // (A box that doesn't word it: worked out from its state and the computers it names.)
        let kuvo = update.version.as_deref().map_or_else(|| "Kuvo".to_owned(), |version| format!("Kuvo {version}"));
        let away: Vec<&NamedComputer> = update.away.iter().collect();
        let behind: Vec<&NamedComputer> = update.behind.iter().filter(|behind| !away.iter().any(|away| away.key == behind.key)).collect();
        let pending = matches!(update.state.as_str(), "ready" | "updating" | "needs-attention");
        let (title, lead) = match update.state.as_str() {
            "ready" => (format!("{kuvo} is ready"), "Every computer updates together."),
            "updating" => (format!("Updating to {kuvo}…"), "Every computer updates together."),
            "needs-attention" => (format!("{kuvo} needs attention"), ""),
            "up-to-date" if behind.is_empty() => (format!("{kuvo} is up to date"), ""),
            _ if behind.is_empty() => return None,
            _ => (kuvo.clone(), ""),
        };
        let mut words: Vec<String> = Vec::new();
        // (The box's own words for where it stands, where it has them: drawn as they are.)
        if let Some(reason) = update.reason.as_deref().filter(|reason| !reason.trim().is_empty()) {
            return Some(Item::Update { title, words: reason.to_owned(), busy: update.state == "updating", update_all: update.state == "ready" });
        }
        if !lead.is_empty() {
            words.push(lead.into());
        }
        if !behind.is_empty() {
            let (names, one) = self.names(&behind);
            words.push(if update.state == "needs-attention" {
                format!("{names} couldn’t update. Open {} to see why.", if one { "it" } else { "them" })
            } else {
                format!("{names} {} still on an older version.", if one { "is" } else { "are" })
            });
        }
        if pending && !away.is_empty() {
            let (names, one) = self.names(&away);
            words.push(if one { format!("{names} can’t be reached and updates when it’s back.") } else { format!("{names} can’t be reached and update when they’re back.") });
        }
        Some(Item::Update { title, words: words.join(" "), busy: update.state == "updating", update_all: update.state == "ready" })
    }

    /// Computers named in a sentence: "lab", "lab and studio-mini", "lab, ci and studio-mini".
    fn names(&self, named: &[&NamedComputer]) -> (String, bool) {
        let names: Vec<String> = named.iter().map(|computer| if computer.name.is_empty() { self.this_box.clone() } else { computer.name.clone() }).collect();
        let said = match names.as_slice() {
            [] => String::new(),
            [one] => one.clone(),
            [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
        };
        (said, names.len() == 1)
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

    /// The quiet tag after a computer's name: the one you're on, or a sandbox's plan.
    fn tag(&self, computer: &Computer, cx: &App) -> Option<String> {
        if computer.here {
            return Some(self.here_title(computer));
        }
        // (A plan that ended has no plan to name: its line says so.)
        let sandbox = computer.sandbox.as_ref().filter(|sandbox| sandbox.banner.is_none())?;
        sandbox.grant.as_ref().or(sandbox.plan_line.as_ref()).map(|line| line.title.clone())
            .or_else(|| self.account.as_ref()?.read(cx).plan_name(&sandbox.plan))
    }

    /// How a computer in the list stands, at its row's right: away first, then a sandbox's own
    /// state, then reaching it, its update, and what's at work.
    fn status(&self, computer: &Computer) -> Status {
        if let Some(status) = &computer.status {
            return match status.tone.as_str() {
                "quiet" => Status::Quiet,
                "busy" => Status::Busy(status.words.clone()),
                "away" => Status::Away,
                _ => Status::Said(status.words.clone()),
            };
        }
        // COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
        // (A box that doesn't say: worked out from its facts.)
        if computer.joining.is_some() {
            return Status::Busy("Getting ready…".into());
        }
        if let Some(sandbox) = &computer.sandbox {
            match sandbox.state.as_str() {
                "starting" => return Status::Busy("Getting ready…".into()),
                "failed" => return Status::Said("Couldn’t be made".into()),
                "renewal_failed" => return Status::Said("Payment didn’t go through".into()),
                "paused" => return Status::Said("Paused".into()),
                _ => {}
            }
            // On standby it's available (it wakes when used); ended, its line says how it stands.
            if sandbox.standby.is_some() || sandbox.line.is_some() {
                return Status::Quiet;
            }
        }
        if !computer.here && computer.reach == "away" {
            return Status::Away;
        }
        if !computer.here && computer.reach == "connecting" {
            return Status::Connecting(computer.reach_title("connecting"));
        }
        if self.behind(computer) || computer.is_older() {
            return Status::Behind;
        }
        match computer.working {
            Some(working) if working > 0 => Status::Working(working),
            _ => Status::Quiet,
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

    /// One computer's page: who it is and how it stands, why where that's more than its line says,
    /// what's at work there (or waiting for it), its plan where it's rented, its Settings and
    /// Details, and a few quiet actions.
    fn page_items(&mut self, computer: Computer, cx: &App) -> Vec<Item> {
        self.shown_sandbox = computer.sandbox.as_ref().map(|sandbox| (computer.key.clone(), sandbox.id.clone()));
        if let Some(unchecked) = self.unchecked.clone() {
            return self.unchecked_items(computer, &unchecked);
        }
        let renaming = self.renaming.as_ref().is_some_and(|(key, _)| *key == computer.key);
        let urgent = computer.sandbox.as_ref().and_then(|sandbox| sandbox.banner.as_ref()).is_some_and(|banner| banner.heading.is_some());
        // (Not answering: the box's line under its head, before anything kept of it; the head
        // doesn't say it again.)
        let stale = (!computer.here).then(|| self.stale.get(&computer.key).cloned()).flatten();
        let line = if stale.is_some() { String::new() } else { self.head_line(&computer) };
        let mut items = vec![Item::Head { computer: Box::new(computer.clone()), line, urgent, renaming }];
        if let Some(line) = stale.clone() {
            items.push(Item::Stale { key: computer.key.clone(), line });
        }
        // Only this computer shows the setup-wide update. Other computers have their own
        // update messages. Keep both kinds with Details, below work and any plan.
        let setup = if self.shown == Shown::This { self.update_item() } else { None };
        let mut status: Vec<Item> = setup.into_iter().collect();
        let behind = self.behind(&computer) && computer.reach != "away";
        // One card for how it stands: what this box is doing with it over SSH now (set up again,
        // updated, uninstalled), with how far it's got; else its update in the box's words, with
        // its one way on; else how the last thing done with it ended; else why it can't be reached.
        let tries = self.tries_of(&computer);
        let notice = self.notice(&computer).filter(|notice| !(behind && matches!(notice, Item::Notice { key, .. } if key == "notice-behind")));
        let updating = matches!(&notice, Some(Item::Notice { key, .. }) if key == "notice-update");
        let mut card_row = None;
        if let Some(under) = tries.iter().find(|tried| tried.under_way()) {
            items.push(Item::Try(Box::new(under.clone())));
        } else if updating || tries.is_empty() {
            if let Some(Item::Notice { action: Some(action), .. }) = &notice {
                card_row = Some(action.row);
            }
            if let Some(notice) = notice.filter(|_| !behind || updating) {
                if matches!(&notice, Item::Notice { key, .. } if matches!(key.as_str(), "notice-update" | "notice-older" | "notice-behind")) {
                    status.push(notice);
                } else {
                    items.push(notice);
                }
            }
        } else if let Some(last) = tries.into_iter().next() {
            items.push(Item::Try(Box::new(last)));
        }
        // Behind: said plainly, with how its update stands and Try Again where the box offers it.
        if behind && !updating {
            status.push(self.behind_notice(&computer));
        }
        if let Some((on, problem)) = &self.problem
            && *on == self.shown
        {
            items.push(Item::Notice { key: "manage-problem".into(), tone: Tone::Attention, title: "That couldn’t be done".into(), words: problem.clone(), action: None });
        }
        // What's at work there, each opening it; on one that's away, what waits for it.
        let away = computer.reach == "away" && !computer.here;
        let work: Vec<&kuvo_box::areas::AtWork> = computer.at_work.iter().collect();
        if !work.is_empty() {
            let count = work.len();
            items.push(Item::Group(if away { "Waiting".into() } else { "Running Here".into() }));
            if !away {
                let working = computer.working.unwrap_or(count).max(count);
                let words = computer.working_title.clone().filter(|title| !title.is_empty()).unwrap_or_else(|| format!("{working} at work"));
                items.push(Item::Summary { words, busy: true, open: computer.here, last: false });
            }
            items.extend(work.iter().enumerate().map(|(ix, at)| {
                let ago = at.since_short.clone().filter(|ago| ago != "now");
                let (title, first) = match (&at.bot, &at.title) {
                    (Some(bot), title) => (bot.clone(), title.clone().or_else(|| at.project.clone())),
                    (None, Some(title)) => (title.clone(), at.agent.clone().or_else(|| at.project.clone())),
                    (None, None) => (at.project.clone().unwrap_or_else(|| "Untitled".into()), at.agent.clone()),
                };
                let when = ago.map(|ago| if at.waiting || away { format!("waiting {ago}") } else { ago });
                let line = first.into_iter().chain(when).collect::<Vec<_>>().join(" · ");
                Item::Work { key: format!("work-{}", at.id), session: at.id.clone(), title, line, waiting: at.waiting || away, first: ix == 0 && away, last: ix + 1 == count }
            }));
            let more = computer.working.unwrap_or_default().saturating_sub(count);
            if more > 0 && !away {
                items.push(Item::Note { key: "at-work-more".into(), words: format!("{more} more at work there."), busy: false });
            }
            // A sandbox wakes by itself for work: said once, where work waits on one that's away.
            if away && self.offer_sandbox {
                let who = work.iter().find_map(|at| at.bot.clone()).unwrap_or_else(|| "its work".into());
                items.push(Item::Offer { words: format!("A sandbox wakes by itself when there’s work, so {who} could keep working there.") });
            }
        } else if let Some(working) = computer.working.filter(|_| !away) {
            // (A box that counts its work but doesn't list it.)
            items.push(Item::Group("Running Here".into()));
            let words = match computer.working_title.clone().filter(|title| !title.is_empty()) {
                Some(title) => title,
                None if working == 0 => "Nothing at work now".into(),
                None => format!("{working} at work"),
            };
            items.push(Item::Summary { words, busy: working > 0, open: computer.here && working > 0, last: true });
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
        // Its settings, kept on it (not yet where it's a sandbox still being made), and Details.
        let key = if computer.here { String::new() } else { computer.key.clone() };
        if !computer.key.starts_with("sandbox:") {
            items.push(Item::Settings { place: crate::settings::box_key(&key, "") });
        }
        items.push(Item::Top);
        // Without an update report we can name the installed version, but can't say
        // it's current. Keep it in Details when the update is about another version.
        let mut version = computer.kuvo_version().map(|version| format!("Kuvo {version}"));
        if status.is_empty() {
            items.extend(version.take().map(Item::Version));
        } else if matches!(status.first(), Some(Item::Update { .. }))
            && self.setup_update.as_ref().is_some_and(|update| update.state == "up-to-date" && update.version.as_deref() == computer.kuvo_version())
        {
            version = None;
        }
        items.extend(status);
        let facts = self.details_facts(&computer, cx);
        let line = facts.iter().filter(|(key, ..)| matches!(*key, "fact-system" | "fact-region" | "fact-size")).map(|(_, _, value)| value.clone()).chain(version).collect::<Vec<_>>().join(" · ");
        items.push(Item::Details { open: self.details, line });
        if self.details {
            let count = facts.len();
            items.extend(facts.into_iter().enumerate().map(|(ix, (key, title, value))| Item::Fact { key: key.into(), title: title.into(), value, first: false, last: ix + 1 == count }));
        }
        // A few quiet actions, as its box offers them.
        // (The line's Try Again stands for Connect: not drawn again at the foot.)
        let card_row = if stale.is_some() { Some(What::Connect.row()) } else { card_row };
        let (quiet, whys) = self.quiet_actions(&computer, card_row);
        if !quiet.is_empty() {
            items.push(Item::Foot(quiet));
        }
        for (ix, why) in whys.into_iter().enumerate() {
            items.push(Item::Note { key: if ix == 0 { "manage-why".into() } else { format!("manage-why-{ix}") }, words: why, busy: false });
        }
        items.push(Item::End);
        items
    }

    /// A computer's page while it can't be checked: who it is, and what doesn't change (its system).
    /// Nothing the box last said of how it stands, what's at work there, or its updates.
    fn unchecked_items(&self, computer: Computer, unchecked: &Unchecked) -> Vec<Item> {
        let here = computer.here;
        let line = if here {
            let title = self.here_title(&computer);
            format!("The {} you’re on", title.strip_prefix("This ").unwrap_or(&title))
        } else {
            String::new()
        };
        let key = if here { String::new() } else { computer.key.clone() };
        let others = matches!(&self.computers, Reading::Ready(computers) if computers.iter().any(|computer| !computer.here));
        let system = computer.system.clone();
        let mut items = vec![Item::Head { computer: Box::new(computer), line, urgent: false, renaming: false }];
        match unchecked.stands.words(others).filter(|_| here) {
            Some(words) => items.push(Item::Stopped { title: words.title, words: unchecked.stands.why().or(words.detail).unwrap_or_default(), stands: unchecked.stands.clone() }),
            None => items.push(Item::Notice { key: "notice-unchecked".into(), tone: Tone::Waiting, title: unchecked.line(self.now.unwrap_or_else(crate::time::now_ms)), words: String::new(), action: None }),
        }
        items.push(Item::Settings { place: crate::settings::box_key(&key, "") });
        if let Some(system) = system {
            items.push(Item::Group("Details".into()));
            items.push(Item::Details { open: self.details, line: system.clone() });
            if self.details {
                items.push(Item::Fact { key: "fact-system".into(), title: "System".into(), value: system, first: false, last: true });
            }
        }
        items.push(Item::End);
        items
    }

    /// A computer that's behind, said plainly: how its update stands (the box's words where it
    /// can't update for a reason), and Try Again where the box offers it.
    fn behind_notice(&self, computer: &Computer) -> Item {
        let name = &computer.name;
        let version = self.setup_update.as_ref().and_then(|update| update.version.clone()).map_or_else(|| "the new version".to_owned(), |version| format!("Kuvo {version}"));
        let standing = self.fleet(computer);
        let said = self.setup_update.as_ref().and_then(|update| update.behind_reasons.get(&computer.key)).filter(|reason| !reason.trim().is_empty()).cloned();
        let words = match standing.as_ref().map(|standing| (&standing.line.tone, standing.line.phase)) {
            // (The box's words for why it's behind, where it has them, over each computer's own.)
            _ if said.is_some() => said.unwrap_or_default(),
            Some((crate::fleet::Tone::Warning | crate::fleet::Tone::Blocked, _)) => standing.as_ref().map(|standing| standing.line.words.clone()).unwrap_or_default(),
            Some((_, Some(crate::fleet::Phase::GettingReady(_)))) => format!("It runs an older Kuvo than your other computers, and is getting {version} now."),
            Some((_, Some(crate::fleet::Phase::Ready))) => format!("{version} is ready there, and it switches with your other computers."),
            Some((_, Some(crate::fleet::Phase::Switching))) => format!("It’s switching to {version} now."),
            _ => format!("It runs an older Kuvo than your other computers, and updates to {version} with them."),
        };
        let action = standing.filter(|standing| standing.can_update).map(|_| NoticeAction {
            row: What::FleetRetry.row(),
            label: "Try Again".into(),
            act: Ok(Manage { what: What::FleetRetry, key: computer.key.clone(), confirm: None, does: None }),
            busy: self.busy.get(&(computer.key.clone(), What::FleetRetry.row())).map(|(words, _)| words.clone()),
        });
        Item::Notice { key: "notice-behind".into(), tone: Tone::Info, title: format!("{name} is behind"), words, action }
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

    /// Details: what it is, its size and region where it's rented, which computer
    /// is main.
    fn details_facts(&self, computer: &Computer, cx: &App) -> Vec<(&'static str, &'static str, String)> {
        let sandbox = computer.sandbox.as_ref();
        let main = self.main_key.as_deref().map(|key| if key == computer.key { computer.name.clone() } else { self.listed_name(key) }).filter(|name| !name.is_empty());
        let _ = cx;
        [
            ("fact-size", "Size", sandbox.and_then(|sandbox| sandbox.size.clone())),
            ("fact-region", "Region", sandbox.and_then(|sandbox| sandbox.region.clone())),
            ("fact-system", "System", computer.system.clone()),
            ("fact-main", "Main computer", main),
        ]
        .into_iter()
        .filter_map(|(key, title, value)| value.map(|value| (key, title, value)))
        .collect()
    }

    /// A computer of yours by key, named as the list names it.
    fn listed_name(&self, key: &str) -> String {
        let this = self.this();
        if this.key == key {
            return this.name;
        }
        self.other(key).map(|computer| computer.name).unwrap_or_default()
    }

    /// The quiet actions at the foot of its page, as its box offers them (`actions`, in its order
    /// and words), Make Main first and removing it last; and why any waits.
    fn quiet_actions(&self, computer: &Computer, card_row: Option<&'static str>) -> (Vec<Quiet>, Vec<String>) {
        let mut quiet: Vec<Quiet> = Vec::new();
        let busy = |row: &'static str| self.busy.get(&(computer.key.clone(), row)).map(|(words, _)| words.clone());
        let name = &computer.name;
        if let Some(label) = self.make_main(&computer.key) {
            // COMPAT(2027-03-11): the row's words, where its box doesn't say them.
            let (title, line) = ("Main computer".to_owned(), Some("The main computer decides what your computers share. Another takes over while it’s away.".to_owned()));
            quiet.push(Quiet { key: What::MakeMain.row(), title, line, removes: false, label, act: Ok(Manage { what: What::MakeMain, key: computer.key.clone(), confirm: None, does: None }), busy: None });
        }
        let mut last = Vec::new();
        for action in &computer.actions {
            // (Renamed from its head: the pencil beside its name.)
            if action.id == "rename" {
                continue;
            }
            let label = if action.confirm.is_some() { format!("{}…", action.label) } else { action.label.clone() };
            let act = |what| as_offered(&action.why, || Manage { what, key: computer.key.clone(), confirm: action.confirm.clone(), does: None });
            let opened = |what| as_offered(&action.why, || Manage { what, key: computer.key.clone(), confirm: None, does: None });
            let (what, label, act) = match action.id.as_str() {
                "rename" => (What::Rename, format!("{}…", action.label), opened(What::Rename)),
                "connect" => (What::Connect, label, act(What::Connect)),
                "remove" if action.removal.is_none() && action.why.is_none() => continue,
                "remove" => (What::Remove, format!("{}…", action.label), opened(What::Remove)),
                "setup" => (What::SetUp, label, act(What::SetUp)),
                "uninstall" => (What::Uninstall, label, act(What::Uninstall)),
                _ => continue,
            };
            if Some(what.row()) == card_row {
                continue;
            }
            // COMPAT(2027-03-11): the row's words, where its box doesn't say them.
            let (title, line) = match what {
                What::Connect => ("Connection".to_owned(), format!("Connect {name} again if it moved to another network or was set up afresh.")),
                What::SetUp => (format!("Kuvo on {name}"), format!("Sets Kuvo up on {name} again.")),
                What::Uninstall => (format!("Kuvo on {name}"), format!("Removes Kuvo from {name}.")),
                What::Remove => ("Remove from this setup".to_owned(), format!("{name} stops sharing with your other computers.")),
                _ => (action.label.clone(), String::new()),
            };
            let title = action.title.clone().unwrap_or(title);
            let line = action.line.clone().or(Some(line)).filter(|line| !line.is_empty());
            let removes = what == What::Remove;
            let button = Quiet { key: what.row(), title, line, removes, label, act, busy: busy(what.row()) };
            if removes { last.push(button) } else { quiet.push(button) }
        }
        // A rented sandbox is cancelled, not removed, a granted one too (an ended one has nothing
        // left to cancel). The box offers it where it can be.
        if let Some((subscription, cancel)) = computer.sandbox.as_ref().filter(|sandbox| sandbox.banner.is_none()).and_then(|sandbox| Some((sandbox.subscription_id.clone()?, sandbox.cancel.clone()?))) {
            let confirm = Confirm { title: cancel.title, message: cancel.message, label: cancel.label.clone(), named: None };
            let cancelling = self.busy.get(&(subscription.clone(), What::CancelSandbox.row())).map(|(words, _)| words.clone());
            let line = Some(cancel.line).filter(|line| !line.is_empty());
            last.push(Quiet { key: What::CancelSandbox.row(), title: cancel.heading, line, removes: true, label: format!("{}…", cancel.label), act: Ok(Manage { what: What::CancelSandbox, key: subscription, confirm: Some(confirm), does: None }), busy: cancelling });
        }
        quiet.extend(last);
        let whys = quiet.iter().filter_map(|quiet| quiet.act.as_ref().err().cloned()).collect();
        (quiet, whys)
    }

    /// Does what a Manage button offers: asked first where the box says to, then done by the box;
    /// the list is read again (followed, it comes by itself). A refusal is shown in the box's words.
    fn manage(&mut self, act: Manage, cx: &mut Context<Self>) {
        match act.what {
            What::Rename => return self.start_rename(&act.key, cx),
            What::Remove => return self.open_removal(&act.key, cx),
            What::MakeMain => return self.open_lead(Sheet::Lead { picked: Some(act.key.clone()) }, cx),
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
            What::Rename | What::Remove | What::MakeMain => return,
            What::UpdateAll => ("Updating…", Box::new(|client| client.update_here())),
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
            What::Uninstall => ("Starting…", Box::new(move |client| client.uninstall_computer(&act.key).map(|_| ()))),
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
        let tries = matches!(act.what, What::SetUp | What::Uninstall | What::Update);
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
        // (Away with the box's line under its head, which has Try Again: no card besides.)
        if computer.reach == "away" && self.stale.contains_key(&computer.key) {
            return None;
        }
        // (Away, its head says it can't be reached: the card says why, in the box's words, once.)
        let away = computer.reach == "away" && !notice_detail(computer).is_empty();
        computer.notice.as_ref().map(|notice| Item::Notice {
            key: format!("notice-{}", computer.reach),
            tone: if computer.reach == "connecting" { Tone::Busy } else { Tone::Waiting },
            title: if away { notice.detail.clone() } else { notice.title.clone() },
            words: if away { String::new() } else { notice.detail.clone() },
            action: connect.filter(|_| computer.reach == "away"),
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

    /// A computer's page, or what can be done with it, as Settings draws them on its Overview.
    pub fn part(&mut self, part: Part, cx: &mut Context<Self>) -> AnyElement {
        let manage = |item: &Item| matches!(item, Item::Foot(_)) || matches!(item, Item::Note { key, .. } if key.starts_with("manage-why"));
        let shown: Vec<usize> = (0..self.items.len())
            .filter(|ix| {
                let item = &self.items[*ix];
                match part {
                    Part::Manage => manage(item),
                    Part::Page => !manage(item) && !matches!(item, Item::End | Item::Head { .. } | Item::Settings { .. }),
                }
            })
            .collect();
        let selector = match part {
            Part::Page => "computer-page",
            Part::Manage => "computer-manage",
        };
        div().debug_selector(move || selector.into()).flex().flex_col().children(shown.into_iter().map(|ix| self.item_body(ix, cx))).into_any_element()
    }

    fn item_body(&mut self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let Some(item) = self.items.get(ix).cloned() else { return div().into_any_element() };
        let overview = matches!(self.shown, Shown::This | Shown::Computer(_));
        // A header or space separates Overview cards. Adjacent notices share their edges
        // with one another and the plan or Details row that follows.
        let continues = |item: &Item| matches!(item,
            Item::Notice { .. } | Item::Update { .. } | Item::Version(_) |
            Item::Plan { .. } | Item::Ended { .. } | Item::Details { .. }
        );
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
            Item::Top => div().h(if overview { space::S6 } else { space::S8 }).into_any_element(),
            Item::Stopped { stands, title, words } => {
                let mark: AnyElement = match stands {
                    Stands::Starting => spinner("kuvo-stopped-spin", IconSize::Nav, c.text_muted).into_any_element(),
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
            Item::Version(title) => ListRow::new("computer-version", title)
                .status_mark(Icon::new(IconName::Info).size(IconSize::Nav).color(c.icon))
                .in_card(true, false)
                .into_any_element(),
            Item::Update { title, words, busy, update_all } => {
                let pressed = self.busy.contains_key(&(String::new(), What::UpdateAll.row()));
                let button = update_all.then(|| {
                    let act = Manage { what: What::UpdateAll, key: String::new(), confirm: None, does: None };
                    div().debug_selector(|| "update-all".into()).flex_none().child(
                        Button::new("update-all", if pressed { "Updating…" } else { "Update All" })
                            .when(overview, |b| b.size(ButtonSize::Row)).primary().disabled(pressed).loading(pressed).on_click(cx.listener(move |this, _, _, cx| this.manage(act.clone(), cx))),
                    )
                });
                if overview {
                    let row = ListRow::new("setup-update", title).wrap_title().description(words).in_card(first, last);
                    let row = match self.setup_update.as_ref() {
                        Some(update) if update.state == "up-to-date" && update.behind.is_empty() =>
                            row.status_mark(Icon::new(IconName::Check).size(IconSize::Nav).color(c.success)),
                        Some(update) if update.state == "needs-attention" => row.status_mark(Icon::new(IconName::Warning).size(IconSize::Nav).color(c.warning)),
                        _ if update_all => row.status_mark(Icon::new(IconName::Download).size(IconSize::Nav).color(c.icon)),
                        _ if busy => row.status_mark(spinner("setup-update-spin", IconSize::Nav, c.text_muted)),
                        _ => row.status_mark(Icon::new(IconName::Info).size(IconSize::Nav).color(c.icon)),
                    };
                    return row.when_some(button, |row, button| row.end_slot(button)).into_any_element();
                }
                div()
                    .debug_selector(|| "setup-update".into())
                    .pt(space::S8)
                    .pb(space::S6)
                    .flex()
                    .items_center()
                    .gap(space::S4)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(space::S1)
                            .child(div().flex().items_center().gap(space::S2)
                                .children(busy.then(|| spinner("setup-update-spin", IconSize::Nav, c.text_muted)))
                                .child(div().debug_selector(|| "setup-update-title".into()).text_ui(TypeSize::Body).medium().text_color(c.text).child(title)))
                            .children((!words.is_empty()).then(|| div().debug_selector(|| "setup-update-words".into()).text_ui(TypeSize::Body).text_color(c.text_muted).child(words))),
                    )
                    .children(button)
                    .into_any_element()
            }
            Item::Row { computer, tag, status, first, last, line } => self.row(&computer, tag, status, first, last, line, cx),
            // (Settings draws a computer's name, its rename and its tabs over its page; a computer
            // that's fine says nothing more.)
            Item::Head { .. } => div().into_any_element(),
            Item::Stale { key, line } => {
                let retrying = self.busy.contains_key(&(key.clone(), What::Connect.row()));
                let act = Manage { what: What::Connect, key, confirm: None, does: None };
                div().pt(space::S2).child(crate::stale::bar("computer-stale", &line, retrying, cx.listener(move |this, _, _, cx| this.manage(act.clone(), cx)), cx)).into_any_element()
            }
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
                        Tone::Waiting => row.status_mark(Icon::new(IconName::Clock).size(IconSize::Nav).color(c.icon)),
                        Tone::Busy => row.status_mark(spinner(SharedString::from(format!("{key}-spin")), IconSize::Nav, c.text_muted)),
                    };
                    if first && !matches!(previous, Some(Item::Top | Item::Group(_))) {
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
                        Tone::Info => Notice::inline(key.clone(), NoticeTone::Info, title),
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
            Item::Fact { key, title, value, first, last } => {
                let value_selector = format!("{key}-value");
                // (What it is, then its value: a line of a table, not a title over words.)
                let fact = div()
                    .flex()
                    .items_center()
                    .gap(space::S3)
                    .child(div().w(px(200.)).flex_none().text_ui(TypeSize::Body).text_color(c.text_muted).child(title))
                    .child(div().debug_selector(move || value_selector).flex_1().min_w_0().text_ui(TypeSize::Body).text_color(c.text).child(value));
                ListRow::new(SharedString::from(key.clone()), "").selector(key).body(fact).spacing(RowSpacing::Dense).in_card(first, last).into_any_element()
            }
            Item::Work { key, session, title, line, waiting, first, last } => {
                let mark: AnyElement = if waiting {
                    Icon::new(IconName::Clock).color(c.icon).into_any_element()
                } else {
                    spinner(SharedString::from(format!("{key}-spin")), IconSize::Nav, c.text_muted).into_any_element()
                };
                // (What waits for a computer that's away can't be opened until it's back.)
                ListRow::new(SharedString::from(key.clone()), title)
                    .selector(key)
                    .in_card(first, last)
                    .status_mark(mark)
                    .description(line)
                    .when(!waiting, |row| row.opens(cx.listener(move |_, _, _, cx| cx.emit(ComputersEvent::Open(session.clone())))))
                    .into_any_element()
            }
            Item::Offer { words } => div()
                .debug_selector(|| "sandbox-offer".into())
                .pt(space::S3)
                .flex()
                .items_center()
                .gap(space::S4)
                .child(div().flex_1().min_w_0().text_ui(TypeSize::Body).text_color(c.text_muted).child(words))
                .child(div().debug_selector(|| "sandbox-offer-plans".into()).flex_none().child(Button::new("sandbox-offer-plans", "See Plans").size(ButtonSize::Small).on_click(cx.listener(|_, _, _, cx| cx.emit(ComputersEvent::Select(Some("plans".into())))))))
                .into_any_element(),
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
            Item::Summary { words, busy, open, last } => ListRow::new("running-summary", words)
                .selector("running-summary")
                .in_card(true, last)
                .status_mark(kuvo_ui::StatusDot::new(if busy { c.success } else { c.text_faint }).size(kuvo_ui::DotSize::Medium))
                .when(open, |row| row.end_slot(div().debug_selector(|| "at-work-show".into()).child(Button::new("at-work-show", "Show in Sessions").outlined().size(ButtonSize::Row).on_click(cx.listener(|_, _, _, cx| cx.emit(ComputersEvent::Sessions))))))
                .into_any_element(),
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
            // Manage: a row for each, its button at the end; those that take it away last, apart.
            Item::Foot(quiet) => {
                let (removing, kept): (Vec<Quiet>, Vec<Quiet>) = quiet.into_iter().partition(|quiet| quiet.removes);
                let card = |quiet: Vec<Quiet>| {
                    let total = quiet.len();
                    quiet
                        .into_iter()
                        .enumerate()
                        .map(|(at, quiet)| {
                            let (key, button_key) = (quiet.key, format!("{}-button", quiet.key));
                            let button = Button::new(SharedString::from(button_key.clone()), quiet.busy.clone().unwrap_or(quiet.label)).size(ButtonSize::Row);
                            let button = if quiet.removes { button.removal() } else { button.outlined() };
                            let button = match quiet.act {
                                Ok(_) if quiet.busy.is_some() => button.disabled(true).loading(true),
                                Ok(act) => button.on_click(cx.listener(move |this, _, _, cx| this.manage(act.clone(), cx))),
                                Err(why) => button.disabled(true).tooltip(why),
                            };
                            ListRow::new(SharedString::from(format!("manage-{key}")), quiet.title)
                                .selector(key)
                                .when_some(quiet.line, |row, line| row.description(line))
                                .end_slot(div().debug_selector(move || button_key).child(button))
                                .in_card(at == 0, at + 1 == total)
                                .into_any_element()
                        })
                        .collect::<Vec<_>>()
                };
                let (kept, removing) = (card(kept), card(removing));
                div()
                    .debug_selector(|| "computer-actions".into())
                    .pt(space::S4)
                    .flex()
                    .flex_col()
                    .child(ListHeader::new("computer-manage", "Manage"))
                    .child(div().flex().flex_col().children(kept))
                    .when(!removing.is_empty(), |d| d.child(div().pt(space::S4).flex().flex_col().children(removing)))
                    .into_any_element()
            }
            // (Its settings are the tabs over its page.)
            Item::Settings { .. } => div().into_any_element(),
            Item::Details { open, line } => {
                ListRow::new("computer-details", "Details")
                    .selector("computer-details")
                    .when(!line.is_empty(), |row| row.description(line))
                    .in_card(first, !open)
                    .toggle(open)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.details = !this.details;
                        this.rebuild(cx);
                    }))
                    .into_any_element()
            }
            Item::Note { key, words, busy: true } => kuvo_ui::small::LoadingLabel::new(gpui::SharedString::from(key), words).into_any_element(),
            Item::Note { key, words, .. } => kuvo_ui::Empty::new(gpui::SharedString::from(key), words).line().into_any_element(),
            // (Its area reads the list again.)
            Item::Failed { key, words } => kuvo_ui::CouldntLoad::new(gpui::SharedString::from(key), words).line().on_retry(cx.listener(|_, _, _, cx| cx.emit(ComputersEvent::ReadAgain))).into_any_element(),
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

    /// A computer among all of them: its tile, its name with a quiet tag, and how it stands at the
    /// right; it opens its page.
    #[allow(clippy::too_many_arguments)]
    fn row(&mut self, computer: &Computer, tag: Option<String>, status: Status, first: bool, last: bool, line: Option<crate::stale::Line>, cx: &mut Context<Self>) -> AnyElement {
        if computer.joining.is_some() {
            return self.joining_row(computer, first, last, cx);
        }
        let c = cx.theme().colors.clone();
        let key = if computer.here { "this".to_owned() } else { format!("computer:{}", computer.key) };
        let id = if computer.here { "this".to_owned() } else { computer.key.clone() };
        let selector = format!("computers-row-{id}");
        let muted = |words: String| div().flex_none().text_ui(TypeSize::Body).text_color(c.text_muted).child(words).into_any_element();
        // (Not answering: its line under its name says it, in the box's words, #994.)
        let status = if line.is_some() && matches!(status, Status::Away) { Status::Quiet } else { status };
        let under = line.map(|line| {
            let short = crate::stale::Line { words: line.short_words().to_owned(), ..line };
            crate::stale::note(&format!("computers-stale-{id}"), &short, false, None, cx)
        });
        let right: Option<AnyElement> = match status {
            Status::Quiet => None,
            Status::Working(count) => Some(muted(format!("{count} at work"))),
            Status::Away => Some(muted(computer.status.as_ref().map_or_else(|| away_words(computer), |status| status.words.clone()))),
            Status::Connecting(words) => Some(muted(if words.is_empty() { "Connecting…".into() } else { words })),
            Status::Behind => Some(muted("Not up to date".into())),
            Status::Said(words) => Some(muted(words)),
            Status::Busy(words) => Some(
                div().flex().flex_none().items_center().gap(space::S2).child(spinner(SharedString::from(format!("computers-row-spin-{id}")), IconSize::Nav, c.text_muted)).child(div().text_ui(TypeSize::Body).text_color(c.text_muted).child(words)).into_any_element(),
            ),
        };
        let status_selector = format!("computers-status-{id}");
        // A sandbox's own line, at the right as other states are: muted, red in its last days;
        // with a small bar while it exports.
        let sandbox_line = computer.sandbox.as_ref().and_then(|sandbox| sandbox.line.clone().map(|line| (line, sandbox.export.as_ref().filter(|export| export.state == "exporting").and_then(|export| export.fraction())))).map(|(line, fraction)| {
            let selector = format!("computers-line-{id}");
            div().debug_selector(move || selector).flex_none().flex().items_center().gap(space::S2)
                .children(fraction.map(|fraction| progress_bar(fraction, px(56.), cx)))
                .child(div().text_ui(TypeSize::Body).text_color(if line.urgent() { c.danger } else { c.text_muted }).child(line.words))
        });
        ListRow::new(SharedString::from(selector.clone()), computer.name.clone())
            .selector(selector)
            .in_card(first, last)
            .start_slot(tile(computer, px(32.), cx))
            .when_some(tag, |row, tag| row.title_extra(div().text_ui(TypeSize::Small).text_color(c.text_faint).child(tag)))
            .when_some(under, |row, under| row.description_element(under))
            .when_some(sandbox_line, |row, line| row.end_slot(line))
            .when_some(right, |row, right| row.end_slot(div().debug_selector(move || status_selector).child(right)))
            .opens(cx.listener(move |_, _, _, cx| cx.emit(ComputersEvent::Select(Some(key.clone())))))
            .into_any_element()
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

/// Only the computer this window shows is listed (none of your own besides).
fn yours_alone(computers: &[Computer]) -> bool {
    !computers.iter().any(|computer| !computer.here)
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

/// How an away computer stands, in the box's words.
fn away_words(computer: &Computer) -> String {
    [computer.title.clone(), computer.reach_title("away")].into_iter().find(|words| !words.is_empty()).unwrap_or_else(|| "Offline".into())
}

/// How far something has got, as a thin bar `width` wide.
fn progress_bar(fraction: f32, width: gpui::Pixels, cx: &App) -> AnyElement {
    kuvo_ui::Meter::new(fraction).width(width).color(cx.theme().colors.text_muted).into_any_element()
}

/// How it stands, then what it is, as a sheet offers it: "Connected · Ubuntu 24.04.1 LTS".
fn standing(computer: &Computer) -> String {
    let state = if computer.here { "Connected" } else { state_words(computer) };
    match (state, computer.system.as_deref()) {
        ("", Some(system)) => system.to_owned(),
        (state, Some(system)) => format!("{state} · {system}"),
        (state, None) => state.to_owned(),
    }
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
        let loading = self.items.iter().all(|item| matches!(item, Item::Title { .. } | Item::Top | Item::End | Item::Note { busy: true, .. }))
            .then(|| self.items.iter().find_map(|item| match item { Item::Note { words, busy: true, .. } => Some(words.clone()), _ => None })).flatten();
        let page = match loading {
            Some(words) => div().size_full().flex().items_center().justify_center().child(kuvo_ui::small::LoadingLabel::new("computers-loading", words)).into_any_element(),
            None => list(self.list.clone(), cx.processor(|this, ix, _, cx| this.item(ix, cx))).size_full().into_any_element(),
        };
        let selector = match self.shown {
            Shown::All => "computers-page",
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
        assert_eq!(Shown::from_key(None), Shown::All);
        assert_eq!(Shown::from_key(Some("this")), Shown::This);
        assert_eq!(Shown::from_key(Some("add")), Shown::Add);
        assert_eq!(Shown::from_key(Some("computer:key_devbox")), Shown::Computer("key_devbox".into()));
        assert_eq!(Shown::from_key(Some("plans")), Shown::Plans(None));
        assert_eq!(Shown::from_key(Some("plans:sub_1")), Shown::Plans(Some("sub_1".into())));
    }
}
