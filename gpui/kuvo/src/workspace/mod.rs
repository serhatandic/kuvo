//! The window: one column with your bots, your sessions and the way to everything else (`column.rs`),
//! and beside it the page open. In Sessions that's the conversation open, a list of sessions or, for a
//! new one, the landing view, with the side panel beside it; in Bots, a bot's page or its own
//! conversation; in the Work Queue, the queue or an item's page. In a narrow window the column folds
//! away.

pub(crate) mod update_reads;

use std::collections::{HashMap, HashSet};

use std::time::Duration;

use gpui::{AnimationExt as _, 
    AnyElement, AnyWindowHandle, App, AppContext as _, Context, Entity, FocusHandle, Focusable, InteractiveElement, IntoElement, MouseButton,
    MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Render, ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled,
    Subscription, Task, Window, deferred, div, prelude::FluentBuilder as _, px,
};
use kuvo_box::accounts::Confirm;
use kuvo_box::follow::{Follow, ListUpdate, Timing};
use kuvo_box::models::StartIn;
use kuvo_box::project_place::Startable;
use kuvo_box::sessions::{Facts, project_name};
use kuvo_box::areas::{Computer, Waiting};
use kuvo_box::follow::Followed;
use kuvo_box::{BoxClient, BoxInfo, Listing, Where};
use kuvo_ui::{
    ActiveTheme, StyledType, TypeSize,
    menu::{Menu, PopoverMenuHandle},
};

use crate::area::{Area, Back, Forward, OpenHelp, OpenPlace, ShowAccounts, ShowBots, ShowChief, ShowComputers, ShowLibrary, ShowMarketplace, ShowQueue, ShowSessions, ShowSettings, ShowUsage, UsageFilter};
use crate::areas::{AreaView, Go, Picked, PickedAfterDelete, Reachability, Reading};
use crate::composer::{Composer, ComposerEvent, Target};
use crate::conversation::ConversationView;
use crate::rings::{self, Rings};
use crate::session_menu::{
    self, ActivePopover, ArchiveSession, ConfirmDeletePopover, DeleteSession, PopoverAnchor,
    RenamePopover, RenameSession, SessionMenu,
};
use crate::sidebar::Line;
use crate::panel::{self, Kind, PanelEvent, Place, SidePanel};
use crate::this_kuvo::{Stands, ThisKuvo, ThisKuvoEvent, Unchecked};
use crate::{FillPanel, NewSession, OpenFolder, ShowChanges, ShowFiles, ToggleAppearance, TogglePanel, ToggleSidebar, areas, landing, sidebar, time, title_bar};

mod actions;
mod bots;
mod column;
mod computers;
mod feedback;
mod fill;
mod heard;
mod help;
mod start;
mod navigation;
mod opening;
mod panels;
mod render;
pub mod search;
mod sessions;
mod sessions_page;
mod startup;

use panels::{LayoutWidths, SidebarDrag};
pub use sessions_page::SessionsPage;
pub(crate) use sessions_page::{by_bots_of, page_key};

/// How long typing pauses before the box is asked to search conversations.
const SEARCH_PAUSE: Duration = Duration::from_millis(300);
/// How many conversations a search shows: the most a box finds, as archived ones, listed below the
/// rest, are among them.
const SEARCH_MOST: usize = 50;
/// How long before a box that couldn't say whether the first minutes were had is asked again.
const WELCOME_AGAIN: Duration = Duration::from_secs(2);
/// Narrower than this, the column folds away.
pub const NARROW: Pixels = px(720.);
/// How far back the window remembers where it's been.
const HISTORY: usize = 100;
/// Bring Your Bots Over's key in Bots: a page of its own, not a row.
pub const IMPORT_PAGE: &str = "import";

/// How far a conversation's scrolled within a row before where it's read up to is kept again.
const READ_AT_STRETCH: f32 = 120.;
/// Where the window was: a place back and forward go to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Nav {
    Landing,
    Session(String),
    /// The sessions a project's bots started, or the archived ones.
    List(SessionsPage),
    /// Another area, and the row picked in it (none: its own page).
    Area(Area, Option<String>),
    /// A bot's own conversation, in Bots (whichever session the box says is its conversation then).
    BotChat { bot: String },
}

/// Where a page leads up to ([`Workspace::up`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Up {
    pub area: Area,
    pub name: SharedString,
    /// The area's front page, which its keys open too.
    pub front: bool,
}

/// A place in the window's history, as it was when it was left: Back and Forward bring back both.
#[derive(Clone, Debug)]
struct Step {
    nav: Nav,
    /// How far down its conversation was read (none: at its latest, or no conversation).
    read: Option<crate::yours::ReadAt>,
    /// Only the ids of the folds the reader opened, never their rows or outputs.
    folds: Option<(String, std::rc::Rc<[crate::entries::Fold]>)>,
}

impl Step {
    fn new(nav: Nav) -> Self {
        Self { nav, read: None, folds: None }
    }
}

/// What's still to open of where the window was last time ([`crate::yours::Spot`]), once the
/// box says it's there: until then nothing's drawn in its place (no landing view first), and
/// what's gone since, or a box that can't be reached, leaves the area's own list, quietly.
#[derive(Default)]
struct Restoring {
    /// The conversation open in Sessions: once the session list is read.
    session: Option<String>,
    /// The bot whose conversation was open in Bots: once Bots' list is read, with Bots in front.
    bot: Option<String>,
    /// The rows picked in the other areas, picked again at once: unpicked once their list is
    /// read without them.
    picks: Vec<(Area, String)>,
    /// Where each conversation was read up to, by its session: brought into view as it opens.
    reading: std::collections::BTreeMap<String, crate::yours::ReadAt>,
}

/// A bot's own conversation, shown in Bots in its page's place.
struct BotChat {
    bot: String,
    session: String,
    computer: Option<String>,
    view: Entity<ConversationView>,
}

/// The conversation of a bot that just moved, read from its new computer: what was on screen stays
/// until this has something to show.
struct MovedChat {
    chat: BotChat,
    _came: Subscription,
}

/// How the session lists stand.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Lists {
    Loading,
    /// The box can't read its engine yet.
    Waiting(String),
    /// The box waits for its update.
    Held,
    Failed(String),
    Ready,
}

/// How the box stands with this app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BoxState {
    Connecting,
    Connected,
    Held,
    Unreachable(String),
}

/// What's said of a computer whose box the update gate holds: its title, and what brings it up to
/// date. `name`: the computer's (none: "This computer"); `here`: it's this Mac's own box. The window's
/// notice and the Computers area's page say it in the same words.
pub fn held_words(name: Option<&str>, here: bool) -> (String, String) {
    let subject = name.filter(|name| !name.is_empty()).unwrap_or("This computer");
    let title = format!("{subject}’s Kuvo is older than this app");
    let next = if here {
        "It can’t be used here until it’s updated.".to_owned()
    } else {
        let computer = if subject == "This computer" { "this computer" } else { subject };
        format!("Kuvo on {computer}{HELD_ELSEWHERE}")
    };
    (title, next)
}

/// How the gate's words for another computer end (`held_words`).
const HELD_ELSEWHERE: &str = " needs an update before it can be used here.";

/// What's said of a computer whose Kuvo lacks some of what this app shows (only behind): it's used
/// as it is.
pub fn behind_words() -> &'static str {
    "It works here as it is. What’s new in this app shows there once it’s updated."
}

/// What the title bar's update chip says: of the computer the window shows while its box waits for
/// an update, the box's words where the box that lists your computers has some (its row's
/// `update`), else the gate's own (`held_words`); or of this Mac's own
/// Kuvo while it waits to take the release this app carries. Whether it's under way, and what its
/// card offers: always something that works, where anything can be done from here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeldUpdate {
    /// The computer's key, as your computers' list names it (none: not listed there).
    pub key: Option<String>,
    pub title: String,
    pub detail: String,
    pub updating: bool,
    /// It couldn't be updated, or has waited a long while: drawn with a warning.
    pub attention: bool,
    pub action: Option<kuvo_box::areas::ComputerAction>,
    /// What the action does.
    pub does: Option<UpdateDoes>,
    /// It's this Mac's own Kuvo's update (it waits for your sessions here: "Update Ready").
    pub own: bool,
}

/// What Update Now asks of the box that lists your computers.
type Asked = Box<dyn FnOnce(&BoxClient) -> kuvo_box::Result<()> + Send>;

/// What the update chip's action does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateDoes {
    /// Asks the box that lists your computers to take the release waiting for it now (its own
    /// row's `update-here`).
    Here,
    /// Opens Add a Computer on the box that lists your computers (a box from before offers it for a
    /// machine it can't update).
    AddMachine,
}

/// The update chip's card: open, asking first (the box's confirm), sending, or why it couldn't.
#[derive(Default)]
struct UpdateCard {
    open: bool,
    confirming: bool,
    sending: bool,
    error: Option<String>,
    _task: Option<Task<()>>,
}

/// The title bar's update notifier's card: open, Update Now asked of a computer (by key),
/// Dismiss on its way, or why what was asked couldn't be done.
#[derive(Default)]
struct FleetCard {
    open: bool,
    retrying: Option<String>,
    /// Check Now is on its way to the computers it asks.
    checking: bool,
    error: Option<String>,
    _task: Option<Task<()>>,
}

/// One computer in the update notifier's card: its key, name and how its update stands.
#[derive(Clone, Debug, PartialEq)]
pub struct FleetRow {
    pub key: String,
    pub name: String,
    pub standing: crate::fleet::Standing,
}

/// Whether the box says you've had the app's first minutes with it (`welcomed` in `kuvo/setup`).
enum Welcome {
    /// Not asked yet (or it couldn't say): asked as the box is reached.
    Unknown,
    Asking,
    /// It said (or this device knows): where they haven't been had, they're over the window.
    Known,
}

enum Open {
    Landing,
    List(SessionsPage),
    Conversation { view: Entity<ConversationView>, session: String },
}

/// Asked of what holds the window's workspaces ([`crate::home::Home`]) from the switcher.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Switch {
    OpenMoved { computer: String, target: kuvo_box::moves::Target },
    /// Show the computer with this key.
    To(String),
    /// Open a session on another connected computer.
    Session { computer: String, session: String },
    /// Open a session on another connected computer at a message (the Library's "Show in conversation").
    SessionAt { computer: String, session: String, message: Option<String> },
    /// This app was removed from your devices: pair it again.
    PairAgain,
    /// Something was asked of the box that lists your computers (Update Now): read the list again
    /// where it isn't followed.
    ReadList,
    /// Update Now for this Mac's own Kuvo, by the installer this app carries: `now`, else once
    /// the work on it ends (at once where none is).
    /// Show this computer in Settings, on the box that lists your computers: its page, or (none) Add
    /// a Computer.
    ShowComputer(Option<String>),
    /// This computer's last setup was wiped: its installer is asked again, and offers to set
    /// Kuvo up here anew.
    Reinstall,
}

impl gpui::EventEmitter<Switch> for Workspace {}

pub struct Workspace {
    client: BoxClient,
    moves: Entity<crate::moves::MovesView>,
    image_viewer: Entity<crate::image_viewer::ImageViewer>,
    insights: Entity<crate::insights::InsightsView>,
    library: Entity<crate::library::LibraryView>,
    marketplace: Entity<crate::marketplace::MarketplaceView>,
    /// Your computers as this app reaches them, where the window can show another's (none: a
    /// workspace by itself, which shows its one box).
    switching: Option<crate::home::Switching>,
    /// The box that lists your computers (the nearest), which does what their rows offer.
    lister: Option<BoxClient>,
    /// How bringing this Mac's own Kuvo up to date stands, where this app does it.
    /// Whether this app carries a release it brings this Mac's own Kuvo up to (its installer).
    /// How the gate stood when `kuvo/info` was last taken: one that changes since (the box updated,
    /// its server started again on new code) has `kuvo/info` read again.
    gate_seen: kuvo_box::gate::Gate,
    /// The title bar's update chip's card.
    update_card: UpdateCard,
    /// Whether the title bar's notifications are open.
    notifications_open: bool,
    pub(crate) update_sources: Option<kuvo_box::boxes::Boxes>,
    update_reads: update_reads::Checks,
    fleet_card: FleetCard,
    /// Its box is being reached again, on your word (Try Again).
    reaching_again: bool,
    /// Whether it follows the box (the app), or shows what it's handed (tests and shots).
    live: bool,
    info: Option<BoxInfo>,
    box_state: BoxState,
    listing: Listing,
    /// The conversation open in Sessions as last told read on its computer, and up to which
    /// turn end (`tell_read`).
    read_told: Option<(Option<String>, String, f64)>,
    lists: Lists,
    open: Open,
    /// The open session's conversation on the computer it went to, until it's been read there.
    moved_session: Option<(Entity<ConversationView>, Subscription)>,
    landing: Entity<Composer>,
    /// Each conversation's composer, kept with its draft (and any send on its way) while you're
    /// in another.
    composers: HashMap<String, (Entity<Composer>, Subscription)>,
    recent_composers: Vec<String>,
    /// Only the last dismissed answer of a session whose editor was released.
    dismissed_suggestions: HashMap<String, String>,
    /// Where the landing view starts a new session: the newest project's, set as the list is first
    /// read and again as the landing view opens (so it doesn't move while you write), unless one's
    /// been picked.
    landing_place: Option<StartIn>,
    landing_picked: bool,
    /// Where new sessions started before the landing was set to no project for what's begun there.
    landing_before: Option<start::Before>,
    /// The projects a new one can start in on the computer picked in Runs on, as this computer's
    /// box lists them (`projects.startable`), by that computer's key: none until read, or where
    /// they can't be said (that computer away, or a box that doesn't list them).
    startable: Option<(String, Vec<Startable>)>,
    startable_read: Option<Task<()>>,
    /// The project (this computer's folder) set before another computer was picked in Runs on that
    /// has none of it, and whether it was picked: put there as it starts, once that computer's list
    /// says it can be (and picked as before).
    carry: Option<(String, bool)>,
    /// What the box said of sessions started here, until its list has them: their projects.
    started: HashMap<String, Option<String>>,
    /// What a chat begun here is called, until its list has it.
    begun: HashMap<String, String>,
    /// Sessions started here on another computer (picked in Runs on), by that computer's key, until
    /// the setup's list says where they are.
    started_on: HashMap<String, String>,
    opening_session: Option<Task<()>>,
    /// Where a new session or bot can run, as the nearest box says it (`kuvo/setup/runs-on`).
    runs_on: Vec<kuvo_box::models::RunsOnComputer>,
    _runs_on_follow: Option<Follow<Followed<kuvo_box::models::RunsOn>>>,
    /// Sessions started here whose first message didn't go (or came back with why), while you were
    /// elsewhere: marked in the sidebar until opened.
    unsent: HashSet<String>,
    collapsed: std::collections::BTreeSet<String>,
    /// Sessions whose sub-sessions show under them, as `collapsed` remembers the projects folded:
    /// each with whether "Show all" was pressed.
    unfolded: HashMap<String, bool>,
    /// COMPAT(2027-03-11): Chats had no page in the first releases.
    all_chats: bool,
    /// "Needs You" lists every session waiting on you, past its first few ("N more").
    all_needs: bool,
    /// Projects whose list "Show more" opened further, as far as the box's page for them goes: each
    /// with the cursor asked with, asked again as the list changes (`kuvo/sessions/page`).
    pages: HashMap<String, ProjectPage>,
    /// Now, as the sidebar's times count from it (fixed for shots).
    now: Option<f64>,
    focus: FocusHandle,
    sidebar_toggle_focus: FocusHandle,
    archive: sessions_page::Archive,
    /// The column's sessions and a page of them while the keyboard walks them: where it is (a line's
    /// key), and the focus and the scrolling of each.
    walked: Option<String>,
    list_focus: FocusHandle,
    /// All of the column.
    column_focus: FocusHandle,
    list_scroll: ScrollHandle,
    /// How often the sidebar's list was laid out: for tests.
    list_drawn: usize,
    list: column::ColumnList,
    /// The face of the bot whose chat is open, in the title bar.
    chat_face: crate::bot_face::layer::LoneFace,
    page_focus: FocusHandle,
    page_scroll: ScrollHandle,
    session_menu: SessionMenu,
    /// The card the row under the pointer shows (#5481).
    card: crate::session_card::Card,
    /// The side panel beside the conversation, whether it's open, its width (kept while it's
    /// closed), and where a drag of its edge started (the pointer's x and the width then).
    panel: Entity<SidePanel>,
    panel_open: bool,
    fill: fill::PanelFill,
    panel_key: Option<String>,
    panels: std::collections::BTreeMap<String, crate::yours::PanelPlace>,
    /// Another card is over the window ([`Workspace::set_noted`]).
    noted: bool,
    /// "How did you hear about Kuvo?", after a first purchase in this window.
    heard: Option<crate::heard_note::HeardNote>,
    /// What an agent showed in the side panel for a conversation not in view yet, by its session:
    /// opened as it comes into view.
    panel_shown_later: HashMap<String, (Kind, Option<String>)>,
    panel_width: Pixels,
    /// The Activity column beside the conversation, open or closed for the window (its header's
    /// button toggles it); the conversation's Activity it shows, while it does; and each
    /// conversation's card, kept paused while the column stays open and its conversation's view
    /// lives, so going back to it finds it as you left it.
    activity_open: bool,
    activity: Option<(gpui::WeakEntity<crate::work_bars::WorkBars>, Entity<crate::work_bars::ActivityCard>)>,
    activity_cards: Vec<(gpui::WeakEntity<crate::work_bars::WorkBars>, Entity<crate::work_bars::ActivityCard>)>,
    /// The window's width as last drawn: whether its buttons have room to open the Activity column
    /// and the side panel side by side.
    last_wide: Pixels,
    /// The layout widths last measured for the window, read by what's drawn.
    layout: LayoutWidths,
    /// Where the conversations open were read up to as last kept (`keep_place`), by session, and
    /// what follows their scrolling to keep it again as it moves on.
    reading_kept: std::collections::BTreeMap<String, crate::yours::ReadAt>,
    _open_reading: Option<Subscription>,
    _bot_reading: Option<Subscription>,
    resizing: Option<(Pixels, Pixels)>,
    sidebar_drag: Option<SidebarDrag>,
    quick_search: Option<search::Search>,
    /// Where the window was, the latest first, for the search (`search::finds`), and the computer
    /// whose places from last time are among them.
    been: Vec<String>,
    been_of: Option<String>,
    #[cfg(feature = "stand-in")]
    search_held: bool,
    /// New Project's sheet, while it's open, and what follows what it says.
    create_project: Option<(Entity<crate::create_project::CreateProject>, Subscription)>,
    /// Import Bots, while it's open: the page, what follows it, and its computer's key (none:
    /// the window's).
    bot_import: Option<(Entity<crate::bot_import::BotImport>, Subscription, Option<String>)>,
    /// Inline Add Key modal opened from an imported bot's chat reminder bar (draft 05 / 07).
    add_key: Option<(Entity<crate::bot_import::AddKeySheet>, Subscription)>,
    /// In-flight read of an imported bot's chat reminder.
    bot_reminder_task: Option<Task<()>>,
    /// Remove Project's confirm, while it's open.
    pub(crate) removing_project: Option<crate::remove_project::Removing>,
    /// Removals confirmed and then closed while their computer is woken, by their project's key.
    pub(crate) removals_under_way: HashMap<String, crate::remove_project::Removing>,
    /// How many times Remove Project was asked for: only the last one's confirm opens.
    pub(crate) removals_asked: u64,
    /// The area open, the areas' views (kept while hidden), and the accounts' rings.
    area: Area,
    areas: Vec<(Area, Entity<AreaView>)>,
    /// The setup's account, as the box holds it (#5112): Plans, Settings › Account, the sidebar's
    /// quiet offer.
    account: Entity<crate::plans::Account>,
    rings: Entity<Rings>,
    /// What the Help menu and What's New show, as the box says (`kuvo/help`), once it's said, and
    /// how it stands with this box.
    help: Option<kuvo_box::help::Help>,
    help_read: help::HelpRead,
    news: help::Telling,
    /// The column's menu of the other places.
    more_menu: PopoverMenuHandle,
    feedback: Option<Entity<feedback::Feedback>>,
    /// Help › Keyboard Shortcuts, while it shows.
    shortcuts: Option<(Entity<crate::shortcuts_sheet::ShortcutsSheet>, Subscription)>,
    /// The bot's conversation last opened in Bots (kept while its page shows), and whether it's
    /// what Bots shows now.
    bot_chat: Option<BotChat>,
    moved_chat: Option<MovedChat>,
    in_bot_chat: bool,
    /// The window hasn't been anywhere yet (the first minutes were just had, or nothing's kept from
    /// last time): it opens on Chief's conversation once the box's bots name it.
    chief_first: bool,
    /// Until when it waits for that at most, once it does.
    chief_waits: Option<Task<()>>,
    /// The app's first minutes, or its plans again, over the window.
    opening: Option<opening::Over>,
    /// The installs and sign-ins asked for there, while any of them goes on: on which computer, by
    /// its key (none: the window's own).
    sign_ins: Vec<(Option<String>, Entity<crate::plan_list::sign_ins::SignIns>, Subscription)>,
    /// What Chief asks first, once it was in his chat; the view of his chat it's in; and whether he
    /// had an agent as his guide last said, or which is on its way.
    first_jobs: Option<(Entity<crate::first_jobs::FirstJobs>, Subscription)>,
    chief_followed: Option<(gpui::EntityId, Subscription)>,
    chief_has: Option<Option<(bool, Option<String>)>>,
    /// Bots (or ⇧⌘C) was asked for before its list was read: Chief opens once it is.
    chief_when_listed: bool,
    /// A workspace can be behind another one even in a visible window.
    front: bool,
    window_visible: bool,
    content_visible: bool,
    hide_pages: Option<Task<()>>,
    pages_paused: bool,
    /// Whether Bots' main view was on screen as the window was last drawn.
    groups_on_screen: bool,
    import_on_screen: bool,
    /// The bot whose conversation shows, as Bots was last told.
    chat_open: Option<String>,
    /// How many things wait on you in each area, as the box counts them (`kuvo/waiting`): followed
    /// where its box streams, else read again as its session list changes.
    waiting: Waiting,
    /// The box couldn't say those counts when last asked (a computer still starting): what's
    /// kept from before shows as unconfirmed until it says them again.
    waiting_unconfirmed: bool,
    queue_badge_open_pending: bool,
    queue_waiting: Option<usize>,
    queue_badge_said: Option<usize>,
    /// How many times the box is being told the Work Queue was opened: no count until it's read
    /// again after the last.
    queue_seen_telling: usize,
    queue_badge_task: Option<Task<()>>,
    waiting_task: Option<Task<()>>,
    /// The list changed while a read of what waits was on its way: read once more after it.
    waiting_again: bool,
    /// Your computers, as the box lists them (`kuvo/computers`): the title bar's switcher and the
    /// Computers area draw them. Followed where its box streams, else read as the box is reached
    /// and as Computers opens.
    computers: Reading<Vec<Computer>>,
    computers_reachability: Reachability,
    /// When the kept list was last known to be what the box says.
    computers_checked: Option<f64>,
    /// The sandboxes asked for their Settings pages since they were last away ([`Workspace::keep_settings_pages`]).
    pages_asked: HashSet<String>,
    /// Whether one of them is still to erase itself.
    erasing: bool,
    /// How this computer's own Kuvo stands, where this app can start it.
    this_kuvo: Option<Entity<ThisKuvo>>,
    _this_kuvo: Vec<Subscription>,
    /// The list, read again until it's current once this computer's Kuvo is back.
    _computers_again: Option<Task<()>>,
    computers_task: Option<Task<()>>,
    _waiting_follow: Option<Follow<Followed<Waiting>>>,
    _computers_follow: Option<Follow<Followed<kuvo_box::areas::Computers>>>,
    /// The sidebar folded away by its button (a wide window), or brought out (a narrow
    /// one, where it starts folded); and whether the window was narrow when last drawn.
    folded: bool,
    shown_narrow: bool,
    /// Brought out in a narrow window only because Settings lists its pages there.
    out_for_settings: bool,
    narrow: bool,
    /// Where the window has been, and where in that it is now.
    history: Vec<Step>,
    at: usize,
    /// The window it's drawn in (a restore finishes in it once the lists arrive).
    window_handle: AnyWindowHandle,
    /// The key this computer's place is kept under in your settings, once the window said it
    /// ([`Workspace::restore`]); none keeps nothing.
    place_key: Option<String>,
    restoring: Restoring,
    /// Opening what's restored now: not a move of yours, which calls the rest off.
    restoring_now: bool,
    /// The area kept as the one in front (Settings isn't one to open on: the one before stays).
    kept_area: Option<String>,
    /// The settings place last shown, which the Settings button and ⌘, open: your own
    /// (`yours/…`, in Settings) or a computer's (`box/<key>/<section>`, under Computers).
    last_settings_place: Option<String>,
    /// Whether the app's first minutes have been had; and the keyboard to go to the landing view
    /// once they have.
    welcome: Welcome,
    /// Switching computers must never start onboarding.
    onboarding_suppressed: bool,
    /// Whether the box has answered that once (it had, it hadn't, or it couldn't say): until
    /// then the window waits, saying how the box stands, rather than show the app and perhaps
    /// take it away again.
    welcome_answered: bool,
    /// Why the box couldn't say, the last time it was asked (shown while it's asked again).
    welcome_why: Option<String>,
    focus_landing: bool,
    _sessions: Option<Follow<ListUpdate>>,
    /// What macOS allows this Mac's agents: the tile beside System Settings when it's opened from
    /// Settings › This Mac (never over the main view).
    permissions: Entity<crate::permissions::HeadsUp>,
    tasks: Vec<Task<()>>,
    _landing: Subscription,
    _areas: Vec<Subscription>,
}

impl Workspace {
    pub fn new(client: BoxClient, live: bool, window: &mut Window, cx: &mut Context<Self>) -> Workspace {
        let landing = cx.new(|cx| Composer::new(client.clone(), Target::New(StartIn::Chat), live, cx));
        let subscription = cx.subscribe_in(&landing, window, |this, _, event: &ComposerEvent, window, cx| this.composer_event(event, window, cx));
        let permissions = cx.new(|cx| crate::permissions::HeadsUp::new(client.clone(), live, window, cx));
        let moves = cx.new(|cx| crate::moves::MovesView::new(client.clone(), live, cx));
        let areas = areas::views(&client, live, cx);
        let account = cx.new(|_| crate::plans::Account::new(client.clone(), live));
        for (_, view) in &areas {
            view.update(cx, |view, cx| view.set_account(account.clone(), cx));
        }
        if let Some((_, bots)) = areas.iter().find(|(area, _)| *area == Area::Bots) {
            let workspace = cx.weak_entity();
            bots.update(cx, |bots, cx| {
                bots.set_moves(moves.clone(), cx);
                bots.set_workspace(workspace);
            });
        }
        let insights = cx.new(|cx| crate::insights::InsightsView::new(client.clone(), window, cx));
        cx.observe(&insights, |_, _, cx| cx.notify()).detach();
        let library = cx.new(|cx| crate::library::LibraryView::new(client.clone(), live, window, cx));
        cx.subscribe_in(&library, window, |this: &mut Self, _, at: &crate::library::ShowAt, window, cx| {
            // (On whichever computer it is: the session list says, and it opens through that one.)
            this.open_session_at(&at.session, at.message.as_deref(), window, cx);
        }).detach();
        cx.subscribe_in(&library, window, |this: &mut Self, _, open: &crate::library::OpenInPanel, window, cx| {
            match &open.session {
                Some(session) => this.open_session_at(session, None, window, cx),
                None => this.show_area(Area::Sessions, window, cx),
            }
            this.preview_file(&open.path, window, cx);
        }).detach();
        cx.observe(&library, |_, _, cx| cx.notify()).detach();
        let marketplace = cx.new(|cx| crate::marketplace::MarketplaceView::new(client.clone(), live, window, cx));
        cx.observe(&marketplace, |this: &mut Self, view, cx| {
            this.market_moved(view.read(cx).place(), cx);
            cx.notify();
        })
        .detach();
        cx.subscribe_in(&marketplace, window, |this: &mut Self, _, event: &crate::marketplace::MarketEvent, window, cx| match event {
            crate::marketplace::MarketEvent::Draft(words) => this.draft_session(words, window, cx),
            crate::marketplace::MarketEvent::DraftChat(words) => this.draft_chat(words, window, cx),
            crate::marketplace::MarketEvent::Chat { session, title, draft } => this.open_begun(session, title.clone(), draft, window, cx),
        }).detach();
        let mut area_subscriptions: Vec<Subscription> = areas.iter().map(|(_, view)| cx.subscribe_in(view, window, |this: &mut Workspace, view, _: &Picked, window, cx| this.area_picked(&view, window, cx))).collect();
        area_subscriptions.extend(areas.iter().map(|(_, view)| cx.subscribe_in(view, window, |this: &mut Workspace, view, _: &PickedAfterDelete, _, cx| {
            let area = view.read(cx).area();
            if this.area == area {
                view.update(cx, |_, cx| cx.emit(Picked));
            } else if area == Area::Bots {
                this.in_bot_chat = false;
                this.keep_place(cx);
            }
        })));
        // (What the column offers follows what the setup's account holds as it's read.)
        area_subscriptions.push(cx.observe(&account, |_, _, cx| cx.notify()));
        // A button that goes away as it's pressed hands the keyboard to what's around it (its page,
        // or the window), or no key would do anything until the next click. (What still has a
        // handle, like a field about to be drawn, was given the keyboard on purpose.)
        area_subscriptions.push(cx.on_focus_lost(window, |this, window, cx| {
            if window.focused(cx).is_none() {
                let around = window.focus_lost_restore_target(cx).unwrap_or_else(|| this.focus.clone());
                window.focus(&around, cx);
            }
        }));
        area_subscriptions.push(cx.observe(&moves, |_, _, cx| cx.notify()));
        // (The bell lists your computers' news shown in Kuvo: drawn again as it changes.)
        if let Some(notifier) = cx.try_global::<crate::notifications::Shared>().map(|shared| shared.0.clone()) {
            area_subscriptions.push(cx.observe(&notifier, |_, _, cx| cx.notify()));
        }
        area_subscriptions.push(cx.subscribe(&moves, |_: &mut Self, _, moved: &crate::moves::OpenMoved, cx| {
            cx.emit(Switch::OpenMoved { computer: moved.computer.clone(), target: moved.target.clone() });
        }));
        area_subscriptions.push(cx.subscribe(&moves, |this: &mut Self, _, asked: &crate::moves::SignInFirst, cx| this.sign_in_before_trip(asked, cx)));
        area_subscriptions.push(cx.subscribe(&moves, |this: &mut Self, _, _: &crate::moves::SignedInThere, cx| this.trip_goes_on(cx)));
        area_subscriptions.push(cx.subscribe(&moves, |this: &mut Self, _, finished: &crate::moves::MoveFinished, cx| {
            use kuvo_box::moves::Kind;
            if finished.0.kind == Kind::Chat {
                this.refresh_list_after_action(cx);
            } else if let Some(bots) = this.area_view(Area::Bots).cloned() {
                bots.update(cx, |bots, cx| bots.refresh_after_move(cx));
            }
        }));
        if let Some(view) = areas.iter().find(|(area, _)| *area == Area::Queue).map(|(_, view)| view) {
            area_subscriptions.push(cx.observe(view, |_, _, cx| cx.notify()));
        }
        // A row picked again as the window opened, gone from its list since: the list instead.
        area_subscriptions.extend(areas.iter().map(|(_, view)| cx.observe(view, |this: &mut Workspace, _, cx| this.check_picks(cx))));

        area_subscriptions.extend(areas.iter().map(|(_, view)| {
            cx.subscribe_in(view, window, |this: &mut Workspace, view, go: &Go, window, cx| match go {
                Go::BotItems { bot, name } => {
                    if let Some(area) = this.area_view(Area::Queue).cloned() {
                        area.update(cx, |area, cx| area.select(None, cx));
                        this.show_area(Area::Queue, window, cx);
                        if let Some(queue) = area.read(cx).queue_page().cloned() {
                            queue.update(cx, |queue, cx| queue.show_bot(bot, name, cx));
                        }
                    }
                }
                Go::BotChat { bot, session, draft } => this.open_bot_chat(bot, session, draft.as_deref(), window, cx),
                Go::BotFile { bot, session, path } => {
                    this.panel_shown_later.insert(session.clone(), (Kind::File(path.clone()), None));
                    this.open_bot_chat(bot, session, None, window, cx);
                }
                Go::BotMade { made, open } => this.bot_made(made, *open, window, cx),
                Go::BotRehomed => {
                    if this.bot_chat().is_some() {
                        this.area_picked(&view, window, cx);
                    } else if this.area == Area::Bots {
                        // (Its page stays the one open.)
                        this.record(Nav::Area(Area::Bots, view.read(cx).selected().map(str::to_owned)), cx);
                        cx.notify();
                    } else {
                        this.in_bot_chat = false;
                        this.keep_place(cx);
                    }
                }
                Go::Session(session) => this.open_session_now(session, window, cx),
                Go::Sessions => this.show_area(Area::Sessions, window, cx),
                Go::Back => this.back_from_page(&view, window, cx),
                Go::Integration(id, computer) => this.open_integration(id, computer.as_deref(), window, cx),
                Go::BotSettings(key) => this.open_bot_settings(key, window, cx),
                Go::ReadComputers => {
                    if this._computers_follow.is_none() || matches!(this.computers, Reading::Failed(_)) {
                        this.read_computers(cx);
                    }
                }
                Go::ReadList => cx.emit(Switch::ReadList),
                Go::PairAgain => cx.emit(Switch::PairAgain),
                Go::Reinstall => cx.emit(Switch::Reinstall),
                Go::AddComputer => cx.emit(Switch::ShowComputer(None)),
                Go::Bought(bought) => this.ask_heard(bought, window, cx),
                // System Settings opened from Settings › This Mac: the permission is waited for,
                // and Kuvo comes back to the front once it's allowed.
                Go::Opened(what) => {
                    this.permissions.update(cx, |permissions, cx| permissions.opened(what, cx));
                }
                Go::Setting(place) => this.show_setting(place, window, cx),
                Go::OnComputer(asked) => this.do_on_computer(asked, window, cx),
                Go::Shortcuts(query) => this.show_shortcuts(query, window, cx),
                Go::Computers(key) => this.show_in_computers(key, window, cx),
            })
        }));
        let list = column::ColumnList::new(cx);
        // The Bots list as it's read again (a bot's conversation may be another session by then).
        if let Some((_, bots)) = areas.iter().find(|(area, _)| *area == Area::Bots) {
            // A group chat picked takes the keyboard in its composer.
            area_subscriptions.push(cx.subscribe_in(bots, window, |_: &mut Workspace, view, _: &Picked, window, cx| {
                if view.read(cx).selected().is_some_and(crate::group_chats::is_group_chat)
                    && let Some(group_chats) = view.read(cx).group_chats()
                {
                    window.focus(&group_chats.focus_handle(cx), cx);
                }
            }));
            bots.update(cx, |bots, _| bots.draws_faces_on(list.faces.clone()));
            area_subscriptions.push(cx.observe_in(bots, window, |this: &mut Workspace, _, window, cx| { this.bots_changed(window, cx); cx.notify(); }));
        }
        let rings = cx.new(|cx| Rings::new(client.clone(), live, cx));
        area_subscriptions.push(cx.subscribe_in(&rings, window, |this: &mut Workspace, _, target: &rings::Accounts, window, cx| {
            this.show_accounts(Some(target), window, cx);
        }));
        area_subscriptions.push(cx.subscribe(&rings, |this: &mut Workspace, _, asked: &crate::plan_list::PlansAsked, cx| this.open_plans_on(asked, cx)));
        // Occlusion is independent of focus. Another display can still show this window.
        area_subscriptions.push(cx.observe_window_visibility(window, |this: &mut Workspace, visibility, _, cx| {
            this.window_visible = visibility.is_visible();
            this.update_content_visibility(cx);
        }));
        area_subscriptions.push(cx.observe_global::<crate::at_computer::Screen>(|this: &mut Workspace, cx| {
            this.update_content_visibility(cx);
        }));
        // The app brought forward or its window focused: the box is asked for a read of the limits.
        area_subscriptions.push(cx.observe_window_activation(window, |this: &mut Workspace, window, cx| {
            if let Some(bots) = this.area_view(Area::Bots).cloned() {
                bots.update(cx, |bots, cx| bots.set_window_away(!window.is_window_active(), cx));
            }
            if window.is_window_active() {
                this.rings.update(cx, |rings, cx| rings.attend(cx));
                // Coming back from System Settings, the Mac may now allow a permission.
                if this.area == Area::Settings
                    && let Some(settings) = this.area_view(Area::Settings).and_then(|view| view.read(cx).settings()).cloned()
                {
                    settings.update(cx, |settings, cx| settings.came_back(cx));
                }
            }
        }));
        let image_viewer = cx.new(|cx| crate::image_viewer::ImageViewer::new(live, cx));
        crate::image_viewer::register(window, &image_viewer, cx);
        area_subscriptions.push(cx.observe_global::<crate::yours::Store>(|_: &mut Workspace, cx| cx.notify()));
        let side_panel = cx.new(|cx| SidePanel::new(client.clone(), live, cx));
        area_subscriptions.push(cx.observe(&side_panel, |this: &mut Workspace, _, cx| {
            if this.remember_panel(cx) { this.keep_place(cx); }
        }));
        area_subscriptions.push(cx.subscribe_in(&side_panel, window, |this: &mut Workspace, _, event: &PanelEvent, window, cx| match event {
            PanelEvent::Close => {
                if this.panel_open {
                    this.toggle_panel(cx);
                }
            }
            PanelEvent::Fill => this.toggle_panel_fill(window, cx),
            PanelEvent::OpenSession(session) => this.open_session_now(session, window, cx),
            PanelEvent::Integration { id, computer } => this.open_integration(id, Some(computer), window, cx),
            PanelEvent::Plans(asked) => this.open_plans_on(asked, cx),
            PanelEvent::Accounts(at) => this.show_accounts(at.as_ref(), window, cx),
        }));
        // (Tab reaches the column's list, and a page of sessions; arrows walk their rows.)
        let [list_focus, page_focus] = [(); 2].map(|_| cx.focus_handle().tab_stop(true).tab_index(0));
        for focus in [&list_focus, &page_focus] {
            area_subscriptions.push(cx.on_focus(focus, window, |this: &mut Workspace, window, cx| this.walk_from_top(window, cx)));
        }
        let mut workspace = Workspace {
            client: client.clone(),
            switching: None,
            moves,
            image_viewer,
            lister: None,
            gate_seen: kuvo_box::gate::Gate::Unknown,
            update_card: UpdateCard::default(),
            notifications_open: false,
            update_sources: None,
            update_reads: Default::default(),
            fleet_card: FleetCard::default(),
            live,
            info: None,
            box_state: BoxState::Connecting,
            listing: Listing::new(),
            read_told: None,
            lists: Lists::Loading,
            open: Open::Landing,
            moved_session: None,
            landing,
            composers: HashMap::new(),
            recent_composers: Vec::new(),
            dismissed_suggestions: HashMap::new(),
            landing_place: None,
            landing_picked: false,
            landing_before: None,
            startable: None,
            startable_read: None,
            carry: None,
            started: HashMap::new(),
            begun: HashMap::new(),
            started_on: HashMap::new(),
            opening_session: None,
            runs_on: Vec::new(),
            _runs_on_follow: None,
            unsent: HashSet::new(),
            collapsed: Default::default(),
            unfolded: HashMap::new(),
            all_chats: false,
            all_needs: false,
            pages: HashMap::new(),
            now: None,
            focus: cx.focus_handle(),
            sidebar_toggle_focus: cx.focus_handle(),
            archive: Default::default(),
            walked: None,
            list_focus,
            column_focus: cx.focus_handle(),
            list_scroll: ScrollHandle::new(),
            list_drawn: 0,
            list,
            chat_face: crate::bot_face::layer::LoneFace::new(cx),
            page_focus,
            page_scroll: ScrollHandle::new(),
            session_menu: SessionMenu::default(),
            card: Default::default(),
            panel: side_panel,
            panel_open: false,
            fill: Default::default(),
            panel_key: None,
            panels: Default::default(),
            noted: false,
            heard: None,
            panel_shown_later: HashMap::new(),
            panel_width: panel::WIDTH,
            activity_open: false,
            activity: None,
            activity_cards: Vec::new(),
            last_wide: px(0.),
            layout: LayoutWidths::default(),
            reading_kept: Default::default(),
            _open_reading: None,
            _bot_reading: None,
            resizing: None,
            sidebar_drag: None,
            quick_search: None,
            been: Vec::new(),
            been_of: None,
            #[cfg(feature = "stand-in")]
            search_held: false,
            create_project: None,
            bot_import: None,
            add_key: None,
            bot_reminder_task: None,
            removing_project: None,
            removals_under_way: HashMap::new(),
            removals_asked: 0,
            area: Area::Sessions,
            areas,
            account,
            insights,
            library,
            marketplace,
            rings,
            help: None,
            help_read: Default::default(),
            news: Default::default(),
            more_menu: PopoverMenuHandle::default(),
            feedback: None,
            shortcuts: None,
            bot_chat: None,
            moved_chat: None,
            in_bot_chat: false,
            chief_first: false,
            chief_waits: None,
            opening: None,
            sign_ins: Vec::new(),
            first_jobs: None,
            chief_followed: None,
            chief_has: None,
            chief_when_listed: false,
            front: true,
            window_visible: window.is_visible(),
            content_visible: true,
            hide_pages: None,
            pages_paused: false,
            groups_on_screen: false,
            import_on_screen: false,
            chat_open: None,
            waiting: Waiting::default(),
            waiting_unconfirmed: false,
            queue_badge_open_pending: false,
            queue_waiting: None,
            queue_badge_said: None,
            queue_seen_telling: 0,
            queue_badge_task: None,
            waiting_task: None,
            waiting_again: false,
            computers: Reading::NotYet,
            computers_reachability: Reachability::Unanswered,
            computers_checked: None,
            pages_asked: HashSet::new(),
            erasing: false,
            this_kuvo: None,
            _this_kuvo: Vec::new(),
            _computers_again: None,
            computers_task: None,
            reaching_again: false,
            _waiting_follow: None,
            _computers_follow: None,
            folded: false,
            shown_narrow: false,
            out_for_settings: false,
            narrow: false,
            history: vec![Step::new(Nav::Landing)],
            at: 0,
            window_handle: window.window_handle(),
            place_key: None,
            restoring: Restoring::default(),
            restoring_now: false,
            kept_area: None,
            last_settings_place: None,
            // (Tests and shots hand it what to show: asked in `read_at_once`.)
            onboarding_suppressed: false,
            welcome: if live { Welcome::Unknown } else { Welcome::Known },
            welcome_answered: !live,
            welcome_why: None,
            focus_landing: false,
            _sessions: None,
            permissions,
            tasks: Vec::new(),
            _landing: subscription,
            _areas: area_subscriptions,
        };
        workspace.wire_queue(cx);
        if live {
            let connecting = client.clone();
            let task = cx.background_executor().spawn(async move { connecting.connect() });
            workspace.tasks.push(cx.spawn(async move |this, cx| {
                let result = task.await;
                this.update(cx, |this, cx| this.connected(result, cx)).ok();
            }));
            workspace.tasks.push(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(Duration::from_secs(30)).await;
                    if this.update(cx, |this, cx| this.tick_wake_labels(cx)).is_err() { break; }
                }
            }));
            let follow = client.follow_sessions(Timing::default());
            let updates = follow.updates().clone();
            workspace._sessions = Some(follow);
            workspace.tasks.push(cx.spawn(async move |this, cx| {
                while let Ok(update) = updates.recv().await {
                    if this.update(cx, |this, cx| this.take_list(update, cx)).is_err() {
                        break;
                    }
                }
            }));
            // COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
            // Where a new session can run, as the nearest box says it (an older box without it:
            // this computer alone, so no Runs on).
            let follow = client.follow_runs_on();
            let updates = follow.updates().clone();
            workspace._runs_on_follow = Some(follow);
            workspace.tasks.push(cx.spawn(async move |this, cx| {
                while let Ok(update) = updates.recv().await {
                    let rows = match update {
                        Followed::Now(said) => said.computers,
                        Followed::Failed(_) => Vec::new(),
                    };
                    if this.update(cx, |this, cx| this.take_runs_on(rows, cx)).is_err() {
                        break;
                    }
                }
            }));
            // Where the box streams, what waits on you and your computers are followed as they
            // change; elsewhere they're read again (as the list changes, as Computers opens).
            if client.streams() {
                let follow = client.follow_waiting();
                let updates = follow.updates().clone();
                workspace._waiting_follow = Some(follow);
                workspace.tasks.push(cx.spawn(async move |this, cx| {
                    while let Ok(update) = updates.recv().await {
                        let read = match update {
                            Followed::Now(waiting) => Ok(waiting),
                            Followed::Failed(error) => Err(error),
                        };
                        if this.update(cx, |this, cx| this.take_waiting(read, cx)).is_err() {
                            break;
                        }
                    }
                }));
                let follow = client.follow_computers();
                let updates = follow.updates().clone();
                workspace._computers_follow = Some(follow);
                workspace.tasks.push(cx.spawn(async move |this, cx| {
                    while let Ok(update) = updates.recv().await {
                        let read = match update {
                            Followed::Now(said) => Ok(said),
                            Followed::Failed(error) => Err(error),
                        };
                        if this.update(cx, |this, cx| this.take_computers(read, cx)).is_err() {
                            break;
                        }
                    }
                }));
            }
        }
        workspace
    }

    /// Whether it talks to a box over the wire (false: a stand-in answers at once, in tests).
    pub fn live(&self) -> bool {
        self.live
    }

    pub fn client(&self) -> &BoxClient {
        &self.client
    }

    pub fn listing(&self) -> &Listing {
        &self.listing
    }

    pub fn lists(&self) -> &Lists {
        &self.lists
    }

    /// The heads-up for what macOS allows this Mac's agents.
    pub fn permissions(&self) -> &Entity<crate::permissions::HeadsUp> {
        &self.permissions
    }

    pub fn box_state(&self) -> &BoxState {
        &self.box_state
    }

    pub fn now(&self) -> f64 {
        self.now.unwrap_or_else(time::now_ms)
    }

    /// Counts the sidebar's times from `now` (shots, so they read the same each time).
    pub fn set_now(&mut self, now: f64, cx: &mut Context<Self>) {
        self.now = Some(now);
        if let Some(view) = self.conversation().cloned() {
            view.update(cx, |view, cx| view.set_now(now, cx));
        }
        if let Some(chat) = &self.bot_chat {
            chat.view.clone().update(cx, |view, cx| view.set_now(now, cx));
        }
        self.rings.update(cx, |rings, _| rings.set_now(now));
        self.insights.update(cx, |insights, _| insights.set_now(now));
        for (_, view) in self.areas.clone() {
            view.update(cx, |view, cx| view.set_now(now, cx));
        }
    }

    pub fn account(&self) -> &Entity<crate::plans::Account> {
        &self.account
    }
}

/// A project's list as "Show more" opened it: the cursor it's asked with, the box's page for it
/// once read, whether it's on its way (and asked again meanwhile), and why it couldn't be read.
#[derive(Default)]
pub struct ProjectPage {
    cursor: String,
    page: Option<kuvo_box::sessions::Page>,
    asking: bool,
    again: bool,
    failed: Option<String>,
    _task: Option<gpui::Task<()>>,
}

/// The projects a new one can start in on one of your computers, as Start in lists them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartGroup {
    /// The computer, by its key (none: this one), and its name as Runs on says it.
    pub computer: Option<String>,
    pub name: String,
    /// Why none of them can be picked now: "offline · seen 3h", "updating".
    pub away: Option<String>,
    /// Its projects aren't all read yet.
    pub reading: bool,
    pub projects: Vec<StartProject>,
}

/// A project Start in lists: its key in the lists and its name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartProject {
    pub key: String,
    pub name: String,
    /// The end of its folder's path, where another on its computer has the same name.
    pub folder: Option<String>,
}
