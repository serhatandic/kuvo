//! The screens only some people see: joining their other computers, coming from an earlier Kuvo
//! Code, and a Kuvo that didn't start. Chief stands over each as he does everywhere, says what's
//! going on, and under him is what can be done about it.
//!
//! What's on one is a value ([`Page`]), made anew whenever something it goes by changes. Another
//! title is another screen, and the one before goes as it comes; anything else changes in place.

use gpui::{AnyElement, App, AppContext as _, ClipboardItem, Context, Div, Entity, Focusable as _, InteractiveElement as _, IntoElement, ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Window, div, prelude::FluentBuilder as _, px};
use kuvo_box::areas::{DesktopJoin, Look};
use kuvo_box::install::{Download, StartFresh};
use kuvo_ui::{
    ActiveTheme as _, Button, ButtonSize, Card, Icon, IconName, IconSize, StyledType as _, TypeSize,
    bot::State,
    icon::Mark,
    small::spinner,
    stage::{Time, crosses, ease_out},
    text_field,
    theme::{scaled, space},
};

use super::{Asks, HERE_IN_WORDS, HI, LONG, Opening, Step, WAITS_FROM, puts, title, under_title};
use crate::{
    bot_face::{self, Sight},
    join_setup::{JoinEvent, JoinSetup},
    launch::Moving,
    permissions::HeadsUp,
};

/// How long the screen before takes to go.
const GOES_IN: f32 = 0.15;
/// How long what came along is waited for, once Kuvo answers, before it's said without.
const COUNTS_WITHIN: f32 = 4.;
/// How long a copy is said.
const COPIED: f32 = 2.;
/// The room at the foot, where its words stand and in a small window the ways on stay in view.
const FOOT: f32 = 62.;
const BAR: f32 = 70.;
/// The widest the words, a card and the bots get.
const WORDS: f32 = 860.;
const CARD: f32 = 640.;
const NUMBER: f32 = 420.;
const BOT: f32 = 118.;
/// How large a bot that came along is drawn, and how many are.
const FACE: f32 = 68.;
const FACES: usize = 6;

/// What's said in place of the example and the plans, as whoever opens the window says it.
#[derive(Clone, Debug, PartialEq)]
pub enum Screen {
    /// The sessions, bots and settings of an earlier Kuvo Code are being moved.
    Moving(Moving),
    /// They are, with what wasn't brought along, and this Kuvo answers.
    Moved { dropped: Vec<SharedString> },
    /// What the box left here as it is, in its words.
    Left(SharedString),
    Stopped(Stopped),
    /// This computer's last setup was wiped.
    Wiped,
}

/// A Kuvo that went no further: what, and why in the box's words where it gave any, with a second,
/// quieter line.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stopped {
    pub line: SharedString,
    pub message: SharedString,
    pub note: Option<SharedString>,
    /// What the box offers to download instead: the way on in place of Try Again, which would only
    /// be refused again.
    pub download: Option<Download>,
    /// What it asks before starting fresh, where it offers that.
    pub fresh: Option<StartFresh>,
    /// The step a move stopped at, and which one it is, of how many.
    pub at: Option<(SharedString, u32, u32)>,
}

/// What a move brought, as the app behind has read it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Came {
    /// Each by its ID, with its name and face.
    pub bots: Vec<(String, SharedString, Look)>,
    pub sessions: u64,
    pub projects: usize,
}

impl Came {
    fn words(&self) -> String {
        let counted = |count: u64, one: &str| (count > 0).then(|| format!("{count} {one}{}", if count == 1 { "" } else { "s" }));
        let all: Vec<String> = [counted(self.bots.len() as u64, "bot"), counted(self.sessions, "session"), counted(self.projects as u64, "project")].into_iter().flatten().collect();
        match all.split_last() {
            None => CAME_ALONG.into(),
            Some((last, [])) => format!("{last} came along."),
            Some((last, others)) => format!("{} and {last} came along.", others.join(", ")),
        }
    }
}

/// What's said of it where nobody has counted.
const CAME_ALONG: &str = "Your bots, sessions and settings came along.";

/// Where these screens stand.
#[derive(Default)]
pub(super) struct Screens {
    said: Option<Screen>,
    /// What was asked for about it, while it isn't known how that goes.
    tries: Option<Asks>,
    /// A move is under way once more, after it stopped.
    moves_again: bool,
    /// The question before starting fresh is asked.
    asks_fresh: bool,
    /// Since when everything has been moved, and what came along.
    moved: Option<f64>,
    came: Option<Came>,
    copied: Option<f64>,
    /// The code's screen is there, rather than what was said; and the request it makes.
    joins: bool,
    join: Option<(Entity<JoinSetup>, [Subscription; 2])>,
    permissions: Option<(Entity<HeadsUp>, Subscription)>,
    page: Option<Page>,
    since: f64,
    /// The one before it, and when it began to go.
    before: Option<(Page, f64)>,
}

/// One screen as it stands.
#[derive(Clone, Debug, PartialEq)]
struct Page {
    title: SharedString,
    says: SharedString,
    him: State,
    body: Body,
    note: Option<Note>,
    /// What's waited for: said beside the ways on, which are quiet then.
    waits: Option<SharedString>,
    ways: Vec<Way>,
    /// What's said of the ways on, at their other end.
    aside: Option<SharedString>,
    foot: Option<Foot>,
}

impl Page {
    fn new(title: impl Into<SharedString>, says: impl Into<SharedString>) -> Page {
        Page { title: title.into(), says: says.into(), him: State::Idle, body: Body::Nothing, note: None, waits: None, ways: Vec::new(), aside: None, foot: None }
    }

    fn main(&self) -> Option<Does> {
        self.ways.iter().find(|way| way.main && !way.off).map(|way| way.does)
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Body {
    Nothing,
    /// The code from the other computer.
    Code,
    /// This computer and the number it's known by there.
    Number { name: SharedString, number: SharedString },
    Permissions,
    /// Where things are now that were elsewhere in the Kuvo Code before.
    NewPlaces,
    Bots { came: Came, dropped: Vec<SharedString> },
}

#[derive(Clone, Debug, PartialEq)]
struct Note {
    words: SharedString,
    wrong: bool,
}

#[derive(Clone, Debug, PartialEq)]
struct Foot {
    words: SharedString,
    /// How far something is, and that it goes on.
    count: Option<(u32, u32)>,
    turns: bool,
}

#[derive(Clone, Debug, PartialEq)]
struct Way {
    does: Does,
    label: SharedString,
    main: bool,
    off: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Does {
    Back,
    AskToJoin,
    NewCode,
    CheckAgain,
    SkipPermissions,
    GoOn,
    TryAgain,
    Download,
    AskFresh,
    KeepTrying,
    StartFresh,
    Reinstall,
    CopyDetails,
}

impl Does {
    /// What its button is called here, for the tests.
    fn name(self) -> &'static str {
        match self {
            Does::Back => "back",
            Does::AskToJoin => "ask",
            Does::NewCode => "new-code",
            Does::CheckAgain => "check",
            Does::SkipPermissions => "skip-permissions",
            Does::GoOn => "go-on",
            Does::TryAgain => "try-again",
            Does::Download => "download",
            Does::AskFresh => "fresh",
            Does::KeepTrying => "fresh-back",
            Does::StartFresh => "fresh-go",
            Does::Reinstall => "reinstall",
            Does::CopyDetails => "copy",
        }
    }

    fn way(self, label: impl Into<SharedString>) -> Way {
        Way { does: self, label: label.into(), main: false, off: false }
    }

    fn main(self, label: impl Into<SharedString>) -> Way {
        Way { main: true, ..self.way(label) }
    }
}

const JOIN: &str = "Join your computers.";
const NEW_PLACES: [(IconName, &str, &str); 4] = [
    (IconName::Computer, "Machines", "Settings › Computers"),
    (IconName::Grid, "Integrations, MCP servers and skills", "Marketplace"),
    (IconName::Lock, "Saved passwords", "Settings › Vault"),
    (IconName::Chart, "Usage", "Insights"),
];

/// The first of the three words a count of permissions is said with.
fn things(count: usize) -> String {
    match count {
        1 => "one thing".into(),
        2 => "two things".into(),
        3 => "three things".into(),
        count => format!("{count} things"),
    }
}

/// This app and the system it runs on, for whoever is sent what went wrong.
fn about_this_app() -> String {
    let system = match std::env::consts::OS {
        "macos" => format!("macOS {}", system_version().unwrap_or_default()),
        "windows" => "Windows".into(),
        _ => system_version().unwrap_or_else(|| "Linux".into()),
    };
    format!("Kuvo {}, {} ({})", crate::updates::version(), system.trim(), std::env::consts::ARCH)
}

fn system_version() -> Option<String> {
    if cfg!(target_os = "macos") {
        let plist = std::fs::read_to_string("/System/Library/CoreServices/SystemVersion.plist").ok()?;
        let version = plist.split_once("<key>ProductVersion</key>")?.1.split_once("<string>")?.1.split_once("</string>")?.0;
        return Some(version.to_owned());
    }
    let release = std::fs::read_to_string("/etc/os-release").ok()?;
    let name = release.lines().find_map(|line| line.strip_prefix("PRETTY_NAME="))?;
    Some(name.trim_matches('"').to_owned())
}

impl Opening {
    // MARK: What's told

    /// Something is to be said in place of the example and the plans.
    pub(super) fn say_screen(&mut self, screen: Screen, cx: &mut Context<Self>) {
        (self.looking, self.setting_up) = (false, false);
        // (A way on pressed before this was there to read isn't one past it.)
        if !self.shows_app() {
            self.starting = None;
        }
        let moving = matches!(screen, Screen::Moving(_));
        let screens = &mut self.screens;
        screens.moves_again |= moving && matches!(screens.said, Some(Screen::Stopped(_)));
        (screens.tries, screens.joins) = (None, false);
        if matches!(screen, Screen::Moved { .. }) {
            screens.moved = screens.moved.or(Some(self.clock.now));
        }
        if moving || matches!(screen, Screen::Moved { .. }) {
            // (Whoever had a Kuvo Code before gets their own back.)
            (self.knows_app, self.anew) = (true, false);
        }
        if screens.said.as_ref() != Some(&screen) {
            screens.asks_fresh = false;
        }
        screens.said = Some(screen);
        // (They're welcomed back, from as near as others are greeted.)
        self.welcomes_back |= moving && self.step == Step::Hello && self.t() < HI && !cx.reduce_motion();
        match self.step {
            Step::Screen => self.follow_screen(cx),
            Step::Hello if self.welcomes_back => {}
            Step::Hello | Step::Plans => self.go(Step::Screen, cx),
            Step::Closing => {}
        }
        cx.notify();
    }

    /// What came along with a move, as the app behind has read it.
    pub fn set_came(&mut self, came: Came, cx: &mut Context<Self>) {
        if self.waits_for_came() {
            self.tick(cx);
            self.screens.came = Some(came);
            self.follow_screen(cx);
        }
    }

    /// Whether everything was moved and it isn't known yet what.
    pub fn waits_for_came(&self) -> bool {
        self.screens.moved.is_some() && self.screens.came.is_none()
    }

    /// What macOS allows this Mac's agents, as the app behind follows it.
    pub fn set_permissions(&mut self, permissions: Entity<HeadsUp>, cx: &mut Context<Self>) {
        let watch = cx.observe(&permissions, |this, _, cx| {
            this.tick(cx);
            this.follow_screen(cx);
        });
        self.screens.permissions = Some((permissions, watch));
    }

    /// Kuvo answers: a code can be asked with, and what was said about its setup is over, but for
    /// what's still to be read.
    pub(super) fn screen_is_up(&mut self, cx: &mut Context<Self>) {
        match &self.screens.said {
            _ if self.step != Step::Screen => {}
            _ if self.screens.joins => {
                if self.screens.join.is_none() {
                    self.join(cx);
                }
            }
            Some(Screen::Moved { .. } | Screen::Left(_)) => {}
            _ => self.leave_screen(cx),
        }
    }

    /// Whoever knows the app gets it back; the others go on with their plans.
    fn leave_screen(&mut self, cx: &mut Context<Self>) {
        if self.knows_app { self.start(cx) } else { self.go(Step::Plans, cx) }
    }

    /// To the other computers someone has Kuvo on.
    pub(super) fn join(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else { return };
        self.tick(cx);
        let live = self.live;
        let form = cx.new(|cx| JoinSetup::new(client, live, cx));
        let watches = [
            cx.observe(&form, |this, _, cx| {
                this.tick(cx);
                this.follow_screen(cx);
            }),
            cx.subscribe(&form, |this, _, event: &JoinEvent, cx| {
                if matches!(event, JoinEvent::Back) && this.step == Step::Screen {
                    this.tick(cx);
                    this.go(Step::Plans, cx);
                }
            }),
        ];
        self.screens.join = Some((form, watches));
        self.screens.joins = true;
        if self.step == Step::Screen {
            return self.follow_screen(cx);
        }
        self.go(Step::Screen, cx);
    }

    /// Whether this computer can join others is asked until it's known: one that's together with some
    /// already can't, and isn't offered it.
    pub(super) fn see_whether_it_joins(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone().filter(|_| self.can_join.is_none() && !self.over_app) else { return };
        crate::live::run(self, self.live, cx, move || client.desktop_join("status", None), |this, stands, cx| {
            this.can_join = match stands {
                Ok(DesktopJoin::Blocked { .. }) => Some(false),
                Ok(DesktopJoin::Offline) | Err(_) => None,
                Ok(_) => Some(true),
            };
            cx.notify();
        });
    }

    /// The code's screen, before there's a box to ask: it was there as the app was closed.
    pub(super) fn join_once_up(&mut self, cx: &mut Context<Self>) {
        self.screens.joins = true;
        self.follow_screen(cx);
    }

    pub(super) fn is_joining(&self) -> bool {
        self.step == Step::Screen && self.screens.joins
    }

    pub fn join_form(&self) -> Option<&Entity<JoinSetup>> {
        self.screens.join.as_ref().map(|(form, _)| form).filter(|_| self.is_joining())
    }

    /// Whether the keyboard is in the code's field.
    pub(super) fn is_typed_in(&self, window: &Window, cx: &App) -> bool {
        self.join_form().is_some_and(|form| form.read(cx).field().focus_handle(cx).is_focused(window))
    }

    /// Join It, or Start Fresh…, pressed (shots, which have no button to press).
    #[cfg(feature = "stand-in")]
    pub fn press_join(&mut self, cx: &mut Context<Self>) {
        self.join(cx);
    }

    #[cfg(feature = "stand-in")]
    pub fn press_fresh(&mut self, cx: &mut Context<Self>) {
        self.act(Does::AskFresh, cx);
    }

    /// All that's said on the screen that's there, from its top down, its buttons too (tests).
    #[cfg(feature = "stand-in")]
    pub fn words(&self) -> Vec<String> {
        let Some(page) = self.screens.page.as_ref().filter(|_| self.step == Step::Screen) else { return Vec::new() };
        let inside: Vec<SharedString> = match &page.body {
            Body::Number { name, number } => vec![name.clone(), number.clone()],
            Body::Bots { came, dropped } => came.bots.iter().map(|(_, name, _)| name.clone()).chain(dropped.iter().cloned()).collect(),
            _ => Vec::new(),
        };
        let foot = page.foot.iter().flat_map(|foot| [Some(foot.words.to_string()), foot.count.map(|(at, of)| format!("{at} of {of}"))]).flatten();
        let said = [&page.title, &page.says].into_iter().chain(&inside).chain(page.note.iter().map(|note| &note.words)).chain(&page.waits).chain(&page.aside).chain(page.ways.iter().map(|way| &way.label));
        said.map(|words| words.to_string()).chain(foot).collect()
    }

    // MARK: What's on it

    /// Something this screen goes by changed.
    pub(super) fn follow_screen(&mut self, cx: &mut Context<Self>) {
        if self.step != Step::Screen {
            return;
        }
        let page = self.page_now(cx);
        // (One from before this step began is another's by now.)
        let now = self.screens.page.take().filter(|_| self.screens.since >= self.since);
        let there = now.as_ref().is_some_and(|now| now.title == page.title);
        if !there {
            self.screens.before = now.map(|page| (page, self.clock.now));
            self.screens.since = self.clock.now;
            self.wants_focus = Some(self.focus_handle(cx));
            self.announce(format!("{} {}", page.title, page.says).into());
        } else if self.said.now != page.says {
            self.announce(page.says.clone());
        }
        if let Some(form) = self.join_form().cloned()
            && form.update(cx, |form, _| form.takes_focus())
        {
            self.wants_focus = Some(form.read(cx).field().focus_handle(cx));
        }
        self.say(page.says.clone(), !there);
        self.screens.page = Some(page);
        self.tell_him(cx);
        cx.notify();
    }

    fn page_now(&self, cx: &App) -> Page {
        let screens = &self.screens;
        if screens.joins {
            return self.join_page(cx);
        }
        match &screens.said {
            Some(Screen::Moving(moving)) => self.moving_page(moving),
            // (Until it's known what came along, it's as it was.)
            Some(Screen::Moved { .. }) if screens.came.is_none() && !self.counted_long_enough() => {
                self.moving_page(&Moving { finishing: true, ..Moving::default() })
            }
            Some(Screen::Moved { dropped }) => self.moved_page(dropped, cx),
            Some(Screen::Left(words)) => {
                let on = if self.knows_app { "Open Kuvo" } else { "Go On" };
                Page { ways: vec![Does::GoOn.main(on)], ..Page::new("Your earlier sessions stay where they are.", words.clone()) }
            }
            Some(Screen::Stopped(stopped)) => self.stopped_page(stopped),
            Some(Screen::Wiped) | None => {
                let page = Page::new(format!("Kuvo was wiped from {HERE_IN_WORDS}."), "Your last computer was removed and its Kuvo data was erased. Reinstall Kuvo to start a new setup.");
                match screens.tries {
                    Some(_) => self.trying(Page { title: "Setting Kuvo up again.".into(), says: "This takes a moment.".into(), ..page }),
                    None => Page { ways: vec![Does::Reinstall.main("Reinstall Kuvo")], ..page },
                }
            }
        }
    }

    fn counted_long_enough(&self) -> bool {
        self.screens.moved.is_some_and(|since| self.passed(since) >= COUNTS_WITHIN)
    }

    /// `page` while what was asked for is being done.
    fn trying(&self, page: Page) -> Page {
        let doing = if self.setting_up { "Setting up Kuvo" } else { "Starting Kuvo" };
        Page { him: State::Idle, waits: Some(format!("{doing} on {HERE_IN_WORDS}").into()), ways: Vec::new(), foot: None, ..page }
    }

    fn stopped_page(&self, stopped: &Stopped) -> Page {
        let screens = &self.screens;
        if let Some(asks) = stopped.fresh.as_ref().filter(|_| screens.asks_fresh && screens.tries.is_none()) {
            return Page { ways: vec![Does::KeepTrying.way("Go Back"), Does::StartFresh.main(asks.confirm.clone())], ..Page::new(asks.title.clone(), asks.says.join("\n")) };
        }
        let says = stopped.note.iter().fold(stopped.message.to_string(), |says, note| format!("{says} {note}"));
        let page = Page::new(stopped.line.clone(), says);
        match screens.tries {
            Some(Asks::StartFresh) => return self.trying(Page { title: "Starting fresh.".into(), says: format!("I’m setting up a new Kuvo on {HERE_IN_WORDS}. What you had stays where it is.").into(), ..page }),
            Some(_) => return self.trying(Page { says: "I’m trying again.".into(), ..page }),
            None => {}
        }
        let copied = screens.copied.is_some();
        let mut ways = vec![Does::CopyDetails.way(if copied { "Copied" } else { "Copy Details" })];
        if stopped.fresh.is_some() && stopped.download.is_none() {
            ways.push(Does::AskFresh.way("Start Fresh…"));
        }
        ways.push(match &stopped.download {
            Some(download) => Does::Download.main(download.label.clone()),
            None => Does::TryAgain.main("Try Again"),
        });
        let foot = stopped.at.as_ref().map(|(step, at, of)| Foot { words: format!("It stopped at step {at} of {of}: {step}").into(), count: None, turns: false });
        Page { him: State::Blocked, ways, foot, ..page }
    }

    fn moving_page(&self, moving: &Moving) -> Page {
        let page = if self.screens.moves_again {
            Page::new("Your sessions are moving in.", "This takes a few minutes.")
        } else {
            Page::new("Welcome back.", "I’m Chief, and I’m new here. Your sessions, bots and settings are moving in, which takes a few minutes.")
        };
        let words = match &moving.title {
            Some(title) => title.clone(),
            None if moving.finishing => format!("Starting Kuvo on {HERE_IN_WORDS}").into(),
            None => "Getting ready".into(),
        };
        let count = moving.at.zip(moving.of).filter(|(_, of)| *of > 0 && !moving.finishing);
        let page = Page { body: Body::NewPlaces, foot: Some(Foot { words, count, turns: true }), ..page };
        match &moving.waits {
            Some(waits) => Page { says: waits.clone(), him: State::NeedsYou, ..page },
            None => page,
        }
    }

    fn moved_page(&self, dropped: &[SharedString], cx: &App) -> Page {
        let came = self.screens.came.clone();
        let everyone = came.as_ref().is_some_and(|came| !came.bots.is_empty());
        let says = came.as_ref().map_or_else(|| CAME_ALONG.to_owned(), Came::words);
        // (Only where the box says there's something macOS could ask for again.)
        let asks_again = self.permissions(cx).filter(|permissions| permissions.list().iter().any(|permission| permission.allowed != Some(true)));
        let foot = asks_again.map(|permissions| Foot { words: format!("macOS may ask again for what you allowed before: {} runs your agents now.", permissions.program()).into(), count: None, turns: false });
        Page {
            him: State::Done,
            body: Body::Bots { came: came.unwrap_or_default(), dropped: dropped.to_vec() },
            ways: vec![Does::GoOn.main("Open Kuvo")],
            foot,
            ..Page::new(if everyone { "Everyone’s here." } else { "Everything’s here." }, says)
        }
    }

    fn permissions<'a>(&self, cx: &'a App) -> Option<&'a HeadsUp> {
        self.screens.permissions.as_ref().map(|(permissions, _)| permissions.read(cx))
    }

    fn join_page(&self, cx: &App) -> Page {
        let form = self.screens.join.as_ref().map(|(form, _)| form.read(cx));
        let back = || Does::Back.way("Back");
        let code = |note: &str, wrong: bool, ask: bool| Page {
            body: Body::Code,
            note: Some(Note { words: note.to_owned().into(), wrong }),
            ways: vec![back(), Way { off: !ask, ..Does::AskToJoin.main("Ask to Join") }],
            ..Page::new(JOIN, "On your other computer, open Settings › Add a Computer. It shows you a code.")
        };
        let own = format!("Use only a code you made yourself. Your other computers will have access to {HERE_IN_WORDS}.");
        let ended = |title: &str, says: &str| Page { ways: vec![back(), Does::NewCode.main("Enter a New Code")], ..Page::new(title.to_owned(), says.to_owned()) };
        match form.and_then(JoinSetup::state) {
            None => code(&own, false, false),
            Some(DesktopJoin::Ready { .. }) => code(&own, false, form.is_some_and(|form| form.can_ask(cx))),
            Some(DesktopJoin::Invalid { .. }) => code("Check the letters and numbers. No request was sent.", true, false),
            Some(DesktopJoin::Requesting) => Page { waits: Some("Asking your other computer…".into()), ways: vec![back()], ..code(&own, false, false) },
            Some(DesktopJoin::Waiting { name, number }) => Page {
                body: Body::Number { name: name.clone().into(), number: number.clone().into() },
                waits: Some("Waiting for your other computer".into()),
                ways: vec![back()],
                ..Page::new("Now allow it over there.", "Your other computer shows this name and number too. If both match, press Allow on it.")
            },
            Some(DesktopJoin::Approved { name }) => Page { waits: Some("Joining your computers".into()), ways: vec![back()], ..Page::new("It’s allowed.", format!("Keep Kuvo open while {name} joins.")) },
            Some(DesktopJoin::Joined { .. }) => self.joined_page(cx),
            Some(DesktopJoin::Denied) => ended("It wasn’t allowed.", &format!("So {HERE_IN_WORDS} didn’t join. To try again, get a new code there in Settings › Add a Computer.")),
            Some(DesktopJoin::Expired) => ended("That code no longer works.", "Get a new one on your other computer, in Settings › Add a Computer. Each works once, for 15 minutes."),
            Some(DesktopJoin::Blocked { message }) => Page { ways: vec![back()], ..Page::new(format!("{} can’t join.", crate::launch::HERE), message.clone()) },
            Some(DesktopJoin::Offline) => Page { ways: vec![back(), Does::CheckAgain.main("Check Again")], ..Page::new("I couldn’t check.", "Reconnect to see whether you allowed it on your other computer.") },
        }
    }

    fn joined_page(&self, cx: &App) -> Page {
        let page = Page::new("Your computers are together.", "Your bots and sessions are here too.");
        let list = self.permissions(cx).map(HeadsUp::list).unwrap_or_default();
        let asked = list.iter().filter(|permission| permission.asks).count();
        if asked == 0 {
            return Page { body: if list.is_empty() { Body::Nothing } else { Body::Permissions }, ways: vec![Does::GoOn.main("Go On")], ..page };
        }
        Page {
            says: format!("Your bots and sessions are here too. macOS wants you to allow {} yourself.", things(asked)).into(),
            body: Body::Permissions,
            aside: Some("Skip them, and you’re asked once an agent needs one.".into()),
            ways: vec![Does::SkipPermissions.way("Skip for Now")],
            ..page
        }
    }

    // MARK: What's done about it

    fn act(&mut self, does: Does, cx: &mut Context<Self>) {
        self.tick(cx);
        let form = self.screens.join.as_ref().map(|(form, _)| form.clone());
        let with_form = |act: fn(&mut JoinSetup, &mut Context<JoinSetup>), cx: &mut Context<Self>| {
            if let Some(form) = &form {
                form.update(cx, act);
            }
        };
        match does {
            Does::Back if form.is_none() => self.go(Step::Plans, cx),
            Does::Back => with_form(JoinSetup::back, cx),
            Does::AskToJoin => with_form(JoinSetup::submit, cx),
            Does::NewCode => with_form(JoinSetup::new_code, cx),
            Does::CheckAgain => with_form(JoinSetup::check, cx),
            Does::SkipPermissions => {
                if let Some((permissions, _)) = &self.screens.permissions {
                    permissions.update(cx, |permissions, cx| permissions.not_now(cx));
                }
                self.act(Does::GoOn, cx);
            }
            Does::GoOn if self.screens.joins => {
                with_form(|form, cx| form.put_away(cx), cx);
                self.start(cx);
            }
            Does::GoOn => self.leave_screen(cx),
            Does::TryAgain => self.try_with(Asks::TryAgain, cx),
            Does::StartFresh => self.try_with(Asks::StartFresh, cx),
            Does::Reinstall => self.try_with(Asks::Reinstall, cx),
            Does::AskFresh | Does::KeepTrying => {
                self.screens.asks_fresh = does == Does::AskFresh;
                self.follow_screen(cx);
            }
            Does::Download => {
                if let Some(Screen::Stopped(Stopped { download: Some(download), .. })) = &self.screens.said {
                    cx.open_url(&download.url);
                }
            }
            Does::CopyDetails => {
                if let Some(Screen::Stopped(stopped)) = &self.screens.said {
                    let at = stopped.at.as_ref().map(|(step, at, of)| format!("Step {at} of {of}: {step}"));
                    let lines = [Some(about_this_app()), Some(stopped.line.to_string()), Some(stopped.message.to_string()), stopped.note.as_ref().map(|note| note.to_string()), at];
                    cx.write_to_clipboard(ClipboardItem::new_string(lines.into_iter().flatten().collect::<Vec<_>>().join("\n")));
                    self.screens.copied = Some(self.clock.now);
                    self.follow_screen(cx);
                }
            }
        }
        cx.notify();
    }

    fn try_with(&mut self, asks: Asks, cx: &mut Context<Self>) {
        // (A new Kuvo begins with the plans, whoever knew the one before.)
        if matches!(asks, Asks::StartFresh | Asks::Reinstall) {
            (self.knows_app, self.anew) = (false, true);
        }
        self.screens.tries = Some(asks);
        self.follow_screen(cx);
        cx.emit(asks);
    }

    /// What time has brought to it.
    pub(super) fn screen_goes_on(&mut self, cx: &mut Context<Self>) {
        let copied = self.screens.copied.is_some_and(|since| self.passed(since) >= COPIED);
        if copied {
            self.screens.copied = None;
        }
        if copied || (self.waits_for_came() && self.counted_long_enough()) {
            self.follow_screen(cx);
        }
    }

    pub(super) fn screen_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        let page = self.screens.page.as_ref();
        let does = match key {
            "enter" => page.and_then(Page::main),
            "escape" => page.and_then(|page| page.ways.iter().find(|way| matches!(way.does, Does::Back | Does::KeepTrying)).map(|way| way.does)),
            _ => None,
        };
        if let Some(does) = does {
            self.act(does, cx);
        }
        does.is_some()
    }

    // MARK: Chief, over it

    pub(super) fn screen_state(&self) -> State {
        self.screens.page.as_ref().map_or(State::Idle, |page| page.him)
    }

    /// What he looks at: the place that's typed in, or the number.
    pub(super) fn screen_sight(&self, him: [f32; 2], cx: &App) -> Sight {
        let lay = &self.lay;
        let y = lay.wall_y + 6.;
        match self.screens.page.as_ref().map(|page| &page.body) {
            Some(Body::Code) => {
                let written = self.screens.join.as_ref().map_or(0, |(form, _)| form.read(cx).field().read(cx).text().chars().filter(char::is_ascii_alphanumeric).count());
                let left = lay.mid() - f32::from(text_field::places_width(3, 4)) / 2.;
                Sight::At(him, [left + f32::from(text_field::place_middle(written.min(11), 4)), y + 29.])
            }
            Some(Body::Number { .. }) => Sight::At(him, [lay.mid(), y + 74.]),
            _ => Sight::Free,
        }
    }

    /// Whoever came along looks at him, for as long as this is there.
    pub(super) fn tell_those_who_came(&self, there: bool, cx: &mut Context<Self>) {
        let Some(Page { body: Body::Bots { came, .. }, .. }) = &self.screens.page else { return };
        let lay = &self.lay;
        let shown = self.shown_bots(came);
        for (ix, (id, _, look)) in came.bots.iter().take(shown).enumerate() {
            let sight = if there { Sight::At([self.bot_x(ix, shown), lay.wall_y + 42.], [lay.mid(), lay.head_y]) } else { Sight::Free };
            bot_face::look(id, &look.face, sight, cx);
        }
    }

    fn shown_bots(&self, came: &Came) -> usize {
        came.bots.len().min(FACES).min(((self.lay.w - 32.) / BOT) as usize)
    }

    /// The middle of the bot `ix` of `shown`.
    fn bot_x(&self, ix: usize, shown: usize) -> f32 {
        self.lay.mid() + (ix as f32 - (shown as f32 - 1.) / 2.) * BOT
    }

    // MARK: Drawing

    /// The screen that's there, and the one that goes.
    pub(super) fn screen(&mut self, time: &Time, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut all = Vec::new();
        if let Some((page, since)) = self.screens.before.clone() {
            let goes = self.since(time, since).ramp(0., GOES_IN);
            if goes < 1. {
                all.extend(self.page(&page, &Time::at(LONG), (1. - goes).min(0.999), false, cx));
            }
        }
        if let Some(since) = self.screens.copied {
            self.since(time, since).past(COPIED);
        }
        if let Some(since) = self.screens.moved.filter(|_| self.waits_for_came()) {
            self.since(time, since).past(COUNTS_WITHIN);
        }
        if let Some(page) = self.screens.page.clone() {
            let since = self.since(time, self.screens.since);
            // (Not over him while he's still near.)
            let after = self.from.filter(|_| self.screens.since <= self.since && !cx.reduce_motion()).map_or(0., |(_, secs)| secs * 0.5);
            all.extend(self.page(&page, &since.since(after), 1., true, cx));
        }
        all
    }

    /// What's left of it as another step comes.
    pub(super) fn screen_left(&mut self, stay: f32, cx: &mut Context<Self>) -> Vec<AnyElement> {
        self.screens.page.clone().map(|page| self.page(&page, &Time::at(LONG), stay, false, cx)).unwrap_or_default()
    }

    fn page(&mut self, page: &Page, time: &Time, stay: f32, there: bool, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let (lay, still) = (self.lay, cx.reduce_motion());
        let c = cx.theme().colors.clone();
        let rises = |p: f32, child: Div| child.relative().top(px(if still { 0. } else { (1. - p) * 6. })).opacity(p.min(0.999)).flex_none();
        let width = |most: f32| (lay.w - 48.).min(most);
        let mut all = Vec::new();
        all.extend(puts(still, (0., lay.title_y), lay.w, ease_out(time.ramp(0.1, 0.3)) * stay, title(page.title.clone(), &lay, cx)));

        // His words, and under them all there is, the lower the more he says.
        let now = under_title(page.says.clone(), width(WORDS), &lay, cx);
        let turns = if there { self.since(time, self.said.since).ramp(0., 0.36) } else { 1. };
        let words = if turns < 1. { crosses(turns, true, under_title(self.said.before.clone(), width(WORDS), &lay, cx), now) } else { now };
        let line = rises(ease_out(time.ramp(0.2, 0.3)) * stay, div().debug_selector(|| "opening-says".into()).w(px(width(WORDS))).child(words));
        let line_h = if lay.small { 19. } else { 23. } * lay.text;
        let rest = ease_out(time.ramp(0.35, 0.35)) * stay;
        let foot = page.foot.as_ref().map(|foot| self.foot_words(foot, cx));
        let ways = (!page.ways.is_empty() || page.waits.is_some()).then(|| self.ways(page, time, there, cx));

        let body = self.what_is_on(page, time, stay, rest, width(CARD), cx);
        let has_body = body.is_some();
        let note = page.note.as_ref().map(|note| {
            let words = div().w(px(width(WORDS))).pt(px(28.)).text_center().text_ui(TypeSize::Small).text_color(if note.wrong { c.danger } else { c.text_muted }).child(note.words.clone());
            rises(rest, words.debug_selector(|| "opening-note".into()))
        });
        let over_ways = match (has_body, page.note.is_some()) {
            (_, true) => 38.,
            (true, _) => 24.,
            _ => 14.,
        };
        let bottom = if lay.small { BAR } else if foot.is_some() { FOOT + 14. } else { 24. };
        let mut ways = ways;
        let in_column = if lay.small { None } else { ways.take() };
        all.push(
            div()
                // (Another screen begins at its top.)
                .id(SharedString::from(format!("opening-screen-{}", page.title)))
                .debug_selector(|| "opening-screen".into())
                .absolute()
                .left_0()
                .top(px(lay.line_y))
                .w(px(lay.w))
                .h(px((lay.h - lay.line_y - bottom).max(0.)))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .items_center()
                .child(line)
                .child(div().flex_none().h(px((lay.wall_y - lay.line_y - line_h).max(8.))))
                .children(body)
                .children(note)
                .children(in_column.map(|ways| rises(rest, div().pt(px(over_ways)).pb(space::S4).w(px(width(if page.aside.is_some() || page.body == Body::Permissions { CARD } else { WORDS }))).child(ways))))
                .into_any_element(),
        );
        if lay.small {
            // The ways on stay in view, and beside them what's said there.
            let words = foot.or_else(|| page.aside.clone().map(|words| div().text_ui(TypeSize::Small).text_color(c.text_muted).child(words)));
            if words.is_some() || ways.is_some() {
                let bar = div().h(px(BAR)).px(px(24.)).bg(c.surface).border_t_1().border_color(c.border).flex().items_center().gap(space::S4);
                let bar = bar.child(div().flex_1().min_w_0().children(words)).children(ways.map(|ways| div().flex_none().child(ways)));
                all.extend(kuvo_ui::stage::shows(0., lay.h - BAR, lay.w, rest, bar));
            }
        } else if let Some(foot) = foot {
            all.extend(kuvo_ui::stage::shows(0., lay.h - FOOT, lay.w, rest, div().w_full().flex().justify_center().child(foot)));
        }
        all
    }

    fn what_is_on(&self, page: &Page, time: &Time, stay: f32, rest: f32, w: f32, cx: &mut Context<Self>) -> Option<Div> {
        let (lay, still) = (self.lay, cx.reduce_motion());
        let c = cx.theme().colors.clone();
        let rises = |p: f32, child: Div| child.relative().top(px(if still { 0. } else { (1. - p) * 6. })).opacity(p.min(0.999)).flex_none();
        let body = match &page.body {
            Body::Nothing => return None,
            Body::Code => {
                let field = self.screens.join.as_ref().map(|(form, _)| form.read(cx).field().clone());
                div().pt(px(6.)).w(text_field::places_width(3, 4)).min_h(px(64.)).children(field)
            }
            Body::Number { name, number } => {
                let named = div().flex().items_center().gap(space::S2).text_ui(TypeSize::Body).text_color(c.text_muted).child(Icon::new(IconName::Computer).size(IconSize::Nav).color(c.icon)).child(name.clone());
                let number = div().debug_selector(|| "opening-number".into()).pt(px(6.)).text_ui(TypeSize::Title).text_size(scaled(px(46.))).line_height(scaled(px(56.))).semibold().tabular().text_color(c.text).child(number.clone());
                let inside = div().h(px(148. * lay.text)).flex().flex_col().items_center().justify_center().child(named).child(number);
                div().pt(px(6.)).w(px(w.min(NUMBER))).child(Card::new().raised().flush().child(inside))
            }
            Body::Permissions => {
                let permissions = self.screens.permissions.as_ref().map(|(permissions, _)| permissions.clone());
                div().pt(px(6.)).w(px(w)).children(permissions)
            }
            Body::NewPlaces => {
                let row = |icon: AnyElement, was: &'static str, is: &'static str| {
                    div()
                        .min_h(px(48. * lay.text))
                        .px(px(18.))
                        .flex()
                        .items_center()
                        .gap(space::S3)
                        .text_ui(TypeSize::Body)
                        .child(div().w(px((290. * lay.text).min(w * 0.46))).flex_none().text_color(c.text_muted).child(was))
                        .child(div().size(px(18.)).flex_none().flex().items_center().justify_center().child(icon))
                        .child(div().flex_1().min_w_0().medium().text_color(c.text).child(is))
                        .into_any_element()
                };
                let mut rows: Vec<AnyElement> = NEW_PLACES.into_iter().map(|(icon, was, is)| row(Icon::new(icon).size(IconSize::Medium).color(c.icon).into_any_element(), was, is)).collect();
                let grok = Mark::of_service("cursor").unwrap_or_else(|| Mark::opencode_provider("cursor")).size(px(16.));
                rows.push(row(grok.into_any_element(), "Cursor", "Grok Build"));
                div()
                    .w(px(w))
                    .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child("Some things have a new place"))
                    .child(div().pt(px(12.)).child(Card::new().raised().flush_with_inset(px(18.)).children(rows)))
            }
            Body::Bots { came, dropped } => return self.those_who_came(came, dropped, time, stay, rest, cx),
        };
        Some(rises(rest, body))
    }

    fn those_who_came(&self, came: &Came, dropped: &[SharedString], time: &Time, stay: f32, rest: f32, cx: &mut Context<Self>) -> Option<Div> {
        if came.bots.is_empty() && dropped.is_empty() {
            return None;
        }
        let still = cx.reduce_motion();
        let c = cx.theme().colors.clone();
        let shown = self.shown_bots(came);
        let bots = came.bots.iter().take(shown).enumerate().map(|(ix, (id, name, look))| {
            let p = ease_out(time.ramp(0.3 + 0.07 * ix as f32, 0.4)) * stay;
            div()
                .relative()
                .top(px(if still { 0. } else { (1. - p) * 10. }))
                .opacity(p.min(0.999))
                .w(px(BOT))
                .flex()
                .flex_col()
                .items_center()
                .child(bot_face::bot_face(id, look, px(FACE)))
                .child(div().w(px(BOT - 2.)).pt(px(10.)).text_center().text_ui(TypeSize::Small).text_color(c.text).truncate().child(name.clone()))
        });
        let more = came.bots.len() - shown;
        let more = (more > 0).then(|| div().pt(space::S2).text_center().text_ui(TypeSize::Small).text_color(c.text_muted).opacity(rest).child(format!("and {more} more")));
        let row = (shown > 0).then(|| div().pt(px(8.)).flex().justify_center().children(bots));
        // (What didn't come is said once, here.)
        let dropped = (!dropped.is_empty()).then(|| {
            div()
                .debug_selector(|| "opening-dropped".into())
                .w(px((self.lay.w - 48.).min(CARD)))
                .pt(px(if shown > 0 { 28. } else { 0. }))
                .opacity(rest)
                .text_center()
                .text_ui(TypeSize::Small)
                .text_color(c.text_muted)
                .child(div().medium().text_color(c.text).child("This didn’t come along"))
                .children(dropped.iter().map(|words| div().pt(space::S1).child(words.clone())))
        });
        Some(div().flex_none().flex().flex_col().items_center().children(row).children(more).children(dropped).pb(px(12.)))
    }

    /// Words at the foot: how far something is, or what's good to know.
    fn foot_words(&self, foot: &Foot, cx: &App) -> Div {
        let c = &cx.theme().colors;
        div()
            .debug_selector(|| "opening-foot".into())
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(9.))
            .text_ui(TypeSize::Small)
            .text_color(c.text_muted)
            .children(foot.turns.then(|| div().flex_none().child(spinner("opening-foot-turns", IconSize::Nav, c.text_muted))))
            .child(div().min_w_0().child(foot.words.clone()))
            .children(foot.count.map(|(at, of)| div().flex_none().tabular().text_color(c.text_faint).child(format!("{at} of {of}"))))
    }

    /// What can be done about it, or what's waited for with the way out of that.
    fn ways(&self, page: &Page, time: &Time, there: bool, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().colors.text_muted;
        let waits = page.waits.clone();
        let quiet = waits.is_some();
        let starts = there && self.starting.is_some_and(|since| self.since(time, since).past(WAITS_FROM)) && !self.shows_app();
        let ways = page.ways.iter().map(|way| {
            let does = way.does;
            // (One that's going is another button than the one that comes.)
            let id = SharedString::from(format!("opening-{}{}", if there { "" } else { "was-" }, does.name()));
            let button = Button::new(id, way.label.clone()).size(if quiet { ButtonSize::Small } else { ButtonSize::Large }).disabled(way.off);
            let button = match way.main {
                true => button.primary().shortcut("↵").loading(starts && does == Does::GoOn),
                false => button.ghost(),
            };
            let button = button.when(does == Does::CopyDetails && self.screens.copied.is_some(), |button| button.icon(IconName::Check));
            if there { button.on_click(cx.listener(move |this, _, _, cx| this.act(does, cx))) } else { button }
        });
        let ways: Vec<Button> = ways.collect();
        let waits = waits.map(|words| {
            div()
                .debug_selector(|| "opening-waits".into())
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(9.))
                .text_ui(TypeSize::Small)
                .text_color(muted)
                .child(div().flex_none().child(spinner("opening-waits-turns", IconSize::Nav, muted)))
                .child(div().min_w_0().child(words))
        });
        let row = div().w_full().min_h(px(if quiet { 32. } else { 40. })).flex().items_center().gap(px(if quiet { 9. } else { 10. }));
        if self.lay.small {
            return row.justify_end().children(waits).children(ways);
        }
        // Beside a list, they stand at its end, where they stay once there's nothing more to say.
        if page.aside.is_some() || page.body == Body::Permissions {
            let words = div().flex_1().min_w_0().text_ui(TypeSize::Small).text_color(muted).children(page.aside.clone());
            return row.child(words).children(ways);
        }
        row.justify_center().children(waits).children(ways)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_came_along_is_counted_only_where_there_is_some() {
        let bots = |count: usize| (0..count).map(|ix| (format!("bot_{ix}"), SharedString::from("Mira"), Look { color: "sky".into(), shape: "round".into(), face: "calm".into() })).collect::<Vec<_>>();
        let words = |bots: Vec<_>, sessions, projects| Came { bots, sessions, projects }.words();
        assert_eq!(words(bots(6), 214, 9), "6 bots, 214 sessions and 9 projects came along.");
        assert_eq!(words(bots(1), 0, 1), "1 bot and 1 project came along.");
        assert_eq!(words(bots(0), 1, 0), "1 session came along.");
        assert_eq!(words(bots(0), 0, 0), CAME_ALONG);
    }

    #[test]
    fn what_went_wrong_is_copied_with_the_version_and_the_system() {
        let about = about_this_app();
        assert!(about.starts_with(&format!("Kuvo {}, ", crate::updates::version())) && about.ends_with(&format!("({})", std::env::consts::ARCH)), "{about}");
        if cfg!(target_os = "macos") {
            assert!(about.contains("macOS 1") || about.contains("macOS 2"), "{about}");
        }
    }
}
