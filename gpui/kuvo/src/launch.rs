//! What the window shows as the app opens: this computer's Kuvo set up where it isn't yet, then
//! the app itself ([`Home`]).
//!
//! It decides nothing about the computer. The box's installer, carried in the app, says what this
//! computer holds and what to run next (`kuvo_box::install`); this runs that, says how it goes to
//! the app's first minutes ([`Opening`]), which draw all of it, and attaches. A build that isn't the
//! app in its bundle never installs: it only attaches to what's there.
//!
//! - Someone who has used the app sees the quiet "Starting…" the window always had, then their
//!   sessions.
//! - On a new computer the first minutes are there from the window's first frame, and go on in the
//!   app once its Kuvo answers.
//! - A refusal or failure, a move from an earlier Kuvo Code, a computer that was wiped: said there,
//!   in the box's own words, to whoever it happens to. Then they go on in the app as well.

use std::sync::Arc;
use std::time::Duration;

use gpui::{App, AppContext as _, Context, Entity, FocusHandle, Focusable, InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString, Styled as _, Subscription, Task, Window, div, px};
use kuvo_box::BoxClient;
use kuvo_box::boxes::Boxes;
use kuvo_box::install::{Download, End, Installer, MoveFacts, OnlyAttaches, Outcome, Progress, Ran, StartFresh, Step, Verb};
use kuvo_ui::{ActiveTheme as _, StyledType as _, TypeSize};

use crate::opening::{self, Asks, Opening, Screen, Stopped};
use crate::this_kuvo::ThisKuvo;
use crate::yours::FirstMinutes;
use crate::{Home, title_bar};

/// How long, and how often, a box just made or started is waited for before the window says it
/// didn't start.
pub const STARTS_WITHIN: Duration = Duration::from_secs(60);
const ASKED_EVERY: Duration = Duration::from_millis(500);
/// How long a Kuvo that's here already is waited for as the app opens (at login the two start
/// together; a move just finished starts it).
const HERE_WITHIN: Duration = Duration::from_secs(20);
/// How often a move still at work from an earlier open is asked about.
const MOVE_ASKED_EVERY: Duration = Duration::from_secs(2);
/// How long that's kept up before the window says it's taking long, with Try Again.
pub const WAITS_WITHIN: Duration = Duration::from_secs(30 * 60);

/// This computer, as the window names it before any box has said what it's called (the box's
/// `thisComputer` words it once one answers: This Mac, This PC, This computer).
pub const HERE: &str = if cfg!(target_os = "macos") { "This Mac" } else if cfg!(windows) { "This PC" } else { "This computer" };

pub const HERE_IN_WORDS: &str = if cfg!(target_os = "macos") { "this Mac" } else if cfg!(windows) { "this PC" } else { "this computer" };

const SETTING_UP: &str = if cfg!(target_os = "macos") { "Setting up Kuvo on this Mac…" } else if cfg!(windows) { "Setting up Kuvo on this PC…" } else { "Setting up Kuvo on this computer…" };

const DIDNT_START: &str = "Kuvo didn’t start.";

const NOT_ANSWERING: &str = if cfg!(target_os = "macos") { "Kuvo on this Mac isn’t answering." } else if cfg!(windows) { "Kuvo on this PC isn’t answering." } else { "Kuvo on this computer isn’t answering." };

/// A computer's title as a sentence says it: "This PC" is "this PC" there; a name stays as it is.
pub fn in_words(title: &str) -> String {
    match title.strip_prefix("This ") {
        Some(kind) => format!("this {kind}"),
        None => title.to_owned(),
    }
}

/// Your boxes, and the one the window opens with; or why there's none to show.
pub type Attached = Result<(Boxes, BoxClient), String>;

/// How this app sets up and reaches this computer's Kuvo.
#[derive(Clone)]
pub struct Opens {
    /// The installer the app carries, or why this build installs nothing.
    pub installer: Result<Installer, OnlyAttaches>,
    /// Reaches your boxes: the one on this computer, and the computers kept from the last run.
    pub attach: Arc<dyn Fn() -> Attached + Send + Sync>,
    /// How long something else at work on this computer's Kuvo is waited for ([`WAITS_WITHIN`];
    /// a test's is shorter).
    pub waits_within: Duration,
}

/// How far it is.
#[derive(Clone)]
pub enum Stage {
    /// The installer is asked what this computer holds; or a box that's here is being reached.
    Asking,
    /// It's being set up (`new`) or moved (`move`).
    SettingUp { verb: Verb },
    /// Made or started: its server is up in a moment.
    Starting,
    /// The local computer can start a new setup after its last wipe.
    ReinstallOffered,
    /// It went no further: `line` says what, `message` why, in the box's words where it gave
    /// any; `note` a second, quieter line; `download`: what the box offers to download instead,
    /// the one way on in place of Try Again (which would only be refused again).
    Stopped { line: SharedString, message: SharedString, note: Option<SharedString>, download: Option<Download> },
    Open(Entity<Home>),
}

/// A move from an earlier Kuvo Code, as the box has said it so far.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Moving {
    /// Every step in order, in the box's words (none where it lists none: only the one it's at
    /// is drawn then).
    pub steps: Vec<(String, SharedString)>,
    /// The step it's at, from 1, of how many, and the box's words for it.
    pub at: Option<u32>,
    pub of: Option<u32>,
    pub title: Option<SharedString>,
    /// What it waits for you to do, in the box's words.
    pub waits: Option<SharedString>,
    /// Past its last step: Kuvo is being started.
    pub finishing: bool,
    /// The step it stopped at, from 1.
    pub stopped_at: Option<u32>,
    /// What it didn't carry over, each in the box's words.
    pub dropped: Vec<SharedString>,
}

impl Moving {
    pub fn listing(facts: &MoveFacts) -> Moving {
        Moving { steps: facts.steps.iter().map(|(step, title)| (step.clone(), title.clone().into())).collect(), ..Moving::default() }
    }

    fn take(&mut self, step: &Step) {
        self.at = step.index.or(self.at);
        self.of = step.of.or(self.of);
        self.title = step.title.clone().map(SharedString::from);
        self.waits = step.waits.clone().map(SharedString::from);
        self.finishing = step.step == "done";
    }

    /// Where it stopped, in the box's words, and which step that is, of how many.
    fn stopped(&self) -> Option<(SharedString, u32, u32)> {
        let at = self.stopped_at?;
        let (_, title) = self.steps.get(at.checked_sub(1)? as usize)?;
        Some((title.clone(), at, self.steps.len() as u32))
    }
}

/// This computer's Kuvo answers, asked for from an open window ([`Launch::again`]).
pub struct Answers;

impl gpui::EventEmitter<Answers> for Launch {}

pub struct Launch {
    opens: Opens,
    live: bool,
    /// Started again from an open window: it says [`Answers`] and opens no app of its own.
    again: bool,
    stage: Stage,
    /// The installer said a step while it was still being asked what's here (a computer with no
    /// engine yet has it fetched first): the quiet line says it's being set up.
    setting_up: bool,
    /// How long something else has been waited for (`waits`), since the start or Try Again.
    waited: Duration,
    /// A move from an earlier Kuvo Code under way or just done.
    moving: Option<Moving>,
    /// What the box said of what's here that it left as it is: said once its Kuvo answers.
    left: Option<SharedString>,
    /// What's asked before starting fresh, where the box offers that beside Try Again.
    fresh: Option<StartFresh>,
    /// How it stopped couldn't say whether that's offered: the box is asked once it's said.
    looks_fresh: bool,
    /// The app's first minutes, which say how it goes here until there's an app to go on in.
    opening: Option<(Entity<Opening>, Subscription)>,
    /// The window has something in it, which is all its updater asks.
    is_open: bool,
    focus: FocusHandle,
    wants_focus: bool,
    _work: Option<Task<()>>,
    /// What the app opened here says (its last setup wiped).
    _home: Option<Subscription>,
}

/// How long the app has to come to its window before it counts as open without it: less than its updater waits.
const OPEN_AT_MOST: Duration = Duration::from_secs(60);

impl Launch {
    /// `live`: whether the app it opens follows your boxes (the app), or shows what it's handed
    /// (tests and shots).
    pub fn new(opens: Opens, live: bool, window: &mut Window, cx: &mut Context<Self>) -> Launch {
        let mut launch = Launch::made(opens, live, false, cx);
        launch.open_first_minutes(window, cx);
        launch.begin(window, cx);
        if live {
            // (Its computer's Kuvo is slow, or being set up: the app is open all the same.)
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(OPEN_AT_MOST).await;
                let waits = this.read_with(cx, |launch, _| launch.home().is_none());
                if waits.unwrap_or(false) {
                    crate::reopen::is_open();
                }
            })
            .detach();
        }
        launch
    }

    /// The same start for a window that's open already, whose Kuvo stopped under it: nothing of it is
    /// drawn, and it says [`Answers`] once this computer's Kuvo is back.
    pub fn again(opens: Opens, window: &mut Window, cx: &mut Context<Self>) -> Launch {
        let mut launch = Launch::made(opens, false, true, cx);
        launch.begin(window, cx);
        launch
    }

    fn made(opens: Opens, live: bool, again: bool, cx: &mut Context<Self>) -> Launch {
        Launch { opens, live, again, stage: Stage::Asking, setting_up: false, waited: Duration::ZERO, moving: None, left: None, fresh: None, looks_fresh: false, opening: None, is_open: false, focus: cx.focus_handle(), wants_focus: true, _work: None, _home: None }
    }

    // MARK: The first minutes

    /// They're there from the window's first frame where they weren't had on this device, as far as
    /// it can say by itself: nothing of yours is kept on it, or they were left halfway. (Where
    /// something is kept and that says neither, this computer's Kuvo knows, once it answers.)
    fn open_first_minutes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let yours = crate::yours::now(cx);
        if yours.welcomed || self.opens.installer.is_err() {
            return;
        }
        let Some(at) = yours.first_minutes.or_else(|| (!crate::yours::were_kept(cx)).then_some(FirstMinutes::Hello)) else { return };
        let live = self.live;
        let view = cx.new(|cx| Opening::left_at(at, live, cx));
        self.hold(view, window, cx);
    }

    fn hold(&mut self, view: Entity<Opening>, window: &mut Window, cx: &mut Context<Self>) {
        let asks = cx.subscribe_in(&view, window, |this, _, asks: &Asks, window, cx| match asks {
            Asks::TryAgain => this.begin(window, cx),
            Asks::StartFresh => this.start_fresh(window, cx),
            Asks::Reinstall => this.reinstall(window, cx),
            // (The app takes over as soon as there is one.)
            Asks::Start | Asks::Over => {}
        });
        self.opening = Some((view, asks));
        cx.notify();
    }

    /// Says there how this computer's Kuvo is doing; to whoever has used the app only where there's
    /// something to say.
    fn tell(&mut self, here: opening::Here, window: &mut Window, cx: &mut Context<Self>) {
        if self.again {
            return;
        }
        if self.opening.is_none() && matches!(here, opening::Here::Says(_)) {
            let live = self.live;
            let view = cx.new(|cx| Opening::new(opening::Step::Screen, live, cx));
            self.hold(view, window, cx);
        }
        if let Some((view, _)) = &self.opening {
            view.update(cx, |opening, cx| opening.follow(here, cx));
        }
    }

    fn tell_move(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(moving) = self.moving.clone() {
            self.tell(opening::Here::Says(Screen::Moving(moving)), window, cx);
        }
    }

    pub fn opening(&self) -> Option<&Entity<Opening>> {
        self.opening.as_ref().map(|(view, _)| view)
    }

    pub fn stage(&self) -> &Stage {
        &self.stage
    }

    /// The app, once it's open.
    pub fn home(&self) -> Option<&Entity<Home>> {
        match &self.stage {
            Stage::Open(home) => Some(home),
            _ => None,
        }
    }

    /// From the start (as the app opens, and Try Again): asks the installer, runs what it names.
    pub fn begin(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.stage, Stage::Open(_)) {
            return;
        }
        self.stage = Stage::Asking;
        // (Of a move tried again only where it stood is forgotten: the box may have finished it.)
        if let Some(moving) = &mut self.moving {
            *moving = Moving::default();
        }
        self.left = None;
        self.fresh = None;
        self.setting_up = false;
        self.waited = Duration::ZERO;
        cx.notify();
        self.ask(window, cx);
    }

    /// The app gives way to the installer, asked again from the start (this computer's last setup
    /// was wiped from it).
    pub fn ask_again(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.stage = Stage::Asking;
        self._home = None;
        self.moving = None;
        self.wants_focus = true;
        self.begin(window, cx);
    }

    /// Reinstall Kuvo: the installer sets it up anew, its steps those of a first setup.
    fn reinstall(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.stage, Stage::ReinstallOffered) {
            self.make(Installer::reinstall, window, cx);
        }
    }

    /// Start Fresh, once it was asked: a new Kuvo, its steps those of a first setup.
    fn start_fresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.offers_fresh().is_none() {
            return;
        }
        self.fresh = None;
        self.moving = None;
        self.make(Installer::start_fresh, window, cx);
    }

    /// What the box asks before starting fresh, where it's offered beside Try Again.
    pub fn offers_fresh(&self) -> Option<&StartFresh> {
        self.fresh.as_ref().filter(|_| matches!(self.stage, Stage::Stopped { download: None, .. }))
    }

    /// Sets this computer up without looking at what's on it first, as was chosen.
    fn make(&mut self, how: fn(&Installer, &mut dyn FnMut(Progress)) -> Outcome, window: &mut Window, cx: &mut Context<Self>) {
        let Ok(installer) = self.opens.installer.clone() else { return };
        self.stage = Stage::SettingUp { verb: Verb::New };
        self.tell(opening::Here::SettingUp, window, cx);
        cx.notify();
        self.run(move |on| how(&installer, on), window, cx);
    }

    /// Asks the installer what this computer holds and runs what it names, what's said left as it is
    /// until it says.
    fn ask(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.opens.installer.clone() {
            Ok(installer) => self.run(move |on| installer.set_up(on), window, cx),
            // A build that installs nothing only attaches, and says so where there's nothing to
            // attach to.
            Err(OnlyAttaches(why)) => self.attach(None, None, Some(why.into()), None, window, cx),
        }
    }

    /// Runs the installer, hearing each step as it's said, then how it ended.
    fn run(&mut self, how: impl FnOnce(&mut dyn FnMut(Progress)) -> Outcome + Send + 'static, window: &mut Window, cx: &mut Context<Self>) {
        let (said, heard) = async_channel::unbounded();
        let work = cx.background_spawn(async move { how(&mut |progress| drop(said.send_blocking(progress))) });
        self._work = Some(cx.spawn_in(window, async move |this, cx| {
            // (The steps' sender goes with the work.)
            while let Ok(progress) = heard.recv().await {
                if this.update_in(cx, |this, window, cx| this.progress(progress, window, cx)).is_err() {
                    return;
                }
            }
            let outcome = work.await;
            this.update_in(cx, |this, window, cx| this.ended(outcome, window, cx)).ok();
        }));
    }

    /// What the installer is doing now.
    pub fn progress(&mut self, progress: Progress, window: &mut Window, cx: &mut Context<Self>) {
        match progress {
            Progress::Asking => {}
            Progress::Running { verb, verdict, moved } => {
                self.stage = Stage::SettingUp { verb };
                // A computer whose Kuvo is here and only needs starting again stays quiet: nothing is
                // being set up for whoever sees it.
                let here = matches!(verdict.as_deref(), Some("ours" | "machine"));
                self.moving = (!here && verb == Verb::Move).then(|| Moving::listing(&moved));
                match &self.moving {
                    Some(_) => self.tell_move(window, cx),
                    None if !here => self.tell(opening::Here::SettingUp, window, cx),
                    None => {}
                }
            }
            Progress::Step(step) => match &self.stage {
                Stage::SettingUp { .. } => {
                    if let Some(moving) = &mut self.moving {
                        moving.take(&step);
                        self.tell_move(window, cx);
                    }
                }
                Stage::Asking => {
                    self.setting_up = true;
                    self.tell(opening::Here::SettingUp, window, cx);
                }
                _ => {}
            },
        }
        cx.notify();
    }

    /// How the installer's run ended.
    fn ended(&mut self, outcome: Outcome, window: &mut Window, cx: &mut Context<Self>) {
        let said = outcome.message.clone().map(SharedString::from);
        self.fresh = outcome.start_fresh.clone();
        self.looks_fresh = outcome.end == End::Broken && outcome.ran.is_some();
        // What a move watched here didn't carry over, as the box says it now.
        if let Some(moving) = &mut self.moving {
            if moving.steps.is_empty() {
                moving.steps = Moving::listing(&outcome.moved).steps;
            }
            if !outcome.moved.dropped.is_empty() {
                moving.dropped = outcome.moved.dropped.iter().cloned().map(SharedString::from).collect();
            }
        }
        // (The box asked again as a move is tried again, and there's no move to run after all.)
        if !matches!(outcome.end, End::Waits | End::Stopped | End::Started | End::Broken) && !(outcome.end == End::Attach && outcome.verdict.as_deref() == Some("ours")) {
            self.moving = None;
        }
        match outcome.end {
            // This Mac's own Kuvo is here and kept running: it's up, or will be in a moment.
            End::Attach if outcome.verdict.as_deref() == Some("ours") => {
                // (A move watched from here, finished by the box's own run: said as done.)
                if let Some(moving) = &mut self.moving {
                    moving.finishing = true;
                    self.tell_move(window, cx);
                }
                self.stage = Stage::Starting;
                cx.notify();
                // (Known to be gone a while already where it's started again: it isn't waited for first.)
                let (first, then) = if self.again { (Duration::ZERO, STARTS_WITHIN) } else { (HERE_WITHIN, HERE_WITHIN) };
                self.await_box(first, then, window, cx);
            }
            // (Ended for the next one, which its keeper starts in a moment.)
            End::Attach if self.again && outcome.verdict.as_deref() == Some("machine") => {
                self.stage = Stage::Starting;
                cx.notify();
                self.await_box(STARTS_WITHIN, Duration::ZERO, window, cx);
            }
            // What's here is left as it is, and the box says so in words (a Mac with two setups):
            // said once its Kuvo answers, before the app opens.
            End::Attach => {
                self.left = said.clone().filter(|_| outcome.verdict.as_deref() == Some("two"));
                self.attach(None, said, None, None, window, cx)
            }
            End::OfferReinstall => {
                self.stage = Stage::ReinstallOffered;
                self.tell(opening::Here::Says(Screen::Wiped), window, cx);
                cx.notify();
            }
            End::Started => {
                match &mut self.moving {
                    Some(moving) if outcome.ran == Some(Verb::Move) => moving.finishing = true,
                    _ => self.moving = None,
                }
                self.tell_move(window, cx);
                self.stage = Stage::Starting;
                cx.notify();
                self.await_box(STARTS_WITHIN, STARTS_WITHIN, window, cx);
            }
            // Whatever stopped it, a box that answers here is still the user's to use (an earlier
            // build's that keeps running until it's moved; one whose update couldn't be checked).
            End::NotStarted => self.attach(Some("Kuvo is set up, but isn’t running.".into()), said, None, None, window, cx),
            // Something else holds this computer's Kuvo: a move the box still runs in a process of
            // its own (the app quit while it worked), said where it is; or its setup, begun by
            // another open of the app. Asked about again until it's done, for a while: past
            // that, said, with Try Again.
            End::Waits if self.waited < self.opens.waits_within => {
                match outcome.progress {
                    Some(step) => {
                        let mut moving = Moving::listing(&outcome.moved);
                        moving.take(&step);
                        self.moving = Some(moving);
                        self.stage = Stage::SettingUp { verb: Verb::Move };
                        self.tell_move(window, cx);
                    }
                    // (No move's step to say: that it's being set up, which claims no more than that.)
                    None => {
                        self.setting_up = true;
                        self.tell(opening::Here::SettingUp, window, cx);
                    }
                }
                self.waited += MOVE_ASKED_EVERY;
                cx.notify();
                self._work = Some(cx.spawn_in(window, async move |this, cx| {
                    cx.background_executor().timer(MOVE_ASKED_EVERY).await;
                    this.update_in(cx, |this, window, cx| this.ask(window, cx)).ok();
                }));
            }
            End::Waits => {
                let moving = outcome.progress.is_some() || matches!(self.stage, Stage::SettingUp { verb: Verb::Move });
                let line = if moving { "Your sessions are still moving in." } else { "Kuvo is still being set up." };
                self.stop(line.into(), said.unwrap_or_else(|| "It’s taking longer than expected, and goes on by itself. Try Again shows where it is.".into()), None, window, cx);
            }
            End::Stopped if outcome.ran == Some(Verb::Move) => {
                // Where it stopped, as the box says (else the step it was last at); and whether
                // it stopped where it only goes forward from, which trying again finishes.
                let stuck = outcome.verdict.as_deref() == Some("stuck");
                if let Some(moving) = &mut self.moving {
                    moving.stopped_at = outcome.moved.stopped_at.as_deref().and_then(|step| outcome.moved.place_of(step)).or(moving.at);
                    moving.finishing = false;
                }
                let line = if stuck { "The move couldn’t be finished." } else { "Your sessions couldn’t be moved." };
                self.attach(Some(line.into()), said, None, outcome.download, window, cx)
            }
            End::Stopped if outcome.ran == Some(Verb::Fresh) => self.attach(Some("Kuvo couldn’t start fresh.".into()), said, None, None, window, cx),
            End::Stopped => self.attach(Some("Kuvo couldn’t be set up.".into()), said, None, outcome.download, window, cx),
            // (An installer that broke while it moved them.)
            End::Broken if self.moving.is_some() => self.attach(Some("Your sessions couldn’t be moved.".into()), said, None, None, window, cx),
            End::Broken => self.attach(Some("Kuvo couldn’t be set up.".into()), said, None, None, window, cx),
        }
    }

    /// Reaches what's here, once. `line` and `message`: what stopped setting up, said where
    /// nothing answers; `note`: a second line.
    fn attach(&mut self, line: Option<SharedString>, message: Option<SharedString>, note: Option<SharedString>, download: Option<Download>, window: &mut Window, cx: &mut Context<Self>) {
        let attach = self.opens.attach.clone();
        let reached = cx.background_spawn(async move { attach() });
        self._work = Some(cx.spawn_in(window, async move |this, cx| {
            let reached = reached.await;
            this.update_in(cx, |this, window, cx| match reached {
                // (What stopped setting up here isn't passed over for another computer's
                // sessions: it's said, with Try Again.)
                Ok((boxes, _)) if line.is_some() && boxes.nearest().is_none() => this.stop_offering(line.unwrap_or_default(), message.unwrap_or_else(|| NOT_ANSWERING.into()), note, download, window, cx),
                // (An earlier build's Kuvo still answers while its move can't be made: it's used.)
                Ok((boxes, first)) if line.is_some() => {
                    this.moving = None;
                    this.open(boxes, first, window, cx)
                }
                Ok((boxes, first)) => this.reached(boxes, first, window, cx),
                Err(why) => this.stop_offering(line.unwrap_or_else(|| "Kuvo isn’t running.".into()), message.unwrap_or_else(|| why.into()), note, download, window, cx),
            })
            .ok();
        }));
    }

    /// Waits up to `first` for this computer's Kuvo to answer, asking again every half second; then
    /// has the installer start it, and waits up to `then`.
    fn await_box(&mut self, first: Duration, then: Duration, window: &mut Window, cx: &mut Context<Self>) {
        let attach = self.opens.attach.clone();
        let installer = self.opens.installer.clone().ok();
        let again = self.again;
        self._work = Some(cx.spawn_in(window, async move |this, cx| {
            let (mut waited, mut within) = (Duration::ZERO, first);
            let mut installer = installer;
            let mut refused = None;
            loop {
                let asked = attach.clone();
                let reached = cx.background_spawn(async move { asked() }).await;
                let here = reached.as_ref().is_ok_and(|(boxes, _)| boxes.nearest().is_some());
                if !here && waited >= within && let Some(recovery) = installer.take() {
                    let ran = cx.background_spawn(async move { recovery.run(Verb::New, &mut |_| {}) }).await;
                    refused = match ran {
                        // (That it's set up here already says nothing of why it doesn't answer.)
                        Ran::Answered { answer, .. } if answer.result.as_deref() == Some("refused") && answer.verdict.as_deref() == Some("machine") => None,
                        Ran::Answered { exit, answer } if exit != 0 => answer.message,
                        _ => None,
                    };
                    (waited, within) = (Duration::ZERO, then);
                    // (Asked for just now, and the box says why not: nothing's coming to wait for.)
                    if again && refused.is_some() {
                        waited = within;
                    }
                    continue;
                }
                if here || waited >= within {
                    let wait_more = Some("It may still be starting. Try again in a moment.".into());
                    this.update_in(cx, |this, window, cx| match reached {
                        Ok((boxes, first)) if here => this.reached(boxes, first, window, cx),
                        _ if again && let Some(why) = refused => this.stop(DIDNT_START.into(), why.into(), None, window, cx),
                        Ok(_) => this.didnt_start(NOT_ANSWERING.into(), wait_more, window, cx),
                        Err(why) => this.didnt_start(why.into(), wait_more, window, cx),
                    })
                    .ok();
                    return;
                }
                cx.background_executor().timer(ASKED_EVERY).await;
                waited += ASKED_EVERY;
            }
        }));
    }

    /// It didn't answer in time. Where that's one just moved that has never come up, the box offers to
    /// start fresh: it says so only now that this was waited for.
    fn didnt_start(&mut self, message: SharedString, note: Option<SharedString>, window: &mut Window, cx: &mut Context<Self>) {
        self.looks_fresh = !self.again;
        self.stop(DIDNT_START.into(), message, note, window, cx);
    }

    /// Asks the box whether it offers to start fresh, where how it stopped didn't say.
    fn look_for_fresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Ok(installer) = self.opens.installer.clone() else { return };
        let asked = cx.background_spawn(async move { installer.offers_fresh() });
        self._work = Some(cx.spawn_in(window, async move |this, cx| {
            let offer = asked.await;
            this.update_in(cx, |this, window, cx| {
                if matches!(this.stage, Stage::Stopped { .. }) && offer.is_some() {
                    this.fresh = offer;
                    this.tell_stopped(window, cx);
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    fn stop(&mut self, line: SharedString, message: SharedString, note: Option<SharedString>, window: &mut Window, cx: &mut Context<Self>) {
        self.stop_offering(line, message, note, None, window, cx);
    }

    fn stop_offering(&mut self, line: SharedString, message: SharedString, note: Option<SharedString>, download: Option<Download>, window: &mut Window, cx: &mut Context<Self>) {
        self.stage = Stage::Stopped { line, message, note, download };
        self.tell_stopped(window, cx);
        if std::mem::take(&mut self.looks_fresh) && self.fresh.is_none() {
            self.look_for_fresh(window, cx);
        }
        cx.notify();
    }

    fn tell_stopped(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Stage::Stopped { line, message, note, download } = self.stage.clone() else { return };
        let at = self.moving.as_ref().and_then(Moving::stopped);
        self.tell(opening::Here::Says(Screen::Stopped(Stopped { line, message, note, download, fresh: self.fresh.clone(), at })), window, cx);
    }

    /// Its Kuvo answers: the app opens, with what's to be said first over it (a move that's done
    /// here, or what the box left as it is).
    fn reached(&mut self, boxes: Boxes, first: BoxClient, window: &mut Window, cx: &mut Context<Self>) {
        if let (Ok(installer), Some(local)) = (&self.opens.installer, boxes.nearest()) {
            let release = installer.carried().release.clone();
            cx.background_spawn(async move { let _ = local.share_release(&release); }).detach();
        }
        let left = self.left.take().filter(|_| boxes.nearest().is_some());
        let moved = self.moving.take().filter(|moving| moving.finishing);
        if let Some(screen) = left.map(Screen::Left).or_else(|| moved.map(|moving| Screen::Moved { dropped: moving.dropped })) {
            self.tell(opening::Here::Says(screen), window, cx);
        }
        self.open(boxes, first, window, cx);
    }

    /// The app, in the window's place, the keyboard in its composer; under the first minutes where
    /// those are there, which go on in it.
    fn open(&mut self, boxes: Boxes, first: BoxClient, window: &mut Window, cx: &mut Context<Self>) {
        self._work = None;
        if self.again {
            cx.emit(Answers);
            return;
        }
        let live = self.live;
        let watched = boxes.nearest().and_then(|nearest| ThisKuvo::watch(self.opens.clone(), nearest, cx));
        let home = cx.new(|cx| Home::new(boxes, first, live, window, cx));
        if let Some(this_kuvo) = watched {
            home.update(cx, |home, cx| home.set_this_kuvo(this_kuvo, cx));
        }
        // This computer's last setup wiped from the app: its installer is asked again, and says
        // what it offers.
        self._home = Some(cx.subscribe_in(&home, window, |this: &mut Launch, _, event: &crate::home::HomeEvent, window, cx| match event {
            crate::home::HomeEvent::Reinstall => this.ask_again(window, cx),
        }));
        let taken = self.opening.take().is_some_and(|(view, _)| home.update(cx, |home, cx| home.take_opening(view, cx)));
        if !taken {
            let landing = home.read(cx).workspace().read(cx).landing().focus_handle(cx);
            window.focus(&landing, cx);
        }
        self.stage = Stage::Open(home);
        self.moving = None;
        cx.notify();
    }

    /// The move, as the box has said it.
    pub fn moving(&self) -> Option<&Moving> {
        self.moving.as_ref()
    }

    /// Why it stopped, in the box's words where it gave any.
    pub fn message(&self) -> Option<SharedString> {
        match &self.stage {
            Stage::Stopped { message, .. } => Some(message.clone()),
            _ => None,
        }
    }

    /// What the window's quiet middle says while it waits.
    pub fn waiting_words(&self) -> &'static str {
        if self.setting_up && matches!(self.stage, Stage::Asking) { SETTING_UP } else { "Starting…" }
    }
}

impl Focusable for Launch {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Launch {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Stage::Open(home) = &self.stage {
            return div().size_full().child(home.clone()).into_any_element();
        }
        let frame = div().id("launch").debug_selector(|| "launch".into()).relative().size_full();
        if let Some((opening, _)) = &self.opening {
            if self.live && !std::mem::replace(&mut self.is_open, true) {
                // (The app is open, whatever its computer's Kuvo is at: that's no reason to go back.)
                window.on_next_frame(|window, _| window.on_next_frame(|_, _| crate::reopen::is_open()));
            }
            return frame.child(opening.clone()).children(kuvo_ui::caption::resize_edges(window)).into_any_element();
        }
        if std::mem::take(&mut self.wants_focus) {
            window.focus(&self.focus, cx);
        }
        let words = kuvo_ui::LoadingLabel::new("launch-starting", self.waiting_words());
        frame
            .track_focus(&self.focus)
            .flex()
            .flex_col()
            .bg(cx.theme().colors.background)
            .text_ui(TypeSize::Small)
            .child(crate::chrome::plain_bar("launch-title-bar", title_bar::HEIGHT))
            .child(div().flex_1().flex().items_center().justify_center().pb(px(96.)).child(words))
            .children(kuvo_ui::caption::resize_edges(window))
            .into_any_element()
    }
}
