//! What Settings lists itself, and the rows of the pages this app still words: your own settings
//! (this app's, on this device), and the computer's sections its box doesn't describe yet
//! (Accounts, Models, Usage). A section the box describes is drawn from its description alone
//! (`described.rs`). Drawing is in `page.rs`; nothing here reaches the box.

use kuvo_box::accounts::{AccountEntry, Accounts, Action, Confirm, ProgramUpdate, Side, State};
use kuvo_box::areas::Level;
use kuvo_box::models::Offered as OfferedModels;
use kuvo_box::settings::{Config, UsageSettings};
use kuvo_box::settings_pages::{BadgeTone, Confirm as Asks, FlowState, Form, Row as Described};
use kuvo_box::{Refusal, error::Offered};
use kuvo_ui::IconName;
use serde_json::Value;

use crate::areas::Reading;
use crate::updates::{Can, Facts as UpdateFacts};

/// One of Settings' sections this app lists itself.
pub struct Listed {
    pub id: &'static str,
    pub title: &'static str,
    pub icon: IconName,
    /// The heading it's under in a computer's sidebar.
    pub group: &'static str,
    /// What search finds it by besides its name.
    pub keywords: &'static str,
}

const fn listed(id: &'static str, title: &'static str, icon: IconName, group: &'static str, keywords: &'static str) -> Listed {
    Listed { id, title, icon, group, keywords }
}

/// Settings' topics: this app's own, on this device, kept (`crate::yours`) and drawn by the app,
/// with what's the same on all your computers drawn among them (`layout::SHARED`). Adding one:
/// `docs/your-settings-pages.md`.
pub const YOURS: &[Listed] = &[
    // (Drawn by `crate::plans::account`, from the setup's account as the box holds it.)
    listed("account", "Kuvo Account", IconName::User, "", "kuvo account sign in sign out email sandbox sandboxes plan plans rent work licence license billing invoices payment"),
    listed("general", "General", IconName::Settings, "", "open files editor code text side panel start browser history terminal time zone clock wake-ups"),
    listed("appearance", "Appearance", IconName::Sun, "", "theme light dark system auto colours colors text size font bigger smaller larger zoom"),
    listed("notifications", "Notifications", IconName::Bell, "", "sound badge dock finished waits asks alerts in app bell in front"),
    listed("shortcuts", "Keyboard", IconName::Grid, "", "keys shortcuts"),
    listed("privacy", "Privacy", IconName::Eye, "", "crash reports anonymous usage analytics"),
    listed("updates", "Updates", IconName::Refresh, "", "version beta check new release automatic download install sparkle"),
    listed("agents", "Agents", IconName::Bot, "", "instructions every session rules use the work queue items status archive inactive merged pull request"),
];

/// A computer's sections the desktop app still draws itself, from routes it knows one by one.
// BOX-NEEDED: move onto kuvo/settings (#741): Accounts, Models and Usage, each described by the
// box as Permissions and Browser are, so this list and their pages below go.
pub const OWN: &[Listed] = &[
    listed("accounts", "Accounts", IconName::User, "Models", "sign in plan provider api key coding agents"),
    listed("models", "Models", IconName::Sparkle, "Models", "default model subagents titles"),
    listed("usage", "Usage", IconName::Clock, "Models", "limits notices almost out notifications"),
];

/// The icon a box names for a section (PROTOCOL.md: a set every client has); one this app
/// hasn't, its own.
pub fn icon_named(name: &str) -> IconName {
    match name {
        "settings" => IconName::Settings,
        "drive" => IconName::Drive,
        "archive" => IconName::Archive,
        "shield" => IconName::Shield,
        "globe" => IconName::Globe,
        "user" => IconName::User,
        "clock" => IconName::Clock,
        "sparkle" => IconName::Sparkle,
        "bot" => IconName::Bot,
        "terminal" => IconName::Terminal,
        "link" => IconName::Link,
        "computer" => IconName::Computer,
        "branch" => IconName::Branch,
        "folder" => IconName::Folder,
        "bell" => IconName::Bell,
        "file" => IconName::File,
        "key" => IconName::Key,
        "note" => IconName::Note,
        "download" => IconName::Download,
        "lock" => IconName::Lock,
        "terminal-window" => IconName::TerminalWindow,
        "message" => IconName::Message,
        "pencil" => IconName::Pencil,
        "mic" => IconName::Mic,
        _ => IconName::Sliders,
    }
}

/// What's kept once and handed round (a described form, drawn on each of a thousand rows): a
/// clone shares it, and two are the same at a glance where they're one.
#[derive(Debug)]
pub struct Shared<T>(pub std::sync::Arc<T>);

impl<T> Clone for Shared<T> {
    fn clone(&self) -> Self {
        Shared(self.0.clone())
    }
}

impl<T: PartialEq> PartialEq for Shared<T> {
    fn eq(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.0, &other.0) || *self.0 == *other.0
    }
}

impl<T> std::ops::Deref for Shared<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.0
    }
}

impl<T> From<T> for Shared<T> {
    fn from(value: T) -> Self {
        Shared(std::sync::Arc::new(value))
    }
}

/// What a change asks of the box (or, for the theme, of this window).
#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    /// Anonymous usage on or off, for all your computers.
    Analytics(bool),
    /// Sessions working from the Work Queue on or off, for all your computers.
    UseWorkQueue(bool),
    SignIn { side: Side, account: String, name: String, sheet_title: String },
    AddAgent { account: String, name: String, sheet_title: String },
    Install { account: String, name: String },
    UpdateAgent { account: String },
    RenameAgent { account: String, name: String, label: String },
    /// Disconnect, asked first in the box's words where it says to.
    Disconnect { account: String, confirm: Option<Confirm> },
    /// An agent's own sign-in signed out, asked first in the box's words where it says to.
    SignOut { account: String, confirm: Option<Confirm> },
    /// An added account removed, asked first in the box's words where it says to.
    RemoveAgent { account: String, confirm: Option<Confirm> },
    /// A model setting at a path in the engine's settings, from what was read there.
    SetModel { path: &'static [&'static str], model: Option<String>, was: Option<String> },
    SetNotice(Notice, bool),
    /// Sessions archived by themselves after this many days without activity (none: never).
    SetAutoArchiveDays(Option<u32>),
    /// Sessions archived by themselves once their pull request is merged.
    SetAutoArchiveMerged(bool),
    /// One of your own settings changed, kept on this device.
    Yours(crate::yours::Change),
    /// The app's own updates (`crate::updates`).
    Update(UpdateAct),
    /// A row the box describes, changed to `value` from the revision it was read at (`asked`:
    /// its confirm, where it has one, was answered).
    Change { at: At, value: Value, asked: bool },
    /// What a described row offers (`action`: its id), done by the box, asked first where the
    /// box says to.
    Do { at: At, action: String, confirm: Option<Asks>, asked: bool },
    /// A field's text, saved as its row's value (`number`: read as one first).
    Save { at: At, number: bool },
    /// A secret's field shown, to replace the one set (or put away again).
    Filter,
    Folder { at: At, words: kuvo_box::settings_pages::Folder },
    Replacing { row: String, on: bool },
    /// Opens the address the box named: a web page, or (from its own computer's box alone) what
    /// only an app on that computer can open.
    Open(String),
    /// Text a box gave to put on the clipboard (`copies`).
    Copy(String),
    /// Remove Kuvo from the computer shown: its sheet, on its page in Computers.
    RemoveKuvo,
    /// Cancel the rented sandbox shown: its Cancel Sandbox, on its page in Computers.
    CancelSandbox,
    /// Opens the page of a flow the box leads (a sign-in) as the box named it, unmarked.
    OpenSignIn(String),
    /// Opens another section of the computer shown.
    Section(String),
    /// Opens an integration's sheet in Marketplace › Integrations, by its id (the Vault's
    /// Integration Tokens are managed there), at one computer's row where it names one.
    Integration { id: String, computer: Option<String> },
    /// Opens or closes what a row keeps folded (a meter's breakdown, a folded list), by its key.
    Expand(String),
    /// Shows only a list's items under one of its filters (by the list's key; `all`: every one).
    Narrow { key: String, filter: String },
    /// One of this app's own sheets a row offers, by its name (the Vault's import, backup and
    /// restore), for the computer shown.
    Sheet(String),
    /// Goes to a place in Settings (`mod.rs`, its keys): another section, or the other side.
    Go(String),
    /// COMPAT(2027-03-11): what the user's betas kept or wrote, read so updating from one loses nothing.
    /// Bringing Kuvo 0.7's saved sign-ins over, on the Vault of the Mac that has them.
    OldSignIns(super::old_sign_ins::OldSignIns),
    /// What a described row offers that asks for values first: its form, as a sheet.
    Form { at: At, action: String, form: Shared<Form> },
    /// A flow's pasted address, sent with the action that takes it (`code`'s).
    Code { at: At, action: String },
    /// What the box offered beside the coding agents' state (Try Again), then the page read again.
    TakeAction(Offered),
    /// A search's result picked: its place, and the row it's at there (by key).
    Found { place: String, row: Option<String> },
}

impl Act {
    /// It changes the computer shown, through its box (rather than reading, copying, opening, or
    /// changing what's this app's own or the same on all your computers).
    pub fn changes_computer(&self) -> bool {
        matches!(
            self,
            Act::SignIn { .. }
                | Act::AddAgent { .. }
                | Act::Install { .. }
                | Act::UpdateAgent { .. }
                | Act::RenameAgent { .. }
                | Act::Disconnect { .. }
                | Act::SignOut { .. }
                | Act::RemoveAgent { .. }
                | Act::SetModel { .. }
                | Act::SetNotice(..)
                | Act::Change { .. }
                | Act::Do { .. }
                | Act::Save { .. }
                | Act::Folder { .. }
                | Act::Form { .. }
                | Act::Code { .. }
                | Act::TakeAction(_)
                | Act::OldSignIns(_)
                | Act::Sheet(_)
        )
    }
}

/// What Settings › Updates asks of the app's updater.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateAct {
    Check,
    Checks(bool),
    Downloads(bool),
    Betas(bool),
    /// Restarts the app into the version that's ready.
    Restart,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Notice {
    AlmostOut,
    CuttingItClose,
    WillRunOut,
}

/// Where a change to a row the box describes goes: its section, its id, the revision it was read
/// at, and what's asked first. (Only these: a row's choices are never copied into each choice.)
#[derive(Clone, Debug, PartialEq)]
pub struct At {
    pub section: String,
    pub row: String,
    pub revision: String,
    pub title: String,
    pub confirm: Option<Asks>,
    pub confirm_below: Option<kuvo_box::settings_pages::ConfirmBelow>,
    pub unit: Option<kuvo_box::settings_pages::Unit>,
    pub original: Option<Value>,
    pub multiline: bool,
}

impl At {
    pub fn asks_for(&self, value: &Value) -> Option<Asks> {
        self.confirm_below.as_ref().filter(|below| value.as_f64().is_some_and(|number| number < below.value)).map(|below| below.confirm.clone()).or_else(|| self.confirm.clone())
    }

    pub fn below(&self, value: &Value) -> bool {
        self.confirm_below.as_ref().is_some_and(|below| value.as_f64().is_some_and(|value| value < below.value))
    }

    pub fn field_value(&self, text: &str, number: bool) -> Option<Value> {
        if !number { return Some(Value::String(if self.multiline { text.to_owned() } else { text.trim().to_owned() })); }
        if let (Some(unit), Some(original)) = (&self.unit, &self.original)
            && original.as_f64().is_some_and(|value| unit.number(value) == text.trim())
        {
            return Some(original.clone());
        }
        let number = text.trim().parse::<f64>().ok()?;
        serde_json::Number::from_f64(self.unit.as_ref().map_or(number, |unit| (number * unit.factor).round())).map(Value::Number)
    }

    pub fn of(section: &str, row: &Described) -> At {
        At { section: section.to_owned(), row: row.id.clone(), revision: row.revision.clone(), title: row.title.clone(), confirm: row.confirm.clone(), confirm_below: row.confirm_below.clone(), unit: row.unit.clone(), original: row.value.clone(), multiline: row.lines.is_some() }
    }
}

/// A button in a row.
#[derive(Clone, Debug, PartialEq)]
pub struct Push {
    pub label: String,
    /// None: drawn, and not pressed (its row says why).
    pub act: Option<Act>,
    /// It takes something away (the box's `destructive`): drawn red-tinted; what asks first is
    /// its confirmation, whose button is the strong red.
    pub removes: bool,
}

impl Push {
    pub fn new(label: impl Into<String>, act: Act) -> Push {
        Push { label: label.into(), act: Some(act), removes: false }
    }

    /// Where pressing it leads: a page under this one (›), or somewhere else (↗).
    pub fn leads(&self) -> kuvo_ui::Leads {
        self.act.as_ref().map_or(kuvo_ui::Leads::Here, Act::leads)
    }
}

impl Act {
    /// Where doing it leads: another place in Settings is a page under this one (›); a web page,
    /// another app, Marketplace or a sign-in's page is somewhere else (↗).
    pub fn leads(&self) -> kuvo_ui::Leads {
        match self {
            Act::Section(_) | Act::Go(_) => kuvo_ui::Leads::Opens,
            Act::Open(_) | Act::OpenSignIn(_) | Act::Integration { .. } => kuvo_ui::Leads::Away,
            _ => kuvo_ui::Leads::Here,
        }
    }
}

/// One of a meter's windows, as drawn: its name, what's said of it, its share (0 to 1), how
/// close it is, and when it starts over.
#[derive(Clone, Debug, PartialEq)]
pub struct Meter {
    pub title: String,
    pub said: String,
    pub share: f32,
    pub level: Level,
    pub resets_at: Option<f64>,
    /// When it starts over, in the box's words (drawn instead of `resets_at`).
    pub resets: Option<String>,
}

/// A row's control, on its right.
#[derive(Clone, Debug, PartialEq)]
pub enum Control {
    None,
    /// Plain words (a state that's read, not set here).
    Text(String),
    /// A switch, and what flipping it does (none: it can't be flipped here, or not until another
    /// change in its group is answered).
    Switch { on: bool, act: Option<Act> },
    /// A menu: what it shows now (none: a menu of things to do, under "…"), and its choices
    /// (words, a quieter line, what picking one does, or none where it can't be picked from here,
    /// and whether it's it).
    /// Each choice: its title, a line under it, the mark of the service it's for, what picking it
    /// does, and whether it's the one picked.
    Menu { shown: Option<String>, choices: Vec<(String, Option<String>, Option<String>, Option<Act>, bool)> },
    /// A model, from the model picker (the engine's models, which the engine's settings name as
    /// `provider/model`): what's shown, the model now, what leaving it unset means, and where it's
    /// set.
    Model { shown: String, current: Option<kuvo_box::typed::ModelRef>, unset: String, path: &'static [&'static str], was: Option<String>, levels: Option<Levels> },
    /// A choice among models the box describes (`settings.tabs`), from the model picker: what's
    /// shown (the box's words), its choices, the one chosen, and where a pick goes.
    ModelChoice { shown: String, choices: Vec<kuvo_box::settings_pages::Choice>, chosen: String, at: At },
    /// Buttons, in order.
    Buttons(Vec<Push>),
    /// A field (kept by the view under the row's key), saved as Return is pressed or it's left
    /// (`save`), never with a button of its own; in it, where the row has them, a folder to
    /// choose (`browse`) and common values to pick (`picks`); a change on its way (`busy`) is a
    /// spinner in it, the field kept; and buttons beside it (`more`: a secret's Cancel).
    Field { unit: Option<String>, lines: Option<(usize, usize)>, masked: bool, value: String, placeholder: String, revision: String, save: Act, more: Vec<Push>, browse: Option<Act>, picks: Vec<Push>, busy: Option<String> },
    /// A theme for light or for dark, from Kuvo's own: the name of the one picked, and each one's
    /// id and name, whether it's it, and what picking it does. Pointing at one (or moving to it
    /// with the keys) tries it in every window; closing the menu without picking puts back the
    /// one picked.
    Themes { shown: String, choices: Vec<(&'static str, &'static str, bool, Act)> },
    /// A short choice of two or three, side by side: each one's words, what picking it does
    /// (none where it can't be picked from here), and whether it's it.
    Segments(Vec<(String, Option<Act>, bool)>),
    /// A whole by its parts, as one bar with a legend: the row's actions (Refresh) over it, a
    /// change on its way, and whether its breakdown is open (`open`, toggled by `expand`).
    Parts { parts: Vec<Part>, actions: Vec<Push>, busy: Option<String>, open: bool, expand: Act },
    /// It opens something: a section, a page.
    Opens(Act),
    /// Buttons, some opening a menu of what they offer (Add…'s kinds), each as the box styles it.
    Steps(Vec<Step>),
    /// A folded list's line: open or not, and what opens or folds it.
    Fold { open: bool, act: Act },
    /// A change on its way.
    Busy(String),
    /// Windows of use, each with its share and when it starts over.
    Windows(Vec<Meter>),
    /// A thing in a list: what it offers now (buttons), what asks first (a "…" menu), and its
    /// switch, last, at the edge.
    Thing { buttons: Vec<Push>, menu: Vec<Push>, switch: Option<(bool, Option<Act>)>, busy: Option<String> },
}

/// How hard a setting's model thinks, as its box gives the levels (New Sessions' Thinking): each
/// one's id and name, the one it holds, and where a pick goes.
#[derive(Clone, Debug, PartialEq)]
pub struct Levels {
    pub choices: Vec<(String, String)>,
    pub held: Option<String>,
    pub at: At,
}

/// A button that may open a menu (its picks) instead of doing one thing, and how it looks.
#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub label: String,
    pub style: Style,
    /// None, with no picks: drawn, and not pressed.
    pub act: Option<Act>,
    pub picks: Vec<MenuPick>,
}

/// How a step's button looks: as the rest, the one to press, or quiet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Style {
    #[default]
    Normal,
    Primary,
    Quiet,
    /// It takes something away: red-tinted.
    Removal,
}

/// One of a step's menu: its words, its icon, what picking it does (none: it can't be picked
/// here), and whether a line sets it apart above it.
#[derive(Clone, Debug, PartialEq)]
pub struct MenuPick {
    pub label: String,
    pub icon: Option<IconName>,
    pub act: Option<Act>,
    pub divider: bool,
}

/// A list's filter, drawn as a chip: its words, whether it's on, and what picking it does.
#[derive(Clone, Debug, PartialEq)]
pub struct Chip {
    pub label: String,
    pub on: bool,
    pub act: Act,
}

/// One part of a whole, as drawn: its name, its words, its share of the whole (0 to 1), and what
/// it's made of (each one's name and words).
#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    pub title: String,
    pub words: String,
    pub share: f32,
    pub parts: Vec<(String, String)>,
}

/// Where a row's control goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Layout {
    /// Its name and line on the left, the control on the right, in its group's card.
    #[default]
    Beside,
    /// On the page itself, full width, no card: a group's one multi-line field (under the group's
    /// title and words), or a whole by its parts.
    Bare,
    /// The group's own heading: its title, a count beside it, its control (Add…) at the end.
    Heading,
    /// Over its card, not in it: a list's filters, then its search.
    Above,
    /// A card of its own with words, its buttons under them (a list with nothing in it yet).
    Alone,
}

/// A flow the box leads for a row, as drawn under it.
#[derive(Clone, Debug, PartialEq)]
pub struct FlowDrawn {
    pub state: FlowState,
    pub title: String,
    pub line: String,
    pub buttons: Vec<Push>,
    /// Where an address is pasted back: its placeholder, and what sends it.
    pub code: Option<(String, String, Act)>,
}

/// How a row's line reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Quiet,
    Warning,
}

/// What a row shows before its name.
#[derive(Clone, Debug, PartialEq)]
pub enum Leading {
    None,
    /// A service's mark, by the box's service id.
    Mark(String),
    /// The name's first letter, in a round tile.
    Initial(String),
    /// A picture the box keeps (an integration's), by its route; its name's first letter until
    /// it's read, or where there's none.
    Logo { route: String, name: String },
    /// What kind of thing it is, as an icon in a tile.
    Icon(IconName),
    /// A bot, by its face.
    Face { bot: String, look: kuvo_box::areas::Look },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    /// Its debug selector, unique on the page.
    pub key: String,
    pub leading: Leading,
    pub title: String,
    pub detail: String,
    pub tone: Tone,
    /// Why it can't be changed from here, in the box's words.
    pub why: Option<String>,
    pub control: Control,
    /// How it stands, beside its name.
    pub badge: Option<(String, BadgeTone)>,
    /// One more line under it, set apart.
    pub notice: Option<(String, Tone)>,
    pub flow: Option<FlowDrawn>,
    pub layout: Layout,
    /// Words before its control (an `actions` row's size), quieter.
    pub aside: Option<String>,
    /// Quiet words before its control, each apart: only what isn't as usual.
    pub tags: Vec<String>,
    /// A list's filters, before its search (drawn over its card).
    pub chips: Vec<Chip>,
}

impl Row {
    pub fn new(key: impl Into<String>, title: impl Into<String>, detail: impl Into<String>, control: Control) -> Row {
        Row { key: key.into(), leading: Leading::None, title: title.into(), detail: detail.into(), tone: Tone::Quiet, why: None, control, badge: None, notice: None, flow: None, layout: Layout::Beside, aside: None, tags: Vec::new(), chips: Vec::new() }
    }

    pub(super) fn leading(mut self, leading: Leading) -> Row {
        self.leading = leading;
        self
    }

    pub fn warning(mut self, warning: bool) -> Row {
        if warning {
            self.tone = Tone::Warning;
        }
        self
    }

    /// Whether `query` (lowercase) is in its name or its line.
    pub fn matches(&self, query: &str) -> bool {
        let contains = |words: &str| words.to_lowercase().contains(query);
        contains(&self.title) || contains(&self.detail) || self.why.as_deref().is_some_and(contains)
    }

    pub fn why(mut self, why: Option<String>) -> Row {
        self.why = why;
        self
    }

    /// Its controls that change the computer shown, off, quietly (that computer is offline, as
    /// its page's line says, #994): reading, copying and opening stay.
    pub fn without_changes(mut self) -> Row {
        fn off(act: &mut Option<Act>) {
            if act.as_ref().is_some_and(Act::changes_computer) {
                *act = None;
            }
        }
        fn pushes(pushes: &mut [Push]) {
            pushes.iter_mut().for_each(|push| off(&mut push.act));
        }
        self.control = match self.control {
            Control::Switch { on, mut act } => {
                off(&mut act);
                Control::Switch { on, act }
            }
            Control::Menu { shown, mut choices } => {
                choices.iter_mut().for_each(|choice| off(&mut choice.3));
                Control::Menu { shown, choices }
            }
            Control::Model { shown, .. } | Control::ModelChoice { shown, .. } => Control::Text(shown),
            Control::Buttons(mut buttons) => {
                pushes(&mut buttons);
                Control::Buttons(buttons)
            }
            Control::Field { save, value, masked, .. } if save.changes_computer() => Control::Text(if masked { String::new() } else { value }),
            Control::Segments(mut choices) => {
                choices.iter_mut().for_each(|choice| off(&mut choice.1));
                Control::Segments(choices)
            }
            Control::Parts { parts, mut actions, busy, open, expand } => {
                pushes(&mut actions);
                Control::Parts { parts, actions, busy, open, expand }
            }
            Control::Opens(act) if act.changes_computer() => Control::None,
            Control::Steps(mut steps) => {
                for step in &mut steps {
                    off(&mut step.act);
                    step.picks.iter_mut().for_each(|pick| off(&mut pick.act));
                }
                Control::Steps(steps)
            }
            Control::Thing { mut buttons, mut menu, switch, busy } => {
                pushes(&mut buttons);
                pushes(&mut menu);
                let switch = switch.map(|(on, mut act)| {
                    off(&mut act);
                    (on, act)
                });
                Control::Thing { buttons, menu, switch, busy }
            }
            other => other,
        };
        if let Some(flow) = &mut self.flow {
            pushes(&mut flow.buttons);
            if flow.code.as_ref().is_some_and(|(_, _, act)| act.changes_computer()) {
                flow.code = None;
            }
        }
        self
    }

    /// It has a control that changes its computer, drawn on.
    pub fn changes(&self) -> bool {
        let on = |act: &Option<Act>| act.as_ref().is_some_and(Act::changes_computer);
        let any = |pushes: &[Push]| pushes.iter().any(|push| on(&push.act));
        let control = match &self.control {
            Control::Switch { act, .. } => on(act),
            Control::Menu { choices, .. } => choices.iter().any(|choice| on(&choice.3)),
            Control::Model { .. } | Control::ModelChoice { .. } => true,
            Control::Buttons(buttons) => any(buttons),
            Control::Field { save, .. } => save.changes_computer(),
            Control::Segments(choices) => choices.iter().any(|choice| on(&choice.1)),
            Control::Parts { actions, .. } => any(actions),
            Control::Opens(act) => act.changes_computer(),
            Control::Steps(steps) => steps.iter().any(|step| on(&step.act) || step.picks.iter().any(|pick| on(&pick.act))),
            Control::Thing { buttons, menu, switch, .. } => any(buttons) || any(menu) || switch.as_ref().is_some_and(|(_, act)| on(act)),
            _ => false,
        };
        control || self.flow.as_ref().is_some_and(|flow| any(&flow.buttons) || flow.code.is_some())
    }
}

/// A page's piece: a group of rows in one card, or a line of its own.
#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    /// A quiet label over a card (with words under it, where there are any), and the card's rows.
    Group(String, String, Vec<Row>),
    /// Keyboard's shortcuts: a card for each group, on the page itself.
    Keys(Vec<super::keyboard::KeyGroup>),
    /// A quiet line on the page: loading, a reason, what isn't here yet.
    Note { key: String, words: String, busy: bool, warning: bool },
}

pub fn note(key: &str, words: impl Into<String>, busy: bool) -> Block {
    Block::Note { key: key.into(), words: words.into(), busy, warning: false }
}

/// Everything one of this app's own pages is drawn from, as read from the box.
pub struct Facts<'a> {
    pub accounts: &'a Reading<Accounts>,
    pub usage_agents: Option<&'a Refusal>,
    pub update_progress_unavailable: bool,
    pub config: &'a Reading<Config>,
    pub offered: &'a Reading<OfferedModels>,
    pub usage: &'a Reading<UsageSettings>,
    /// The computer's New Sessions as its box describes them (their Thinking is the model's).
    pub new_sessions: Option<&'a kuvo_box::settings_pages::Page>,
    /// Rows with a change on its way, by key, and what they say meanwhile.
    pub busy: &'a [(String, String)],
    /// The computer's name.
    pub this_box: &'a str,
    /// Whether the box is on the computer this app runs on.
    pub here: bool,
}

impl Facts<'_> {
    fn busy(&self, key: &str) -> Option<Control> {
        self.busy.iter().find(|(busy, _)| busy == key).map(|(_, words)| Control::Busy(words.clone()))
    }

    /// Whether a change to a row whose key starts with `group` is under way.
    fn group_busy(&self, group: &str) -> bool {
        self.busy.iter().any(|(busy, _)| busy.starts_with(group))
    }
}

/// A reading's state as a note: loading, or why it couldn't be read.
fn unread<T>(reading: &Reading<T>, key: &str, what: &str) -> Option<Block> {
    match reading {
        Reading::NotYet => Some(note(key, format!("Reading {what}…"), true)),
        Reading::Failed(why) => Some(note(key, format!("{} couldn’t be read: {why}", capitalized(what)), false)),
        Reading::Ready(_) => None,
    }
}

fn capitalized(words: &str) -> String {
    let mut chars = words.chars();
    chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

/// What your own settings' pages are drawn from: your settings now, and what this device has.
pub struct YoursFacts<'a> {
    pub yours: &'a crate::yours::Yours,
    /// The anonymous usage switch, as the window's computer has it.
    pub analytics: &'a Reading<kuvo_box::settings::Analytics>,
    /// The Work Queue's choices, as the window's computer has them.
    pub queue_preferences: &'a Reading<kuvo_box::work_queue::QueuePreferences>,
    /// The sessions' archive choices, as the window's computer has them.
    pub archive: &'a Reading<UsageSettings>,
    /// Rows with a change on its way, by key.
    pub busy: &'a [(String, String)],
    /// The editors on this Mac General offers.
    pub editors: &'a [crate::yours::editors::Editor],
    pub shortcuts: &'a [super::shortcuts::Shortcut],
    pub shortcut_filter: &'a str,
    /// Why the last change couldn't be kept, where it couldn't.
    pub problem: Option<&'a str>,
    /// Where System Settings shows this app's notifications.
    pub notification_settings: Option<&'a str>,
    /// How the app stands with updating itself (none: this app has no updater, as in tests that
    /// set none). Sparkle keeps these settings itself, so they aren't in `yours`.
    pub updates: Option<&'a UpdateFacts>,
    pub now: f64,
}

/// A switch of your own settings: on, and the change flipping it makes.
fn yours_switch(on: bool, change: fn(bool) -> crate::yours::Change) -> Control {
    Control::Switch { on, act: Some(Act::Yours(change(!on))) }
}

/// One of your own settings' pages, as blocks.
pub fn yours(section: &str, facts: &YoursFacts) -> Vec<Block> {
    use crate::yours::Change;
    let mut blocks = match section {
        "general" => {
            let picked = facts.yours.general.editor.as_deref().and_then(|id| facts.editors.iter().find(|editor| editor.id == id));
            let default = "Default text editor";
            let mut choices = vec![(default.to_owned(), None, None, Some(Act::Yours(Change::Editor(None))), picked.is_none())];
            choices.extend(facts.editors.iter().map(|editor| (editor.name.clone(), None, None, Some(Act::Yours(Change::Editor(Some(editor.id.clone())))), picked == Some(editor))));
            let editor = Row::new("row-editor", "Open code and text in", format!("From Files, for a file on {}.", crate::launch::in_words(crate::launch::HERE)), Control::Menu { shown: Some(picked.map_or(default, |editor| &editor.name).to_owned()), choices });
            use crate::yours::PanelStart;
            let start = facts.yours.panel.starts_with;
            let panel = Row::new(
                "row-panel-start", "Side panel starts with", "When the side panel opens.",
                Control::Menu {
                    shown: Some(start.title().into()),
                    choices: PanelStart::ALL.iter().map(|each| (each.title().into(), None, None, Some(Act::Yours(Change::PanelStart(*each))), *each == start)).collect(),
                },
            );
            use crate::yours::SendWith;
            let key = facts.yours.general.send_with;
            let send = Row::new(
                "row-send-with", "Send with", if cfg!(target_os = "macos") { "The other one adds a line. ⇧Return adds one too." } else { "The other one adds a line. Shift+Enter adds one too." },
                Control::Menu { shown: Some(key.title().into()), choices: SendWith::ALL.iter().map(|each| (each.title().into(), None, None, Some(Act::Yours(Change::SendWith(*each))), *each == key)).collect() },
            );
            vec![Block::Group("Writing".into(), String::new(), vec![send]), Block::Group("Opening".into(), String::new(), vec![editor, panel])]
        }
        "appearance" => {
            use crate::yours::{TextSize, Theme};
            let now = &facts.yours.appearance;
            let picked = now.theme.unwrap_or(Theme::System);
            let modes = [(Theme::Light, "Light"), (Theme::Dark, "Dark"), (Theme::System, "Follow System")];
            let theme = Row::new(
                "row-theme",
                "Light or dark",
                kuvo_ui::button::keys_said("Follow System turns with the system’s light and dark. ⌘⇧L switches between them.".into()).to_string(),
                Control::Segments(modes.iter().map(|(mode, label)| ((*label).to_owned(), Some(Act::Yours(Change::Theme(*mode))), *mode == picked)).collect()),
            );
            // A theme for each: the one picked shows while the app is light (or dark).
            let themes = |appearance: kuvo_ui::Appearance| {
                let picked = now.picks().theme_for(appearance);
                let picked_id = picked.id;
                Control::Themes {
                    shown: picked.name.to_owned(),
                    choices: kuvo_ui::theme::of_appearance(appearance).map(|theme| (theme.id, theme.name, theme.id == picked_id, Act::Yours(Change::ThemeFor(appearance, theme.id.to_owned())))).collect(),
                }
            };
            let light = Row::new("row-light-theme", "Light theme", "Point at one to try it.", themes(kuvo_ui::Appearance::Light));
            let dark = Row::new("row-dark-theme", "Dark theme", "", themes(kuvo_ui::Appearance::Dark));
            let size = Row::new(
                "row-text-size",
                "Text size",
                "",
                Control::Menu {
                    shown: Some(now.text_size.ui().label().to_owned()),
                    choices: TextSize::ALL.iter().map(|size| (size.ui().label().to_owned(), None, None, Some(Act::Yours(Change::TextSize(*size))), *size == now.text_size)).collect(),
                },
            );
            // The rail's areas, each shown or hidden (a hidden one still opens from its keys).
            let areas = crate::area::Area::HIDEABLE.iter().map(|area| {
                let on = now.shows_area(area.slug());
                let act = Act::Yours(Change::ShowInSidebar(area.slug().to_owned(), !on));
                // (Each with the icon the rail draws it with, from the same place: #5805.)
                Row::new(format!("row-show-{}", area.slug()), area.name(), "", Control::Switch { on, act: Some(act) }).leading(Leading::Icon(area.icon()))
            }).collect();
            vec![
                Block::Group("Theme".into(), String::new(), vec![theme, light, dark]),
                Block::Group("Text".into(), String::new(), vec![size]),
                Block::Group("Show in Sidebar".into(), "A hidden one still opens from its keyboard shortcut.".into(), areas),
            ]
        }
        "agents" => {
            let mut blocks = work_queue(facts.queue_preferences);
            blocks.extend(auto_archive(facts.archive, facts.busy));
            blocks
        }
        "shortcuts" => shortcuts(facts),
        "updates" => updates(facts),
        "privacy" => {
            let line = "Which parts of Kuvo are used and how often. Never what you write, your files or your names.";
            let usage = match facts.analytics {
                Reading::Ready(analytics) => {
                    let why = match analytics.why.as_deref() {
                        _ if analytics.sending || !analytics.enabled => None,
                        Some("doNotTrack") => Some("Nothing is sent: Do Not Track is set where Kuvo runs."),
                        Some("ci") | Some("development") => Some("Nothing is sent from this build of Kuvo."),
                        _ => None,
                    };
                    Row::new("row-share-usage", "Share anonymous usage", line, Control::Switch { on: analytics.enabled, act: Some(Act::Analytics(!analytics.enabled)) }).why(why.map(str::to_owned))
                }
                Reading::Failed(why) => Row::new("row-share-usage", "Share anonymous usage", line, Control::Switch { on: false, act: None }).why(Some(format!("It couldn’t be read: {why}"))),
                _ => Row::new("row-share-usage", "Share anonymous usage", line, Control::Busy("Reading…".into())),
            };
            let rows = vec![
                usage,
                Row::new("row-privacy-policy", "Privacy", "What Kuvo keeps and shares.", Control::Buttons(vec![Push::new("Read", Act::Open("https://www.kuvo.run/code/docs/privacy/".into()))])),
            ];
            vec![Block::Group("Sharing".into(), String::new(), rows)]
        }
        "notifications" => {
            use crate::yours::Show;
            use kuvo_box::notices::NoticeKind;
            let now = &facts.yours.notifications;
            let kind = |key: &str, title: &str, detail: &str, kind: NoticeKind| {
                let picked = now.show(kind);
                Row::new(key, title, detail, Control::Menu { shown: Some(picked.title().into()), choices: Show::offered(kind).iter().map(|show| (show.title().into(), None, None, Some(Act::Yours(Change::Notify(kind, *show))), *show == picked)).collect() })
            };
            let kinds = vec![
                kind("row-notify-finished", "A session finishes", "Or stops on an error.", NoticeKind::Finished),
                kind("row-notify-needs-you", "A session needs you", "A question, or a permission to give.", NoticeKind::NeedsYou),
                kind("row-notify-bots", "Bots and group chats", "A bot’s report, or news in a group chat.", NoticeKind::Bots),
            ];
            let mut how = vec![
                Row::new("row-notify-in-front", "Notify while Kuvo is in front", "Off: none while you’re using Kuvo.", yours_switch(now.in_front(), Change::InFront)),
                Row::new("row-notify-sound", "Play a sound", "", yours_switch(now.sound, Change::Sound)),
            ];
            // (Only a Mac has a Dock to count on; a system with no notification settings of its
            // own to open has no row for them.)
            if cfg!(target_os = "macos") {
                how.push(Row::new("row-notify-dock", "Count on the Dock icon", "What waits for you.", yours_switch(now.dock, Change::Dock)));
            }
            if let Some(opens) = facts.notification_settings {
                how.push(Row::new("row-notify-system", "System notification settings", "How they look, or to allow them again.", Control::Buttons(vec![Push::new("Open", Act::Open(opens.to_owned()))])));
            }
            vec![Block::Group("Tell me when".into(), "In Kuvo is the bell at the window’s top right.".into(), kinds), Block::Group("How".into(), String::new(), how)]
        }
        _ => Vec::new(),
    };
    if let Some(problem) = facts.problem.filter(|_| !blocks.is_empty()) {
        blocks.push(Block::Note { key: "note-yours-problem".into(), words: format!("Your change couldn’t be kept for next time: {problem}"), busy: false, warning: true });
    }
    blocks
}

/// Whether sessions work from the Work Queue, for all your computers: not there on a computer whose
/// COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
/// Kuvo doesn't say (one from before it kept that), nor while it's read.
fn work_queue(preferences: &Reading<kuvo_box::work_queue::QueuePreferences>) -> Vec<Block> {
    let line = "Sessions work from Work Queue items and keep their status up to date.";
    let row = match preferences {
        Reading::Ready(preferences) => match preferences.use_work_queue {
            Some(on) => Row::new(USE_WORK_QUEUE, "Use the Work Queue", line, Control::Switch { on, act: Some(Act::UseWorkQueue(!on)) }),
            None => return Vec::new(),
        },
        Reading::Failed(why) => Row::new(USE_WORK_QUEUE, "Use the Work Queue", line, Control::Switch { on: false, act: None }).why(Some(format!("It couldn’t be read: {why}"))),
        Reading::NotYet => return Vec::new(),
    };
    vec![Block::Group("Work Queue".into(), String::new(), vec![row])]
}

/// Sessions archived by themselves, for all your computers: after N days without activity, or once
/// their pull request is merged. Never one that's working, asking, queued or pinned. Not drawn
/// until read; why it couldn't be, if it couldn't.
fn auto_archive(archive: &Reading<UsageSettings>, busy: &[(String, String)]) -> Option<Block> {
    let archive = match archive {
        Reading::Ready(archive) => archive,
        Reading::NotYet => return None,
        failed @ Reading::Failed(_) => return unread(failed, "note-auto-archive", "auto-archive"),
    };
    let working = |key: &str| busy.iter().find(|(busy, _)| busy == key).map(|(_, words)| Control::Busy(words.clone()));
    let waiting = busy.iter().any(|(busy, _)| busy.starts_with("auto-archive-"));
    let days = archive.auto_archive_days;
    let day_words = |days: Option<u32>| days.map_or("Off".to_owned(), |days| format!("{days} days"));
    let by_days = Row::new(
        "auto-archive-days",
        "Auto-archive inactive sessions",
        "After this many days without activity. Never a session that’s working, waiting on you or pinned.",
        working("auto-archive-days").unwrap_or(Control::Menu {
            shown: Some(day_words(days)),
            choices: [None, Some(7), Some(14), Some(30), Some(90)]
                .into_iter()
                .map(|choice| (day_words(choice), None, None, (!waiting).then_some(Act::SetAutoArchiveDays(choice)), choice == days))
                .collect(),
        }),
    );
    let merged = archive.auto_archive_merged;
    let by_merge = Row::new(
        "auto-archive-merged",
        "Auto-archive after PR is merged",
        "Once a session’s pull request is merged.",
        working("auto-archive-merged").unwrap_or(Control::Switch { on: merged, act: (!waiting).then_some(Act::SetAutoArchiveMerged(!merged)) }),
    );
    Some(Block::Group("Sessions".into(), "For sessions on every computer. Archived sessions can be restored.".into(), vec![by_days, by_merge]))
}

/// The row of whether sessions work from the Work Queue (Agents).
pub const USE_WORK_QUEUE: &str = "row-use-work-queue";

// MARK: Updates

/// The app's version and its updates: one version, as Kuvo on your computers updates with the app.
fn updates(yours: &YoursFacts) -> Vec<Block> {
    let without = UpdateFacts::without(crate::updates::version(), crate::updates::NOT_THIS_BUILD);
    let facts = yours.updates.unwrap_or(&without);
    let detail = match &facts.can {
        Can::Not(why) => why.clone(),
        Can::Update if facts.ready.is_some() => format!("Kuvo {} is ready. It opens once Kuvo restarts.", facts.ready.as_deref().unwrap_or_default()),
        // (A check, a download, or Sparkle's window waiting on you: its window says which.)
        Can::Update if facts.busy => "An update is under way.".to_owned(),
        // (Sparkle couldn't start: it said why once, in its own window.)
        Can::Update if !facts.can_check => "Kuvo can’t check for updates now.".to_owned(),
        Can::Update => crate::time::last_checked(facts.checked, yours.now),
    };
    let control = if !facts.updates() {
        Control::None
    } else if facts.automatic && facts.ready.is_some() {
        Control::Buttons(vec![Push::new("Restart", Act::Update(UpdateAct::Restart))])
    } else {
        Control::Buttons(vec![Push { label: "Check Now".into(), act: (facts.can_check || facts.busy).then_some(Act::Update(UpdateAct::Check)), removes: false }])
    };
    let mut version = Row::new("row-version", format!("Kuvo {}", facts.version), detail, control);
    if crate::updates::is_beta(&facts.version) {
        version.badge = Some(("Beta".into(), BadgeTone::Quiet));
    }
    version.notice = facts.notice.clone().map(|notice| (notice, Tone::Warning));
    let rows = vec![version];
    let mut blocks = vec![Block::Group("Version".into(), String::new(), rows)];
    if facts.updates() && !facts.automatic {
        let switch = |on: bool, act: fn(bool) -> UpdateAct| Control::Switch { on, act: Some(Act::Update(act(!on))) };
        let mut rows = vec![Row::new("row-update-checks", "Check for updates automatically", "Kuvo looks once a day, and tells you when there’s a new version.", switch(facts.checks, UpdateAct::Checks))];
        if let Some(downloads) = facts.downloads {
            let line = "New versions download in the background and install the next time Kuvo quits.";
            rows.push(if facts.checks {
                Row::new("row-update-downloads", "Download and install automatically", line, switch(downloads, UpdateAct::Downloads))
            } else {
                Row::new("row-update-downloads", "Download and install automatically", line, Control::Switch { on: false, act: None }).why(Some("Turn on automatic checks first.".into()))
            });
        }
        rows.push(Row::new("row-update-betas", "Get beta updates", "Try new features before they’re released. Betas can have bugs.", switch(facts.betas, UpdateAct::Betas)));
        blocks.push(Block::Group("Getting Updates".into(), "Signed updates from Kuvo’s releases.".into(), rows));
    }
    blocks
}

/// One of a computer's pages this app still draws itself, as blocks.
pub fn page(section: &str, facts: &Facts) -> Vec<Block> {
    match section {
        "accounts" => accounts(facts),
        "usage" => usage(facts),
        "models" => models(facts),
        _ => Vec::new(),
    }
}

// MARK: Accounts

/// The control for an account action, if this version of the app understands it.
pub(super) fn act_of(entry: &AccountEntry, action: &Action) -> Option<Act> {
    let (account, name) = (entry.integration.id.clone(), entry.integration.name.clone());
    Some(match action.id.as_str() {
        "addAnother" if entry.side == Side::Agents => Act::AddAgent { account, name, sheet_title: action.sheet_title.clone()? },
        "signIn" | "signInAgain" | "addAnother" => Act::SignIn { side: entry.side, account, name, sheet_title: action.sheet_title.clone()? },
        "install" => Act::Install { account, name },
        "update" => Act::UpdateAgent { account },
        "rename" => Act::RenameAgent { account, name, label: entry.account_label().to_owned() },
        "disconnect" => Act::Disconnect { account, confirm: action.confirm.clone() },
        "signOut" => Act::SignOut { account, confirm: action.confirm.clone() },
        "remove" => Act::RemoveAgent { account, confirm: action.confirm.clone() },
        _ => return None,
    })
}

fn account_row(entry: &AccountEntry, facts: &Facts) -> Row {
    let name = entry.integration.name.clone();
    let key = format!("account-{}", entry.integration.id);
    let update = entry.program_update();
    let version = match &update {
        Some(ProgramUpdate::Updated { version } | ProgramUpdate::Current { version }) => Some(version.as_str()),
        Some(ProgramUpdate::Failed { version, .. }) => version.as_deref().or_else(|| entry.program_version()),
        _ => entry.program_version(),
    };
    let mut detail = entry.line.clone();
    if let Some(version) = version {
        if !detail.is_empty() {
            detail.push_str(" · ");
        }
        detail.push_str(version);
    }
    let updating = matches!(update, Some(ProgramUpdate::Updating));
    let notice = match &update {
        Some(ProgramUpdate::Failed { message, .. }) => Some(format!("Couldn’t update {name}\n{message}")),
        Some(ProgramUpdate::Updating) if facts.update_progress_unavailable => Some("Can’t check update progress".to_owned()),
        _ => None,
    };
    let control = facts.busy(&key).unwrap_or_else(|| {
        let offered: Vec<_> = entry.actions.iter().filter(|action| action.offered(facts.here)).collect();
        let mut others = offered.iter().filter(|action| action.id != "update");
        let more = entry.state == State::SignedIn
            && others.next().is_some_and(|first| first.confirm.is_none() || others.next().is_some());

        let mut buttons = Vec::new();
        let mut menu = Vec::new();
        for action in offered {
            let act = act_of(entry, action);
            let removes = matches!(act, Some(Act::Disconnect { .. } | Act::SignOut { .. } | Act::RemoveAgent { .. }));
            let mut item = Push { label: action.label.clone(), act, removes };
            // (Removing the agent itself is always in its ⋯ menu, never a button beside Sign In.)
            if (more && action.id != "update") || (action.id == "remove" && !entry.added) {
                if item.act.is_some() && (action.confirm.is_some() || action.signs_in() || action.id == "rename") {
                    item.label.push('…');
                }
                menu.push(item);
            } else {
                buttons.push(item);
            }
        }
        let busy = (updating && !facts.update_progress_unavailable).then(|| "Updating…".to_owned());
        if menu.is_empty() && busy.is_none() {
            if buttons.is_empty() { Control::None } else { Control::Buttons(buttons) }
        } else {
            Control::Thing { buttons, menu, switch: None, busy }
        }
    });
    let mut row = Row::new(key, name.clone(), detail, control).leading(mark(entry, name)).warning(entry.state.needs_you());
    row.notice = notice.map(|words| (words, Tone::Warning));
    row
}

/// An account's mark: the box's `service`; its name's first letter where the box names none.
fn mark(entry: &AccountEntry, name: String) -> Leading {
    entry.service.clone().map_or(Leading::Initial(name), Leading::Mark)
}

fn accounts(facts: &Facts) -> Vec<Block> {
    if let Some(note) = unread(facts.accounts, "note-accounts", "accounts") {
        return vec![note];
    }
    let Reading::Ready(accounts) = facts.accounts else { return Vec::new() };
    // One list, as the box orders it: each coding agent, its accounts right under it.
    let mut blocks = Vec::new();
    let rows: Vec<Row> = accounts.agents.iter().filter(|entry| !entry.removed).map(|entry| account_row(entry, facts)).collect();
    // Those removed from the computer, apart, to add back.
    let removed: Vec<Row> = accounts.agents.iter().filter(|entry| entry.removed).map(|entry| account_row(entry, facts)).collect();
    if let Some(state) = &accounts.agents_down {
        blocks.push(agents_state("Coding Agents", state, facts));
        // (Those the box still lists under its state: accounts that need no agent running.)
        if !rows.is_empty() {
            blocks.push(Block::Group(String::new(), String::new(), rows));
        }
    } else if !rows.is_empty() {
        blocks.push(Block::Group("Coding Agents".into(), String::new(), rows));
    }
    if !removed.is_empty() {
        blocks.push(Block::Group("Add a Coding Agent".into(), String::new(), removed));
    }
    // Those that are no coding agent's, as the box lists them apart.
    let apart: Vec<Row> = accounts.engine.iter().map(|entry| account_row(entry, facts)).collect();
    if !apart.is_empty() {
        blocks.push(Block::Group("Plans and Providers".into(), String::new(), apart));
    }
    // (The box's sentence says whose engine, and why: alone.)
    if let Some(why) = &accounts.engine_down {
        blocks.push(note("note-engine-down", why.message.clone(), false));
    }
    blocks
}

/// The key of the coding agents' state on a page (its row, and the busy Try Again).
pub const AGENTS_DOWN: &str = "agents-down";

/// The coding agents' state, as the box says it (PROTOCOL.md, "The coding agents' state"), in
/// place of what needs them: restarting, its sentence as a quiet line (what was read stays, and
/// it's read again); down, its sentence alone in a card under `label`, with the box's Try Again
/// where it offers one. Never words of this app's in front of it.
fn agents_state(label: &str, state: &Refusal, facts: &Facts) -> Block {
    if state.agents_restarting() {
        return note("note-agents-restarting", state.message.clone(), false);
    }
    let control = facts.busy(AGENTS_DOWN).unwrap_or_else(|| state.action.clone().map_or(Control::None, |action| Control::Buttons(vec![Push::new(action.label.clone(), Act::TakeAction(action))])));
    Block::Group(label.into(), String::new(), vec![Row::new(AGENTS_DOWN, "", state.message.clone(), control).warning(true)])
}

// MARK: Usage

fn usage(facts: &Facts) -> Vec<Block> {
    let mut blocks = Vec::new();
    let agents = facts.usage_agents;
    if let Some(state) = agents {
        blocks.push(agents_state("Notices", state, facts));
    }
    match facts.usage {
        Reading::Ready(usage) => {
            let notices = usage.notices;
            let row = |key: &str, title: &str, detail: &str, on: bool, act: fn(bool) -> Act| {
                // (Each is sent whole, from what the box last said: two at once would undo one.)
                Row::new(key, title, detail, facts.busy(key).unwrap_or(Control::Switch { on, act: (!facts.group_busy("notice-")).then(|| act(!on)) }))
            };
            let rows = vec![
                row("notice-almost-out", "Almost Out", "When a limit drops below 10% left.", notices.under_ten_percent, |on| Act::SetNotice(Notice::AlmostOut, on)),
                row("notice-close", "Cutting It Close", "When a limit is on pace to end with little left.", notices.healthy_to_close, |on| Act::SetNotice(Notice::CuttingItClose, on)),
                row("notice-run-out", "Will Run Out", "When a limit is on pace to run out before it starts over.", notices.close_to_running_out, |on| Act::SetNotice(Notice::WillRunOut, on)),
            ];
            blocks.push(Block::Group("Notices".into(), format!("Sent by {}, to every app that connects to it.", facts.this_box), rows));
            for (ix, unavailable) in usage.unavailable.iter().enumerate() {
                blocks.push(note(&format!("note-unavailable-{ix}"), unavailable.message.clone(), false));
            }
        }
        // (Not read for the coding agents' state, said once above.)
        Reading::Failed(_) if agents.is_some() => {}
        // (A failure, said as Settings says every one: a warning.)
        Reading::Failed(_) => blocks.push(Block::Note { key: "note-usage-settings".into(), words: "Couldn’t load usage notices.".into(), busy: false, warning: true }),
        Reading::NotYet => blocks.push(note("note-usage-settings", "Reading usage notices…", true)),
    }
    blocks
}

// MARK: Models

/// A model setting: where it is, its name and line, and what none means.
const MODEL_SETTINGS: &[(&[&str], &str, &str, &str)] = &[
    (&["model"], "Model for new sessions", "New sessions use the model you picked last; this one is for when there’s none.", "The engine’s choice"),
    (&["agents", "title", "model"], "Model for session titles", "A small, fast model is enough for titles.", "The session’s model"),
    (&["subagent_model"], "Subagents use", "For the parts of a task an agent hands off, in every session here.", "Same as the conversation"),
];

fn models(facts: &Facts) -> Vec<Block> {
    if let Some(note) = unread(facts.config, "note-config", "this computer’s settings") {
        return vec![note];
    }
    let Reading::Ready(config) = facts.config else { return Vec::new() };
    // The engine's settings name an engine model as `provider/model`: its models offered are the
    // ones these can be.
    let offered: Vec<(String, String)> = match facts.offered {
        Reading::Ready(offered) => offered.models.iter().map(|model| (format!("{}/{}", model.provider_id, model.id), model.name.clone())).collect(),
        _ => Vec::new(),
    };
    let ready = matches!(facts.offered, Reading::Ready(_));
    let rows = MODEL_SETTINGS
        .iter()
        .enumerate()
        .map(|(ix, (path, title, detail, none))| {
            let key = format!("model-{ix}");
            let now = config.model_at(path);
            // How hard the model for new sessions thinks: New Sessions' Thinking, as the box offers
            // its levels for it (#5208).
            let levels = (*path == ["model"]).then(|| facts.new_sessions.and_then(|page| page.row("thinking"))).flatten().map(|row| Levels {
                choices: row.choices.iter().map(|choice| (choice.id.clone(), choice.title.clone())).collect(),
                held: row.words().map(str::to_owned),
                at: At::of("new-sessions", row),
            });
            let control = facts.busy(&key).unwrap_or_else(|| {
                let shown = now.as_ref().map(|now| offered.iter().find(|(id, _)| id == now).map_or_else(|| now.clone(), |(_, name)| name.clone())).unwrap_or_else(|| (*none).to_owned());
                // (The level beside it, where one is picked.)
                let level = levels.as_ref().filter(|levels| levels.choices.first().map(|(id, _)| id) != levels.held.as_ref()).and_then(|levels| levels.choices.iter().find(|(id, _)| Some(id) == levels.held.as_ref())).map(|(_, title)| title.clone());
                let shown = match level.filter(|_| now.is_some()) { Some(level) => format!("{shown} · {level}"), None => shown };
                if !ready {
                    // (The models not read yet, or not readable: only leaving it to the engine.)
                    return Control::Menu { shown: Some(shown), choices: vec![((*none).to_owned(), None, None, Some(Act::SetModel { path, model: None, was: now.clone() }), now.is_none())] };
                }
                let current = now.as_deref().and_then(|now| now.split_once('/')).map(|(provider, id)| kuvo_box::typed::ModelRef { provider_id: provider.to_owned(), id: id.to_owned(), variant: None });
                Control::Model { shown, current, unset: (*none).to_owned(), path, was: now.clone(), levels: levels.clone() }
            });
            Row::new(key, *title, *detail, control)
        })
        .collect();
    let mut blocks = vec![Block::Group("Defaults".into(), String::new(), rows)];
    if let Reading::Failed(why) = facts.offered {
        blocks.push(note("note-offered", format!("The models offered couldn’t be read: {why}"), false));
    }
    blocks
}

#[cfg(test)]
mod storage_unit_tests {
    use super::*;

    #[test]
    fn decimal_default_saved_untouched_keeps_exact_bytes() {
        let row: Described = serde_json::from_value(serde_json::json!({
            "id": "budget", "title": "Budget", "kind": "number", "value": 1073741824,
            "unit": {"name": "GB", "factor": 1000000000, "decimals": 2, "rounding": "nearest"}
        })).unwrap();
        let at = At::of("storage", &row);
        assert_eq!(at.unit.as_ref().unwrap().display(1073741824.0), "1.07 GB");
        assert_eq!(at.field_value("1.07", true), Some(serde_json::json!(1073741824)));
    }
}

#[cfg(test)]
mod work_queue_unit_tests {
    use super::*;

    /// A released box's Work Queue choices say nothing of `useWorkQueue` (it came after): no
    /// switch there; today's box says it, and the switch shows it as the box says.
    #[test]
    fn use_the_work_queue_shows_only_where_the_box_says_it() {
        let said = |answer| Reading::Ready(serde_json::from_value::<kuvo_box::work_queue::QueuePreferences>(answer).unwrap());
        assert!(work_queue(&said(serde_json::json!({ "visible": true }))).is_empty());
        let blocks = work_queue(&said(serde_json::json!({ "visible": true, "useWorkQueue": false })));
        let [Block::Group(_, _, rows)] = blocks.as_slice() else { panic!("one card") };
        assert!(matches!(rows.as_slice(), [row] if row.key == USE_WORK_QUEUE && matches!(row.control, Control::Switch { on: false, .. })));
    }
}

fn shortcuts(facts: &YoursFacts) -> Vec<Block> {
    // The search on the page itself, then the shortcuts in a card for each place they work (the
    // user's pick, #5458).
    let mut search = Row::new("row-shortcut-search", "", "", Control::Field { unit: None, lines: None, masked: false, value: facts.shortcut_filter.into(), placeholder: "Search actions or keys".into(), revision: String::new(), save: Act::Filter, more: vec![], browse: None, picks: vec![], busy: None });
    search.layout = Layout::Bare;
    let query = facts.shortcut_filter.to_lowercase();
    let groups = super::keyboard::groups(facts.shortcuts, &query);
    let mut blocks = vec![Block::Group(String::new(), String::new(), vec![search])];
    blocks.push(if groups.is_empty() { note("shortcuts-empty", if facts.shortcut_filter.is_empty() { "No shortcuts found.".to_owned() } else { format!("No shortcuts match “{}”.", facts.shortcut_filter) }, false) } else { Block::Keys(groups) });
    blocks
}
