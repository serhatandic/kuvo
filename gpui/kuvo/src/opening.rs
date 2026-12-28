//! The app's first minutes: one view, from the window's first frame until the app has closed
//! around Chief. It opens inside his face and only ever moves back: to an example, which fills the
//! time Kuvo needs to set itself up; to the plans someone pays for; then into the app, where three
//! first jobs of their own wait. The screens only some people see (joining their computers, coming
//! from an earlier Kuvo Code, a Kuvo that didn't start) are drawn here too, by the same Chief.
//!
//! It decides nothing about the computer. Whoever opens the window says how its Kuvo is doing
//! ([`Here`]) and does what's asked for ([`Asks`]); the app that's made behind it takes it over as
//! it stands, in the middle of the example too. The example holds nobody up: what's ready can be
//! used at once, and nothing in it says how far setting up is.
//!
//! One clock tells all of it. What's drawn asks it how far it is ([`Time`]), and that's also how
//! this knows when it has to be drawn again: on the next frame only while something moves.

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, AppContext as _, Context, Div, Entity, EventEmitter, FocusHandle, Focusable, InteractiveElement as _, IntoElement, KeyDownEvent,
    MouseButton, ParentElement as _, Render, ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Task, Window, div,
    prelude::FluentBuilder as _, px,
};
use kuvo_box::BoxClient;
use kuvo_box::areas::Look;
use kuvo_box::bots::{FreeModel, FreeState};
use kuvo_ui::{
    ActiveTheme as _, Button, ButtonSize, Display, Icon, IconName, IconSize, StyledType as _, TypeSize,
    bot::State,
    small::spinner,
    stage::{Time, comes, ease_in_out, even_width, lerp, ramp, shows},
    theme::{TextSize, scaled},
};

use crate::bot_face::{self, Sight};
use crate::first_jobs::FirstJobs;
use crate::launch::HERE_IN_WORDS;
use crate::plan_list::{Pointed, PlanList, sign_ins::SignIns};
use crate::yours::FirstMinutes;

mod closing;
mod example;
pub(crate) mod lay;
pub(crate) mod plans;
mod screens;

use closing::Closing;
use example::{ANSWERED, BACK, BACK_IN, HI, Telling, WAKES};
use lay::Lay;
pub use screens::{Came, Screen, Stopped};
use screens::Screens;

/// Chief as he's drawn before his box has made him; from the moment the app closes around him he's
/// drawn as that one.
const CHIEF: &str = "opening:chief";

fn look() -> Look {
    Look { color: "indigo".into(), shape: "round".into(), face: "bright".into(), material: None }
}

/// How long he sleeps on at most while nobody knows what's on this computer: whoever had Kuvo
/// before is greeted as such.
const ASLEEP: Duration = Duration::from_millis(1500);
/// How long he takes to move back where the example is left before he has.
const MOVES_BACK: f32 = 0.7;
/// How long the plans wait for him then.
const AFTER_HIM: f32 = 0.35;
/// The way on says that it waits for the app only where it has to for this long.
const WAITS_FROM: f32 = 0.25;
/// How much longer than it asked for a frame may take before its time is left out.
const LATE: f32 = 0.1;
/// Long after everything has come. (What's told since a moment of its own is still exact then.)
pub(crate) const LONG: f32 = 1000.;

/// The time all of it goes by. It goes on only while it's drawn: a window that was hidden misses
/// nothing of it.
#[derive(Default)]
struct Clock {
    now: f64,
    last: Option<Instant>,
    /// In how many seconds it was to be drawn again (none: whenever something happens).
    due: Option<f32>,
}

impl Clock {
    fn tick(&mut self, now: Instant) {
        let past = self.last.replace(now).map_or(0., |last| now.saturating_duration_since(last).as_secs_f32());
        self.now += f64::from(past.min(self.due.map_or(f32::INFINITY, |due| due + LATE)));
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// He wakes, says hello, moves back and tells the example.
    Hello,
    Plans,
    /// One of those only some people see.
    Screen,
    /// The app closes around him.
    Closing,
}

/// How this computer's Kuvo is doing, as whoever opens the window says it.
#[derive(Clone)]
pub enum Here {
    /// What's on this computer is being looked at, or its Kuvo reached.
    Looking,
    SettingUp,
    /// This is to be said about it, in place of the example and the plans.
    Says(Screen),
    /// It answers.
    Up(BoxClient),
}

/// What it asks of whoever holds it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Asks {
    /// The way on: the app, as soon as it's there.
    Start,
    /// The app has taken its place.
    Over,
    /// Setting Kuvo up is tried again; done without what the earlier Kuvo Code left here; or done
    /// anew, after this computer's was wiped.
    TryAgain,
    StartFresh,
    Reinstall,
}

/// Where Chief is: the middle of his face, and how large he is.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Head {
    x: f32,
    y: f32,
    size: f32,
}

impl Head {
    /// `p` of the way there, evenly in how near he seems.
    fn to(self, there: Head, p: f32) -> Head {
        Head { x: lerp(self.x, there.x, p), y: lerp(self.y, there.y, p), size: self.size * (there.size / self.size).powf(p) }
    }
}

/// What Chief says over the plans: the sentence there now takes the place of the one before.
#[derive(Default)]
struct Said {
    before: SharedString,
    now: SharedString,
    since: f64,
}

/// The plans opened over the app for a computer: what's over them, and what's said while nothing
/// goes on there.
#[derive(Clone, Default)]
pub struct Told {
    /// None: as in the first minutes.
    pub title: Option<SharedString>,
    pub words: Option<SharedString>,
    /// A plan signed in to can have another account.
    pub adds: bool,
    /// Another computer than the window's own, by its key: what that one says of itself isn't for
    /// it.
    pub computer: Option<String>,
    /// The conversation there that goes on with the one signed in to.
    pub goes_on: Option<String>,
    /// Opened for this one account, by its key: something waits for it, and closing them before
    /// it's being signed in to calls that off.
    pub needs: Option<String>,
}

pub struct Opening {
    client: Option<BoxClient>,
    live: bool,
    clock: Clock,
    opened: Instant,
    step: Step,
    since: f64,
    /// The step before this one, and how far it was as this one began.
    before: Option<(Step, f32)>,
    /// Where he was then, and how long he takes from there.
    from: Option<(Head, f32)>,
    /// Nobody knows yet what's on this computer: he sleeps on.
    looking: bool,
    setting_up: bool,
    /// When Kuvo was set up, where that was seen.
    set_up: Option<f64>,
    /// Whoever opened it has used the app before: it comes back as it was, without the plans and
    /// without starting at Chief.
    knows_app: bool,
    /// Unless they chose to start anew.
    anew: bool,
    /// He says "Welcome back." in place of his hello.
    welcomes_back: bool,
    screens: Screens,
    answered: Option<(usize, f64)>,
    /// When the way on was pressed.
    starting: Option<f64>,
    /// What he asks first in the app, and who was signed in as that was last looked for.
    jobs: Option<Entity<FirstJobs>>,
    looked_with: Option<Vec<String>>,
    closing: Option<Closing>,
    /// Its plans were opened over the app, which is there behind them.
    over_app: bool,
    told: Told,
    /// Since when it just goes, and whether the app has its place.
    gone: Option<f64>,
    over: bool,
    lay: Lay,
    sign_ins: Entity<SignIns>,
    /// The plans to sign in with, and the card one of them asks in.
    list: Entity<PlanList>,
    /// How many plans were signed in to as last heard, once that's known.
    ready: Option<usize>,
    /// The same as they first were: his own words stay until another is.
    first_ready: Option<usize>,
    /// What he says at this step, and what he said last at the one before.
    said: Said,
    said_before: Said,
    announced: SharedString,
    answers: [FocusHandle; 2],
    asks_answer: bool,
    /// How it stands with a model that needs no account, as the box says it.
    free: Option<FreeModel>,
    /// Whether this computer can join others, once its box said; and whether that's being asked.
    can_join: Option<bool>,
    asks_to_join: bool,
    scroll: ScrollHandle,
    /// How tall the plans that come with a key are, as last drawn.
    keys_h: Rc<Cell<f32>>,
    /// The plans don't fit: their foot stays in view while they scroll.
    bar: bool,
    wants_focus: Option<FocusHandle>,
    _lost: Option<Subscription>,
    frame: bool,
    wake: Option<(Instant, Task<()>)>,
    _watch: [Subscription; 3],
}

impl EventEmitter<Asks> for Opening {}

impl Focusable for Opening {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.sign_ins.read(cx).focus().clone()
    }
}

impl Opening {
    pub fn new(step: Step, live: bool, cx: &mut Context<Self>) -> Self {
        let sign_ins = cx.new(|cx| SignIns::new(live, cx));
        Self::beside(sign_ins, step, live, cx)
    }

    /// The same, with the sign-ins that are under way already.
    pub fn beside(sign_ins: Entity<SignIns>, step: Step, live: bool, cx: &mut Context<Self>) -> Self {
        let list = cx.new(|cx| PlanList::new(sign_ins.clone(), cx));
        let watch = [
            cx.observe(&sign_ins, |this, _, cx| {
                this.tick(cx);
                this.follow_sign_ins(cx);
                cx.notify();
            }),
            cx.observe(&list, |_, _, cx| cx.notify()),
            cx.subscribe(&list, |this, _, _: &Pointed, cx| {
                this.tick(cx);
                this.tell_him(cx);
            }),
        ];
        let focus = sign_ins.read(cx).focus().clone();
        let mut opening = Self {
            client: None,
            live,
            clock: Clock::default(),
            opened: cx.background_executor().now(),
            step,
            since: 0.,
            before: None,
            from: None,
            looking: step == Step::Hello,
            setting_up: false,
            set_up: None,
            knows_app: false,
            anew: false,
            welcomes_back: false,
            screens: Screens::default(),
            answered: None,
            starting: None,
            jobs: None,
            looked_with: None,
            closing: None,
            over_app: false,
            told: Told::default(),
            gone: None,
            over: false,
            lay: Lay::of(1240., 820., 1.),
            sign_ins,
            list,
            ready: None,
            first_ready: None,
            said: Said::default(),
            said_before: Said::default(),
            announced: SharedString::default(),
            answers: [cx.focus_handle(), cx.focus_handle()],
            asks_answer: false,
            free: None,
            can_join: None,
            asks_to_join: false,
            scroll: ScrollHandle::new(),
            keys_h: Rc::default(),
            bar: false,
            wants_focus: Some(focus),
            _lost: None,
            frame: false,
            wake: None,
            _watch: watch,
        };
        opening.tell_him(cx);
        opening.follow_sign_ins(cx);
        opening
    }

    /// It goes on where the window was closed.
    pub fn left_at(at: FirstMinutes, live: bool, cx: &mut Context<Self>) -> Self {
        let step = match at {
            FirstMinutes::Hello => Step::Hello,
            FirstMinutes::Plans => Step::Plans,
            FirstMinutes::Join => Step::Screen,
        };
        let mut opening = Self::new(step, live, cx);
        if at == FirstMinutes::Join {
            opening.join_once_up(cx);
        }
        opening.keep_step(cx);
        opening
    }

    /// The plans, opened over the app: they're there at once, and give it back.
    pub fn over_app(sign_ins: Entity<SignIns>, live: bool, cx: &mut Context<Self>) -> Self {
        let mut opening = Self::beside(sign_ins, Step::Plans, live, cx);
        opening.over_app = true;
        opening
    }

    /// The same, told in words of its own.
    pub fn told(mut self, told: Told, cx: &mut Context<Self>) -> Self {
        if told.adds {
            self.list.update(cx, |list, _| list.adds_accounts());
        }
        self.list.update(cx, |list, _| list.goes_on(told.goes_on.clone()));
        self.told = told;
        self.said = Said::default();
        self.follow_sign_ins(cx);
        self
    }

    /// The computer it's for, by its key (none: the window's own).
    pub fn computer(&self) -> Option<&str> {
        self.told.computer.as_deref()
    }

    /// What's over the plans.
    pub fn title(&self) -> SharedString {
        self.told.title.clone().unwrap_or_else(|| plans::TITLE.into())
    }

    pub fn is_over_app(&self) -> bool {
        self.over_app
    }

    pub fn step(&self) -> Step {
        self.step
    }

    /// Whether whoever opened it has used the app before, and gets it back as it was.
    pub fn knows_app(&self) -> bool {
        self.knows_app
    }

    /// They have, as this device or its Kuvo knows: past the hello and the plans, but not past what's
    /// said to them now.
    pub fn they_know_app(&mut self, cx: &mut Context<Self>) {
        if self.anew || self.over_app || std::mem::replace(&mut self.knows_app, true) {
            return;
        }
        self.tick(cx);
        match self.step {
            Step::Hello | Step::Plans => self.start(cx),
            Step::Screen => self.follow_screen(cx),
            Step::Closing => {}
        }
    }

    /// Where it goes on if the window is closed now, kept on this device.
    fn keep_step(&self, cx: &mut Context<Self>) {
        let at = match self.step {
            _ if self.over_app || self.knows_app => return,
            Step::Hello => FirstMinutes::Hello,
            Step::Plans => FirstMinutes::Plans,
            Step::Screen if self.is_joining() => FirstMinutes::Join,
            Step::Screen | Step::Closing => return,
        };
        if crate::yours::now(cx).first_minutes != Some(at) {
            crate::yours::change(crate::yours::Change::FirstMinutes(at), cx);
        }
    }

    /// The sign-ins it goes by, which go on once it has closed.
    pub fn sign_ins(&self) -> &Entity<SignIns> {
        &self.sign_ins
    }

    /// The plans to sign in with, as they're listed here.
    pub fn list(&self) -> &Entity<PlanList> {
        &self.list
    }

    /// Whether the way on was pressed: the app takes its place as soon as it can.
    pub fn starting(&self) -> bool {
        self.starting.is_some()
    }

    /// How long this step has been told.
    pub fn t(&self) -> f32 {
        self.passed(self.since)
    }

    /// How this computer's Kuvo is doing now.
    pub fn follow(&mut self, here: Here, cx: &mut Context<Self>) {
        self.tick(cx);
        match here {
            Here::Looking => {}
            Here::SettingUp => {
                (self.looking, self.setting_up) = (false, true);
                self.follow_screen(cx);
            }
            Here::Says(screen) => self.say_screen(screen, cx),
            Here::Up(client) => {
                self.looking = false;
                if std::mem::take(&mut self.setting_up) {
                    self.set_up = Some(self.clock.now);
                }
                self.client = Some(client.clone());
                // (Nobody's asked for their plans again.)
                if !self.knows_app {
                    self.sign_ins.update(cx, |sign_ins, cx| sign_ins.set_up(client, cx));
                    self.look_for_jobs(cx);
                    self.see_whether_it_joins(cx);
                }
                self.screen_is_up(cx);
            }
        }
        cx.notify();
    }

    /// How it stands with a model that needs no account (none: that isn't for this computer now).
    pub fn set_free(&mut self, free: Option<FreeModel>, cx: &mut Context<Self>) {
        if self.free != free {
            let comes = free.as_ref().is_some_and(|free| free.state == FreeState::Coming);
            self.free = free;
            self.sign_ins.update(cx, |sign_ins, _| sign_ins.free_model_comes(comes));
            self.tick(cx);
            self.follow_sign_ins(cx);
            cx.notify();
        }
    }

    /// Asks the box for something whose outcome it says by itself.
    fn ask_box(&mut self, cx: &mut Context<Self>, ask: impl FnOnce(&BoxClient) + Send + 'static) {
        let Some(client) = self.client.clone() else { return };
        if self.live {
            cx.background_spawn(async move { ask(&client) }).detach();
        } else {
            ask(&client);
        }
    }

    // MARK: Time

    /// How long the moment `then` is ago. What's drawn and what's done about it go by this alone: to
    /// the last digit the same, or what one of them takes for over would never be over for the other.
    fn passed(&self, then: f64) -> f32 {
        (self.clock.now - then) as f32
    }

    /// `time` from the moment `then` on.
    fn since(&self, time: &Time, then: f64) -> Time {
        time.told(self.passed(then))
    }

    fn tick(&mut self, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        self.clock.tick(now);
        self.ends(cx);
        self.screen_goes_on(cx);
        if self.step != Step::Hello {
            return;
        }
        // (He doesn't wake before it's known whom he says hello to, or for long.)
        let sleeps = self.since + f64::from(WAKES - 0.02);
        if self.looking && self.clock.now > sleeps {
            if now.saturating_duration_since(self.opened) < ASLEEP {
                self.clock.now = sleeps;
            } else {
                self.looking = false;
            }
        }
        if self.welcomes_back {
            if self.t() >= BACK {
                self.go(Step::Screen, cx);
            }
        } else if self.answered.is_some_and(|(_, at)| self.passed(at) >= ANSWERED) {
            self.go(Step::Plans, cx);
        }
    }

    /// What time has brought, and what he does and looks at by now.
    fn goes_on(&mut self, cx: &mut Context<Self>) {
        self.tick(cx);
        self.tell_him(cx);
        if self.step == Step::Hello {
            if let Some(words) = example::said(self.t(), self.greets()) {
                self.announce(words.into());
            }
            // (The keyboard is at the question as soon as it's there.)
            if !self.asks_answer && self.t() >= example::ASKS {
                self.asks_answer = true;
                self.wants_focus = Some(self.answers[0].clone());
            }
        }
        cx.notify();
    }

    fn go(&mut self, step: Step, cx: &mut Context<Self>) {
        let (t, still) = (self.t(), cx.reduce_motion());
        let him = self.head(t, still);
        // (From his "Welcome back." he moves as he does in the example.)
        let back_in = if self.step == Step::Hello && self.welcomes_back && t >= BACK { BACK_IN } else { MOVES_BACK };
        self.from = (him.size > self.lay.head * 1.02).then_some((him, back_in));
        if self.step == Step::Screen {
            self.tell_those_who_came(false, cx);
        }
        self.before = Some((self.step, t));
        (self.step, self.since) = (step, self.clock.now);
        self.said_before = std::mem::take(&mut self.said);
        self.looking = false;
        self.list.update(cx, |list, _| list.leave());
        self.wants_focus = Some(self.focus_handle(cx));
        self.follow_screen(cx);
        self.tell_him(cx);
        self.follow_sign_ins(cx);
        self.keep_step(cx);
        cx.notify();
        // (What was said may be over by now: he said "Welcome back." meanwhile.)
        if step == Step::Screen && self.client.is_some() {
            self.screen_is_up(cx);
        }
    }

    /// Past the example, from wherever it is.
    pub fn skip(&mut self, cx: &mut Context<Self>) {
        self.tick(cx);
        if self.step == Step::Hello {
            self.go(if self.welcomes_back { Step::Screen } else { Step::Plans }, cx);
        }
    }

    /// What he says from near.
    fn greets(&self) -> &'static str {
        if self.welcomes_back { "Welcome back." } else { "Hi, I’m Chief." }
    }

    /// The example's question, answered.
    pub fn answer(&mut self, which: usize, cx: &mut Context<Self>) {
        self.tick(cx);
        if self.step != Step::Hello || self.answered.is_some() || self.t() < example::ASKS {
            return;
        }
        self.answered = Some((which, self.clock.now));
        self.tell_him(cx);
        cx.notify();
    }

    /// The way on: the app takes its place as soon as it's there.
    pub fn start(&mut self, cx: &mut Context<Self>) {
        if self.step == Step::Closing || self.starting() {
            return;
        }
        self.tick(cx);
        self.starting = Some(self.clock.now);
        cx.emit(Asks::Start);
        cx.notify();
    }

    /// Drawn again once something moves next: `next` seconds from the moment that's drawn, which
    /// isn't now where his face alone had it drawn again.
    fn again(&mut self, next: Option<f32>, window: &mut Window, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        let drawn = *self.clock.last.get_or_insert(now);
        let asleep = self.looking.then(|| (self.opened + ASLEEP).saturating_duration_since(drawn).as_secs_f32());
        let next = next.into_iter().chain(asleep).reduce(f32::min);
        self.clock.due = next;
        let Some(next) = next else {
            self.wake = None;
            return;
        };
        let due = drawn + Duration::from_secs_f32(next);
        if due <= now {
            self.wake = None;
            if !std::mem::replace(&mut self.frame, true) {
                let this = cx.entity().downgrade();
                window.on_next_frame(move |_, cx| {
                    this.update(cx, |this, cx| {
                        this.frame = false;
                        this.goes_on(cx);
                    })
                    .ok();
                });
            }
            return;
        }
        if self.wake.as_ref().is_some_and(|(at, _)| *at == due) {
            return;
        }
        let timer = cx.background_executor().timer(due - now);
        self.wake = Some((due, cx.spawn(async move |this, cx| {
            timer.await;
            this.update(cx, |this, cx| {
                this.wake = None;
                this.goes_on(cx);
            })
            .ok();
        })));
    }

    // MARK: Chief

    /// Where he is, `t` into this step.
    fn head(&self, t: f32, still: bool) -> Head {
        let lay = &self.lay;
        let rests = Head { x: lay.mid(), y: lay.head_y, size: lay.head };
        match (self.step, self.from) {
            _ if still => rests,
            (Step::Hello, _) => Head { x: lay.mid(), y: lay.h * 0.53, size: lay.near }.to(rests, ease_in_out(ramp(t, BACK, BACK_IN))),
            (_, Some((from, secs))) => from.to(rests, ease_in_out(ramp(t, 0., secs))),
            _ => rests,
        }
    }

    /// The same, noted while he's on his way.
    fn him(&self, time: &Time, still: bool) -> Head {
        if !still {
            match (self.step, self.from) {
                (Step::Hello, _) => time.moves(BACK, BACK + BACK_IN),
                (_, Some((_, secs))) => time.moves(0., secs),
                _ => {}
            }
        }
        self.head(time.t, still)
    }

    /// The state he's in, and what he looks at.
    fn tell_him(&self, cx: &mut Context<Self>) {
        let (t, still) = (self.t(), cx.reduce_motion());
        let state = match self.step {
            Step::Hello if self.answered.is_some() => State::Done,
            Step::Hello => example::state(t),
            Step::Plans => State::Idle,
            Step::Screen => self.screen_state(),
            // (He's the app's bot by now, whose box says how he is.)
            Step::Closing => return,
        };
        if self.step == Step::Screen {
            self.tell_those_who_came(true, cx);
        }
        let him = self.head(t, still);
        let sight = match self.step {
            Step::Hello if self.answered.is_none() => example::sight(&self.lay, t, [him.x, him.y], still),
            Step::Hello | Step::Closing => Sight::Free,
            Step::Plans => self.lit_tile(cx).map_or(Sight::Free, |tile| Sight::At([him.x, him.y], tile.middle())),
            Step::Screen => self.screen_sight([him.x, him.y], cx),
        };
        bot_face::tell(CHIEF, state, Duration::ZERO, false, cx);
        bot_face::look(CHIEF, &look().face, sight, cx);
    }

    fn chief(&self, him: Head, still: bool) -> AnyElement {
        // (From near, so both his eyes are in the window.)
        let large = self.lay.near / 1760.;
        let near = if still { 0. } else { ramp(him.size, 300. * large, 1400. * large) };
        let (bot, look, middle) = self.who();
        div()
            .absolute()
            .left(px(him.x + middle - self.lay.mid() - him.size / 2.))
            .top(px(him.y - him.size / 2.))
            .child(bot_face::bot_face_near(&bot, &look, px(him.size), near))
            .into_any_element()
    }

    // MARK: What's said

    /// The sign-ins said something new: his sentence, and his joy at one that came through.
    fn follow_sign_ins(&mut self, cx: &mut Context<Self>) {
        let ready = self.sign_ins.read(cx).ready();
        if let (Some(before), Some(now)) = (self.ready, ready)
            && now > before
            && self.step == Step::Plans
        {
            bot_face::tell(CHIEF, State::Done, Duration::ZERO, false, cx);
        }
        self.ready = ready.or(self.ready);
        self.first_ready = self.first_ready.or(ready);
        self.look_for_jobs(cx);
        self.see_whether_it_joins(cx);
        // (What one asks for is drawn beside the plans alone.)
        if self.step == Step::Plans && self.gone.is_none() {
            self.list.update(cx, |list, cx| list.follow_cards(cx));
        }
        if self.step == Step::Plans {
            let words: SharedString = self.says(cx).words.into();
            if self.said.now != words {
                let first = self.said.now.is_empty();
                self.announce(if first { format!("{} {words}", self.title()).into() } else { words.clone() });
                self.say(words, first);
            }
            self.tell_him(cx);
        }
    }

    /// His sentence from now on: the one before goes first, unless this is the first there.
    fn say(&mut self, words: SharedString, first: bool) {
        if first {
            self.said = Said { before: SharedString::default(), now: words, since: f64::NEG_INFINITY };
        } else if self.said.now != words {
            self.said.before = std::mem::replace(&mut self.said.now, words);
            self.said.since = self.clock.now;
        }
    }

    /// Said once to whoever hears the app rather than sees it.
    fn announce(&mut self, words: SharedString) {
        if self.announced != words {
            crate::accessibility::announce(&words);
            self.announced = words;
        }
    }

    // MARK: Drawing

    /// What's left of the step before as this one comes. (Of the example's three, those that turn
    /// into plans are theirs to draw.)
    fn goes(&mut self, time: &Time, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let stays = |time: &Time, secs: f32| Some((1. - time.ramp(0., secs)).min(0.999)).filter(|stay| *stay > 0.);
        match self.before {
            Some((Step::Hello, left_at)) => stays(time, 0.2).map(|stay| self.hello(&Time::at(left_at + time.t), stay, cx)),
            Some((Step::Plans, _)) => stays(time, 0.15).map(|stay| self.wall(&Time::at(LONG), stay, window, cx)),
            Some((Step::Screen, _)) => stays(time, 0.15).map(|stay| self.screen_left(stay, cx)),
            _ => None,
        }
        .unwrap_or_default()
    }

    fn hello(&mut self, time: &Time, stay: f32, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let this = cx.entity().downgrade();
        let asking = example::Asking {
            picked: self.answered.map(|(which, _)| which),
            focus: &self.answers,
            answer: Rc::new(move |which, _, _, cx| {
                this.update(cx, |this, cx| this.answer(which, cx)).ok();
            }),
        };
        let told = Telling { lay: &self.lay, time, still: cx.reduce_motion(), stay };
        example::turns(time);
        // (The keyboard's place, taken as the question shows; and the plans, a moment after its answer.)
        time.past(example::ASKS);
        if let Some((_, at)) = self.answered {
            self.since(time, at).past(ANSWERED);
        }
        example::draw(&told, &asking, cx)
    }

    /// What Kuvo itself is doing, only while it does, and that it's done.
    fn setup_line(&self, time: &Time, still: bool, cx: &App) -> Option<AnyElement> {
        let c = &cx.theme().colors;
        let there = match self.step {
            Step::Hello if still => 1.,
            Step::Hello => time.ramp(BACK + 0.8, 0.3),
            Step::Plans if self.bar => return None,
            // (Not over him while he's still near.)
            Step::Plans if self.from.is_some() && !still => time.ramp(AFTER_HIM + 0.2, 0.3),
            Step::Plans => 1.,
            // (What Kuvo does is what's said there.)
            Step::Screen => return None,
            Step::Closing => 1. - time.ramp(0., 0.2),
        };
        let words = |mark: AnyElement, words: String| {
            let line = div().debug_selector(|| "opening-setup".into()).w_full().h(px(24.)).flex().justify_center().items_center().gap(px(8.));
            line.text_ui(TypeSize::Small).text_color(c.text_muted).child(mark).child(words)
        };
        let y = self.lay.h - 46.;
        if self.setting_up {
            return shows(0., y, self.lay.w, there, words(spinner("opening-setup", IconSize::Nav, c.text_muted).into_any_element(), format!("Setting up Kuvo on {HERE_IN_WORDS}")));
        }
        let gone = self.since(time, self.set_up?).ramp(1.6, 0.4);
        shows(0., y, self.lay.w, there * (1. - gone), words(Icon::new(IconName::Check).size(IconSize::Nav).color(c.success).into_any_element(), format!("Kuvo is set up on {HERE_IN_WORDS}")))
    }

    /// The way past the example: from the first moment on, in his own ink while he fills the window.
    fn skip_button(&self, time: &Time, still: bool, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (stay, near, after) = match (self.step, self.before) {
            (Step::Hello, _) if still => (1., 0., 1.),
            (Step::Hello, _) => (1., time.ramp(0.15, 0.3) * (1. - time.ramp(BACK + 0.15, 0.2)), time.ramp(BACK + 0.45, 0.3)),
            (Step::Plans | Step::Screen, Some((Step::Hello, at))) => {
                let was_near = !still && at < BACK + 0.35;
                (1. - time.ramp(0., 0.15), f32::from(u8::from(was_near)), f32::from(u8::from(!was_near)))
            }
            _ => return None,
        };
        let ink = (near > after).then(|| cx.theme().colors.art.bot.eye);
        let button = Button::new("opening-skip", "Skip")
            .ghost()
            .size(ButtonSize::Medium)
            .when_some(ink, |button, ink| button.label_color(ink))
            .on_click(cx.listener(|this, _, _, cx| this.skip(cx)));
        shows(self.lay.w - 100., self.lay.h - 52., 76., near.max(after) * stay, div().w_full().h(px(32.)).flex().justify_end().items_center().child(button))
    }

    fn keys(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        if event.keystroke.modifiers.modified() {
            return;
        }
        let taken = match (self.step, key) {
            (_, "escape") if self.list.read(cx).has_card() => {
                self.list.update(cx, |list, cx| list.close_card(window, cx));
                true
            }
            (Step::Hello, "escape") => {
                self.skip(cx);
                true
            }
            (Step::Hello, "1" | "2") => {
                self.answer(if key == "1" { 0 } else { 1 }, cx);
                true
            }
            (Step::Plans, "enter") if !self.list.read(cx).has_card() && self.focus_handle(cx).is_focused(window) => {
                self.start(cx);
                true
            }
            (Step::Plans, "escape") if self.over_app => {
                self.start(cx);
                true
            }
            (Step::Screen, "enter") if self.focus_handle(cx).is_focused(window) => self.screen_key(key, cx),
            (Step::Screen, "escape") => self.screen_key(key, cx),
            (Step::Plans, "left" | "right" | "up" | "down") => {
                let across = self.lay.across();
                self.list.update(cx, |list, cx| list.walk(key, across, window, cx))
            }
            _ => false,
        };
        if taken {
            cx.stop_propagation();
        }
    }
}

/// A step's headline.
pub(crate) fn title(words: impl Into<SharedString>, lay: &Lay, cx: &App) -> Div {
    let line = div().w_full().text_display(Display::Headline).text_color(cx.theme().colors.text).text_center().child(words.into());
    if lay.small { line.text_size(scaled(px(24.))).line_height(scaled(px(30.))) } else { line }
}

/// Chief's words under it, in the middle of `room`.
pub(crate) fn under_title(words: impl Into<SharedString>, room: f32, lay: &Lay, cx: &App) -> Div {
    let (size, height) = if lay.small { (13., 19.) } else { (15., 23.) };
    let words = words.into();
    let wide = even_width(&words, px(size * lay.text), px(room), cx);
    let words = div().max_w(wide).text_center().child(words);
    div().w_full().flex().justify_center().text_size(scaled(px(size))).line_height(scaled(px(height))).text_color(cx.theme().colors.text_muted).child(words)
}

/// A thing on its way in: it comes up a little, unless nothing is to move.
pub(crate) fn puts(still: bool, at: (f32, f32), w: f32, p: f32, child: impl IntoElement) -> Option<AnyElement> {
    if still { shows(at.0, at.1, w, p, child) } else { comes(at.0, at.1, w, p, child) }
}

impl Render for Opening {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let size = window.viewport_size();
        self.lay = Lay::of(size.width.into(), size.height.into(), TextSize::of(cx).scale());
        let lists = self.list.update(cx, |list, _| list.takes_focus());
        if let Some(focus) = lists.or(self.wants_focus.take()) {
            window.focus(&focus, cx);
        }
        // (What had the keyboard went, a button pressed or a card's plan: no key would do anything
        // until the next click.)
        self._lost.get_or_insert_with(|| cx.on_focus_lost(window, |this, window, cx| {
            if this.step != Step::Closing && this.gone.is_none() {
                window.focus(&this.focus_handle(cx), cx);
            }
        }));
        let c = cx.theme().colors.clone();
        let still = cx.reduce_motion();
        let mut time = Time::at(self.t());
        if self.begin_closing(&time, cx) {
            time = Time::at(self.t());
        }
        let him = self.him(&time, still);
        let mut all: Vec<AnyElement> = Vec::new();
        match self.step {
            Step::Closing => all.extend(self.close(&time, window, cx)),
            Step::Hello => all.extend(self.hello(&time, 1., cx)),
            Step::Screen => {
                all.extend(self.goes(&time, window, cx));
                all.extend(self.screen(&time, cx));
            }
            Step::Plans => {
                all.extend(self.goes(&time, window, cx));
                let time = match self.from {
                    // (Over the app they come as one.)
                    _ if self.over_app => time.since(-LONG),
                    Some(_) if !still => time.since(AFTER_HIM),
                    _ => time.since(0.),
                };
                all.extend(self.wall(&time, 1., window, cx));
            }
        }
        // (He's in front of what comes from him.)
        all.push(self.chief(him, still));
        all.extend(self.setup_line(&time, still, cx));
        all.extend(self.skip_button(&time, still, cx));
        match (self.step, self.before) {
            (Step::Hello, _) if !still => all.extend(example::hello(&self.lay, self.greets(), &time, 1., cx)),
            (Step::Plans | Step::Screen, Some((Step::Hello, left_at))) if !still && left_at < BACK + 0.22 => {
                all.extend(example::hello(&self.lay, self.greets(), &Time::at(left_at), 1. - time.ramp(0., 0.15), cx));
            }
            _ => {}
        }
        let (ground, stays) = self.stays(&time);
        self.again(time.next(), window, cx);
        div()
            .id("opening")
            .debug_selector(|| "opening".into())
            // (The keyboard's place while it's at nothing in it: a screen reader says what he says.)
            .role(gpui::Role::Group)
            .aria_label(self.announced.clone())
            .track_focus(&self.focus_handle(cx))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if !kuvo_ui::tab_order::moves_focus(event, window, cx) {
                    this.keys(event, window, cx);
                }
            }))
            // (Only the keyboard goes from thing to thing: after a click Return is the way on, as it says.)
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| {
                if !this.is_typed_in(window, cx) && !this.list.read(cx).has_card() {
                    window.focus(&this.focus_handle(cx), cx);
                }
            }))
            .relative()
            .size_full()
            .overflow_hidden()
            .occlude()
            .when(self.step != Step::Closing, |d| d.bg(c.surface.opacity(ground)))
            .text_ui(TypeSize::Body)
            .text_color(c.text)
            .child(div().absolute().size_full().opacity(stays).children(all))
            // (Over the app its own title bar has the menu.)
            .child(div().absolute().top_0().left_0().w_full().child(crate::chrome::bar("opening-title-bar", crate::title_bar::HEIGHT, !self.over_app)))
    }
}
