//! Your settings: this app's own, on this device (Settings' "Your settings" side). One small typed
//! file keeps them all, `settings.json` in the app's own folder (`keeper::folder_of`:
//! `~/.kuvo-code/desktop`), one object per page:
//!
//! ```json
//! {"appearance": {"theme": "dark", "lightTheme": "paper", "darkTheme": "dusk", "textSize": "large"},
//!  "general": {"editor": "dev.zed.Zed"},
//!  "notifications": {"sessions": true, "sound": true}, "quitNoteSeen": true}
//! ```
//!
//! (And some that are no page's: whether the first Quit's note was seen, `quit_note`; and where
//! the window was, `place`, so it opens there again: [`Place`].)
//!
//! Only what was chosen is written, each field as it's picked: one left out goes by the app's
//! default, so a better default reaches everyone who never chose. A choice that equals the default
//! is written too, and stays theirs.
//!
//! Nothing here is a computer's: those are kept by each computer's Kuvo. A key left out is its
//! default; a page that can't be read is its defaults (the rest is read as it is); a file that
//! can't be read at all is all defaults, and the app opens as usual: it's kept beside
//! (`settings.unreadable.json`) before a new one takes its place. What this app doesn't know (a
//! newer app's keys) is kept as it was when it writes.
//!
//! How to add a page: `docs/your-settings-pages.md`.

pub mod agents;
pub mod editors;
#[cfg(target_os = "macos")]
mod mac;

use std::path::{Path, PathBuf};

use gpui::{App, BorrowAppContext as _, Global};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// The file's name in the app's folder.
pub const FILE: &str = "settings.json";

/// The key the Activity card's pin and view were kept under, before the card floated over the
/// conversation: taken out as the file's next written.
const RETIRED_ACTIVITY: &str = "activity";
/// Choices Notifications no longer has.
const RETIRED_NOTIFICATIONS: [&str; 3] = ["skillUpdates", "inFront", "dock"];

/// Says that the file holds only what was chosen.
const CHOSEN_ONLY: &str = "chosenOnly";

/// The file's key for whether the first Quit's note was seen.
const QUIT_NOTE_SEEN: &str = "quitNoteSeen";
/// The card at the sidebar's foot offering computers from Kuvo, put away for good with ×.
const OFFER_CLOSED: &str = "offerClosed";
const WENT_BACK_SEEN: &str = "wentBackSeen";
const FIRST_MINUTES: &str = "firstMinutes";

/// Light, dark, or as the system is (following it as it changes), as picked in Appearance. Each
/// shows the theme picked for it ([`Appearance::light_theme`], [`Appearance::dark_theme`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    Light,
    Dark,
    System,
}

impl Theme {
    pub const ALL: [Theme; 3] = [Theme::System, Theme::Light, Theme::Dark];

    pub fn title(self) -> &'static str {
        match self {
            Theme::System => "Follow System",
            Theme::Light => "Light",
            Theme::Dark => "Dark",
        }
    }

    /// The pick that keeps the app in `appearance`, light or dark.
    fn of(appearance: kuvo_ui::Appearance) -> Theme {
        match appearance {
            kuvo_ui::Appearance::Light => Theme::Light,
            kuvo_ui::Appearance::Dark => Theme::Dark,
        }
    }
}

/// How big the app's text is, as picked in Appearance (see [`kuvo_ui::TextSize`] for the sizes).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TextSize {
    Small,
    #[default]
    Default,
    Large,
    Larger,
}

impl TextSize {
    pub const ALL: [TextSize; 4] = [TextSize::Small, TextSize::Default, TextSize::Large, TextSize::Larger];

    pub fn ui(self) -> kuvo_ui::TextSize {
        match self {
            TextSize::Small => kuvo_ui::TextSize::Small,
            TextSize::Default => kuvo_ui::TextSize::Default,
            TextSize::Large => kuvo_ui::TextSize::Large,
            TextSize::Larger => kuvo_ui::TextSize::Larger,
        }
    }
}

/// Appearance.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Appearance {
    /// None (as nothing was picked yet): as the system is.
    #[serde(deserialize_with = "or_default", skip_serializing_if = "Option::is_none")]
    pub theme: Option<Theme>,
    /// The theme shown when the app is light, and when it's dark, by its id (none: Kuvo Light, Kuvo
    /// Dark). Kept as written, so a newer app's theme stays picked; this app shows its default.
    #[serde(rename = "lightTheme", deserialize_with = "or_default", skip_serializing_if = "Option::is_none")]
    pub light_theme: Option<String>,
    #[serde(rename = "darkTheme", deserialize_with = "or_default", skip_serializing_if = "Option::is_none")]
    pub dark_theme: Option<String>,
    #[serde(rename = "textSize", deserialize_with = "or_default")]
    pub text_size: TextSize,
}

/// A field read on its own: one this app can't read (a newer app's choice) is its default, and
/// the page's other fields are still read. (It stays in the file as it is until it's changed here.)
fn or_default<'de, D: serde::Deserializer<'de>, T: DeserializeOwned + Default>(deserializer: D) -> Result<T, D::Error> {
    Ok(serde_json::from_value(Value::deserialize(deserializer)?).unwrap_or_default())
}

impl Appearance {
    /// Whether the app's colours follow the system's light or dark.
    pub fn follows_system(&self) -> bool {
        matches!(self.theme, None | Some(Theme::System))
    }

    /// The themes picked for light and for dark.
    pub fn picks(&self) -> kuvo_ui::ThemePicks {
        kuvo_ui::ThemePicks { light: self.light_theme.clone(), dark: self.dark_theme.clone() }
    }
}

/// General.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct General {
    /// The app code and text open in from Files, by its bundle identifier (none: the Mac's
    /// default text editor).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub editor: Option<String>,
    /// The key that sends what's written; the other adds a line.
    #[serde(rename = "sendWith", deserialize_with = "or_default")]
    pub send_with: SendWith,
}

/// The key that sends what's written in a conversation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SendWith {
    /// Return sends, ⇧Return adds a line (⌘Return sends for after the run).
    #[default]
    Return,
    /// ⌘Return sends, Return adds a line and ⇧⌘Return queues.
    CommandReturn,
}

impl SendWith {
    pub const ALL: [SendWith; 2] = [SendWith::Return, SendWith::CommandReturn];

    pub fn title(self) -> &'static str {
        match self {
            SendWith::Return if cfg!(target_os = "macos") => "Return",
            SendWith::Return => "Enter",
            SendWith::CommandReturn if cfg!(target_os = "macos") => "⌘Return",
            SendWith::CommandReturn => "Ctrl+Enter",
        }
    }

    pub fn queue_title(self) -> &'static str {
        match self {
            Self::Return => Self::CommandReturn.title(),
            Self::CommandReturn if cfg!(target_os = "macos") => "⇧⌘Return",
            Self::CommandReturn => "Ctrl+Shift+Enter",
        }
    }
}

/// Whether one kind of news notifies you on this device. Kuvo's bell lists what it lists either way.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Notify {
    /// COMPAT(2027-03-11): what the user's betas kept or wrote, read so updating from one loses nothing.
    /// (Written as those apps wrote it; an older one's "always" is on too.)
    #[serde(rename = "background", alias = "always")]
    On,
    /// (Their "In Kuvo only", which is what off is; and "never".)
    #[serde(rename = "inKuvo", alias = "never")]
    Off,
}

impl Notify {
    pub fn when(on: bool) -> Notify {
        if on { Notify::On } else { Notify::Off }
    }

    pub fn on(self) -> bool {
        self == Notify::On
    }
}

/// Notifications: which news notifies you on this device (each computer decides what's news), and
/// whether with a sound. Each on unless turned off.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Notifications {
    /// COMPAT(2027-03-11): what the user's betas kept or wrote, read so updating from one loses nothing.
    /// The one switch an older app had for every kind: each kind not set since goes by it.
    pub sessions: bool,
    /// A session finishing.
    #[serde(deserialize_with = "or_default", skip_serializing_if = "Option::is_none")]
    pub finished: Option<Notify>,
    /// A session asking you something.
    #[serde(rename = "needsYou", deserialize_with = "or_default", skip_serializing_if = "Option::is_none")]
    pub needs_you: Option<Notify>,
    /// A bot's report or a group chat's news.
    #[serde(deserialize_with = "or_default", skip_serializing_if = "Option::is_none")]
    pub bots: Option<Notify>,
    pub sound: bool,
}

impl Default for Notifications {
    fn default() -> Notifications {
        Notifications { sessions: true, finished: None, needs_you: None, bots: None, sound: true }
    }
}

impl Notifications {
    /// Whether news of `kind` notifies you. A plan's follows what all your computers share, which
    /// its sender goes by; newer versions of skills are the bell's alone.
    pub fn notifies(&self, kind: kuvo_box::notices::NoticeKind) -> bool {
        use kuvo_box::notices::NoticeKind;
        let set = match kind {
            NoticeKind::Usage => return true,
            NoticeKind::SkillUpdates => return false,
            NoticeKind::Finished => self.finished,
            NoticeKind::NeedsYou => self.needs_you,
            NoticeKind::Bots => self.bots,
        };
        set.map_or(self.sessions, Notify::on)
    }
}

/// The kinds of the side panel's tabs that open by themselves: they need nothing made.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PanelTab {
    /// The New tab page.
    #[default]
    New,
    Changes,
    Files,
    Branches,
}

/// The preview kinds with a raw-source alternative.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileSourceKind {
    Markdown,
    Table,
    Json,
}

/// Side panel choices on this device.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Panel {
    /// Previewable file kinds whose raw source is preferred, shared across file tabs.
    #[serde(rename = "sourceKinds", deserialize_with = "or_default", skip_serializing_if = "Vec::is_empty")]
    pub source_kinds: Vec<FileSourceKind>,
}

/// Where the window was, kept as you go (so a quit, a closed window or a crash leaves it), to
/// open there again: the computer it showed, and on each computer the area in front, what was
/// open in each area and whether the sidebar was folded away. Nothing here is a
/// computer's: it's only where this device's window was. Kept quietly ([`keep`]): what follows
/// your settings doesn't hear it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Place {
    /// The computer shown, by its key (none: this computer's own, else the first it reaches).
    #[serde(deserialize_with = "or_default")]
    pub computer: Option<String>,
    /// Each computer's, by its key ([`NEAREST`] for this computer's own).
    #[serde(deserialize_with = "or_default")]
    pub computers: std::collections::BTreeMap<String, Spot>,
    /// The tab last open in a side panel: a conversation's panel not opened before starts on it.
    #[serde(deserialize_with = "or_default")]
    pub panel: PanelTab,
    /// The places last gone to on each computer, the latest first, as the search names them.
    #[serde(deserialize_with = "or_default")]
    pub been: std::collections::BTreeMap<String, Vec<String>>,
    /// Project keys and Chats folded in each sidebar. Independent of the page being restored.
    #[serde(deserialize_with = "or_default", skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub sidebar_folds: std::collections::BTreeMap<String, std::collections::BTreeSet<String>>,
}

/// The key this computer's own box's [`Spot`] is kept under (its key may not be known yet).
pub const NEAREST: &str = "nearest";

/// Where a computer's window was: the area in front (`sessions`, `bots`, `queue`, `computers`, as
/// [`crate::area::Area::slug`] names them), the conversation open in Sessions, the bot whose
/// conversation was open in Bots, the row picked in each other area (by the area's slug), and
/// whether the sidebar was folded away (a wide window's).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Spot {
    #[serde(deserialize_with = "or_default")]
    pub sidebar_folded: bool,
    #[serde(deserialize_with = "or_default")]
    pub area: Option<String>,
    #[serde(deserialize_with = "or_default")]
    pub session: Option<String>,
    #[serde(deserialize_with = "or_default")]
    pub bot: Option<String>,
    #[serde(deserialize_with = "or_default")]
    pub picked: std::collections::BTreeMap<String, String>,
    /// Where each conversation open (Sessions', a bot's) was read up to, by its session: none
    /// for one at its latest, following it.
    #[serde(deserialize_with = "or_default")]
    pub reading: std::collections::BTreeMap<String, ReadAt>,
    /// The side panel beside each conversation, keyed like its tab strip.
    #[serde(deserialize_with = "or_default")]
    pub panels: std::collections::BTreeMap<String, PanelPlace>,
    /// The settings place last shown (`yours/…` or `box/<key>/<section>`), which the Settings
    /// button opens.
    #[serde(deserialize_with = "or_default")]
    pub settings: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PanelPlace {
    pub open: bool,
    pub width: Option<f32>,
    #[serde(deserialize_with = "or_default")]
    pub(crate) tab: Option<crate::panel::Selection>,
}

/// A conversation scrolled up from its latest: the row at the top of its view (by its key, as
/// `Entry::key` names it), and how far down that row the view starts.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ReadAt {
    pub row: String,
    pub offset: f32,
}

/// All of your settings, a field a page.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Yours {
    pub appearance: Appearance,
    pub general: General,
    pub panel: Panel,
    /// Preferred left sidebar width in logical pixels, shared across computers on this device.
    pub sidebar_width: Option<f32>,
    pub notifications: Notifications,
    /// The first Quit's note was seen on this device (`quit_note`).
    pub quit_note_seen: bool,
    /// The card offering computers from Kuvo at the sidebar's foot was closed (×).
    pub offer_closed: bool,
    /// The version whose card, that it didn't open, was closed.
    pub went_back_seen: Option<String>,
    /// First run completed on this desktop device.
    pub welcomed: bool,
    /// Where the app's first minutes were left on it, until they've been had.
    pub first_minutes: Option<FirstMinutes>,
}

/// Where the app's first minutes go on once it's opened again.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum FirstMinutes {
    /// Chief's hello and his example.
    Hello,
    /// The plans someone signs in to.
    Plans,
    /// Joining the person's other computers.
    Join,
}

/// One change to your settings, as a row makes it.
#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    Theme(Theme),
    /// A theme picked for light or for dark, by its id. Where the app is set to the other one, it
    /// turns to this one's, so what's picked is what shows; following the system, it shows when
    /// the system turns to it.
    ThemeFor(kuvo_ui::Appearance, String),
    TextSize(TextSize),
    Editor(Option<String>),
    FileSource(FileSourceKind, bool),
    SidebarWidth(f32),
    Sound(bool),
    SendWith(SendWith),
    Notify(kuvo_box::notices::NoticeKind, bool),
    QuitNoteSeen,
    OfferClosed,
    WentBackSeen(String),
    FirstMinutes(FirstMinutes),
    Welcomed,
}

/// A move of the window's, kept in [`Place`].
#[derive(Clone, Debug, PartialEq)]
pub enum Moved {
    /// The computer the window shows now (none: this computer's own).
    Computer(Option<String>),
    /// Where a computer's window is now, by its key.
    Spot(String, Spot),
    /// The places last gone to on a computer, by its key.
    Been(String, Vec<String>),
    /// The sidebar folders closed on this device, by the window's computer.
    SidebarFolds(String, std::collections::BTreeSet<String>),
    /// The side panel turned to a tab of this kind.
    Panel(PanelTab),
}

impl Change {
    /// The fields it sets, by their page and name in the file (none: written on their own).
    fn fields(&self, yours: &Yours) -> Vec<(&'static str, &'static str)> {
        use kuvo_box::notices::NoticeKind;
        match self {
            Change::Theme(_) => vec![("appearance", "theme")],
            Change::ThemeFor(appearance, _) => {
                let mut fields = vec![("appearance", match appearance {
                    kuvo_ui::Appearance::Light => "lightTheme",
                    kuvo_ui::Appearance::Dark => "darkTheme",
                })];
                if !yours.appearance.follows_system() {
                    fields.push(("appearance", "theme"));
                }
                fields
            }
            Change::TextSize(_) => vec![("appearance", "textSize")],
            Change::Editor(_) => vec![("general", "editor")],
            Change::SendWith(_) => vec![("general", "sendWith")],
            Change::FileSource(..) => vec![("panel", "sourceKinds")],
            Change::Sound(_) => vec![("notifications", "sound")],
            Change::Notify(NoticeKind::Finished, _) => vec![("notifications", "finished")],
            Change::Notify(NoticeKind::NeedsYou, _) => vec![("notifications", "needsYou")],
            Change::Notify(NoticeKind::Bots, _) => vec![("notifications", "bots")],
            Change::Notify(NoticeKind::Usage | NoticeKind::SkillUpdates, _) | Change::SidebarWidth(_) | Change::QuitNoteSeen
            | Change::OfferClosed | Change::WentBackSeen(_) | Change::FirstMinutes(_) | Change::Welcomed => vec![],
        }
    }

    fn apply(self, yours: &mut Yours) {
        match self {
            Change::Theme(theme) => yours.appearance.theme = Some(theme),
            Change::ThemeFor(appearance, id) => {
                let now = &mut yours.appearance;
                let mut picks = now.picks();
                picks.set(appearance, id);
                (now.light_theme, now.dark_theme) = (picks.light, picks.dark);
                if !now.follows_system() {
                    now.theme = Some(Theme::of(appearance));
                }
            }
            Change::TextSize(size) => yours.appearance.text_size = size,
            Change::Editor(editor) => yours.general.editor = editor,
            Change::FileSource(kind, source) => {
                yours.panel.source_kinds.retain(|each| each != &kind);
                if source {
                    yours.panel.source_kinds.push(kind);
                }
            }
            Change::SidebarWidth(width) => yours.sidebar_width = Some(width),
            Change::Sound(on) => yours.notifications.sound = on,
            Change::SendWith(key) => yours.general.send_with = key,
            Change::Notify(kind, on) => {
                use kuvo_box::notices::NoticeKind;
                let notifications = &mut yours.notifications;
                let choice = match kind {
                    NoticeKind::Usage | NoticeKind::SkillUpdates => return,
                    NoticeKind::Finished => &mut notifications.finished,
                    NoticeKind::NeedsYou => &mut notifications.needs_you,
                    NoticeKind::Bots => &mut notifications.bots,
                };
                *choice = Some(Notify::when(on));
            }
            Change::FirstMinutes(at) => yours.first_minutes = Some(at).filter(|_| !yours.welcomed),
            Change::Welcomed => (yours.welcomed, yours.first_minutes) = (true, None),
            Change::QuitNoteSeen => yours.quit_note_seen = true,
            Change::OfferClosed => yours.offer_closed = true,
            Change::WentBackSeen(version) => yours.went_back_seen = Some(version),
        }
    }
}

/// A page's object in the file: read on its own, so one that can't be read is its defaults alone.
fn page<T: DeserializeOwned + Default>(file: &Value, key: &str) -> T {
    file.get(key).cloned().and_then(|page| serde_json::from_value(page).ok()).unwrap_or_default()
}

/// The file at `path`: None where there's none (or an empty one), an error where it can't be read.
fn read_file(path: &Path) -> Result<Option<Map<String, Value>>, String> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if matches!(error.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => return Ok(None),
        Err(error) => return Err(error.to_string()),
    };
    if bytes.trim_ascii().is_empty() {
        return Ok(None);
    }
    let mut file: Map<String, Value> = serde_json::from_slice(&bytes).map_err(|error| error.to_string())?;
    forget_defaults(&mut file);
    Ok(Some(file))
}

/// COMPAT(2027-03-11): apps before this wrote each default as if it had been chosen, with a usage
/// value nothing read (which tells that one of them wrote the file last, also after this app has).
/// In such a file, what they wrote unasked counts as not chosen. The values are theirs, not today's
/// defaults: they stay as they are here when a default changes.
fn forget_defaults(file: &mut Map<String, Value>) {
    let older = file.get("privacy").and_then(|page| page.get("shareAnonymousUsage")).is_some();
    if !older && file.contains_key(CHOSEN_ONLY) {
        return;
    }
    let mut forget = |page: &str, field: &str, unasked: Option<Value>| {
        let Some(Value::Object(kept)) = file.get_mut(page) else { return };
        if kept.get(field).is_some_and(|value| unasked.as_ref().is_none_or(|unasked| value == unasked)) {
            kept.remove(field);
        }
        if kept.is_empty() {
            file.remove(page);
        }
    };
    forget("privacy", "shareAnonymousUsage", None);
    forget("notifications", "sessions", Some(Value::Bool(true)));
    forget("notifications", "sound", Some(Value::Bool(true)));
    forget("appearance", "textSize", Some("default".into()));
    forget("appearance", "theme", Some(Value::Null));
    forget("general", "editor", Some(Value::Null));
    forget("panel", "sourceKinds", Some(Value::Array(vec![])));
}

/// Keeps the file at `path` beside itself, under a name nothing has yet.
fn set_aside(path: &Path) -> Result<(), String> {
    let aside = (1..)
        .map(|n| path.with_extension(if n == 1 { "unreadable.json".to_owned() } else { format!("unreadable-{n}.json") }))
        .find(|aside| std::fs::symlink_metadata(aside).is_err())
        .expect("a free name");
    std::fs::rename(path, aside).map_err(|error| error.to_string())
}

/// Your settings as this app keeps them: where (none: only while it runs, as in tests and the
/// stand-in), what they are now, and the file as it was read, so what this app doesn't know stays.
pub struct Store {
    path: Option<PathBuf>,
    now: Yours,
    /// Where the window was: changed quietly, through a shared borrow ([`keep`]).
    place: std::cell::RefCell<Place>,
    file: std::cell::RefCell<Map<String, Value>>,
    /// Whether there was one as the app opened: Kuvo was open on this device before.
    kept: bool,
    /// The fields picked while it runs, by page and name: what's written of the pages.
    picked: std::cell::RefCell<std::collections::BTreeSet<(&'static str, &'static str)>>,
    /// There's a file that couldn't be read: it's never written over.
    unread: std::cell::Cell<bool>,
    /// Why the last change couldn't be written, where it couldn't.
    problem: std::cell::RefCell<Option<String>>,
}

impl Global for Store {}

impl Store {
    /// Reads the file at `path`: what it can't read is the defaults, never an error.
    pub fn read(path: Option<PathBuf>) -> Store {
        let read = path.as_deref().map_or(Ok(None), read_file);
        let (unread, kept) = (read.is_err(), !matches!(read, Ok(None)));
        let file = read.ok().flatten().unwrap_or_default();
        let value = Value::Object(file.clone());
        let quit_note_seen = value.get(QUIT_NOTE_SEEN).and_then(Value::as_bool).unwrap_or(false);
        let now = Yours { welcomed: value.get("welcomed").and_then(Value::as_bool).unwrap_or(false), first_minutes: page(&value, FIRST_MINUTES), appearance: page(&value, "appearance"), general: page(&value, "general"), panel: page(&value, "panel"), sidebar_width: page(&value, "sidebarWidth"), notifications: page(&value, "notifications"), quit_note_seen, offer_closed: value.get(OFFER_CLOSED).and_then(Value::as_bool).unwrap_or(false), went_back_seen: value.get(WENT_BACK_SEEN).and_then(Value::as_str).map(str::to_owned) };
        let place: Place = page(&value, "place");
        Store { path, now, place: place.into(), file: file.into(), kept, picked: Default::default(), unread: unread.into(), problem: None.into() }
    }

    pub fn now(&self) -> &Yours {
        &self.now
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn problem(&self) -> Option<String> {
        self.problem.borrow().clone()
    }

    pub fn place(&self) -> Place {
        self.place.borrow().clone()
    }

    /// Keeps a move of the window's, writing the file where it changed what's kept.
    pub fn keep(&self, moved: Moved) {
        {
            let mut place = self.place.borrow_mut();
            match moved {
                Moved::Computer(computer) if place.computer != computer => place.computer = computer,
                Moved::Panel(tab) if place.panel != tab => place.panel = tab,
                Moved::Been(computer, been) if place.been.get(&computer) != Some(&been) => {
                    place.been.insert(computer, been);
                }
                Moved::SidebarFolds(computer, folds) if folds.is_empty() => {
                    if place.sidebar_folds.remove(&computer).is_none() {
                        return;
                    }
                }
                Moved::SidebarFolds(computer, folds) if place.sidebar_folds.get(&computer) != Some(&folds) => {
                    place.sidebar_folds.insert(computer, folds);
                }
                Moved::Spot(computer, spot) if place.computers.get(&computer) != Some(&spot) => {
                    place.computers.insert(computer, spot);
                }
                _ => return,
            }
        }
        self.retry_save();
    }

    /// Makes `change`, and writes the file (whole, through a file beside it, so a stop halfway
    /// leaves the one before).
    pub fn change(&mut self, change: Change) {
        change.clone().apply(&mut self.now);
        self.picked.borrow_mut().extend(change.fields(&self.now));
        self.retry_save();
    }

    pub(crate) fn retry_save(&self) {
        *self.problem.borrow_mut() = self.write().err();
    }

    fn write(&self) -> Result<(), String> {
        let mut file = self.file.borrow_mut();
        if self.unread.get() && let Some(path) = &self.path {
            // (Held for a moment as the app opened, or put right since: read after all, and what
            // was picked meanwhile goes into it.)
            match read_file(path) {
                Ok(read) => *file = read.unwrap_or_default(),
                Err(_) => set_aside(path)?,
            }
            self.unread.set(false);
        }
        let picked = self.picked.borrow();
        let pages = [("panel", serde_json::to_value(&self.now.panel)), ("appearance", serde_json::to_value(&self.now.appearance)), ("general", serde_json::to_value(&self.now.general)), ("notifications", serde_json::to_value(&self.now.notifications))];
        for (key, page) in pages {
            let Ok(Value::Object(mut page)) = page else { continue };
            let fields: Vec<&str> = picked.iter().filter(|(of, _)| *of == key).map(|(_, field)| *field).collect();
            if fields.is_empty() {
                continue;
            }
            let kept = file.entry(key).or_insert_with(|| Value::Object(Map::new()));
            if !kept.is_object() {
                *kept = Value::Object(Map::new());
            }
            if let Value::Object(kept) = kept {
                for field in fields {
                    match page.remove(field) {
                        Some(value) => kept.insert(field.to_owned(), value),
                        None => kept.remove(field),
                    };
                }
            }
        }
        // COMPAT(2027-03-11): what the user's betas kept or wrote, read so updating from one loses nothing.
        // (The Activity card's pin, from before it floated over the conversation, is gone.)
        file.remove(RETIRED_ACTIVITY);
        if let Some(Value::Object(notifications)) = file.get_mut("notifications") {
            notifications.retain(|key, _| !RETIRED_NOTIFICATIONS.contains(&key.as_str()));
        }
        file.insert(CHOSEN_ONLY.into(), Value::Bool(true));
        file.insert("place".into(), serde_json::to_value(&*self.place.borrow()).unwrap());
        if let Some(width) = self.now.sidebar_width {
            file.insert("sidebarWidth".into(), Value::from(width));
        }
        if self.now.welcomed {
            file.insert("welcomed".into(), Value::Bool(true));
        }
        match self.now.first_minutes {
            Some(at) => file.insert(FIRST_MINUTES.into(), serde_json::to_value(at).unwrap()),
            None => file.remove(FIRST_MINUTES),
        };
        if self.now.quit_note_seen {
            file.insert(QUIT_NOTE_SEEN.into(), Value::Bool(true));
        }
        if self.now.offer_closed {
            file.insert(OFFER_CLOSED.into(), Value::Bool(true));
        }
        if let Some(version) = &self.now.went_back_seen {
            file.insert(WENT_BACK_SEEN.into(), Value::from(version.as_str()));
        }
        let Some(path) = &self.path else { return Ok(()) };
        let text = serde_json::to_string_pretty(&*file).map_err(|error| error.to_string())?;
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder).map_err(|error| error.to_string())?;
        }
        let beside = path.with_extension("json.new");
        std::fs::write(&beside, text).map_err(|error| error.to_string())?;
        std::fs::rename(&beside, path).map_err(|error| error.to_string())
    }
}

/// Reads your settings from `path` (none: kept only while the app runs), for every window, and
/// sets the text size and the themes for light and dark they pick (which of the two shows is set
/// as each window opens: [`appearance`]).
pub fn init(path: Option<PathBuf>, cx: &mut App) {
    let store = Store::read(path);
    let size = store.now.appearance.text_size.ui();
    let picks = store.now.appearance.picks();
    cx.set_global(store);
    kuvo_ui::TextSize::set(size, cx);
    if cx.has_global::<kuvo_ui::Theme>() {
        kuvo_ui::Theme::set_picks(picks, cx);
    } else {
        cx.set_global(picks);
    }
}

/// Your settings now (the defaults where nothing read them yet).
pub fn now(cx: &App) -> Yours {
    cx.try_global::<Store>().map(|store| store.now.clone()).unwrap_or_default()
}

/// Whether this device had settings of yours kept as the app opened: Kuvo was open on it before.
pub fn were_kept(cx: &App) -> bool {
    cx.try_global::<Store>().is_some_and(|store| store.kept)
}

pub(crate) fn sidebar_width(cx: &App) -> Option<f32> {
    cx.try_global::<Store>().and_then(|store| store.now.sidebar_width)
}

/// Makes a change to your settings and keeps it, and makes what it changes for every window at
/// once (the theme, the text size); whatever else follows them hears it
/// (`cx.observe_global::<Store>`).
pub fn change(change: Change, cx: &mut App) {
    if !cx.has_global::<Store>() {
        init(None, cx);
    }
    let effect = change.clone();
    cx.update_global::<Store, _>(|store, _| store.change(change));
    match effect {
        Change::Theme(_) => show_in(appearance(kuvo_ui::Appearance::of_system(cx.window_appearance()), cx), cx),
        Change::ThemeFor(..) => {
            let shown = appearance(kuvo_ui::Appearance::of_system(cx.window_appearance()), cx);
            cx.set_global(now(cx).appearance.picks());
            kuvo_ui::Theme::set_appearance(shown, cx);
        }
        Change::TextSize(size) => kuvo_ui::TextSize::set(size.ui(), cx),
        _ => {}
    }
}

/// Where the window was last time (nothing kept yet: nowhere).
pub fn place(cx: &App) -> Place {
    cx.try_global::<Store>().map(Store::place).unwrap_or_default()
}

/// Keeps a move of the window's as you go (written only where it changed what's kept), quietly:
/// what follows your settings isn't told, as nothing it draws changed. Nothing's kept where your
/// settings weren't read (tests that don't ask for them).
pub fn keep(moved: Moved, cx: &App) {
    if let Some(store) = cx.try_global::<Store>() {
        store.keep(moved);
    }
}

/// Light or dark, for every window, kept as your pick (⌘⇧L: from System too).
pub fn set_theme(appearance: kuvo_ui::Appearance, cx: &mut App) {
    change(Change::Theme(Theme::of(appearance)), cx);
}

/// The appearance a window opens in: your pick, else the system's (`system`, the window's).
pub fn appearance(system: kuvo_ui::Appearance, cx: &App) -> kuvo_ui::Appearance {
    match now(cx).appearance.theme {
        Some(Theme::Light) => kuvo_ui::Appearance::Light,
        Some(Theme::Dark) => kuvo_ui::Appearance::Dark,
        None | Some(Theme::System) => system,
    }
}

/// Follows the system's light or dark in `window` as it changes, while your theme is System. Call
/// as each window opens.
pub fn follow_system(window: &mut gpui::Window) {
    window.observe_window_appearance(|window, cx| system_changed(kuvo_ui::Appearance::of(window), cx)).detach();
}

/// The system turned light or dark (`system`): every window follows it while your theme is System.
pub fn system_changed(system: kuvo_ui::Appearance, cx: &mut App) {
    if now(cx).appearance.follows_system() {
        show_in(system, cx);
    }
}

/// Every window in `appearance`, in the theme picked for it, where it isn't yet.
fn show_in(appearance: kuvo_ui::Appearance, cx: &mut App) {
    if !cx.has_global::<kuvo_ui::Theme>() || kuvo_ui::Theme::shown(cx) != appearance {
        kuvo_ui::Theme::set_appearance(appearance, cx);
    }
}

/// Tries the theme `id` in every window at once, nothing kept (as a theme is pointed at in
/// Appearance); none puts back the one picked.
pub fn preview(id: Option<&str>, cx: &mut App) {
    kuvo_ui::Theme::preview(id, cx);
}

/// What only this device's system does for your settings: notifications, the Dock's count, and
/// this app's identifier for System Settings. Nothing where the system has none.
pub mod desk {
    /// The count on the Dock icon (none at 0).
    pub fn set_dock_count(count: usize) {
        #[cfg(target_os = "macos")]
        super::mac::set_dock_count(count);
        #[cfg(not(target_os = "macos"))]
        let _ = count;
    }

    /// Posts a notification (`sound`: the system's notification sound with it), off the UI's
    /// thread; where the system has none of its own, through GPUI.
    pub fn post(
        post: crate::notifications::Post,
        done: crate::notifications::PostDone,
        cx: &mut gpui::App,
    ) {
        #[cfg(target_os = "macos")]
        super::mac::post(post, done, cx);
        #[cfg(not(target_os = "macos"))]
        {
            let crate::notifications::Post { tag, title, body, sound } = post;
            let _ = sound;
            cx.show_system_notification(gpui::SystemNotification { tag: tag.into(), title: title.into(), body: body.into(), actions: Vec::new() });
            done(crate::notifications::Delivery::UNCONFIRMED);
        }
    }

    /// Whether Kuvo is the app in front (everywhere else: whether a window is, as the window says).
    pub fn app_active() -> bool {
        #[cfg(target_os = "macos")]
        return super::mac::app_active();
        #[cfg(not(target_os = "macos"))]
        true
    }

    /// Whether the system was told not to show this app's notifications (it can take a moment to
    /// say: never on the UI's thread). Only macOS says.
    pub fn notifications_refused() -> bool {
        #[cfg(target_os = "macos")]
        return super::mac::notifications_refused();
        #[cfg(not(target_os = "macos"))]
        false
    }

    /// Where the system's settings show this app's notifications; none where it has no page of
    /// its own to open (Linux desktops each keep theirs).
    pub fn notification_settings() -> Option<String> {
        if cfg!(windows) {
            return Some("ms-settings:notifications".to_owned());
        }
        if !cfg!(target_os = "macos") {
            return None;
        }
        let base = "x-apple.systempreferences:com.apple.Notifications-Settings.extension";
        #[cfg(target_os = "macos")]
        if let Some(id) = super::mac::bundle_id() {
            return Some(format!("{base}?id={id}"));
        }
        Some(base.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    #[test]
    fn nothing_kept_yet_is_every_default() {
        let folder = folder();
        let store = Store::read(Some(folder.path().join(FILE)));
        assert_eq!(store.now(), &Yours::default());
        assert!(store.now().notifications.sessions && store.now().notifications.sound);
        assert_eq!(store.now().appearance.theme, None);
    }

    #[test]
    fn a_change_is_kept_and_read_again_by_the_next_run() {
        let folder = folder();
        let path = folder.path().join("desktop").join(FILE);
        let mut store = Store::read(Some(path.clone()));
        store.change(Change::Theme(Theme::Dark));
        store.change(Change::Editor(Some("dev.zed.Zed".into())));
        store.change(Change::Sound(false));
        assert_eq!(store.problem(), None);
        let again = Store::read(Some(path.clone()));
        assert_eq!(again.now().appearance.theme, Some(Theme::Dark));
        assert_eq!(again.now().general.editor.as_deref(), Some("dev.zed.Zed"));
        assert!(!again.now().notifications.sound && again.now().notifications.sessions);
        // Back to the default text editor: kept as none.
        let mut again = again;
        again.change(Change::Editor(None));
        assert_eq!(Store::read(Some(path)).now().general.editor, None);
    }

    #[test]
    fn a_file_that_cant_be_read_is_the_defaults_and_a_change_writes_a_good_one() {
        let folder = folder();
        let path = folder.path().join(FILE);
        for bad in ["{not json", "[1, 2]", "", "null"] {
            std::fs::write(&path, bad).unwrap();
            assert_eq!(Store::read(Some(path.clone())).now(), &Yours::default(), "{bad:?}");
        }
        let mut store = Store::read(Some(path.clone()));
        store.change(Change::Sound(false));
        assert!(!Store::read(Some(path)).now().notifications.sound);
    }

    #[test]
    fn a_file_that_cant_be_read_is_kept_beside_the_new_one_each_time() {
        let folder = folder();
        let path = folder.path().join(FILE);
        for (bad, aside) in [("{\"general\": {\"editor\"", "settings.unreadable.json"), ("[1, 2]", "settings.unreadable-2.json")] {
            std::fs::write(&path, bad).unwrap();
            // (As the window moves, without a setting changed.)
            let store = Store::read(Some(path.clone()));
            assert_eq!(std::fs::read_to_string(&path).unwrap(), bad, "only read, it stays where it is");
            store.keep(Moved::Computer(Some("key_mini".into())));
            store.keep(Moved::Computer(None));
            assert_eq!(store.problem(), None);
            assert_eq!(std::fs::read_to_string(folder.path().join(aside)).unwrap(), bad);
            assert!(read_file(&path).unwrap().is_some());
        }
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 3);
    }

    #[test]
    fn a_file_put_right_while_the_app_runs_keeps_its_choices() {
        let folder = folder();
        let path = folder.path().join(FILE);
        std::fs::write(&path, "{not json").unwrap();
        let mut store = Store::read(Some(path.clone()));
        std::fs::write(&path, r#"{"general": {"editor": "dev.zed.Zed"}, "notifications": {"sound": true}}"#).unwrap();
        store.change(Change::Sound(false));
        let again = Store::read(Some(path));
        assert_eq!(again.now().general.editor.as_deref(), Some("dev.zed.Zed"));
        assert!(!again.now().notifications.sound);
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 1, "nothing set aside");
    }

    #[test]
    fn only_what_was_picked_is_written_also_where_it_equals_the_default() {
        let folder = folder();
        let path = folder.path().join(FILE);
        let written = || serde_json::from_str::<Value>(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let mut store = Store::read(Some(path.clone()));
        store.keep(Moved::Computer(Some("key_mini".into())));
        store.change(Change::QuitNoteSeen);
        for page in ["appearance", "general", "notifications", "panel", "privacy"] {
            assert!(written().get(page).is_none(), "{page} was never chosen");
        }
        store.change(Change::TextSize(TextSize::Default));
        store.change(Change::SendWith(SendWith::Return));
        store.change(Change::Sound(false));
        store.change(Change::Sound(true));
        // Kept as choices by the next run too, which writes the file again.
        let store = Store::read(Some(path.clone()));
        store.keep(Moved::Computer(None));
        assert_eq!(written()["appearance"], serde_json::json!({"textSize": "default"}));
        assert_eq!(written()["general"], serde_json::json!({"sendWith": "return"}));
        assert_eq!(written()["notifications"], serde_json::json!({"sound": true}));
    }

    #[test]
    fn what_an_older_app_wrote_unasked_counts_as_not_chosen_and_choices_stay() {
        let folder = folder();
        let path = folder.path().join(FILE);
        // As the app before this wrote it whole, after one choice.
        let older = r#"{"appearance": {"textSize": "default", "theme": null}, "general": {"editor": "dev.zed.Zed"},
            "notifications": {"sessions": true, "sound": true, "finished": "background"}, "panel": {"sourceKinds": []},
            "privacy": {"shareAnonymousUsage": true}, "place": {"computer": "key_mini"}, "welcomed": true}"#;
        // Also one it wrote after this app had.
        let after = older.replacen('{', r#"{"chosenOnly": true, "#, 1);
        for file in [older, &after] {
            std::fs::write(&path, file).unwrap();
            let store = Store::read(Some(path.clone()));
            assert!(store.now().welcomed && store.now().notifications.sound);
            assert_eq!(store.place().computer.as_deref(), Some("key_mini"));
            store.keep(Moved::Computer(None));
            let file: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            assert_eq!(file["general"], serde_json::json!({"editor": "dev.zed.Zed"}));
            assert_eq!(file["notifications"], serde_json::json!({"finished": "background"}));
            for page in ["appearance", "panel", "privacy"] {
                assert!(file.get(page).is_none(), "{page}: {file}");
            }
        }
        // What differed from the defaults was chosen.
        std::fs::write(&path, r#"{"appearance": {"textSize": "large", "theme": "system"}, "notifications": {"sessions": false, "sound": false}, "privacy": {"shareAnonymousUsage": false}}"#).unwrap();
        let store = Store::read(Some(path.clone()));
        store.keep(Moved::Computer(Some("key_mini".into())));
        let file: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(file["appearance"], serde_json::json!({"textSize": "large", "theme": "system"}));
        assert_eq!(file["notifications"], serde_json::json!({"sessions": false, "sound": false}));
    }

    #[test]
    fn a_newer_apps_choice_this_one_cant_read_stays_until_its_changed_here() {
        let folder = folder();
        let path = folder.path().join(FILE);
        std::fs::write(&path, r#"{"chosenOnly": true, "appearance": {"textSize": "huge"}}"#).unwrap();
        let mut store = Store::read(Some(path.clone()));
        store.change(Change::Theme(Theme::Dark));
        let written = || serde_json::from_str::<Value>(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(written()["appearance"], serde_json::json!({"textSize": "huge", "theme": "dark"}));
        store.change(Change::TextSize(TextSize::Large));
        assert_eq!(written()["appearance"]["textSize"], "large");
    }

    #[test]
    fn a_page_that_cant_be_read_is_its_defaults_and_the_others_stay() {
        let folder = folder();
        let path = folder.path().join(FILE);
        std::fs::write(&path, r#"{"appearance": {"theme": "purple"}, "notifications": {"sound": false}}"#).unwrap();
        let store = Store::read(Some(path));
        assert_eq!(store.now().appearance.theme, None);
        assert!(!store.now().notifications.sound && store.now().notifications.sessions, "a key left out is its default");
    }

    #[test]
    fn appearance_follows_the_system_at_the_default_size_until_picked_and_keeps_its_picks() {
        let folder = folder();
        let path = folder.path().join(FILE);
        // Nothing picked, or a file from before System was a choice (none written as null).
        for file in ["{}", r#"{"appearance": {"theme": null}}"#] {
            std::fs::write(&path, file).unwrap();
            let now = Store::read(Some(path.clone())).now().appearance.clone();
            assert!(now.follows_system(), "{file}");
            assert_eq!(now.text_size, TextSize::Default);
        }
        let mut store = Store::read(Some(path.clone()));
        store.change(Change::TextSize(TextSize::Large));
        store.change(Change::Theme(Theme::Light));
        let file: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(file["appearance"], serde_json::json!({"theme": "light", "textSize": "large"}));
        store.change(Change::Theme(Theme::System));
        let again = Store::read(Some(path.clone())).now().appearance.clone();
        assert!(again.follows_system() && again.text_size == TextSize::Large);
        // A size this app doesn't know (a newer app's) is the default, and the theme stays.
        std::fs::write(&path, r#"{"appearance": {"theme": "dark", "textSize": "huge"}}"#).unwrap();
        let odd = Store::read(Some(path)).now().appearance.clone();
        assert_eq!((odd.theme, odd.text_size), (Some(Theme::Dark), TextSize::Default));
    }

    #[test]
    fn a_theme_picked_for_light_or_dark_is_kept_and_one_this_app_doesnt_know_stays_picked() {
        let folder = folder();
        let path = folder.path().join(FILE);
        std::fs::write(&path, r#"{"appearance": {"theme": "dark", "darkTheme": "a-newer-apps-theme"}}"#).unwrap();
        let mut store = Store::read(Some(path.clone()));
        assert_eq!(store.now().appearance.dark_theme.as_deref(), Some("a-newer-apps-theme"));
        // A light one picked while the app is dark turns it light.
        store.change(Change::ThemeFor(kuvo_ui::Appearance::Light, "paper".into()));
        let again = Store::read(Some(path.clone())).now().appearance.clone();
        assert_eq!((again.light_theme.as_deref(), again.dark_theme.as_deref(), again.theme), (Some("paper"), Some("a-newer-apps-theme"), Some(Theme::Light)));
        // Following the system, it stays so.
        let mut store = Store::read(Some(path.clone()));
        store.change(Change::Theme(Theme::System));
        store.change(Change::ThemeFor(kuvo_ui::Appearance::Dark, "dusk".into()));
        let again = Store::read(Some(path)).now().appearance.clone();
        assert_eq!((again.dark_theme.as_deref(), again.theme), (Some("dusk"), Some(Theme::System)));
    }

    #[test]
    fn the_first_minutes_go_on_where_they_were_left_until_theyve_been_had() {
        let folder = folder();
        let path = folder.path().join(FILE);
        let kept = || Store::read(Some(path.clone()));
        let mut store = kept();
        assert_eq!((store.kept, store.now().first_minutes), (false, None));
        for at in [FirstMinutes::Hello, FirstMinutes::Plans, FirstMinutes::Join] {
            store.change(Change::FirstMinutes(at));
            assert_eq!((kept().kept, kept().now().first_minutes), (true, Some(at)));
        }
        // One this app doesn't know (a newer app's) starts over; had, they're gone for good.
        std::fs::write(&path, r#"{"firstMinutes": "tour"}"#).unwrap();
        assert_eq!((kept().kept, kept().now().first_minutes), (true, None));
        store.change(Change::Welcomed);
        store.change(Change::FirstMinutes(FirstMinutes::Plans));
        assert_eq!((kept().now().welcomed, kept().now().first_minutes), (true, None));
        let file: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert!(file.get(FIRST_MINUTES).is_none(), "{file}");
    }

    #[test]
    fn what_this_app_doesnt_know_stays_as_it_was() {
        let folder = folder();
        let path = folder.path().join(FILE);
        std::fs::write(&path, r#"{"voice": {"style": "field"}, "notifications": {"which": "this"}}"#).unwrap();
        let mut store = Store::read(Some(path.clone()));
        store.change(Change::Sound(false));
        let file: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(file["voice"]["style"], "field");
        assert_eq!(file["notifications"]["which"], "this");
        assert_eq!(file["notifications"]["sound"], false);
    }

    #[test]
    fn what_an_older_app_kept_of_notifications_is_on_or_off_and_what_went_goes() {
        use kuvo_box::notices::NoticeKind;
        let folder = folder();
        let path = folder.path().join(FILE);
        std::fs::write(&path, r#"{"notifications": {"sessions": true, "finished": "never", "needsYou": "inKuvo", "bots": "always", "skillUpdates": "background", "inFront": true, "dock": false, "sound": true}}"#).unwrap();
        let mut store = Store::read(Some(path.clone()));
        let kinds = |store: &Store| [NoticeKind::Finished, NoticeKind::NeedsYou, NoticeKind::Bots, NoticeKind::SkillUpdates].map(|kind| store.now().notifications.notifies(kind));
        assert_eq!(kinds(&store), [false, false, true, false]);
        store.change(Change::Notify(NoticeKind::Finished, true));
        assert_eq!(kinds(&Store::read(Some(path.clone()))), [true, false, true, false]);
        let file: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(file["notifications"], serde_json::json!({"finished": "background", "needsYou": "inKuvo", "bots": "always"}));
        // The one switch from before the kinds: off for each kind not set since.
        std::fs::write(&path, r#"{"notifications": {"sessions": false, "bots": "background"}}"#).unwrap();
        assert_eq!(kinds(&Store::read(Some(path))), [false, false, true, false]);
    }

    #[test]
    fn the_activity_cards_old_pin_goes_as_the_file_is_next_written() {
        let folder = folder();
        let path = folder.path().join(FILE);
        std::fs::write(&path, r#"{"activity": {"pinned": true, "full": true}, "voice": {"style": "field"}}"#).unwrap();
        let mut store = Store::read(Some(path.clone()));
        store.change(Change::Sound(false));
        let file: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert!(file.get("activity").is_none());
        assert_eq!(file["voice"]["style"], "field", "what this app doesn't know otherwise stays");
    }

    #[test]
    fn a_folder_it_cant_write_says_why_and_the_change_holds_while_it_runs() {
        let folder = folder();
        // (A file where its folder would be.)
        std::fs::write(folder.path().join("desktop"), "").unwrap();
        let mut store = Store::read(Some(folder.path().join("desktop").join(FILE)));
        store.change(Change::Sound(false));
        assert!(store.problem().is_some());
        assert!(!store.now().notifications.sound);
        std::fs::remove_file(folder.path().join("desktop")).unwrap();
        store.retry_save();
        assert_eq!(store.problem(), None);
        let reopened = Store::read(Some(folder.path().join("desktop").join(FILE)));
        assert!(!reopened.now().notifications.sound);
    }
}
