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

mod described;
mod old_sign_ins;
pub mod form;
pub mod keyboard;
pub mod layout;
pub(crate) mod page;
mod rows;
mod search;
pub mod shortcuts;
pub mod sign_in;
pub mod vault_sheets;

use std::{collections::HashMap, time::Duration};

use gpui::{App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable, ListAlignment, ListState, SharedString, Subscription, Task, Window, px};
use kuvo_box::BoxClient;
use kuvo_box::accounts::{Accounts, ProgramUpdate, Side as AccountSide, said};
use kuvo_box::areas::Computer;
use kuvo_box::follow::{Follow, Followed, Timing};
use kuvo_box::models::Offered;
use kuvo_box::settings::{Config, UsageSettings};
use kuvo_box::settings_pages::{Changed, Page, Section};
use kuvo_ui::{ActiveTheme as _, IconName, TextField, TextFieldEvent};
use serde_json::Value;

use crate::areas::Reading;
use crate::updates::Updates;

pub use rows::{Act, At, Block, Control, Leading, Levels, Meter, Notice, Push, Row, Shared, Tone, UpdateAct};
pub use old_sign_ins::OldSignIns;
use form::{FormEvent, FormSheet};
use vault_sheets::{VaultSheet, VaultSheetEvent};

/// How soon a section the box says is waiting on its coding agents' restart is read again.
const AGENTS_AGAIN: std::time::Duration = std::time::Duration::from_secs(5);

/// The coding agents' state, where a read was refused for it.
fn agents_state<T>(read: &kuvo_box::Result<T>) -> Option<kuvo_box::Refusal> {
    read.as_ref().err().and_then(kuvo_box::Error::refusal).filter(|refusal| refusal.about_agents()).cloned()
}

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
    kuvo_box::Error::Refused(kuvo_box::Refusal { status: 403, message: "It wasn’t confirmed, so nothing was done.".into(), title: None, reason: None, older_box: false, action: None })
}
use sign_in::SignIn;

/// The widest a page's cards grow.
/// The width of a page's column (Marketplace's Your Servers heads its own with it).
pub(crate) const PAGE_WIDTH: f32 = 720.;


/// A place picked in Settings (`record`: by a click, so back and forward go to it), or by the
/// search finding nothing on the page open. `place`: its key ([`yours_key`], [`box_key`]).
pub struct Pick {
    pub place: String,
    pub record: bool,
}

/// Add a Computer… was picked under your computers: the window goes to the Computers area's.
pub struct AddMachine;

/// A place in Computers was asked for from Settings: Plans (`plans`), a sandbox's page
/// (`computer:<key>`), or from a computer's Advanced tab Remove Kuvo (`remove:<key>`) or a
/// rented sandbox's Cancel Sandbox (`cancel-sandbox:<key>`).
pub struct ShowInComputers(pub String);

/// An integration's sheet in Marketplace › Integrations was asked for (a token's row in the Vault,
/// #5638), by its id: integrations are the same on all your computers.
pub struct OpenIntegration {
    pub id: String,
    /// The computer whose sign-in it was asked for (its key): the sheet opens at its row.
    pub computer: Option<String>,
}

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
    /// A computer's, by this app still, from routes it knows.
    Own,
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
    /// Settings › Account (#5112), drawn from the setup's account.
    account: Option<Entity<crate::plans::account::AccountView>>,
    _subscriptions_account: Option<gpui::Subscription>,
    /// A computer's settings, under Computers › that computer (the user's pick, 2026-11-23: each
    /// computer's settings live with it). Settings itself has your own alone.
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
    /// Its box answers each tab whole (`settings.tabs`): a tab is drawn only once it's read whole,
    /// from that answer alone. An older box's sections are read one by one.
    // COMPAT (2026-12-11): boxes before settings.tabs; keep the per-section reads until they're gone.
    whole_tabs: bool,
    /// The tabs read whole from the computer shown, by id: each shown as it was read, never half.
    tabs_read: std::collections::HashSet<String>,
    /// The tab open that hasn't been read yet, and how its wait stands.
    tab_wait: Option<(String, Waiting)>,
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
    /// The sections that aren't in the desktop app yet are listed (their one row is open).
    accounts: Reading<Accounts>,
    accounts_visible: bool,
    account_events: Vec<Follow<()>>,
    update_progress_unavailable: bool,
    /// How many times in a row the box said it's still reading its providers.
    providers_tries: u32,
    config: Reading<Config>,
    /// The anonymous usage switch, as the window's computer has it for all yours.
    analytics: Reading<kuvo_box::settings::Analytics>,
    /// The Work Queue's choices, as the window's computer has them (whether sessions work from it
    /// is for all yours).
    queue_preferences: Reading<kuvo_box::work_queue::QueuePreferences>,
    offered: Reading<Offered>,
    usage: Reading<UsageSettings>,
    /// The sessions' archive choices (for all yours), as the window's computer has them: the
    /// Agents topic's, not the Usage tab's.
    archive: Reading<UsageSettings>,
    /// The coding agents' state, where the last read of the limits, or of the usage notices, was
    /// refused for it (PROTOCOL.md, "The coding agents' state"): what was read before is kept.
    agents_usage: Option<kuvo_box::Refusal>,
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
    /// What the box last refused, shown over the page until it's closed or the page changes.
    problem: Option<String>,
    confirm: Option<Confirm>,
    rename_account: Option<RenameAccount>,
    folder_picker: Option<FolderPicker>,
    /// New Folder… open in the folder chooser (drawn only while it's open).
    new_folder: Option<NewFolder>,
    sign_in: Option<Entity<SignIn>>,
    added_sign_in: Option<String>,
    sign_in_closed: Option<Subscription>,
    /// A form the box asked to be filled in, as a sheet, and what it says as it ends.
    form: Option<Entity<FormSheet>>,
    form_events: Option<Subscription>,
    /// The Vault's own sheet open (import, backup, restore), and what it says.
    vault_sheet: Option<Entity<VaultSheet>>,
    vault_sheet_events: Option<Subscription>,
    /// The fields an address is pasted back in under a flow, by row key.
    codes: HashMap<String, (Entity<TextField>, Subscription)>,
    /// The confirm asks for the keyboard as it opens (Escape cancels it).
    confirm_focus: FocusHandle,
    focus_confirm: bool,
    /// The app's updater, and how it stood when last drawn (Updates).
    updates: Option<(Entity<Updates>, crate::updates::Facts)>,
    /// The editors on this Mac General offers (read as Settings opens).
    editors: Vec<crate::yours::editors::Editor>,
    shortcuts: Vec<shortcuts::Shortcut>,
    /// Where System Settings shows this app's notifications.
    notification_settings: Option<String>,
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
    /// The one section drawn, where this view draws a section of the window's computer alone,
    /// elsewhere in the app (its servers, in Marketplace): no sidebar, no head, no tabs.
    only: Option<String>,
}

/// A computer's settings as they were left, by its key (`""`: the window's own).
struct Left {
    section: String,
    sections: Reading<Vec<Section>>,
    pages: HashMap<String, Reading<Page>>,
    whole_tabs: bool,
    tabs_read: std::collections::HashSet<String>,
    fresh: crate::stale::Fresh,
    accounts: Reading<Accounts>,
    config: Reading<Config>,
    offered: Reading<Offered>,
    usage: Reading<UsageSettings>,
    fields: HashMap<String, (Entity<TextField>, Option<String>, Subscription)>,
    blurs: HashMap<String, Subscription>,
    expanded: Vec<String>,
    list_filters: HashMap<String, String>,
}

struct RenameAccount {
    account: String,
    name: String,
    field: Entity<TextField>,
    focus: bool,
    _events: Subscription,
}

/// New Folder…, in a folder chooser: the name being typed in place, and why the computer didn't
/// make it.
pub(crate) struct NewFolder {
    pub(crate) field: Entity<TextField>,
    pub(crate) focus: bool,
    pub(crate) making: bool,
    pub(crate) problem: Option<String>,
    _events: Subscription,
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
    pub kind: String,
    pub tabs: Vec<(String, String)>,
    pub open: String,
    /// The computer isn't answering: the box's quiet line under its name, and whether Try Again is
    /// under way (#994).
    pub line: Option<(crate::stale::Line, bool)>,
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

/// One of the page list's items.
#[derive(Clone, Debug, PartialEq)]
enum Item {
    Title(String),
    Group { label: String, words: String },
    Row { row: Box<Row>, first: bool, last: bool },
    /// One of Keyboard's shortcuts, a row of its group's card.
    Keys { row: keyboard::KeyRow, first: bool, last: bool },
    Note { key: String, words: String, busy: bool, warning: bool },
    /// A section that isn't here yet, or a computer that isn't reached: its name, and why.
    Aside { key: &'static str, icon: IconName, title: String, words: String },
    /// Nothing read from the computer shown to show here: the box's empty state, with Try Again.
    Unreached(crate::stale::Line),
    /// A tab its computer didn't answer for (or refused): what, why, and Try Again.
    Unanswered { title: String, words: String },
    Nothing(String),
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
impl EventEmitter<AddMachine> for SettingsView {}
impl EventEmitter<ShowInComputers> for SettingsView {}
impl EventEmitter<OpenIntegration> for SettingsView {}
impl EventEmitter<Opened> for SettingsView {}

/// An address a row opened (System Settings, a web page), opened already.
pub struct Opened {
    pub address: String,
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
            whole_tabs: false,
            tabs_read: Default::default(),
            tab_wait: None,
            tab_follow: None,
            awaiting_tab: Vec::new(),
            fresh: Default::default(),
            waiting_since: None,
            pending: Default::default(),
            reaching: None,
            confirm_you: crate::confirm_you::ConfirmYou::of(cx),
            theme: cx.theme().id,
            follow: HashMap::new(),
            search,
            query: String::new(),
            searches: Default::default(),
            reveal: None,
            accounts: Reading::NotYet,
            accounts_visible: false,
            account_events: Vec::new(),
            update_progress_unavailable: false,
            providers_tries: 0,
            config: Reading::NotYet,
            analytics: Reading::NotYet,
            queue_preferences: Reading::NotYet,
            offered: Reading::NotYet,
            usage: Reading::NotYet,
            archive: Reading::NotYet,
            agents_usage: None,
            busy: Vec::new(),
            copied: None,
            replacing: Vec::new(),
            fields: HashMap::new(),
            blurs: HashMap::new(),
            expanded: Vec::new(),
            problem: None,
            confirm: None,
            rename_account: None,
            folder_picker: None,
            new_folder: None,
            sign_in: None,
            added_sign_in: None,
            sign_in_closed: None,
            form: None,
            form_events: None,
            vault_sheet: None,
            vault_sheet_events: None,
            codes: HashMap::new(),
            confirm_focus: cx.focus_handle(),
            focus_confirm: false,
            updates: None,
            shortcuts: shortcuts::read(cx),
            editors: Vec::new(),
            notification_settings: crate::yours::desk::notification_settings(),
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
            only: None,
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

    /// One section of the window's computer drawn alone (`id`, as its box names it), elsewhere in
    /// the app: read and followed as Settings reads it, its rows, forms and flows as they are there.
    pub fn one_section(client: BoxClient, live: bool, id: &str, cx: &mut Context<Self>) -> SettingsView {
        let mut view = SettingsView::new(client, live, cx);
        view.side = Side::Computer;
        view.section = id.to_owned();
        view.only = Some(id.to_owned());
        view.rebuild(cx);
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
            Side::Computer => &self.section,
        }
    }

    /// The setup's account: Settings › Account draws it.
    pub fn set_account(&mut self, account: Entity<crate::plans::Account>, cx: &mut Context<Self>) {
        let view = cx.new(|cx| crate::plans::account::AccountView::new(account, cx));
        self._subscriptions_account = Some(cx.subscribe(&view, |_: &mut SettingsView, _, event: &crate::plans::account::AccountEvent, cx| match event {
            crate::plans::account::AccountEvent::SeePlans => cx.emit(ShowInComputers("plans".into())),
            crate::plans::account::AccountEvent::Show(key) => cx.emit(ShowInComputers(format!("computer:{key}"))),
        }));
        self.account = Some(view);
        cx.notify();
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
        if self.side == Side::Computer && !self.shows_page() {
            return self.computer_name().into();
        }
        let id = self.section();
        let title = self.entries(self.side).into_iter().find(|entry| entry.id == id).map(|entry| entry.title);
        match (self.side, title) {
            (Side::Computer, Some(title)) => format!("{} · {title}", self.computer_name()).into(),
            (Side::Computer, None) => self.computer_name().into(),
            (Side::Yours, title) => title.map_or_else(|| "Settings".into(), Into::into),
        }
    }

    pub fn search_field(&self) -> &Entity<TextField> {
        &self.search
    }

    /// The sign-in under way, if its sheet is open.
    pub fn sign_in(&self) -> Option<&Entity<SignIn>> {
        self.sign_in.as_ref()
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
        self.computers = computers;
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
                self.tasks.clear();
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
            // (Away now: what was read stays, with the box's line.)
            if self.elsewhere() && self.away() && !self.fresh.needs_again() {
                self.fresh.failed(self.open_has_data());
                self.ask_line(cx);
            }
            if reached && self.side == Side::Computer {
                self.read_open(cx);
            }
        }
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
            _ => Vec::new(),
        }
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

    /// What the computer shown runs, in a word, beside its name.
    pub fn computer_kind(&self) -> &'static str {
        self.shown_computer().map_or("", kuvo_box::areas::Computer::os_label)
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
            // The box's words about its settings; an older box's notice for Computers otherwise.
            "away" | "connecting" | "unknown" => match computer.settings_notice.as_ref().or(computer.notice.as_ref()) {
                Some(notice) => away(notice.title.clone(), notice.detail.clone()),
                None => away(computer.title.clone(), computer.detail.clone().unwrap_or_default()),
            },
            _ => match self.home.computer(computer) {
                Some(client) => (Some(client), Standing::Reached),
                // The desktop app reaches the window's box alone for now (as the title bar's
                // switcher says): said plainly, never read through this Mac instead.
                None => not(format!("{name}’s settings aren’t in the desktop app yet"), format!("The desktop app shows only {}’s settings for now.", self.this_box)),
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
        self.stop_account_refresh();
        self.update_progress_unavailable = false;
        self.agents_usage = None;
        self.busy.clear();
        self.replacing.clear();
        self.tasks.clear();
        self.follow.clear();
        self.stop_tab();
        self.problem = None;
        self.confirm = None;
        self.rename_account = None;
        self.folder_picker = None;
        // (A sheet open over one computer's page never carries over to another's.)
        self.sign_in = None;
        self.added_sign_in = None;
        self.sign_in_closed = None;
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
            whole_tabs: std::mem::take(&mut self.whole_tabs),
            tabs_read: std::mem::take(&mut self.tabs_read),
            fresh: std::mem::take(&mut self.fresh),
            accounts: std::mem::replace(&mut self.accounts, Reading::NotYet),
            config: std::mem::replace(&mut self.config, Reading::NotYet),
            offered: std::mem::replace(&mut self.offered, Reading::NotYet),
            usage: std::mem::replace(&mut self.usage, Reading::NotYet),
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
        self.whole_tabs = false;
        self.tabs_read.clear();
        (self.accounts, self.config, self.offered, self.usage) = (Reading::NotYet, Reading::NotYet, Reading::NotYet, Reading::NotYet);
        if let Some(left) = left {
            self.sections = left.sections;
            self.pages = left.pages;
            self.whole_tabs = left.whole_tabs;
            self.tabs_read = left.tabs_read;
            self.fresh = left.fresh;
            // (Its line asked for again: one asked as it was left may not have come.)
            self.fresh.ask_again();
            (self.accounts, self.config, self.offered, self.usage) = (left.accounts, left.config, left.offered, left.usage);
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
        self.scrolled.insert(before.clone(), self.list.logical_scroll_top());
        if let Some(id) = key.strip_prefix("yours/") {
            self.side = Side::Yours;
            self.yours = id.to_owned();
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
            if let Some((topic, _)) = layout::SHARED.iter().find(|(_, shared)| *shared == id) {
                self.side = Side::Yours;
                self.yours = (*topic).to_owned();
                return self.placed(before, cx);
            }
            let id = layout::tab_of(&id, self.tab_named(&id)).id.to_owned();
            self.side = Side::Computer;
            if computer != self.computer {
                self.keep_left();
                self.computer = computer;
                self.take_left();
                // (A place kept from before its computer was removed is the window's now.)
                self.forget_missing_computer();
                self.connect(cx);
            }
            self.section = id;
        }
        self.placed(before, cx);
    }

    /// What follows a move to another place, from `before`.
    fn placed(&mut self, before: String, cx: &mut Context<Self>) {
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
            self.rename_account = None;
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
        if !self.refreshing_accounts() {
            self.stop_account_refresh();
        }
        // (Another computer's tab while it's away: the line for what this tab has to show.)
        if self.elsewhere() && self.away() {
            self.fresh.ask_again();
            self.fresh.failed(self.open_has_data());
            self.ask_line(cx);
        }
        self.read_open(cx);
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
        self.accounts_visible = true;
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

    // MARK: What it lists

    /// The tab the computer shown's box names for `section`, where it names one.
    fn tab_named(&self, section: &str) -> Option<&str> {
        let Reading::Ready(sections) = &self.sections else { return None };
        sections.iter().find(|each| each.id == section)?.tab.as_deref()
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
        let sections: &[kuvo_box::settings_pages::Section] = match &self.sections {
            Reading::Ready(sections) => sections,
            _ => &[],
        };
        if let Some(only) = self.only.as_ref().filter(|_| side == Side::Computer) {
            let section = Entry { id: only.clone(), title: String::new(), icon: IconName::Sliders, group: String::new(), words: String::new(), drawn: Drawn::Described, sections: Vec::new() };
            return vec![Entry { drawn: Drawn::Tab, sections: vec![section.clone()], ..section }];
        }
        if side == Side::Yours {
            return rows::YOURS
                .iter()
                .map(|listed| Entry {
                    sections: layout::shared_on(listed.id).filter_map(|id| sections.iter().find(|section| section.id == id)).map(described).collect(),
                    ..Entry::of(listed, Drawn::Yours)
                })
                .collect();
        }
        if !self.kept_page() {
            return Vec::new();
        }
        // (What this app still draws itself stays its own where the box doesn't describe it: a box
        // that answers whole tabs describes them all.)
        let described_here = |id: &str| self.whole_tabs && sections.iter().any(|section| section.id == id);
        let own = rows::OWN.iter().filter(|listed| !described_here(listed.id)).map(|listed| Entry::of(listed, Drawn::Own));
        let drawn: Vec<Entry> = sections.iter().filter(|section| (self.whole_tabs || !rows::OWN.iter().any(|own| own.id == section.id)) && !layout::off_tabs(&section.id)).map(described).chain(own).collect();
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

    fn facts(&self) -> rows::Facts<'_> {
        rows::Facts {
            accounts: &self.accounts,
            update_progress_unavailable: self.update_progress_unavailable,
            config: &self.config,
            offered: &self.offered,
            usage: &self.usage,
            new_sessions: match self.pages.get("new-sessions") { Some(Reading::Ready(page)) => Some(page), _ => None },
            usage_agents: self.agents_usage.as_ref(),
            busy: &self.busy,
            this_box: self.shown_computer().filter(|computer| !computer.here).map_or(self.this_box.as_str(), |computer| computer.name.as_str()),
            here: self.client.as_ref().is_some_and(BoxClient::here),
        }
    }

    /// A page's own blocks: a topic's, or each of a tab's sections' in turn.
    fn blocks(&self, entry: &Entry) -> Vec<Block> {
        match entry.drawn {
            Drawn::Yours => {
                let (yours, problem) = &self.yours_now;
                rows::yours(&entry.id, &rows::YoursFacts { yours, analytics: &self.analytics, queue_preferences: &self.queue_preferences, archive: &self.archive, busy: &self.busy, editors: &self.editors, shortcuts: &self.shortcuts, shortcut_filter: self.list_filters.get("row-shortcut-search").map(String::as_str).unwrap_or(""), problem: problem.as_deref(), notification_settings: self.notification_settings.as_deref(), updates: self.updates.as_ref().map(|(_, facts)| facts), now: self.now.unwrap_or_else(crate::time::now_ms) })
            }
            Drawn::Own => rows::page(&entry.id, &self.facts()),
            Drawn::Described => match self.pages.get(&entry.id) {
                Some(Reading::Ready(page)) if entry.id == "vault" && let Some(said) = self.old_sign_ins.as_ref().filter(|_| self.old_sign_ins_here()) => {
                    let mut blocks = described::blocks(page, &described::Drawing { section: &entry.id, busy: &self.busy, replacing: &self.replacing, here: self.client.as_ref().is_some_and(BoxClient::here), filters: &self.list_filters, expanded: &self.expanded, confirms: self.confirm_you.is_some(), lists: Some(&self.lists), page_stamp: self.page_stamp });
                    // (After what waits for you: the 0.7 card, then the shelves.)
                    let at = blocks.iter().position(|block| !matches!(block, Block::Group(_, _, rows) if rows.iter().any(|row| row.key.starts_with("row-ask-")))).unwrap_or(blocks.len());
                    blocks.insert(at, old_sign_ins::block(said));
                    blocks
                }
                Some(Reading::Ready(page)) => described::blocks(page, &described::Drawing { section: &entry.id, busy: &self.busy, replacing: &self.replacing, here: self.client.as_ref().is_some_and(BoxClient::here), filters: &self.list_filters, expanded: &self.expanded, confirms: self.confirm_you.is_some(), lists: Some(&self.lists), page_stamp: self.page_stamp }),
                Some(Reading::Failed(why)) => vec![Block::Note { key: format!("note-page-{}", entry.id), words: format!("{} couldn’t be read: {why}", entry.title), busy: false, warning: true }],
                _ => vec![rows::note(&format!("note-page-{}", entry.id), format!("Reading {}…", entry.title), true)],
            },
            Drawn::Tab => {
                let many = entry.sections.len() > 1;
                let (mut said_down, mut said_restarting) = (false, false);
                entry.sections.iter().flat_map(|section| {
                    let mut blocks = self.blocks(section);
                    // (Several sections on one tab: each's first group is named for it.)
                    if many && let Some(Block::Group(label, _, _)) = blocks.first_mut() && label.is_empty() {
                        *label = section.title.clone();
                    }
                    // (The coding agents down or restarting is said once on a tab, not by each of
                    // its sections.)
                    blocks.retain(|block| match block {
                        Block::Group(_, _, rows) if rows.iter().any(|row| row.key == rows::AGENTS_DOWN) => !std::mem::replace(&mut said_down, true),
                        Block::Note { key, .. } if key == "note-agents-restarting" => !std::mem::replace(&mut said_restarting, true),
                        _ => true,
                    });
                    blocks
                }).collect()
            }
        }
    }

    /// The blocks of the sections drawn on a topic that are the same on all your computers.
    fn shared_blocks(&self, entry: &Entry) -> Vec<Block> {
        if entry.drawn != Drawn::Yours {
            return Vec::new();
        }
        entry.sections.iter().flat_map(|section| {
            let mut blocks = self.blocks(section);
            if let Some(Block::Group(label, _, _)) = blocks.first_mut() && label.is_empty() {
                *label = section.title.clone();
            }
            blocks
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

    /// What a menu row on the page open shows as picked.
    pub fn row_shown(&self, key: &str) -> Option<String> {
        self.items.iter().find_map(|item| match item {
            Item::Row { row, .. } if row.key == key => match &row.control {
                rows::Control::Menu { shown, .. } => shown.clone(),
                rows::Control::Themes { shown, .. } => Some(shown.clone()),
                rows::Control::Segments(choices) => choices.iter().find(|(_, _, chosen)| *chosen).map(|(label, ..)| label.clone()),
                _ => None,
            },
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
            }
            match item {
                Item::Note { words: note, .. } => words.extend([note.as_str(), "\n"]),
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

    /// What the box last refused, as shown over the page.
    pub fn problem(&self) -> Option<&str> {
        self.problem.as_deref()
    }

    /// What the Copy button that says Copied now put on the clipboard (for tests).
    pub fn copied(&self) -> Option<&str> {
        self.copied.as_ref().map(|(text, _)| text.as_str())
    }

    /// What the box's action `id` on `account` does here, as its row's control asks it: none
    /// where the box doesn't offer it now (for the shots, which press no button).
    pub fn account_act(&self, account: &str, id: &str) -> Option<Act> {
        let Reading::Ready(accounts) = &self.accounts else { return None };
        let entry = accounts.agents.iter().chain(&accounts.engine).find(|entry| entry.integration.id == account)?;
        rows::act_of(entry, entry.actions.iter().find(|action| action.id == id)?)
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
        let searching = self.is_searching() && self.only.is_none();
        let line = self.fresh.line().filter(|_| self.elsewhere()).cloned();
        let unreached = line.clone().filter(crate::stale::Line::unreached);
        let head = (self.side == Side::Computer && self.shows_page() && self.only.is_none() && !searching).then(|| Head {
            name: name.clone(),
            kind: self.computer_kind().to_owned(),
            tabs: self.entries(Side::Computer).into_iter().map(|entry| (entry.id, entry.title)).collect(),
            open: open.clone(),
            line: line.clone().filter(|line| !line.unreached()).map(|line| (line, self.fresh.is_retrying())),
        });
        if head != self.head {
            self.head = head;
        }
        match (&self.standing, entry) {
            // While searching, what's found on all of them (`search.rs`).
            _ if searching => items = self.found_items(),
            // Nothing kept of it to show: the box's empty state, with Try Again (an older box's
            // words otherwise).
            (Standing::Not { .. } | Standing::Reading(_), _) if self.side == Side::Computer && !self.shows_page() && let Some(line) = unreached.clone() => items.push(Item::Unreached(line)),
            (Standing::Reading(words), _) if self.side == Side::Computer && !self.shows_page() => items.push(Item::Note { key: "settings-reading-computers".into(), words: words.clone(), busy: true, warning: false }),
            (Standing::Not { title, words, .. }, _) if self.side == Side::Computer && !self.shows_page() => items.push(Item::Aside { key: "settings-away", icon: IconName::Computer, title: title.clone(), words: words.clone() }),
            (_, Some(_)) if let Some(line) = unreached.clone() => items.push(Item::Unreached(line)),
            // A tab read whole, not read yet: one quiet line (nothing its first moment); no answer,
            // Try Again. Never part of it.
            (_, Some(entry)) if let Some(waiting) = self.tab_waiting(&entry.id) => match waiting {
                Waiting::Reading => items.push(Item::Note { key: "settings-tab-reading".into(), words: "Reading…".into(), busy: true, warning: false }),
                Waiting::Unanswered => items.push(Item::Unanswered { title: format!("{name} didn’t answer"), words: format!("Its {} settings couldn’t be read in time.", entry.title) }),
                Waiting::Failed(why) => items.push(Item::Unanswered { title: format!("{}’s {} couldn’t be read", name, entry.title), words: why }),
            },
            (_, Some(entry)) => {
                if self.side == Side::Yours {
                    items.push(Item::Title(entry.title.clone()));
                }
                if let [section] = entry.sections.as_slice()
                    && let Some(Reading::Ready(page)) = self.pages.get(&section.id).filter(|_| section.drawn == Drawn::Described)
                    && let Some(line) = page.line.clone().filter(|line| !line.is_empty())
                {
                    items.push(Item::Note { key: "page-line".into(), words: line, busy: false, warning: false });
                }
                // (Agents: your instructions first, then what sessions work from.)
                // (Nothing reaches it from here now: its changes are off too, whatever's said.)
                let writes = !self.elsewhere() || self.fresh.writes() && self.client.is_some();
                let (own, shared) = (self.blocks(&entry), self.shared_blocks(&entry));
                let blocks = if entry.id == "agents" { [shared, own] } else { [own, shared] };
                for blocks in blocks {
                    for block in blocks {
                        match block {
                            Block::Group(label, words, rows) => {
                                // Every group's rows are drawn under a heading: its own, or its own
                                // row's (a list's, with its Add…). One without either (an older
                                // box's) belongs under the heading before it, in that group's card;
                                // first on its page, under the page's name.
                                let own_heading = rows.first().is_some_and(|row| row.layout == rows::Layout::Heading);
                                let in_card = rows.iter().any(|row| row.layout == rows::Layout::Beside);
                                let (label, joins) = match label {
                                    label if !label.is_empty() || !words.is_empty() || own_heading || !in_card => (label, false),
                                    _ => match items.last_mut() {
                                        Some(Item::Row { row, last, .. }) if *last && row.layout == rows::Layout::Beside => {
                                            *last = false;
                                            (String::new(), true)
                                        }
                                        _ => (entry.title.clone(), false),
                                    },
                                };
                                if !own_heading && !joins && (!label.is_empty() || !words.is_empty()) {
                                    items.push(Item::Group { label, words });
                                }
                                // (Offline: its changes are off, quietly; the line says why.)
                                let rows: Vec<Row> = if writes { rows } else { rows.into_iter().map(Row::without_changes).collect() };
                                // (A card's edges are its card rows': a heading, what's over the card
                                // and a card of its own aren't in it.)
                                let carded = |row: &Row| matches!(row.layout, rows::Layout::Beside | rows::Layout::Bare);
                                let first = rows.iter().position(carded).filter(|_| !joins);
                                let last = rows.iter().rposition(carded);
                                items.extend(rows.into_iter().enumerate().map(|(ix, row)| Item::Row { row: Box::new(row), first: Some(ix) == first, last: Some(ix) == last }));
                            }
                            Block::Note { key, words, busy, warning } => items.push(Item::Note { key, words, busy, warning }),
                            Block::Keys(groups) => {
                                for group in groups {
                                    items.push(Item::Group { label: group.title, words: group.words });
                                    let count = group.rows.len();
                                    items.extend(group.rows.into_iter().enumerate().map(|(ix, row)| Item::Keys { row, first: ix == 0, last: ix + 1 == count }));
                                }
                            }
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
        items.push(Item::End);
        self.sync_fields(&items, cx);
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

    /// Keyboard's search, typed as a person would (for the screenshots).
    pub fn search_shortcuts(&mut self, text: &str, cx: &mut Context<Self>) {
        self.list_filters.insert("row-shortcut-search".into(), text.into());
        if let Some((field, _, _)) = self.fields.get("row-shortcut-search") {
            field.update(cx, |field, cx| field.set_text(text.to_owned(), cx));
        }
        self.rebuild(cx);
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
                Some((field, shown, _)) => {
                    field.update(cx, |field, cx| field.set_text(value.clone(), cx));
                    *shown = Some(revision.clone());
                }
                None => {
                    let (masked, placeholder, value, lines) = (*masked, placeholder.clone(), value.clone(), *lines);
                    let field = cx.new(|cx| {
                        let mut field = TextField::new(cx).in_frame().placeholder(placeholder);
                        if let Some((min, max)) = lines { field = field.multi_line(min, max).submits_on_enter(false); }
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
                                } else if this.is_secret(&key) {
                                    field.update(cx, |field, cx| field.set_text("", cx));
                                }
                            }
                            TextFieldEvent::Changed => {}
                        }
                    });
                    // (A field made again is heard again: the last one's listener goes with it.)
                    self.blurs.remove(&row.key);
                    self.fields.insert(row.key.clone(), (field, Some(revision.clone()), subscription));
                }
            }
        }
        self.fields.retain(|key, _| kept.contains(key));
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
        if left && self.folder_picker.is_some() {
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
        self.side == Side::Computer && self.computer.is_some() && self.only.is_none()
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

    /// The open tab has something read to show.
    fn open_has_data(&self) -> bool {
        if self.whole_tabs && self.side == Side::Computer && self.only.is_none() {
            return self.tabs_read.contains(&self.section);
        }
        let Some(entry) = self.entries(Side::Computer).into_iter().find(|entry| entry.id == self.section) else { return false };
        entry.sections.iter().any(|section| match (section.drawn, section.id.as_str()) {
            (Drawn::Described, id) => matches!(self.pages.get(id), Some(Reading::Ready(_))),
            (Drawn::Own, "accounts") => matches!(self.accounts, Reading::Ready(_)),
            (Drawn::Own, "usage") => matches!(self.usage, Reading::Ready(_)),
            (Drawn::Own, "models") => matches!(self.config, Reading::Ready(_)),
            _ => false,
        })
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
        self.run_on(home, "stale-line", move |client| client.stale_line(&key, asked.seen, asked.since, asked.tried, &zone), move |this, read, _| this.fresh.take(&ask, read.ok().flatten()), cx);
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
                    this.reaching = Some(false);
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
            self.ask_line(cx);
        }
    }

    /// The box reaches a computer again for 20 seconds: past that and a moment, it's tried, even
    /// where the list never said it was being reached.
    fn give_up_reaching(&mut self, cx: &mut Context<Self>) {
        if !self.live {
            return;
        }
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_secs(25)).await;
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

    /// Read a section again while the state it reports is still changing.
    fn read_again(&mut self, section: &'static str, needed: bool, delay: Duration, cx: &mut Context<Self>) {
        let name = format!("again-{section}");
        if !needed || !self.live {
            self.tasks.remove(&name);
            return;
        }
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            this.update(cx, |this, cx| this.read_section(section, cx)).ok();
        });
        self.tasks.insert(name, task);
    }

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
        if !self.live {
            let done = work(&client);
            then(self, done, cx);
            self.rebuild(cx);
            return;
        }
        let task = cx.spawn(async move |this, cx| {
            let done = cx.background_executor().spawn(async move { work(&client) }).await;
            this.update(cx, |this, cx| {
                then(this, done, cx);
                this.rebuild(cx);
            })
            .ok();
        });
        self.tasks.insert(name.into(), task);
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
                let sections = client.settings_sections()?;
                Ok((sections, client.has_settings_tabs().unwrap_or(false)))
            },
            move |this, read: kuvo_box::Result<(Vec<Section>, bool)>, cx| {
                this.reading_sections = false;
                this.heard(&read, cx);
                if let Ok((_, whole)) = &read
                    && this.whole_tabs != *whole
                {
                    // (A box that answers whole tabs now, or no longer: what was read goes with how.)
                    this.whole_tabs = *whole;
                    this.tabs_read.clear();
                }
                let read = read.map(|(sections, _)| sections);
                this.sections = match (read, &this.sections) {
                    (Ok(sections), _) => Reading::Ready(sections),
                    (Err(_), Reading::Ready(sections)) => Reading::Ready(sections.clone()),
                    (Err(error), _) => Reading::Failed(said(&error)),
                };
                this.settle(cx);
                // (What this app draws itself is read even where the box's sections couldn't be.)
                this.read_shown(cx);
            },
            cx,
        );
    }

    fn held(&self) -> bool {
        self.client.as_ref().is_none_or(|client| client.gate().is_held())
    }

    /// Reads what the page open is drawn from: a computer's tab's sections, or the shared ones on
    /// a topic (the rest of a topic reads nothing). Its box's sections are asked for first, where
    /// they aren't read yet or couldn't be the last time.
    fn read_open(&mut self, cx: &mut Context<Self>) {
        if self.side == Side::Yours && self.yours == "privacy" {
            let home = self.home.clone();
            self.run_on(home, "read-analytics", |client| client.analytics(), |this, read, _| this.analytics = reading(read, &this.analytics), cx);
        }
        if self.side == Side::Yours && self.yours == "agents" {
            let home = self.home.clone();
            self.run_on(home.clone(), "read-queue-preferences", |client| client.work_queue_preferences(), |this, read, _| this.queue_preferences = reading(read, &this.queue_preferences), cx);
            self.run_on(home, "read-archive", |client| client.usage_settings(), |this, read, _| {
                // (A change under way answers with the newer one: an older read doesn't undo it.)
                if !this.busy.iter().any(|(busy, _)| busy.starts_with("auto-archive-")) {
                    this.archive = reading(read, &this.archive);
                }
            }, cx);
        }
        // Account: the setup's account, read again as it opens (a purchase made anywhere shows).
        if let Some(account) = self.account_page().cloned() {
            account.update(cx, |account, cx| account.shown(cx));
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
            return self.read_tab(open, cx);
        }

        if let Some(entry) = self.entries(self.side).into_iter().find(|entry| entry.id == open) {
            for section in entry.sections {
                self.read_entry(&section, cx);
            }
        }
    }

    /// Follow the first described section.
    fn followed(&self) -> Vec<String> {
        let Some(entry) = self.entries(self.side).into_iter().find(|entry| entry.id == self.section()) else { return Vec::new() };
        entry.sections.into_iter().filter(|section| section.drawn == Drawn::Described).take(1).map(|section| section.id).collect()
    }

    /// Don't keep a follow whose section is no longer shown, including after its box relists
    /// the sections on this tab.
    fn stop_unshown_follows(&mut self) {
        // (A tab followed whole that isn't the one open now, and what waited for it.)
        if self.tab_follow.as_ref().is_some_and(|(tab, _)| !self.reads_whole_tabs() || *tab != self.section)
            || self.tab_wait.as_ref().is_some_and(|(tab, _)| !self.reads_whole_tabs() || *tab != self.section)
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
        match (section.drawn, section.id.as_str()) {
            (Drawn::Described, id) => {
                if id == "vault" {
                    self.read_old_sign_ins(cx);
                }
                self.read_page(id, cx);
            }
            (Drawn::Own, "accounts") => {
                self.follow_account_changes(cx);
                self.run("read-accounts", |client| client.account_rows(), |this, read, cx| this.take_accounts(read, cx), cx);
            }
            (Drawn::Own, "usage") => {
                self.run("read-usage", |client| client.usage_settings(), |this, read, cx| {
                    this.heard(&read, cx);
                    this.agents_usage = agents_state(&read);
                    this.usage = reading(read, &this.usage);
                    let restarting = this.agents_usage.as_ref().is_some_and(kuvo_box::Refusal::agents_restarting);
                    this.read_again("usage", restarting, AGENTS_AGAIN, cx);
                }, cx);
            }
            (Drawn::Own, "models") => {
                self.run("read-config", |client| client.config(), |this, read, cx| {
                    this.heard(&read, cx);
                    this.config = reading(read, &this.config);
                }, cx);
                self.run("read-offered", |client| client.models_for_defaults(false), |this, read, _| this.offered = reading(read, &this.offered), cx);
            }
            _ => {}
        }
    }

    pub(crate) fn hidden(&mut self) {
        if std::mem::take(&mut self.accounts_visible) {
            self.stop_account_refresh();
        }
        // (A tab is followed only while it's on screen.)
        self.tab_follow = None;
        self.tasks.remove("tab-follow");
        self.tasks.remove("tab-again");
    }

    fn refreshing_accounts(&self) -> bool {
        self.accounts_visible && self.side == Side::Computer && self.section == "accounts"
    }

    fn stop_account_refresh(&mut self) {
        self.providers_tries = 0;
        self.account_events.clear();
        self.tasks.remove("account-events-engine");
        self.tasks.remove("account-events-agents");
        self.tasks.remove("again-accounts");
    }

    fn follow_account_changes(&mut self, cx: &mut Context<Self>) {
        if !self.live || !self.refreshing_accounts() || !self.account_events.is_empty() {
            return;
        }
        let Some(client) = self.client.as_ref().filter(|client| client.streams()) else { return };
        for (place, task) in [(kuvo_box::Where::Engine, "account-events-engine"), (kuvo_box::Where::Agents, "account-events-agents")] {
            let follow = client.follow_account_changes(place, Timing::default());
            let updates = follow.updates().clone();
            self.account_events.push(follow);
            self.tasks.insert(task.into(), cx.spawn(async move |this, cx| {
                while updates.recv().await.is_ok() {
                    if this.update(cx, |this, cx| {
                        if this.refreshing_accounts() {
                            this.read_section("accounts", cx);
                        }
                    }).is_err() {
                        break;
                    }
                }
            }));
        }
    }

    fn take_accounts(&mut self, read: kuvo_box::Result<Accounts>, cx: &mut Context<Self>) {
        self.heard(&read, cx);
        let updating = |accounts: &Accounts| accounts.agents.iter().any(|entry| matches!(entry.program_update(), Some(ProgramUpdate::Updating)));
        let agents_unavailable = read.as_ref().map_or(true, |accounts| accounts.agents_down.is_some());
        self.update_progress_unavailable = agents_unavailable && matches!(&self.accounts, Reading::Ready(accounts) if updating(accounts));
        if !self.update_progress_unavailable {
            self.accounts = reading(read, &self.accounts);
        }
        // (Shown still reading its providers: asked again soon, more slowly each time, until they come.)
        let providers_reading = matches!(&self.accounts, Reading::Ready(accounts) if accounts.providers_reading());
        let tries = self.providers_tries;
        self.providers_tries = if providers_reading { tries.saturating_add(1) } else { 0 };
        // The slower poll also covers transports without a stream and events missed on reconnect.
        let delay = match &self.accounts {
            _ if self.update_progress_unavailable => Duration::from_secs(15),
            Reading::Ready(accounts) if updating(accounts) => Duration::from_secs(1),
            _ if providers_reading => kuvo_box::accounts::providers_again(tries),
            Reading::Ready(accounts) if accounts.agents_down.as_ref().is_some_and(kuvo_box::Refusal::agents_restarting) => AGENTS_AGAIN,
            _ => Duration::from_secs(30),
        };
        self.read_again("accounts", self.refreshing_accounts(), delay, cx);
    }

    // MARK: Whole tabs (`settings.tabs`)

    /// The page open is a computer's tab its box answers whole.
    fn reads_whole_tabs(&self) -> bool {
        self.whole_tabs && self.side == Side::Computer && self.only.is_none()
    }

    /// A change to `section` is drawn once its whole tab is read again.
    fn reads_whole(&self, section: &str) -> bool {
        self.reads_whole_tabs() && !layout::off_tabs(section)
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

    /// Asks for the tab whole, once: on a thread of its own, so a computer that's slow to answer
    /// holds nothing up (the page draws its wait meanwhile).
    fn ask_tab(&mut self, tab: String, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else { return };
        self.start_waiting(&tab, cx);
        let name = format!("tab-{tab}");
        if self.elsewhere() {
            self.pending.insert(name.clone());
            self.watch_slow(cx);
        }
        let (sender, answer) = async_channel::bounded(1);
        let asked = tab.clone();
        std::thread::spawn(move || {
            let _ = sender.send_blocking(client.settings_tab(&asked));
        });
        let task = cx.spawn(async move |this, cx| {
            let Ok(read) = answer.recv().await else { return };
            this.update(cx, |this, cx| {
                if this.pending.remove(&name) && this.pending.is_empty() {
                    this.waiting_since = None;
                    this.fresh.settled();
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
                self.page_stamp += 1;
                for page in answer.sections {
                    self.pages.insert(page.id.clone(), Reading::Ready(page));
                }
                self.tabs_read.insert(tab.to_owned());
                if self.tab_wait.as_ref().is_some_and(|(waiting, _)| waiting == tab) {
                    self.tab_wait = None;
                    self.tasks.remove("tab-unanswered");
                }
                // Without streaming, read again when the box says, while it's on screen.
                let following = self.tab_follow.as_ref().is_some_and(|(followed, _)| followed == tab);
                if let (false, true, Some(after)) = (following, self.live, answer.retry_after) {
                    let tab = tab.to_owned();
                    let task = cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(Duration::from_millis(after.max(1000))).await;
                        this.update(cx, |this, cx| {
                            if this.accounts_visible && this.reads_whole_tabs() && this.section == tab {
                                this.ask_tab(tab, cx);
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
        self.tab_follow = None;
        self.tab_wait = None;
        for name in ["tab-follow", "tab-read", "tab-again", "tab-unanswered"] {
            self.tasks.remove(name);
        }
        for key in std::mem::take(&mut self.awaiting_tab) {
            self.done(&key);
        }
    }

    /// Try Again, on a tab its computer didn't answer for.
    pub fn try_again_tab(&mut self, cx: &mut Context<Self>) {
        if !self.reads_whole_tabs() {
            return;
        }
        let tab = self.section.clone();
        self.tab_wait = None;
        self.tab_follow = None;
        self.tasks.remove("tab-follow");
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
        let Some(client) = self.client.clone() else { return };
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

    /// A page as it's read now (its lists are built again from it).
    fn put_page(&mut self, section: String, page: Reading<Page>) {
        self.page_stamp += 1;
        self.pages.insert(section, page);
    }

    fn take_page(&mut self, section: &str, read: kuvo_box::Result<Page>, cx: &mut Context<Self>) {
        self.heard(&read, cx);
        let before = self.pages.remove(section).unwrap_or(Reading::NotYet);
        self.put_page(section.to_owned(), reading(read, &before));
    }

    // MARK: Changes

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
                Ok(Changed::Stale { message, .. }) => self.problem = Some(message),
                Err(error) => self.problem = Some(said(&error)),
            }
            let tab = self.section.clone();
            return self.ask_tab(tab, cx);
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
                self.put_page(section.to_owned(), Reading::Ready(page));
            }
            Ok(Changed::Stale { message, page }) => {
                self.problem = Some(message);
                self.put_page(section.to_owned(), Reading::Ready(page));
            }
            Err(error) => {
                self.problem = Some(said(&error));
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

    #[cfg(feature = "shots")]
    pub fn show_logs_for_shot(&mut self, cx: &mut Context<Self>) {
        let row = self.items.iter().flat_map(Item::rows).find(|row| row.key == "row-logs-folder").unwrap();
        let Control::Buttons(buttons) = &row.control else { panic!("missing Show Logs") };
        self.act(buttons[0].act.clone().unwrap(), cx);
    }

    /// What a row's control asked for.
    pub fn act(&mut self, act: Act, cx: &mut Context<Self>) {
        self.problem = None;
        match act {
            Act::Change { at, value, asked } => {
                if let (false, Some(asks)) = (asked, at.asks_for(&value)) {
                    let button = if at.below(&value) { match (&at.unit, value.as_f64()) {
                        (Some(unit), Some(value)) => format!("{} {}", asks.button, unit.display(value)),
                        (None, Some(value)) if value.fract() == 0.0 && value >= i64::MIN as f64 && value <= i64::MAX as f64 => format!("{} {}", asks.button, value as i64),
                        _ => format!("{} {}", asks.button, value),
                    }} else { asks.button };
                    self.ask(asks.title, asks.body, button, Act::Change { at, value, asked: true });
                } else {
                    let key = described::key(&at.row);
                    self.set_busy(&key, "Saving…");
                    let to = at.clone();
                    let confirmed = asked && at.below(&value);
                    self.run(
                        key.clone(),
                        move |client| client.change_setting_confirmed_at(&to.section, &to.row, &to.revision, value, confirmed),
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
                    self.ask(asks.title, asks.body, asks.button, Act::Do { at, action, confirm, asked: true });
                } else {
                    let key = described::key(&at.row);
                    // What lets something use what's yours from now on: Touch ID, or the
                    // computer's password, first; not it, nothing's sent.
                    let verify = self.verified_action(&at.section, &at.row, &action).map(|title| (title, crate::confirm_you::ConfirmYou::of(cx)));
                    // (In the box's words, and from the revision it gives the action, where it does.)
                    let said = self.action_said(&at.section, &at.row, &action);
                    let words = said.and_then(|said| said.busy_words.clone()).unwrap_or_else(|| "Working…".into());
                    let was = said.and_then(|said| said.was.clone()).unwrap_or_else(|| at.revision.clone());
                    self.set_busy(&key, &words);
                    let to = At { revision: was, ..at.clone() };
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
                            // What it leads on to, as the box says (an install's sign-in).
                            if let Ok(Changed::Done(page)) = &done
                                && let Some(next) = &page.next_action
                                && let Some((_, action)) = page.action(&next.row, &next.action)
                                && let Some(account) = &action.account_action
                            {
                                this.act(described::account_act(account, &action.title), cx);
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
                                this.problem = Some(message);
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
                    self.problem = Some(format!("{} takes a number.", at.title));
                    self.rebuild(cx);
                    return;
                };
                self.act(Act::Change { at, value, asked: false }, cx);
                return;
            }
            Act::Filter => {},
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
            Act::Analytics(enabled) => {
                let home = self.home.clone();
                self.set_busy("row-share-usage", if enabled { "Turning on…" } else { "Turning off…" });
                self.run_on(home, "analytics", move |client| client.set_analytics(enabled), |this, done, _| {
                    this.done("row-share-usage");
                    match done {
                        Ok(analytics) => this.analytics = Reading::Ready(analytics),
                        Err(error) => this.problem = Some(said(&error)),
                    }
                }, cx);
            }
            Act::UseWorkQueue(on) => {
                // (One change at a time: a click while one's on its way is let go.)
                if self.busy.iter().any(|(busy, _)| busy == rows::USE_WORK_QUEUE) {
                    return;
                }
                let home = self.home.clone();
                self.set_busy(rows::USE_WORK_QUEUE, if on { "Turning on…" } else { "Turning off…" });
                self.run_on(home, "use-work-queue", move |client| client.set_use_work_queue(on), |this, done, _| {
                    this.done(rows::USE_WORK_QUEUE);
                    match done {
                        Ok(preferences) => this.queue_preferences = Reading::Ready(preferences),
                        Err(error) => this.problem = Some(said(&error)),
                    }
                }, cx);
            }
            Act::Section(id) => cx.emit(Pick { place: box_key(self.computer.as_deref().unwrap_or_default(), &id), record: true }),
            Act::Integration { id, computer } => cx.emit(OpenIntegration { id, computer }),
            Act::OldSignIns(act) => self.old_sign_ins_act(act, cx),
            Act::Go(place) => {
                self.search.update(cx, |field, cx| field.set_text("", cx));
                cx.emit(Pick { place, record: true });
            }
            Act::Found { place, row } => self.open_found(place, row, cx),
            Act::SignIn { side, account, name, sheet_title } => self.open_sign_in_titled(side, &account, &name, sheet_title, cx),
            Act::AddAgent { account, name, sheet_title } => {
                let key = format!("account-{account}");
                self.set_busy(&key, "Adding…");
                self.run(key.clone(), move |client| client.add_agent_account(&account), move |this, result, cx| {
                    this.done(&key);
                    match result {
                        Ok(account) => {
                            this.open_sign_in_titled(AccountSide::Agents, &account, &name, sheet_title, cx);
                            this.added_sign_in = Some(account);
                        },
                        Err(error) => this.problem = Some(said(&error)),
                    }
                }, cx);
            }
            Act::UpdateAgent { account } => {
                let key = format!("account-{account}");
                if self.busy.iter().any(|(busy, _)| *busy == key) {
                    return;
                }
                let updating = account.clone();
                self.account_change(account, move |client| client.update_agent(&updating), "Starting update…", cx);
            }
            Act::RenameAgent { account, name, label } => self.open_account_rename(account, name, label, cx),
            Act::Install { account, name } => {
                let key = format!("account-{account}");
                self.set_busy(&key, "Installing…");
                let installing = account.clone();
                self.run(
                    key.clone(),
                    // Installed, its accounts are read again in the same piece of work: what the
                    // box says of it after the install is what the next step goes by (before it,
                    // it offered only Install).
                    move |client| client.install_agent(&installing).map(|installed| {
                        let read = installed.installed.then(|| client.account_rows());
                        (installed, read)
                    }),
                    move |this, done, cx| {
                        this.done(&key);
                        match done {
                            Ok((installed, read)) if installed.installed => {
                                // (Installed, but its accounts couldn't be read again: said, rather
                                // than a row that still offers Install with no word why.)
                                if let Some(Err(error)) = &read {
                                    this.problem = Some(format!("{name} is installed, but its accounts couldn’t be read again. {}", said(error)));
                                }
                                if let Some(read) = read {
                                    this.accounts = reading(read, &this.accounts);
                                }
                                // Installed: on to signing in, where its box now offers it.
                                if this.offers_sign_in(AccountSide::Agents, &account) {
                                    this.open_sign_in(AccountSide::Agents, &account, &name, cx);
                                }
                            }
                            Ok((installed, _)) => this.problem = Some(format!("{name} couldn’t be installed. {}", installed.message.unwrap_or_else(|| "It isn’t installed.".into()))),
                            Err(error) => this.problem = Some(format!("{name} couldn’t be installed. {}", said(&error))),
                        }
                    },
                    cx,
                );
            }
            // Asked first where the box says to, in its words; else done at once.
            Act::Disconnect { account, confirm: Some(asks) } => self.ask(asks.title, asks.message, asks.label, Act::Disconnect { account, confirm: None }),
            Act::RemoveAgent { account, confirm: Some(asks) } => self.ask(asks.title, asks.message, asks.label, Act::RemoveAgent { account, confirm: None }),
            Act::Disconnect { account, confirm: None } => {
                let forgetting = account.clone();
                self.account_change(account, move |client| client.forget_account(&forgetting), "Disconnecting…", cx)
            }
            Act::RemoveAgent { account, confirm: None } => {
                let removing = account.clone();
                self.account_change(account, move |client| client.remove_agent_account(&removing), "Removing…", cx)
            }
            Act::SignOut { account, confirm: Some(asks) } => self.ask(asks.title, asks.message, asks.label, Act::SignOut { account, confirm: None }),
            Act::SignOut { account, confirm: None } => self.account_change(account.clone(), move |client| client.sign_out_agent(&account), "Signing out…", cx),
            Act::SetModel { path, model, was } => {
                let key = rows_model_key(path);
                self.set_busy(&key, "Saving…");
                self.run(
                    key.clone(),
                    move |client| client.set_config(path, model.as_deref(), was.as_deref()),
                    move |this, done, cx| {
                        this.done(&key);
                        match done {
                            Ok(config) => this.config = Reading::Ready(config),
                            Err(error) => {
                                // Refused (changed meanwhile, or unreadable): what's there now.
                                this.problem = Some(said(&error));
                                this.read_section("models", cx);
                            }
                        }
                    },
                    cx,
                );
            }
            Act::Open(url) => {
                kuvo_ui::links::open(&url, kuvo_ui::links::Place::Settings, cx);
                // (Said to the window, which helps a permission along where that's what it is.)
                cx.emit(Opened { address: url });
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
                cx.emit(Opened { address: url });
            }
            Act::SetNotice(notice, on) => {
                let Reading::Ready(usage) = &self.usage else { return };
                let mut notices = usage.notices;
                let key = match notice {
                    Notice::AlmostOut => {
                        notices.under_ten_percent = on;
                        "notice-almost-out"
                    }
                    Notice::CuttingItClose => {
                        notices.healthy_to_close = on;
                        "notice-close"
                    }
                    Notice::WillRunOut => {
                        notices.close_to_running_out = on;
                        "notice-run-out"
                    }
                };
                let based = usage.version.clone();
                // A part changed on another computer meanwhile is turned away: the box's is shown.
                self.change(key, move |client| client.set_usage_notices(notices, based.as_deref()), |this, usage| this.usage = Reading::Ready(usage), cx)
            }
            Act::SetAutoArchiveDays(days) => self.change_archive("auto-archive-days", move |client| client.set_auto_archive_days(days), cx),
            Act::SetAutoArchiveMerged(on) => self.change_archive("auto-archive-merged", move |client| client.set_auto_archive_merged(on), cx),
            Act::Update(UpdateAct::Restart) => crate::home::ask_to_restart(cx),
            Act::Update(asked) => {
                let Some((updates, _)) = self.updates.clone() else { return };
                updates.update(cx, |updates, cx| match asked {
                    UpdateAct::Check => updates.check(cx),
                    UpdateAct::Checks(on) => updates.set_checks(on, cx),
                    UpdateAct::Downloads(on) => updates.set_downloads(on, cx),
                    UpdateAct::Betas(on) => updates.set_betas(on, cx),
                    UpdateAct::Restart => {}
                });
                // (What it says now, at once: the observer above goes after this.)
                self.updates = Some((updates.clone(), updates.read(cx).facts().clone()));
            }
            Act::Yours(change) => crate::yours::change(change, cx),
            // The box's Try Again for its coding agents: busy until it answers (once they run,
            // or with how they stand now), then the page read again from the box.
            Act::TakeAction(action) => {
                let key = rows::AGENTS_DOWN.to_owned();
                self.set_busy(&key, "Starting…");
                self.run(
                    key.clone(),
                    move |client| client.take_action(&action),
                    move |this, done, cx| {
                        this.done(&key);
                        // (Its state again is what the page reads next; anything else is said.)
                        if let Err(error) = &done
                            && !error.refusal().is_some_and(kuvo_box::Refusal::about_agents)
                        {
                            this.problem = Some(said(error));
                        }
                        this.read_shown(cx);
                    },
                    cx,
                );
            }
        }
        self.rebuild(cx);
    }

    /// A change to a row: busy while it goes, then the box's answer, or its refusal over the page.
    fn change<T: Send + 'static>(
        &mut self,
        key: &str,
        work: impl FnOnce(&BoxClient) -> kuvo_box::Result<T> + Send + 'static,
        take: impl FnOnce(&mut SettingsView, T) + 'static,
        cx: &mut Context<Self>,
    ) {
        let key = key.to_owned();
        self.set_busy(&key, "Saving…");
        let done_key = key.clone();
        self.run(
            key,
            work,
            move |this, done, _| {
                this.done(&done_key);
                match done {
                    Ok(value) => take(this, value),
                    Err(error) => this.problem = Some(said(&error)),
                }
            },
            cx,
        );
    }

    /// A change to the archive choices, for all yours: asked of the window's computer, busy while
    /// it goes (one at a time: a click while one's on its way is let go), then what it answered.
    fn change_archive(&mut self, key: &str, work: impl FnOnce(&BoxClient) -> kuvo_box::Result<UsageSettings> + Send + 'static, cx: &mut Context<Self>) {
        if self.busy.iter().any(|(busy, _)| busy.starts_with("auto-archive-")) {
            return;
        }
        let (key, home) = (key.to_owned(), self.home.clone());
        self.set_busy(&key, "Saving…");
        self.run_on(home, key.clone(), work, move |this, done, _| {
            this.done(&key);
            match done {
                Ok(archive) => this.archive = Reading::Ready(archive),
                Err(error) => this.problem = Some(said(&error)),
            }
        }, cx);
    }

    /// A change to an account, then the accounts read again.
    fn account_change(&mut self, account: String, work: impl FnOnce(&BoxClient) -> kuvo_box::Result<()> + Send + 'static, words: &str, cx: &mut Context<Self>) {
        let key = format!("account-{account}");
        self.set_busy(&key, words);
        let done_key = key.clone();
        self.run(
            key,
            move |client| work(client).and_then(|_| client.account_rows()),
            move |this, done, cx| {
                this.done(&done_key);
                match done {
                    Ok(accounts) => this.take_accounts(Ok(accounts), cx),
                    Err(error) => this.problem = Some(said(&error)),
                }
            },
            cx,
        );
    }

    fn open_account_rename(&mut self, account: String, name: String, label: String, cx: &mut Context<Self>) {
        let field = cx.new(|cx| {
            let mut field = TextField::new(cx).placeholder("Name");
            field.set_text(label, cx);
            field
        });
        let events = cx.subscribe(&field, |this: &mut SettingsView, _, event: &TextFieldEvent, cx| {
            match event {
                TextFieldEvent::Submit(_) => this.save_account_name(cx),
                TextFieldEvent::Cancel => this.rename_account = None,
                TextFieldEvent::Changed => {}
            }
            cx.notify();
        });
        self.rename_account = Some(RenameAccount { account, name, field, focus: true, _events: events });
    }

    fn save_account_name(&mut self, cx: &mut Context<Self>) {
        let Some(sheet) = &self.rename_account else { return };
        let label = sheet.field.read(cx).text().trim().to_owned();
        if label.is_empty() {
            return;
        }
        let account = sheet.account.clone();
        self.rename_account = None;
        let renaming = account.clone();
        self.account_change(account, move |client| client.rename_agent_account(&renaming, &label), "Renaming…", cx);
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
        let field = cx.new(|cx| TextField::new(cx).placeholder("Folder name"));
        let events = cx.subscribe(&field, |this: &mut SettingsView, _, event: &TextFieldEvent, cx| {
            match event {
                TextFieldEvent::Submit(_) => this.make_new_folder(cx),
                TextFieldEvent::Cancel => this.new_folder = None,
                TextFieldEvent::Changed => {
                    if let Some(new) = this.new_folder.as_mut() {
                        new.problem = None;
                    }
                }
            }
            cx.notify();
        });
        self.new_folder = Some(NewFolder { field, focus: true, making: false, problem: None, _events: events });
        cx.notify();
    }

    /// The name typed in New Folder…, while it's open.
    pub fn new_folder_field(&self) -> Option<&Entity<TextField>> {
        self.new_folder.as_ref().map(|new| &new.field)
    }

    /// Asks the computer to make the folder named in New Folder…, in the folder shown; made, the
    /// chooser opens it, ready for Choose. Refused, it says why in place.
    pub(crate) fn make_new_folder(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.folder_picker.as_ref().and_then(|picker| picker.folder.as_ref()).map(|folder| folder.path.clone()) else { return };
        let Some(new) = self.new_folder.as_mut().filter(|new| !new.making) else { return };
        let name = new.field.read(cx).text().to_owned();
        if name.trim().is_empty() {
            return;
        }
        new.making = true;
        new.problem = None;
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
                        new.making = false;
                        new.problem = Some(said(&error));
                        new.focus = true;
                    }
                }
            }
        }, cx);
    }

    /// Opens the confirm the box asked for, with its words; `act` is what going ahead does.
    fn ask(&mut self, title: String, body: String, button: String, act: Act) {
        self.focus_confirm = true;
        self.confirm = Some(Confirm { title, body, button, act, calm: false });
    }

    fn confirmed(&mut self, cx: &mut Context<Self>) {
        let Some(confirm) = self.confirm.take() else { return };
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
    /// The Vault's own sheet on this computer, by its name. Back Up asks Touch ID first (as showing
    /// a value does); Restore asks for the file first; nothing opens where either is cancelled.
    pub fn open_vault_sheet(&mut self, name: &str, cx: &mut Context<Self>) {
        let Some(which) = vault_sheets::Which::of(name) else { return };
        let Some(client) = self.client.clone() else { return };
        match which {
            // (The same check as showing a value: one approval lasts a while; where this computer
            // has no check, it goes on; one that can't ask now says so.)
            vault_sheets::Which::Backup => {
                use crate::confirm_you::Answer;
                let seeing = crate::confirm_you::SeeValues::of(cx);
                let ask = move || seeing.map_or(Answer::NoCheck, |seeing| seeing.check("back up the Vault"));
                let then = move |this: &mut SettingsView, answer: Answer, cx: &mut Context<SettingsView>| match answer {
                    Answer::Yes | Answer::NoCheck => this.show_vault_sheet(client, which, None, cx),
                    Answer::CantAsk => {
                        this.problem = Some("Couldn’t check that it’s you, so the backup wasn’t started.".into());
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
            vault_sheets::Which::Restore if self.live => {
                let picked = cx.prompt_for_paths(gpui::PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some("Choose".into()) });
                cx.spawn(async move |this, cx| {
                    let Ok(Ok(Some(paths))) = picked.await else { return };
                    let Some(path) = paths.into_iter().next() else { return };
                    this.update(cx, |this, cx| this.show_vault_sheet(client, which, Some(path), cx)).ok();
                })
                .detach();
            }
            _ => self.show_vault_sheet(client, which, None, cx),
        }
    }

    /// The Vault's sheet shown (a backup to restore already chosen, where it's Restore).
    pub fn show_vault_sheet(&mut self, client: BoxClient, which: vault_sheets::Which, chosen: Option<std::path::PathBuf>, cx: &mut Context<Self>) {
        let bots = self.vault_bots();
        let sheet = cx.new(|cx| {
            let mut sheet = VaultSheet::new(client, self.live, which, bots, cx);
            if let Some(path) = chosen {
                sheet.chose_backup(path, cx);
            }
            sheet
        });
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
        let who = page.row("items").and_then(|items| items.add.as_ref()).and_then(|add| add.menu.iter().find_map(|kind| kind.form.as_ref()?.fields.iter().find(|field| field.id == "who").cloned()));
        vault_sheets::Bots { bots: who.and_then(|who| who.many).map(|many| many.choices.into_iter().map(|choice| (choice.id, choice.title)).collect()).unwrap_or_default() }
    }

    pub(crate) fn open_form(&mut self, at: At, action: String, form: kuvo_box::settings_pages::Form, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else { return };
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
                    this.take_changed(&at.section, &at.row, Ok(changed.clone()), cx);
                }
                // (What it shows changed meanwhile: the page under it is the box's now; the sheet
                // stays with what was typed, and says so.)
                FormEvent::Stale(page) => {
                    this.put_page(at.section.clone(), Reading::Ready(page.clone()));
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

    fn offers_sign_in(&self, side: AccountSide, account: &str) -> bool {
        let (Reading::Ready(accounts), Some(client)) = (&self.accounts, &self.client) else { return false };
        // As the box says: a sign-in among its actions, one this app can start from where it runs.
        accounts.find(side, account).is_some_and(|entry| entry.actions.iter().any(|action| action.signs_in() && action.offered(client.here())))
    }

    pub fn open_sign_in(&mut self, side: AccountSide, account: &str, name: &str, cx: &mut Context<Self>) {
        let Reading::Ready(accounts) = &self.accounts else { return };
        let Some(title) = accounts.find(side, account)
            .and_then(|entry| entry.actions.iter().find(|action| action.signs_in()))
            .and_then(|action| action.sheet_title.clone()) else { return };
        self.open_sign_in_titled(side, account, name, title, cx);
    }

    fn open_sign_in_titled(&mut self, side: AccountSide, account: &str, name: &str, title: String, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else { return };
        // (Its agent's mark beside the title, as the box gives it for the account's row.)
        let mark = match (&self.accounts, self.pages.get("accounts")) {
            (Reading::Ready(accounts), _) => accounts.find(side, account).and_then(|entry| entry.service.clone()),
            // (A box that describes Accounts: the mark on the account's row.)
            (_, Some(Reading::Ready(page))) => page.rows().find(|row| row.value.as_ref().and_then(|value| value.get("id")).and_then(Value::as_str) == Some(account)).and_then(|row| row.mark.clone()),
            _ => None,
        };
        let sheet = cx.new(|cx| SignIn::new(client, self.live, side, account, name, cx).sheet_title(title).mark(mark));
        // Closed, however it ended (a key may have gone in as it closed): Accounts read again.
        self.sign_in_closed = Some(cx.subscribe(&sheet, |this: &mut SettingsView, _, closed: &sign_in::Closed, cx| {
            this.sign_in = None;
            this.sign_in_closed = None;
            let remove = this.added_sign_in.take().filter(|_| !closed.signed_in);
            if this.reads_whole("accounts") {
                // (Its whole tab again, the unfinished account it added let go first.)
                this.run("sign-in-closed", move |client| match remove {
                    Some(account) => client.remove_unfinished_agent_account(&account),
                    None => Ok(()),
                }, |this, done, cx| {
                    if let Err(error) = &done { this.problem = Some(said(error)); }
                    let tab = this.section.clone();
                    this.ask_tab(tab, cx);
                }, cx);
                cx.notify();
                return;
            }
            this.run("read-accounts", move |client| {
                if let Some(account) = remove { client.remove_unfinished_agent_account(&account)?; }
                client.account_rows()
            }, |this, read, cx| {
                if let Err(error) = &read { this.problem = Some(said(error)); }
                this.take_accounts(read, cx);
            }, cx);
            cx.notify();
        }));
        sheet.update(cx, |sheet, cx| sheet.start(cx));
        self.sign_in = Some(sheet);
        cx.notify();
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

/// The key of a model setting's row.
fn rows_model_key(path: &[&str]) -> String {
    let ix = ["model", "agents", "subagent_model"].iter().position(|first| path.first() == Some(first)).unwrap_or(0);
    format!("model-{ix}")
}

/// What a read makes of what's shown: what it read, or (failing) what was there, else why.
fn reading<T: Clone>(read: kuvo_box::Result<T>, before: &Reading<T>) -> Reading<T> {
    match (read, before) {
        (Ok(value), _) => Reading::Ready(value),
        (Err(_), Reading::Ready(value)) => Reading::Ready(value.clone()),
        (Err(error), _) => Reading::Failed(said(&error)),
    }
}
