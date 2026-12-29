//! The desktop app updating itself: one of the few things only an installed app does (CLAUDE.md,
//! "Only this stays in a client"). Kuvo on this Mac isn't updated here: the release each app
//! carries is offered to it as the app opens (`launch.rs`), and its version and updates are its
//! own, under Settings › This Mac.
//!
//! The app's versions are its computer's own Kuvo's to put there (`installed.rs`), and Restart opens one at
//! once (`crate::reopen`); else it opens the next time. On a Mac whose Kuvo doesn't update the app yet,
//! Sparkle still does (until each Mac's own updater does it).
//!
//! An [`Updater`] says how this build updates itself; [`Updates`] holds it for the app, with the
//! facts Settings › Updates and the app's menu are drawn from. On macOS that's Sparkle, in the
//! bundle's `Contents/Frameworks` (`sparkle.rs`); a build without a feed (a `cargo run`, a copy
//! built without one) doesn't update itself and says so. Another system plugs in its own
//! `Updater` and keeps the same page.

pub mod installed;
#[cfg(target_os = "macos")]
pub mod sparkle;

use std::rc::Rc;

use gpui::{App, AppContext as _, Context, Entity, Global, Task};
use kuvo_box::update_menu::{AppFacts, AppStep, OpenApp};

/// COMPAT(2027-03-11): what the user's betas kept or wrote, read so updating from one loses nothing.
/// Where 0.7 kept "Get beta updates", in the app's own defaults: the desktop app has the same
/// bundle ID, so the choice made there carries over.
pub const BETAS_KEY: &str = "updates.betas";

/// How this build stands with updating itself. It always does by itself, as Settings › Updates says.
#[derive(Clone, Debug, PartialEq)]
pub struct Facts {
    /// The app's version ("0.8.0", "0.8.0-beta.2").
    pub version: String,
    /// Whether it updates itself; where it doesn't, why, in a sentence.
    pub can: Can,
    /// A check may start now (not while one is under way, or an update's window is open).
    pub can_check: bool,
    /// A check, a download or an install is under way.
    pub busy: bool,
    /// What's under way, as what updates it says it now.
    pub step: AppStep,
    /// When it last looked (ms since 1970).
    pub checked: Option<f64>,
    /// Its updates come by themselves with its computer's Kuvo: nothing about them is chosen here.
    pub automatic: bool,
    /// The newer version that opens once this app restarts, where one waits for that.
    pub ready: Option<String>,
    /// Why it isn't as new as it could be, in a sentence.
    pub notice: Option<String>,
    /// Why that one still waits though this app restarted for it, in a sentence.
    pub held: Option<String>,
    /// The version that didn't open, so the app went back from it, and a sentence of that.
    pub back: Option<(String, String)>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Can {
    Update,
    Not(String),
}

impl Facts {
    /// A build that doesn't update itself, and why.
    pub fn without(version: impl Into<String>, why: impl Into<String>) -> Facts {
        Facts { version: version.into(), can: Can::Not(why.into()), can_check: false, busy: false, step: AppStep::Nothing, checked: None, automatic: false, ready: None, notice: None, held: None, back: None }
    }

    /// How the open app stands, in the words of the update card and of Settings. `target`: the newest
    /// version of the computers it works with, where that's known.
    pub fn open_app(&self, target: Option<&str>) -> OpenApp {
        let cannot = match &self.can {
            Can::Not(why) if why.is_empty() || why == NOT_THIS_BUILD => Some(GET_THE_NEWEST),
            Can::Not(why) => Some(why.as_str()),
            // (Sparkle couldn't start: it said why once, in its own window.)
            Can::Update if !self.automatic && !self.can_check && !self.busy => Some(GET_THE_NEWEST),
            Can::Update => None,
        };
        OpenApp::new(&AppFacts {
            version: &self.version,
            target,
            ready: self.ready.as_deref(),
            held: self.held.as_deref(),
            back: self.back.as_ref().map(|(version, words)| (version.as_str(), words.as_str())),
            said: self.notice.as_deref(),
            cannot,
            step: self.step,
            by_computer: self.automatic,
            can_check: self.can_check,
        })
    }

    pub fn updates(&self) -> bool {
        self.can == Can::Update
    }
}

/// This app's version: its release's ([`kuvo_box::this_app`]), or a developer's build's own.
pub fn version() -> &'static str {
    kuvo_box::this_app::version().unwrap_or(env!("CARGO_PKG_VERSION"))
}

/// A beta: a version tried out before everyone gets it ("0.8.0-beta.2").
pub fn is_beta(version: &str) -> bool {
    version.contains("-beta")
}

/// Whether betas are offered: as you chose; unless you did, a beta gets the next ones and a
/// release doesn't (as 0.7 did).
pub fn wants_betas(chosen: Option<bool>, version: &str) -> bool {
    chosen.unwrap_or_else(|| is_beta(version))
}

/// The channels of the feed this copy reads: releases are in none, for everyone; betas in "beta".
pub fn channels(betas: bool) -> &'static [&'static str] {
    if betas { &["beta"] } else { &[] }
}

/// How this build updates itself.
pub trait Updater {
    /// How it stands now.
    fn facts(&self) -> Facts;
    /// Looks for an update now, showing what it finds (or that there's none) in its own window.
    fn check(&self);
    /// Looks for an update now in the background, as its daily check does: what it finds is
    /// downloaded, and installed as the app quits.
    fn check_quietly(&self);
    /// Whether it gets betas, as chosen for every computer. (Where its computer's Kuvo updates
    /// the app, that knows it itself.)
    fn set_betas(&self, _on: bool) {}
    /// The app's window is drawn and reaches its computer's own Kuvo.
    fn opened(&self, _kuvo: kuvo_box::BoxClient) {}
    fn woke(&self) {}
}

/// The one a build without a way to update itself has.
pub struct Without {
    pub why: String,
}

impl Updater for Without {
    fn facts(&self) -> Facts {
        Facts::without(version(), self.why.clone())
    }
    fn check(&self) {}
    fn check_quietly(&self) {}
}

/// The words for a build that doesn't update itself.
pub const NOT_THIS_BUILD: &str = "This build doesn’t update itself.";
/// What helps an app that can't.
const GET_THE_NEWEST: &str = "Get the newest Kuvo from kuvo.run/download and install it. Your sessions and settings stay.";

/// The app's updater, and how it stands, for Settings and the menu.
pub struct Updates {
    updater: Rc<dyn Updater>,
    facts: Facts,
    /// This computer's own Kuvo, once the app reached it.
    kuvo: Option<kuvo_box::BoxClient>,
    /// Why this app couldn't begin to restart.
    stays: Option<String>,
    /// What was said of a restart that didn't bring the update, and was closed.
    read: Option<String>,
    _changes: Option<Task<()>>,
    _betas: Option<Task<()>>,
}

struct Held(Entity<Updates>);
impl Global for Held {}

impl Updates {
    /// Holds `updater` for the app. `changes` says when it changed by itself (a check started or
    /// ended, a choice made in its own window), so what's drawn is read again.
    pub fn install(updater: Rc<dyn Updater>, changes: Option<async_channel::Receiver<()>>, cx: &mut App) -> Entity<Updates> {
        let entity = cx.new(|cx: &mut Context<Updates>| {
            let task = changes.map(|changes| {
                cx.spawn(async move |this, cx| {
                    while changes.recv().await.is_ok() {
                        if this.update(cx, |this, cx| this.refresh(cx)).is_err() {
                            break;
                        }
                    }
                })
            });
            Updates { facts: updater.facts(), updater, kuvo: None, stays: None, read: None, _changes: task, _betas: None }
        });
        cx.set_global(Held(entity.clone()));
        entity
    }

    /// The app's, where it has one (tests and shots that set none have none).
    pub fn get(cx: &App) -> Option<Entity<Updates>> {
        cx.try_global::<Held>().map(|held| held.0.clone())
    }

    pub fn facts(&self) -> &Facts {
        &self.facts
    }

    /// Reads how it stands again, and says so where that changed.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let facts = self.updater.facts();
        if facts != self.facts {
            self.facts = facts;
            cx.notify();
        }
    }

    /// Why the version that's ready isn't what runs although a person restarted for it, until it's closed.
    pub fn held(&self) -> Option<&String> {
        self.stays.as_ref().or(self.facts.held.as_ref().filter(|_| self.facts.ready.is_some())).filter(|held| self.read.as_ref() != Some(held))
    }

    /// How it stands, with what kept it from beginning to restart.
    pub fn standing(&self) -> Facts {
        let mut facts = self.facts.clone();
        if facts.ready.is_some() && self.stays.is_some() {
            facts.held = self.stays.clone();
        }
        facts
    }

    /// It was read, and closed.
    pub fn close_held(&mut self, cx: &mut Context<Self>) {
        self.read = self.held().cloned();
        self.stays = None;
        cx.notify();
    }

    /// This app couldn't begin to restart, and goes on.
    pub fn stays(&mut self, why: String, cx: &mut Context<Self>) {
        (self.stays, self.read) = (Some(why), None);
        cx.notify();
    }

    /// Looks now; while an update is under way, Sparkle brings its window forward instead.
    pub fn check(&mut self, cx: &mut Context<Self>) {
        if self.facts.updates() && (self.facts.can_check || self.facts.busy) {
            self.updater.check();
        }
        self.refresh(cx);
    }

    /// Looks in the background (Kuvo on this Mac runs a newer version than this app), as its own
    /// daily check would: not while a check or an update is under way, or its window is open.
    /// Whether it began one.
    pub fn check_quietly(&mut self, cx: &mut Context<Self>) -> bool {
        self.refresh(cx);
        let began = self.facts.updates() && self.facts.can_check && !self.facts.busy;
        if began {
            self.updater.check_quietly();
            self.refresh(cx);
        }
        began
    }

    /// The app is open, and reaches `kuvo`, its computer's own.
    pub fn opened(&mut self, kuvo: kuvo_box::BoxClient, cx: &mut Context<Self>) {
        self.updater.opened(kuvo.clone());
        self.kuvo = Some(kuvo);
        self.ask_betas(cx);
        self.refresh(cx);
    }

    pub fn woke(&mut self, cx: &mut Context<Self>) {
        self.updater.woke();
        self.ask_betas(cx);
        self.refresh(cx);
    }

    /// Asks this computer's Kuvo how the app's version stands, where it's what updates the app: it says
    /// that something changed, or the page is opened.
    pub fn ask(&mut self, cx: &mut Context<Self>) {
        if self.facts.automatic {
            self.updater.check_quietly();
        }
        self.refresh(cx);
    }

    /// Asks this computer's Kuvo whether betas are wanted, where the app updates itself: one
    /// choice for every computer (Settings › Updates), and the app goes by it.
    fn ask_betas(&mut self, cx: &mut Context<Self>) {
        let Some(kuvo) = self.kuvo.clone().filter(|_| self.facts.updates() && !self.facts.automatic) else { return };
        self._betas = Some(cx.spawn(async move |this, cx| {
            // (One that doesn't answer, or is from before this choice: it stays as it is.)
            if let Ok(page) = cx.background_executor().spawn(async move { kuvo.settings_page("updates") }).await {
                this.update(cx, |this, cx| this.chosen(&page, cx)).ok();
            }
        }));
    }

    /// Takes what's chosen on Settings › Updates, as its page says it.
    pub fn chosen(&mut self, page: &kuvo_box::settings_pages::Page, cx: &mut Context<Self>) {
        let betas = page.row("kuvo-versions").and_then(|row| row.words()).map(|chosen| chosen == "betas");
        if let Some(betas) = betas.filter(|_| self.facts.updates() && !self.facts.automatic) {
            self.updater.set_betas(betas);
        }
        self.refresh(cx);
    }
}

/// The version the app is to look for its update for now, as Kuvo on this Mac says it runs `said`,
/// newer than this app (`appCheck`): once for each version, `checked` the last it looked for (noted
/// by the caller only once a look began, so one Sparkle wasn't ready for is tried again).
pub fn app_check_due<'a>(said: Option<&'a str>, checked: Option<&str>) -> Option<&'a str> {
    said.filter(|version| checked != Some(*version))
}

/// Starts the app's updater: its computer's Kuvo's, where that updates it; on a Mac where it doesn't yet,
/// Sparkle, where this build carries it and names a feed; otherwise one that says this build doesn't update
/// itself.
pub fn start(cx: &mut App) -> Entity<Updates> {
    #[cfg(target_os = "macos")]
    {
        let (tell, changes) = async_channel::unbounded();
        // COMPAT(0.7 sparkle): [review 2027-06-26] Sparkle where its Mac's updater doesn't update the app. Goes on the user's word,
        // once no 0.7 Mac is expected to update.
        // Its computer's Kuvo updates it, as on Windows and Linux, where that Kuvo's updater runs and says it
        // does it where the app is. Where it doesn't (it isn't running, is from before this, or can't put a
        // version there), Sparkle still does, and the updater leaves the app to it until it opens again.
        let app = crate::reopen::mac_app().map(|(app, _)| app);
        if let Some(app) = app.as_ref().filter(|app| app.says().is_some_and(|says| says.updates)) {
            if let Err(error) = app.note_sparkle(false) {
                eprintln!("kuvo: updates: {error}");
            }
            return Updates::install(Rc::new(installed::Installed::new(tell)), Some(changes), cx);
        }
        match sparkle::Sparkle::start(tell) {
            Ok(sparkle) => {
                if let Some(app) = app
                    && let Err(error) = app.note_sparkle(true)
                {
                    eprintln!("kuvo: updates: {error}");
                }
                return Updates::install(Rc::new(sparkle), Some(changes), cx);
            }
            Err(why) => return Updates::install(Rc::new(Without { why }), None, cx),
        }
    }
    #[cfg(not(target_os = "macos"))]
    if std::env::current_exe().is_ok_and(|own| kuvo_installed_app::App::around(&own).is_some()) {
        let (tell, changes) = async_channel::unbounded();
        return Updates::install(Rc::new(installed::Installed::new(tell)), Some(changes), cx);
    }
    #[allow(unreachable_code)]
    Updates::install(Rc::new(Without { why: NOT_THIS_BUILD.into() }), None, cx)
}

/// An updater that does what it's told and remembers it, for the stand-in box's app and the tests.
#[cfg(feature = "stand-in")]
pub mod stand_in {
    use std::cell::{Cell, RefCell};

    use super::{Can, Facts, Updater};

    pub struct StandIn {
        pub facts: RefCell<Facts>,
        /// What it was asked, in order: "check", "check quietly", "betas on".
        pub asked: RefCell<Vec<String>>,
        betas: Cell<bool>,
    }

    impl StandIn {
        /// One that updates itself, at `version`, last checked at `checked`.
        pub fn new(version: &str, checked: Option<f64>) -> StandIn {
            let facts = Facts { version: version.into(), can: Can::Update, can_check: true, busy: false, step: super::AppStep::Nothing, checked, automatic: false, ready: None, notice: None, held: None, back: None };
            StandIn { facts: RefCell::new(facts), asked: RefCell::new(Vec::new()), betas: Cell::new(super::is_beta(version)) }
        }

        /// One of Windows' or Linux's, whose updates its computer's Kuvo does.
        pub fn installed(version: &str, checked: Option<f64>) -> StandIn {
            let this = StandIn::new(version, checked);
            this.facts.replace_with(|facts| Facts { automatic: true, ..facts.clone() });
            this
        }
    }

    impl Updater for StandIn {
        fn facts(&self) -> Facts {
            self.facts.borrow().clone()
        }
        /// A check starts: busy, and none other until it ends ([`StandIn::checked`]).
        fn check(&self) {
            self.asked.borrow_mut().push("check".into());
            let mut facts = self.facts.borrow_mut();
            facts.busy = true;
            facts.step = super::AppStep::Looking;
            facts.can_check = false;
        }
        fn check_quietly(&self) {
            self.asked.borrow_mut().push("check quietly".into());
        }
        fn set_betas(&self, on: bool) {
            if self.betas.replace(on) != on {
                self.asked.borrow_mut().push(format!("betas {}", if on { "on" } else { "off" }));
            }
        }
    }

    impl StandIn {
        /// The check under way ended, at `at`.
        pub fn checked(&self, at: f64) {
            let mut facts = self.facts.borrow_mut();
            facts.busy = false;
            facts.step = super::AppStep::Nothing;
            facts.can_check = true;
            facts.checked = Some(at);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_beta_gets_betas_and_a_release_doesnt_until_you_choose() {
        assert!(wants_betas(None, "0.8.0-beta.2"));
        assert!(!wants_betas(None, "0.8.0"));
        assert!(wants_betas(Some(true), "0.8.0"), "chosen in 0.7, kept");
        assert!(!wants_betas(Some(false), "0.8.0-beta.2"));
        assert_eq!(channels(true), &["beta"]);
        assert!(channels(false).is_empty(), "releases are in no channel");
    }

    #[test]
    fn the_app_looks_for_its_update_once_for_each_newer_kuvo_on_this_mac() {
        assert_eq!(app_check_due(None, None), None, "Kuvo here isn't ahead: nothing to look for");
        assert_eq!(app_check_due(Some("1.0.5"), None), Some("1.0.5"), "Kuvo here runs 1.0.5, newer than this app");
        assert_eq!(app_check_due(Some("1.0.5"), Some("1.0.5")), None, "looked once for 1.0.5 already");
        assert_eq!(app_check_due(Some("1.0.6"), Some("1.0.5")), Some("1.0.6"), "a newer one again");
    }
}
