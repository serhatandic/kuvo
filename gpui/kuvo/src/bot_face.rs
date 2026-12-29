//! Bots drawn live, wherever they appear: a sidebar row, a conversation's header, a group chat, the
//! Work Queue, the bot's page and its look picker.
//!
//! Each bot is one creature, kept here by the bot's id. It has a calm [`Motion`] for its small
//! copies and a lively one for its large ones ([`Manner`]), each made as a copy first needs it.
//! Every copy on screen steps its motion to the present and draws it at its own size. So a bot's
//! small copies move together, even one drawn later, and no two bots agree (the motion is seeded
//! by the id). Pointing at a bot's row, or reaching it with the keyboard, wakes its calm motion
//! ([`wakes`]).
//!
//! What a bot itself is doing is the box's (`bots.now.state`; the work of its sessions is the row's
//! words and mark to say, never the face's); a client only adds offline, when the bot's
//! computer can't be reached. A state the box says is handed here ([`tell`]) as it's heard: a
//! creature that's on screen then plays the change; one first drawn later starts settled in it,
//! so nothing replays as a list scrolls, the app starts or a client reconnects.
//!
//! What just happened to a bot its small copies act once, over that motion ([`Doing`]): it asks you
//! something, it's done, it fails again and again. The movements are the chat's
//! (`kuvo_ui::bot::Moment`), so one always means the same.
//!
//! Moving faces share one display callback per view. Resting faces wake on the earliest
//! gesture in that view. Reduce Motion shows a still pose without scheduling either.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{AnyElement, App, Context, Div, EntityId, FocusHandle, Global, HitboxBehavior, Hsla, InteractiveElement, IntoElement, ParentElement, Pixels, SharedString, Stateful, StatefulInteractiveElement, Styled, Task, Window, canvas, div, px};
use kuvo_box::areas::{Bot, BotNow, BotState, Look};
use kuvo_box::bot_words::{Mark, MarkKind, Row};
use kuvo_box::bots::Elsewhere;
use kuvo_ui::{ActiveTheme, DotSize, Icon, IconName, IconSize, StatusDot, StyledType, TextRole, menu::Tooltip, theme::{APCA_FAINT, APCA_MARK, Colors, ensure_minimum_contrast}};
use kuvo_ui::bot::{Actor, Attention, Expression, Gaze, Manner, Material, Moment, Motion, Movement, Pace, Pose, Shape, State, Wears, paint_bot, seed_of};
use crate::dots::Dot;

/// How a bot is drawn for what the box says of it.
pub fn state_of(now: &BotNow) -> State {
    match now.state {
        BotState::Idle => State::Idle,
        BotState::Working => State::Working,
        BotState::Thinking => State::Thinking,
        BotState::NeedsYou => State::NeedsYou,
        BotState::Blocked => State::Blocked,
        BotState::Done => State::Done,
        BotState::Asleep => State::Asleep,
    }
}

/// What the box says a bot is doing, and what its small copies act of that.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Doing {
    pub state: State,
    /// Done, after long work.
    pub long: bool,
    /// What needs you is your OK.
    pub asks_ok: bool,
    /// Its steps fail one after the other, or its model doesn't answer.
    pub failing: bool,
    /// Its turn began by itself, at a wake-up.
    pub waking: bool,
    /// An error stopped it, not a limit.
    pub erred: bool,
}

impl From<State> for Doing {
    fn from(state: State) -> Self {
        Self { state, long: false, asks_ok: false, failing: false, waking: false, erred: false }
    }
}

impl Doing {
    /// As its box says it, drawn in `state`.
    pub fn of(now: &BotNow, state: State) -> Self {
        Self {
            state,
            long: now.long_work,
            asks_ok: now.asks_ok,
            failing: now.failing && matches!(state, State::Working | State::Thinking),
            waking: now.waking && matches!(state, State::Working | State::Thinking),
            erred: state == State::Blocked && now.blocked_by.as_deref() != Some("limit"),
        }
    }

    /// What it does once as `was` became this.
    fn moment(self, was: Self) -> Option<Moment> {
        if was.state == State::Offline {
            return None;
        }
        match self.state {
            State::Done if was.state != State::Done => Some(if self.long { Moment::DoneAtLast } else { Moment::Done }),
            _ if self.failing && !was.failing => Some(Moment::Failed),
            _ if self.waking && !was.waking => Some(Moment::Wakes),
            _ => None,
        }
    }

    /// How it stands for as long as this holds, where that isn't its motion's own.
    fn stands(self) -> Option<Actor> {
        let mut actor = match self.state {
            State::NeedsYou => Actor::new(Movement::Ask, if self.asks_ok { Expression::Unsure } else { Expression::Curious }),
            State::Blocked if self.erred => Actor::new(Movement::Rest, Expression::Own),
            _ => return None,
        };
        actor.attend(self.erred.then_some(Attention::Worry));
        Some(actor)
    }
}

/// The status mark of the Bots list: at a row's end, and at the corner of a pinned face or one in the
/// narrow sidebar.
///
/// Which mark, and its words, are the box's (`mark` in `kuvo/bots`). One from before it said them
/// is marked by the same rule from the row's facts; Offline here is the app's own to say.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct SidebarMark(Mark);

impl SidebarMark {
    /// A bot of this box, `reached` or not.
    pub(crate) fn of(bot: &Bot, reached: bool) -> Option<Self> {
        if !reached {
            return Some(Self(Mark { kind: MarkKind::Offline, words: "Offline".into(), short: None }));
        }
        Self::said(bot.mark.as_ref(), bot.row())
    }

    /// One on another of your computers.
    pub(crate) fn elsewhere(listed: &Elsewhere) -> Option<Self> {
        Self::said(listed.mark.as_ref(), listed.row())
    }

    /// A group chat, `reached` or not: the same marks as a bot's.
    pub(crate) fn chat(mark: Option<Mark>, reached: bool) -> Option<Self> {
        if !reached {
            return Some(Self(Mark { kind: MarkKind::Offline, words: "Offline".into(), short: None }));
        }
        mark.filter(|mark| mark.kind != MarkKind::Other).map(Self)
    }

    // COMPAT(2027-03-11): a box from before `mark` leaves it out. Goes with the app's other old-box fallbacks.
    fn said(mark: Option<&Mark>, row: Row<'_>) -> Option<Self> {
        mark.cloned().or_else(|| row.mark()).filter(|mark| mark.kind != MarkKind::Other).map(Self)
    }

    /// It can't be heard now.
    pub(crate) fn is_offline(&self) -> bool {
        self.0.kind == MarkKind::Offline
    }

    pub(crate) fn tooltip(&self, name: &str) -> String {
        format!("{name} · {}", self.words())
    }

    /// Its name, for tests: "at-work".
    pub(crate) fn slug(&self) -> &'static str {
        match self.0.kind {
            MarkKind::NeedsYou => "needs-you",
            MarkKind::Unread => "unread",
            MarkKind::AtWork => "at-work",
            MarkKind::Wake => "wake",
            MarkKind::Blocked => "blocked",
            MarkKind::Waits => "waits",
            MarkKind::Offline => "offline",
            MarkKind::ChangeWaiting => "change-waiting",
            MarkKind::ChangeRefused => "change-refused",
            MarkKind::Other => "other",
        }
    }

    /// What it means, in a few words: what its mark says on hover beside the bot's name.
    pub(crate) fn words(&self) -> &str {
        &self.0.words
    }

    pub(crate) fn detail_color(&self, colors: &Colors) -> Hsla {
        match self.0.kind {
            MarkKind::Blocked | MarkKind::ChangeRefused => colors.warning_text,
            // (Its dot is amber; its words stand out in the text's own colour.)
            MarkKind::NeedsYou => colors.text,
            MarkKind::Offline => colors.text_faint,
            _ => colors.text_muted,
        }
    }

    /// Small status mark aligned in the trailing column on the right of a full sidebar row; it
    /// says what it means on hover (the row already names the bot). `id` is the bot's.
    pub(crate) fn trailing(&self, id: &str, colors: &Colors, row_bg: Option<Hsla>, cx: &App) -> AnyElement {
        let words = self.words().to_owned();
        let mark = div()
            .id(SharedString::from(format!("bot-{id}-mark")))
            .debug_selector(|| format!("bot-{id}-{}", self.slug()))
            .flex_none()
            .tooltip(move |_, cx| Tooltip::new(words.clone()).build(cx))
            .child(self.trailing_mark(colors, row_bg, cx));
        crate::shot_points::capture(format!("bot-{id}-mark"), div().flex_none().child(mark)).into_any_element()
    }

    /// At a face's lower right corner, pinned or in the narrow sidebar: the same mark, without the
    /// time a wake says in a row (its tooltip has it).
    pub(crate) fn corner(&self, behind: Option<Hsla>, colors: &Colors, cx: &App) -> AnyElement {
        match self.0.kind {
            MarkKind::Wake => Self(Mark { short: None, ..self.0.clone() }).trailing_mark(colors, behind, cx),
            _ => self.trailing_mark(colors, behind, cx),
        }
    }

    fn trailing_mark(&self, colors: &Colors, row_bg: Option<Hsla>, cx: &App) -> AnyElement {
        let on_row = |fg: Hsla, min: f32| match row_bg {
            Some(bg) => ensure_minimum_contrast(fg, bg, min),
            None => fg,
        };
        match self.0.kind {
            MarkKind::NeedsYou => div()
                .debug_selector(|| "bot-avatar-needs-you".into())
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .w(px(16.))
                .child(row_bg.map_or_else(|| Dot::NeedsYou.row(cx), |bg| Dot::NeedsYou.row_on(bg, cx)))
                .into_any_element(),
            MarkKind::Unread => div()
                .debug_selector(|| "bot-avatar-unread".into())
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .w(px(16.))
                .child(row_bg.map_or_else(|| Dot::New.row(cx), |bg| Dot::New.row_on(bg, cx)))
                .into_any_element(),
            MarkKind::AtWork => div()
                .debug_selector(|| "bot-avatar-at-work".into())
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .w(px(16.))
                .child(row_bg.map_or_else(|| Dot::AtWork.row(cx), |bg| Dot::AtWork.row_on(bg, cx)))
                .into_any_element(),
            MarkKind::Wake => div()
                .debug_selector(|| "bot-avatar-wake".into())
                .flex_none()
                .flex()
                .items_center()
                .gap(px(3.))
                .text_role(TextRole::Meta)
                .text_color(on_row(colors.text_faint, APCA_FAINT))
                .child(Icon::new(IconName::Clock).size(IconSize::XSmall).color(on_row(colors.icon, APCA_FAINT)))
                .children(self.0.short.clone())
                .into_any_element(),
            MarkKind::Blocked => div()
                .debug_selector(|| "bot-avatar-blocked".into())
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .w(px(16.))
                .child(Icon::new(IconName::Warning).size(IconSize::Nav).color(on_row(colors.warning, APCA_MARK)))
                .into_any_element(),
            MarkKind::Waits => div()
                .debug_selector(|| "bot-avatar-waits".into())
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .w(px(16.))
                .child(StatusDot::new(on_row(colors.text_faint, APCA_MARK)).size(DotSize::Large).hollow())
                .into_any_element(),
            MarkKind::Offline => div()
                .debug_selector(|| "bot-avatar-offline".into())
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .w(px(16.))
                .child(StatusDot::new(on_row(colors.text_faint, APCA_MARK)).size(DotSize::Large).hollow())
                .into_any_element(),
            MarkKind::ChangeWaiting => div()
                .debug_selector(|| "bot-avatar-change-waiting".into())
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .w(px(16.))
                .child(Icon::new(IconName::Clock).size(IconSize::XSmall).color(on_row(colors.icon, APCA_FAINT)))
                .into_any_element(),
            MarkKind::ChangeRefused => div()
                .debug_selector(|| "bot-avatar-change-refused".into())
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .w(px(16.))
                .child(Icon::new(IconName::Warning).size(IconSize::Nav).color(on_row(colors.warning, APCA_MARK)))
                .into_any_element(),
            // (Never kept: `said` leaves out a mark this app doesn't know.)
            MarkKind::Other => div().into_any_element(),
        }
    }
}

/// Untouched bot face for a Bots sidebar row, with tooltip and selector (never overlays a badge).
pub(crate) fn sidebar_avatar(id: &str, name: &str, face: AnyElement, mark: Option<&SidebarMark>) -> AnyElement {
    let tooltip = mark.map_or_else(|| name.to_owned(), |mark| mark.tooltip(name));
    let selector = format!("bot-{id}-avatar");
    div().id(SharedString::from(selector.clone())).debug_selector(move || selector)
        .flex_none()
        .tooltip(move |_, cx| Tooltip::new(tooltip.clone()).build(cx))
        .child(face).into_any_element()
}

/// What a bot up close looks at.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Sight {
    /// What its state has it look at.
    #[default]
    Free,
    /// From where it stands at a place, both in points on the window.
    At([f32; 2], [f32; 2]),
    /// This way, in radii of its body.
    Along([f32; 2]),
}

/// One of a bot's motions and any read acknowledgement waiting for its reaction to finish.
struct Living {
    motion: Motion,
    gaze: Gaze,
    /// How long it has moved (s): what fur and light stir with. It stands while the bot rests, so
    /// neither jumps when it moves again.
    clock: f32,
    last: Option<Instant>,
    /// Only a read acknowledgement may wait for a reaction, never new work or a question.
    pending: Option<State>,
    /// What a small copy acts over its motion.
    over: Option<Over>,
}

/// What a small copy acts over its motion: once, or for as long as it stands so.
struct Over {
    actor: Actor,
    stands: bool,
    /// How far it's shown instead of the motion (0 to 1).
    shown: f32,
}

impl Over {
    /// How long it takes to come, and to go (s).
    const COMES: f32 = 0.15;
    const GOES: f32 = 0.25;
    /// How many pictures a second it has.
    const PICTURES: f32 = 30.;

    /// Whether it's there until something else happens.
    fn stays(&self) -> bool {
        self.stands || self.actor.doing().0.is_some()
    }

    fn step(&mut self, dt: f32) {
        self.actor.step(dt);
        self.shown = (self.shown + if self.stays() { dt / Self::COMES } else { -dt / Self::GOES }).clamp(0., 1.);
    }

    fn wait(&self, behind: bool) -> f32 {
        let wait = if self.stays() && self.shown == 1. { self.actor.wait().unwrap_or(f32::INFINITY) } else { 0. };
        if behind && wait > 0. { f32::INFINITY } else { wait.max(1. / Self::PICTURES) }
    }
}

impl Living {
    /// Stepped to `now`, by all the time that passed (a long sleep settles it).
    fn catch_up(&mut self, now: Instant, reduced: bool) {
        if self.last == Some(now) && self.motion.reduced() == reduced {
            return;
        }
        let dt = self.last.map_or(0., |last| now.saturating_duration_since(last).as_secs_f32());
        self.last = Some(now);
        if !reduced {
            self.clock += dt.min(0.1);
        }
        self.motion.set_reduced(reduced);
        self.motion.step(dt);
        if reduced { self.gaze.settle() } else { self.gaze.step(dt) }
        if let Some(over) = &mut self.over {
            over.step(dt);
            if over.shown == 0. || reduced && !over.stands {
                self.over = None;
            }
        }
        let dwell = self.motion.reaction();
        if self.pending.is_some() && (reduced || self.motion.since() >= dwell) {
            let state = self.pending.take().unwrap_or(State::Idle);
            if let Some(over) = &mut self.over {
                over.stands = false;
            }
            // Drawn as the celebration ended: the change plays. Not drawn then (no copy was on
            // screen), it's settled into, so nothing replays when one next is.
            if self.motion.since() - dwell < 0.25 { self.motion.set_state(state) } else { self.motion.settle(state) }
        }
    }

    /// Acts what becomes of `was`, if it's a small copy: what stands is what it stands so for.
    fn act(&mut self, was: Doing, told: Told, now: Instant) {
        let doing = told.doing;
        if self.motion.manner() == Manner::Lively {
            return;
        }
        // (Done a while ago, and heard only now: that's no news to act.)
        let late = doing.state == State::Done && told.held(now) > LATE;
        let moment = doing.moment(was).filter(|_| !late && !self.motion.reduced());
        match (doing.stands(), moment, &mut self.over) {
            (Some(actor), _, over) => {
                let shown = over.as_ref().map_or(0., |over| over.shown);
                *over = Some(Over { actor, stands: true, shown });
            }
            (None, Some(moment), over) => {
                let mut actor = Actor::new(Movement::Rest, Expression::Own);
                actor.play(moment);
                let shown = over.as_ref().map_or(0., |over| over.shown);
                *over = Some(Over { actor, stands: false, shown });
            }
            (None, None, Some(over)) => over.stands = false,
            (None, None, None) => {}
        }
    }

    /// As one first drawn now is: standing as it does, what it did behind it.
    fn stand(&mut self, doing: Doing) {
        self.over = doing.stands().filter(|_| self.motion.manner() == Manner::Calm).map(|mut actor| {
            actor.step(60.);
            Over { actor, stands: true, shown: 1. }
        });
    }

    fn apply(&mut self, was: Option<Doing>, told: Told, now: Instant) {
        let state = told.doing.state;
        // Back from offline (a reconnect, a computer reached again): settled in its state, never a
        // replay of what it did meanwhile.
        if self.motion.state == State::Offline && state != State::Offline {
            self.pending = None;
            self.motion.settle(state);
            self.motion.held_for(told.held(now));
            self.stand(told.doing);
            return;
        }
        // (An error seen at once: it still looks worried long enough to be noticed.)
        if matches!(state, State::Idle | State::Asleep) && was.is_some_and(|was| was.erred) && !self.motion.reduced() && self.motion.since() < self.motion.reaction() {
            self.pending = Some(state);
            return;
        }
        if let Some(was) = was {
            self.act(was, told, now);
        }
        if self.motion.state == state {
            return;
        }
        // (Nobody sees the motion behind what's acted: it's there already as that goes.)
        if self.over.as_ref().is_some_and(|over| over.shown == 1.) {
            self.pending = None;
            self.motion.settle(state);
            self.motion.begins();
            return;
        }
        if matches!(state, State::Idle | State::Asleep) && !self.motion.reduced() && self.motion.since() < self.motion.reaction() {
            self.pending = Some(state);
            return;
        }
        self.pending = None;
        self.motion.set_state(state);
    }

    fn look(&mut self, sight: Sight) {
        match sight {
            Sight::Free => self.gaze.at(None),
            Sight::At(from, at) => self.gaze.at(Some((from, at))),
            Sight::Along(way) => self.gaze.along(way),
        }
        if self.motion.reduced() {
            self.gaze.settle();
        }
    }

    fn pose(&self, size: f32) -> Pose {
        let pose = self.gaze.over(self.motion.pose(size));
        match &self.over {
            Some(over) if self.motion.reduced() => over.actor.picture(),
            Some(over) => pose.toward(&over.actor.pose(), over.shown * over.shown * (3. - 2. * over.shown)),
            None => pose,
        }
    }

    /// When a copy at `size` next needs a frame, in seconds (0 now, infinite never). `behind`: its
    /// window is behind another, where one with nothing to do ends what it's at and then stands.
    fn wait(&self, size: f32, behind: bool) -> f32 {
        if !self.gaze.rests() {
            return 0.;
        }
        if let Some(over) = self.over.as_ref().filter(|_| !self.motion.reduced()) {
            return over.wait(behind);
        }
        let wait = self.motion.next_frame_in(size);
        let wait = if behind && matches!(self.motion.state, State::Idle | State::Done) && self.motion.rests(size) { f32::INFINITY } else { wait };
        match self.pending {
            Some(_) => wait.min((self.motion.reaction() - self.motion.since()).max(0.)),
            None => wait,
        }
    }
}

/// What a bot was last said to be doing, and for how long.
#[derive(Clone, Copy)]
struct Told {
    doing: Doing,
    /// How long it had been that way as it was told, and when that was.
    held: Duration,
    at: Instant,
}

impl Told {
    fn held(&self, now: Instant) -> f32 {
        (self.held + now.saturating_duration_since(self.at)).as_secs_f32()
    }
}

/// One bot: its motion in each manner its copies have needed so far.
struct Creature {
    seed: u64,
    /// The saved face it moves with (its temperament).
    face: String,
    calm: Option<Living>,
    lively: Option<Living>,
    /// What its large copies look at.
    sight: Sight,
    /// Its row is pointed at, or has the keyboard's focus.
    pointed: bool,
    /// The views that drew it lately, told when its state changes.
    viewers: HashSet<EntityId>,
    /// When it came: a copy drawn at once shows it coming.
    came: Option<Instant>,
}

impl Creature {
    fn new(id: &str, face: &str) -> Self {
        Creature { seed: seed_of(id), face: face.to_owned(), calm: None, lively: None, sight: Sight::Free, pointed: false, viewers: HashSet::new(), came: None }
    }

    fn livings(&mut self) -> impl Iterator<Item = &mut Living> {
        self.calm.iter_mut().chain(self.lively.iter_mut())
    }

    /// Its motion in `manner`, stepped to `now`: one no copy needed before starts settled in what
    /// the bot was `told` to be doing.
    fn living(&mut self, manner: Manner, told: Told, now: Instant, reduced: bool) -> &mut Living {
        let slot = match manner {
            Manner::Calm => &mut self.calm,
            Manner::Lively => &mut self.lively,
        };
        let living = slot.get_or_insert_with(|| {
            let mut motion = Motion::settled_in(self.seed, &self.face, told.doing.state, manner);
            motion.held_for(told.held(now));
            motion.point(self.pointed);
            let mut living = Living { motion, gaze: Gaze::default(), clock: 0., last: None, pending: None, over: None };
            living.stand(told.doing);
            if manner == Manner::Calm && !reduced && living.over.is_none() && self.came.is_some_and(|came| now < came + SOON) {
                let mut actor = Actor::new(Movement::Rest, Expression::Own);
                actor.play(Moment::Arrives);
                living.over = Some(Over { actor, stands: false, shown: 1. });
            }
            if manner == Manner::Lively {
                living.look(self.sight);
                living.gaze.settle();
            }
            living
        });
        living.catch_up(now, reduced);
        living
    }

    /// Something to look at that it hasn't seen yet wakes it.
    fn look(&mut self, sight: Sight) -> bool {
        if self.sight == sight {
            return false;
        }
        self.sight = sight;
        if let Some(living) = &mut self.lively {
            living.look(sight);
            if sight != Sight::Free {
                living.motion.stir();
            }
        }
        true
    }

    fn set_face(&mut self, face: &str) {
        if self.face != face {
            self.face = face.to_owned();
            self.livings().for_each(|living| living.motion.set_face(face));
        }
    }

    fn point(&mut self, on: bool) {
        self.pointed = on;
        self.livings().for_each(|living| living.motion.point(on));
    }

    /// The motion drawn last: the state on screen is the one it's in.
    fn drawn(&self) -> Option<&Living> {
        self.calm.iter().chain(&self.lively).max_by_key(|living| living.last)
    }
}

/// The Computers list's subtitles for sleeping and waking bots, shared by
/// their rows, pages and the @ picker just like their faces.
pub(crate) type SandboxBots = Rc<HashMap<String, kuvo_box::plans::RentalBotStatus>>;

pub(crate) fn sandbox_words(id: &str, cx: &App) -> Option<String> {
    cx.try_global::<BotFaces>()?.0.borrow().sandboxes.get(id).map(|status| status.words.clone())
}

/// Every bot's creature, the states told, and each view's frame and timer: kept as a global,
/// reached through [`faces`] (a shared cell, so drawing a face notifies no global's observers).
#[derive(Default)]
pub struct Faces {
    creatures: HashMap<String, Rc<RefCell<Creature>>>,
    told: HashMap<String, Told>,
    /// The keyboard focus of rows that wake their bots, by the row.
    focus: HashMap<String, FocusHandle>,
    pub(crate) sandboxes: SandboxBots,
    /// Views already scheduled on the display's next frame.
    asked: HashSet<EntityId>,
    /// One timer per view, for its copies' next event: when it's due, and the timer.
    timers: HashMap<EntityId, (Instant, Task<()>)>,
    /// Frames drawn for bots and timers that woke, counted for the cost's measure and the tests.
    pub frames: u64,
    pub wakes: u64,
}

struct BotFaces(Rc<RefCell<Faces>>);

impl Global for BotFaces {}

/// The app's bots' faces.
pub fn faces(cx: &mut App) -> Rc<RefCell<Faces>> {
    if !cx.has_global::<BotFaces>() {
        cx.set_global(BotFaces(Rc::default()));
    }
    cx.global::<BotFaces>().0.clone()
}

impl Faces {
    /// The state a bot is drawn in now: including a reaction still playing.
    pub fn shown(&self, id: &str) -> Option<State> {
        let drawn = self.creatures.get(id).and_then(|creature| creature.borrow().drawn().map(|living| living.motion.state));
        drawn.or_else(|| self.told.get(id).map(|told| told.doing.state))
    }

    /// Whether any view waits on a frame or a timer for its bots.
    pub fn scheduled(&self) -> bool {
        !self.asked.is_empty() || !self.timers.is_empty()
    }
}

/// What was done longer ago than this (s) isn't acted any more.
const LATE: f32 = 10.;
/// A new bot's face shows it coming where it's drawn within this long.
const SOON: Duration = Duration::from_secs(1);

/// A bot is new here.
pub fn arrives(id: &str, face: &str, cx: &mut App) {
    let now = cx.background_executor().now();
    faces(cx).borrow_mut().creatures.entry(id.to_owned()).or_insert_with(|| Rc::new(RefCell::new(Creature { came: Some(now), ..Creature::new(id, face) })));
}

/// Whether bot `id` was told of before.
pub(crate) fn known(id: &str, cx: &mut App) -> bool {
    faces(cx).borrow().told.contains_key(id)
}

/// What a bot is doing now and for how long already, told as it's heard: a creature on screen plays
/// the change at once (its views are asked to draw), one not drawn yet will start in it.
pub fn tell(id: &str, doing: impl Into<Doing>, held: Duration, cx: &mut App) {
    let doing = doing.into();
    let now = cx.background_executor().now();
    let reduced = cx.reduce_motion();
    let told = Told { doing, held, at: now };
    let (was, creature) = {
        let faces = faces(cx);
        let mut faces = faces.borrow_mut();
        let was = faces.told.get(id).map(|told| told.doing);
        if was == Some(doing) {
            return;
        }
        faces.told.insert(id.to_owned(), told);
        (was, faces.creatures.get(id).cloned())
    };
    let Some(creature) = creature else { return };
    let viewers: Vec<EntityId> = {
        let mut creature = creature.borrow_mut();
        for living in creature.livings() {
            living.catch_up(now, reduced);
            living.apply(was, told, now);
        }
        creature.viewers.drain().collect()
    };
    for view in viewers {
        cx.notify(view);
    }
}

/// What bot `id` looks at up close, until it's told something else; its small copies don't.
pub fn look(id: &str, face: &str, sight: Sight, cx: &mut App) {
    let creature = {
        let faces = faces(cx);
        let mut faces = faces.borrow_mut();
        faces.creatures.entry(id.to_owned()).or_insert_with(|| Rc::new(RefCell::new(Creature::new(id, face)))).clone()
    };
    let (now, reduced) = (cx.background_executor().now(), cx.reduce_motion());
    let viewers: Vec<EntityId> = {
        let mut creature = creature.borrow_mut();
        creature.lively.iter_mut().for_each(|living| living.catch_up(now, reduced));
        if !creature.look(sight) {
            return;
        }
        creature.viewers.drain().collect()
    };
    for view in viewers {
        cx.notify(view);
    }
}

/// The creature drawn as `from` until now is bot `to` from here on, wherever that's drawn: it goes
/// on as it moves and looks now, and plays the change to what `to` was last said to be doing. What
/// it has finished isn't played: that's what whoever looks at it comes to now.
pub fn becomes(from: &str, to: &str, cx: &mut App) {
    let now = cx.background_executor().now();
    let reduced = cx.reduce_motion();
    let faces = faces(cx);
    let mut faces = faces.borrow_mut();
    let Some(was) = faces.creatures.remove(from).and_then(|creature| Rc::try_unwrap(creature).ok()).map(RefCell::into_inner) else { return };
    faces.told.remove(from);
    let told = faces.told.get(to).copied();
    let creature = faces.creatures.entry(to.to_owned()).or_insert_with(|| Rc::new(RefCell::new(Creature::new(to, &was.face)))).clone();
    let mut creature = creature.borrow_mut();
    creature.seed = was.seed;
    creature.sight = was.sight;
    creature.viewers.extend(was.viewers);
    if let Some(mut living) = was.lively {
        living.catch_up(now, reduced);
        if let Some(told) = told.filter(|told| told.doing.state != State::Done) {
            living.apply(None, told, now);
        }
        creature.lively = Some(living);
    }
}

/// The pose bot `id`'s creature is in as its copies of this size last drew it, at `size` points
/// (none before one is drawn): for the tests and the cost's measure, which look at what's drawn.
pub fn pose_of(id: &str, size: f32, cx: &mut App) -> Option<kuvo_ui::bot::Pose> {
    let creature = faces(cx).borrow().creatures.get(id).cloned()?;
    let creature = creature.borrow();
    let living = match Manner::at(size) {
        Manner::Calm => creature.calm.as_ref(),
        Manner::Lively => creature.lively.as_ref(),
    };
    living.map(|living| living.pose(size))
}

/// How long a row is pointed at before its bot stirs: sweeping down a list wakes no one.
const NOTICE: Duration = Duration::from_millis(120);

/// A bot's row under the pointer or the keyboard's focus. Kept as the row's own state, so a row
/// that goes away while it's pointed at lets its bot rest.
struct Pointing {
    id: String,
    faces: Rc<RefCell<Faces>>,
    over: bool,
    waking: Option<Task<()>>,
}

impl Pointing {
    fn over(&mut self, over: bool, cx: &mut Context<Self>) {
        if self.over == over {
            return;
        }
        self.over = over;
        self.waking = Some(cx.spawn(async move |this, cx| {
            if over {
                cx.background_executor().timer(NOTICE).await;
            }
            this.update(cx, |this, cx| this.point(over, cx)).ok();
        }));
    }

    fn point(&mut self, on: bool, cx: &mut Context<Self>) {
        let Some(creature) = self.faces.borrow().creatures.get(&self.id).cloned() else { return };
        let mut creature = creature.borrow_mut();
        if creature.pointed == on {
            return;
        }
        let (now, reduced) = (cx.background_executor().now(), cx.reduce_motion());
        creature.livings().for_each(|living| living.catch_up(now, reduced));
        creature.point(on);
        for view in creature.viewers.drain() {
            App::notify(cx, view);
        }
    }
}

impl Drop for Pointing {
    fn drop(&mut self) {
        if let Ok(faces) = self.faces.try_borrow()
            && let Some(creature) = faces.creatures.get(&self.id)
            && let Ok(mut creature) = creature.try_borrow_mut()
            && creature.pointed
        {
            creature.point(false);
        }
    }
}

/// A row that wakes the bot `id` while it's pointed at, or while it has the keyboard's `focus`.
pub(crate) fn wakes(row: Stateful<Div>, id: &str, focus: Option<FocusHandle>) -> Stateful<Div> {
    let id = id.to_owned();
    row.relative().child(
        canvas(
            |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
            move |_, hitbox, window, cx| {
                let focused = window.last_input_was_keyboard() && focus.is_some_and(|focus| focus.is_focused(window));
                let over = hitbox.is_hovered(window) || focused;
                let pointing = window.use_keyed_state("wakes", cx, |_, cx| Pointing { faces: faces(cx), id, over: false, waking: None });
                pointing.update(cx, |pointing, cx| pointing.over(over, cx));
            },
        )
        .absolute()
        .inset_0(),
    )
}

/// The keyboard focus of the row `key`, the same each time it's drawn. (Tab stops at its list, and
/// arrows walk it.)
pub fn focus_of(key: &str, cx: &mut App) -> FocusHandle {
    let faces = faces(cx);
    let mut faces = faces.borrow_mut();
    faces.focus.entry(key.to_owned()).or_insert_with(|| cx.focus_handle()).clone()
}

/// A bot's face, live, `size` points square: the creature of the bot `id` (or of any key a picker
/// gives its options) in `look`.
pub fn bot_face(id: &str, look: &Look, size: Pixels) -> AnyElement {
    bot_face_near(id, look, size, 0.)
}

/// The same from as near as `near` (0 to 1): larger than the window, its eyes are smaller for its
/// face, so both are in it, and wide open (a smile's lid is a straight cut at that size).
pub fn bot_face_near(id: &str, look: &Look, size: Pixels, near: f32) -> AnyElement {
    let (id, look) = (id.to_owned(), look.clone());
    let side = f32::from(size);
    div()
        .flex_none()
        .size(size)
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, _, window, cx| {
                    // (Scrolled out of sight it neither moves nor is painted. It's drawn again as it's
                    // scrolled back, where it would be by then.)
                    if !window.content_mask().bounds.intersects(&bounds) {
                        return;
                    }
                    let now = cx.background_executor().now();
                    let reduced = cx.reduce_motion();
                    let tone = cx.theme().colors.art.bot;
                    let view = window.current_view();
                    // (The window is drawn whole as it comes to the front, so it moves again then.)
                    let behind = !window.is_window_active();
                    let (creature, told) = {
                        let faces = faces(cx);
                        let mut faces = faces.borrow_mut();
                        let told = faces.told.get(&id).copied().unwrap_or(Told { doing: State::Idle.into(), held: Duration::ZERO, at: now });
                        let creature = faces.creatures.entry(id.clone()).or_insert_with(|| Rc::new(RefCell::new(Creature::new(&id, &look.face))));
                        (creature.clone(), told)
                    };
                    let (pose, clock, wait) = {
                        let mut creature = creature.borrow_mut();
                        creature.set_face(&look.face);
                        creature.viewers.insert(view);
                        let living = creature.living(Manner::at(side), told, now, reduced);
                        let mut pose = living.pose(side);
                        pose.scale *= 1. - near * 0.5;
                        pose.squint *= 1. - near;
                        (pose, living.clock, living.wait(side, behind))
                    };
                    paint_bot(&id, bounds, wears(&look), &pose, Pace { clock, next: wait }, None, &tone, window, cx);
                    if wait == 0. {
                        ask_frame(view, window, cx);
                    } else if wait.is_finite() {
                        wake_at(view, now + Duration::from_secs_f32(wait), cx);
                    }
                },
            )
            .size(size),
        )
        .into_any_element()
}

/// A still idle pose for a move row and its header.
pub fn still_bot_face(id: &str, look: &Look, size: Pixels) -> AnyElement {
    still_avatar(id, look, State::Idle, size)
}

/// One part of a look, as it's picked.
#[derive(Clone, Copy, Debug)]
pub enum LookPart<'a> {
    Color(&'a str),
    Shape(&'a str),
    Material(&'a str),
}

impl LookPart<'_> {
    pub fn put(self, look: &mut Look) {
        match self {
            LookPart::Color(color) => look.color = color.to_owned(),
            LookPart::Shape(shape) => look.shape = shape.to_owned(),
            LookPart::Material(material) => look.material = Some(material.to_owned()),
        }
    }
}

/// Whether `look` is made of `material`: of flat colour where it names none.
pub fn is_made_of(look: &Look, material: &str) -> bool {
    look.material.as_deref().unwrap_or(Material::Flat.name()) == material
}

/// All of a look that isn't its face, as it's painted.
pub fn wears(look: &Look) -> Wears<'_> {
    Wears { shape: Shape::of(&look.shape), color: &look.color, material: Material::of(look.material.as_deref()) }
}

/// A settled avatar with no frame or motion scheduling.
pub fn still_avatar(id: &str, look: &Look, state: State, size: Pixels) -> AnyElement {
    let size_pt = f32::from(size);
    let mut pose = Motion::settled_in(seed_of(id), &look.face, state, Manner::at(size_pt)).pose(size_pt);
    pose.still = true;
    // (Beside a live copy of the same bot, it's a picture of its own.)
    let (key, look) = (format!("still:{id}:{}", state.slug()), look.clone());
    canvas(
        |_, _, _| (),
        move |bounds, _, window, cx| {
            let tone = cx.theme().colors.art.bot;
            paint_bot(&key, bounds, wears(&look), &pose, Pace::STILL, None, &tone, window, cx);
        },
    )
    .size(size)
    .flex_none()
    .into_any_element()
}

/// Like Window::request_animation_frame, coalesced across the faces in a view.
fn ask_frame(view: EntityId, window: &mut Window, cx: &mut App) {
    if !faces(cx).borrow_mut().asked.insert(view) {
        return;
    }
    window.on_next_frame(move |_, cx| {
        let faces = faces(cx);
        let mut faces = faces.borrow_mut();
        faces.asked.remove(&view);
        faces.frames += 1;
        drop(faces);
        cx.notify(view);
    });
}

/// `view` drawn again at `due` (one timer per view: the earliest its bots need).
fn wake_at(view: EntityId, due: Instant, cx: &mut App) {
    if faces(cx).borrow().timers.get(&view).is_some_and(|(at, _)| *at <= due) {
        return;
    }
    let wait = due.saturating_duration_since(cx.background_executor().now());
    let task = cx.spawn(async move |cx| {
        cx.background_executor().timer(wait).await;
        cx.update(|cx| {
            let ours = {
                let faces = faces(cx);
                let mut faces = faces.borrow_mut();
                let ours = faces.timers.get(&view).is_some_and(|(at, _)| *at == due);
                if ours {
                    // (Dropped after the borrow: dropping a task while it runs is fine.)
                    let timer = faces.timers.remove(&view);
                    faces.wakes += 1;
                    drop(faces);
                    drop(timer);
                }
                ours
            };
            if ours {
                cx.notify(view);
            }
        });
    });
    faces(cx).borrow_mut().timers.insert(view, (due, task));
}

#[cfg(test)]
mod tests {
    use super::{Bot, SidebarMark, state_of};
    use kuvo_box::areas::BotNow;
    use kuvo_ui::bot::State;

    /// The state drawn is the one the box says; a newer box's word reads as idle.
    #[test]
    fn a_bot_is_drawn_in_the_state_its_box_says() {
        let now = |json: &str| serde_json::from_str::<BotNow>(json).unwrap();
        assert_eq!(state_of(&now(r#"{"working":1,"asking":0,"thinking":1,"state":"thinking","since":1}"#)), State::Thinking);
        assert_eq!(state_of(&now(r#"{"working":0,"asking":1,"state":"needsYou","since":1}"#)), State::NeedsYou);
        assert_eq!(state_of(&now(r#"{"working":0,"asking":0,"blocked":1,"blockedBy":"limit","state":"blocked","since":1}"#)), State::Blocked);
        assert_eq!(state_of(&now(r#"{"working":0,"asking":0,"state":"dreaming","since":1}"#)), State::Idle);
        assert_eq!(state_of(&now(r#"{"working":2,"asking":0}"#)), State::Idle, "no state said: idle");
    }

    fn mira(more: serde_json::Value) -> Bot {
        let mut row = serde_json::json!({
            "id": "bot_mira", "session": "ses_mira", "name": "Mira",
            "look": {"color":"sky","shape":"round","face":"calm"}, "wakes": 180, "wakesShort": "3m", "wakesWords": "in 3m",
        });
        row.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        serde_json::from_value(row).unwrap()
    }

    /// The mark is the box's, whatever the row's facts would say; Offline is the app's own.
    #[test]
    fn a_bots_mark_is_the_one_its_box_sends() {
        let said = mira(serde_json::json!({
            "now": {"working": 1, "asking": 0, "state": "working"}, "mark": {"kind": "blocked", "words": "Needs a hand"},
        }));
        assert_eq!(SidebarMark::of(&said, true).unwrap().tooltip(&said.name), "Mira · Needs a hand");
        assert_eq!(SidebarMark::of(&said, false).unwrap().words(), "Offline");
        // One a newer box names that this app can't draw: none, not a guess.
        assert_eq!(SidebarMark::of(&mira(serde_json::json!({"mark": {"kind": "dreaming", "words": "Dreaming"}})), true), None);
    }

    /// COMPAT(2027-03-11): a box from before `mark`.
    #[test]
    fn an_older_boxs_bot_is_marked_from_its_facts() {
        let mark = |more| SidebarMark::of(&mira(more), true).map(|mark| mark.words().to_owned());
        assert_eq!(mark(serde_json::json!({})).as_deref(), Some("Wakes in 3m"));
        assert_eq!(mark(serde_json::json!({"paused": true})), None);
        assert_eq!(mark(serde_json::json!({"wakesWords": "due now"})), None);
        assert_eq!(mark(serde_json::json!({"now": {"working": 0, "asking": 0, "state": "blocked"}})).as_deref(), Some("Blocked"));
        assert_eq!(mark(serde_json::json!({"now": {"working": 1, "asking": 0, "state": "working", "waking": true}})).as_deref(), Some("At work"));
        assert_eq!(mark(serde_json::json!({"now": {"working": 1, "asking": 1, "state": "needsYou"}})).as_deref(), Some("Waiting on you"));
        assert_eq!(mark(serde_json::json!({"now": {"working": 0, "asking": 0, "state": "done"}})).as_deref(), Some("New reply"));
    }
}
