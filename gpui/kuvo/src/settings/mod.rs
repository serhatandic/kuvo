//! Settings (the user's pick, 2026-11-29): one sidebar with the search on top, this app's own
//! topics, then your computers by name, each with how it's reached. A computer's page has tabs
//! (`layout`), each drawn from its box's sections; one that's the same on all your computers is
//! drawn on a topic instead, marked so. The search finds on every topic and every computer's tabs,
//! each computer's found by its own box (`search.rs`).
//!
//! A computer's sections are its box's (`kuvo/settings`): each page is drawn from the box's
//! description alone (`described.rs`), every change goes to the box from the row's revision, and
//! what the box answers is what's drawn after. The app decides nothing there but what it draws.
//! Three sections its box doesn't describe yet are still drawn from their own routes (`rows.rs`).
//!
//! A page is drawn this way: its rows worked out once each time what they're drawn from
//! changes (the box's facts, the search, a change on its way), then a virtual list that lays out
//! only the rows on screen. Each group of rows is one card.

pub mod copies;
mod defaults;
mod described;
mod old_sign_ins;
mod plans;
mod plan_notices;
mod projects;
pub mod form;
pub mod keyboard;
pub mod layout;
mod picking;
pub(crate) mod page;
pub(crate) mod rows;
mod search;
pub mod shortcuts;
pub mod sign_in;
mod vault;
pub mod vault_sheets;

use std::{collections::HashMap, time::Duration};

use gpui::{App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable, ListAlignment, ListState, SharedString, Subscription, Task, Window, px};
use kuvo_box::BoxClient;
use kuvo_box::accounts::said;
use kuvo_box::areas::Computer;
use kuvo_box::follow::{Follow, Followed};
use kuvo_box::settings_pages::{Changed, Page, Section};
use kuvo_ui::{ActiveTheme as _, IconName, TextField, TextFieldEvent};
use serde_json::Value;

use crate::areas::Reading;
use crate::new_folder::{MakesFolders, NewFolder};
use crate::updates::Updates;

pub use rows::{Act, At, Block, Control, Leading, Meter, Push, Row, Shared, Tone};
#[cfg(test)]
pub(crate) use rows::own_titles;
pub use old_sign_ins::OldSignIns;
use form::{FormEvent, FormSheet};
use vault_sheets::{VaultSheet, VaultSheetEvent};

/// A read that got no answer from the computer (not one it answered with a no).
fn unanswered(error: &kuvo_box::Error) -> bool {
    match error {
        kuvo_box::Error::NotRunning(_) | kuvo_box::Error::Unreachable(_) => true,
        kuvo_box::Error::Refused(refusal) => matches!(refusal.status, 502 | 503 | 504) && !refusal.about_agents() && !refusal.older_box,
        _ => false,
    }
}

/// What's said when you didn't confirm it was you: nothing was sent.
pub(crate) fn not_confirmed() -> kuvo_box::Error {
    kuvo_box::Error::Refused(kuvo_box::Refusal { status: 403, message: "It wasn’t confirmed, so nothing was done.".into(), title: None, reason: None, field: None, older_box: false, action: None, until: None, retry_after: None })
}

/// The widest a page's cards grow.
pub(crate) const PAGE_WIDTH: f32 = 720.;


/// A place picked in Settings (`record`: by a click, so back and forward go to it), or by the
/// search finding nothing on the page open. `place`: its key ([`yours_key`], [`box_key`]).
pub struct Pick {
    pub place: String,
    pub record: bool,
}

/// A place among your computers was asked for from Settings: Plans (`plans`), a computer's page
/// (`computer:<key>`), or from a computer's Advanced tab Remove Kuvo (`remove:<key>`) or a
/// rented sandbox's Cancel Sandbox (`cancel-sandbox:<key>`).
pub struct ShowInComputers(pub String);

/// Settings' own place for a place in your computers' view: Add a Computer and Plans are pages of
/// your own (`yours/add`, `yours/plans[:<subscription>]`), a computer's page is its Overview. None:
/// not one of those.
pub fn computers_place(key: &str) -> Option<String> {
    match key {
        "add" => Some(yours_key("add")),
        "plans" => Some(yours_key("plans")),
        "this" | "" => Some(box_key("", OVERVIEW)),
        _ if key.starts_with("plans:") => Some(yours_key(key)),
        _ => key.strip_prefix("computer:").map(|computer| box_key(computer, OVERVIEW)),
    }
}

/// A computer's first tab, which is its page.
pub(crate) const OVERVIEW: &str = "overview";

/// An integration's sheet in Marketplace was asked for (a token's row in the Vault,
/// #5638), by its id: integrations are the same on all your computers.
pub struct OpenIntegration {
    pub id: String,
    /// The computer whose sign-in it was asked for (its key): the sheet opens at its row.
    pub computer: Option<String>,
}

/// Help › Keyboard Shortcuts was asked for, with this searched for.
pub struct ShowShortcuts(pub String);

/// The topic with your accounts on all your computers.
pub const ACCOUNTS: &str = "yours/accounts";

/// The topic with your Kuvo Account.
pub(crate) const KUVO_ACCOUNT: &str = "yours/account";

/// The key of one of your own settings' sections.
pub(crate) fn yours_key(id: &str) -> String {
    format!("yours/{id}")
}

/// The key of a section of a computer's settings (`computer`: its key in `kuvo/computers`; empty
/// for the one the window shows).
pub fn box_key(computer: &str, id: &str) -> String {
    format!("box/{computer}/{id}")
}

/// Whose settings a sidebar lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    /// This app's own, on this device.
    Yours,
    /// A computer's, kept by its box.
    Computer,
}

/// How a section is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Drawn {
    /// One of your own: this app's.
    Yours,
    /// From its box's description.
    Described,
    /// A computer's tab: drawn from its sections (`Entry::sections`).
    Tab,
}

/// A section as a sidebar lists it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Entry {
    pub id: String,
    pub title: String,
    pub icon: IconName,
    pub group: String,
    /// What search finds it by: its line and keywords, lowercase.
    pub(crate) words: String,
    pub drawn: Drawn,
    /// A tab's sections, or the shared sections drawn on a topic (`layout`), each as it's drawn.
    pub sections: Vec<Entry>,
}

impl Entry {
    fn of(listed: &rows::Listed, drawn: Drawn) -> Entry {
        Entry { id: listed.id.into(), title: listed.title.into(), icon: listed.icon, group: listed.group.into(), words: listed.keywords.into(), drawn, sections: Vec::new() }
    }

}

/// How the computer whose settings are shown stands with this app.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Standing {
    Reached,
    /// It can't be reached now, or from this app yet: a title and a line saying so; `away`: it's
    /// away or being reached, so what was read from it before is still shown (#994).
    Not { title: String, words: String, away: bool },
    /// Which computers there are isn't read yet: what's said while it is.
    Reading(String),
}

struct Draft {
    tab: String,
    row: Option<String>,
    act: Act,
}

impl Draft {
    /// Show the proposed value separately from what the computer has confirmed.
    fn draw(&self, mut row: Row, line: &crate::stale::Line, retrying: bool) -> Row {
        if let Act::Change { value, at, .. } = &self.act {
            let proposed = match (&row.control, value) {
                // Only an explicitly visible text field may echo input. A secret
                // can be back to its Replace button when returning to the tab.
                (Control::Field { masked: false, .. }, Value::String(text)) => Some(text.clone()),
                (_, Value::Bool(on)) => Some(if *on { "On" } else { "Off" }.to_owned()),
                (Control::Menu { choices, .. }, _) => choices.iter().find_map(|(title, _, _, act, _)| (act.as_ref() == Some(&self.act)).then(|| title.clone())),
                (Control::Segments(choices), _) => choices.iter().find_map(|(title, act, _)| (act.as_ref() == Some(&self.act)).then(|| title.clone())),
                (Control::Options(picks), Value::String(id)) => picks.iter().find(|pick| pick.id == *id).map(|pick| pick.title.clone()),
                (Control::ModelChoice { choices, .. }, Value::String(id)) => choices.iter().find(|choice| choice.id == *id).map(|choice| choice.title.clone()),
                (_, Value::Number(n)) => Some(at.unit.as_ref().zip(n.as_f64()).map_or_else(|| n.to_string(), |(unit, n)| unit.display(n))),
                _ => None,
            };
            if let Some(value) = proposed {
                row.detail = format!("Pending change to {value}");
            }
        }
        // (Options stay where they are: what was picked is said under them.)
        if matches!(row.control, Control::Options(_)) {
            row.detail = if retrying { line.retrying.clone().unwrap_or_else(|| line.words.clone()) } else { format!("{}. Not saved", row.detail) };
            return row.without_changes();
        }
        row.control = if retrying {
            Control::Busy(line.retrying.clone().unwrap_or_else(|| line.words.clone()))
        } else {
            Control::Text("Not saved".into())
        };
        row
    }
}

/// The row Accounts is asked to show from elsewhere: an account's on one of your computers, by its
/// key (empty: the window's computer; no account: the first there).
struct AskedOfAccounts {
    account: String,
    computer: String,
}

/// What a confirm asks before it does it.
#[derive(Clone, Debug, PartialEq)]
struct Confirm {
    title: String,
    body: String,
    button: String,
    act: Act,
    /// What goes ahead destroys nothing (its button isn't red).
    calm: bool,
}

/// The Settings area: its sidebars and its pages.
pub struct SettingsView {
    projects: projects::Permissions,
    /// Your computers' view: a computer's Overview is its page, and Add a Computer and Plans are
    /// pages of your own.
    computers_page: Option<Entity<crate::computers::ComputersView>>,
    /// Whether the page was last worked out while your computers couldn't be checked.
    drawn_unchecked: (bool, bool),
    _computers_page_observed: Option<Subscription>,
    /// Settings › Account (#5112), drawn from the setup's account.
    account: Option<Entity<crate::plans::account::AccountView>>,
    _subscriptions_account: Option<gpui::Subscription>,
    /// The window's box: your computers are its list, and other boxes are reached from it.
    home: BoxClient,
    live: bool,
    side: Side,
    /// The section open on each side.
    yours: String,
    section: String,
    /// The computer whose settings are shown, by its key; none: the window's.
    computer: Option<String>,
    computers: Reading<Vec<Computer>>,
    /// Its box, where this app reaches it.
    client: Option<BoxClient>,
    standing: Standing,
    /// The box's own sections, and each page read so far.
    sections: Reading<Vec<Section>>,
    /// They're being asked for now.
    reading_sections: bool,
    pages: HashMap<String, Reading<Page>>,
    /// The tabs read whole from the computer shown, by id: each shown as it was read, never half.
    tabs_read: std::collections::HashSet<String>,
    /// Only the current Overview read can put a permission warning above the cached page.
    /// The tab open that hasn't been read yet, and how its wait stands.
    tab_wait: Option<(String, Waiting)>,
    refresh_after_write: bool,
    /// The tab open, followed while it's shown (where the box streams).
    tab_follow: Option<(String, Follow<Followed<kuvo_box::settings_pages::Tab>>)>,
    /// Rows whose change was answered, busy until the whole tab is read again.
    awaiting_tab: Vec<String>,
    /// How what's shown of another computer stands while it isn't answering (#994): when it was
    /// read, the box's quiet line, Try Again.
    fresh: crate::stale::Fresh,
    /// Since when a read of the computer shown has been on its way, with no answer yet, and the
    /// reads on their way (by name).
    waiting_since: Option<std::time::Instant>,
    pending: std::collections::HashSet<String>,
    /// Try Again asked the window's box to reach the computer shown again: whether it's been listed
    /// as being reached since (it's tried once it's listed away again).
    reaching: Option<bool>,
    /// The control the user changed while its computer was asleep. Keep the exact
    /// input (including the revision) separate from each computer's last answer.
    drafts: HashMap<String, Draft>,
    /// What was typed in a field of several lines and isn't saved, by its row's key: kept until it is,
    /// wherever you go meanwhile.
    unsaved: HashMap<String, Unsaved>,
    /// What makes sure it's you (Touch ID, or the computer's password) before what lets something
    /// use what's yours from now on (`verified`); none where this app can't ask.
    confirm_you: Option<crate::confirm_you::ConfirmYou>,
    /// The theme it's drawn in: the page is built again when the theme changes (System follows the Mac).
    theme: &'static str,
    /// Followed sections of the page open (where the app runs against a box that streams).
    follow: HashMap<String, Follow<Followed<Page>>>,
    search: Entity<TextField>,
    query: String,
    /// What the search found on each of your computers, as each answered.
    searches: search::Searches,
    /// The row a search's result was picked for, scrolled to once its page (the place) is drawn.
    reveal: Option<(String, String)>,
    /// The area is on screen: the tab open is read again while it is.
    visible: bool,
    covered: bool,
    plan_notices: plan_notices::Notices,
    tray: Reading<Option<kuvo_box::settings::Tray>>,
    /// The anonymous usage switch, as the window's computer has it for all yours.
    analytics: Reading<kuvo_box::settings::Analytics>,
    /// What your computers that are away keep for themselves, as the window's computer has it.
    aways: Reading<Page>,
    /// What's kept on this device of the computer shown was looked for since it went away.
    recalled: bool,
    /// Your accounts on all your computers, as the window's own last told them.
    accounts: Reading<Page>,
    /// Rows with a change on its way, and what they say meanwhile.
    busy: Vec<(String, String)>,
    /// Secrets whose field is shown to replace the one set.
    replacing: Vec<String>,
    /// The fields of rows that take typing, by row key, made once and kept; and the revision
    /// each last showed its row's value at.
    fields: HashMap<String, (Entity<TextField>, Option<String>, Subscription)>,
    /// Hearing each of those fields left (it's saved then), by row key.
    blurs: HashMap<String, Subscription>,
    /// The rows whose breakdown is open, by key.
    expanded: Vec<String>,
    /// What a Copy button just put on the clipboard, and which click that was: its button says
    /// Copied for two seconds (as a message's Copy does).
    copied: Option<(String, u64)>,
    /// What the box last refused, until something else is pressed or the page changes: beside the
    /// row it was asked of, or over a page that doesn't show that row.
    problem: Option<Problem>,
    confirm: Option<Confirm>,
    folder_picker: Option<FolderPicker>,
    /// New Folder… open in the folder chooser (drawn only while it's open).
    new_folder: Option<NewFolder>,
    /// The plans on a computer's page, and what's signed in to at its row in Accounts.
    plans: Option<plans::Plans>,
    account_rows: plans::AccountRows,
    /// What was asked of Accounts from elsewhere (Chief's conversation, a plan's circle): done
    /// once it's read, while it's still the page on screen.
    asked_of_accounts: Option<AskedOfAccounts>,
    /// A form the box asked to be filled in, as a sheet, and what it says as it ends.
    form: Option<Entity<FormSheet>>,
    form_events: Option<Subscription>,
    /// The Vault's own sheet open (import, export), and what it says.
    vault_sheet: Option<Entity<VaultSheet>>,
    vault_sheet_events: Option<Subscription>,
    /// The fields an address is pasted back in under a flow, by row key.
    codes: HashMap<String, (Entity<TextField>, Subscription)>,
    /// The confirm asks for the keyboard as it opens (Escape cancels it).
    confirm_focus: FocusHandle,
    focus_confirm: bool,
    /// The list open to pick from, over the page it's from; what stays under it; and whether it's
    /// yet to have the keyboard (Escape goes back).
    picking: Option<picking::Picking>,
    picks_foot: Option<picking::Foot>,
    focus_picks: bool,
    /// The app's updater, and how it stood when last drawn (Updates).
    updates: Option<(Entity<Updates>, crate::updates::Facts)>,
    /// The editors on this Mac General offers (read as Settings opens).
    editors: Vec<crate::yours::editors::Editor>,
    shortcuts: Vec<shortcuts::Shortcut>,
    /// Where the system's settings allow this app's notifications, while they don't.
    notifications_refused: Option<String>,
    /// Your settings as last kept, and why the last change couldn't be, where it couldn't.
    yours_now: (crate::yours::Yours, Option<String>),
    /// The window's computer's name.
    this_box: String,
    now: Option<f64>,
    /// The page as drawn: its blocks, flattened into the list's items.
    items: Vec<Item>,
    /// A computer's page head, where one is shown.
    head: Option<Head>,
    list: ListState,
    focus: FocusHandle,
    tasks: HashMap<String, Task<()>>,
    list_filters: HashMap<String, String>,
    /// Described lists' rows as built, for their search; and which reading of the pages it is.
    lists: std::cell::RefCell<described::ListCache>,
    page_stamp: u64,
    /// Pictures rows are drawn with (an integration's), by their route, and when each was asked
    /// for: none while one is read, or where it couldn't be.
    logos: HashMap<String, (Option<std::sync::Arc<gpui::Image>>, std::time::Instant)>,
    /// COMPAT(2027-03-11): what the user's betas kept or wrote, read so updating from one loses nothing.
    /// Kuvo 0.7's saved sign-ins on this Mac, as the box says they stand; and Why some stayed open.
    old_sign_ins: Option<kuvo_box::vault::SignIns>,
    why_skipped: bool,
    logs: Option<LogPreview>,
    /// Where each page was scrolled to as it was left, by its place: it opens there again.
    scrolled: HashMap<String, gpui::ListOffset>,
    /// Where the page just opened goes back to, once it has the items to be scrolled there.
    scroll_back: Option<gpui::ListOffset>,
    /// Each other computer's settings as they were left (its section, what was read and typed,
    /// the rows open): its own, never another's, and back as it's shown again.
    left: HashMap<String, Left>,
    /// The editors on this Mac are being looked up (once, off the main thread), and its task.
    editors_asked: bool,
    _editors: Option<Task<()>>,
    /// Where its sidebar's sections are scrolled: kept while it's hidden.
    sections_scroll: gpui::ScrollHandle,
    _subscriptions: Vec<Subscription>,
}

/// A computer's settings as they were left, by its key (`""`: the window's own).
struct Left {
    section: String,
    sections: Reading<Vec<Section>>,
    pages: HashMap<String, Reading<Page>>,
    tabs_read: std::collections::HashSet<String>,
    fresh: crate::stale::Fresh,
    fields: HashMap<String, (Entity<TextField>, Option<String>, Subscription)>,
    blurs: HashMap<String, Subscription>,
    expanded: Vec<String>,
    list_filters: HashMap<String, String>,
}

impl MakesFolders for SettingsView {
    fn new_folder(&mut self) -> &mut Option<NewFolder> {
        &mut self.new_folder
    }

    /// Made, the chooser opens it, ready for Choose. Refused, it says why in place.
    fn make_new_folder(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.folder_picker.as_ref().and_then(|picker| picker.folder.as_ref()).map(|folder| folder.path.clone()) else { return };
        let Some(name) = self.new_folder.as_mut().and_then(|new| new.ask(cx)) else { return };
        cx.notify();
        let shown = path.clone();
        self.run("settings-new-folder", move |client| client.make_folder(&path, &name), move |this, made, cx| {
            // (Gone elsewhere meanwhile: nothing to open.)
            if this.folder_picker.as_ref().is_none_or(|picker| picker.path != shown) {
                return;
            }
            match made {
                Ok(path) => this.browse_folder(path, cx),
                Err(error) => {
                    if let Some(new) = this.new_folder.as_mut() {
                        new.refused(said(&error));
                    }
                }
            }
        }, cx);
    }
}

#[derive(Clone)]
struct FolderPicker {
    at: At,
    /// A form's folder field it chooses for, rather than the row's value.
    for_form: Option<String>,
    words: kuvo_box::settings_pages::Folder,
    path: String,
    back: Option<String>,
    folder: Option<kuvo_box::folders::Folder>,
    problem: Option<String>,
}

/// A computer's page head, over its page (it doesn't scroll with it): its name, what it is, and
/// its tabs (each's id and name) with the one open.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Head {
    pub name: String,
    pub tabs: Vec<(String, String)>,
    pub open: String,
    /// The computer isn't answering: the box's quiet line under its name, and whether Try Again is
    /// under way (#994).
    pub line: Option<(crate::stale::Line, bool)>,
    /// A rented sandbox that couldn't be woken: the box's word for trying again, beside how it stands.
    pub retry: Option<String>,
}

/// A tab not read yet: one quiet "Reading…" (kuvo_ui's `LoadingLabel`, which shows nothing for
/// its first moment: most tabs come before it would), then (no answer) Try Again.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Waiting {
    Reading,
    /// No answer past [`UNANSWERED`].
    Unanswered,
    /// The box answered with a no, in its words.
    Failed(String),
}

/// How long a tab waits for its answer before it offers Try Again.
pub const UNANSWERED: Duration = Duration::from_secs(8);

/// The section of updates on all your computers.
const UPDATES: &str = "updates";

/// The task that follows your accounts on all your computers.
const FOLLOW_ACCOUNTS: &str = "follow-accounts";

/// What was refused, and the drawn row it was asked of (none: of nothing the page has a row for).
#[derive(Clone, Debug)]
struct Problem {
    words: String,
    row: Option<String>,
}

impl From<String> for Problem {
    fn from(words: String) -> Self {
        Problem { words, row: None }
    }
}

/// Why what was typed isn't saved.
struct Unsaved {
    words: String,
    /// It was changed somewhere else while you typed: only Save puts yours in its place.
    meanwhile: bool,
}

/// One of the page list's items.
#[derive(Clone, Debug, PartialEq)]
enum Item {
    /// The page's title, with what it offers beside it.
    Title(String, Option<Box<rows::TitleAction>>),
    Group { label: String, words: String, mark: Option<String> },
    Row { row: Box<Row>, first: bool, last: bool },
    Note { key: String, words: String, busy: bool, warning: bool },
    /// What's still being asked while the rest shows.
    Asked { key: String, words: String },
    /// The page of a list to pick from: its way back, its title and line, then each of them.
    PickHead { back: String, title: String, line: String },
    Pick { item: kuvo_box::settings_pages::PickItem, on: bool, first: bool, last: bool },
    /// A section that isn't here yet, or a computer that isn't reached: its name, and why.
    Aside { key: &'static str, icon: IconName, title: String, words: String },
    /// Nothing read from the computer shown to show here: the box's empty state, with Try Again.
    Unreached(crate::stale::Line),
    /// A tab its computer didn't answer for (or refused): what, why, and Try Again.
    Unanswered { title: String, words: String },
    Nothing(String),
    /// What a computer's Overview says over its own rows (your computers' view draws it): what
    /// needs you there, and its plan.
    ComputerPage,
    /// The plans to sign in to on a computer where no agent can work yet (`plans.rs`).
    Plans,
    ProjectReview(gpui::WeakEntity<crate::ask_card::AskCard>),
    /// A computer's own rows, still being asked for: their still shapes, in their places.
    Asking,
    End,
}

impl Item {
    fn rows(&self) -> &[Row] {
        match self {
            Self::Row { row, .. } => std::slice::from_ref(row.as_ref()),
            _ => &[],
        }
    }
}

impl EventEmitter<Pick> for SettingsView {}
impl EventEmitter<ShowInComputers> for SettingsView {}
impl EventEmitter<OpenIntegration> for SettingsView {}
impl EventEmitter<ShowShortcuts> for SettingsView {}
impl EventEmitter<Opened> for SettingsView {}
impl EventEmitter<OnComputer> for SettingsView {}

/// What the window does on one of your computers, by its key (none: its own).
#[derive(Clone, Debug, PartialEq)]
pub enum OnComputer {
    /// Its plans, over the app: to sign in to a first one, or (`adds`) to add an account.
    Plans(crate::plan_list::PlansAsked),
    NewSession(Option<String>),
    NewBot(Option<String>),
}

/// What a row opened, opened already: an address (a web page), or the permission whose list this
/// Mac's own Kuvo opened in System Settings.
pub struct Opened {
    pub what: String,
}

impl Focusable for SettingsView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}


struct LogPreview {
    computer: String,
    text: std::sync::Arc<str>,
    save_problem: Option<String>,
}

impl SettingsView {
    pub fn new(client: BoxClient, live: bool, cx: &mut Context<Self>) -> SettingsView {
        let search = cx.new(|cx| TextField::new(cx).in_frame().placeholder("Search all settings…"));
        let subscription = cx.subscribe(&search, |this: &mut SettingsView, field, event: &TextFieldEvent, cx| match event {
            TextFieldEvent::Changed => {
                let query = field.read(cx).text().trim().to_lowercase();
                this.searched(query, cx);
            }
            TextFieldEvent::Cancel => field.update(cx, |field, cx| field.set_text("", cx)),
            TextFieldEvent::Submit(_) => {}
        });
        let mut view = SettingsView {
            projects: Default::default(),
            computers_page: None,
            drawn_unchecked: (false, false),
            _computers_page_observed: None,
            account: None,
            _subscriptions_account: None,
            client: Some(client.clone()),
            home: client,
            live,
            side: Side::Yours,
            yours: "general".into(),
            section: layout::FIRST_TAB.into(),
            computer: None,
            computers: Reading::NotYet,
            standing: Standing::Reached,
            sections: Reading::NotYet,
            reading_sections: false,
            pages: HashMap::new(),
            tabs_read: Default::default(),
            tab_wait: None,
            refresh_after_write: false,
            tab_follow: None,
            awaiting_tab: Vec::new(),
            fresh: Default::default(),
            waiting_since: None,
            pending: Default::default(),
            reaching: None,
            drafts: HashMap::new(),
            confirm_you: crate::confirm_you::ConfirmYou::of(cx),
            theme: cx.theme().id,
            follow: HashMap::new(),
            search,
            query: String::new(),
            searches: Default::default(),
            reveal: None,
            visible: false,
            covered: false,
            plan_notices: Default::default(),
            tray: Reading::NotYet,
            analytics: Reading::NotYet,
            aways: Reading::NotYet,
            recalled: false,
            accounts: Reading::NotYet,
            unsaved: HashMap::new(),
            busy: Vec::new(),
            copied: None,
            replacing: Vec::new(),
            fields: HashMap::new(),
            blurs: HashMap::new(),
            expanded: Vec::new(),
            problem: None,
            confirm: None,
            folder_picker: None,
            new_folder: None,
            plans: None,
            account_rows: Default::default(),
            asked_of_accounts: None,
            form: None,
            form_events: None,
            vault_sheet: None,
            vault_sheet_events: None,
            codes: HashMap::new(),
            confirm_focus: cx.focus_handle(),
            focus_confirm: false,
            picking: None,
            picks_foot: None,
            focus_picks: false,
            updates: None,
            shortcuts: shortcuts::read(cx),
            editors: Vec::new(),
            notifications_refused: None,
            yours_now: Default::default(),
            this_box: crate::launch::HERE.into(),
            now: None,
            items: Vec::new(),
            head: None,
            list: ListState::new(0, ListAlignment::Top, px(400.)),
            focus: cx.focus_handle(),
            tasks: HashMap::new(),
            list_filters: HashMap::new(),
            lists: Default::default(),
            page_stamp: 0,
            logos: HashMap::new(),
            old_sign_ins: None,
            why_skipped: false,
            logs: None,
            scrolled: HashMap::new(),
            scroll_back: None,
            left: HashMap::new(),
            editors_asked: false,
            _editors: None,
            sections_scroll: gpui::ScrollHandle::new(),
            // (Your settings changed, here or by a key: their pages show it.)
            _subscriptions: vec![subscription, cx.observe_global::<crate::yours::Store>(|this: &mut SettingsView, cx| this.rebuild(cx))],
        };
        // The app's updates, followed as they change (a check starting or ending, a choice made
        // in Sparkle's own window).
        if let Some(updates) = Updates::get(cx) {
            view._subscriptions.push(cx.observe(&updates, |this: &mut SettingsView, updates, cx| {
                let facts = updates.read(cx).facts().clone();
                if this.updates.as_ref().is_some_and(|(_, was)| *was != facts) {
                    this.updates = Some((updates, facts));
                    this.rebuild(cx);
                }
            }));
            view.updates = Some((updates.clone(), updates.read(cx).facts().clone()));
        }
        view.rebuild(cx);
        let sized = kuvo_ui::theme::remeasure_on_text_size(&view.list, cx);
        view._subscriptions.push(sized);
        view
    }

    // MARK: Where it is

    /// The key of the place shown: the side, the computer and the section.
    pub fn place(&self) -> String {
        match self.side {
            Side::Yours => yours_key(&self.yours),
            Side::Computer => box_key(self.computer.as_deref().unwrap_or_default(), &self.section),
        }
    }

    pub fn side(&self) -> Side {
        self.side
    }

    /// The id of the section open on the side shown.
    pub fn section(&self) -> &str {
        match self.side {
            Side::Yours => &self.yours,
            Side::Computer if self.only_its_plan() => OVERVIEW,
            Side::Computer => &self.section,
        }
    }

    /// Whether the computer shown is a sandbox whose plan ended: its page is its plan alone,
    /// whichever of its tabs was picked. (That's kept, for when it's brought back.)
    fn only_its_plan(&self) -> bool {
        self.side == Side::Computer && self.shown_computer().and_then(|computer| computer.sandbox.as_ref()).is_some_and(kuvo_box::plans::Rental::only_its_plan)
    }

    /// The setup's account: Settings › Account draws it.
    pub fn set_account(&mut self, account: Entity<crate::plans::Account>, cx: &mut Context<Self>) {
        let view = cx.new(|cx| crate::plans::account::AccountView::new(account, cx));
        self._subscriptions_account = Some(cx.subscribe(&view, |_: &mut SettingsView, _, event: &crate::plans::account::AccountEvent, cx| match event {
            crate::plans::account::AccountEvent::SeePlans => cx.emit(Pick { place: yours_key("plans"), record: true }),
            crate::plans::account::AccountEvent::Show(key) => cx.emit(Pick { place: box_key(key, OVERVIEW), record: true }),
        }));
        self.account = Some(view);
        cx.notify();
    }

    /// Your computers' view, drawn here (its area hands it over as it makes both).
    pub fn set_computers_page(&mut self, page: Entity<crate::computers::ComputersView>, cx: &mut Context<Self>) {
        // (What it draws in this list is laid out again as it changes.)
        self._computers_page_observed = Some(cx.observe(&page, |this: &mut SettingsView, _, cx| {
            for (ix, item) in this.items.iter().enumerate() {
                if matches!(item, Item::ComputerPage) {
                    this.list.splice(ix..ix + 1, 1);
                }
            }
            // (Its own rows are only shown while its box doesn't answer; and a computer that's away is
            // said once, on its page.)
            let drawn = (this.unchecked(cx).is_some(), this.computers_page.as_ref().is_some_and(|page| page.read(cx).says_away()));
            if this.drawn_unchecked != drawn {
                this.drawn_unchecked = drawn;
                this.rebuild(cx);
            }
            cx.notify();
        }));
        self.computers_page = Some(page);
        self.show_on_computers_page(cx);
        self.rebuild(cx);
    }

    /// A computer's Overview, drawn with its page from your computers' view.
    fn embeds_computer_page(&self) -> bool {
        self.side == Side::Computer && self.section() == OVERVIEW && self.computers_page.is_some()
    }

    /// Your computers' view, where it's the page open: Add a Computer, Plans, or a computer's
    /// Overview (its page, wherever it stands: its page says how).
    pub fn computers_page(&self) -> Option<&Entity<crate::computers::ComputersView>> {
        let shown = match self.side {
            Side::Yours => self.yours == "add" || self.yours == "plans" || self.yours.starts_with("plans:"),
            Side::Computer => self.section() == OVERVIEW,
        };
        self.computers_page.as_ref().filter(|_| shown && !self.is_searching())
    }

    /// Your computers' view shows the place open, where it's one of its own.
    fn show_on_computers_page(&mut self, cx: &mut Context<Self>) {
        let Some(page) = self.computers_page.clone() else { return };
        let key = match self.side {
            Side::Yours if self.yours == "add" || self.yours == "plans" || self.yours.starts_with("plans:") => self.yours.clone(),
            Side::Computer if self.section() == OVERVIEW => self.computer.as_ref().map_or_else(|| "this".to_owned(), |key| format!("computer:{key}")),
            _ => return page.update(cx, |page, cx| page.set_open(false, cx)),
        };
        page.update(cx, |page, cx| page.set_open(true, cx));
        if page.read(cx).shown_key() != key {
            page.update(cx, |page, cx| page.show(Some(&key), cx));
        }
    }

    /// Settings › Account, where it's the page open.
    pub fn account_page(&self) -> Option<&Entity<crate::plans::account::AccountView>> {
        self.account.as_ref().filter(|_| self.side() == Side::Yours && self.section() == "account" && !self.is_searching())
    }

    /// The open page's name, for the window's title.
    pub fn title(&self) -> SharedString {
        if self.is_searching() {
            return "Search".into();
        }
        if self.side == Side::Computer && (!self.shows_page() && !self.rented() || self.only_its_plan()) {
            return self.computer_name().into();
        }
        let id = self.section();
        let title = self.entries(self.side).into_iter().find(|entry| entry.id == id).map(|entry| entry.title)
            .or_else(|| layout::tab_called(id).filter(|_| self.rented()).map(|tab| tab.title.to_owned()));
        match (self.side, title) {
            (Side::Computer, Some(title)) => format!("{} · {title}", self.computer_name()).into(),
            (Side::Computer, None) => self.computer_name().into(),
            (Side::Yours, _) if id == "add" => "Add a Computer".into(),
            (Side::Yours, _) if id == "plans" || id.starts_with("plans:") => "Plans".into(),
            (Side::Yours, title) => title.map_or_else(|| "Settings".into(), Into::into),
        }
    }

    pub fn search_field(&self) -> &Entity<TextField> {
        &self.search
    }

    pub fn set_now(&mut self, now: f64) {
        self.now = Some(now);
    }

    pub fn set_this_box(&mut self, name: &str, cx: &mut Context<Self>) {
        if self.this_box != name {
            self.this_box = name.to_owned();
            self.rebuild(cx);
        }
    }

    /// Your computers, as the window's box lists them: the picker's, and how the one shown stands.
    pub fn set_computers(&mut self, computers: Reading<Vec<Computer>>, cx: &mut Context<Self>) {
        if self.computers == computers {
            return;
        }
        if let Reading::Ready(rows) = &computers {
            self.drafts.retain(|key, _| rows.iter().any(|row| row.key == *key && !row.here));
        }
        // Standby and an ended plan can both have the same reach. A change to
        // the rental must also refresh what the box allows on the retained page.
        let before = self.shown_computer().and_then(|row| row.sandbox.clone());
        self.computers = computers;
        let rental_changed = before.as_ref() != self.shown_computer().and_then(|row| row.sandbox.as_ref());
        if rental_changed {
            self.show_on_computers_page(cx);
        }
        // One that's no longer among them (removed), or the window's own picked by its key: the
        // window's, read afresh (nothing of the one that left stays under the window's name).
        let gone = self.forget_missing_computer();
        if gone {
            self.connect(cx);
            if self.side == Side::Computer {
                self.read_open(cx);
            }
        } else {
            // How the computer shown stands: what's read and typed for it stays as it comes and
            // goes (a flaky connection doesn't reset the page); another computer's reach changes
            // nothing here.
            let (client, standing) = self.reach();
            let reached = client.is_some() && self.client.is_none();
            let same = match (&client, &self.client) {
                (Some(now), Some(was)) => now.same_connection(was),
                (None, None) => true,
                _ => false,
            };
            self.standing = standing;
            if !same {
                self.client = client;
                self.follow.clear();
                self.stop_tab();
                self.tasks.retain(|name, _| name == "plan-save" || name.starts_with("draft-"));
                // Canceling the read must leave Show Logs usable on reconnect.
                self.done(&described::key("logs-folder"));
                self.pending.clear();
                self.waiting_since = None;
                self.reading_sections = false;
                // (A line asked for on the way that's gone is asked for again; the reads of a try
                // under way went with the tasks.)
                if self.reaching.is_none() {
                    self.fresh.settle_retry();
                }
                self.fresh.ask_again();
                self.ask_line(cx);
            }
            // Try Again reaching it: once it's listed away again (after being reached), it was
            // tried.
            match (self.reaching, self.shown_computer().map(|computer| computer.reach.as_str())) {
                (Some(_), Some("connecting")) => self.reaching = Some(true),
                (Some(true), Some("away")) => self.tried_reaching(cx),
                (Some(_), Some("connected")) | (Some(_), None) => self.reaching = None,
                _ => {}
            }
            // (Back: nothing of how it was away is said over its reading.)
            if reached {
                self.fresh.reached();
                self.recalled = false;
            }
            self.recall(cx);
            // (Away now: what was read stays, with the box's line.)
            if self.elsewhere() && self.away() && (rental_changed || !self.fresh.needs_again()) {
                self.fresh.ask_again();
                self.fresh.failed(self.open_has_data());
                self.ask_line(cx);
            }
            // (Kept from here meanwhile, by whichever of your computers changed it.)
            self.read_aways(cx);
            if reached && self.side == Side::Computer {
                self.read_open(cx);
            }
        }
        self.resume_drafts(cx);
        self.computers_changed(cx);
        self.rebuild(cx);
    }

    /// The computer shown is no longer among yours: the window's is, and it says whether it was.
    fn forget_missing_computer(&mut self) -> bool {
        if let (Some(key), Reading::Ready(computers)) = (&self.computer, &self.computers)
            && !computers.iter().any(|computer| computer.key == *key && !computer.here)
        {
            // (Removed: nothing of it is kept.)
            self.left.remove(key);
            self.computer = None;
            self.take_left();
            return true;
        }
        false
    }

    /// Your computers the picker lists: your own (those of another setup aren't yours to set).
    pub(crate) fn listed_computers(&self) -> Vec<Computer> {
        match &self.computers {
            Reading::Ready(computers) => computers.clone(),
            // (The window's own computer is known without the list: nothing claimed of its reach.)
            _ => vec![Computer { name: self.this_box().to_owned(), here: true, ..Default::default() }],
        }
    }

    /// How the list of your computers stands where it isn't read: still being read, or why it
    /// couldn't be.
    pub(crate) fn computers_unread(&self) -> Option<Result<(), String>> {
        match &self.computers {
            Reading::Ready(_) => None,
            Reading::NotYet => Some(Ok(())),
            Reading::Failed(why) => Some(Err(why.clone())),
        }
    }

    /// Why your computers can't be checked now, while what's known of them is only what the box
    /// last said.
    pub(crate) fn unchecked(&self, cx: &App) -> Option<crate::this_kuvo::Unchecked> {
        self.computers_page.as_ref().and_then(|page| page.read(cx).unchecked().cloned())
    }

    fn shown_computer(&self) -> Option<&Computer> {
        let Reading::Ready(computers) = &self.computers else { return None };
        match &self.computer {
            Some(key) => computers.iter().find(|computer| computer.key == *key),
            None => computers.iter().find(|computer| computer.here),
        }
    }

    /// The box of your computer `key`, where this app reaches it, with its name.
    pub(crate) fn computer_client(&self, key: &str) -> Option<(BoxClient, String)> {
        let Reading::Ready(computers) = &self.computers else { return None };
        let computer = computers.iter().find(|computer| computer.key == key && !computer.here)?;
        Some((self.home.computer(computer)?, computer.name.clone()))
    }

    /// The key of the computer shown, as the picker checks it (none: the window's).
    pub(crate) fn computer_key(&self) -> Option<&str> {
        self.computer.as_deref()
    }

    /// The name of the computer whose settings are shown.
    pub fn computer_name(&self) -> String {
        // (The window's own is named as the title bar names it, "This Mac": one name for it.)
        self.shown_computer().filter(|computer| !computer.here).map_or_else(|| self.this_box.clone(), |computer| computer.name.clone())
    }

    /// The window's computer's name, as the title bar says it.
    pub(crate) fn this_box(&self) -> &str {
        &self.this_box
    }

    /// The box of the computer shown, where this app reaches it, and how it stands otherwise.
    fn reach(&self) -> (Option<BoxClient>, Standing) {
        if self.computer.is_none() {
            return (Some(self.home.clone()), Standing::Reached);
        }
        let Some(computer) = self.shown_computer() else { return (None, Standing::Reading("Reading your computers…".into())) };
        let name = &computer.name;
        let not = |title: String, words: String| (None, Standing::Not { title, words, away: false });
        let away = |title: String, words: String| (None, Standing::Not { title, words, away: true });
        if computer.is_older() {
            let (title, words) = crate::workspace::held_words(Some(name), false);
            return not(title, words);
        }
        match computer.reach.as_str() {
            // COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
            // The box's words about its settings; an older box's notice for Computers otherwise.
            "away" | "connecting" | "unknown" => match computer.settings_notice.as_ref().or(computer.notice.as_ref()) {
                Some(notice) => away(notice.title.clone(), notice.detail.clone()),
                None => away(computer.title.clone(), computer.detail.clone().unwrap_or_default()),
            },
            _ => match self.home.computer(computer) {
                Some(client) => (Some(client), Standing::Reached),
                // (Your computers reach it, and this app has no line to it yet: never read through
                // this Mac instead.)
                None => not(format!("This app can’t reach {name} yet"), format!("{} does. Its settings show here once this app reaches it too.", self.this_box)),
            },
        }
    }

    /// Turns to the box of the computer shown: what's read from its box alone is read again
    /// (its pages and fields are its own, kept in [`Left`] while another's are shown).
    fn connect(&mut self, _cx: &mut Context<Self>) {
        let (client, standing) = self.reach();
        self.client = client;
        self.standing = standing;
        self.reading_sections = false;
        self.waiting_since = None;
        self.pending.clear();
        // (The reads of a try under way went with the tasks.)
        self.fresh.settle_retry();
        self.reaching = None;
        self.busy.clear();
        self.replacing.clear();
        self.tasks.retain(|name, _| name == "plan-save" || name.starts_with("draft-"));
        self.follow.clear();
        self.stop_tab();
        self.problem = None;
        self.confirm = None;
        self.folder_picker = None;
        // (A sheet open over one computer's page never carries over to another's.)
        self.form = None;
        self.why_skipped = false;
        self.logs = None;
        self.form_events = None;
        self.codes.clear();
    }

    /// Keeps the computer shown's settings as they are, while another's are shown.
    fn keep_left(&mut self) {
        let key = self.computer.clone().unwrap_or_default();
        let left = Left {
            section: self.section.clone(),
            sections: std::mem::replace(&mut self.sections, Reading::NotYet),
            pages: std::mem::take(&mut self.pages),
            tabs_read: std::mem::take(&mut self.tabs_read),
            fresh: std::mem::take(&mut self.fresh),
            fields: std::mem::take(&mut self.fields),
            blurs: std::mem::take(&mut self.blurs),
            expanded: std::mem::take(&mut self.expanded),
            list_filters: std::mem::take(&mut self.list_filters),
        };
        self.left.insert(key, left);
    }

    /// The computer now shown's settings as they were left (none: as they first open).
    fn take_left(&mut self) {
        let key = self.computer.clone().unwrap_or_default();
        let left = self.left.remove(&key);
        self.sections = Reading::NotYet;
        self.fresh = Default::default();
        self.recalled = false;
        self.tabs_read.clear();
        if let Some(left) = left {
            self.sections = left.sections;
            self.pages = left.pages;
            self.tabs_read = left.tabs_read;
            self.fresh = left.fresh;
            // (Its line asked for again: one asked as it was left may not have come.)
            self.fresh.ask_again();
            self.page_stamp += 1;
            self.fields = left.fields;
            self.blurs = left.blurs;
            self.expanded = left.expanded;
            self.list_filters = left.list_filters;
        }
    }

    /// The section last open in `computer`'s settings (none: the window's), or its first.
    fn last_section(&self, computer: Option<&str>) -> String {
        if computer == self.computer.as_deref() {
            return self.section.clone();
        }
        // (One not shown before: the tab open on the computer shown, to compare them; else its
        // first.)
        let open = if self.side == Side::Computer { self.section.clone() } else { layout::FIRST_TAB.to_owned() };
        self.left.get(computer.unwrap_or_default()).map_or(open, |left| left.section.clone())
    }

    /// Shows the place `key` names: one of your own sections, or a computer's. A section's name
    /// alone is the computer shown's.
    pub fn set_place(&mut self, key: &str, cx: &mut Context<Self>) {
        let before = self.place();
        self.expanded.retain(|key| !key.starts_with("row-item-"));
        // (A list open to pick from goes with any move, what was picked with it.)
        let top = self.picking.take().map_or_else(|| self.list.logical_scroll_top(), |picking| picking.from());
        self.scrolled.insert(before.clone(), top);
        if let Some(id) = key.strip_prefix("yours/") {
            self.side = Side::Yours;
            // (A place kept from before these became rows of General.)
            self.yours = if matches!(id, "appearance" | "privacy" | "shortcuts") { "general" } else { id }.to_owned();
            self.turn_home_for_shared(cx);
        } else {
            let (computer, id) = match key.strip_prefix("box/").and_then(|rest| rest.rsplit_once('/')) {
                Some((computer, id)) => (Some(computer.to_owned()).filter(|key| !key.is_empty()), id.to_owned()),
                None => (self.computer.clone(), key.to_lowercase().replace(' ', "-")),
            };
            // (The window's own, named by its key, is the window's.)
            let computer = computer.filter(|key| !matches!(&self.computers, Reading::Ready(computers) if computers.iter().any(|computer| computer.here && computer.key == *key)));
            // (No section named: the one last open in that computer's settings.)
            let id = if id.is_empty() { self.last_section(computer.as_deref()) } else { id };
            // A section that's the same on all your computers is on its topic; any other, on the
            // tab that draws it.
            if let Some(topic) = layout::topic_of(&id) {
                self.side = Side::Yours;
                self.yours = topic.to_owned();
                self.turn_home_for_shared(cx);
                return self.placed(before, cx);
            }
            self.side = Side::Computer;
            if computer != self.computer {
                self.turn_to(computer, cx);
            }
            // (By what that computer's own box lists. One it shows nowhere: its first tab.)
            self.section = layout::tab_for(&id, self.listed().unwrap_or_default()).or_else(|| layout::tab_called(&id).filter(|_| layout::shared_topic(&id).is_some())).map_or(layout::FIRST_TAB, |tab| tab.id).to_owned();
        }
        self.placed(before, cx);
    }

    fn turn_to(&mut self, computer: Option<String>, cx: &mut Context<Self>) {
        self.keep_left();
        self.computer = computer;
        self.take_left();
        // (A place kept from before its computer was removed is the window's now.)
        self.forget_missing_computer();
        self.connect(cx);
    }

    /// A topic with what's the same on all your computers reads and changes it on the window's own,
    /// whichever computer was shown before: that one may be away, or not know of it yet.
    fn turn_home_for_shared(&mut self, cx: &mut Context<Self>) {
        if self.computer.is_some() && layout::shared_on(&self.yours).next().is_some() {
            self.turn_to(None, cx);
        }
    }

    /// What follows a move to another place, from `before`.
    fn placed(&mut self, before: String, cx: &mut Context<Self>) {
        if self.place() != before { self.stop_tab(); }
        if self.reveal.as_ref().is_some_and(|(place, _)| *place != self.place()) {
            self.reveal = None;
        }
        if self.place() != before {
            if self.place() == "yours/updates"
                && let Some(updates) = Updates::get(cx)
            {
                updates.update(cx, |updates, cx| updates.ask(cx));
            }
            self.problem = None;
            self.confirm = None;
            // (A form open for the page left goes with it, and what was typed in it.)
            self.why_skipped = false;
            self.logs = None;
            self.form = None;
            self.form_events = None;
            self.folder_picker = None;
            self.replacing.clear();
            // (Each page opens where it was scrolled to as it was left, once it's drawn again.)
            self.list.scroll_to(gpui::ListOffset::default());
            self.scroll_back = self.scrolled.get(&self.place()).copied().filter(|offset| offset.item_ix > 0 || offset.offset_in_item > px(0.));
            self.stop_unshown_follows();
        }
        // (Another computer's tab while it's away: the line for what this tab has to show.)
        if self.elsewhere() && self.away() {
            self.recall(cx);
            self.fresh.ask_again();
            if !self.fresh.is_retrying() && self.computer.as_ref().is_some_and(|key| self.drafts.contains_key(key)) {
                self.fresh.tried(self.open_has_data());
            } else {
                self.fresh.failed(self.open_has_data());
            }
            self.ask_line(cx);
        }
        self.read_open(cx);
        self.resume_drafts(cx);
        self.show_on_computers_page(cx);
        self.rebuild(cx);
    }

    /// Scrolls the page to its item `ix` (tests and shots, which wheel nothing).
    pub fn scroll_page_to(&mut self, ix: usize) {
        self.list.scroll_to(gpui::ListOffset { item_ix: ix, offset_in_item: px(0.) });
    }

    /// The page's item at its top.
    pub fn page_scrolled_to(&self) -> usize {
        self.list.logical_scroll_top().item_ix
    }

    /// The area came on screen: the page open is read again, and the editors on this Mac.
    pub fn shown(&mut self, cx: &mut Context<Self>) {
        self.visible = true;
        self.follow_analytics(cx);
        self.shortcuts = shortcuts::read(cx);
        self.rebuild(cx);
        if self.live && !std::mem::replace(&mut self.editors_asked, true) {
            // (Launch Services is asked once, off the main thread.)
            self._editors = Some(cx.spawn(async move |this, cx| {
                let editors = cx.background_executor().spawn(async move { crate::yours::editors::installed() }).await;
                this.update(cx, |this, cx| {
                    this.editors = editors;
                    this.rebuild(cx);
                })
                .ok();
            }));
        }
        self.read_open(cx);
    }

    /// The editors General offers, as a test or a shot says they're on this Mac.
    pub fn set_editors(&mut self, editors: Vec<crate::yours::editors::Editor>, cx: &mut Context<Self>) {
        self.editors = editors;
        self.rebuild(cx);
    }

    /// Whether the system lets this app notify you.
    fn read_notifications_refused(&mut self, cx: &mut Context<Self>) {
        if !self.live {
            return;
        }
        let task = cx.spawn(async move |this, cx| {
            let refused = cx.background_executor().spawn(async { crate::yours::desk::notifications_refused() }).await;
            this.update(cx, |this, cx| this.set_notifications_refused(refused, cx)).ok();
        });
        self.tasks.insert("read-notifications-refused".into(), task);
    }

    pub fn set_notifications_refused(&mut self, refused: bool, cx: &mut Context<Self>) {
        self.notifications_refused = crate::yours::desk::notification_settings().filter(|_| refused);
        self.rebuild(cx);
    }

    /// The window came back to the front, maybe from the system's settings: what those decide is
    /// looked at again.
    pub(crate) fn came_back(&mut self, cx: &mut Context<Self>) {
        if self.side == Side::Yours && self.yours == "notifications" {
            self.read_notifications_refused(cx);
        } else if self.section() == OVERVIEW {
            self.try_again_tab(cx);
        }
    }

    // MARK: What it lists

    /// The sections the computer shown's box lists, once read.
    fn listed(&self) -> Option<&[kuvo_box::settings_pages::Section]> {
        match &self.sections {
            Reading::Ready(sections) => Some(sections),
            _ => None,
        }
    }

    /// The tab the computer shown's box names for `section`, where it names one.
    fn tab_named(&self, section: &str) -> Option<&str> {
        self.listed()?.iter().find(|each| each.id == section)?.tab.as_deref()
    }

    /// A side's pages, in order: this app's topics (each with the shared sections drawn on it),
    /// or the computer shown's tabs (each with the sections it's drawn from).
    pub(crate) fn entries(&self, side: Side) -> Vec<Entry> {
        let described = |section: &kuvo_box::settings_pages::Section| Entry {
            id: section.id.clone(),
            title: section.title.clone(),
            icon: rows::icon_named(&section.icon),
            group: section.group.clone(),
            words: format!("{} {}", section.line, section.keywords.join(" ")).to_lowercase(),
            drawn: Drawn::Described,
            sections: Vec::new(),
        };
        let sections = self.listed().unwrap_or_default();
        if side == Side::Yours {
            // (These are only what a box describes: none while it has none to describe.)
            let shown = |topic: &str| !matches!(topic, "agents" | layout::SUBAGENTS | "permissions" | "accounts" | "updates" | "vault") || self.listed().is_none() || layout::shared_on(topic).any(|id| sections.iter().any(|section| section.id == id));
            return rows::YOURS
                .iter()
                .filter(|listed| shown(listed.id))
                .map(|listed| Entry {
                    sections: layout::shared_on(listed.id).filter_map(|id| sections.iter().find(|section| section.id == id)).map(described).collect(),
                    ..Entry::of(listed, Drawn::Yours)
                })
                .collect();
        }
        if !self.kept_page() {
            return Vec::new();
        }
        let drawn: Vec<Entry> = sections.iter().filter(|section| !layout::off_tabs(&section.id)).map(described).collect();
        layout::TABS
            .iter()
            .filter_map(|tab| {
                let mut members: Vec<Entry> = drawn.iter().filter(|entry| layout::tab_of(&entry.id, self.tab_named(&entry.id)).id == tab.id).cloned().collect();
                members.sort_by_key(|entry| tab.sections.iter().position(|id| *id == entry.id).unwrap_or(usize::MAX));
                (!members.is_empty()).then(|| Entry {
                    id: tab.id.into(),
                    title: tab.title.into(),
                    icon: tab.icon,
                    group: String::new(),
                    words: std::iter::once(tab.keywords.to_owned()).chain(members.iter().map(|member| format!("{} {}", member.title.to_lowercase(), member.words))).collect::<Vec<_>>().join(" "),
                    drawn: Drawn::Tab,
                    sections: members,
                })
            })
            .collect()
    }

    /// How the described section `section` is drawn now.
    fn drawing<'a>(&'a self, section: &'a str) -> described::Drawing<'a> {
        described::Drawing { section, listed: self.listed(), busy: &self.busy, replacing: &self.replacing, here: self.client.as_ref().is_some_and(BoxClient::here), filters: &self.list_filters, expanded: &self.expanded, confirms: self.confirm_you.is_some(), lists: Some(&self.lists), page_stamp: self.page_stamp }
    }

    /// A page's own blocks: a topic's, or each of a tab's sections' in turn.
    fn blocks(&self, entry: &Entry) -> Vec<Block> {
        match entry.drawn {
            Drawn::Yours => {
                let (yours, problem) = &self.yours_now;
                rows::yours(&entry.id, &rows::YoursFacts { yours, plan_notices: &self.plan_notices, computers: &self.computers, tray: &self.tray, analytics: &self.analytics, busy: &self.busy, editors: &self.editors, problem: problem.as_deref(), notifications_refused: self.notifications_refused.as_deref(), updates: self.updates.as_ref().map(|(_, facts)| facts) })
            }
            Drawn::Described => match self.pages.get(&entry.id) {
                Some(Reading::Ready(page)) if entry.id == "vault" => self.vault_blocks(page),
                Some(Reading::Ready(page)) if entry.id == "browser" => self.browser_blocks(page),
                // COMPAT(2027-06-23): a box from before Storage could make room. What it takes there is
                // still worth seeing; the old ways to clear it are gone from this app.
                Some(Reading::Ready(page)) if entry.id == "storage" && self.client.as_ref().is_some_and(|client| !client.advertises("settings.room")) => {
                    let mut page = page.clone();
                    page.groups.iter_mut().for_each(|group| group.rows.retain(|row| row.kind == kuvo_box::settings_pages::Kind::Meter));
                    page.groups.retain(|group| !group.rows.is_empty());
                    for group in &mut page.groups {
                        (group.title, group.note, group.apart) = (None, None, true);
                    }
                    page.notes = Vec::new();
                    let mut blocks = vec![rows::note("note-storage-older", format!("Freeing space here needs a newer Kuvo. {} updates by itself.", self.computer_name()), false)];
                    blocks.extend(described::blocks(&page, &self.drawing(&entry.id)));
                    blocks
                }
                Some(Reading::Ready(page)) => described::blocks(page, &self.drawing(&entry.id)),
                Some(Reading::Failed(why)) => vec![Block::Note { key: format!("note-page-{}", entry.id), words: format!("{} couldn’t be read: {why}", entry.title), busy: false, warning: true }],
                _ => vec![rows::note(&format!("note-page-{}", entry.id), format!("Reading {}…", entry.title), true)],
            },
            Drawn::Tab => {
                let many = entry.sections.len() > 1;
                entry.sections.iter().flat_map(|section| {
                    let mut blocks = self.blocks(section);
                    // (Several sections on one tab: each's first group is named for it.)
                    if many && let Some(Block::Group(label, _, _)) = blocks.first_mut() && label.is_empty() {
                        *label = section.title.clone();
                    }
                    blocks
                }).collect()
            }
        }
    }

    /// General's rows that your computers share, each by itself where it isn't read yet or can't be.
    /// None that a computer on an older Kuvo doesn't have.
    fn general_shared(&self, entry: &Entry) -> Vec<Row> {
        [("browser", "search-engine", "Search engine"), ("clock", "time-zone", "Time zone")].into_iter().filter_map(|(section, id, title)| {
            let key = described::key(id);
            let reading = || Some(Row::new(key.clone(), title, "", Control::Thing { buttons: Vec::new(), menu: Vec::new(), switch: None, busy: Some("Reading…".into()) }));
            let failed = |why: &str| Some(Row::new(key.clone(), title, format!("Couldn’t read this. {why}"), Control::Buttons(vec![Push::new("Try Again", Act::ReadAgain)])).warning(true));
            match &self.sections {
                Reading::Failed(why) => return failed(why),
                Reading::NotYet => return reading(),
                Reading::Ready(_) if !entry.sections.iter().any(|each| each.id == section) => return None,
                Reading::Ready(_) => {}
            }
            match self.pages.get(section) {
                Some(Reading::Ready(page)) => page.row(id).map(|row| described::row(row, &self.drawing(section))),
                Some(Reading::Failed(why)) => failed(why),
                _ => reading(),
            }
        }).collect()
    }

    /// What the sections General's shared rows come from say beside them: which computer keeps its own.
    fn general_notes(&self, entry: &Entry) -> Vec<Block> {
        let mut notes: Vec<Block> = entry.sections.iter().filter(|section| matches!(self.pages.get(&section.id), Some(Reading::Ready(_)))).flat_map(|section| self.blocks(section)).filter(|block| matches!(block, Block::Note { .. })).collect();
        rows::say_once(&mut notes);
        notes
    }

    /// The blocks of the sections drawn on a topic that are the same on all your computers.
    fn shared_blocks(&self, entry: &Entry) -> Vec<Block> {
        if entry.drawn != Drawn::Yours {
            return Vec::new();
        }
        // (Not read yet, or it can't be: said in their place, never as if there were none.)
        match &self.sections {
            Reading::Ready(_) => {}
            _ if layout::shared_on(&entry.id).next().is_none() => return Vec::new(),
            Reading::Failed(why) => return vec![Block::Note { key: "note-shared".into(), words: format!("What your computers share couldn’t be read: {why}"), busy: false, warning: true }],
            _ => return vec![rows::note("note-shared", format!("Reading {}…", entry.title), true)],
        }
        let mut blocks: Vec<Block> = entry.sections.iter().flat_map(|section| {
            let mut blocks = self.blocks(section);
            if section.id != "vault" && !blocks.first().is_some_and(rows::is_unread_card) && let Some(Block::Group(label, _, _)) = blocks.first_mut() && label.is_empty() && section.title != entry.title {
                *label = section.title.clone();
            }
            blocks
        }).collect();
        if entry.id == "agents" {
            defaults::combine(&mut blocks);
        }
        rows::say_once(&mut blocks);
        blocks
    }

    // MARK: What a computer that's away keeps for itself

    /// Whether the page open is the Overview of one of your computers that can't answer for itself
    /// now (or a rented one's that hasn't yet), and the window's has what that one keeps.
    fn keeps_for_away(&self) -> bool {
        self.elsewhere() && (self.away() || self.rented() && !self.open_has_data()) && self.section == OVERVIEW && self.home.advertises("settings.away")
    }

    fn read_aways(&mut self, cx: &mut Context<Self>) {
        if self.keeps_for_away() {
            self.run_on(self.home.clone(), "read-aways", |client| client.settings_page(layout::AWAY), |this, read, _| this.aways = reading(read, &this.aways), cx);
        }
    }

    /// Its rows, to change from here: each by its own key, with that computer's after it.
    fn away_rows(&self) -> Vec<Row> {
        let (true, Some(key), Reading::Ready(page)) = (self.keeps_for_away(), &self.computer, &self.aways) else { return Vec::new() };
        let page = Page { groups: page.groups.iter().filter(|group| group.id == *key).cloned().collect(), notes: Vec::new(), ..page.clone() };
        described::blocks(&page, &self.drawing(layout::AWAY)).into_iter().flat_map(|block| match block {
            Block::Group(_, _, rows) => rows,
            _ => Vec::new(),
        }).collect()
    }

    pub fn is_searching(&self) -> bool {
        !self.query.is_empty()
    }

    /// Why the computer's own sections aren't listed, where its box couldn't say them.
    pub(crate) fn sections_problem(&self) -> Option<&str> {
        match &self.sections {
            Reading::Failed(_) if self.elsewhere() && self.fresh.line().is_some() => None,
            Reading::Failed(why) if self.standing == Standing::Reached => Some(why),
            _ => None,
        }
    }

    /// Whether the page says itself that the computer's settings couldn't be read.
    pub(crate) fn page_says_unread(&self) -> bool {
        self.items.iter().any(|item| match item {
            Item::Note { key, warning, .. } => *warning && matches!(key.as_ref(), "note-shared" | "note-sections"),
            Item::Unreached(_) => true,
            _ => false,
        })
    }

    /// The computer's box said its sections: one open that it hasn't goes to its Clock (or its
    /// first), as after switching from a computer that had it.
    fn settle(&mut self, cx: &mut Context<Self>) {
        if self.side != Side::Computer || !matches!(self.sections, Reading::Ready(_)) {
            return;
        }
        let entries = self.entries(Side::Computer);
        if entries.iter().any(|entry| entry.id == self.section) {
            return;
        }
        if let Some(to) = entries.iter().find(|entry| entry.id == layout::FIRST_TAB).or(entries.first()) {
            cx.emit(Pick { place: box_key(self.computer.as_deref().unwrap_or_default(), &to.id), record: false });
        }
    }

    /// A list's search, typed (for shots): it shows what it finds.
    pub fn filter_list(&mut self, key: &str, text: &str, cx: &mut Context<Self>) {
        self.list_filters.insert(key.to_owned(), text.to_owned());
        self.rebuild(cx);
        if let Some((field, _, _)) = self.fields.get(key) {
            field.update(cx, |field, cx| field.set_text(text, cx));
        }
    }

    pub fn row_title(&self, key: &str) -> Option<String> {
        self.items.iter().flat_map(Item::rows).find(|row| row.key == key).map(|row| row.title.clone())
    }

    /// The line under a row on the page open, as drawn.
    pub fn row_detail(&self, key: &str) -> Option<String> {
        self.items.iter().flat_map(Item::rows).find(|row| row.key == key).map(|row| row.detail.clone())
    }

    /// The notice under a row on the page open (not saved, changed elsewhere), as drawn.
    pub fn row_notice(&self, key: &str) -> Option<String> {
        self.items.iter().flat_map(Item::rows).find(|row| row.key == key).and_then(|row| row.notice.as_ref()).map(|(words, _)| words.clone())
    }

    /// The quiet words at a row's end on the page open (a program's version, a size), as drawn.
    pub fn row_aside(&self, key: &str) -> Option<String> {
        self.items.iter().flat_map(Item::rows).find(|row| row.key == key).and_then(|row| row.aside.clone())
    }

    /// What a menu row on the page open shows as picked.
    pub fn row_shown(&self, key: &str) -> Option<String> {
        self.items.iter().find_map(|item| match item {
            Item::Row { row, .. } if row.key == key => match &row.control {
                rows::Control::Menu { shown, .. } => shown.clone(),
                rows::Control::ModelChoice { shown, .. } => Some(shown.clone()),
                rows::Control::Themes(picks) => Some(picks.iter().map(|pick| pick.shown.as_str()).collect::<Vec<_>>().join(", ")),
                rows::Control::Segments(choices) => choices.iter().find(|(_, _, chosen)| *chosen).map(|(label, ..)| label.clone()),
                rows::Control::Options(picks) => picks.iter().find(|pick| pick.chosen).map(|pick| pick.title.clone()),
                _ => None,
            },
            _ => None,
        })
    }

    /// A row's switch: whether it's on, and whether it can be pressed now.
    pub fn row_switch(&self, key: &str) -> Option<(bool, bool)> {
        self.items.iter().flat_map(Item::rows).find(|row| row.key == key).and_then(|row| match &row.control {
            rows::Control::Switch { on, act } | rows::Control::Thing { switch: Some((on, act)), .. } => Some((*on, act.is_some())),
            _ => None,
        })
    }

    /// The rows on the page open, by key, in order (a list's items among them).
    pub fn page_rows(&self) -> Vec<String> {
        self.items.iter().flat_map(Item::rows).map(|row| row.key.clone()).collect()
    }

    /// The page open's cards, in order: the heading over each (empty: none) and its rows' keys.
    pub fn page_cards(&self) -> Vec<(String, Vec<String>)> {
        let mut cards: Vec<(String, Vec<String>)> = Vec::new();
        let mut heading = String::new();
        for item in &self.items {
            match item {
                Item::Group { label, .. } => heading = label.clone(),
                // (A list's heading row heads its card; its search and filters sit over it.)
                Item::Row { row, .. } if row.layout == rows::Layout::Heading => heading = row.title.clone(),
                Item::Row { row, .. } if row.layout == rows::Layout::Above => {}
                Item::Row { row, first, .. } => {
                    if *first || cards.is_empty() {
                        cards.push((std::mem::take(&mut heading), Vec::new()));
                    }
                    if let Some((_, rows)) = cards.last_mut() {
                        rows.push(row.key.clone());
                    }
                }
                _ => {}
            }
        }
        cards
    }

    /// Every word on the page open: its groups' headings, its rows' titles, lines and whys, and its
    /// notes.
    pub fn page_words(&self) -> String {
        let mut words = String::new();
        for item in &self.items {
            for row in item.rows() {
                words.extend([row.title.as_str(), "\n", row.detail.as_str(), "\n", row.why.as_deref().unwrap_or_default(), "\n"]);
                if let Some((notice, _)) = &row.notice {
                    words.extend([notice.as_str(), "\n"]);
                }
                if let Some(said) = &row.said {
                    words.extend([said.words.as_str(), "\n"]);
                }
                if let Some(rows::AccountLayout::Everywhere { chip, troubles, .. }) = &row.account_layout {
                    words.extend([chip.as_deref().unwrap_or_default(), "\n", row.aside.as_deref().unwrap_or_default(), "\n"]);
                    for trouble in troubles {
                        words.extend([trouble.words.as_str(), " ", trouble.detail.as_str(), " ", trouble.why.as_deref().unwrap_or_default(), "\n"]);
                    }
                }
            }
            match item {
                Item::Note { words: note, .. } | Item::Asked { words: note, .. } => words.extend([note.as_str(), "\n"]),
                Item::Group { label, .. } => words.extend([label.as_str(), "\n"]),
                _ => {}
            }
        }
        words
    }

    /// Why a row on the page open can't be changed from here, as drawn under it.
    pub fn row_why(&self, key: &str) -> Option<String> {
        self.items.iter().flat_map(Item::rows).find(|row| row.key == key).and_then(|row| row.why.clone())
    }

    /// What shows in place of a computer's settings while it isn't reached: its title and words.
    pub fn away_words(&self) -> Option<(String, String)> {
        self.items.iter().find_map(|item| match item {
            Item::Aside { key, title, words, .. } if *key == "settings-away" => Some((title.clone(), words.clone())),
            _ => None,
        })
    }

    /// What the box last refused, wherever it's shown.
    pub fn problem(&self) -> Option<&str> {
        self.problem.as_ref().map(|problem| problem.words.as_str())
    }

    /// The refusal no row on the page stands with.
    fn problem_over_the_page(&self) -> Option<String> {
        let beside = self.items.iter().any(|item| matches!(item, Item::Row { row, .. } if row.problem.is_some()));
        self.problem.as_ref().filter(|_| !beside).map(|problem| problem.words.clone())
    }

    /// Says what was refused beside `row`, the row it was asked of.
    fn refuse(&mut self, row: &str, words: String) {
        self.problem = Some(Problem { words, row: Some(described::key(row)) });
    }

    /// What the Copy button that says Copied now put on the clipboard (for tests).
    pub fn copied(&self) -> Option<&str> {
        self.copied.as_ref().map(|(text, _)| text.as_str())
    }

    /// Whether the question asked takes nothing away (its button isn't red).
    pub fn confirm_is_calm(&self) -> bool {
        self.confirm.as_ref().is_some_and(|confirm| confirm.calm)
    }

    /// The confirm open, as drawn: its question, what it comes to, and its button.
    pub fn confirm_words(&self) -> Option<(String, String, String)> {
        self.confirm.as_ref().map(|confirm| (confirm.title.clone(), confirm.body.clone(), confirm.button.clone()))
    }

    /// Works the page's items out again, from what it's drawn from now.
    fn rebuild(&mut self, cx: &mut Context<Self>) {
        self.theme = cx.theme().id;
        self.yours_now = cx.try_global::<crate::yours::Store>().map(|store| (store.now().clone(), store.problem())).unwrap_or_default();
        let name = self.computer_name();
        let mut items = Vec::new();
        let open = self.section().to_owned();
        let entry = self.entries(self.side).into_iter().find(|entry| entry.id == open);
        let searching = self.is_searching();
        let line = self.fresh.line().filter(|_| self.elsewhere()).cloned();
        let unreached = line.clone().filter(crate::stale::Line::unreached);
        // (Its Overview is its page, whatever it stands: its head is always there.)
        let embed = self.embeds_computer_page() && !searching;
        let only_its_plan = embed && self.only_its_plan();
        // This computer's own page while its Kuvo doesn't answer: how that stands, and its rows as they
        // were, which its head says; nothing in them can be pressed.
        let silent = embed && !self.elsewhere() && self.unchecked(cx).is_some();
        // (Another's that's known to be away says so on its page itself, in the box's words for it.)
        let says_away = embed && self.computers_page.as_ref().is_some_and(|page| page.read(cx).says_away());
        // A rented sandbox's page is the same one however it stands: how, under its name; what isn't
        // read of it, a quiet line in its place.
        let rented = !searching && self.rented();
        let unread = rented && !self.open_has_data();
        // (Its computer went away meanwhile: its page says so, and nothing can be picked there.)
        if searching || self.elsewhere() && !self.fresh.writes() {
            self.picking = None;
        }
        let picks = self.picking_items();
        let permissions = open == "permissions" && !searching && picks.is_none();
        let head = (picks.is_none() && self.side == Side::Computer && (self.shows_page() || embed || rented) && !searching).then(|| Head {
            name: name.clone(),
            tabs: if only_its_plan { Vec::new() } else {
                let tabs: Vec<_> = self.entries(Side::Computer).into_iter().map(|entry| (entry.id, entry.title)).collect();
                // (What a sandbox has is known before it says so: its tabs don't come and go.)
                if rented && tabs.is_empty() { layout::TABS.iter().map(|tab| (tab.id.into(), tab.title.into())).collect() } else { tabs }
            },
            open: open.clone(),
            line: line.clone().filter(|_| !says_away && !only_its_plan && !rented).filter(|line| !line.unreached()).map(|line| (line, self.fresh.is_retrying())),
            retry: line.as_ref().filter(|_| rented && !unread && !self.fresh.is_retrying()).and_then(|line| line.retry.clone()),
        });
        if head != self.head {
            self.head = head;
        }
        if self.settle_plans(embed && !silent && !only_its_plan, cx) {
            items.push(Item::Plans);
        }
        if embed {
            items.push(Item::ComputerPage);
        }
        let aways = self.away_rows();
        match (&self.standing, entry) {
            // While searching, what's found on all of them (`search.rs`).
            _ if searching => items = self.found_items(),
            _ if let Some(picks) = picks => items = picks,
            _ if only_its_plan => {}
            _ if silent && !matches!(self.pages.get("computer"), Some(Reading::Ready(_))) => {}
            _ if unread => {
                let mut rows = vec![self.unread_row(&open)];
                if embed { rows.extend(aways.iter().cloned()); }
                rows[0].apart = true;
                let count = rows.len();
                items.extend(rows.into_iter().enumerate().map(|(ix, row)| Item::Row { row: Box::new(row), first: ix == 0, last: ix + 1 == count }));
            }
            // Being reached: its rows come in the places of their shapes.
            (Standing::Not { away: true, .. } | Standing::Reading(_), _) if embed && !self.shows_page() && self.shown_computer().is_none_or(|computer| computer.reach == "connecting") => items.push(Item::Asking),
            // It answers its list, and this app can't read it: why, where its rows would be. (One that's
            // away or older says so on its page itself.)
            _ if embed && !says_away && !self.shows_page() && let Some(line) = unreached.clone() => items.push(Item::Unreached(line)),
            (Standing::Not { title, words, away: false }, _) if embed && self.shown_computer().is_some_and(|computer| !computer.is_older()) => items.push(Item::Aside { key: "settings-away", icon: IconName::Computer, title: title.clone(), words: words.clone() }),
            // A computer's Overview says how it stands on its page: its own rows only once read.
            (standing, _) if embed && (unreached.is_some() || *standing != Standing::Reached && !self.shows_page()) => {}
            // COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
            // Nothing kept of it to show: the box's empty state, with Try Again (an older box's
            // words otherwise).
            (Standing::Not { .. } | Standing::Reading(_), _) if self.side == Side::Computer && !self.shows_page() && let Some(line) = unreached.clone() => items.push(Item::Unreached(line)),
            (Standing::Reading(words), _) if self.side == Side::Computer && !self.shows_page() => items.push(Item::Note { key: "settings-reading-computers".into(), words: words.clone(), busy: true, warning: false }),
            (Standing::Not { title, words, .. }, _) if self.side == Side::Computer && !self.shows_page() => items.push(Item::Aside { key: "settings-away", icon: IconName::Computer, title: title.clone(), words: words.clone() }),
            (_, Some(_)) if let Some(line) = unreached.clone() => items.push(Item::Unreached(line)),
            // A tab read whole, not read yet: one quiet line (nothing its first moment); no answer,
            // Try Again. Never part of it.
            (_, Some(entry)) if entry.id=="vault" && self.tab_waiting(&entry.id)==Some(Waiting::Reading) => {
                items.push(Item::Title(entry.title, None));
                items.push(Item::Note {key:"settings-tab-reading".into(),words:"Reading this computer’s Vault…".into(),busy:true,warning:false});
            }
            (_, Some(entry)) if embed && self.tab_waiting(&entry.id) == Some(Waiting::Reading) => items.push(Item::Asking),
            (_, Some(entry)) if let Some(waiting) = self.tab_waiting(&entry.id) => match waiting {
                Waiting::Reading => items.push(Item::Note { key: "settings-tab-reading".into(), words: "Reading…".into(), busy: true, warning: false }),
                Waiting::Unanswered => items.push(Item::Unanswered { title: format!("{name} didn’t answer"), words: format!("Still waiting for {}. Kuvo will show it when it arrives.", entry.title) }),
                Waiting::Failed(why) => items.push(Item::Unanswered { title: format!("{}’s {} couldn’t be read", name, entry.title), words: why }),
            },
            (_, Some(entry)) => {
                let vault_heading = entry.id == "vault" && matches!(self.pages.get("vault"),Some(Reading::Ready(page)) if page.row("items").is_some_and(|items|!items.empty_actions.is_empty() || items.add.as_ref().is_some_and(|a|!a.menu.is_empty())));
                if self.side == Side::Yours && !vault_heading {
                    items.push(Item::Title(entry.title.clone(), None));
                }
                if let [section] = entry.sections.as_slice()
                    && let Some(Reading::Ready(page)) = self.pages.get(&section.id).filter(|_| section.drawn == Drawn::Described)
                    && let Some(line) = page.line.clone().filter(|line| !line.is_empty())
                {
                    items.push(Item::Note { key: "page-line".into(), words: line, busy: false, warning: false });
                }
                let draft = self.computer.as_ref().filter(|_| self.elsewhere()).and_then(|key| self.drafts.get(key));
                let writes = !silent && !self.elsewhere() || self.elsewhere() && draft.is_none() && self.fresh.writes() && (self.client.is_some() || self.on_standby());
                let (own, shared) = (self.blocks(&entry), self.shared_blocks(&entry));
                let blocks = match entry.id.as_str() {
                    "updates" => [rows::with_the_app(own, shared), Vec::new()],
                    "general" => [rows::with_shared(own, self.general_shared(&entry)), self.general_notes(&entry)],
                    _ => [own, shared],
                };
                for blocks in blocks {
                    for block in blocks {
                        match block {
                            Block::Group(label, words, rows) => {
                                // Every group's rows are drawn under a heading: its own, or its own
                                // row's (a list's, with its Add…). One without either (an older
                                // box's) belongs under the heading before it, in that group's card;
                                // first on its page, under the page's name.
                                let own_heading = rows.first().is_some_and(|row| row.layout == rows::Layout::Heading);
                                let in_card = rows.iter().any(|row| matches!(row.layout, rows::Layout::Beside | rows::Layout::Add));
                                let separate_card = rows.first().is_some_and(|row| row.apart || matches!(row.account_layout, Some(rows::AccountLayout::Banner)));
                                let (label, joins) = match label {
                                    label if !label.is_empty() || !words.is_empty() || own_heading || separate_card || !in_card => (label, false),
                                    _ => match items.last_mut() {
                                        Some(Item::Row { row, last, .. }) if *last && matches!(row.layout, rows::Layout::Beside | rows::Layout::Add) => {
                                            *last = false;
                                            (String::new(), true)
                                        }
                                        _ => (entry.title.clone(), false),
                                    },
                                };
                                if !own_heading && !joins && (!label.is_empty() || !words.is_empty()) {
                                    items.push(Item::Group { label, words, mark: rows.first().and_then(|row| row.group_mark.clone()) });
                                }
                                // (Offline: its changes are off, quietly; the line says why.)
                                let rows: Vec<Row> = rows.into_iter().map(|row| {
                                    // (What it keeps for itself is changed from here, away or asleep:
                                    // it takes it once it's back.)
                                    if (!writes || self.away())
                                        && let Some(own) = aways.iter().find(|own| own.key.split_once(':').is_some_and(|(id, _)| id == row.key))
                                    {
                                        return Row { apart: row.apart, ..own.clone() };
                                    }
                                    if writes { return row; }
                                    if let Some(draft) = draft
                                        && draft.tab == open && draft.row.as_ref() == Some(&row.key)
                                        && let Some(line) = line.as_ref()
                                    {
                                        return draft.draw(row, line, self.fresh.is_retrying());
                                    }
                                    let row = row.without_changes();
                                    if silent { row.leading_nowhere() } else { row }
                                }).collect();
                                // (A card's edges are its card rows': a heading, what's over the card
                                // and a card of its own aren't in it.)
                                let carded = |row: &Row| matches!(row.layout, rows::Layout::Beside | rows::Layout::Bare | rows::Layout::Add);
                                let first = rows.iter().position(carded).filter(|_| !joins);
                                let last = rows.iter().rposition(carded);
                                items.extend(rows.into_iter().enumerate().map(|(ix, row)| Item::Row { row: Box::new(row), first: Some(ix) == first, last: Some(ix) == last }));
                            }
                            Block::Note { key, words, busy, warning } => items.push(Item::Note { key, words, busy, warning }),
                            Block::Asking { key, words } => items.push(Item::Asked { key, words }),
                            Block::Title(mut offered) => if writes && let Some(Item::Title(_, action)) = items.iter_mut().find(|item| matches!(item, Item::Title(..))) {
                                if offered.key == "row-add-account" {
                                    offered.step = self.add_account(offered.step);
                                }
                                *action = Some(offered);
                            },
                        }
                    }
                }
            }
            // A computer's section before its box has said what it has (its tabs for what this
            // app draws itself still over it).
            (_, None) if let Some(line) = unreached.clone() => items.push(Item::Unreached(line)),
            (_, None) => {
                items.push(match &self.sections {
                    Reading::Failed(why) => Item::Note { key: "note-sections".into(), words: format!("{name}’s settings couldn’t be read: {why}"), busy: false, warning: true },
                    _ => Item::Note { key: "note-sections".into(), words: format!("Reading {name}’s settings…"), busy: true, warning: false },
                });
            }
        }
        // Nothing of it was read before: what it keeps for itself is still here to change.
        if embed && !only_its_plan && !unread && !self.shows_page() {
            let count = aways.len();
            items.extend(aways.into_iter().enumerate().map(|(ix, mut row)| {
                row.apart = ix == 0;
                Item::Row { row: Box::new(row), first: ix == 0, last: ix + 1 == count }
            }));
        }
        self.project_items(permissions, &mut items, cx);
        items.push(Item::End);
        self.sync_fields(&items, cx);
        for item in &mut items {
            if let Item::Row { row, .. } = item && matches!(row.control, Control::Field { .. }) && let Some(unsaved) = self.unsaved.get(&row.key) {
                row.notice = Some((unsaved.words.clone(), rows::Tone::Warning));
            }
            if let Item::Row { row, .. } = item && let Some(problem) = &self.problem && problem.row.as_ref() == Some(&row.key) && row.says_problems() {
                row.problem = Some(problem.words.clone());
            }
        }
        // Only the items that changed are laid out again; the rest keep their places and the
        // page keeps its scroll (a reset would take it back to the top).
        if items != self.items {
            let start = self.items.iter().zip(&items).take_while(|(old, new)| old == new).count();
            let tail = self.items[start..].iter().rev().zip(items[start..].iter().rev()).take_while(|(old, new)| old == new).count();
            self.list.splice(start..self.items.len() - tail, items.len() - tail - start);
            self.items = items;
        }
        if !searching {
            self.reveal_found();
        }
        if let Some(back) = self.scroll_back.filter(|back| back.item_ix + 1 < self.items.len()) {
            self.scroll_back = None;
            self.list.scroll_to(back);
        }
        cx.notify();
    }

    /// The fields of the rows that take typing: each made once and kept (typing never rebuilds
    /// it), showing its row's value again only when the box says another.
    fn sync_fields(&mut self, items: &[Item], cx: &mut Context<Self>) {
        let mut kept = Vec::new();
        for item in items {
            let Item::Row { row, .. } = item else { continue };
            let Control::Field { lines, masked, value, placeholder, revision, .. } = &row.control else { continue };
            kept.push(row.key.clone());
            match self.fields.get_mut(&row.key) {
                Some((_, Some(shown), _)) if shown == revision => {}
                // (Words typed and not saved are never replaced by what was saved somewhere else.)
                Some((field, shown, _)) if lines.is_some() && self.unsaved.contains_key(&row.key) | self.items.iter().any(|item| matches!(item, Item::Row { row: was, .. } if was.key == row.key && matches!(&was.control, Control::Field { value: was, .. } if was != field.read(cx).text())))
                    && field.read(cx).text().trim() != value.trim() =>
                {
                    if shown.replace(revision.clone()).is_some() {
                        self.unsaved.insert(row.key.clone(), Unsaved { words: "Not saved. It was changed on another computer while you wrote. Save puts yours in its place.".into(), meanwhile: true });
                    }
                }
                Some((field, shown, _)) => {
                    field.update(cx, |field, cx| field.set_text(value.clone(), cx));
                    *shown = Some(revision.clone());
                    self.unsaved.remove(&row.key);
                }
                None => {
                    let (masked, placeholder, value, lines) = (*masked, placeholder.clone(), value.clone(), *lines);
                    let field = cx.new(|cx| {
                        let mut field = TextField::new(cx).in_frame().placeholder(placeholder);
                        if let Some((min, max)) = lines { field = field.multi_line(min, max).markdown().submits_on_enter(false); }
                        if masked {
                            field = field.masked();
                        }
                        field.set_text(value, cx);
                        field
                    });
                    let key = row.key.clone();
                    let subscription = cx.subscribe(&field, move |this: &mut SettingsView, field, event: &TextFieldEvent, cx| {
                        if matches!(event, TextFieldEvent::Changed) && this.items.iter().any(|item| matches!(item, Item::Row { row, .. } if row.key == key && matches!(row.control, Control::Field { save: Act::Filter, .. }))) {
                            this.list_filters.insert(key.clone(), field.read(cx).text().to_owned());
                            this.rebuild(cx);
                        }
                        match event {
                            TextFieldEvent::Submit(_) => this.save_field(&key, false, cx),
                            // Escape puts back what the box has (a search's is left to it).
                            TextFieldEvent::Cancel => {
                                if let Some(value) = this.field_row_value(&key) {
                                    field.update(cx, |field, cx| field.set_text(value, cx));
                                    if this.unsaved.remove(&key).is_some() {
                                        this.rebuild(cx);
                                    }
                                } else if this.is_secret(&key) {
                                    field.update(cx, |field, cx| field.set_text("", cx));
                                }
                            }
                            // (Its Save comes with the first letter that isn't saved.)
                            TextFieldEvent::Changed => cx.notify(),
                        }
                    });
                    // (A field made again is heard again: the last one's listener goes with it.)
                    self.blurs.remove(&row.key);
                    self.fields.insert(row.key.clone(), (field, Some(revision.clone()), subscription));
                }
            }
        }
        let unsaved = &self.unsaved;
        self.fields.retain(|key, _| kept.contains(key) || unsaved.contains_key(key));
        self.blurs.retain(|key, _| kept.contains(key));
        // The fields an address is pasted back in, under a flow that has one.
        let mut codes = Vec::new();
        for item in items {
            let Item::Row { row, .. } = item else { continue };
            let Some((placeholder, _, act)) = row.flow.as_ref().and_then(|flow| flow.code.clone()) else { continue };
            codes.push(row.key.clone());
            if !self.codes.contains_key(&row.key) {
                let field = cx.new(|cx| TextField::new(cx).in_frame().placeholder(placeholder));
                let subscription = cx.subscribe(&field, move |this: &mut SettingsView, _, event: &TextFieldEvent, cx| {
                    if let TextFieldEvent::Submit(_) = event {
                        this.act(act.clone(), cx);
                    }
                });
                self.codes.insert(row.key.clone(), (field, subscription));
            }
        }
        self.codes.retain(|key, _| codes.contains(key));
    }

    /// Hears each field that takes typing being left, once (it needs the window, which only
    /// drawing has): it's saved then.
    pub(crate) fn hear_blurs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let unheard: Vec<(String, gpui::FocusHandle)> = self.fields.iter().filter(|(key, _)| !self.blurs.contains_key(*key)).map(|(key, (field, _, _))| (key.clone(), field.focus_handle(cx))).collect();
        for (key, handle) in unheard {
            let left = key.clone();
            let subscription = cx.on_blur(&handle, window, move |this, _, cx| this.save_field(&left, true, cx));
            self.blurs.insert(key, subscription);
        }
    }

    /// How many list rows were ever built from what the box described (for tests: a search's
    /// keystroke builds none).
    pub fn list_rows_built(&self) -> usize {
        self.lists.borrow().built
    }

    /// A field's row's value as it's drawn (for tests).
    pub fn row_value(&self, key: &str) -> Option<String> {
        self.field_row_value(key)
    }

    fn is_secret(&self, key: &str) -> bool {
        self.items.iter().any(|item| matches!(item, Item::Row { row, .. } if row.key == key && matches!(row.control, Control::Field { masked: true, .. })))
    }

    /// The value a field's row has now, as its field shows it (none for a search, or a secret,
    /// which shows none).
    fn field_row_value(&self, key: &str) -> Option<String> {
        self.items.iter().find_map(|item| match item {
            Item::Row { row, .. } if row.key == key => match &row.control {
                Control::Field { save: Act::Filter, .. } | Control::Field { masked: true, .. } => None,
                Control::Field { value, .. } => Some(value.clone()),
                _ => None,
            },
            _ => None,
        })
    }

    /// A field's text saved as its row's value: on Return, or as it's left (`left`), where it
    /// says something other than the row does (left empty, a secret sends nothing). The row's
    /// revision as read goes with it, so a change made elsewhere meanwhile is still refused.
    fn save_field(&mut self, key: &str, left: bool, cx: &mut Context<Self>) {
        // (Left for its own folder picker: what's picked there is what's sent.)
        if left && (self.folder_picker.is_some() || self.unsaved.get(key).is_some_and(|unsaved| unsaved.meanwhile)) {
            return;
        }
        let Some((save, value, masked)) = self.items.iter().find_map(|item| match item {
            Item::Row { row, .. } if row.key == key => match &row.control {
                Control::Field { save, value, masked, .. } => Some((save.clone(), value.clone(), *masked)),
                _ => None,
            },
            _ => None,
        }) else {
            return;
        };
        let Act::Save { at, number } = &save else { return };
        let Some(text) = self.fields.get(key).map(|(field, _, _)| field.read(cx).text().to_owned()) else { return };
        // Nothing to save where it says what the row does (a secret, where nothing's typed); and a
        // change already on its way isn't sent twice.
        // A secret is sent only with Return: one left half typed, or on the way to Cancel, isn't.
        let same = if masked {
            left || text.is_empty()
        } else if *number {
            at.field_value(&text, true).is_some_and(|typed| at.original.as_ref().is_some_and(|was| was.as_f64() == typed.as_f64()))
        } else {
            at.field_value(&text, false) == Some(Value::String(if at.multiline { value.clone() } else { value.trim().to_owned() }))
        };
        if same || self.busy.iter().any(|(busy, _)| busy == key) {
            return;
        }
        self.act(save, cx);
    }

    /// Whether a field of several lines says something that isn't saved yet: its Save is over it.
    pub(super) fn can_save(&self, row: &Row, cx: &gpui::App) -> bool {
        let Control::Field { lines: Some(_), value, .. } = &row.control else { return false };
        self.fields.get(&row.key).is_some_and(|(field, _, _)| field.read(cx).text() != value)
    }

    /// The field an address is pasted back in under a row's flow.
    pub fn code_field(&self, key: &str) -> Option<&Entity<TextField>> {
        self.codes.get(key).map(|(field, _)| field)
    }

    /// The form open over the page.
    pub fn form(&self) -> Option<&Entity<FormSheet>> {
        self.form.as_ref()
    }

    /// A row's field, as its control draws it.
    pub fn field(&self, key: &str) -> Option<&Entity<TextField>> {
        self.fields.get(key).map(|(field, _, _)| field)
    }

    // MARK: A computer that isn't answering (#994)

    /// Another computer's settings are shown (the window's own box always answers this app).
    fn elsewhere(&self) -> bool {
        self.side == Side::Computer && self.computer.is_some()
    }

    fn on_standby(&self) -> bool {
        self.elsewhere() && self.away() && self.fresh.line().is_some_and(|line| line.state == "standby" && line.writes)
    }

    /// The computer shown is away: what it last said, kept on this device, where this window hasn't
    /// read it itself ([`copies`]). Looking at it asks nothing of it.
    fn recall(&mut self, cx: &mut Context<Self>) {
        if !self.elsewhere() || !self.away() || std::mem::replace(&mut self.recalled, true) {
            return;
        }
        let Some(copy) = self.computer.as_ref().and_then(|key| copies::Copies::of(cx).read(key)) else { return };
        if !matches!(self.sections, Reading::Ready(_)) {
            self.sections = Reading::Ready(copy.sections);
        }
        for tab in copy.tabs {
            if self.tabs_read.insert(tab.id) {
                for page in tab.sections {
                    self.put_page(page.id.clone(), Reading::Ready(page), cx);
                }
            }
        }
        self.fresh.recalled(copy.read_at);
    }

    /// The connect acknowledgement only accepts the wake. The computers list tells us
    /// when the original computer can take its edit. Never send it to the current selection.
    fn resume_drafts(&mut self, cx: &mut Context<Self>) {
        if self.drafts.is_empty() { return }
        let Reading::Ready(computers) = &self.computers else { return };
        let ready: Vec<_> = computers.iter().filter(|row| self.drafts.contains_key(&row.key)
            && row.reach == "connected" && !row.is_older()).map(|row| row.key.clone()).collect();
        for key in ready {
            if self.computer.as_ref() == Some(&key) && self.client.is_some() && self.side == Side::Computer {
                if let Some(draft) = self.drafts.remove(&key) {
                    self.act(draft.act, cx);
                }
            } else if let Some(Draft { act: Act::Change { .. }, .. }) = self.drafts.get(&key)
                && let Some((client, _)) = self.computer_client(&key)
                && let Some(Draft { act: Act::Change { at, value, .. }, .. }) = self.drafts.remove(&key)
            {
                // A value edit needs no open sheet. Let it finish even if another
                // computer's page is now selected. The next open re-reads that tab.
                let name = format!("draft-{key}");
                self.run_on(client, name, move |client| client.change_setting_at(
                    &at.section, &at.row, &at.revision, value
                ), move |this, result, _| {
                    match result {
                        Ok(Changed::Done(_)) => {}
                        Ok(Changed::Stale { message, .. }) => this.problem = Some(message.into()),
                        Err(error) => this.problem = Some(said(&error).into()),
                    }
                }, cx);
            }
        }
    }

    /// The computer shown is away or being reached: what was read from it before is still shown.
    fn away(&self) -> bool {
        matches!(self.standing, Standing::Not { away: true, .. })
    }

    /// What was read of it can be drawn: it's reached, or it's away and its sections were read
    /// before.
    fn kept_page(&self) -> bool {
        self.standing == Standing::Reached || self.away() && matches!(self.sections, Reading::Ready(_))
    }

    /// Its page is drawn: it's reached, or it's away with its sections kept and the box's line
    /// to say so (a box without one: its older words in place of the page).
    fn shows_page(&self) -> bool {
        self.standing == Standing::Reached || self.kept_page() && self.fresh.line().is_some()
    }

    /// The computer shown is a rented sandbox whose plan runs: asleep, waking, updating or awake.
    fn rented(&self) -> bool {
        self.elsewhere() && self.shown_computer().and_then(|computer| computer.sandbox.as_ref()).is_some_and(|sandbox| (sandbox.ready() || sandbox.state == "renewal_failed") && !sandbox.only_its_plan())
    }

    /// Where nothing was read of a rented sandbox's tab `open` yet: a row in its place, as high as
    /// the one that comes, with why and the one way on.
    fn unread_row(&self, open: &str) -> Row {
        // (Not answering at all is said under its name.)
        let unanswered = || format!("{} didn’t answer.", self.computer_name());
        let again = |why: String| (if self.fresh.line().is_some() { unanswered() } else { why }, Some(("Try Again".to_owned(), Act::ReadAgain)));
        let (words, way) = match (&self.standing, self.fresh.line()) {
            (Standing::Not { away: false, words, .. }, _) => (words.clone(), None),
            (Standing::Reached, _) => match (&self.sections, self.tab_waiting(open)) {
                (Reading::Failed(why), _) => again(why.clone()),
                (_, Some(Waiting::Failed(why))) => again(why),
                (_, Some(Waiting::Unanswered)) => again(unanswered()),
                _ => ("Reading…".into(), None),
            },
            (_, Some(line)) => (line.detail.clone().unwrap_or_else(|| line.words.clone()), line.retry.clone().filter(|_| !self.fresh.is_retrying()).map(|label| (label, Act::Wake))),
            // (The box's line is on its way: only its room.)
            _ => ("\u{a0}".into(), None),
        };
        // (Overview's is where Storage's comes, over what's known without it.)
        let (key, tab) = if open == OVERVIEW { (described::key("storage"), "storage") } else { ("row-unread".into(), open) };
        let title = layout::tab_called(tab).map_or(tab, |tab| tab.title);
        Row::new(key, title, words, way.map_or(Control::None, |(label, act)| Control::Buttons(vec![Push::new(label, act)])))
    }

    /// What's said under the name of the computer shown. Away: how old what's shown is, only this view
    /// knows; with nothing of it to show, none is claimed.
    pub fn head_said(&self, cx: &App) -> Option<crate::computers::Head> {
        let page = self.computers_page.as_ref()?.read(cx);
        let mut head = page.head(self.computer_key());
        if self.rented() && !page.shows_switch() {
            // (Waking as your computers' list has it, else as asked from here, else as it stands.)
            let waking = self.shown_computer().and_then(|computer| computer.sandbox.as_ref()?.bot_status.as_ref()).filter(|status| !status.asleep).map(|status| status.words.clone());
            let asked = || self.fresh.line().and_then(|line| line.retrying.clone().filter(|_| self.fresh.is_retrying()).or_else(|| Some(line.words.clone())));
            if let Some(words) = waking.or_else(asked) {
                head.words = words;
            }
            return Some(head);
        }
        if page.says_away() && !page.shows_switch() {
            match self.fresh.line().and_then(|line| line.away.as_ref()) {
                Some(away) => head.words = away.line.clone(),
                None if !self.open_has_data() => head.words = String::new(),
                None => {}
            }
        }
        Some(head)
    }

    /// The open tab has something read to show.
    fn open_has_data(&self) -> bool {
        self.tabs_read.contains(&self.section)
    }

    /// What a read of the computer shown came to: an answer makes what's shown new and the line
    /// go; none keeps what was read and asks the window's box for the line, and it's tried again
    /// quietly. (A box that answered no answered.)
    fn heard<T>(&mut self, read: &kuvo_box::Result<T>, cx: &mut Context<Self>) {
        if !self.elsewhere() {
            return;
        }
        match read {
            Ok(_) => {
                self.waiting_since = None;
                // (Tests and shots go by their own clock.)
                let now = if self.live { crate::time::now_ms() } else { self.now.unwrap_or_else(crate::time::now_ms) };
                self.fresh.answered(now);
                self.tasks.remove("stale-again");
            }
            Err(error) if unanswered(error) => {
                if self.fresh.is_retrying() {
                    self.fresh.tried(self.open_has_data());
                } else {
                    self.fresh.failed(self.open_has_data());
                }
                self.ask_line(cx);
                self.again(cx);
            }
            // (It answered, with a no: nothing new of its reach; a try under way is over.)
            Err(_) => self.fresh.settle_retry(),
        }
    }

    /// Asks the window's box for the line, where what's to be said changed: it knows whether the
    /// computer is away, and words it.
    fn ask_line(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.computer.clone() else { return };
        let Some(ask) = self.fresh.ask() else { return };
        self.fresh.asking(ask.clone());
        let home = self.home.clone();
        let zone = crate::stale::zone();
        let asked = ask.clone();
        self.run_on(home, "stale-line", move |client| client.stale_line(&key, asked.seen, asked.since, asked.tried, &zone), move |this, read, _cx| {
            let line = match read {
                Ok(line) => line,
                Err(error) if ask.tried && this.fresh.line().is_some_and(|line| matches!(line.state.as_str(), "wake" | "standby")) => this.fresh.line().cloned().map(|mut line| {
                    line.words = said(&error);
                    line.retry = Some("Retry".into());
                    line
                }),
                Err(_) => None,
            };
            // COMPAT(2027-06-30): boxes up to 0.8.0-beta.107 say it's waking, for the app that wakes it
            // as its page opens. It sleeps until the user presses Wake.
            let wakes = this.shown_computer().and_then(|row| row.sandbox.as_ref()?.bot_status.as_ref()).is_some_and(|status| !status.asleep);
            let line = line.map(|mut line| {
                if line.state == "wake" && line.retry.is_none() && !wakes {
                    line.words = "Asleep".into();
                    line.retry = Some("Wake".into());
                }
                line
            });
            this.fresh.take(&ask, line);
        }, cx);
    }

    /// A read on its way past [`crate::stale::SLOW`], with something shown: it says it's updating.
    fn watch_slow(&mut self, cx: &mut Context<Self>) {
        if !self.live || !self.fresh.has_data() || self.waiting_since.is_some() {
            return;
        }
        self.waiting_since = Some(std::time::Instant::now());
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(crate::stale::SLOW).await;
            this.update(cx, |this, cx| {
                if !this.pending.is_empty() && this.waiting_since.is_some_and(|since| since.elapsed() >= crate::stale::SLOW) {
                    this.fresh.slow();
                    this.ask_line(cx);
                    this.rebuild(cx);
                }
            })
            .ok();
        });
        self.tasks.insert("stale-slow".into(), task);
    }

    /// Tried again quietly in a while, where the last read got no answer (a computer that's away
    /// is reached again by the box itself).
    fn again(&mut self, cx: &mut Context<Self>) {
        if !self.live || self.away() || !self.fresh.needs_again() {
            return;
        }
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(crate::stale::AGAIN).await;
            this.update(cx, |this, cx| {
                if this.elsewhere() && this.fresh.needs_again() {
                    // ("Tried just now" was a while ago.)
                    this.fresh.untried();
                    this.refresh(cx);
                }
            })
            .ok();
        });
        self.tasks.insert("stale-again".into(), task);
    }

    /// Reads the computer shown again, afresh (a follow under way is started again).
    fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.tasks.contains_key("tab-read") { return; }
        self.follow.clear();
        self.stop_tab();
        self.tasks.retain(|name, _| !name.starts_with("follow-"));
        self.reading_sections = false;
        if matches!(self.sections, Reading::Ready(_)) {
            self.read_shown(cx);
        } else {
            self.read_sections(cx);
        }
    }

    /// Try Again on the line: Refreshing… until it's read; where the box says the computer is
    /// away, the box is asked to reach it again (it shows once it's back).
    pub fn try_again(&mut self, cx: &mut Context<Self>) {
        if !self.elsewhere() || self.fresh.is_retrying() {
            return;
        }
        self.fresh.retrying();
        self.rebuild(cx);
        if self.client.is_none() {
            let Some(key) = self.computer.clone() else { return };
            let home = self.home.clone();
            self.run_on(home, "stale-retry", move |client| client.connect_computer(&key), |this, done, cx| {
                if !this.fresh.is_retrying() {
                    return;
                }
                // (Being reached: Refreshing… until it's listed back, or away again.)
                if done.is_ok() {
                    this.reaching = Some(this.shown_computer().is_some_and(|row| row.reach == "connecting"));
                    this.give_up_reaching(cx);
                } else {
                    this.tried_reaching(cx);
                }
            }, cx);
            return;
        }
        self.refresh(cx);
    }

    /// Try Again's reaching ended without it coming back.
    fn tried_reaching(&mut self, cx: &mut Context<Self>) {
        self.reaching = None;
        self.tasks.remove("stale-reaching");
        if self.fresh.is_retrying() {
            self.fresh.tried(self.open_has_data());
            self.fresh.ask_again();
            self.ask_line(cx);
        }
    }

    /// Give the box its reconnect window (20 seconds) or its rental wake window
    /// (two minutes), plus a moment for a late computer list.
    fn give_up_reaching(&mut self, cx: &mut Context<Self>) {
        let rental = self.fresh.line().is_some_and(|line| matches!(line.state.as_str(), "wake" | "standby"));
        if !self.live && !rental {
            return;
        }
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(if rental { 125 } else { 25 })).await;
            this.update(cx, |this, cx| {
                if this.reaching.is_some() {
                    this.tried_reaching(cx);
                    this.rebuild(cx);
                }
            })
            .ok();
        });
        self.tasks.insert("stale-reaching".into(), task);
    }

    /// The line as drawn on the page shown (for tests): its words, and whether its changes stay on.
    pub fn stale_line(&self) -> Option<(String, bool)> {
        self.fresh.line().filter(|_| self.elsewhere()).map(|line| (line.words.clone(), line.writes))
    }

    /// Whether a row on the page open has a control that changes its computer, drawn on (for
    /// tests).
    pub fn row_changes(&self, key: &str) -> Option<bool> {
        self.items.iter().flat_map(Item::rows).find(|row| row.key == key).map(Row::changes)
    }

    /// Whether Try Again is under way on the page shown.
    pub fn stale_retrying(&self) -> bool {
        self.fresh.is_retrying()
    }

    pub(crate) fn fresh_retrying(&self) -> bool {
        self.fresh.is_retrying()
    }

    /// A read of the computer shown on its way past a moment (the shots, which wait for nothing).
    pub fn show_slow(&mut self, cx: &mut Context<Self>) {
        self.fresh.slow();
        self.ask_line(cx);
        self.rebuild(cx);
    }

    /// Try Again under way, as pressed (the shots).
    pub fn show_retrying(&mut self, cx: &mut Context<Self>) {
        self.fresh.retrying();
        self.rebuild(cx);
    }

    // MARK: Reading

    fn run<T: Send + 'static>(
        &mut self,
        name: impl Into<String>,
        work: impl FnOnce(&BoxClient) -> T + Send + 'static,
        then: impl FnOnce(&mut SettingsView, T, &mut Context<SettingsView>) + 'static,
        cx: &mut Context<Self>,
    ) {
        let Some(client) = self.client.clone() else { return };
        let name = name.into();
        if !self.elsewhere() {
            return self.run_on(client, name, work, then, cx);
        }
        // (Another computer's: a read on its way past a moment says it's updating, #994.)
        self.pending.insert(name.clone());
        self.watch_slow(cx);
        let ended = name.clone();
        self.run_on(client, name, work, move |this, done, cx| {
            this.pending.remove(&ended);
            then(this, done, cx);
            if this.pending.is_empty() {
                this.waiting_since = None;
                this.fresh.settled();
            }
        }, cx);
    }

    /// As `run`, asking `client` (the window's computer's, for what's the same on all yours).
    fn run_on<T: Send + 'static>(
        &mut self,
        client: BoxClient,
        name: impl Into<String>,
        work: impl FnOnce(&BoxClient) -> T + Send + 'static,
        then: impl FnOnce(&mut SettingsView, T, &mut Context<SettingsView>) + 'static,
        cx: &mut Context<Self>,
    ) {
        let name = name.into();
        let live = self.live;
        let started = crate::live::run(
            self,
            live,
            cx,
            move || work(&client),
            move |this, done, cx| {
                then(this, done, cx);
                this.rebuild(cx);
            },
        );
        if let Some(task) = started.into_task() {
            self.tasks.insert(name, task);
        }
    }

    /// Asks the computer's box what its sections are, then reads the page open (and, while
    /// searching, every page).
    fn read_sections(&mut self, cx: &mut Context<Self>) {
        // Another computer's box is asked what it is first, as the window's was when it opened:
        // one older than this app needs is held, and says so.
        let other = self.computer.is_some();
        self.reading_sections = true;
        self.run(
            "sections",
            move |client| {
                if other {
                    client.connect()?;
                }
                client.settings_sections()
            },
            move |this, read: kuvo_box::Result<Vec<Section>>, cx| {
                this.reading_sections = false;
                this.heard(&read, cx);
                if let (Ok(sections), Some(key)) = (&read, this.computer.as_ref().filter(|_| other)) {
                    copies::Copies::of(cx).keep_sections(key, sections);
                }
                this.sections = match (read, &this.sections) {
                    (Ok(sections), _) => Reading::Ready(sections),
                    (Err(_), Reading::Ready(sections)) => Reading::Ready(sections.clone()),
                    (Err(error), _) => Reading::Failed(said(&error)),
                };
                this.settle(cx);
                this.read_shown(cx);
            },
            cx,
        );
    }

    fn held(&self) -> bool {
        self.client.as_ref().is_none_or(|client| client.gate().is_held())
    }

    fn read_tray(&mut self, cx: &mut Context<Self>) {
        self.tasks.remove("follow-tray");
        self.tray = Reading::NotYet;
        self.run_on(self.home.clone(), "read-tray", |home| home.tray(), |this, read, cx| {
            this.tray = match read {
                Ok(value) => Reading::Ready(value),
                Err(error) => Reading::Failed(said(&error)),
            };
            if this.live && this.visible && !this.covered && this.home.streams() && matches!(this.tray, Reading::Ready(Some(_))) {
                let follow = this.home.follow_tray();
                let task = cx.spawn(async move |this, cx| {
                    while let Ok(update) = follow.updates().recv().await {
                        if this.update(cx, |this, cx| {
                            this.tray = match update {
                                Followed::Now(value) => Reading::Ready(Some(value)),
                                Followed::Failed(error) => Reading::Failed(said(&error)),
                            };
                            this.rebuild(cx);
                        }).is_err() { break; }
                    }
                });
                this.tasks.insert("follow-tray".into(), task);
            }
        }, cx);
    }

    fn read_analytics(&mut self, cx: &mut Context<Self>) {
        self.run_on(self.home.clone(), "read-analytics", |home| home.analytics(), |this, read, cx| {
            this.analytics = reading(read, &this.analytics);
            this.follow_analytics(cx);
        }, cx);
    }

    /// While the main computer hasn't said how the usage switch stands, it's read again until it has.
    fn follow_analytics(&mut self, cx: &mut Context<Self>) {
        self.tasks.remove("follow-analytics");
        let waiting = matches!(&self.analytics, Reading::Ready(analytics) if analytics.why.as_deref() == Some("waiting"));
        if !waiting || self.covered {
            return;
        }
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(3)).await;
            let _ = this.update(cx, |this, cx| if this.visible && this.side == Side::Yours && this.yours == "general" {
                this.read_analytics(cx);
            });
        });
        self.tasks.insert("follow-analytics".into(), task);
    }

    /// Reads what the page open is drawn from: a computer's tab's sections, or the shared ones on
    /// a topic (the rest of a topic reads nothing). Its box's sections are asked for first, where
    /// they aren't read yet or couldn't be the last time.
    fn read_open(&mut self, cx: &mut Context<Self>) {
        if self.side == Side::Yours && self.yours == "general" {
            self.read_tray(cx);
        } else {
            self.tasks.remove("read-tray");
            self.tasks.remove("follow-tray");
        }
        if self.side == Side::Yours && self.yours == "notifications" {
            self.read_plan_notices(true, cx);
            self.read_notifications_refused(cx);
        }
        if self.side == Side::Yours && self.yours == "general" {
            self.read_analytics(cx);
        }
        // Account: the setup's account, read again as it opens (a purchase made anywhere shows).
        if let Some(account) = self.account_page().cloned() {
            account.update(cx, |account, cx| account.shown(cx));
        }
        self.read_aways(cx);
        // (What the sidebar says beside Accounts, whichever page is open; the open one is read below.)
        if self.yours != "accounts" || self.side != Side::Yours {
            self.read_accounts(cx);
        }
        let shares = self.side == Side::Yours && layout::shared_on(&self.yours).next().is_some();
        if (self.side != Side::Computer && !shares) || self.held() {
            self.rebuild(cx);
            return;
        }
        if !matches!(self.sections, Reading::Ready(_)) {
            if !self.reading_sections {
                self.read_sections(cx);
            }
            return;
        }
        self.read_shown(cx);
    }

    /// Reads the sections of the page open.
    fn read_shown(&mut self, cx: &mut Context<Self>) {
        self.stop_unshown_follows();
        let open = self.section().to_owned();
        if self.reads_whole_tabs() {
            if open == "vault" {
                self.read_section("browser", cx);
                self.read_old_sign_ins(cx);
            }
            return self.read_tab(open, cx);
        }

        if let Some(entry) = self.entries(self.side).into_iter().find(|entry| entry.id == open) {
            for section in entry.sections {
                self.read_entry(&section, cx);
            }
        }
    }

    /// Follow a tab's first described section, and all of a topic's: another computer may change them.
    fn followed(&self) -> Vec<String> {
        let Some(entry) = self.entries(self.side).into_iter().find(|entry| entry.id == self.section()) else { return Vec::new() };
        if entry.id == "vault" { return vec!["browser".into()]; }
        entry.sections.into_iter().filter(|section| section.drawn == Drawn::Described).take(if self.side == Side::Yours { usize::MAX } else { 1 }).map(|section| section.id).collect()
    }

    /// Don't keep a follow whose section is no longer shown, including after its box relists
    /// the sections on this tab.
    fn stop_unshown_follows(&mut self) {
        // (A tab followed whole that isn't the one open now, and what waited for it.)
        if self.tab_follow.as_ref().is_some_and(|(tab, _)| !self.reads_whole_tabs() || *tab != self.section())
            || self.tab_wait.as_ref().is_some_and(|(tab, _)| !self.reads_whole_tabs() || *tab != self.section())
        {
            self.stop_tab();
        }
        let followed = self.followed();
        let tasks = &mut self.tasks;
        self.follow.retain(|section, _| {
            let keep = followed.contains(section);
            if !keep { tasks.remove(&format!("follow-{section}")); }
            keep
        });
    }

    /// Reads the section `id` of the computer shown (one it hasn't, nothing).
    fn read_section(&mut self, id: &str, cx: &mut Context<Self>) {
        let section = self.entries(Side::Computer).into_iter().chain(self.entries(Side::Yours)).flat_map(|entry| entry.sections).find(|section| section.id == id);
        if let Some(section) = section {
            self.read_entry(&section, cx);
        }
    }

    fn read_entry(&mut self, section: &Entry, cx: &mut Context<Self>) {
        if section.drawn != Drawn::Described {
            return;
        }
        if section.id == "vault" {
            self.read_old_sign_ins(cx);
        }
        self.read_page(&section.id, cx);
    }

    pub(crate) fn hidden(&mut self) {
        self.visible = false;
        self.projects = Default::default();
        self.stop_page_feeds();
    }

    /// Keep the current tab, drafts and any open project review when the
    /// window is covered. Only the readers have to be made again.
    pub(crate) fn set_covered(&mut self, covered: bool, cx: &mut Context<Self>) {
        if self.covered == covered { return; }
        self.covered = covered;
        if !self.visible { return; }
        self.set_projects_visible(!covered, cx);
        if covered {
            self.stop_page_feeds();
        } else {
            self.shown(cx);
        }
    }

    fn stop_page_feeds(&mut self) {
        self.stop_tab();
        for (id, _) in self.follow.drain() {
            self.tasks.remove(&format!("follow-{id}"));
        }
        self.tasks.remove("follow-tray");
        self.tasks.remove("follow-analytics");
        self.tasks.remove(FOLLOW_ACCOUNTS);
    }

    // MARK: Whole tabs (`settings.tabs`)

    /// The page open is a computer's tab, answered whole by its box.
    fn reads_whole_tabs(&self) -> bool {
        self.side == Side::Computer || self.section() == "vault"
    }

    /// A change to `section` is drawn once its whole tab is read again.
    fn reads_whole(&self, section: &str) -> bool {
        self.reads_whole_tabs() && (section == "vault" || !layout::off_tabs(section))
    }

    /// How the tab open waits, where it's one read whole that hasn't been read yet.
    fn tab_waiting(&self, tab: &str) -> Option<Waiting> {
        if !self.reads_whole_tabs() || self.tabs_read.contains(tab) {
            return None;
        }
        Some(self.tab_wait.as_ref().filter(|(waiting, _)| waiting == tab).map_or(Waiting::Reading, |(_, wait)| wait.clone()))
    }

    /// Reads the tab open whole: followed while it's shown where the box streams, else asked once
    /// (and again after the box's `retryAfter` while it's shown).
    fn read_tab(&mut self, tab: String, cx: &mut Context<Self>) {
        if self.covered { return; }
        let Some(client) = self.client.clone() else { return };
        if !(self.live && client.streams()) {
            return self.ask_tab(tab, cx);
        }
        if self.tab_follow.as_ref().is_some_and(|(followed, _)| *followed == tab) {
            return;
        }
        self.start_waiting(&tab, cx);
        let follow = client.follow_settings_tab(&tab);
        let updates = follow.updates().clone();
        self.tab_follow = Some((tab.clone(), follow));
        let task = cx.spawn(async move |this, cx| {
            while let Ok(update) = updates.recv().await {
                let read = match update {
                    Followed::Now(answer) => Ok(answer),
                    Followed::Failed(error) => Err(error),
                };
                if this.update(cx, |this, cx| {
                    this.take_tab(&tab, read, cx);
                    this.rebuild(cx);
                }).is_err() {
                    break;
                }
            }
        });
        self.tasks.insert("tab-follow".into(), task);
    }

    /// Asks for the tab whole, once: behind the window, so a computer that's slow to answer holds
    /// nothing up (the page draws its wait meanwhile).
    fn ask_tab(&mut self, tab: String, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else { return };
        if self.tasks.contains_key("tab-read") { return; }
        self.start_waiting(&tab, cx);
        let name = format!("tab-{tab}");
        if self.elsewhere() {
            self.pending.insert(name.clone());
            self.watch_slow(cx);
        }
        let asked = tab.clone();
        let task = cx.spawn(async move |this, cx| {
            let read = match client.settings_tab_later(&asked) {
                Some(later) => later.await,
                None => cx.background_executor().spawn(async move { client.settings_tab(&asked) }).await,
            };
            this.update(cx, |this, cx| {
                this.tasks.remove("tab-read");
                if this.pending.remove(&name) && this.pending.is_empty() {
                    this.waiting_since = None;
                    this.fresh.settled();
                }
                // This reply can predate the write. Join all changes during
                // the read into one fresh request before unlocking the rows.
                if std::mem::take(&mut this.refresh_after_write) {
                    return this.ask_tab(tab, cx);
                }
                this.take_tab(&tab, read, cx);
                this.rebuild(cx);
            })
            .ok();
        });
        self.tasks.insert("tab-read".into(), task);
    }

    /// A tab not read yet is asked for: "Reading…" (quiet its first moment), then past
    /// [`UNANSWERED`], Try Again.
    fn start_waiting(&mut self, tab: &str, cx: &mut Context<Self>) {
        if self.tabs_read.contains(tab) || self.tab_wait.as_ref().is_some_and(|(waiting, wait)| waiting == tab && *wait == Waiting::Reading) {
            return;
        }
        self.tab_wait = Some((tab.to_owned(), Waiting::Reading));
        let tab = tab.to_owned();
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(UNANSWERED).await;
            this.update(cx, |this, cx| {
                if let Some((waiting, wait)) = &mut this.tab_wait
                    && *waiting == tab
                    && *wait == Waiting::Reading
                    && !this.tabs_read.contains(&tab)
                {
                    *wait = Waiting::Unanswered;
                    this.rebuild(cx);
                }
            })
            .ok();
        });
        self.tasks.insert("tab-unanswered".into(), task);
    }

    /// What reading a tab whole came to: every section it has, drawn at once; or what's said in
    /// place of it.
    fn take_tab(&mut self, tab: &str, read: kuvo_box::Result<kuvo_box::settings_pages::Tab>, cx: &mut Context<Self>) {
        self.heard(&read, cx);
        // (Rows whose change waited for it are done with, however it came out.)
        for key in std::mem::take(&mut self.awaiting_tab) {
            self.done(&key);
        }
        match read {
            Ok(answer) => {
                // Older computers reported a deadline as a finished warning page.
                // Keep any last good copy and follow again for the missing section.
                self.tasks.remove("tab-again");
                if let Some(key) = self.computer.as_ref().filter(|_| self.elsewhere()) {
                    copies::Copies::of(cx).keep_tab(key, &answer);
                }
                let legacy = answer.sections.iter().any(|page| page.timed_out);
                for page in answer.sections {
                    if page.timed_out { continue; }
                    self.put_page(page.id.clone(), Reading::Ready(page), cx);
                }
                self.tabs_read.insert(tab.to_owned());
                if self.tab_wait.as_ref().is_some_and(|(waiting, _)| waiting == tab) {
                    self.tab_wait = None;
                    self.tasks.remove("tab-unanswered");
                }
                // Without streaming, read again when the box says, while it's on screen.
                let following = self.tab_follow.as_ref().is_some_and(|(followed, _)| followed == tab);
                let retry = if legacy { Some(1000) } else { answer.retry_after.filter(|_| !following && self.live) };
                if let Some(after) = retry {
                    let tab = tab.to_owned();
                    let task = cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(Duration::from_millis(after.max(1000))).await;
                        this.update(cx, |this, cx| {
                            if this.visible && this.reads_whole_tabs() && this.section() == tab {
                                if following { this.try_again_tab(cx); } else { this.ask_tab(tab, cx); }
                            }
                        })
                        .ok();
                    });
                    self.tasks.insert("tab-again".into(), task);
                }
            }
            // Read before: it stays as it was (another computer's says how old it is).
            Err(_) if self.tabs_read.contains(tab) => {}
            // No answer yet: still waiting, Try Again once it's been long enough.
            Err(error) if unanswered(&error) => {}
            Err(error) => {
                if self.tab_wait.as_ref().is_some_and(|(waiting, _)| waiting == tab) {
                    self.tab_wait = Some((tab.to_owned(), Waiting::Failed(said(&error))));
                    self.tasks.remove("tab-unanswered");
                }
            }
        }
    }

    /// Stops reading the tab open (another computer, another tab, or off screen).
    fn stop_tab(&mut self) {
        self.refresh_after_write = false;
        self.tab_follow = None;
        self.tab_wait = None;
        for name in ["tab-follow", "tab-read", "tab-again", "tab-unanswered"] {
            self.tasks.remove(name);
        }
        for key in std::mem::take(&mut self.awaiting_tab) {
            self.done(&key);
        }
    }

    /// A warning belongs to the view that showed it. Ask the same computer
    /// again and keep the current selection, query and fields.
    fn retry_read(&mut self, cx: &mut Context<Self>) {
        if self.is_searching() {
            self.ask_everywhere(cx);
            self.rebuild(cx);
        } else if !matches!(self.sections, Reading::Ready(_)) && self.side == Side::Computer {
            if !self.reading_sections { self.read_sections(cx); }
        } else if self.reads_whole_tabs() {
            if self.section() == "vault" && matches!(self.pages.get("browser"), Some(Reading::Failed(_))) {
                self.follow.remove("browser");
                self.tasks.remove("follow-browser");
                self.read_section("browser", cx);
            }
            self.try_again_tab(cx);
        } else {
            self.follow.clear();
            self.tasks.retain(|name, _| !name.starts_with("follow-"));
            self.read_open(cx);
        }
    }

    /// Try Again, on a tab its computer didn't answer for.
    pub fn try_again_tab(&mut self, cx: &mut Context<Self>) {
        if !self.reads_whole_tabs() {
            return;
        }
        let tab = self.section().to_owned();
        if self.tasks.contains_key("tab-read") {
            // Rejoin this request, including its existing transport cancellation.
            self.tab_wait = None;
            self.start_waiting(&tab,cx);
            self.rebuild(cx);
            return;
        }
        self.tab_wait = None;
        self.tab_follow = None;
        self.tasks.remove("tab-follow");
        self.tasks.remove("tab-again");
        self.read_tab(tab, cx);
        self.rebuild(cx);
    }

    /// A change to a row was answered: where its tab is read whole, the row stays busy until the
    /// whole tab is read again; else it's done.
    fn done_at(&mut self, key: &str, section: &str) {
        if self.reads_whole(section) {
            if !self.awaiting_tab.iter().any(|waiting| waiting == key) {
                self.awaiting_tab.push(key.to_owned());
            }
        } else {
            self.done(key);
        }
    }

    /// What the box says an action on the page `section` is, as read.
    fn action_said(&self, section: &str, row: &str, action: &str) -> Option<&kuvo_box::settings_pages::Action> {
        let Some(Reading::Ready(page)) = self.pages.get(section) else { return None };
        page.row(row)?.find_action(action)
    }

    /// Reads a page its box describes. The one open is followed as it changes instead (another
    /// client's change, an agent's), where the app runs against a box that streams.
    fn read_page(&mut self, section: &str, cx: &mut Context<Self>) {
        if self.covered { return; }
        if section == layout::EVERY_ACCOUNT {
            if let Reading::Ready(_) = &self.accounts {
                self.put_page(section.to_owned(), self.accounts.clone(), cx);
            }
            return self.read_accounts(cx);
        }
        let Some(client) = self.client.clone() else { return };
        if section == "vault" && self.section() == "vault" {
            return self.try_again_tab(cx);
        }
        let id = section.to_owned();
        if self.live && client.streams() && self.followed().iter().any(|id| id == section) {
            if self.follow.contains_key(section) {
                return;
            }
            let follow = client.follow_settings_page(section);
            let updates = follow.updates().clone();
            self.follow.insert(id.clone(), follow);
            let task = cx.spawn(async move |this, cx| {
                while let Ok(update) = updates.recv().await {
                    let read = match update {
                        Followed::Now(page) => Ok(page),
                        Followed::Failed(error) => Err(error),
                    };
                    let took = this.update(cx, |this, cx| {
                        this.take_page(&id, read, cx);
                        this.rebuild(cx);
                    });
                    if took.is_err() {
                        break;
                    }
                }
            });
            self.tasks.insert(format!("follow-{section}"), task);
            return;
        }
        self.run(format!("page-{section}"), { let id = id.clone(); move |client| client.settings_page(&id) }, move |this, read, cx| this.take_page(&id, read, cx), cx);
    }

    /// Reads your accounts on all your computers from the window's own, whichever computer is
    /// shown: followed while Settings is on screen, for the page and for its name in the sidebar.
    fn read_accounts(&mut self, cx: &mut Context<Self>) {
        if self.covered { return; }
        let home = self.home.clone();
        if home.gate().is_held() {
            return;
        }
        if !(self.live && home.streams()) {
            self.run_on(home, "page-every-account", |client| client.settings_page(layout::EVERY_ACCOUNT), |this, read, cx| this.take_accounts(read, cx), cx);
            return;
        }
        if self.tasks.contains_key(FOLLOW_ACCOUNTS) {
            return;
        }
        let follow = home.follow_settings_page(layout::EVERY_ACCOUNT);
        let task = cx.spawn(async move |this, cx| {
            while let Ok(update) = follow.updates().recv().await {
                let read = match update {
                    Followed::Now(page) => Ok(page),
                    Followed::Failed(error) => Err(error),
                };
                if this.update(cx, |this, cx| {
                    this.take_accounts(read, cx);
                    this.rebuild(cx);
                }).is_err() {
                    break;
                }
            }
        });
        self.tasks.insert(FOLLOW_ACCOUNTS.into(), task);
    }

    fn take_accounts(&mut self, read: kuvo_box::Result<Page>, cx: &mut Context<Self>) {
        self.let_go_of_signed_in(cx);
        // (Another computer's settings are open: kept for when they aren't.)
        if self.computer.is_some() {
            self.accounts = reading(read, &self.accounts);
            return cx.notify();
        }
        self.take_page(layout::EVERY_ACCOUNT, read, cx);
    }

    /// What `topic` says beside its name in the sidebar, where something there needs you.
    pub fn needs(&self, topic: &str) -> Option<&str> {
        match &self.accounts {
            Reading::Ready(page) if topic == "accounts" => page.needs.as_deref(),
            _ => None,
        }
    }

    /// A page as it's read now (its lists are built again from it), read whole with its tab or by
    /// itself. A sheet open over it keeps no value the page no longer offers: one that only shows
    /// such a value closes (an integration signed out from another computer).
    fn put_page(&mut self, section: String, page: Reading<Page>, cx: &mut Context<Self>) {
        self.page_stamp += 1;
        if let (Some(sheet), Reading::Ready(page)) = (&self.form, &page)
            && sheet.read(cx).section() == section
            && sheet.update(cx, |sheet, cx| sheet.page_read(page, cx))
        {
            self.form = None;
            self.form_events = None;
        }
        if section == layout::EVERY_ACCOUNT && let Reading::Ready(page) = &page {
            self.let_go_of_refusal(page);
        }
        if section == layout::EVERY_ACCOUNT && self.computer.is_none() {
            self.accounts = page.clone();
        }
        // (The app that updates itself goes by the same choice of betas as the computers.)
        if let Reading::Ready(page) = &page
            && section == UPDATES
            && let Some(updates) = Updates::get(cx)
        {
            updates.update(cx, |updates, cx| updates.chosen(page, cx));
        }
        let accounts = section == layout::EVERY_ACCOUNT;
        let vault = section == "vault";
        self.pages.insert(section, page);
        if vault && let Some(sheet) = self.vault_sheet.clone() {
            let bots = self.vault_bots();
            sheet.update(cx, |sheet, cx| sheet.bots_are(bots, cx));
        }
        if accounts {
            self.do_asked_of_accounts(cx);
        }
    }

    /// What was refused of an account isn't said of it once `page` has it changed, or no longer has
    /// it. (One of a computer still being asked may only not be there yet.)
    fn let_go_of_refusal(&mut self, page: &Page) {
        let Some(refused) = self.problem.as_ref().and_then(|problem| problem.row.as_deref()) else { return };
        let Some(Reading::Ready(before)) = self.pages.get(layout::EVERY_ACCOUNT) else { return };
        let is_it = |row: &&kuvo_box::settings_pages::Row| described::key(&row.id) == refused;
        let Some(was) = before.rows().find(is_it) else { return };
        let holds = match page.rows().find(is_it) {
            Some(now) => now.revision == was.revision,
            None => page.row("checking").is_some(),
        };
        if !holds {
            self.problem = None;
        }
    }

    /// What was asked of Accounts, once it says (a computer it's still asking may be the one).
    fn do_asked_of_accounts(&mut self, cx: &mut Context<Self>) {
        if self.asked_of_accounts.is_none() {
            return;
        }
        if self.place() != ACCOUNTS {
            self.asked_of_accounts = None;
            return;
        }
        let Reading::Ready(page) = &self.accounts else { return };
        let asking = page.row("checking").is_some();
        let found = self.asked_of_accounts.as_ref().and_then(|asked| described::account_row(page, &asked.account, &asked.computer));
        if found.is_some() || !asking {
            self.asked_of_accounts = None;
        }
        if let Some(row) = found {
            self.reveal = Some((ACCOUNTS.to_owned(), row));
            self.reveal_found();
            cx.notify();
        }
    }

    fn take_page(&mut self, section: &str, read: kuvo_box::Result<Page>, cx: &mut Context<Self>) {
        self.heard(&read, cx);
        // (As it was stays there meanwhile: what was refused of an account is held against it.)
        let page = reading(read, self.pages.get(section).unwrap_or(&Reading::NotYet));
        self.put_page(section.to_owned(), page, cx);
    }

    // MARK: Changes

    /// `row` drawn as while a press of it is under way (pictures: there every press is answered at once).
    #[cfg(feature = "stand-in")]
    pub fn draw_busy(&mut self, row: &str, words: &str, cx: &mut Context<Self>) {
        self.set_busy(&described::key(row), words);
        self.rebuild(cx);
    }

    /// `row` drawn as once a change of it was refused (pictures).
    #[cfg(feature = "stand-in")]
    pub fn draw_refused(&mut self, row: &str, words: &str, cx: &mut Context<Self>) {
        self.refuse(row, words.to_owned());
        self.rebuild(cx);
    }

    fn set_busy(&mut self, key: &str, words: &str) {
        self.busy.retain(|(busy, _)| busy != key);
        self.busy.push((key.to_owned(), words.to_owned()));
    }

    fn done(&mut self, key: &str) {
        self.busy.retain(|(busy, _)| busy != key);
    }

    /// What the box made of a change to a row it describes: the page as it is now; where the row
    /// had changed since it was read, that page with the box's words over it; else its refusal.
    fn take_changed(&mut self, section: &str, row: &str, done: kuvo_box::Result<Changed>, cx: &mut Context<Self>) {
        // A tab read whole is drawn from its next whole answer alone, never this section's.
        if self.reads_whole(section) {
            match done {
                Ok(Changed::Done(_)) => {
                    self.replacing.retain(|id| id != row);
                    let key = described::key(row);
                    let secret = self.items.iter().any(|item| matches!(item, Item::Row { row, .. } if row.key == key && matches!(row.control, Control::Field { masked: true, .. })));
                    if secret {
                        self.fields.remove(&key);
                    } else if let Some((_, shown, _)) = self.fields.get_mut(&key) {
                        *shown = None;
                    }
                }
                Ok(Changed::Stale { message, .. }) => self.refuse(row, message),
                Err(error) => self.refuse(row, said(&error)),
            }
            if self.tasks.contains_key("tab-read") {
                self.refresh_after_write = true;
                return;
            }
            return self.try_again_tab(cx);
        }
        match done {
            Ok(Changed::Done(page)) => {
                self.replacing.retain(|id| id != row);
                // (A secret's field is let go: what was typed is the box's now, never kept here.)
                let key = described::key(row);
                let secret = self.items.iter().any(|item| matches!(item, Item::Row { row, .. } if row.key == key && matches!(row.control, Control::Field { masked: true, .. })));
                if secret {
                    self.fields.remove(&key);
                } else if let Some((_, shown, _)) = self.fields.get_mut(&key) {
                    *shown = None;
                }
                self.put_page(section.to_owned(), Reading::Ready(page), cx);
            }
            Ok(Changed::Stale { message, page }) => {
                let key = described::key(row);
                // (Said of the row as this page has it.)
                self.put_page(section.to_owned(), Reading::Ready(page), cx);
                if !self.items.iter().any(|item| matches!(item, Item::Row { row, .. } if row.key == key && self.can_save(row, cx))) {
                    self.refuse(row, message);
                }
            }
            Err(error) => {
                let key = described::key(row);
                if self.items.iter().any(|item| matches!(item, Item::Row { row, .. } if row.key == key && self.can_save(row, cx))) {
                    // (Only a refusal's words are for people; what the connection says isn't.)
                    let why = if matches!(error, kuvo_box::Error::Refused(_)) { said(&error) } else { "Kuvo isn’t answering.".into() };
                    self.unsaved.insert(key, Unsaved { words: format!("Not saved. {why} Your words are still here."), meanwhile: false });
                } else {
                    self.refuse(row, said(&error));
                }
                self.read_page(section, cx);
            }
        }
    }

    /// Use the snapshot on screen even if the other computer has since gone away.
    fn save_logs(&mut self, cx: &mut Context<Self>) {
        let Some(preview) = self.logs.as_mut() else { return };
        preview.save_problem = None;
        let logs = preview.text.clone();
        let home = kuvo_box::place::home_folder().unwrap_or_else(std::env::temp_dir);
        let picked = cx.prompt_for_new_path(&home, Some("Kuvo Logs.txt"));
        cx.spawn(async move |this, cx| {
            let error = match picked.await {
                Ok(Ok(Some(path))) => {
                    let bytes = logs.clone();
                    cx.background_executor().spawn(async move {
                        crate::open_shown::write_received(bytes.as_bytes(), &path)
                    }).await.err().map(|e| e.to_string())
                }
                Ok(Err(error)) => Some(error.to_string()),
                _ => None,
            };
            if let Some(error) = error {
                this.update(cx, |this, cx| {
                    if let Some(preview) = &mut this.logs
                        && std::sync::Arc::ptr_eq(&preview.text, &logs)
                    {
                        preview.save_problem = Some(format!("Couldn’t save the logs. {error}"));
                        cx.notify();
                    }
                }).ok();
            }
        }).detach();
    }

    /// A choice of a computer that's away, kept by the window's until that one takes it.
    fn change_away(&mut self, at: At, value: Value, cx: &mut Context<Self>) {
        let key = described::key(&at.row);
        let row = at.row.clone();
        self.set_busy(&key, "Saving…");
        self.run_on(self.home.clone(), key.clone(), move |client| client.change_setting_at(&at.section, &at.row, &at.revision, value), move |this, done, cx| {
            this.done(&key);
            match done {
                Ok(Changed::Done(page)) => this.aways = Reading::Ready(page),
                Ok(Changed::Stale { message, page }) => {
                    this.refuse(&row, message);
                    this.aways = Reading::Ready(page);
                }
                Err(error) => {
                    this.refuse(&row, said(&error));
                    this.read_aways(cx);
                }
            }
        }, cx);
        self.rebuild(cx);
    }

    /// What a row's control asked for.
    pub fn act(&mut self, act: Act, cx: &mut Context<Self>) {
        self.problem = None;
        if let Act::Change { at, value, .. } = &act && at.section == layout::AWAY {
            return self.change_away(at.clone(), value.clone(), cx);
        }
        if self.on_standby() && act.changes_computer() && !matches!(&act, Act::Save { .. } | Act::Picks(_)) {
            // Resolve confirmations and field input first, just as for a connected page.
            let asks = match &act {
                Act::Change { at, asked: false, .. } => at.confirm.is_some(),
                Act::Do { confirm: Some(_), asked: false, .. } => true,
                _ => false,
            };
            if !asks {
                let row = match &act {
                    Act::Change { at, .. } | Act::Do { at, .. } | Act::Folder { at, .. } | Act::Form { at, .. } | Act::Code { at, .. } | Act::Send { at, .. } => Some(described::key(&at.row)),
                    Act::SignIn { account, .. } => Some(described::key(&format!("account-{account}"))),
                    _ => None,
                };
                if let Some(key) = &self.computer {
                    self.drafts.entry(key.clone()).or_insert(Draft { tab: self.section.clone(), row, act });
                    self.try_again(cx);
                }
                return;
            }
        }
        match act {
            Act::Change { at, value, asked } => {
                if let (false, Some(asks)) = (asked, at.confirm.clone()) {
                    self.ask(asks.title, asks.body, asks.button, Act::Change { at, value, asked: true });
                } else {
                    let key = described::key(&at.row);
                    self.set_busy(&key, "Saving…");
                    let to = at.clone();
                    self.run(
                        key.clone(),
                        move |client| client.change_setting_at(&to.section, &to.row, &to.revision, value),
                        move |this, done, cx| {
                            this.done_at(&key, &at.section);
                            this.take_changed(&at.section, &at.row, done, cx);
                        },
                        cx,
                    );
                }
            }
            Act::Do { at, action, confirm, asked } => {
                if let (false, Some(asks)) = (asked, confirm.clone()) {
                    // (Red is for what takes something away: what the box offers as the way on isn't.)
                    let calm = self.action_said(&at.section, &at.row, &action).is_some_and(|said| said.style.as_deref() == Some("primary"));
                    self.ask(asks.title, asks.body, asks.button, Act::Do { at, action, confirm, asked: true });
                    if let Some(asked) = &mut self.confirm { asked.calm = calm; }
                } else {
                    // (Check Now looks for this app too, where it updates itself.)
                    if at.section == UPDATES
                        && action == "look"
                        && let Some(updates) = Updates::get(cx)
                    {
                        updates.update(cx, |updates, cx| if updates.facts().automatic { updates.ask(cx) } else { updates.check_quietly(cx); });
                    }
                    let key = described::key(&at.row);
                    // What lets something use what's yours from now on: Touch ID, or the
                    // computer's password, first; not it, nothing's sent.
                    let verify = self.verified_action(&at.section, &at.row, &action).map(|title| (title, crate::confirm_you::ConfirmYou::of(cx)));
                    // (In the box's words. Sent from the revision it was pressed at, what it asked
                    // first too: the page may have changed under the question since, and the box
                    // then refuses, never doing more than was said.)
                    let words = self.action_said(&at.section, &at.row, &action).and_then(|said| said.busy_words.clone()).unwrap_or_else(|| "Working…".into());
                    self.set_busy(&key, &words);
                    let to = at.clone();
                    let flow_before = self.flow_of(&at.section, &at.row);
                    let log_source = (at.section == "advanced" && at.row == "logs-folder" && action == "show")
                        .then(|| (self.place(), self.computer_name()));
                    self.run(
                        key.clone(),
                        move |client| {
                            if let Some((title, confirm)) = &verify
                                && !confirm.as_ref().is_some_and(|confirm| (confirm.0)(&format!("confirm {title} in Settings")))
                            {
                                return Err(not_confirmed());
                            }
                            client.setting_action_at(&to.section, &to.row, &to.revision, &action)
                        },
                        move |this, done, cx| {
                            if let Some((place, computer)) = log_source
                                && let Ok(Changed::Done(page)) = done.as_ref()
                                && let Some(text) = &page.diagnostic_logs
                            {
                                this.done(&key);
                                if this.place() == place {
                                    this.logs = Some(LogPreview { computer, text: text.as_str().into(), save_problem: None });
                                    this.focus_confirm = true;
                                }
                                return;
                            }
                            this.done_at(&key, &at.section);
                            // (System Settings is open on this Mac: said to the window, which helps
                            // the permission along.)
                            if !this.elsewhere() && at.section == "computer"
                                && let (Ok(Changed::Done(_)), Some(permission)) = (&done, at.row.strip_prefix("allows-"))
                            {
                                cx.emit(Opened { what: permission.to_owned() });
                            }
                            if let Ok(Changed::Done(page)) = &done {
                                this.lead_on(page, cx);
                            }
                            // A flow this started: its page opened here, once (any other client
                            // shows its button).
                            if let Ok(Changed::Done(page)) = &done
                                && let Some(flow) = page.row(&at.row).and_then(|row| row.flow.as_ref())
                                && flow_before.as_deref() != Some(flow.id.as_str())
                                && let Some(address) = sign_in_page(flow)
                            {
                                this.act(Act::OpenSignIn(address), cx);
                            }
                            this.take_changed(&at.section, &at.row, done, cx);
                        },
                        cx,
                    );
                }
            }
            Act::Picks(row) => return self.open_picks(row, cx),
            Act::Send { at, action, values } => {
                let key = described::key(&at.row);
                let words = self.action_said(&at.section, &at.row, &action).and_then(|said| said.busy_words.clone()).unwrap_or_else(|| "Working…".into());
                self.set_busy(&key, &words);
                let to = at.clone();
                self.run(
                    key.clone(),
                    move |client| client.setting_form_at(&to.section, &to.row, &to.revision, &action, &values),
                    move |this, done, cx| {
                        this.done_at(&key, &at.section);
                        let done = match done {
                            Ok(kuvo_box::settings_pages::Sent::Changed(changed)) => Ok(changed),
                            Ok(kuvo_box::settings_pages::Sent::Refused { message, .. }) => {
                                this.refuse(&at.row, message);
                                this.done(&key);
                                return;
                            }
                            Err(error) => Err(error),
                        };
                        if let Ok(Changed::Done(page)) = &done {
                            this.lead_on(page, cx);
                        }
                        this.take_changed(&at.section, &at.row, done, cx);
                    },
                    cx,
                );
            }
            Act::VaultAccess(open, field, mode) => {
                self.act(*open,cx);
                if let Some(sheet)=&self.form {
                    sheet.update(cx,|sheet,cx|sheet.pick(&field,Value::String(mode),cx));
                }
            }
            Act::Form { at, action, form } => self.open_form(at, action, (*form).clone(), cx),
            Act::Code { at, action } => {
                let key = described::key(&at.row);
                let Some(code) = self.codes.get(&key).map(|(field, _)| field.read(cx).text().trim().to_owned()) else { return };
                if code.is_empty() {
                    return;
                }
                self.set_busy(&key, "Working…");
                let to = at.clone();
                self.run(
                    key.clone(),
                    move |client| {
                        let mut values = serde_json::Map::new();
                        values.insert("code".into(), Value::String(code));
                        client.setting_form_at(&to.section, &to.row, &to.revision, &action, &values)
                    },
                    move |this, done, cx| {
                        this.done_at(&key, &at.section);
                        let done = match done {
                            Ok(kuvo_box::settings_pages::Sent::Changed(changed)) => Ok(changed),
                            Ok(kuvo_box::settings_pages::Sent::Refused { message, .. }) => {
                                this.refuse(&at.row, message);
                                return;
                            }
                            Err(error) => Err(error),
                        };
                        if done.is_ok()
                            && let Some((field, _)) = this.codes.get(&key)
                        {
                            field.update(cx, |field, cx| field.set_text("", cx));
                        }
                        this.take_changed(&at.section, &at.row, done, cx);
                    },
                    cx,
                );
            }
            Act::Save { at, number } => {
                let Some(text) = self.fields.get(&described::key(&at.row)).map(|(field, _, _)| field.read(cx).text().to_owned()) else { return };
                let Some(value) = at.field_value(&text, number) else {
                    self.refuse(&at.row, format!("{} takes a number.", at.title));
                    self.rebuild(cx);
                    return;
                };
                self.act(Act::Change { at, value, asked: false }, cx);
                return;
            }
            Act::Filter => {},
            Act::Shortcuts(query) => {
                self.leave_search(cx);
                cx.emit(ShowShortcuts(query));
            }
            Act::ReadAgain => self.retry_read(cx),
            Act::Wake => self.try_again(cx),
            Act::Folder { at, words } => {
                let path = at.original.as_ref().and_then(Value::as_str).filter(|path| !path.is_empty()).unwrap_or("~").to_owned();
                self.folder_picker = Some(FolderPicker { at, for_form: None, words, path: path.clone(), back: None, folder: None, problem: None });
                self.focus_confirm = true;
                self.browse_folder(path, cx);
            }
            Act::Replacing { row, on } => {
                // (What was typed to replace it goes with Cancel: it's never kept or sent.)
                if !on && let Some((field, _, _)) = self.fields.get(&described::key(&row)) {
                    field.update(cx, |field, cx| field.set_text("", cx));
                }
                self.replacing.retain(|id| *id != row);
                if on {
                    self.replacing.push(row);
                }
            }
            Act::Expand(key) => {
                if key.starts_with("row-item-") {
                    if self.expanded.contains(&key) {
                        self.scroll_back=self.scrolled.get(&self.place()).copied();
                    } else {
                        self.scrolled.insert(self.place(),self.list.logical_scroll_top());
                    }
                    self.list.scroll_to(gpui::ListOffset::default());
                }
                if self.expanded.contains(&key) {
                    self.expanded.retain(|open| *open != key);
                } else {
                    self.expanded.push(key);
                }
            }
            Act::Narrow { key, filter } => {
                self.list_filters.insert(key, filter);
            }
            Act::Sheet(name) => {
                self.open_vault_sheet(&name, cx);
                return;
            }
            Act::ReadTray => self.read_tray(cx),
            Act::Tray(enabled) => {
                self.set_busy("row-tray", if enabled { "Turning on…" } else { "Turning off…" });
                self.run_on(self.home.clone(), "tray", move |home| home.set_tray(enabled), |this, done, _| {
                    this.done("row-tray");
                    match done {
                        Ok(value) if !this.tasks.contains_key("follow-tray") => this.tray = Reading::Ready(Some(value)),
                        Ok(_) => {}
                        Err(error) => this.tray = Reading::Failed(said(&error)),
                    }
                }, cx);
            }
            Act::Project { on, saved } => self.project_action(on, saved, cx),
            Act::Analytics(enabled) => {
                let home = self.home.clone();
                self.set_busy("row-share-usage", if enabled { "Turning on…" } else { "Turning off…" });
                self.run_on(home, "analytics", move |client| client.set_analytics(enabled), |this, done, cx| {
                    this.done("row-share-usage");
                    match done {
                        Ok(analytics) => {
                            this.analytics = Reading::Ready(analytics);
                            this.follow_analytics(cx);
                        }
                        Err(error) => this.refuse("share-usage", said(&error)),
                    }
                }, cx);
            }
            Act::Section(id) => {
                let place = match layout::shared_topic(&id) {
                    Some(topic) => yours_key(topic),
                    None => box_key(self.computer.as_deref().unwrap_or_default(), &id),
                };
                cx.emit(Pick { place, record: true });
            }
            Act::Integration { id, computer } => cx.emit(OpenIntegration { id, computer }),
            Act::OldSignIns(act) => self.old_sign_ins_act(act, cx),
            Act::Go(place) => {
                self.search.update(cx, |field, cx| field.set_text("", cx));
                cx.emit(Pick { place, record: true });
            }
            Act::Found { place, row } => self.open_found(place, row, cx),
            Act::SignIn { side, account, computer } => self.sign_in_at(side, &account, computer, cx),
            Act::Plans { on } => cx.emit(OnComputer::Plans(crate::plan_list::PlansAsked { on, adds: true, goes_on: None })),
            Act::Open(url) => {
                kuvo_ui::links::open(&url, kuvo_ui::links::Place::Settings, cx);
                // (Said to the window, which helps a permission along where that's what it is.)
                cx.emit(Opened { what: url });
            }
            Act::RemoveKuvo | Act::CancelSandbox => {
                // (The one Remove sheet, or a sandbox's Cancel, on the computer's page in Computers.)
                let asked = if matches!(act, Act::RemoveKuvo) { "remove" } else { "cancel-sandbox" };
                if let Some(key) = self.shown_computer().map(|computer| computer.key.clone()) {
                    cx.emit(ShowInComputers(format!("{asked}:{key}")));
                }
            }
            Act::Copy(text) => {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.clone()));
                let clicks = self.copied.as_ref().map_or(0, |(_, clicks)| *clicks) + 1;
                self.copied = Some((text, clicks));
                cx.notify();
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(std::time::Duration::from_secs(2)).await;
                    this.update(cx, |this, cx| {
                        if this.copied.as_ref().is_some_and(|(_, latest)| *latest == clicks) {
                            this.copied = None;
                            cx.notify();
                        }
                    })
                    .ok();
                })
                .detach();
            }
            Act::OpenSignIn(url) => {
                kuvo_ui::links::open(&url, kuvo_ui::links::Place::SignIn, cx);
                cx.emit(Opened { what: url });
            }
            Act::Restart => crate::home::ask_to_restart(cx),
            Act::PlanNotice(edit) => self.change_plan_notice(edit, cx),
            Act::Yours(change) => crate::yours::change(change, cx),
        }
        self.rebuild(cx);
    }

    pub fn browse_folder(&mut self, path: String, cx: &mut Context<Self>) {
        self.new_folder = None;
        let Some(picker) = self.folder_picker.as_mut() else { return };
        if let Some(prev) = picker.folder.take() {
            picker.back = Some(prev.path);
        }
        picker.path = path.clone();
        picker.problem = None;
        cx.notify();
        let asked = path.clone();
        self.run("settings-folder", move |client| client.folders_in(&asked), move |this, read, _| {
            let Some(picker) = this.folder_picker.as_mut().filter(|picker| picker.path == path) else { return };
            match read {
                Ok(folder) => {
                    picker.back = folder.parent.clone().filter(|parent| *parent != folder.path);
                    picker.path = folder.path.clone();
                    picker.folder = Some(folder);
                }
                Err(Ok(why)) => picker.problem = Some(why.message),
                Err(Err(error)) => picker.problem = Some(said(&error)),
            }
        }, cx);
    }

    /// New Folder… in the folder chooser: a name typed in place, in the folder shown.
    pub fn open_new_folder(&mut self, cx: &mut Context<Self>) {
        self.new_folder = Some(NewFolder::new(cx));
        cx.notify();
    }

    /// The name typed in New Folder…, while it's open.
    pub fn new_folder_field(&self) -> Option<&Entity<TextField>> {
        self.new_folder.as_ref().map(NewFolder::field)
    }

    /// Opens the confirm the box asked for, with its words; `act` is what going ahead does.
    fn ask(&mut self, title: String, body: String, button: String, act: Act) {
        self.focus_confirm = true;
        self.confirm = Some(Confirm { title, body, button, act, calm: false });
    }

    fn confirmed(&mut self, cx: &mut Context<Self>) {
        let Some(confirm) = self.confirm.take() else { return };
        if let Act::Do { at, .. } = &confirm.act
            && self.form.as_ref().is_some_and(|form| form.read(cx).is_of(&at.section, &at.row))
        {
            self.form = None;
            self.form_events = None;
        }
        self.act(confirm.act, cx);
        self.rebuild(cx);
    }

    /// A row's flow now, by its id.
    fn flow_of(&self, section: &str, row: &str) -> Option<String> {
        match self.pages.get(section) {
            Some(Reading::Ready(page)) => page.row(row).and_then(|row| row.flow.as_ref()).map(|flow| flow.id.clone()),
            _ => None,
        }
    }

    /// The rows the page `section` shows as read, a list's items too, by id.
    fn rows_of(&self, section: &str) -> Vec<String> {
        match self.pages.get(section) {
            Some(Reading::Ready(page)) => page.rows().map(|row| row.id.clone()).collect(),
            _ => Vec::new(),
        }
    }

    /// The title of what `row` offers as `action` on the page `section` as read, where it makes
    /// sure it's you first (`verified`).
    fn verified_action(&self, section: &str, row: &str, action: &str) -> Option<String> {
        let Some(Reading::Ready(page)) = self.pages.get(section) else { return None };
        let row = page.row(row)?;
        row.actions.iter().chain(row.add.iter()).chain(row.flow.iter().flat_map(|flow| flow.actions.iter())).find(|each| each.id == action && each.verified).map(|each| each.title.trim_end_matches('…').to_owned())
    }

    // MARK: Forms

    /// Opens a form the box asked to be filled in: done, the page is the box's answer; a folder
    /// field's Choose… opens the page's picker for it.
    /// The Vault's own sheet on this computer, by its name. Export asks Touch ID first (as showing a
    /// value does); nothing opens where that's cancelled.
    pub fn open_vault_sheet(&mut self, name: &str, cx: &mut Context<Self>) {
        let Some(which) = vault_sheets::Which::of(name) else { return };
        let Some(client) = self.client.clone() else { return };
        match which {
            // (The same check as showing a value: one approval lasts a while; where this computer
            // has no check, it goes on; one that can't ask now says so.)
            vault_sheets::Which::Export => {
                use crate::confirm_you::Answer;
                let seeing = crate::confirm_you::SeeValues::of(cx);
                let ask = move || seeing.map_or(Answer::NoCheck, |seeing| seeing.check("export the Vault"));
                let then = move |this: &mut SettingsView, answer: Answer, cx: &mut Context<SettingsView>| match answer {
                    Answer::Yes | Answer::NoCheck => this.show_vault_sheet(client, which, cx),
                    Answer::CantAsk => {
                        this.problem = Some("Couldn’t check that it’s you, so the Vault wasn’t exported.".to_owned().into());
                        cx.notify();
                    }
                    Answer::No => {}
                };
                if !self.live {
                    then(self, ask(), cx);
                    return;
                }
                cx.spawn(async move |this, cx| {
                    let answer = cx.background_executor().spawn(async move { ask() }).await;
                    this.update(cx, |this, cx| then(this, answer, cx)).ok();
                })
                .detach();
            }
            vault_sheets::Which::Import => self.show_vault_sheet(client, which, cx),
        }
    }

    /// The Vault's sheet shown.
    pub fn show_vault_sheet(&mut self, client: BoxClient, which: vault_sheets::Which, cx: &mut Context<Self>) {
        let bots = self.vault_bots();
        let sheet = cx.new(|cx| VaultSheet::new(client, self.live, which, bots, cx));
        self.vault_sheet_events = Some(cx.subscribe(&sheet, |this: &mut SettingsView, _, event: &VaultSheetEvent, cx| {
            match event {
                VaultSheetEvent::Closed => {
                    this.vault_sheet = None;
                    this.vault_sheet_events = None;
                }
                VaultSheetEvent::Changed => this.read_section("vault", cx),
            }
            cx.notify();
        }));
        self.vault_sheet = Some(sheet);
        cx.notify();
    }

    /// The box of the computer shown, where there's one.
    pub fn client(&self) -> Option<&BoxClient> {
        self.client.as_ref()
    }

    /// The Vault's sheet open, if one is.
    pub fn vault_sheet(&self) -> Option<&Entity<VaultSheet>> {
        self.vault_sheet.as_ref()
    }

    /// Your bots, as the Vault's add sheets offer them (who may use what's imported).
    fn vault_bots(&self) -> vault_sheets::Bots {
        let Some(Reading::Ready(page)) = self.pages.get("vault") else { return vault_sheets::Bots::default() };
        let form = page.row("items").and_then(|items| items.add.as_ref()).and_then(|add| add.menu.iter().find_map(|kind| kind.form.as_ref().filter(|form| form.fields.iter().any(|field| field.id == "who"))));
        let Some(many) = form.and_then(|form| page.whole(form).fields.into_iter().find(|field| field.id == "who")?.many) else { return vault_sheets::Bots::default() };
        vault_sheets::Bots { missing: many.line, bots: many.choices.into_iter().map(|choice| (choice.id, choice.title, choice.line)).collect() }
    }

    pub(crate) fn open_form(&mut self, at: At, action: String, form: kuvo_box::settings_pages::Form, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else { return };
        let form = match self.pages.get(&at.section) {
            Some(Reading::Ready(page)) => page.whole(&form),
            _ => form,
        };
        let was = form.revision.clone().unwrap_or_else(|| at.revision.clone());
        let target = form::Target { section: at.section.clone(), row: at.row.clone(), was, action };
        // (This computer's own box, where a shared value shown from another computer's page is
        // read: the window's, when it's this computer's.)
        let own = self.home.here().then(|| self.home.clone());
        let sheet = cx.new(|cx| FormSheet::new(client, self.live, target, form, cx).with_own(own));
        let rows_before = self.rows_of(&at.section);
        self.form_events = Some(cx.subscribe(&sheet, move |this: &mut SettingsView, _, event: &FormEvent, cx| {
            match event {
                FormEvent::Done(changed) => {
                    this.form = None;
                    this.form_events = None;
                    // A sign-in it started (a server added that asks for one): its page opened here.
                    if let Changed::Done(page) = changed
                        && let Some(address) = added_sign_in(page, &rows_before)
                    {
                        this.act(Act::OpenSignIn(address), cx);
                    }
                    if let Changed::Done(page) = changed {
                        this.lead_on(page, cx);
                    }
                    this.take_changed(&at.section, &at.row, Ok(changed.clone()), cx);
                }
                FormEvent::SignIn(sheet) => {
                    this.form = None;
                    this.form_events = None;
                    this.act(described::account_act(sheet), cx);
                }
                // (The form stays under the question: what's typed is still there after Cancel.)
                FormEvent::Deletes(action) => {
                    let confirm = this.action_said(&at.section, &at.row, action).and_then(|said| said.confirm.clone());
                    this.act(Act::Do { at: at.clone(), action: action.clone(), confirm, asked: false }, cx);
                }
                FormEvent::Behind { at_revision, action, values } => {
                    this.form = None;
                    this.form_events = None;
                    let at = At { revision: at_revision.clone(), ..at.clone() };
                    this.act(Act::Send { at, action: action.clone(), values: values.clone() }, cx);
                }
                // (What it shows changed meanwhile: the page under it is the box's now; the sheet
                // stays with what was typed, and says so.)
                FormEvent::Stale(page) => {
                    this.put_page(at.section.clone(), Reading::Ready(page.clone()), cx);
                }
                FormEvent::Cancelled => {
                    this.form = None;
                    this.form_events = None;
                }
                FormEvent::ChooseFolder { field, words, start } => {
                    let start = if start.is_empty() { "~".to_owned() } else { start.clone() };
                    this.folder_picker = Some(FolderPicker { at: at.clone(), for_form: Some(field.clone()), words: words.clone(), path: start.clone(), back: None, folder: None, problem: None });
                    this.focus_confirm = true;
                    this.browse_folder(start, cx);
                }
            }
            this.rebuild(cx);
        }));
        sheet.update(cx, |sheet, cx| sheet.start(cx));
        self.form = Some(sheet);
        cx.notify();
    }

    // MARK: Signing in

    /// What an action leads on to, as the box says: the sign-in after an install.
    fn lead_on(&mut self, page: &Page, cx: &mut Context<Self>) {
        let Some(next) = &page.next_action else { return };
        let offered = page.action(&next.row, &next.action).map(|(_, action)| action);
        if let Some(sheet) = next.account_action.as_ref().or_else(|| offered?.account_action.as_ref()) {
            self.act(described::account_act(sheet), cx);
        }
    }
}

/// The page to finish a sign-in on: one waiting, with a web page.
fn sign_in_page(flow: &kuvo_box::settings_pages::Flow) -> Option<String> {
    (flow.state == kuvo_box::settings_pages::FlowState::Waiting).then(|| flow.opens.clone()).flatten().filter(|address| address.starts_with("https://") || address.starts_with("http://"))
}

/// The page of a sign-in that started as a form added a row: a row that wasn't on the page before
/// (`before`, by id) with a waiting flow.
fn added_sign_in(page: &kuvo_box::settings_pages::Page, before: &[String]) -> Option<String> {
    page.rows().filter(|row| !before.contains(&row.id)).find_map(|row| row.flow.as_ref().and_then(sign_in_page))
}

/// What a read makes of what's shown: what it read, or (failing) what was there, else why.
fn reading<T: Clone>(read: kuvo_box::Result<T>, before: &Reading<T>) -> Reading<T> {
    match (read, before) {
        (Ok(value), _) => Reading::Ready(value),
        (Err(_), Reading::Ready(value)) => Reading::Ready(value.clone()),
        (Err(error), _) => Reading::Failed(said(&error)),
    }
}
