//! The rail's areas: the big switches (Sessions, Bots, Work Queue, Library, Marketplace, Insights,
//! Settings), each with
//! its own sidebar beside the rail and its own main view. ⌃1 to ⌃5 switch between them (⌘1 to ⌘9
//! open what's pinned).

use gpui::{App, KeyBinding, actions};
use kuvo_ui::IconName;

actions!(area, [ShowSessions, ShowBots, ShowChief, ShowQueue, ShowComputers, ShowSettings, ShowUsage, ShowLibrary, ShowMarketplace, ShowAccounts, OpenHelp, Back, Forward]);

#[derive(Clone, Debug, PartialEq, Eq, gpui::Action)]
#[action(namespace = area, no_json)]
pub struct UsageFilter {
    pub title: String,
    pub account: Option<String>,
    pub provider: String,
}

/// Opens the pinned bot or group chat in this place, from 0.
#[derive(Clone, Debug, PartialEq, Eq, gpui::Action)]
#[action(namespace = area, no_json)]
pub struct OpenPin(pub usize);

/// Opens what a card names ("service:linear"), from wherever the card is.
#[derive(Clone, Debug, PartialEq, Eq, gpui::Action)]
#[action(namespace = area, no_json)]
pub struct OpenPlace {
    pub what: String,
}

/// Where Help goes: Kuvo Code's documentation.
pub const HELP: &str = "https://www.kuvo.run/code/docs/";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Area {
    Sessions,
    Bots,
    Queue,
    Settings,
    Insights,
    Library,
    Marketplace,
}

impl Area {
    pub const ALL: [Area; 7] = [Area::Bots, Area::Sessions, Area::Queue, Area::Library, Area::Marketplace, Area::Insights, Area::Settings];

    pub fn name(self) -> &'static str {
        match self {
            Area::Sessions => "Sessions",
            Area::Bots => "Bots",
            Area::Queue => "Work Queue",
            Area::Settings => "Settings",
            Area::Insights => "Insights",
            Area::Library => "Library",
            Area::Marketplace => "Marketplace",
        }
    }

    pub fn icon(self) -> IconName {
        match self {
            Area::Sessions => IconName::Message,
            Area::Bots => IconName::Bots,
            Area::Queue => IconName::Queue,
            Area::Settings => IconName::Settings,
            Area::Insights => IconName::Chart,
            Area::Library => IconName::Library,
            Area::Marketplace => IconName::Grid,
        }
    }

    /// Its icon when it's the area open: filled in.
    pub(crate) fn icon_filled(self) -> IconName {
        match self {
            Area::Sessions => IconName::MessageFilled,
            Area::Bots => IconName::BotsFilled,
            Area::Queue => IconName::QueueFilled,
            Area::Settings => IconName::SettingsFilled,
            Area::Insights => IconName::ChartFilled,
            Area::Library => IconName::LibraryFilled,
            Area::Marketplace => IconName::GridFilled,
        }
    }

    /// Its key, as its tooltip shows it.
    pub fn keys(self) -> &'static str {
        match self {
            Area::Sessions => "⌃2",
            Area::Bots => "⌃1",
            Area::Queue => "⌃3",
            Area::Settings => "⌃5",
            Area::Insights => "⌃6",
            Area::Library => "⌃7",
            Area::Marketplace => "⌃8",
        }
    }

    /// The areas the rail may hide, in its order (Settings always shows: it's where they come back).
    pub const HIDEABLE: [Area; 6] = [Area::Bots, Area::Sessions, Area::Queue, Area::Library, Area::Marketplace, Area::Insights];

    /// What its sidebar's search says before anything's typed.
    pub fn slug(self) -> &'static str {
        match self {
            Area::Sessions => "sessions",
            Area::Bots => "bots",
            Area::Queue => "queue",
            Area::Settings => "settings",
            Area::Insights => "insights",
            Area::Library => "library",
            Area::Marketplace => "marketplace",
        }
    }
}

pub fn bind_keys(cx: &mut App) {
    let workspace = Some("Workspace");
    cx.bind_keys([
        // Settings… and Accounts…, as on the Mac (ahead of ⌃5: the menu shows an action's first key).
        KeyBinding::new("cmd-,", ShowSettings, workspace),
        KeyBinding::new("cmd-shift-k", ShowAccounts, workspace),
        // The Mac app's Show Work Queue (ahead of ⌃3, for the same reason).
        KeyBinding::new("cmd-alt-u", ShowQueue, workspace),
        // Chief, your main bot, from anywhere: ⇧⌘C ("Chief"), taken by nothing else here.
        KeyBinding::new("cmd-shift-c", ShowChief, workspace),
        KeyBinding::new("ctrl-1", ShowBots, workspace),
        KeyBinding::new("ctrl-2", ShowSessions, workspace),
        KeyBinding::new("ctrl-3", ShowQueue, workspace),
        // (Your computers are in Settings: ⌃4 opens this computer's Overview there.)
        KeyBinding::new("ctrl-4", ShowComputers, workspace),
        KeyBinding::new("ctrl-5", ShowSettings, workspace),
        KeyBinding::new("ctrl-6", ShowUsage, workspace),
        KeyBinding::new("ctrl-7", ShowLibrary, workspace),
        KeyBinding::new("ctrl-8", ShowMarketplace, workspace),
        // Back and forward, as a browser's and Xcode's.
        KeyBinding::new("cmd-[", Back, workspace),
        KeyBinding::new("cmd-]", Forward, workspace),
    ]);
    // What's pinned, by its place. (Off a Mac, Ctrl with a digit opens an area.)
    #[cfg(target_os = "macos")]
    let places = ["cmd-1", "cmd-2", "cmd-3", "cmd-4", "cmd-5", "cmd-6", "cmd-7", "cmd-8", "cmd-9"];
    #[cfg(not(target_os = "macos"))]
    let places = ["alt-1", "alt-2", "alt-3", "alt-4", "alt-5", "alt-6", "alt-7", "alt-8", "alt-9"];
    cx.bind_keys(places.into_iter().enumerate().map(|(at, keys)| KeyBinding::new(keys, OpenPin(at), workspace)));
    // (A shell's own there: Alt with a digit repeats what comes next, or switches a program's windows.)
    #[cfg(not(target_os = "macos"))]
    cx.bind_keys(places.map(|keys| KeyBinding::new(keys, gpui::NoAction, Some("Terminal"))));
}
