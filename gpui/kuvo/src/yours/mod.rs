//! Your settings: this app's own, on this device (Settings' "Your settings" side). One small typed
//! file keeps them all, `settings.json` in the app's own folder (`keeper::folder_of`:
//! `~/.kuvo-code/desktop`), one object per page:
//!
//! ```json
//! {"appearance": {"theme": "dark", "lightTheme": "paper", "darkTheme": "dusk", "textSize": "large"},
//!  "general": {"editor": "dev.zed.Zed"},
//!  "notifications": {"sessions": true, "sound": true, "dock": true}, "quitNoteSeen": true}
//! ```
//!
//! (And some that are no page's: whether the first Quit's note was seen, `quit_note`; and where
//! the window was, `place`, so it opens there again: [`Place`].)
//!
//! Nothing here is a computer's: those are kept by each computer's Kuvo. A key left out is its
//! default; a page that can't be read is its defaults (the rest is read as it is); a file that
//! can't be read at all is all defaults, and the app opens as usual. What this app doesn't know (a
//! newer app's keys) is kept as it was when it writes.
//!
//! How to add a page: `docs/your-settings-pages.md`.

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

/// The file's key for whether the first Quit's note was seen.
const QUIT_NOTE_SEEN: &str = "quitNoteSeen";
const WENT_BACK_SEEN: &str = "wentBackSeen";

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
    #[serde(deserialize_with = "or_default")]
    pub theme: Option<Theme>,
    /// The theme shown when the app is light, and when it's dark, by its id (none: Kuvo Light, Kuvo
    /// Dark). Kept as written, so a newer app's theme stays picked; this app shows its default.
    #[serde(rename = "lightTheme", deserialize_with = "or_default", skip_serializing_if = "Option::is_none")]
    pub light_theme: Option<String>,
    #[serde(rename = "darkTheme", deserialize_with = "or_default", skip_serializing_if = "Option::is_none")]
    pub dark_theme: Option<String>,
    #[serde(rename = "textSize", deserialize_with = "or_default")]
    pub text_size: TextSize,
    /// The rail's areas hidden from it, by their slug (`queue`, `library`…); the rest show.
    /// (Written even when none is hidden: a page's fields are only ever added to the file, so one
    /// left out would keep what was hidden before.)
    #[serde(rename = "hiddenAreas", deserialize_with = "or_default")]
    pub hidden_areas: Vec<String>,
}

/// A field read on its own: one this app can't read (a newer app's choice) is its default, and
/// the page's other fields are still read. (A change on the page then writes that default.)
fn or_default<'de, D: serde::Deserializer<'de>, T: DeserializeOwned + Default>(deserializer: D) -> Result<T, D::Error> {
    Ok(serde_json::from_value(Value::deserialize(deserializer)?).unwrap_or_default())
}

impl Appearance {
    /// Whether the rail shows the area `slug` names.
    pub fn shows_area(&self, slug: &str) -> bool {
        !self.hidden_areas.iter().any(|hidden| hidden == slug)
    }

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
    pub editor: Option<String>,
    /// The key that sends what's written; the other adds a line.
    #[serde(rename = "sendWith", deserialize_with = "or_default", skip_serializing_if = "SendWith::is_return")]
    pub send_with: SendWith,
}

/// The key that sends what's written in a conversation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SendWith {
    /// Return sends, ⇧Return adds a line (⌘Return sends for after the run).
    #[default]
    Return,
    /// ⌘Return sends, Return adds a line.
    CommandReturn,
}

impl SendWith {
    pub const ALL: [SendWith; 2] = [SendWith::Return, SendWith::CommandReturn];

    fn is_return(&self) -> bool {
        *self == SendWith::Return
    }

    pub fn title(self) -> &'static str {
        match self {
            SendWith::Return if cfg!(target_os = "macos") => "Return",
            SendWith::Return => "Enter",
            SendWith::CommandReturn if cfg!(target_os = "macos") => "⌘Return",
            SendWith::CommandReturn => "Ctrl+Enter",
        }
    }
}

/// Where one kind of news shows on this device: in Kuvo (its bell) and as a notification, in
/// Kuvo alone, or nowhere. (As a notification, while Kuvo is in front too where you say so:
/// [`Notifications::in_front`].)
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Show {
    /// COMPAT(2027-03-11): what the user's betas kept or wrote, read so updating from one loses nothing.
    /// Written as an older app's "background", which it reads the same: a notification while
    /// Kuvo isn't in front. An older app's "always" is read as it too.
    #[serde(rename = "background", alias = "always")]
    Everywhere,
    #[serde(rename = "inKuvo")]
    InKuvo,
    #[serde(rename = "never")]
    Never,
}

impl Show {
    pub const ALL: [Show; 3] = [Show::Everywhere, Show::InKuvo, Show::Never];

    /// The choices for `kind`: a session finishing and bots' news are a conversation's, never the
    /// bell's, so a notification or none (the user's pick, #5322).
    pub fn offered(kind: kuvo_box::notices::NoticeKind) -> &'static [Show] {
        use kuvo_box::notices::NoticeKind;
        match kind {
            NoticeKind::Finished | NoticeKind::Bots => &[Show::Everywhere, Show::Never],
            NoticeKind::NeedsYou | NoticeKind::Usage => &Show::ALL,
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Show::Everywhere => "In Kuvo and as a notification",
            Show::InKuvo => "In Kuvo only",
            Show::Never => "Never",
        }
    }
}

/// Notifications: whether this device shows what your computers tell (each computer decides
/// what's news), with a sound, and the Dock's count. Each on unless turned off.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Notifications {
    /// COMPAT(2027-03-11): what the user's betas kept or wrote, read so updating from one loses nothing.
    /// The one switch an older app had for every kind: off, each kind not set since is never
    /// shown; on, each shows while Kuvo isn't in front.
    pub sessions: bool,
    /// Where a session finishing shows (none: as `sessions` says).
    #[serde(deserialize_with = "or_default", skip_serializing_if = "Option::is_none")]
    pub finished: Option<Show>,
    /// Where a session asking you something shows.
    #[serde(rename = "needsYou", deserialize_with = "or_default", skip_serializing_if = "Option::is_none")]
    pub needs_you: Option<Show>,
    /// Where a bot's report or a group chat's news shows.
    #[serde(deserialize_with = "or_default", skip_serializing_if = "Option::is_none")]
    pub bots: Option<Show>,
    /// COMPAT(2027-03-11): what the user's betas kept or wrote, read so updating from one loses nothing.
    /// Notifications while Kuvo is in front too (none: not set, as with an older app, whose
    /// "always" for a kind meant so: [`Notifications::in_front`]).
    #[serde(rename = "inFront", deserialize_with = "or_default", skip_serializing_if = "Option::is_none")]
    pub in_front: Option<bool>,
    pub sound: bool,
    /// What waits for you, counted on the Dock icon.
    pub dock: bool,
}

impl Default for Notifications {
    fn default() -> Notifications {
        Notifications { sessions: true, finished: None, needs_you: None, bots: None, in_front: None, sound: true, dock: true }
    }
}

impl Notifications {
    /// Where news of `kind` shows. For plan notices the sender decides, including bell only.
    pub fn show(&self, kind: kuvo_box::notices::NoticeKind) -> Show {
        use kuvo_box::notices::NoticeKind;
        let set = match kind {
            NoticeKind::Usage => return Show::Everywhere,
            NoticeKind::Finished => self.finished,
            NoticeKind::NeedsYou => self.needs_you,
            NoticeKind::Bots => self.bots,
        };
        let show = set.unwrap_or(if self.sessions { Show::Everywhere } else { Show::Never });
        // A conversation's news is never the bell's, so "In Kuvo only" was no notification: kept
        // from before, it reads as Never (the sidebar shows it either way).
        if show == Show::InKuvo && !Show::offered(kind).contains(&Show::InKuvo) { Show::Never } else { show }
    }

    /// Whether a notification shows while Kuvo is in front too.
    pub fn in_front(&self) -> bool {
        self.in_front.unwrap_or(false)
    }

    /// COMPAT(2027-03-11): what the user's betas kept or wrote, read so updating from one loses nothing.
    /// The page as kept: an older app's "always" for a kind is notifications in front too.
    fn read(page: &Value) -> Notifications {
        let mut read: Notifications = serde_json::from_value(page.clone()).unwrap_or_default();
        // (Kept as set, so it outlasts the next change, whichever that is.)
        if read.in_front.is_none() && ["finished", "needsYou", "bots"].iter().any(|kind| page.get(*kind).and_then(Value::as_str) == Some("always")) {
            read.in_front = Some(true);
        }
        read
    }
}

/// The app's anonymous usage preference. No telemetry is sent yet.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Privacy {
    pub share_anonymous_usage: bool,
}
impl Default for Privacy {
    fn default() -> Self { Self { share_anonymous_usage: true } }
}

/// The first tab in a conversation's side panel, as it first opens.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PanelStart {
    /// The New tab page.
    #[default]
    #[serde(rename = "new")]
    NewTab,
    Changes,
    Files,
    Branches,
}

impl PanelStart {
    pub const ALL: [Self; 4] = [Self::NewTab, Self::Changes, Self::Files, Self::Branches];

    pub fn title(self) -> &'static str {
        match self {
            Self::NewTab => "New tab",
            Self::Changes => "Changes",
            Self::Files => "Files",
            Self::Branches => "Branches",
        }
    }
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
    #[serde(rename = "startsWith", deserialize_with = "or_default")]
    pub starts_with: PanelStart,
    /// Previewable file kinds whose raw source is preferred, shared across file tabs.
    #[serde(rename = "sourceKinds", deserialize_with = "or_default")]
    pub source_kinds: Vec<FileSourceKind>,
}

/// Where the window was, kept as you go (so a quit, a closed window or a crash leaves it), to
/// open there again: the computer it showed, and on each computer the area in front, what was
/// open in each area and whether the area's sidebar was folded away. Nothing here is a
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
    /// The side panel open beside the conversation, and its width (none: as it first opens).
    #[serde(deserialize_with = "or_default")]
    pub panel_open: bool,
    #[serde(deserialize_with = "or_default")]
    pub panel_width: Option<f32>,
    /// The settings place last shown (`yours/…` or `box/<key>/<section>`), which the Settings
    /// button opens.
    #[serde(deserialize_with = "or_default")]
    pub settings: Option<String>,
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
    pub queue_opened_count: std::collections::BTreeMap<String, usize>,
    pub queue_last_opened: std::collections::BTreeMap<String, f64>,
    pub appearance: Appearance,
    pub general: General,
    pub panel: Panel,
    /// Preferred left sidebar width in logical pixels, shared across computers on this device.
    pub sidebar_width: Option<f32>,
    pub notifications: Notifications,
    pub privacy: Privacy,
    /// The first Quit's note was seen on this device (`quit_note`).
    pub quit_note_seen: bool,
    /// The version whose card, that it didn't open, was closed.
    pub went_back_seen: Option<String>,
    /// First run completed on this desktop device.
    pub welcomed: bool,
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
    PanelStart(PanelStart),
    FileSource(FileSourceKind, bool),
    SidebarWidth(f32),
    Sessions(bool),
    Sound(bool),
    Dock(bool),
    ShareAnonymousUsage(bool),
    /// An area of the rail shown or hidden, by its slug.
    ShowInSidebar(String, bool),
    SendWith(SendWith),
    Notify(kuvo_box::notices::NoticeKind, Show),
    /// Notifications while Kuvo is in front too, or not.
    InFront(bool),
    QuitNoteSeen,
    WentBackSeen(String),
    Welcomed,
    QueueOpened(String, f64, usize),
}

/// A move of the window's, kept in [`Place`].
#[derive(Clone, Debug, PartialEq)]
pub enum Moved {
    /// The computer the window shows now (none: this computer's own).
    Computer(Option<String>),
    /// Where a computer's window is now, by its key.
    Spot(String, Spot),
}

impl Change {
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
            Change::PanelStart(start) => yours.panel.starts_with = start,
            Change::FileSource(kind, source) => {
                yours.panel.source_kinds.retain(|each| each != &kind);
                if source {
                    yours.panel.source_kinds.push(kind);
                }
            }
            Change::SidebarWidth(width) => yours.sidebar_width = Some(width),
            Change::Sessions(on) => yours.notifications.sessions = on,
            Change::Sound(on) => yours.notifications.sound = on,
            Change::Dock(on) => yours.notifications.dock = on,
            Change::ShareAnonymousUsage(on) => yours.privacy.share_anonymous_usage = on,
            Change::ShowInSidebar(slug, on) => {
                let hidden = &mut yours.appearance.hidden_areas;
                hidden.retain(|each| *each != slug);
                if !on {
                    hidden.push(slug);
                }
            }
            Change::SendWith(key) => yours.general.send_with = key,
            Change::Notify(kind, show) => {
                use kuvo_box::notices::NoticeKind;
                let notifications = &mut yours.notifications;
                let choice = match kind {
                    NoticeKind::Usage => return,
                    NoticeKind::Finished => &mut notifications.finished,
                    NoticeKind::NeedsYou => &mut notifications.needs_you,
                    NoticeKind::Bots => &mut notifications.bots,
                };
                *choice = Some(show);
                // COMPAT(2027-03-11): what the user's betas kept or wrote, read so updating from one loses nothing.
                // (What an older app's "always" meant stays, as it's written over.)
                notifications.in_front = Some(notifications.in_front());
            }
            Change::InFront(on) => yours.notifications.in_front = Some(on),
            Change::QueueOpened(computer, at, count) => { yours.queue_opened_count.insert(computer.clone(), count); yours.queue_last_opened.insert(computer, at); }
            Change::Welcomed => yours.welcomed = true,
            Change::QuitNoteSeen => yours.quit_note_seen = true,
            Change::WentBackSeen(version) => yours.went_back_seen = Some(version),
        }
    }
}

/// A page's object in the file: read on its own, so one that can't be read is its defaults alone.
fn page<T: DeserializeOwned + Default>(file: &Value, key: &str) -> T {
    file.get(key).cloned().and_then(|page| serde_json::from_value(page).ok()).unwrap_or_default()
}

/// Your settings as this app keeps them: where (none: only while it runs, as in tests and the
/// stand-in), what they are now, and the file as it was read, so what this app doesn't know stays.
pub struct Store {
    path: Option<PathBuf>,
    now: Yours,
    /// Where the window was: changed quietly, through a shared borrow ([`keep`]).
    place: std::cell::RefCell<Place>,
    file: std::cell::RefCell<Map<String, Value>>,
    /// Why the last change couldn't be written, where it couldn't.
    problem: std::cell::RefCell<Option<String>>,
}

impl Global for Store {}

impl Store {
    /// Reads the file at `path`: what it can't read is the defaults, never an error.
    pub fn read(path: Option<PathBuf>) -> Store {
        let file = path.as_deref().and_then(|path| std::fs::read(path).ok()).and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok()).and_then(|value| match value {
            Value::Object(map) => Some(map),
            _ => None,
        });
        let file = file.unwrap_or_default();
        let value = Value::Object(file.clone());
        let quit_note_seen = value.get(QUIT_NOTE_SEEN).and_then(Value::as_bool).unwrap_or(false);
        let now = Yours { welcomed: value.get("welcomed").and_then(Value::as_bool).unwrap_or(false), queue_opened_count: page(&value, "queueOpenedCount"), queue_last_opened: page(&value, "queueLastOpened"), appearance: page(&value, "appearance"), general: page(&value, "general"), panel: page(&value, "panel"), sidebar_width: page(&value, "sidebarWidth"), notifications: value.get("notifications").map(Notifications::read).unwrap_or_default(), privacy: page(&value, "privacy"), quit_note_seen, went_back_seen: value.get(WENT_BACK_SEEN).and_then(Value::as_str).map(str::to_owned) };
        let place: Place = page(&value, "place");
        Store { path, now, place: place.into(), file: file.into(), problem: None.into() }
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
                Moved::Spot(computer, spot) if place.computers.get(&computer) != Some(&spot) => {
                    place.computers.insert(computer, spot);
                }
                _ => return,
            }
        }
        *self.problem.borrow_mut() = self.write().err();
    }

    /// Makes `change`, and writes the file (whole, through a file beside it, so a stop halfway
    /// leaves the one before).
    pub fn change(&mut self, change: Change) {
        change.apply(&mut self.now);
        *self.problem.borrow_mut() = self.write().err();
    }

    fn write(&self) -> Result<(), String> {
        let mut file = self.file.borrow_mut();
        let pages = [("panel", serde_json::to_value(&self.now.panel)), ("privacy", serde_json::to_value(&self.now.privacy)), ("appearance", serde_json::to_value(&self.now.appearance)), ("general", serde_json::to_value(&self.now.general)), ("notifications", serde_json::to_value(&self.now.notifications))];
        for (key, page) in pages {
            let Ok(Value::Object(page)) = page else { continue };
            let kept = file.entry(key).or_insert_with(|| Value::Object(Map::new()));
            if !kept.is_object() {
                *kept = Value::Object(Map::new());
            }
            if let Value::Object(kept) = kept {
                for (field, value) in page {
                    // (A default left out reads as itself again: none is written as null.)
                    kept.insert(field, value);
                }
            }
        }
        // COMPAT(2027-03-11): what the user's betas kept or wrote, read so updating from one loses nothing.
        // (The Activity card's pin, from before it floated over the conversation, is gone.)
        file.remove(RETIRED_ACTIVITY);
        file.insert("queueOpenedCount".into(), serde_json::to_value(&self.now.queue_opened_count).unwrap());
        file.insert("queueLastOpened".into(), serde_json::to_value(&self.now.queue_last_opened).unwrap());
        file.insert("place".into(), serde_json::to_value(&*self.place.borrow()).unwrap());
        if let Some(width) = self.now.sidebar_width {
            file.insert("sidebarWidth".into(), Value::from(width));
        }
        if self.now.welcomed {
            file.insert("welcomed".into(), Value::Bool(true));
        }
        if self.now.quit_note_seen {
            file.insert(QUIT_NOTE_SEEN.into(), Value::Bool(true));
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
    pub fn post(tag: String, title: String, body: String, sound: bool, cx: &mut gpui::App) {
        #[cfg(target_os = "macos")]
        {
            use gpui::AppContext as _;
            let _ = cx;
            cx.background_spawn(async move { super::mac::post(&tag, &title, &body, sound) }).detach();
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = sound;
            cx.show_system_notification(gpui::SystemNotification { tag: tag.into(), title: title.into(), body: body.into(), actions: Vec::new() });
        }
    }

    /// Whether Kuvo is the app in front (everywhere else: whether a window is, as the window says).
    pub fn app_active() -> bool {
        #[cfg(target_os = "macos")]
        return super::mac::app_active();
        #[cfg(not(target_os = "macos"))]
        true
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
        assert!(store.now().notifications.sessions && store.now().notifications.sound && store.now().notifications.dock);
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
        store.change(Change::Dock(false));
        assert!(!Store::read(Some(path)).now().notifications.dock);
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
        // (The rail's hidden areas are always written, none hidden here: see `hidden_areas`.)
        assert_eq!(file["appearance"], serde_json::json!({"theme": "light", "textSize": "large", "hiddenAreas": []}));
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
    fn what_this_app_doesnt_know_stays_as_it_was() {
        let folder = folder();
        let path = folder.path().join(FILE);
        std::fs::write(&path, r#"{"voice": {"style": "field"}, "notifications": {"which": "this"}}"#).unwrap();
        let mut store = Store::read(Some(path.clone()));
        store.change(Change::Sessions(false));
        let file: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(file["voice"]["style"], "field");
        assert_eq!(file["notifications"]["which"], "this");
        assert_eq!(file["notifications"]["sessions"], false);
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
    }
}

/// The newest local item stamp is a cutoff in the queue computer's clock, not this Mac's.
pub fn queue_watermark(items: &[kuvo_box::work_queue::Item], needs_you: Option<&[i64]>) -> f64 {
    let listed = items.iter().filter(|item| item.computer.is_none()).map(|item| item.updated.at).fold(0.0, f64::max);
    needs_you.into_iter().flatten().map(|at| *at as f64).fold(listed, f64::max)
}

/// No status-entry stamp is supplied by the box; updated is the closest available time. Counted
/// from every Needs you item the box has (`needs_you`, its counts) where it says them, else from the
/// items listed.
pub fn queue_badge(items: &[kuvo_box::work_queue::Item], needs_you: Option<&[i64]>, opened: Option<f64>) -> usize {
    if let Some(all) = needs_you {
        return all.iter().filter(|at| opened.is_none_or(|opened| **at as f64 > opened)).count();
    }
    items.iter().filter(|item| item.computer.is_none() && item.status == "needs-you" && opened.is_none_or(|at| item.updated.at > at)).count()
}

#[cfg(test)]
mod queue_badge_tests {
    use super::*;

    #[test]
    fn opening_clears_only_the_badge_and_persists_per_computer() {
        let path = std::env::temp_dir().join(format!("kuvo-queue-opened-{}.json", std::process::id()));
        let mut store = Store::read(Some(path.clone()));
        let mut items: Vec<kuvo_box::work_queue::Item> = serde_json::from_value(serde_json::json!([
            {"id":"a", "status":"needs-you", "updated":{"at":10}},
            {"id":"b", "status":"needs-you", "updated":{"at":20}}
        ])).unwrap();
        assert_eq!(queue_watermark(&items, None), 20.);
        assert_eq!(queue_watermark(&[], None), 0.);
        let before = items.clone();
        assert_eq!(queue_badge(&items, None, None), 2);
        store.change(Change::QueueOpened("one".into(), queue_watermark(&items, None), queue_badge(&items, None, None)));
        let restarted = Store::read(Some(path.clone()));
        let opened = restarted.now().queue_last_opened.get("one").copied();
        assert_eq!(queue_badge(&items, None, opened), 0);
        assert_eq!(items, before);
        assert_eq!(queue_badge(&items, None, restarted.now().queue_last_opened.get("two").copied()), 2);
        items[0].updated.at = 21.;
        assert_eq!(queue_badge(&items, None, opened), 1);
        std::fs::remove_file(path).unwrap();
    }

    /// Past the 100 a lane lists, the badge counts every Needs you item the box has (#5340).
    #[test]
    fn the_badge_counts_every_needs_you_item_the_box_counted_not_only_those_listed() {
        let listed: Vec<kuvo_box::work_queue::Item> = serde_json::from_value(serde_json::json!(
            (0..100).map(|at| serde_json::json!({"id":format!("i{at}"),"status":"needs-you","updated":{"at":at}})).collect::<Vec<_>>()
        )).unwrap();
        let all: Vec<i64> = (0..250).collect();
        assert_eq!(queue_badge(&listed, None, None), 100);
        assert_eq!(queue_badge(&listed, Some(&all), None), 250);
        assert_eq!(queue_watermark(&listed, Some(&all)), 249.);
        assert_eq!(queue_badge(&listed, Some(&all), Some(199.)), 50);
    }
}

/// Before item stamps arrive, only the increase since opening is known.
pub fn queue_count_badge(waiting: usize, opened_count: Option<usize>) -> usize {
    waiting.saturating_sub(opened_count.unwrap_or(0))
}
